use chrono::{DateTime, Datelike, Duration, Local, NaiveDate};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::core::atomic::write_atomic;
use crate::core::config::{browser_display_name, Source};
use crate::core::model::{
    ago, local_datetime_to_string, parse_local_datetime, range_bounds, weekday_name_day, Block,
    Event, ReadResult,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WebCacheError {
    pub at: String,
    pub message: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WebDay {
    pub read_at: String,
    #[serde(default)]
    pub blocks: Vec<[String; 3]>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WebCache {
    #[serde(default = "one")]
    pub version: i32,
    #[serde(default)]
    pub days: BTreeMap<String, WebDay>,
    #[serde(default)]
    pub last_read_at: Option<String>,
    #[serde(default)]
    pub last_error: Option<WebCacheError>,
}

fn one() -> i32 {
    1
}

impl Default for WebCache {
    fn default() -> Self {
        Self {
            version: 1,
            days: BTreeMap::new(),
            last_read_at: None,
            last_error: None,
        }
    }
}

pub fn web_cache_path(data_dir: &Path, source: &Source) -> PathBuf {
    data_dir.join("web").join(format!("{}.json", source.key()))
}

pub fn load_cache(path: &Path) -> WebCache {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn write_cache(path: &Path, cache: &WebCache) -> std::io::Result<()> {
    let json = serde_json::to_string_pretty(cache).unwrap_or_else(|_| "{}".into());
    write_atomic(path, &json, 0o600)
}

/// Replace cached blocks of every visible day; retain unrelated days for `keep_days`.
pub fn update_cache(
    path: &Path,
    result: &ReadResult,
    now: Option<DateTime<Local>>,
    keep_days: i64,
) -> std::io::Result<WebCache> {
    let now = now.unwrap_or_else(Local::now);
    let mut cache = load_cache(path);
    let now_text = local_datetime_to_string(now);
    for day in &result.days {
        cache.days.insert(
            day.to_string(),
            WebDay {
                read_at: now_text.clone(),
                blocks: Vec::new(),
            },
        );
    }
    for block in &result.blocks {
        let key = block.start.date_naive().to_string();
        if let Some(day) = cache.days.get_mut(&key) {
            day.blocks.push([
                local_datetime_to_string(block.start),
                local_datetime_to_string(block.end),
                block.status.clone(),
            ]);
        }
    }
    let cutoff = (now.date_naive() - Duration::days(keep_days)).to_string();
    cache.days = cache
        .days
        .into_iter()
        .filter(|(day, _)| day.as_str() >= cutoff.as_str())
        .collect();
    cache.last_read_at = Some(now_text);
    cache.last_error = None;
    write_cache(path, &cache)?;
    Ok(cache)
}

pub fn record_error(path: &Path, message: &str) -> std::io::Result<()> {
    let mut cache = load_cache(path);
    cache.last_error = Some(WebCacheError {
        at: local_datetime_to_string(Local::now()),
        message: message.to_string(),
    });
    write_cache(path, &cache)
}

/// Cached blocks touching `[first, first+ndays)` plus, per in-range day, when it was read.
pub fn blocks_in_range(
    cache: &WebCache,
    first: NaiveDate,
    ndays: usize,
) -> (Vec<Block>, BTreeMap<NaiveDate, DateTime<Local>>) {
    let mut blocks = Vec::new();
    let mut read_at = BTreeMap::new();
    for offset in -1i64..ndays as i64 {
        let day = first + Duration::days(offset);
        let Some(entry) = cache.days.get(&day.to_string()) else {
            continue;
        };
        if offset >= 0 {
            if let Ok(at) = parse_local_datetime(&entry.read_at) {
                read_at.insert(day, at);
            }
        }
        for raw in &entry.blocks {
            if let (Ok(start), Ok(end)) =
                (parse_local_datetime(&raw[0]), parse_local_datetime(&raw[1]))
            {
                blocks.push(Block {
                    start,
                    end,
                    status: raw[2].clone(),
                    all_day: false,
                });
            }
        }
    }
    (blocks, read_at)
}

pub struct WebFetch {
    pub events: Vec<Event>,
    pub notices: Vec<String>,
    pub missing: Vec<NaiveDate>,
    pub status: String,
}

/// Convert a web cache into agenda events plus missing-day/freshness notices.
pub fn fetch_web(
    source: &Source,
    data_dir: &Path,
    first: NaiveDate,
    ndays: usize,
    now: Option<DateTime<Local>>,
) -> WebFetch {
    let cache = load_cache(&web_cache_path(data_dir, source));
    let (blocks, read_at) = blocks_in_range(&cache, first, ndays);
    let (range_start, range_end) = range_bounds(first, ndays);
    let events = blocks
        .into_iter()
        .filter(|block| {
            !(source.skip_free && block.status == "free")
                && block.end > range_start
                && block.start < range_end
        })
        .map(|block| {
            Event::new(
                block.start,
                block.end,
                source.label.clone(),
                source.color.clone(),
                source.key(),
                block.status == "tentative",
            )
        })
        .collect();

    let now = now.unwrap_or_else(Local::now);
    let today = now.date_naive();
    let missing: Vec<NaiveDate> = (0..ndays as i64)
        .map(|i| first + Duration::days(i))
        .filter(|day| day.weekday().num_days_from_monday() < 5 && !read_at.contains_key(day))
        .collect();
    let browser = browser_display_name(&source.browser);
    let tail = cache
        .last_error
        .as_ref()
        .map(|err| format!(" Last attempt: {}.", err.message))
        .unwrap_or_default();
    let mut notices = Vec::new();
    if !missing.is_empty() {
        let mut names = missing
            .iter()
            .take(5)
            .map(|day| weekday_name_day(*day))
            .collect::<Vec<_>>()
            .join(", ");
        if missing.len() > 5 {
            names.push('…');
        }
        notices.push(format!(
            "{}: not read for {names}. Show that week in {browser} and press Refresh.{tail}",
            source.label
        ));
    }
    let current: Vec<DateTime<Local>> = (0..ndays as i64)
        .map(|i| first + Duration::days(i))
        .filter(|day| *day >= today)
        .filter_map(|day| read_at.get(&day).copied())
        .collect();
    if let Some(oldest) = current.iter().min().copied() {
        let max_age = Duration::minutes(source.max_age_minutes);
        if now - oldest > max_age {
            notices.push(format!(
                "{}: last read {} ({}) ago, may be out of date. Keep it as the front tab in {}, or press Refresh.{}",
                source.label,
                oldest.format("%a %H:%M"),
                ago(now - oldest),
                browser,
                tail
            ));
        }
    }
    let mut status = cache
        .last_read_at
        .as_deref()
        .and_then(|value| parse_local_datetime(value).ok())
        .map(|at| format!("read {}", at.format("%a %H:%M")))
        .unwrap_or_else(|| "never read".into());
    if cache.last_error.is_some() {
        status.push_str(" · last attempt failed");
    }
    WebFetch {
        events,
        notices,
        missing,
        status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn update_replace_visible_days_and_reads_previous_evening() {
        let root = std::env::temp_dir().join(format!("cwr-webcache-test-{}", std::process::id()));
        let path = root.join("cache.json");
        let day = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
        let start = parse_local_datetime("2026-12-04T09:00:00+01:00").unwrap();
        let mut days = BTreeSet::new();
        days.insert(day);
        let result = ReadResult {
            blocks: vec![Block {
                start,
                end: start + Duration::hours(1),
                status: "busy".into(),
                all_day: false,
            }],
            days,
            unparsed: 0,
            month_years: BTreeSet::new(),
        };
        update_cache(&path, &result, Some(start), 45).unwrap();
        let cache = load_cache(&path);
        let (blocks, read_at) = blocks_in_range(&cache, day, 1);
        assert_eq!(blocks.len(), 1);
        assert_eq!(read_at.len(), 1);
        let _ = fs::remove_dir_all(root);
    }
}
