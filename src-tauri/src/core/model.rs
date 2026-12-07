use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, NaiveTime, TimeZone};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub mod datetime_minutes {
    use super::parse_local_datetime;
    use chrono::{DateTime, Local};
    use serde::{Deserializer, Serializer};

    pub fn serialize<S>(dt: &DateTime<Local>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&dt.format("%Y-%m-%dT%H:%M%:z").to_string())
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<DateTime<Local>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        parse_local_datetime(&s).map_err(serde::de::Error::custom)
    }
    use serde::Deserialize;
}

pub mod datetime_seconds {
    use super::parse_local_datetime;
    use chrono::{DateTime, Local};
    use serde::{Deserializer, Serializer};

    pub fn serialize<S>(dt: &DateTime<Local>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&dt.format("%Y-%m-%dT%H:%M:%S%:z").to_string())
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<DateTime<Local>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        parse_local_datetime(&s).map_err(serde::de::Error::custom)
    }
    use serde::Deserialize;
}

pub fn parse_local_datetime(value: &str) -> Result<DateTime<Local>, String> {
    DateTime::parse_from_rfc3339(value)
        .map(|dt| dt.with_timezone(&Local))
        .map_err(|err| format!("invalid datetime {value:?}: {err}"))
}

pub fn local_datetime_to_string(dt: DateTime<Local>) -> String {
    dt.format("%Y-%m-%dT%H:%M:%S%:z").to_string()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    #[serde(with = "datetime_seconds")]
    pub start: DateTime<Local>,
    #[serde(with = "datetime_seconds")]
    pub end: DateTime<Local>,
    /// busy | tentative | free | other
    pub status: String,
    #[serde(default)]
    pub all_day: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebCalendarView {
    Workweek,
    Week,
    Month,
}

impl WebCalendarView {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "workweek" => Some(Self::Workweek),
            "week" => Some(Self::Week),
            "month" => Some(Self::Month),
            _ => None,
        }
    }
}

/// The period the dashboard is displaying and that a manual refresh should
/// mirror in Outlook Web before scraping it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebSyncTarget {
    pub view: WebCalendarView,
    /// For week views any day in the target week; for month view any day in
    /// the target month. Normalization happens in the navigation code.
    pub date: NaiveDate,
}

impl WebSyncTarget {
    pub fn monday(&self) -> NaiveDate {
        self.date - Duration::days(self.date.weekday().num_days_from_monday() as i64)
    }

    pub fn month_index(&self) -> i32 {
        self.date.year() * 12 + self.date.month() as i32 - 1
    }

    pub fn describe(&self) -> String {
        match self.view {
            WebCalendarView::Month => self.date.format("%B %Y").to_string(),
            _ => format!("week of {}", self.monday().format("%Y-%m-%d")),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ReadResult {
    pub blocks: Vec<Block>,
    /// Days visible in the read view, even when empty.
    pub days: BTreeSet<NaiveDate>,
    pub unparsed: usize,
    /// (year, month) month-grid headings seen.
    pub month_years: BTreeSet<(i32, u32)>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct Event {
    #[serde(with = "datetime_minutes")]
    pub start: DateTime<Local>,
    #[serde(with = "datetime_minutes")]
    pub end: DateTime<Local>,
    pub label: String,
    pub color: String,
    pub source: String,
    pub tentative: bool,
    #[serde(default)]
    pub all_day: bool,
    pub overlap: bool,
    pub overlaps_with: Vec<String>,
}

impl Event {
    pub fn new(
        start: DateTime<Local>,
        end: DateTime<Local>,
        label: impl Into<String>,
        color: impl Into<String>,
        source: impl Into<String>,
        tentative: bool,
    ) -> Self {
        Self {
            start,
            end,
            label: label.into(),
            color: color.into(),
            source: source.into(),
            tentative,
            all_day: false,
            overlap: false,
            overlaps_with: Vec::new(),
        }
    }

    pub fn with_all_day(mut self, all_day: bool) -> Self {
        self.all_day = all_day;
        self
    }

    pub fn time_range(&self, day: Option<NaiveDate>) -> String {
        if self.all_day {
            return "all day".to_string();
        }
        let (mut start, mut end) = (self.start, self.end);
        let mut end_text = None;
        if let Some(day) = day {
            let (ds, de) = day_bounds(day);
            start = start.max(ds);
            end = end.min(de);
            if self.end > de {
                end_text = Some("24:00".to_string());
            }
        }
        format!(
            "{}-{}",
            start.format("%H:%M"),
            end_text.unwrap_or_else(|| end.format("%H:%M").to_string())
        )
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct Agenda {
    pub start: NaiveDate,
    pub days: usize,
    #[serde(with = "datetime_seconds")]
    pub generated: DateTime<Local>,
    pub events: Vec<Event>,
    pub notices: Vec<String>,
    pub sources: Vec<serde_json::Value>,
    pub missing: BTreeMap<String, Vec<String>>,
}

impl Agenda {
    pub fn new(
        start: NaiveDate,
        days: usize,
        events: Vec<Event>,
        notices: Vec<String>,
        sources: Vec<serde_json::Value>,
        missing: BTreeMap<String, Vec<String>>,
    ) -> Self {
        Self {
            start,
            days,
            generated: Local::now(),
            events,
            notices,
            sources,
            missing,
        }
    }
}

pub fn day_bounds(day: NaiveDate) -> (DateTime<Local>, DateTime<Local>) {
    let start_naive = day.and_time(NaiveTime::MIN);
    let start = Local
        .from_local_datetime(&start_naive)
        .single()
        .unwrap_or_else(|| {
            Local
                .from_local_datetime(&start_naive)
                .earliest()
                .expect("valid day start")
        });
    let next = day + Duration::days(1);
    let end_naive = next.and_time(NaiveTime::MIN);
    let end = Local
        .from_local_datetime(&end_naive)
        .single()
        .unwrap_or_else(|| {
            Local
                .from_local_datetime(&end_naive)
                .earliest()
                .expect("valid day end")
        });
    (start, end)
}

pub fn range_bounds(first: NaiveDate, ndays: usize) -> (DateTime<Local>, DateTime<Local>) {
    let last = first + Duration::days(ndays.saturating_sub(1) as i64);
    (day_bounds(first).0, day_bounds(last).1)
}

/// Dedupe exact (start,end,label), sort chronologically, and flag overlaps.
pub fn finalize(events: Vec<Event>) -> Vec<Event> {
    let mut seen = HashSet::new();
    let mut unique = Vec::new();
    for mut ev in events {
        let key = (ev.start, ev.end, ev.label.clone());
        if seen.insert(key) {
            ev.overlap = false;
            ev.overlaps_with.clear();
            unique.push(ev);
        }
    }
    unique.sort_by(|a, b| (a.start, a.end, &a.label).cmp(&(b.start, b.end, &b.label)));

    for i in 0..unique.len() {
        for j in (i + 1)..unique.len() {
            if unique[j].start >= unique[i].end {
                break;
            }
            if unique[i].all_day || unique[j].all_day {
                continue;
            }
            if unique[i].start < unique[j].end {
                let bi = unique[j].label.clone();
                let ai = unique[i].label.clone();
                if !unique[i].overlaps_with.contains(&bi) {
                    unique[i].overlaps_with.push(bi);
                }
                if !unique[j].overlaps_with.contains(&ai) {
                    unique[j].overlaps_with.push(ai);
                }
            }
        }
    }
    for ev in &mut unique {
        ev.overlaps_with.sort();
        ev.overlaps_with.dedup();
        ev.overlap = !ev.overlaps_with.is_empty();
    }
    unique
}

pub fn ago(delta: Duration) -> String {
    let mins = delta.num_minutes();
    if mins < 60 {
        format!("{mins}m")
    } else if mins < 48 * 60 {
        format!("{}h{:02}m", mins / 60, mins % 60)
    } else {
        format!("{}d", mins / 1440)
    }
}

pub fn weekday_name_day(day: NaiveDate) -> String {
    format!("{} {}", day.format("%a"), day.day())
}
