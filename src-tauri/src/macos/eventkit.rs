//! EventKit authorization, calendar listing, event reads, and source refresh.
//! No event titles/notes/attendees are copied into CalendarWeaveR data types.

use crate::macos::types::{
    AgendaEvent, AppleCalendarInfo, AppleSourceFilter, CalendarPermission, MacOsError, Result,
};
use block2::RcBlock;
use chrono::{DateTime, Local};
use objc2::runtime::{Bool, NSObjectProtocol};
use objc2::sel;
use objc2_event_kit::{
    EKAuthorizationStatus, EKEntityType, EKEventAvailability, EKEventStatus, EKEventStore,
    EKParticipantStatus, EKSourceType,
};
use objc2_foundation::{NSArray, NSDate, NSError, NSRunLoop};
use std::collections::HashMap;
use std::sync::{mpsc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

pub fn calendar_authorization_status() -> CalendarPermission {
    let status = unsafe { EKEventStore::authorizationStatusForEntityType(EKEntityType::Event) };
    if status == EKAuthorizationStatus::FullAccess {
        CalendarPermission::Full
    } else if status == EKAuthorizationStatus::WriteOnly {
        CalendarPermission::WriteOnly
    } else if status == EKAuthorizationStatus::Denied {
        CalendarPermission::Denied
    } else if status == EKAuthorizationStatus::Restricted {
        CalendarPermission::Restricted
    } else {
        CalendarPermission::NotDetermined
    }
}

fn permission_error(status: CalendarPermission) -> MacOsError {
    MacOsError::Permission(crate::macos::perms::permission_help(status).to_string())
}

unsafe fn new_store() -> objc2::rc::Retained<EKEventStore> {
    unsafe { EKEventStore::new() }
}

struct SharedEventStore {
    store: objc2::rc::Retained<EKEventStore>,
}

unsafe impl Send for SharedEventStore {}

static EVENT_STORE: OnceLock<Mutex<SharedEventStore>> = OnceLock::new();

fn shared_store() -> Result<MutexGuard<'static, SharedEventStore>> {
    let mutex = EVENT_STORE.get_or_init(|| {
        Mutex::new(SharedEventStore {
            store: unsafe { new_store() },
        })
    });
    mutex
        .lock()
        .map_err(|_| MacOsError::Native("EventKit store lock is poisoned".into()))
}

fn ensure_full_access() -> Result<MutexGuard<'static, SharedEventStore>> {
    let status = calendar_authorization_status();
    if status != CalendarPermission::Full {
        return Err(permission_error(status));
    }
    shared_store()
}

/// Trigger the full-access prompt when needed and wait for the user's answer.
/// EventKit completion handlers are pumped through the current run loop, matching
/// the Python implementation. macOS 14+ uses requestFullAccessToEvents; older
/// systems use the deprecated entity-type API as a compatibility fallback.
pub fn request_calendar_access(timeout_seconds: f64) -> Result<CalendarPermission> {
    let mut status = calendar_authorization_status();
    if status != CalendarPermission::NotDetermined {
        return Ok(status);
    }

    let store = shared_store()?;
    let (tx, rx) = mpsc::channel::<bool>();
    let block = RcBlock::new(move |granted: Bool, _error: *mut NSError| {
        let _ = tx.send(granted.as_bool());
    });
    unsafe {
        if store
            .store
            .respondsToSelector(sel!(requestFullAccessToEventsWithCompletion:))
        {
            store
                .store
                .requestFullAccessToEventsWithCompletion(RcBlock::as_ptr(&block));
        } else {
            // macOS 13 compatibility fallback; deprecated only after the full/write-only split.
            #[allow(deprecated)]
            store
                .store
                .requestAccessToEntityType_completion(EKEntityType::Event, RcBlock::as_ptr(&block));
        }
    }

    let run_loop = NSRunLoop::currentRunLoop();
    let deadline = Instant::now() + Duration::from_secs_f64(timeout_seconds.max(1.0));
    let mut granted = false;
    while Instant::now() < deadline {
        if let Ok(value) = rx.try_recv() {
            granted = value;
            break;
        }
        let until = NSDate::dateWithTimeIntervalSinceNow(0.1);
        run_loop.runUntilDate(&until);
    }
    drop(block);

    status = calendar_authorization_status();
    if granted || status == CalendarPermission::Full {
        Ok(CalendarPermission::Full)
    } else {
        Err(permission_error(status))
    }
}

fn source_type_name(kind: EKSourceType) -> &'static str {
    if kind == EKSourceType::Local {
        "local"
    } else if kind == EKSourceType::Exchange {
        "exchange"
    } else if kind == EKSourceType::CalDAV {
        "caldav"
    } else if kind == EKSourceType::MobileMe {
        "mobileme"
    } else if kind == EKSourceType::Subscribed {
        "subscribed"
    } else if kind == EKSourceType::Birthdays {
        "birthdays"
    } else {
        "?"
    }
}

unsafe fn calendar_info(calendar: &objc2_event_kit::EKCalendar) -> AppleCalendarInfo {
    unsafe {
        let source = calendar.source();
        AppleCalendarInfo {
            id: calendar.calendarIdentifier().to_string(),
            title: calendar.title().to_string(),
            account: source
                .as_ref()
                .map(|s| s.title().to_string())
                .unwrap_or_default(),
            account_type: source
                .as_ref()
                .map(|s| source_type_name(s.sourceType()).to_string())
                .unwrap_or_default(),
        }
    }
}

pub fn list_calendars() -> Result<Vec<AppleCalendarInfo>> {
    let store = ensure_full_access()?;
    let calendars = unsafe { store.store.calendarsForEntityType(EKEntityType::Event) };
    let mut out = Vec::new();
    for i in 0..calendars.count() {
        let calendar = calendars.objectAtIndex(i);
        out.push(unsafe { calendar_info(&calendar) });
    }
    Ok(out)
}

fn timestamp_to_local(date: &NSDate) -> DateTime<Local> {
    let seconds = date.timeIntervalSince1970();
    DateTime::from_timestamp(seconds as i64, ((seconds.fract()) * 1_000_000_000.0) as u32)
        .unwrap_or(chrono::DateTime::UNIX_EPOCH)
        .with_timezone(&Local)
}

unsafe fn declined_by_me(event: &objc2_event_kit::EKEvent) -> bool {
    unsafe {
        let Some(attendees) = event.attendees() else {
            return false;
        };
        for i in 0..attendees.count() {
            let participant = attendees.objectAtIndex(i);
            if participant.isCurrentUser()
                && participant.participantStatus() == EKParticipantStatus::Declined
            {
                return true;
            }
        }
        false
    }
}

/// Fetch events in [start,end) for matching Apple source filters. EventKit
/// expands recurrences. The predicate is restricted to selected calendars, as
/// in Python; event metadata other than time/availability never leaves EventKit.
pub fn fetch_events(
    filters: &[AppleSourceFilter],
    start: DateTime<Local>,
    end: DateTime<Local>,
    skip_declined: bool,
) -> Result<Vec<AgendaEvent>> {
    let store = ensure_full_access()?;
    let calendars = unsafe { store.store.calendarsForEntityType(EKEntityType::Event) };
    let mut selected = Vec::new();
    let mut filter_by_id: HashMap<String, AppleSourceFilter> = HashMap::new();

    for i in 0..calendars.count() {
        let calendar = calendars.objectAtIndex(i);
        let info = unsafe { calendar_info(&calendar) };
        if let Some(filter) = filters.iter().find(|filter| filter.matches(&info)) {
            filter_by_id.insert(info.id.clone(), filter.clone());
            selected.push(calendar);
        }
    }
    if selected.is_empty() {
        return Ok(Vec::new());
    }

    let selected_array = NSArray::from_retained_slice(&selected);
    let start_date = NSDate::dateWithTimeIntervalSince1970(start.timestamp() as f64);
    let end_date = NSDate::dateWithTimeIntervalSince1970(end.timestamp() as f64);
    let predicate = unsafe {
        store
            .store
            .predicateForEventsWithStartDate_endDate_calendars(
                &start_date,
                &end_date,
                Some(&selected_array),
            )
    };
    let events = unsafe { store.store.eventsMatchingPredicate(&predicate) };
    let mut out = Vec::new();

    for i in 0..events.count() {
        let event = events.objectAtIndex(i);
        unsafe {
            if event.status() == EKEventStatus::Canceled {
                continue;
            }
            let Some(calendar) = event.calendar() else {
                continue;
            };
            let id = calendar.calendarIdentifier().to_string();
            let Some(filter) = filter_by_id.get(&id) else {
                continue;
            };
            // skip_free targets noise like self-blocked focus time. All-day events
            // (birthdays, holidays, vacations) are availability=free by nature, so
            // applying skip_free to them would hide them entirely — exempt them.
            if filter.skip_free && !event.isAllDay() && event.availability() == EKEventAvailability::Free {
                continue;
            }
            if skip_declined && declined_by_me(&event) {
                continue;
            }
            let event_start = timestamp_to_local(&event.startDate());
            let event_end = timestamp_to_local(&event.endDate());
            if event_end > start && event_start < end {
                out.push(AgendaEvent {
                    start: event_start,
                    end: event_end,
                    label: filter.label.clone(),
                    color: filter.color.clone(),
                    source: filter.key.clone(),
                    tentative: event.availability() == EKEventAvailability::Tentative,
                    all_day: event.isAllDay(),
                });
            }
        }
    }
    Ok(out)
}

/// Ask macOS to sync Exchange/CalDAV accounts now. Failures are not exposed by
/// EventKit; authorization failures are surfaced before the call.
pub fn refresh_sources() -> Result<()> {
    let store = ensure_full_access()?;
    unsafe { store.store.refreshSourcesIfNecessary() };
    Ok(())
}
