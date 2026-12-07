//! macOS-slice facade over the canonical pure parser in `core::outllabels`.
//!
//! The parser itself is owned by dev-core. These narrow adapters keep the
//! native AX reader independent from core's exact representation while it is
//! integrated, without changing the privacy invariant: labels are transient and
//! only start/end/status escape.

use crate::macos::types::{BusyBlock, BusyStatus};
use chrono::NaiveDate;
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

fn status(status: &str) -> BusyStatus {
    match status {
        "free" => BusyStatus::Free,
        "tentative" => BusyStatus::Tentative,
        "other" => BusyStatus::Other,
        _ => BusyStatus::Busy,
    }
}

pub fn parse_event_label(label: &str) -> Option<BusyBlock> {
    crate::core::outllabels::parse_event_label(label).map(|block| BusyBlock {
        start: block.start,
        end: block.end,
        status: status(&block.status),
    })
}

pub fn parse_day_header(text: &str, today: NaiveDate) -> Option<NaiveDate> {
    crate::core::outllabels::parse_day_header(text, today)
}

fn month_number(name: &str) -> Option<u32> {
    const EN: [&str; 12] = [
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
    const NL: [&str; 12] = [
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
    let lower = name.to_ascii_lowercase();
    EN.iter()
        .position(|m| *m == lower || m[..3] == lower)
        .or_else(|| NL.iter().position(|m| *m == lower))
        .map(|i| i as u32 + 1)
}

pub fn parse_month_year(text: &str) -> Option<(i32, u32)> {
    let caps = crate::core::outllabels::MONTH_YEAR_RE.captures(text)?;
    let month = caps.name("m1").or_else(|| caps.name("m2"))?.as_str();
    let year = caps.name("y1").or_else(|| caps.name("y2"))?.as_str();
    Some((year.parse().ok()?, month_number(month)?))
}

/// Month number for a bare month name (English full/abbreviated, Dutch full),
/// as used by Outlook Web's go-to-month picker buttons.
pub fn month_name_number(name: &str) -> Option<u32> {
    month_number(name)
}

pub fn month_grid_days(year: i32, month: u32) -> HashSet<NaiveDate> {
    crate::core::outllabels::month_grid_days(year, month)
        .into_iter()
        .collect()
}

static TIME_RANGE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\d{1,2}[:.]\d{2}\s+(?:to|tot)\s+\d{1,2}[:.]\d{2}")
        .expect("valid time-range regex")
});
static CANCELLED_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*(canceled|cancelled|geannuleerd|declined|geweigerd)\s*:")
        .expect("valid cancelled regex")
});

pub fn looks_like_unparsed_event(label: &str) -> bool {
    TIME_RANGE_RE.is_match(label) && !CANCELLED_RE.is_match(label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{NaiveDate, Timelike};

    #[test]
    fn parses_english_week_label() {
        let block = parse_event_label("Team sync, 09:00 to 09:15, Friday, December 04, 2026, busy")
            .unwrap();
        assert_eq!(
            block.start.date_naive(),
            NaiveDate::from_ymd_opt(2026, 12, 4).unwrap()
        );
        assert_eq!((block.start.hour(), block.start.minute()), (9, 0));
        assert_eq!((block.end.hour(), block.end.minute()), (9, 15));
        assert_eq!(block.status, BusyStatus::Busy);
    }

    #[test]
    fn parses_dutch_month_label_and_status() {
        let block =
            parse_event_label("vergadering, vrijdag 4 december 2026, 22.30 tot 23.15, voorlopig")
                .unwrap();
        assert_eq!(block.end.hour(), 23);
        assert_eq!(block.status, BusyStatus::Tentative);
    }

    #[test]
    fn overnight_event_ends_next_day() {
        let block = parse_event_label("x, 23:30 to 00:15, Friday, December 04, 2026").unwrap();
        assert_eq!(
            block.end.date_naive(),
            NaiveDate::from_ymd_opt(2026, 12, 5).unwrap()
        );
    }

    #[test]
    fn cancelled_labels_are_ignored() {
        assert!(
            parse_event_label("Cancelled: x, 09:00 to 09:15, Friday, December 04, 2026").is_none()
        );
        assert!(
            parse_event_label("geannuleerd: x, 09:00 tot 09:15, vrijdag 4 december 2026").is_none()
        );
    }

    #[test]
    fn day_header_uses_nearest_year() {
        let today = NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
        assert_eq!(
            parse_day_header("December 31, all day", today),
            NaiveDate::from_ymd_opt(2025, 12, 31)
        );
        assert_eq!(
            parse_day_header(
                "4 december, all day",
                NaiveDate::from_ymd_opt(2026, 12, 1).unwrap()
            ),
            NaiveDate::from_ymd_opt(2026, 12, 4)
        );
    }

    #[test]
    fn month_grid_covers_monday_sunday_weeks() {
        let days = month_grid_days(2026, 12);
        assert!(days.contains(&NaiveDate::from_ymd_opt(2026, 11, 30).unwrap()));
        assert!(days.contains(&NaiveDate::from_ymd_opt(2027, 1, 3).unwrap()));
        assert_eq!(days.len(), 35);
    }

    #[test]
    fn parses_month_year_headings_in_both_outlook_orders() {
        assert_eq!(parse_month_year("December 2026"), Some((2026, 12)));
        assert_eq!(
            parse_month_year("2026 December, select to change the month"),
            Some((2026, 12))
        );
    }
}
