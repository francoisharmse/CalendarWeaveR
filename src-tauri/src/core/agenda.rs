use chrono::NaiveDate;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;

use crate::core::config::{Config, Source};
use crate::core::ics::fetch_ics;
use crate::core::model::{finalize, Agenda, Event};
use crate::core::webcache::fetch_web;

/// Apple events are supplied by the macOS slice. Keeping this input explicit preserves
/// core as pure, testable Rust with no EventKit dependency.
pub enum AppleFetch {
    Disabled,
    Events(Vec<Event>),
    Error(String),
}

pub fn build_agenda(
    config: &Config,
    data_dir: &Path,
    first: NaiveDate,
    ndays: usize,
    apple: AppleFetch,
) -> Agenda {
    let mut raw = Vec::new();
    let mut notices = Vec::new();
    let mut statuses: BTreeMap<String, String> = BTreeMap::new();
    let mut missing: BTreeMap<String, Vec<String>> = BTreeMap::new();

    let apple_sources = config.of_type("apple");
    if !apple_sources.is_empty() {
        match apple {
            AppleFetch::Events(events) => {
                raw.extend(events);
                for source in apple_sources {
                    statuses.insert(source.key(), "live from macOS Calendar".into());
                }
            }
            AppleFetch::Error(message) => {
                notices.push(format!("Apple Calendar: {message}"));
                for source in apple_sources {
                    statuses.insert(source.key(), "error".into());
                }
            }
            AppleFetch::Disabled => {
                for source in apple_sources {
                    statuses.insert(source.key(), "unavailable".into());
                }
            }
        }
    }

    for source in config.of_type("web") {
        let fetched = fetch_web(source, data_dir, first, ndays, None);
        raw.extend(fetched.events);
        notices.extend(fetched.notices);
        statuses.insert(source.key(), fetched.status);
        for day in fetched.missing {
            missing
                .entry(day.to_string())
                .or_default()
                .push(source.label.clone());
        }
    }

    for source in config.of_type("ics") {
        let fetched = fetch_ics(source, data_dir, first, ndays);
        raw.extend(fetched.events);
        notices.extend(fetched.notices);
        statuses.insert(source.key(), fetched.status);
    }

    let sources = config
        .sources
        .iter()
        .map(|source: &Source| {
            json!({
                "key": source.key(),
                "label": source.label,
                "type": source.source_type,
                "color": source.color,
                "enabled": source.enabled,
                "status": statuses.get(&source.key()).cloned().unwrap_or_else(|| "disabled".into()),
            })
        })
        .collect();

    Agenda::new(first, ndays, finalize(raw), notices, sources, missing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Local, TimeZone};

    #[test]
    fn merge_marks_overlap() {
        let apple = crate::core::config::Source {
            label: "A".into(),
            source_type: "apple".into(),
            title: Some("Calendar".into()),
            ..Default::default()
        };
        let cfg = Config {
            sources: vec![apple],
            refresh_minutes: 15,
            day_start_hour: 8,
            day_end_hour: 18,
            skip_declined: true,
            path: Path::new("config.yaml").into(),
        };
        let day = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
        let a = Local.with_ymd_and_hms(2026, 12, 4, 9, 0, 0).unwrap();
        let b = Local.with_ymd_and_hms(2026, 12, 4, 9, 30, 0).unwrap();
        let events = vec![
            Event::new(
                a,
                a + chrono::Duration::hours(1),
                "A",
                "#111111",
                "a",
                false,
            ),
            Event::new(
                b,
                b + chrono::Duration::hours(1),
                "B",
                "#222222",
                "b",
                false,
            ),
        ];
        let agenda = build_agenda(
            &cfg,
            Path::new("/definitely/missing"),
            day,
            1,
            AppleFetch::Events(events),
        );
        assert_eq!(agenda.events.len(), 2);
        assert!(agenda.events.iter().all(|event| event.overlap));
    }
}
