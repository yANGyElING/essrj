//! Incremental multi-agent usage log collector and pricing fallback.
//!
//! Aggregates assistant turn usage directly from native agent session logs
//! (Pi, Claude Code, Codex) and merges `usage.jsonl` as a fallback for
//! `--no-session` managed Pi runs without double-counting.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead as _, BufReader, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use memchr::memmem;
use serde_json::Value;

use crate::core::agent_hooks;
use crate::core::usage_ledger::{
    ModelUsage, UsageRecord, UsageSummary, days_from_civil, for_each_record_in_window,
    ledger_path,
};

const SUMMARY_SPAN_DAYS: i64 = 60;
const FILE_MTIME_SLACK_DAYS: u64 = 62;
const LEDGER_DEDUP_WINDOW_MS: u64 = 15_000;
const MAX_DIR_DEPTH: usize = 6;

/// Directories and files scanned by [`UsageCollector`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsageRoots {
    pub pi_sessions_dir: Option<PathBuf>,
    pub claude_projects_dir: Option<PathBuf>,
    pub codex_sessions_dir: Option<PathBuf>,
    pub ledger_path: Option<PathBuf>,
}

impl UsageRoots {
    pub fn default_local() -> Self {
        let home = agent_hooks::home_dir();
        Self {
            pi_sessions_dir: home
                .as_ref()
                .map(|h| h.join(".pi").join("agent").join("sessions")),
            claude_projects_dir: home.as_ref().map(|h| h.join(".claude").join("projects")),
            codex_sessions_dir: home.as_ref().map(|h| h.join(".codex").join("sessions")),
            ledger_path: ledger_path(),
        }
    }
}

/// Approximate standard API list prices in USD per 1M tokens.
/// Used only when the provider / session log does not report a non-zero cost.
#[derive(Clone, Copy, Debug)]
struct ModelPrice {
    input_per_m: f64,
    output_per_m: f64,
    cache_read_per_m: f64,
    cache_write_per_m: f64,
}

fn normalize_model_name(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    // Strip trailing context annotations like `[1m]` or `:thinking`.
    let without_bracket = trimmed.split('[').next().unwrap_or(&trimmed);
    let without_colon = without_bracket.split(':').next().unwrap_or(without_bracket);
    // Strip known gateway / vendor prefixes (`anyrouter/`, `anthropic/`, etc.),
    // but keep opaque route prefixes like `group/` so we don't misprice them.
    let stripped = match without_colon.split_once('/') {
        Some((
            "anyrouter" | "anthropic" | "openai" | "google" | "deepseek" | "xai" | "openrouter"
            | "vertex" | "bedrock" | "azure" | "moonshot" | "zhipu" | "qwen" | "alibaba"
            | "dashscope",
            rest,
        )) => rest,
        _ => without_colon,
    };
    stripped
        .trim_end_matches("-cc-format")
        .trim_end_matches("-thinking")
        .trim_end_matches("-latest")
        .to_string()
}

fn lookup_model_price(raw_model: &str) -> Option<ModelPrice> {
    let m = normalize_model_name(raw_model);
    if m.is_empty() || m.starts_with("group/") || m == "<synthetic>" || m == "unknown" {
        return None;
    }

    // Claude family
    if m.contains("claude") || m.starts_with("opus-") || m.starts_with("sonnet-") || m.starts_with("haiku-") {
        if m.contains("opus") {
            // Opus 4.5 / 4.6 / 5.x vs Opus 4 / 4.1 / 3
            if m.contains("4-5")
                || m.contains("4.5")
                || m.contains("4-6")
                || m.contains("4.6")
                || m.contains("opus-5")
                || m.contains("opus-4-5")
                || m.contains("opus-4-6")
            {
                return Some(ModelPrice {
                    input_per_m: 5.0,
                    output_per_m: 25.0,
                    cache_read_per_m: 0.50,
                    cache_write_per_m: 6.25,
                });
            }
            return Some(ModelPrice {
                input_per_m: 15.0,
                output_per_m: 75.0,
                cache_read_per_m: 1.50,
                cache_write_per_m: 18.75,
            });
        }
        if m.contains("haiku") {
            if m.contains("3-5") || m.contains("3.5") {
                return Some(ModelPrice {
                    input_per_m: 0.80,
                    output_per_m: 4.0,
                    cache_read_per_m: 0.08,
                    cache_write_per_m: 1.0,
                });
            }
            return Some(ModelPrice {
                input_per_m: 1.0,
                output_per_m: 5.0,
                cache_read_per_m: 0.10,
                cache_write_per_m: 1.25,
            });
        }
        if m.contains("sonnet") || m.contains("fable") {
            return Some(ModelPrice {
                input_per_m: 3.0,
                output_per_m: 15.0,
                cache_read_per_m: 0.30,
                cache_write_per_m: 3.75,
            });
        }
    }

    // OpenAI / Codex family
    if m.starts_with("gpt-5") || m.contains("codex") {
        if m.contains("nano") {
            return Some(ModelPrice {
                input_per_m: 0.05,
                output_per_m: 0.40,
                cache_read_per_m: 0.005,
                cache_write_per_m: 0.0,
            });
        }
        if m.contains("mini") {
            return Some(ModelPrice {
                input_per_m: 0.25,
                output_per_m: 2.0,
                cache_read_per_m: 0.025,
                cache_write_per_m: 0.0,
            });
        }
        if m.contains("pro") {
            return Some(ModelPrice {
                input_per_m: 15.0,
                output_per_m: 120.0,
                cache_read_per_m: 1.50,
                cache_write_per_m: 0.0,
            });
        }
        return Some(ModelPrice {
            input_per_m: 1.25,
            output_per_m: 10.0,
            cache_read_per_m: 0.125,
            cache_write_per_m: 0.0,
        });
    }
    if m.starts_with("gpt-4.1") {
        if m.contains("nano") {
            return Some(ModelPrice {
                input_per_m: 0.10,
                output_per_m: 0.40,
                cache_read_per_m: 0.025,
                cache_write_per_m: 0.0,
            });
        }
        if m.contains("mini") {
            return Some(ModelPrice {
                input_per_m: 0.40,
                output_per_m: 1.60,
                cache_read_per_m: 0.10,
                cache_write_per_m: 0.0,
            });
        }
        return Some(ModelPrice {
            input_per_m: 2.0,
            output_per_m: 8.0,
            cache_read_per_m: 0.50,
            cache_write_per_m: 0.0,
        });
    }
    if m.starts_with("gpt-4o") {
        if m.contains("mini") {
            return Some(ModelPrice {
                input_per_m: 0.15,
                output_per_m: 0.60,
                cache_read_per_m: 0.075,
                cache_write_per_m: 0.0,
            });
        }
        return Some(ModelPrice {
            input_per_m: 2.50,
            output_per_m: 10.0,
            cache_read_per_m: 1.25,
            cache_write_per_m: 0.0,
        });
    }
    if m.starts_with("o3-mini") || m.starts_with("o4-mini") || m.starts_with("o1-mini") {
        return Some(ModelPrice {
            input_per_m: 1.10,
            output_per_m: 4.40,
            cache_read_per_m: 0.275,
            cache_write_per_m: 0.0,
        });
    }
    if m == "o3" || m.starts_with("o3-") {
        return Some(ModelPrice {
            input_per_m: 2.0,
            output_per_m: 8.0,
            cache_read_per_m: 0.50,
            cache_write_per_m: 0.0,
        });
    }

    // Gemini family
    if m.starts_with("gemini") {
        if m.contains("flash-lite") {
            return Some(ModelPrice {
                input_per_m: 0.10,
                output_per_m: 0.40,
                cache_read_per_m: 0.01,
                cache_write_per_m: 0.0,
            });
        }
        if m.contains("flash") {
            return Some(ModelPrice {
                input_per_m: 0.30,
                output_per_m: 2.50,
                cache_read_per_m: 0.03,
                cache_write_per_m: 0.0,
            });
        }
        return Some(ModelPrice {
            input_per_m: 1.25,
            output_per_m: 10.0,
            cache_read_per_m: 0.125,
            cache_write_per_m: 0.0,
        });
    }

    // DeepSeek family
    if m.starts_with("deepseek") {
        if m.contains("reasoner") || m.contains("-r1") {
            return Some(ModelPrice {
                input_per_m: 0.55,
                output_per_m: 2.19,
                cache_read_per_m: 0.14,
                cache_write_per_m: 0.0,
            });
        }
        return Some(ModelPrice {
            input_per_m: 0.28,
            output_per_m: 0.42,
            cache_read_per_m: 0.028,
            cache_write_per_m: 0.0,
        });
    }

    // Qwen / Kimi / GLM / Grok
    if m.starts_with("qwen") {
        return Some(ModelPrice {
            input_per_m: 0.30,
            output_per_m: 1.20,
            cache_read_per_m: 0.03,
            cache_write_per_m: 0.0,
        });
    }
    if m.starts_with("kimi") || m.starts_with("moonshot") {
        return Some(ModelPrice {
            input_per_m: 0.60,
            output_per_m: 2.50,
            cache_read_per_m: 0.15,
            cache_write_per_m: 0.0,
        });
    }
    if m.starts_with("glm-") {
        return Some(ModelPrice {
            input_per_m: 0.60,
            output_per_m: 2.20,
            cache_read_per_m: 0.11,
            cache_write_per_m: 0.0,
        });
    }
    if m.starts_with("grok") {
        if m.contains("mini") || m.contains("fast") {
            return Some(ModelPrice {
                input_per_m: 0.20,
                output_per_m: 1.50,
                cache_read_per_m: 0.02,
                cache_write_per_m: 0.0,
            });
        }
        return Some(ModelPrice {
            input_per_m: 3.0,
            output_per_m: 15.0,
            cache_read_per_m: 0.75,
            cache_write_per_m: 0.0,
        });
    }

    None
}

/// Estimate turn cost in micro-dollars from a known model price table.
/// Returns `None` for unrecognized or opaque router aliases (e.g. `group/smart`).
pub fn estimate_cost_micros(
    model: &str,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
) -> Option<u64> {
    let price = lookup_model_price(model)?;
    let total_tokens = input_tokens
        .saturating_add(output_tokens)
        .saturating_add(cache_read_tokens)
        .saturating_add(cache_write_tokens);
    if total_tokens == 0 {
        return None;
    }
    // USD per 1M tokens == micro-dollars per 1 token!
    let micros = (input_tokens as f64) * price.input_per_m
        + (output_tokens as f64) * price.output_per_m
        + (cache_read_tokens as f64) * price.cache_read_per_m
        + (cache_write_tokens as f64) * price.cache_write_per_m;
    if !micros.is_finite() || micros <= 0.0 {
        return None;
    }
    Some(micros.round().max(1.0) as u64)
}

/// Parse an RFC 3339 / ISO-8601 timestamp (`YYYY-MM-DDTHH:MM:SS[.fff](Z|+HH:MM|-HH:MM)`)
/// into Unix epoch milliseconds.
pub fn parse_rfc3339_millis(input: &str) -> Option<u64> {
    let bytes = input.trim().as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    let digit = |idx: usize| -> Option<i64> {
        let b = *bytes.get(idx)?;
        b.is_ascii_digit().then_some((b - b'0') as i64)
    };
    let num2 = |i: usize| Some(digit(i)? * 10 + digit(i + 1)?);
    let num4 = |i: usize| {
        Some(digit(i)? * 1000 + digit(i + 1)? * 100 + digit(i + 2)? * 10 + digit(i + 3)?)
    };

    if bytes[4] != b'-' || bytes[7] != b'-' || !matches!(bytes[10], b'T' | b't' | b' ') {
        return None;
    }
    if bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    let year = num4(0)?;
    let month = num2(5)?;
    let day = num2(8)?;
    let hour = num2(11)?;
    let minute = num2(14)?;
    let second = num2(17)?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }

    let mut pos = 19;
    let mut millis: i64 = 0;
    if bytes.get(pos) == Some(&b'.') {
        pos += 1;
        let mut scale = 100;
        let mut saw_digit = false;
        while let Some(&b) = bytes.get(pos) {
            if !b.is_ascii_digit() {
                break;
            }
            saw_digit = true;
            if scale > 0 {
                millis += ((b - b'0') as i64) * scale;
                scale /= 10;
            }
            pos += 1;
        }
        if !saw_digit {
            return None;
        }
    }

    let tz_offset_secs: i64 = match bytes.get(pos) {
        Some(b'Z' | b'z') => 0,
        Some(sign @ (b'+' | b'-')) => {
            let tz_hour = num2(pos + 1)?;
            let tz_min_pos = if bytes.get(pos + 3) == Some(&b':') {
                pos + 4
            } else {
                pos + 3
            };
            let tz_min = num2(tz_min_pos)?;
            if tz_hour > 23 || tz_min > 59 {
                return None;
            }
            let total = tz_hour * 3_600 + tz_min * 60;
            if *sign == b'+' { total } else { -total }
        }
        _ => return None,
    };

    let epoch_days = days_from_civil(year, month, day);
    let secs = epoch_days * 86_400 + hour * 3_600 + minute * 60 + second - tz_offset_secs;
    if secs < 0 {
        return None;
    }
    Some((secs as u64).saturating_mul(1000).saturating_add(millis as u64))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourceKind {
    Pi,
    Claude,
    Codex,
}

#[derive(Debug)]
enum IncrementalState {
    Pi,
    Claude {
        /// Maps deduplication key (`message.id` / `requestId`) to index in `records`.
        by_msg_id: HashMap<String, usize>,
    },
    Codex {
        current_model: String,
        /// Last observed cumulative `(input, cached_input, cache_write, output)` tuple.
        last_total: Option<(u64, u64, u64, u64)>,
    },
}

impl IncrementalState {
    fn new(kind: SourceKind) -> Self {
        match kind {
            SourceKind::Pi => Self::Pi,
            SourceKind::Claude => Self::Claude {
                by_msg_id: HashMap::new(),
            },
            SourceKind::Codex => Self::Codex {
                current_model: String::new(),
                last_total: None,
            },
        }
    }
}

#[derive(Debug)]
struct CachedLogFile {
    kind: SourceKind,
    len: u64,
    modified: SystemTime,
    offset: u64,
    state: IncrementalState,
    records: Vec<UsageRecord>,
}

/// Incremental aggregator across Pi, Claude Code, Codex session logs and `usage.jsonl`.
#[derive(Debug)]
pub struct UsageCollector {
    roots: UsageRoots,
    files: HashMap<PathBuf, CachedLogFile>,
    cached_ledger: Option<((u64, SystemTime, i64), Vec<(i64, UsageRecord)>)>,
}

impl Default for UsageCollector {
    fn default() -> Self {
        Self::new(UsageRoots::default_local())
    }
}

impl UsageCollector {
    pub fn new(roots: UsageRoots) -> Self {
        Self {
            roots,
            files: HashMap::new(),
            cached_ledger: None,
        }
    }

    /// Incrementally scan all configured sources and build a fresh [`UsageSummary`].
    pub fn refresh(&mut self, today_days: i64, local_offset_secs: i64) -> UsageSummary {
        let min_day = today_days - SUMMARY_SPAN_DAYS + 1;
        let mtime_cutoff = SystemTime::now()
            .checked_sub(Duration::from_secs(FILE_MTIME_SLACK_DAYS * 86_400))
            .unwrap_or(UNIX_EPOCH);

        let mut live_paths = HashSet::new();
        let sources = [
            (SourceKind::Pi, self.roots.pi_sessions_dir.clone()),
            (SourceKind::Claude, self.roots.claude_projects_dir.clone()),
            (SourceKind::Codex, self.roots.codex_sessions_dir.clone()),
        ];

        for (kind, maybe_root) in sources {
            let Some(root) = maybe_root else {
                continue;
            };
            if !root.is_dir() {
                continue;
            }
            let mut found = Vec::new();
            collect_recent_jsonl(&root, mtime_cutoff, 0, &mut found);
            for (path, len, modified) in found {
                live_paths.insert(path.clone());
                self.sync_file(path, kind, len, modified);
            }
        }

        self.files.retain(|path, _| live_paths.contains(path));

        // Build final summary across all session files + usage.jsonl fallback.
        let mut summary = UsageSummary::default();
        let mut m_today: HashMap<String, ModelUsage> = HashMap::new();
        let mut m_7d: HashMap<String, ModelUsage> = HashMap::new();
        let mut m_30d: HashMap<String, ModelUsage> = HashMap::new();

        // Cross-file deduplication for Claude (e.g. forked sessions sharing message IDs).
        let mut claude_by_id: HashMap<String, UsageRecord> = HashMap::new();
        // Multiset of Pi session turn signatures used to suppress duplicates from `usage.jsonl`.
        let mut pi_signatures: Vec<PiSignature> = Vec::new();

        for cached in self.files.values() {
            match cached.kind {
                SourceKind::Claude => {
                    for rec in &cached.records {
                        claude_by_id
                            .entry(rec.id.clone())
                            .and_modify(|existing| {
                                if rec.total_tokens() > existing.total_tokens()
                                    || (rec.total_tokens() == existing.total_tokens()
                                        && rec.output_tokens > existing.output_tokens)
                                {
                                    *existing = rec.clone();
                                }
                            })
                            .or_insert_with(|| rec.clone());
                    }
                }
                SourceKind::Pi => {
                    for rec in &cached.records {
                        let Some(days) = local_day_in_window(
                            rec.timestamp_ms,
                            local_offset_secs,
                            min_day,
                            today_days,
                        ) else {
                            continue;
                        };
                        pi_signatures.push(PiSignature::from_record(rec));
                        accumulate_record(
                            &mut summary,
                            &mut m_today,
                            &mut m_7d,
                            &mut m_30d,
                            days,
                            today_days,
                            local_offset_secs,
                            rec,
                        );
                    }
                }
                SourceKind::Codex => {
                    for rec in &cached.records {
                        let Some(days) = local_day_in_window(
                            rec.timestamp_ms,
                            local_offset_secs,
                            min_day,
                            today_days,
                        ) else {
                            continue;
                        };
                        accumulate_record(
                            &mut summary,
                            &mut m_today,
                            &mut m_7d,
                            &mut m_30d,
                            days,
                            today_days,
                            local_offset_secs,
                            rec,
                        );
                    }
                }
            }
        }

        for rec in claude_by_id.values() {
            let Some(days) =
                local_day_in_window(rec.timestamp_ms, local_offset_secs, min_day, today_days)
            else {
                continue;
            };
            accumulate_record(
                &mut summary,
                &mut m_today,
                &mut m_7d,
                &mut m_30d,
                days,
                today_days,
                local_offset_secs,
                rec,
            );
        }

        // Merge `usage.jsonl` fallback (for `--no-session` managed Pi runs).
        let ledger_records = self.read_ledger_records(today_days);
        for (days, rec) in &ledger_records {
            if *days < min_day || *days > today_days {
                continue;
            }
            if let Some(pos) = pi_signatures.iter().position(|sig| sig.matches(rec)) {
                pi_signatures.swap_remove(pos);
                continue;
            }
            accumulate_record(
                &mut summary,
                &mut m_today,
                &mut m_7d,
                &mut m_30d,
                *days,
                today_days,
                local_offset_secs,
                rec,
            );
        }

        summary.models_today = sort_models(m_today);
        summary.models_7d = sort_models(m_7d);
        summary.models_30d = sort_models(m_30d);
        summary
    }

    fn read_ledger_records(&mut self, today_days: i64) -> Vec<(i64, UsageRecord)> {
        let Some(path) = self.roots.ledger_path.as_ref() else {
            return Vec::new();
        };
        let Ok(metadata) = std::fs::metadata(path) else {
            self.cached_ledger = None;
            return Vec::new();
        };
        let Ok(modified) = metadata.modified() else {
            return Vec::new();
        };
        let fingerprint = (metadata.len(), modified, today_days);
        if let Some((cached_fp, records)) = &self.cached_ledger
            && *cached_fp == fingerprint
        {
            return records.clone();
        }
        let mut rows = Vec::new();
        for_each_record_in_window(path, today_days, SUMMARY_SPAN_DAYS, |days, rec| {
            let mut enriched = rec.clone();
            if enriched.cost_micros.is_none() {
                enriched.cost_micros = estimate_cost_micros(
                    &enriched.model,
                    enriched.input_tokens,
                    enriched.output_tokens,
                    enriched.cache_read_tokens,
                    enriched.cache_write_tokens,
                );
            }
            rows.push((days, enriched));
        });
        self.cached_ledger = Some((fingerprint, rows.clone()));
        rows
    }

    fn sync_file(&mut self, path: PathBuf, kind: SourceKind, len: u64, modified: SystemTime) {
        if let Some(cached) = self.files.get(&path)
            && cached.len == len
            && cached.modified == modified
        {
            return;
        }

        let entry = self
            .files
            .entry(path.clone())
            .or_insert_with(|| CachedLogFile {
                kind,
                len: 0,
                modified: UNIX_EPOCH,
                offset: 0,
                state: IncrementalState::new(kind),
                records: Vec::new(),
            });

        // File truncated or replaced: reset incremental parser state.
        if len < entry.offset || entry.kind != kind {
            entry.offset = 0;
            entry.state = IncrementalState::new(kind);
            entry.records.clear();
            entry.kind = kind;
        }

        let Ok(mut file) = File::open(&path) else {
            return;
        };
        if entry.offset > 0 && file.seek(SeekFrom::Start(entry.offset)).is_err() {
            return;
        }

        let file_key = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("log")
            .to_string();

        let mut reader = BufReader::with_capacity(64 * 1024, file);
        let mut line = Vec::with_capacity(4096);

        loop {
            line.clear();
            let read_res = reader.read_until(b'\n', &mut line);
            let Ok(n) = read_res else {
                break;
            };
            if n == 0 {
                break;
            }
            // Defer trailing incomplete line (writer mid-flush) until newline arrives.
            if line.last() != Some(&b'\n') {
                break;
            }
            let line_offset = entry.offset;
            entry.offset = entry.offset.saturating_add(n as u64);

            // Trim trailing `\r\n` / `\n`.
            let mut slice = line.as_slice();
            while let Some((&last, rest)) = slice.split_last() {
                if last == b'\n' || last == b'\r' {
                    slice = rest;
                } else {
                    break;
                }
            }
            if slice.is_empty() {
                continue;
            }

            parse_line(
                kind,
                &file_key,
                line_offset,
                slice,
                &mut entry.state,
                &mut entry.records,
            );
        }

        entry.len = len;
        entry.modified = modified;
    }
}

#[derive(Clone, Debug)]
struct PiSignature {
    provider: String,
    model: String,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    timestamp_ms: u64,
}

impl PiSignature {
    fn from_record(rec: &UsageRecord) -> Self {
        Self {
            provider: rec.provider.clone(),
            model: rec.model.clone(),
            input_tokens: rec.input_tokens,
            output_tokens: rec.output_tokens,
            cache_read_tokens: rec.cache_read_tokens,
            cache_write_tokens: rec.cache_write_tokens,
            timestamp_ms: rec.timestamp_ms,
        }
    }

    fn matches(&self, other: &UsageRecord) -> bool {
        self.input_tokens == other.input_tokens
            && self.output_tokens == other.output_tokens
            && self.cache_read_tokens == other.cache_read_tokens
            && self.cache_write_tokens == other.cache_write_tokens
            && self.model == other.model
            && self.provider == other.provider
            && self.timestamp_ms.abs_diff(other.timestamp_ms) <= LEDGER_DEDUP_WINDOW_MS
    }
}

fn collect_recent_jsonl(
    dir: &Path,
    mtime_cutoff: SystemTime,
    depth: usize,
    out: &mut Vec<(PathBuf, u64, SystemTime)>,
) {
    if depth > MAX_DIR_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            collect_recent_jsonl(&path, mtime_cutoff, depth + 1, out);
        } else if file_type.is_file()
            && path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("jsonl"))
            // Use `std::fs::metadata(&path)` rather than `entry.metadata()`: on
            // Windows NTFS, directory enumeration caches stale file sizes while
            // an active agent process keeps the session log open and appends to it.
            && let Ok(meta) = std::fs::metadata(&path)
            && let Ok(modified) = meta.modified()
            && modified >= mtime_cutoff
        {
            out.push((path, meta.len(), modified));
        }
    }
}

fn parse_line(
    kind: SourceKind,
    file_key: &str,
    line_offset: u64,
    line: &[u8],
    state: &mut IncrementalState,
    records: &mut Vec<UsageRecord>,
) {
    match kind {
        SourceKind::Pi => parse_pi_line(file_key, line_offset, line, records),
        SourceKind::Claude => {
            let IncrementalState::Claude { by_msg_id } = state else {
                return;
            };
            parse_claude_line(file_key, line_offset, line, by_msg_id, records);
        }
        SourceKind::Codex => {
            let IncrementalState::Codex {
                current_model,
                last_total,
            } = state
            else {
                return;
            };
            parse_codex_line(
                file_key,
                line_offset,
                line,
                current_model,
                last_total,
                records,
            );
        }
    }
}

fn json_u64(val: &Value) -> u64 {
    val.as_u64()
        .or_else(|| {
            val.as_f64()
                .filter(|f| f.is_finite() && *f > 0.0)
                .map(|f| f.floor() as u64)
        })
        .unwrap_or(0)
}

fn parse_pi_line(file_key: &str, line_offset: u64, line: &[u8], records: &mut Vec<UsageRecord>) {
    if memmem::find(line, b"\"assistant\"").is_none() || memmem::find(line, b"\"usage\"").is_none()
    {
        return;
    }
    let Ok(entry) = serde_json::from_slice::<Value>(line) else {
        return;
    };
    if entry.get("type").and_then(Value::as_str) != Some("message") {
        return;
    }
    let Some(msg) = entry.get("message") else {
        return;
    };
    if msg.get("role").and_then(Value::as_str) != Some("assistant") {
        return;
    }
    if matches!(
        msg.get("stopReason").and_then(Value::as_str),
        Some("error" | "aborted")
    ) {
        return;
    }
    let Some(usage) = msg.get("usage").filter(|u| u.is_object()) else {
        return;
    };
    let input = json_u64(&usage["input"]);
    let output = json_u64(&usage["output"]);
    let cache_read = json_u64(&usage["cacheRead"]);
    let cache_write = json_u64(&usage["cacheWrite"]);
    if input == 0 && output == 0 && cache_read == 0 && cache_write == 0 {
        return;
    }
    let Some(timestamp_ms) = entry
        .get("timestamp")
        .and_then(Value::as_str)
        .and_then(parse_rfc3339_millis)
        .or_else(|| msg.get("timestamp").and_then(Value::as_u64))
    else {
        return;
    };

    let provider = msg
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or("pi")
        .to_string();
    let provider_uuid = provider
        .strip_prefix("tty7-")
        .unwrap_or(&provider)
        .to_string();
    let model = msg
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let reported_cost = usage
        .get("cost")
        .and_then(|c| c.get("total"))
        .and_then(Value::as_f64)
        .filter(|c| c.is_finite() && *c > 0.0)
        .map(|c| (c * 1_000_000.0).round().max(1.0) as u64);
    let cost_micros = reported_cost
        .or_else(|| estimate_cost_micros(&model, input, output, cache_read, cache_write));

    let entry_id = entry
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let id = match entry_id {
        Some(eid) => format!("pi:{file_key}:{eid}"),
        None => format!("pi:{file_key}:{line_offset}"),
    };

    records.push(UsageRecord {
        id,
        timestamp_ms,
        day: 0,
        provider_uuid,
        provider,
        model,
        input_tokens: input,
        output_tokens: output,
        cache_read_tokens: cache_read,
        cache_write_tokens: cache_write,
        cost_micros,
    });
}

fn parse_claude_line(
    file_key: &str,
    line_offset: u64,
    line: &[u8],
    by_msg_id: &mut HashMap<String, usize>,
    records: &mut Vec<UsageRecord>,
) {
    if memmem::find(line, b"\"assistant\"").is_none() || memmem::find(line, b"\"usage\"").is_none()
    {
        return;
    }
    let Ok(entry) = serde_json::from_slice::<Value>(line) else {
        return;
    };
    if entry.get("type").and_then(Value::as_str) != Some("assistant") {
        return;
    }
    let Some(msg) = entry.get("message").filter(|m| m.is_object()) else {
        return;
    };
    let Some(usage) = msg.get("usage").filter(|u| u.is_object()) else {
        return;
    };
    let model = msg
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if model == "<synthetic>" {
        return;
    }
    let input = json_u64(&usage["input_tokens"]);
    let output = json_u64(&usage["output_tokens"]);
    let cache_read = json_u64(&usage["cache_read_input_tokens"]);
    let cache_write = json_u64(&usage["cache_creation_input_tokens"]);
    if input == 0 && output == 0 && cache_read == 0 && cache_write == 0 {
        return;
    }
    let Some(timestamp_ms) = entry
        .get("timestamp")
        .and_then(Value::as_str)
        .and_then(parse_rfc3339_millis)
    else {
        return;
    };

    let reported_cost = entry
        .get("costUSD")
        .and_then(Value::as_f64)
        .filter(|c| c.is_finite() && *c > 0.0)
        .map(|c| (c * 1_000_000.0).round().max(1.0) as u64);
    let cost_micros = reported_cost
        .or_else(|| estimate_cost_micros(&model, input, output, cache_read, cache_write));

    let dedup_key = msg
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            entry
                .get("requestId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            entry
                .get("uuid")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{file_key}:{line_offset}"));

    let record = UsageRecord {
        id: format!("claude:{dedup_key}"),
        timestamp_ms,
        day: 0,
        provider_uuid: "claude".into(),
        provider: "claude".into(),
        model,
        input_tokens: input,
        output_tokens: output,
        cache_read_tokens: cache_read,
        cache_write_tokens: cache_write,
        cost_micros,
    };

    if let Some(&idx) = by_msg_id.get(&dedup_key) {
        let existing = &mut records[idx];
        if record.total_tokens() > existing.total_tokens()
            || (record.total_tokens() == existing.total_tokens()
                && record.output_tokens >= existing.output_tokens)
        {
            *existing = record;
        }
    } else {
        let idx = records.len();
        records.push(record);
        by_msg_id.insert(dedup_key, idx);
    }
}

fn parse_codex_line(
    file_key: &str,
    line_offset: u64,
    line: &[u8],
    current_model: &mut String,
    last_total: &mut Option<(u64, u64, u64, u64)>,
    records: &mut Vec<UsageRecord>,
) {
    let interesting = memmem::find(line, b"\"token_count\"").is_some()
        || memmem::find(line, b"\"turn_context\"").is_some()
        || memmem::find(line, b"\"session_meta\"").is_some()
        || memmem::find(line, b"\"thread_settings_applied\"").is_some();
    if !interesting {
        return;
    }
    let Ok(entry) = serde_json::from_slice::<Value>(line) else {
        return;
    };
    let Some(entry_type) = entry.get("type").and_then(Value::as_str) else {
        return;
    };
    let Some(payload) = entry.get("payload") else {
        return;
    };

    match entry_type {
        "session_meta" => {
            if current_model.is_empty()
                && let Some(model) = payload
                    .pointer("/base_instructions/provenance/model")
                    .or_else(|| payload.get("model"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            {
                *current_model = model.to_string();
            }
        }
        "turn_context" => {
            if let Some(model) = payload
                .get("model")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                *current_model = model.to_string();
            }
        }
        "event_msg" => {
            let ptype = payload.get("type").and_then(Value::as_str);
            if ptype == Some("thread_settings_applied") {
                if let Some(model) = payload
                    .pointer("/thread_settings/model")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    *current_model = model.to_string();
                }
                return;
            }
            if ptype != Some("token_count") {
                return;
            }
            let Some(info) = payload.get("info").filter(|v| v.is_object()) else {
                return;
            };
            let total_obj = info.get("total_token_usage").filter(|v| v.is_object());
            let last_obj = info.get("last_token_usage").filter(|v| v.is_object());

            let total_tuple = total_obj.map(|t| {
                (
                    json_u64(&t["input_tokens"]),
                    json_u64(&t["cached_input_tokens"]),
                    json_u64(&t["cache_write_input_tokens"]),
                    json_u64(&t["output_tokens"]),
                )
            });

            // Codex can emit duplicate `token_count` events with unchanged cumulative totals.
            if let Some(tuple) = total_tuple
                && *last_total == Some(tuple)
            {
                return;
            }

            let (raw_input, cache_read, cache_write, output, raw_total) = if let Some(last) =
                last_obj
            {
                (
                    json_u64(&last["input_tokens"]),
                    json_u64(&last["cached_input_tokens"]),
                    json_u64(&last["cache_write_input_tokens"]),
                    json_u64(&last["output_tokens"]),
                    json_u64(&last["total_tokens"]),
                )
            } else if let (Some(cur), Some(prev)) = (total_tuple, *last_total) {
                let d_in = cur.0.saturating_sub(prev.0);
                let d_cr = cur.1.saturating_sub(prev.1);
                let d_cw = cur.2.saturating_sub(prev.2);
                let d_out = cur.3.saturating_sub(prev.3);
                (d_in, d_cr, d_cw, d_out, d_in.saturating_add(d_out))
            } else if let Some(cur) = total_tuple {
                (cur.0, cur.1, cur.2, cur.3, cur.0.saturating_add(cur.3))
            } else {
                return;
            };

            if let Some(tuple) = total_tuple {
                *last_total = Some(tuple);
            }

            // OpenAI / Codex `input_tokens` includes `cached_input_tokens` (and sometimes
            // `cache_write_input_tokens`). Normalize to non-cached fresh input so
            // `input_tokens + cache_read_tokens + cache_write_tokens + output_tokens == total`.
            let fresh_input = if raw_total > 0 && raw_input.saturating_add(output) == raw_total {
                raw_input
                    .saturating_sub(cache_read)
                    .saturating_sub(cache_write)
            } else {
                raw_input.saturating_sub(cache_read)
            };

            if fresh_input == 0 && output == 0 && cache_read == 0 && cache_write == 0 {
                return;
            }

            let Some(timestamp_ms) = entry
                .get("timestamp")
                .and_then(Value::as_str)
                .and_then(parse_rfc3339_millis)
            else {
                return;
            };

            let model = current_model.clone();
            let cost_micros =
                estimate_cost_micros(&model, fresh_input, output, cache_read, cache_write);

            records.push(UsageRecord {
                id: format!("codex:{file_key}:{line_offset}"),
                timestamp_ms,
                day: 0,
                provider_uuid: "codex".into(),
                provider: "codex".into(),
                model,
                input_tokens: fresh_input,
                output_tokens: output,
                cache_read_tokens: cache_read,
                cache_write_tokens: cache_write,
                cost_micros,
            });
        }
        _ => {}
    }
}

fn local_day_in_window(
    timestamp_ms: u64,
    local_offset_secs: i64,
    min_day: i64,
    today_days: i64,
) -> Option<i64> {
    if timestamp_ms == 0 {
        return None;
    }
    let local_sec = (timestamp_ms / 1000) as i64 + local_offset_secs;
    let days = local_sec.div_euclid(86_400);
    (days >= min_day && days <= today_days).then_some(days)
}

#[allow(clippy::too_many_arguments)]
fn accumulate_record(
    summary: &mut UsageSummary,
    m_today: &mut HashMap<String, ModelUsage>,
    m_7d: &mut HashMap<String, ModelUsage>,
    m_30d: &mut HashMap<String, ModelUsage>,
    days: i64,
    today_days: i64,
    local_offset_secs: i64,
    record: &UsageRecord,
) {
    summary.by_day.entry(days).or_default().record(record);
    if days == today_days {
        let local_sec = (record.timestamp_ms / 1000) as i64 + local_offset_secs;
        let bucket = (local_sec.rem_euclid(86_400) / 7_200) as usize;
        if bucket < summary.today_hours.len() {
            summary.today_hours[bucket].record(record);
        }
        add_model_usage(m_today, record);
    }
    if days >= today_days - 6 {
        add_model_usage(m_7d, record);
    }
    if days >= today_days - 29 {
        add_model_usage(m_30d, record);
    }
}

fn add_model_usage(map: &mut HashMap<String, ModelUsage>, record: &UsageRecord) {
    let key = if record.model.trim().is_empty() {
        "unknown".to_string()
    } else {
        record.model.trim().to_string()
    };
    let entry = map.entry(key.clone()).or_insert_with(|| ModelUsage {
        model: key,
        tokens: 0,
        cost_micros: None,
        cost_complete: true,
    });
    entry.tokens = entry.tokens.saturating_add(record.total_tokens());
    match (&mut entry.cost_micros, record.cost_micros) {
        (Some(total), Some(cost)) => *total = total.saturating_add(cost),
        (None, Some(cost)) => entry.cost_micros = Some(cost),
        (_, None) => entry.cost_complete = false,
    }
}

fn sort_models(map: HashMap<String, ModelUsage>) -> Vec<ModelUsage> {
    let mut list: Vec<ModelUsage> = map.into_values().collect();
    list.sort_by(|a, b| b.tokens.cmp(&a.tokens).then_with(|| a.model.cmp(&b.model)));
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::usage_ledger::append_at;
    use std::io::Write as _;

    #[test]
    fn rfc3339_parser_handles_utc_fractions_and_offsets() {
        let utc = parse_rfc3339_millis("2026-12-15T13:02:53.284Z").unwrap();
        let expected_days = days_from_civil(2026, 12, 15) as u64;
        assert_eq!(
            utc,
            (expected_days * 86_400 + 13 * 3600 + 2 * 60 + 53) * 1000 + 284
        );
        // +08:00 at 21:02:53.284 equals 13:02:53.284Z
        assert_eq!(
            parse_rfc3339_millis("2026-12-15T21:02:53.284+08:00"),
            Some(utc)
        );
        assert_eq!(parse_rfc3339_millis("not-a-timestamp"), None);
    }

    #[test]
    fn pricing_estimates_known_models_and_leaves_opaque_aliases_none() {
        // Claude Sonnet: 1M input = $3.00 = 3_000_000 micros
        assert_eq!(
            estimate_cost_micros("claude-sonnet-4-5", 1_000_000, 0, 0, 0),
            Some(3_000_000)
        );
        // Gateway-prefixed Gemini with suffix
        assert!(
            estimate_cost_micros("anyrouter/gemini-4-neon-cc-format[1m]", 10_000, 500, 20_000, 0)
                .is_some()
        );
        // DeepSeek
        assert!(estimate_cost_micros("deepseek-v4-flash", 100_000, 10_000, 50_000, 0).is_some());
        // Opaque Magpie route alias stays None
        assert_eq!(
            estimate_cost_micros("group/smart", 10_000, 500, 5_000, 0),
            None
        );
    }

    #[test]
    fn collector_aggregates_pi_claude_codex_and_deduplicates_properly() {
        let dir = tempfile::tempdir().unwrap();
        let pi_dir = dir.path().join("pi").join("proj");
        let claude_dir = dir.path().join("claude").join("proj");
        let claude_sub = claude_dir.join("sess").join("subagents");
        let codex_dir = dir.path().join("codex").join("2026").join("12").join("15");
        std::fs::create_dir_all(&pi_dir).unwrap();
        std::fs::create_dir_all(&claude_sub).unwrap();
        std::fs::create_dir_all(&codex_dir).unwrap();

        let today = days_from_civil(2026, 12, 15);
        let ts = "2026-12-15T12:30:00.000Z";
        let ts_ms = parse_rfc3339_millis(ts).unwrap();

        // 1. Pi log: one valid turn (group/smart -> unknown cost) + one aborted turn (ignored)
        //    + one managed tty7 turn also present in usage.jsonl (deduplicated).
        let pi_log = pi_dir.join("session.jsonl");
        std::fs::write(
            &pi_log,
            format!(
                concat!(
                    "{{\"type\":\"message\",\"id\":\"m1\",\"timestamp\":\"{ts}\",\"message\":{{\"role\":\"assistant\",\"provider\":\"magpie\",\"model\":\"group/smart\",\"usage\":{{\"input\":1000,\"output\":200,\"cacheRead\":3000,\"cacheWrite\":0,\"cost\":{{\"total\":0}}}},\"stopReason\":\"stop\"}}}}\n",
                    "{{\"type\":\"message\",\"id\":\"m2\",\"timestamp\":\"{ts}\",\"message\":{{\"role\":\"assistant\",\"provider\":\"magpie\",\"model\":\"group/smart\",\"usage\":{{\"input\":9999,\"output\":999,\"cacheRead\":0,\"cacheWrite\":0}},\"stopReason\":\"aborted\"}}}}\n",
                    "{{\"type\":\"message\",\"id\":\"m3\",\"timestamp\":\"{ts}\",\"message\":{{\"role\":\"assistant\",\"provider\":\"tty7-abc\",\"model\":\"deepseek-v4-flash\",\"usage\":{{\"input\":500,\"output\":100,\"cacheRead\":400,\"cacheWrite\":0,\"cost\":{{\"total\":0.002}}}},\"stopReason\":\"stop\"}}}}\n"
                ),
                ts = ts
            ),
        )
        .unwrap();

        // 2. Claude Code log: 3 lines with the SAME message.id (streaming partial -> final)
        //    plus 1 subagent line with its own message.id.
        let claude_log = claude_dir.join("sess.jsonl");
        std::fs::write(
            &claude_log,
            format!(
                concat!(
                    "{{\"type\":\"assistant\",\"timestamp\":\"{ts}\",\"uuid\":\"u1\",\"message\":{{\"id\":\"msg_1\",\"role\":\"assistant\",\"model\":\"claude-sonnet-4-5\",\"usage\":{{\"input_tokens\":1000,\"output_tokens\":50,\"cache_read_input_tokens\":2000,\"cache_creation_input_tokens\":500}}}}}}\n",
                    "{{\"type\":\"assistant\",\"timestamp\":\"{ts}\",\"uuid\":\"u2\",\"message\":{{\"id\":\"msg_1\",\"role\":\"assistant\",\"model\":\"claude-sonnet-4-5\",\"usage\":{{\"input_tokens\":1000,\"output_tokens\":300,\"cache_read_input_tokens\":2000,\"cache_creation_input_tokens\":500}}}}}}\n",
                    "{{\"type\":\"assistant\",\"timestamp\":\"{ts}\",\"uuid\":\"u3\",\"message\":{{\"id\":\"msg_1\",\"role\":\"assistant\",\"model\":\"claude-sonnet-4-5\",\"usage\":{{\"input_tokens\":1000,\"output_tokens\":300,\"cache_read_input_tokens\":2000,\"cache_creation_input_tokens\":500}}}}}}\n"
                ),
                ts = ts
            ),
        )
        .unwrap();
        let sub_log = claude_sub.join("agent-1.jsonl");
        std::fs::write(
            &sub_log,
            format!(
                "{{\"type\":\"assistant\",\"timestamp\":\"{ts}\",\"uuid\":\"s1\",\"message\":{{\"id\":\"msg_sub\",\"role\":\"assistant\",\"model\":\"claude-haiku-4-5\",\"usage\":{{\"input_tokens\":400,\"output_tokens\":100,\"cache_read_input_tokens\":0,\"cache_creation_input_tokens\":0}}}}}}\n",
                ts = ts
            ),
        )
        .unwrap();

        // 3. Codex log: turn_context sets model, followed by duplicate token_count snapshots.
        let codex_log = codex_dir.join("rollout.jsonl");
        std::fs::write(
            &codex_log,
            format!(
                concat!(
                    "{{\"timestamp\":\"{ts}\",\"type\":\"turn_context\",\"payload\":{{\"model\":\"gpt-5-codex\"}}}}\n",
                    "{{\"timestamp\":\"{ts}\",\"type\":\"event_msg\",\"payload\":{{\"type\":\"token_count\",\"info\":{{\"total_token_usage\":{{\"input_tokens\":10000,\"cached_input_tokens\":6000,\"cache_write_input_tokens\":0,\"output_tokens\":500,\"total_tokens\":10500}},\"last_token_usage\":{{\"input_tokens\":10000,\"cached_input_tokens\":6000,\"cache_write_input_tokens\":0,\"output_tokens\":500,\"total_tokens\":10500}}}}}}}}\n",
                    "{{\"timestamp\":\"{ts}\",\"type\":\"event_msg\",\"payload\":{{\"type\":\"token_count\",\"info\":{{\"total_token_usage\":{{\"input_tokens\":10000,\"cached_input_tokens\":6000,\"cache_write_input_tokens\":0,\"output_tokens\":500,\"total_tokens\":10500}},\"last_token_usage\":{{\"input_tokens\":10000,\"cached_input_tokens\":6000,\"cache_write_input_tokens\":0,\"output_tokens\":500,\"total_tokens\":10500}}}}}}}}\n"
                ),
                ts = ts
            ),
        )
        .unwrap();

        // 4. usage.jsonl: one duplicate of Pi m3 (should be skipped) + one --no-session turn (kept).
        let ledger = dir.path().join("usage.jsonl");
        append_at(
            &ledger,
            &UsageRecord {
                id: "dup-m3".into(),
                timestamp_ms: ts_ms + 2_000,
                day: 20_261_215,
                provider_uuid: "abc".into(),
                provider: "tty7-abc".into(),
                model: "deepseek-v4-flash".into(),
                input_tokens: 500,
                output_tokens: 100,
                cache_read_tokens: 400,
                cache_write_tokens: 0,
                cost_micros: Some(2_000),
            },
        )
        .unwrap();
        append_at(
            &ledger,
            &UsageRecord {
                id: "nosess-1".into(),
                timestamp_ms: ts_ms + 5_000,
                day: 20_261_215,
                provider_uuid: "abc".into(),
                provider: "tty7-abc".into(),
                model: "deepseek-v4-flash".into(),
                input_tokens: 200,
                output_tokens: 50,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                cost_micros: None,
            },
        )
        .unwrap();

        let mut collector = UsageCollector::new(UsageRoots {
            pi_sessions_dir: Some(dir.path().join("pi")),
            claude_projects_dir: Some(dir.path().join("claude")),
            codex_sessions_dir: Some(dir.path().join("codex")),
            ledger_path: Some(ledger),
        });

        let summary = collector.refresh(today, 0);
        let bucket = summary.by_day.get(&today).unwrap();

        // Expected totals:
        // Pi m1: 1000 + 200 + 3000 = 4200
        // Pi m3: 500 + 100 + 400 = 1000 (usage.jsonl dup-m3 deduplicated!)
        // Claude msg_1 (deduped to final 300 out): 1000 + 300 + 2000 + 500 = 3800
        // Claude msg_sub: 400 + 100 = 500
        // Codex (normalized: fresh 4000 + cache_read 6000 + output 500): 10500
        // usage.jsonl nosess-1: 200 + 50 = 250
        // Total = 4200 + 1000 + 3800 + 500 + 10500 + 250 = 20250 across 6 turns!
        assert_eq!(bucket.turns, 6);
        assert_eq!(bucket.total_tokens, 20_250);
        assert_eq!(bucket.cache_read_tokens, 3000 + 400 + 2000 + 6000);
        assert_eq!(bucket.output_tokens, 200 + 100 + 300 + 100 + 500 + 50);

        // group/smart had unknown cost, while all other 5 turns had known/estimated cost:
        // known_cost_micros() is None (incomplete), display_cost_micros() is Some((_, false))!
        assert_eq!(bucket.known_cost_micros(), None);
        let (display_cost, complete) = bucket.display_cost_micros().unwrap();
        assert!(display_cost > 2_000);
        assert!(!complete);

        // Verify incremental append + torn-line safety on Claude log.
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&claude_log)
            .unwrap();
        // Write a partial line without trailing newline: should be deferred, not dropped or broken.
        write!(
            f,
            "{{\"type\":\"assistant\",\"timestamp\":\"{ts}\",\"uuid\":\"u4\",\"message\":{{\"id\":\"msg_2\",\"role\":\"assistant\",\"model\":\"claude-sonnet-4-5\",\"usage\":{{\"input_tokens\":500,\"output_tokens\":100,\"cache_read_input_tokens\":0,\"cache_creation_input_tokens\":0}}}}}}"
        )
        .unwrap();
        f.flush().unwrap();
        let mid = collector.refresh(today, 0);
        assert_eq!(mid.by_day.get(&today).unwrap().total_tokens, 20_250);

        // Now complete the line with `\n`: should pick up exactly +600 tokens.
        writeln!(f).unwrap();
        f.flush().unwrap();
        let after = collector.refresh(today, 0);
        assert_eq!(after.by_day.get(&today).unwrap().total_tokens, 20_850);
        assert_eq!(after.by_day.get(&today).unwrap().turns, 7);
    }
}
