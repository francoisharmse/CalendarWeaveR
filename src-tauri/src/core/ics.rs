use chrono::{DateTime, Duration, Local, NaiveDate, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use icalendar::{Calendar, CalendarDateTime, Component, DatePerhapsTime, Event as IcsEvent};

use crate::core::atomic::write_atomic;
use crate::core::config::Source;
use crate::core::model::{
    local_datetime_to_string, parse_local_datetime, range_bounds, Block, Event,
};

const MAX_FEED_BYTES: u64 = 50_000_000;
const USER_AGENT: &str = "calendar-weaver/0.1";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct IcsCache {
    #[serde(default)]
    pub fetched_at: Option<String>,
    #[serde(default)]
    pub blocks: Vec<Vec<String>>,
    #[serde(default)]
    pub last_error: Option<String>,
}

pub fn ics_cache_path(data_dir: &Path, source: &Source) -> PathBuf {
    data_dir.join("ics").join(format!("{}.json", source.key()))
}

fn local_from_naive(naive: chrono::NaiveDateTime) -> Option<DateTime<Local>> {
    Local
        .from_local_datetime(&naive)
        .single()
        .or_else(|| Local.from_local_datetime(&naive).earliest())
}

fn date_to_local_midnight(date: chrono::NaiveDate) -> Option<DateTime<Local>> {
    local_from_naive(date.and_time(chrono::NaiveTime::MIN))
}

fn perhaps_to_local(value: DatePerhapsTime) -> Option<DateTime<Local>> {
    match value {
        DatePerhapsTime::Date(date) => date_to_local_midnight(date),
        DatePerhapsTime::DateTime(CalendarDateTime::Floating(naive)) => local_from_naive(naive),
        DatePerhapsTime::DateTime(CalendarDateTime::Utc(dt)) => Some(dt.with_timezone(&Local)),
        DatePerhapsTime::DateTime(CalendarDateTime::WithTimezone { date_time, tzid }) => {
            let tz = tzid.parse::<chrono_tz::Tz>().ok()?;
            tz.from_local_datetime(&date_time)
                .single()
                .or_else(|| tz.from_local_datetime(&date_time).earliest())
                .map(|dt| dt.with_timezone(&Local))
        }
    }
}

/// Returns (start, end, all_day). Date-only DTSTART marks an all-day event; its
/// DTEND is exclusive per RFC 5545, and a missing end means a single day.
fn event_start_end(event: &IcsEvent) -> Option<(DateTime<Local>, DateTime<Local>, bool)> {
    let start_value = event.get_start()?;
    let all_day = matches!(start_value, DatePerhapsTime::Date(_));
    let start = perhaps_to_local(start_value)?;
    let end = if let Some(end) = event.get_end().and_then(perhaps_to_local) {
        end
    } else if let Some(duration) = event
        .property_value("DURATION")
        .and_then(parse_ics_duration)
    {
        start + duration
    } else if all_day {
        start + Duration::days(1)
    } else {
        start
    };
    Some((start, end, all_day))
}

/// Small RFC duration parser for the common PnW/PnDTnHnM forms used in VEVENTs.
pub fn parse_ics_duration(value: &str) -> Option<Duration> {
    let text = value.trim().to_ascii_uppercase();
    let negative = text.starts_with('-');
    let text = text.trim_start_matches(['+', '-']);
    let rest = text.strip_prefix('P')?;
    let (date_part, time_part) = match rest.split_once('T') {
        Some((d, t)) => (d, t),
        None => (rest, ""),
    };
    let mut seconds = 0i64;
    for (part, day_scale) in [(date_part, true), (time_part, false)] {
        let mut digits = String::new();
        for ch in part.chars() {
            if ch.is_ascii_digit() {
                digits.push(ch);
                continue;
            }
            let n = digits.parse::<i64>().ok();
            digits.clear();
            let Some(n) = n else { return None };
            seconds += match (day_scale, ch) {
                (true, 'W') => n * 7 * 86400,
                (true, 'D') => n * 86400,
                (false, 'H') => n * 3600,
                (false, 'M') => n * 60,
                (false, 'S') => n,
                _ => return None,
            };
        }
        if !digits.is_empty() {
            return None;
        }
    }
    Some(Duration::seconds(if negative { -seconds } else { seconds }))
}

fn busy_status(event: &IcsEvent) -> String {
    let status = event
        .property_value("STATUS")
        .unwrap_or("")
        .to_ascii_uppercase();
    let busy = event
        .property_value("X-MICROSOFT-CDO-BUSYSTATUS")
        .unwrap_or("")
        .to_ascii_uppercase();
    let transp = event
        .property_value("TRANSP")
        .unwrap_or("OPAQUE")
        .to_ascii_uppercase();
    if status == "TENTATIVE" || busy == "TENTATIVE" {
        "tentative".into()
    } else if transp == "TRANSPARENT" || busy == "FREE" {
        "free".into()
    } else {
        "busy".into()
    }
}

fn cancelled(event: &IcsEvent) -> bool {
    event
        .property_value("STATUS")
        .map(|s| s.eq_ignore_ascii_case("CANCELLED"))
        .unwrap_or(false)
}

fn recurrence_property_line(property: &icalendar::Property) -> String {
    let mut line = property.key().to_string();
    for parameter in property.params().values() {
        let mut value = parameter.value().to_string();
        if value.contains([':', ';', ',']) && !(value.starts_with('"') && value.ends_with('"')) {
            value = format!("\"{value}\"");
        }
        let _ = write!(line, ";{}={}", parameter.key(), value);
    }
    let _ = write!(line, ":{}", property.value());
    line
}

/// Build an RRuleSet string ourselves so EXRULE lines survive too. This is intentionally
/// small and isolated: all recurrence-crate interaction is concentrated here.
/// The rrule crate expects datetime-shaped DTSTART values; date-only all-day
/// events (YYYYMMDD) are normalized to midnight so recurrence expansion works.
fn normalize_dtstart_value(value: &str) -> String {
    if value.len() == 8 && value.bytes().all(|b| b.is_ascii_digit()) {
        // Explicit UTC anchor: without it the rrule crate treats the floating
        // datetime as local time, which shifts all-day occurrences off their date.
        format!("{value}T000000Z")
    } else {
        value.to_string()
    }
}

fn recurrence_set_for_event(event: &IcsEvent) -> Result<rrule::RRuleSet, String> {
    let mut text = String::new();
    let dtstart = event
        .properties()
        .get("DTSTART")
        .ok_or_else(|| "missing DTSTART".to_string())?;
    let dtstart_value = normalize_dtstart_value(dtstart.value());
    if let Some(tzid) = dtstart.params().get("TZID") {
        let _ = writeln!(text, "DTSTART;TZID={}:{}", tzid.value(), dtstart_value);
    } else {
        let _ = writeln!(text, "DTSTART:{}", dtstart_value);
    }

    let has_rrule = event.property_value("RRULE").is_some();
    if !has_rrule {
        if let Some(tzid) = dtstart.params().get("TZID") {
            let _ = writeln!(text, "RDATE;TZID={}:{}", tzid.value(), dtstart.value());
        } else {
            let _ = writeln!(text, "RDATE:{}", dtstart.value());
        }
    }
    if let Some(rule) = event.property_value("RRULE") {
        let _ = writeln!(text, "RRULE:{rule}");
    }
    for key in ["RDATE", "EXDATE"] {
        if let Some(properties) = event.multi_properties().get(key) {
            for property in properties {
                let _ = writeln!(text, "{}", recurrence_property_line(property));
            }
        }
    }
    if let Some(exrule) = event.property_value("EXRULE") {
        let _ = writeln!(text, "EXRULE:{exrule}");
    }
    if let Some(properties) = event.multi_properties().get("EXRULE") {
        for property in properties {
            let _ = writeln!(text, "EXRULE:{}", property.value());
        }
    }
    text.parse::<rrule::RRuleSet>()
        .map_err(|err| err.to_string())
}

fn exrule_exclusion_keys(
    event: &IcsEvent,
    expansion_start: DateTime<Local>,
    range_end: DateTime<Local>,
) -> HashSet<i64> {
    let mut rules: Vec<String> = event
        .property_value("EXRULE")
        .into_iter()
        .map(str::to_string)
        .collect();
    if let Some(properties) = event.multi_properties().get("EXRULE") {
        rules.extend(
            properties
                .iter()
                .map(|property| property.value().to_string()),
        );
    }
    let Some(dtstart) = event.properties().get("DTSTART") else {
        return HashSet::new();
    };
    let mut keys = HashSet::new();
    for rule in rules {
        let mut text = String::new();
        if let Some(tzid) = dtstart.params().get("TZID") {
            let _ = writeln!(text, "DTSTART;TZID={}:{}", tzid.value(), dtstart.value());
        } else {
            let _ = writeln!(text, "DTSTART:{}", dtstart.value());
        }
        let _ = writeln!(text, "RRULE:{rule}");
        let Ok(set) = text.parse::<rrule::RRuleSet>() else {
            continue;
        };
        for occurrence in set
            .after(rrule_utc(expansion_start))
            .before(rrule_utc(range_end + Duration::days(1)))
            .all(10_000)
            .dates
        {
            keys.insert(occurrence.timestamp());
        }
    }
    keys
}

fn rrule_utc(dt: DateTime<Local>) -> DateTime<rrule::Tz> {
    rrule::Tz::UTC
        .timestamp_opt(dt.timestamp(), dt.timestamp_subsec_nanos())
        .single()
        .unwrap_or_else(|| {
            rrule::Tz::UTC
                .timestamp_opt(0, 0)
                .single()
                .expect("epoch exists")
        })
}

fn rrule_to_local(dt: DateTime<rrule::Tz>) -> DateTime<Local> {
    DateTime::<Utc>::from_naive_utc_and_offset(dt.naive_utc(), Utc).with_timezone(&Local)
}

#[derive(Clone)]
struct OverrideEvent {
    recurrence_key: i64,
    start: DateTime<Local>,
    end: DateTime<Local>,
    status: String,
    cancelled: bool,
    all_day: bool,
}

fn override_event(event: &IcsEvent) -> Option<OverrideEvent> {
    let recurrence_start = perhaps_to_local(event.get_recurrence_id()?)?;
    // Cancelled overrides occasionally omit DTSTART/DTEND; the recurrence key alone is enough
    // to suppress that instance. Non-cancelled overrides normally carry both.
    let (start, end, all_day) = event_start_end(event)
        .unwrap_or((recurrence_start, recurrence_start, false));
    Some(OverrideEvent {
        recurrence_key: recurrence_start.timestamp(),
        start,
        end,
        status: busy_status(event),
        cancelled: cancelled(event),
        all_day,
    })
}

/// Parse a VCALENDAR payload and expand time-valued VEVENTs into privacy-preserving blocks.
/// Handles RRULE/RDATE/EXDATE/EXRULE through `rrule`, and recurrence overrides through
/// RECURRENCE-ID here. All-day events and cancelled instances are omitted.
pub fn parse_ics_blocks(
    input: &str,
    range_start: DateTime<Local>,
    range_end: DateTime<Local>,
) -> Result<Vec<Block>, String> {
    let calendar = input.parse::<Calendar>().map_err(|err| err.to_string())?;
    let mut masters: BTreeMap<String, Vec<&IcsEvent>> = BTreeMap::new();
    let mut overrides: HashMap<(String, i64), OverrideEvent> = HashMap::new();

    for event in calendar.events() {
        let uid = event.property_value("UID").unwrap_or("").to_string();
        if event.get_recurrence_id().is_some() {
            if let Some(value) = override_event(event) {
                overrides.insert((uid, value.recurrence_key), value);
            }
        } else {
            masters.entry(uid).or_default().push(event);
        }
    }

    let mut blocks = Vec::new();
    let mut consumed_overrides = HashSet::new();

    for (uid, events) in masters {
        for master in events {
            if cancelled(master) {
                continue;
            }
            let Some((master_start, master_end, all_day)) = event_start_end(master) else {
                continue;
            };
            let duration = (master_end - master_start).max(Duration::zero());
            let status = busy_status(master);
            let recurrence = match recurrence_set_for_event(master) {
                Ok(value) => value,
                Err(_) => {
                    if master_end > range_start && master_start < range_end {
                        blocks.push(Block {
                            start: master_start,
                            end: master_end,
                            status,
                            all_day,
                        });
                    }
                    continue;
                }
            };

            // Events can start before the display/cache window and overlap it. Start expansion
            // one duration plus one day before the window, then filter by actual overlap.
            let expansion_start = range_start - duration - Duration::days(1);
            let occurrences = recurrence
                .after(rrule_utc(expansion_start))
                .before(rrule_utc(range_end + Duration::days(1)))
                .all(10_000)
                .dates;
            let exrule_keys = exrule_exclusion_keys(master, expansion_start, range_end);

            for occurrence in occurrences {
                let original_start = rrule_to_local(occurrence);
                if exrule_keys.contains(&original_start.timestamp()) {
                    continue;
                }
                let key = (uid.clone(), original_start.timestamp());
                let mut start = original_start;
                if all_day {
                    // The rrule expansion is anchored at UTC midnight; the event must
                    // cover the whole local day, so re-anchor to local midnight of that date.
                    let date = occurrence.naive_utc().date();
                    start = date_to_local_midnight(date).unwrap_or(original_start);
                }
                let mut end = start + duration;
                let mut instance_status = status.clone();
                let mut skip = false;
                if let Some(replacement) = overrides.get(&key) {
                    consumed_overrides.insert(key.clone());
                    if replacement.cancelled {
                        skip = true;
                    } else {
                        start = replacement.start;
                        end = replacement.end;
                        instance_status = replacement.status.clone();
                    }
                }
                if !skip && end > range_start && start < range_end {
                    blocks.push(Block {
                        start,
                        end,
                        status: instance_status,
                        all_day,
                    });
                }
            }
        }
    }

    // Some providers omit/break the master but still send valid RECURRENCE-ID children.
    // Include unconsumed non-cancelled overrides rather than silently losing busy time.
    for ((uid, recurrence_key), replacement) in overrides.iter() {
        let key = (uid.clone(), *recurrence_key);
        if !consumed_overrides.contains(&key)
            && !replacement.cancelled
            && replacement.end > range_start
            && replacement.start < range_end
        {
            blocks.push(Block {
                start: replacement.start,
                end: replacement.end,
                status: replacement.status.clone(),
                all_day: replacement.all_day,
            });
        }
    }

    blocks.sort_by_key(|block| (block.start, block.end));
    blocks.dedup_by_key(|block| (block.start, block.end, block.status.clone()));
    Ok(blocks)
}

pub fn expand_feed_blocks(input: &str, today: NaiveDate) -> Result<Vec<Block>, String> {
    let (start, _) = crate::core::model::day_bounds(today - Duration::days(31));
    let (_, end) = crate::core::model::day_bounds(today + Duration::days(180));
    parse_ics_blocks(input, start, end)
}

fn write_ics_cache(path: &Path, cache: &IcsCache) -> io::Result<()> {
    write_atomic(
        path,
        &serde_json::to_string(cache).unwrap_or_else(|_| "{}".into()),
        0o600,
    )
}

pub fn cache_expanded_blocks(
    path: &Path,
    blocks: &[Block],
    fetched_at: DateTime<Local>,
) -> io::Result<()> {
    let cache = IcsCache {
        fetched_at: Some(local_datetime_to_string(fetched_at)),
        blocks: blocks
            .iter()
            .map(|block| {
                let mut row = vec![
                    local_datetime_to_string(block.start),
                    local_datetime_to_string(block.end),
                    block.status.clone(),
                ];
                if block.all_day {
                    row.push("allday".into());
                }
                row
            })
            .collect(),
        last_error: None,
    };
    write_ics_cache(path, &cache)
}

/// Download the feed and write only normalized time blocks; the raw feed never touches disk.
pub fn refresh_ics(source: &Source, data_dir: &Path) -> Result<String, String> {
    let url = source.url.clone().unwrap_or_default();
    let url = if url.to_ascii_lowercase().starts_with("webcal://") {
        format!("https://{}", &url[9..])
    } else {
        url
    };
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .user_agent(USER_AGENT)
        .build()
        .map_err(|err| err.to_string())?;
    let response = client
        .get(&url)
        .send()
        .map_err(|err| err.to_string())?
        .error_for_status()
        .map_err(|err| err.to_string())?;
    let mut limited = response.take(MAX_FEED_BYTES + 1);
    let mut raw = Vec::new();
    limited
        .read_to_end(&mut raw)
        .map_err(|err| err.to_string())?;
    if raw.len() as u64 > MAX_FEED_BYTES {
        return Err("ICS feed is larger than 50 MB".into());
    }
    let text = String::from_utf8(raw).map_err(|_| "ICS feed is not valid UTF-8".to_string())?;
    let blocks = expand_feed_blocks(&text, Local::now().date_naive())?;
    cache_expanded_blocks(&ics_cache_path(data_dir, source), &blocks, Local::now())
        .map_err(|err| err.to_string())?;
    Ok(format!("downloaded, {} events", blocks.len()))
}

pub fn record_ics_error(source: &Source, data_dir: &Path, message: &str) -> io::Result<()> {
    let path = ics_cache_path(data_dir, source);
    let mut cache = load_ics_cache(&path);
    cache.last_error = Some(message.chars().take(200).collect());
    write_ics_cache(&path, &cache)
}

pub fn load_ics_cache(path: &Path) -> IcsCache {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub struct IcsFetch {
    pub events: Vec<Event>,
    pub notices: Vec<String>,
    pub status: String,
}

pub fn fetch_ics(source: &Source, data_dir: &Path, first: NaiveDate, ndays: usize) -> IcsFetch {
    let cache = load_ics_cache(&ics_cache_path(data_dir, source));
    let (range_start, range_end) = range_bounds(first, ndays);
    let mut events = Vec::new();
    for raw in &cache.blocks {
        if raw.len() < 3 {
            continue;
        }
        let (Ok(start), Ok(end)) = (parse_local_datetime(&raw[0]), parse_local_datetime(&raw[1]))
        else {
            continue;
        };
        let status = &raw[2];
        let all_day = raw.get(3).map(|v| v == "allday").unwrap_or(false);
        if end > range_start
            && start < range_end
            && !(source.skip_free && status == "free" && !all_day)
        {
            events.push(
                Event::new(
                    start,
                    end,
                    source.label.clone(),
                    source.color.clone(),
                    source.key(),
                    status == "tentative",
                )
                .with_all_day(all_day),
            );
        }
    }
    let mut notices = Vec::new();
    if cache.fetched_at.is_none() {
        let mut notice = format!("{}: feed not downloaded yet. Press Refresh.", source.label);
        if let Some(error) = &cache.last_error {
            notice.push_str(&format!(" Last attempt: {error}"));
        }
        notices.push(notice);
    } else if let Some(error) = &cache.last_error {
        let fetched = cache
            .fetched_at
            .as_deref()
            .and_then(|v| parse_local_datetime(v).ok())
            .map(|at| at.format("%a %H:%M").to_string())
            .unwrap_or_else(|| "unknown time".into());
        notices.push(format!(
            "{}: last download failed ({error}); showing the copy from {fetched}.",
            source.label
        ));
    }
    let status = cache
        .fetched_at
        .as_deref()
        .and_then(|value| parse_local_datetime(value).ok())
        .map(|at| format!("downloaded {}", at.format("%a %H:%M")))
        .unwrap_or_else(|| "never downloaded".into());
    IcsFetch {
        events,
        notices,
        status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECURRING: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:one\r\nDTSTART:20261201T090000Z\r\nDTEND:20261201T100000Z\r\nRRULE:FREQ=DAILY;COUNT=5\r\nEXDATE:20261203T090000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    #[test]
    fn rrule_exdate_suppresses_occurrence() {
        let start = parse_local_datetime("2026-11-30T00:00:00+00:00").unwrap();
        let end = parse_local_datetime("2026-12-10T00:00:00+00:00").unwrap();
        let blocks = parse_ics_blocks(RECURRING, start, end).unwrap();
        let starts: Vec<String> = blocks
            .iter()
            .map(|b| b.start.format("%Y-%m-%d").to_string())
            .collect();
        assert_eq!(
            starts,
            ["2026-12-01", "2026-12-02", "2026-12-04", "2026-12-05"]
        );
    }

    #[test]
    fn recurrence_id_moves_one_instance() {
        let feed = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:one\r\nDTSTART:20261201T090000\r\nDTEND:20261201T100000\r\nRRULE:FREQ=DAILY;COUNT=3\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:one\r\nRECURRENCE-ID:20261202T090000\r\nDTSTART:20261202T110000\r\nDTEND:20261202T120000\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let start = parse_local_datetime("2026-11-30T00:00:00+00:00").unwrap();
        let end = parse_local_datetime("2026-12-10T00:00:00+00:00").unwrap();
        let blocks = parse_ics_blocks(feed, start, end).unwrap();
        let times: Vec<String> = blocks
            .iter()
            .map(|b| b.start.format("%m-%d %H:%M").to_string())
            .collect();
        assert_eq!(times, ["12-01 09:00", "12-02 11:00", "12-03 09:00"]);
    }

    #[test]
    fn all_day_single_event_is_included() {
        let feed = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:ad1\r\nDTSTART;VALUE=DATE:20261205\r\nDTEND;VALUE=DATE:20261206\r\nSUMMARY:Weekend event\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let start = parse_local_datetime("2026-11-30T00:00:00+00:00").unwrap();
        let end = parse_local_datetime("2026-12-10T00:00:00+00:00").unwrap();
        let blocks = parse_ics_blocks(feed, start, end).unwrap();
        assert_eq!(blocks.len(), 1);
        assert!(blocks[0].all_day);
        assert_eq!(blocks[0].start.format("%H:%M").to_string(), "00:00");
        // whole day: midnight to midnight
        assert_eq!((blocks[0].end - blocks[0].start).num_hours(), 24);
    }

    #[test]
    fn all_day_recurring_event_expands_per_local_day() {
        let feed = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:ad2\r\nDTSTART;VALUE=DATE:20261201\r\nRRULE:FREQ=DAILY;COUNT=3\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let start = parse_local_datetime("2026-11-30T00:00:00+00:00").unwrap();
        let end = parse_local_datetime("2026-12-10T00:00:00+00:00").unwrap();
        let blocks = parse_ics_blocks(feed, start, end).unwrap();
        let starts: Vec<String> = blocks
            .iter()
            .map(|b| b.start.format("%Y-%m-%d %H:%M").to_string())
            .collect();
        assert_eq!(
            starts,
            ["2026-12-01 00:00", "2026-12-02 00:00", "2026-12-03 00:00"]
        );
        assert!(blocks.iter().all(|b| b.all_day));
    }

    #[test]
    fn recurrence_id_cancelled_removes_instance() {
        let feed = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:one\r\nDTSTART:20261201T090000Z\r\nDTEND:20261201T100000Z\r\nRRULE:FREQ=DAILY;COUNT=3\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:one\r\nRECURRENCE-ID:20261202T090000Z\r\nDTSTART:20261202T090000Z\r\nDTEND:20261202T100000Z\r\nSTATUS:CANCELLED\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let start = parse_local_datetime("2026-11-30T00:00:00+00:00").unwrap();
        let end = parse_local_datetime("2026-12-10T00:00:00+00:00").unwrap();
        let blocks = parse_ics_blocks(feed, start, end).unwrap();
        assert_eq!(blocks.len(), 2);
        assert!(!blocks
            .iter()
            .any(|b| b.start.format("%m-%d").to_string() == "12-02"));
    }
}
