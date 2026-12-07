//! Pure parsing of Outlook Web accessibility labels. Event titles and other text are discarded;
//! only start/end/status are returned.

use chrono::{Datelike, Duration, Local, NaiveDate, NaiveTime, TimeZone};
use regex::Regex;
use std::collections::BTreeSet;
use std::sync::LazyLock;

use crate::core::model::Block;

const MONTHS_EN: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];
const MONTHS_NL: [&str; 12] = [
    "januari",
    "februari",
    "maart",
    "april",
    "mei",
    "juni",
    "juli",
    "augustus",
    "september",
    "oktober",
    "november",
    "december",
];

fn month_number(name: &str) -> Option<u32> {
    let lower = name.to_ascii_lowercase();
    if let Some(i) = MONTHS_EN.iter().position(|m| *m == lower) {
        return Some(i as u32 + 1);
    }
    if let Some(i) = MONTHS_NL.iter().position(|m| *m == lower) {
        return Some(i as u32 + 1);
    }
    MONTHS_EN
        .iter()
        .position(|m| m[..3] == lower)
        .map(|i| i as u32 + 1)
}

fn month_re() -> String {
    let mut names: Vec<String> = MONTHS_EN
        .iter()
        .chain(MONTHS_NL.iter())
        .map(|s| s.to_string())
        .collect();
    names.extend(MONTHS_EN.iter().map(|m| m[..3].to_string()));
    names.sort_by_key(|b| std::cmp::Reverse(b.len()));
    names.dedup();
    names.join("|")
}

fn day_re() -> &'static str {
    "monday|tuesday|wednesday|thursday|friday|saturday|sunday|maandag|dinsdag|woensdag|donderdag|vrijdag|zaterdag|zondag"
}

static EVENT_RE: LazyLock<Regex> = LazyLock::new(|| {
    let months = month_re();
    let days = day_re();
    Regex::new(&format!(
        r"(?i),\s*(?P<h1>\d{{1,2}})[:.](?P<mi1>\d{{2}})\s+(?:to|tot|-|–)\s+(?P<h2>\d{{1,2}})[:.](?P<mi2>\d{{2}}),\s*(?:{days}),?\s+(?:(?P<m1>{months})\s+(?P<d1>\d{{1,2}}),?\s+(?P<y1>\d{{4}})|(?P<d2>\d{{1,2}})\s+(?P<m2>{months}),?\s+(?P<y2>\d{{4}}))"
    ))
    .expect("valid Outlook event regex")
});

static EVENT_RE2: LazyLock<Regex> = LazyLock::new(|| {
    let months = month_re();
    let days = day_re();
    Regex::new(&format!(
        r"(?i),\s*(?:{days}),?\s+(?:(?P<m1>{months})\s+(?P<d1>\d{{1,2}}),?\s+(?P<y1>\d{{4}})|(?P<d2>\d{{1,2}})\s+(?P<m2>{months}),?\s+(?P<y2>\d{{4}}))\s*,?\s*(?P<h1>\d{{1,2}})[:.](?P<mi1>\d{{2}})\s+(?:to|tot|-|–)\s+(?P<h2>\d{{1,2}})[:.](?P<mi2>\d{{2}})"
    ))
    .expect("valid Outlook month event regex")
});

pub static MONTH_YEAR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)^\s*(?:(?P<m1>{0})\s+(?P<y1>\d{{4}})|(?P<y2>\d{{4}})\s+(?P<m2>{0}))(?:\s*,.*)?\s*$",
        month_re()
    ))
    .expect("valid month-year regex")
});

static STATUS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i),\s*(busy|tentative|free|away|working elsewhere|out of office|bezet|voorlopig|beschikbaar|vrij|afwezig|elders aan het werk|niet op kantoor|buiten kantoor)\s*(?:,|$)",
    )
    .expect("valid status regex")
});

static CANCELLED_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*(canceled|cancelled|geannuleerd|declined|geweigerd)\s*:")
        .expect("valid cancelled regex")
});

static HEADER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)^\s*(?:(?P<m1>{})\s+(?P<d1>\d{{1,2}})|(?P<d2>\d{{1,2}})\s+(?P<m2>{}))\s*,",
        month_re(),
        month_re()
    ))
    .expect("valid day header regex")
});

pub fn norm_status(status: Option<&str>) -> String {
    let Some(status) = status else {
        return "busy".into();
    };
    match status.to_ascii_lowercase().as_str() {
        "free" | "beschikbaar" | "vrij" => "free".into(),
        "tentative" | "voorlopig" => "tentative".into(),
        _ => "busy".into(),
    }
}

fn local_dt(date: NaiveDate, hour: u32, minute: u32) -> chrono::DateTime<Local> {
    let naive = date.and_time(NaiveTime::from_hms_opt(hour, minute, 0).unwrap_or(NaiveTime::MIN));
    Local
        .from_local_datetime(&naive)
        .single()
        .or_else(|| Local.from_local_datetime(&naive).earliest())
        .expect("valid local datetime")
}

/// Return the time block described by an Outlook Web event label, or None.
pub fn parse_event_label(label: &str) -> Option<Block> {
    if CANCELLED_RE.is_match(label) {
        return None;
    }
    let caps = EVENT_RE
        .captures(label)
        .or_else(|| EVENT_RE2.captures(label))?;
    let match_end = caps.get(0).map(|m| m.end()).unwrap_or(0);

    let num = |name: &str| caps.name(name)?.as_str().parse::<u32>().ok();
    let h1 = num("h1")?;
    let mi1 = num("mi1")?;
    let h2 = num("h2")?;
    let mi2 = num("mi2")?;
    let month_name = caps.name("m1").or_else(|| caps.name("m2"))?.as_str();
    let month = month_number(month_name)?;
    let day = num("d1").or_else(|| num("d2"))?;
    let year = num("y1").or_else(|| num("y2"))? as i32;
    let date = NaiveDate::from_ymd_opt(year, month, day)?;
    let start = local_dt(date, h1, mi1);
    let mut end = local_dt(date, h2 % 24, mi2);
    if end <= start {
        end += Duration::days(1);
    }
    let tail = &label[match_end.min(label.len())..];
    let status = STATUS_RE
        .captures(tail)
        .and_then(|c| c.get(1))
        .map(|m| norm_status(Some(m.as_str())))
        .unwrap_or_else(|| norm_status(None));
    Some(Block {
        start,
        end,
        status,
        all_day: false,
    })
}

/// Parse an Outlook day header without a year, choosing the closest year to `today`.
pub fn parse_day_header(text: &str, today: NaiveDate) -> Option<NaiveDate> {
    if EVENT_RE.is_match(text) {
        return None;
    }
    let caps = HEADER_RE.captures(text)?;
    let month_name = caps.name("m1").or_else(|| caps.name("m2"))?.as_str();
    let month = month_number(month_name)?;
    let day = caps
        .name("d1")
        .or_else(|| caps.name("d2"))?
        .as_str()
        .parse::<u32>()
        .ok()?;
    [today.year() - 1, today.year(), today.year() + 1]
        .into_iter()
        .filter_map(|year| NaiveDate::from_ymd_opt(year, month, day))
        .min_by_key(|date| (*date - today).num_days().abs())
}

/// Every day a month grid shows: the full Mon-Sun weeks containing any day of the month.
pub fn month_grid_days(year: i32, month: u32) -> BTreeSet<NaiveDate> {
    let Some(first) = NaiveDate::from_ymd_opt(year, month, 1) else {
        return BTreeSet::new();
    };
    let next_month = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)
    };
    let Some(next_month) = next_month else {
        return BTreeSet::new();
    };
    let last = next_month - Duration::days(1);
    let start = first - Duration::days(first.weekday().num_days_from_monday() as i64);
    let end = last + Duration::days((6 - last.weekday().num_days_from_monday()) as i64);
    let mut days = BTreeSet::new();
    let mut day = start;
    while day <= end {
        days.insert(day);
        day += Duration::days(1);
    }
    days
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_english_week_label() {
        let block = parse_event_label(
            "Some private title, 09:00 to 09:15, Friday, December 04, 2026, busy, more text",
        )
        .unwrap();
        assert_eq!(
            block.start.format("%Y-%m-%d %H:%M").to_string(),
            "2026-12-04 09:00"
        );
        assert_eq!(
            block.end.format("%Y-%m-%d %H:%M").to_string(),
            "2026-12-04 09:15"
        );
        assert_eq!(block.status, "busy");
    }

    #[test]
    fn parses_dutch_month_label_and_free() {
        let block =
            parse_event_label("Privé, vrijdag 4 december 2026, 09.00 tot 10.00, vrij").unwrap();
        assert_eq!(block.status, "free");
        assert_eq!(block.end.format("%H:%M").to_string(), "10:00");
    }

    #[test]
    fn discards_cancelled() {
        assert!(
            parse_event_label("Cancelled: x, 09:00 to 10:00, Friday, December 04, 2026").is_none()
        );
    }

    #[test]
    fn month_grid_covers_monday_weeks() {
        let days = month_grid_days(2026, 12);
        assert!(days.contains(&NaiveDate::from_ymd_opt(2026, 11, 30).unwrap()));
        assert!(days.contains(&NaiveDate::from_ymd_opt(2027, 1, 3).unwrap()));
        assert_eq!(days.len(), 35);
    }
}
