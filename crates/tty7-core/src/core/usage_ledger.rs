//! Minimal append-only usage ledger for managed Pi responses.
//!
//! This is deliberately not a billing system. It stores one line per completed
//! assistant response, with only the fields the sidebar needs. Cost is optional:
//! tty7 currently has no reliable price table, so an unknown cost stays unknown
//! instead of being reported as zero.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::core::managed_pi;
pub use crate::core::usage_sources::{
    UsageCollector, UsageRoots, estimate_cost_micros, parse_rfc3339_millis,
};

/// Days since Unix epoch for a civil date (Howard Hinnant's inverse).
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct UsageRecord {
    /// Stable request/turn id. Written by the managed Pi bridge and used to
    /// drop duplicate notifications from retries or repeated observers.
    pub id: String,
    pub timestamp_ms: u64,
    /// Local calendar day as `YYYYMMDD` (or `days_from_civil` in older rows).
    /// Stored because the sidebar groups by the user's calendar, not UTC.
    pub day: i64,
    pub provider_uuid: String,
    pub provider: String,
    pub model: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    /// Micro-dollars, when tty7 or the provider actually knows the price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_micros: Option<u64>,
}

impl UsageRecord {
    pub fn total_tokens(&self) -> u64 {
        self.input_tokens
            .saturating_add(self.output_tokens)
            .saturating_add(self.cache_read_tokens)
            .saturating_add(self.cache_write_tokens)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DailyUsage {
    /// Days since Unix epoch, in local calendar time.
    pub day: i64,
    pub total_tokens: u64,
    pub cost_micros: Option<u64>,
    pub cost_complete: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UsageBucket {
    pub total_tokens: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub turns: u64,
    pub cost_micros: Option<u64>,
    pub cost_complete: bool,
}

impl UsageBucket {
    pub fn record(&mut self, record: &UsageRecord) {
        if self.turns == 0 {
            self.cost_complete = true;
        }
        self.turns = self.turns.saturating_add(1);
        self.total_tokens = self.total_tokens.saturating_add(record.total_tokens());
        self.input_tokens = self.input_tokens.saturating_add(record.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(record.output_tokens);
        self.cache_read_tokens = self
            .cache_read_tokens
            .saturating_add(record.cache_read_tokens);
        self.cache_write_tokens = self
            .cache_write_tokens
            .saturating_add(record.cache_write_tokens);
        match (&mut self.cost_micros, record.cost_micros) {
            (Some(total), Some(cost)) => *total = total.saturating_add(cost),
            (None, Some(cost)) => self.cost_micros = Some(cost),
            (_, None) => self.cost_complete = false,
        }
    }

    pub fn merge(&mut self, other: &UsageBucket) {
        if other.turns == 0 {
            return;
        }
        if self.turns == 0 {
            *self = *other;
            return;
        }
        self.turns = self.turns.saturating_add(other.turns);
        self.total_tokens = self.total_tokens.saturating_add(other.total_tokens);
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.cache_read_tokens = self
            .cache_read_tokens
            .saturating_add(other.cache_read_tokens);
        self.cache_write_tokens = self
            .cache_write_tokens
            .saturating_add(other.cache_write_tokens);
        self.cost_complete = self.cost_complete && other.cost_complete;
        match (&mut self.cost_micros, other.cost_micros) {
            (Some(total), Some(cost)) => *total = total.saturating_add(cost),
            (None, Some(cost)) => self.cost_micros = Some(cost),
            (_, None) => {}
        }
    }

    /// Complete known spend in micro-dollars, or `None` if any turn lacked a price.
    pub fn known_cost_micros(&self) -> Option<u64> {
        if self.turns == 0 || !self.cost_complete {
            return None;
        }
        self.cost_micros
    }

    /// Known or estimated spend in micro-dollars along with whether every turn in
    /// the bucket was priced. Returns `None` only when no turn had a price.
    pub fn display_cost_micros(&self) -> Option<(u64, bool)> {
        if self.turns == 0 {
            return None;
        }
        self.cost_micros.map(|micros| (micros, self.cost_complete))
    }

    /// Rounded percentage of total tokens served from cache read (0..=100).
    pub fn cache_hit_pct(&self) -> u8 {
        if self.total_tokens == 0 {
            return 0;
        }
        ((self.cache_read_tokens as f64 / self.total_tokens as f64) * 100.0)
            .round()
            .clamp(0.0, 100.0) as u8
    }

    /// Non-cached input tokens (fresh input + cache write) so
    /// `cache_read_tokens + non_cache_input_tokens() + output_tokens == total_tokens`.
    pub fn non_cache_input_tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.cache_write_tokens)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelUsage {
    pub model: String,
    pub tokens: u64,
    pub cost_micros: Option<u64>,
    pub cost_complete: bool,
}

impl ModelUsage {
    pub fn known_cost_micros(&self) -> Option<u64> {
        self.cost_complete.then_some(self.cost_micros).flatten()
    }

    pub fn display_cost_micros(&self) -> Option<(u64, bool)> {
        self.cost_micros.map(|micros| (micros, self.cost_complete))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsageSummary {
    /// Local-day buckets keyed by epoch day (up to 60 days ending at today).
    pub by_day: std::collections::BTreeMap<i64, UsageBucket>,
    /// Today's 12 two-hour local buckets (`00:00`..`22:00`).
    pub today_hours: [UsageBucket; 12],
    /// Ranked model totals for today, last 7 days, and last 30 days.
    pub models_today: Vec<ModelUsage>,
    pub models_7d: Vec<ModelUsage>,
    pub models_30d: Vec<ModelUsage>,
}

pub fn ledger_path() -> Option<PathBuf> {
    Some(managed_pi::control_dir().ok()?.join("usage.jsonl"))
}

pub fn append_at(path: &Path, record: &UsageRecord) -> std::io::Result<()> {
    use std::io::Write as _;
    if record.id.is_empty() || record.id.len() > 256 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid usage record id",
        ));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    let mut line = serde_json::to_vec(record)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    line.push(b'\n');
    file.write_all(&line)
}

fn valid_ymd(value: i64) -> Option<(i64, i64, i64)> {
    if !(19_000_101..20_991_231).contains(&value) {
        return None;
    }
    let year = value / 10_000;
    let month = (value / 100) % 100;
    let day = value % 100;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let next = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let month_start = days_from_civil(year, month, 1);
    let next_start = days_from_civil(next.0, next.1, 1);
    (month_start..next_start)
        .contains(&days_from_civil(year, month, day))
        .then_some((year, month, day))
}

pub(crate) fn for_each_record_in_window(
    path: &Path,
    today_days: i64,
    span_days: i64,
    mut visit: impl FnMut(i64, &UsageRecord),
) {
    use std::io::Read as _;
    const MAX_LEDGER_BYTES: u64 = 16 * 1024 * 1024;
    let Ok(metadata) = std::fs::metadata(path) else {
        return;
    };
    let start_offset = metadata.len().saturating_sub(MAX_LEDGER_BYTES);
    let Ok(mut file) = std::fs::File::open(path) else {
        return;
    };
    if start_offset > 0
        && std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(start_offset)).is_err()
    {
        return;
    }
    let mut bytes = Vec::new();
    if file
        .take(MAX_LEDGER_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return;
    }
    if start_offset > 0 {
        if let Some(pos) = bytes.iter().position(|byte| *byte == b'\n') {
            bytes.drain(..=pos);
        } else {
            return;
        }
    }
    let min_day = today_days - span_days + 1;
    let mut seen = std::collections::HashSet::new();
    for line in bytes.split(|byte| *byte == b'\n') {
        if line.is_empty() {
            continue;
        }
        let Ok(record) = serde_json::from_slice::<UsageRecord>(line) else {
            continue;
        };
        if !seen.insert(record.id.clone()) {
            continue;
        }
        let days = if let Some((year, month, day)) = valid_ymd(record.day) {
            days_from_civil(year, month, day)
        } else if record.day > 1_000_000 {
            continue;
        } else {
            record.day
        };
        if days < min_day || days > today_days {
            continue;
        }
        visit(days, &record);
    }
}

/// Read the bounded ledger into local-day aggregates. Malformed lines are
/// skipped: a torn append must never make the sidebar disappear.
pub fn daily_at(path: &Path, today_days: i64, span_days: i64) -> Vec<DailyUsage> {
    let mut by_day: std::collections::BTreeMap<i64, DailyUsage> = std::collections::BTreeMap::new();
    for_each_record_in_window(path, today_days, span_days, |days, record| {
        let entry = by_day.entry(days).or_insert(DailyUsage {
            day: days,
            cost_complete: true,
            ..DailyUsage::default()
        });
        entry.total_tokens = entry.total_tokens.saturating_add(record.total_tokens());
        match (&mut entry.cost_micros, record.cost_micros) {
            (Some(total), Some(cost)) => *total = total.saturating_add(cost),
            (None, Some(cost)) => entry.cost_micros = Some(cost),
            (_, None) => entry.cost_complete = false,
        }
    });
    by_day.into_values().collect()
}

fn add_model_usage(map: &mut std::collections::HashMap<String, ModelUsage>, record: &UsageRecord) {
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

fn sort_models(map: std::collections::HashMap<String, ModelUsage>) -> Vec<ModelUsage> {
    let mut list: Vec<ModelUsage> = map.into_values().collect();
    list.sort_by(|a, b| b.tokens.cmp(&a.tokens).then_with(|| a.model.cmp(&b.model)));
    list
}

/// Read the bounded ledger into rich rollups for the sidebar usage dock and
/// inspector popover: 60 days of daily buckets (for 30d + prior-30d delta),
/// today's 12 two-hour local buckets, and ranked model breakdowns.
pub fn summary_at(path: &Path, today_days: i64, local_offset_secs: i64) -> UsageSummary {
    const SPAN_DAYS: i64 = 60;
    let mut summary = UsageSummary::default();
    let mut m_today = std::collections::HashMap::new();
    let mut m_7d = std::collections::HashMap::new();
    let mut m_30d = std::collections::HashMap::new();

    for_each_record_in_window(path, today_days, SPAN_DAYS, |days, record| {
        summary.by_day.entry(days).or_default().record(record);
        if days == today_days {
            let local_sec = (record.timestamp_ms / 1000) as i64 + local_offset_secs;
            let bucket = (local_sec.rem_euclid(86_400) / 7_200) as usize;
            if bucket < summary.today_hours.len() {
                summary.today_hours[bucket].record(record);
            }
            add_model_usage(&mut m_today, record);
        }
        if days >= today_days - 6 {
            add_model_usage(&mut m_7d, record);
        }
        if days >= today_days - 29 {
            add_model_usage(&mut m_30d, record);
        }
    });

    summary.models_today = sort_models(m_today);
    summary.models_7d = sort_models(m_7d);
    summary.models_30d = sort_models(m_30d);
    summary
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_aggregate_by_day_and_deduplicate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("usage.jsonl");
        let base = 1_700_000_000_000u64;
        for id in ["a", "a", "b"] {
            append_at(
                &path,
                &UsageRecord {
                    id: id.to_string(),
                    timestamp_ms: base,
                    day: 20_260_115,
                    provider_uuid: "p".into(),
                    provider: "openai".into(),
                    model: "m".into(),
                    input_tokens: 10,
                    output_tokens: 2,
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                    cost_micros: Some(250),
                },
            )
            .unwrap();
        }
        let today = 20_468; // 2026-01-15
        let days = daily_at(&path, today, 2);
        assert_eq!(days.len(), 1);
        assert_eq!(days[0].total_tokens, 24);
        assert_eq!(days[0].cost_micros, Some(500));
        assert!(days[0].cost_complete);
    }

    #[test]
    fn mixed_known_and_unknown_cost_is_not_reported_as_complete() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("usage.jsonl");
        for (id, cost) in [("known", Some(200)), ("unknown", None)] {
            append_at(
                &path,
                &UsageRecord {
                    id: id.into(),
                    timestamp_ms: 1_700_000_000_000,
                    day: 20_231_115,
                    provider_uuid: "p".into(),
                    provider: "openai".into(),
                    model: "m".into(),
                    input_tokens: 1,
                    output_tokens: 0,
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                    cost_micros: cost,
                },
            )
            .unwrap();
        }
        let day = daily_at(&path, 19_676, 1).pop().unwrap();
        assert_eq!(day.cost_micros, Some(200));
        assert!(!day.cost_complete);
    }

    #[test]
    fn unknown_cost_stays_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("usage.jsonl");
        append_at(
            &path,
            &UsageRecord {
                id: "a".into(),
                timestamp_ms: 1_700_000_000_000,
                day: 20_231_115,
                provider_uuid: "p".into(),
                provider: "openai".into(),
                model: "m".into(),
                input_tokens: 4,
                output_tokens: 1,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                cost_micros: None,
            },
        )
        .unwrap();
        let today = 19_676; // 2023-11-15
        assert_eq!(daily_at(&path, today, 1)[0].cost_micros, None);
    }

    #[test]
    fn summary_at_aggregates_hours_composition_and_models() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("usage.jsonl");
        let today = days_from_civil(2026, 12, 13);
        let day_start_sec = today * 86_400;
        // Two records today at 14:30 UTC (bucket 7) and 16:10 UTC (bucket 8)
        append_at(
            &path,
            &UsageRecord {
                id: "t1".into(),
                timestamp_ms: ((day_start_sec + 14 * 3600 + 1800) as u64) * 1000,
                day: 20_261_213,
                provider_uuid: "p1".into(),
                provider: "anthropic".into(),
                model: "claude-opus-4".into(),
                input_tokens: 200,
                output_tokens: 100,
                cache_read_tokens: 700,
                cache_write_tokens: 0,
                cost_micros: Some(500_000),
            },
        )
        .unwrap();
        append_at(
            &path,
            &UsageRecord {
                id: "t2".into(),
                timestamp_ms: ((day_start_sec + 16 * 3600 + 600) as u64) * 1000,
                day: 20_261_213,
                provider_uuid: "p1".into(),
                provider: "anthropic".into(),
                model: "claude-sonnet-4".into(),
                input_tokens: 100,
                output_tokens: 50,
                cache_read_tokens: 350,
                cache_write_tokens: 0,
                cost_micros: Some(120_000),
            },
        )
        .unwrap();
        // One record 10 days ago (included in 30d, excluded from 7d)
        append_at(
            &path,
            &UsageRecord {
                id: "old".into(),
                timestamp_ms: (((today - 10) * 86_400 + 3600) as u64) * 1000,
                day: 20_261_203,
                provider_uuid: "p2".into(),
                provider: "openai".into(),
                model: "codex-mini".into(),
                input_tokens: 400,
                output_tokens: 100,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                cost_micros: Some(90_000),
            },
        )
        .unwrap();

        let summary = summary_at(&path, today, 0);
        let today_bucket = summary.by_day.get(&today).unwrap();
        assert_eq!(today_bucket.total_tokens, 1500);
        assert_eq!(today_bucket.turns, 2);
        assert_eq!(today_bucket.cache_hit_pct(), 70);
        assert_eq!(today_bucket.known_cost_micros(), Some(620_000));
        assert_eq!(summary.today_hours[7].total_tokens, 1000);
        assert_eq!(summary.today_hours[8].total_tokens, 500);

        assert_eq!(summary.models_today.len(), 2);
        assert_eq!(summary.models_today[0].model, "claude-opus-4");
        assert_eq!(summary.models_7d.len(), 2);
        assert_eq!(summary.models_30d.len(), 3);
        assert_eq!(summary.models_30d[2].model, "codex-mini");
    }
}
