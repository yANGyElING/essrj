//! Minimal append-only usage ledger for managed Pi responses.
//!
//! This is deliberately not a billing system. It stores one line per completed
//! assistant response, with only the fields the sidebar needs. Cost is optional:
//! tty7 currently has no reliable price table, so an unknown cost stays unknown
//! instead of being reported as zero.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::core::managed_pi;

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

/// Read the bounded ledger into local-day aggregates. Malformed lines are
/// skipped: a torn append must never make the sidebar disappear.
pub fn daily_at(path: &Path, today_days: i64, span_days: i64) -> Vec<DailyUsage> {
    use std::io::Read as _;
    const MAX_LEDGER_BYTES: u64 = 16 * 1024 * 1024;
    let Ok(metadata) = std::fs::metadata(path) else {
        return Vec::new();
    };
    let start_offset = metadata.len().saturating_sub(MAX_LEDGER_BYTES);
    let Ok(mut file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    if start_offset > 0
        && std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(start_offset)).is_err()
    {
        return Vec::new();
    }
    let mut bytes = Vec::new();
    if file
        .take(MAX_LEDGER_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return Vec::new();
    }
    if start_offset > 0 {
        if let Some(pos) = bytes.iter().position(|byte| *byte == b'\n') {
            bytes.drain(..=pos);
        } else {
            return Vec::new();
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut by_day: std::collections::BTreeMap<i64, DailyUsage> = std::collections::BTreeMap::new();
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
        if days < today_days - span_days + 1 || days > today_days {
            continue;
        }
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
    }
    by_day.into_values().collect()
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
}
