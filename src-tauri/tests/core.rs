//! Focused core regression tests. This path-include keeps the tests independent of the
//! final shell crate name; dev-shell only needs to provide the dependencies in Cargo.toml.

#[path = "../src/core/mod.rs"]
pub mod core;

use chrono::{Local, NaiveDate, TimeZone};
use core::agenda::{build_agenda, AppleFetch};
use core::config::{config_from_value, save_config, Source};
use core::ics::parse_ics_blocks;
use core::model::{finalize, parse_local_datetime, Event, ReadResult};
use core::webcache::{fetch_web, update_cache};
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

fn temp_root(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("calendarweaver-core-{name}-{}", std::process::id()))
}

#[test]
fn finalize_dedupes_sorts_and_marks_overlaps() {
    let day = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
    let at = |hour, minute| {
        Local
            .from_local_datetime(&day.and_hms_opt(hour, minute, 0).unwrap())
            .single()
            .unwrap()
    };
    let events = vec![
        Event::new(at(10, 0), at(11, 0), "B", "#111111", "b", false),
        Event::new(at(9, 0), at(10, 30), "A", "#222222", "a", false),
        Event::new(at(9, 0), at(10, 30), "A", "#222222", "a", false),
    ];
    let out = finalize(events);
    assert_eq!(out.len(), 2);
    assert_eq!(out[0].label, "A");
    assert!(out.iter().all(|event| event.overlap));
    assert_eq!(out[0].overlaps_with, ["B"]);
    let json = serde_json::to_value(&out[0]).unwrap();
    assert!(json.get("overlaps_with").is_some());
    assert!(json["start"].as_str().unwrap().contains("T09:00"));
}

#[test]
fn config_save_validates_backs_up_and_omits_legacy_shell_keys() {
    let root = temp_root("config");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("config.yaml");
    let value: serde_yaml::Value = serde_yaml::from_str(
        "calendars:\n- label: HOLIDAYS\n  type: ics\n  color: '#5C5C5C'\n  url: webcal://example.com/x.ics\nrefresh_minutes: 15\nport: 8765\nbackend: applescript\n",
    )
    .unwrap();
    save_config(value.clone(), &path).unwrap();
    save_config(value, &path).unwrap();
    assert!(root.join("config.yaml.bak").exists());
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("HOLIDAYS"));
    assert!(!text.contains("port:"));
    assert!(!text.contains("backend:"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn config_keeps_python_validation_messages() {
    let err = config_from_value(
        serde_yaml::from_str("calendars:\n- type: web\n  color: '#0078D4'\n").unwrap(),
        std::path::Path::new("config.yaml"),
    )
    .unwrap_err()
    .to_string();
    assert_eq!(err, "calendar #1: needs a label");
}

#[test]
fn webcache_reports_stale_but_not_missing_when_day_was_read() {
    let root = temp_root("webcache");
    let day = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
    let read_time = parse_local_datetime("2026-12-04T08:00:00+01:00").unwrap();
    let mut days = BTreeSet::new();
    days.insert(day);
    let result = ReadResult {
        days,
        ..Default::default()
    };
    let cache_path = root.join("web").join("web-client.json");
    update_cache(&cache_path, &result, Some(read_time), 45).unwrap();
    let source = Source {
        label: "CLIENT".into(),
        source_type: "web".into(),
        max_age_minutes: 120,
        ..Default::default()
    };
    let now = parse_local_datetime("2026-12-04T11:00:00+01:00").unwrap();
    let fetched = fetch_web(&source, &root, day, 1, Some(now));
    assert!(fetched.missing.is_empty());
    assert!(fetched
        .notices
        .iter()
        .any(|notice| notice.contains("may be out of date")));
    assert_eq!(
        fetched.status,
        format!("read {}", read_time.format("%a %H:%M"))
    );
}

#[test]
fn ics_exdate_and_recurrence_id_are_honored() {
    let feed = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:one\r\nDTSTART:20261201T090000\r\nDTEND:20261201T100000\r\nRRULE:FREQ=DAILY;COUNT=5\r\nEXDATE:20261203T090000\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:one\r\nRECURRENCE-ID:20261202T090000\r\nDTSTART:20261202T110000\r\nDTEND:20261202T120000\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let start = parse_local_datetime("2026-11-30T00:00:00+00:00").unwrap();
    let end = parse_local_datetime("2026-12-10T00:00:00+00:00").unwrap();
    let blocks = parse_ics_blocks(feed, start, end).unwrap();
    let times: Vec<String> = blocks
        .iter()
        .map(|b| b.start.format("%m-%d %H:%M").to_string())
        .collect();
    assert_eq!(
        times,
        ["12-01 09:00", "12-02 11:00", "12-04 09:00", "12-05 09:00"]
    );
}

#[test]
fn ics_timezone_exdate_recurrence_id_and_exrule_are_honored() {
    let feed = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:tz\r\nDTSTART;TZID=Europe/Berlin:20261201T090000\r\nDTEND;TZID=Europe/Berlin:20261201T100000\r\nRRULE:FREQ=DAILY;COUNT=5\r\nEXDATE;TZID=Europe/Berlin:20261203T090000\r\nEXRULE:FREQ=DAILY;COUNT=1\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:tz\r\nRECURRENCE-ID;TZID=Europe/Berlin:20261202T090000\r\nDTSTART;TZID=Europe/Berlin:20261202T110000\r\nDTEND;TZID=Europe/Berlin:20261202T120000\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let start = parse_local_datetime("2026-11-30T00:00:00+00:00").unwrap();
    let end = parse_local_datetime("2026-12-10T00:00:00+00:00").unwrap();
    let blocks = parse_ics_blocks(feed, start, end).unwrap();
    assert_eq!(blocks.len(), 3);
    let berlin = chrono_tz::Europe::Berlin;
    let moved = berlin
        .with_ymd_and_hms(2026, 12, 2, 11, 0, 0)
        .unwrap()
        .with_timezone(&Local);
    assert!(blocks.iter().any(|block| block.start == moved));
    assert!(!blocks.iter().any(|block| block.start
        == berlin
            .with_ymd_and_hms(2026, 12, 3, 9, 0, 0)
            .unwrap()
            .with_timezone(&Local)));
    assert!(!blocks.iter().any(|block| block.start
        == berlin
            .with_ymd_and_hms(2026, 12, 1, 9, 0, 0)
            .unwrap()
            .with_timezone(&Local)));
}

#[test]
fn agenda_shape_contains_dashboard_keys() {
    let source = Source {
        label: "A".into(),
        source_type: "apple".into(),
        title: Some("Calendar".into()),
        ..Default::default()
    };
    let config = core::config::Config {
        sources: vec![source],
        refresh_minutes: 15,
        day_start_hour: 8,
        day_end_hour: 18,
        skip_declined: true,
        path: std::path::Path::new("config.yaml").into(),
    };
    let day = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
    let agenda = build_agenda(
        &config,
        std::path::Path::new("/missing"),
        day,
        1,
        AppleFetch::Events(vec![]),
    );
    let json = serde_json::to_value(&agenda).unwrap();
    for key in [
        "start",
        "days",
        "generated",
        "events",
        "notices",
        "sources",
        "missing",
    ] {
        assert!(json.get(key).is_some(), "missing key {key}");
    }
}

#[test]
fn ics_single_and_rdate_only_events_are_included() {
    let feed = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:single\r\nDTSTART:20261201T090000\r\nDTEND:20261201T100000\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:rdates\r\nDTSTART:20261202T090000\r\nDTEND:20261202T100000\r\nRDATE:20261204T090000\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let start = parse_local_datetime("2026-11-30T00:00:00+00:00").unwrap();
    let end = parse_local_datetime("2026-12-10T00:00:00+00:00").unwrap();
    let blocks = parse_ics_blocks(feed, start, end).unwrap();
    let days: Vec<String> = blocks
        .iter()
        .map(|b| b.start.format("%m-%d").to_string())
        .collect();
    assert_eq!(days, ["12-01", "12-02", "12-04"]);
}
