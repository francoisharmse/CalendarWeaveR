//! Accessibility traversal of Chromium browser windows showing Outlook Web.
//!
//! Privacy invariant: accessibility label strings are parsed in-place and never
//! stored in result objects. Only start/end/status, visible dates, and aggregate
//! unparsed counts escape this module.

use crate::core::model::{WebCalendarView, WebSyncTarget};
use crate::macos::browser::browser_bundle_id;
use crate::macos::outlook_labels::{
    looks_like_unparsed_event, month_grid_days, parse_day_header, parse_event_label,
    parse_month_year,
};
use crate::macos::types::{BrowserWindowSummary, MacOsError, Result, WebReadResult};
use chrono::{Datelike, Duration, Local};
use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication};
use objc2_application_services::{AXError, AXUIElement, AXValue, AXValueType};
use objc2_core_foundation::{CFArray, CFBoolean, CFRetained, CFString, CFType, CGPoint, CGSize};
use objc2_core_graphics::{CGEvent, CGEventFlags, CGEventTapLocation, CGEventType, CGMouseButton};
use objc2_foundation::NSString;
use std::ptr::NonNull;
use std::time::{Duration as StdDuration, Instant};

const MAX_ELEMENTS: usize = 60_000;

fn cfstr(value: &str) -> CFRetained<CFString> {
    CFString::from_str(value)
}

/// Copy one AX attribute into a retained CFType. This tiny helper isolates the
/// only raw pointer dance needed by objc2-application-services.
fn copy_attribute(element: &AXUIElement, attribute: &str) -> Option<CFRetained<CFType>> {
    let attribute = cfstr(attribute);
    let mut raw: *const CFType = std::ptr::null();
    let out = NonNull::new(&mut raw)?;
    let err = unsafe { element.copy_attribute_value(&attribute, out) };
    if err != AXError::Success || raw.is_null() {
        return None;
    }
    let ptr = NonNull::new(raw.cast_mut())?;
    // AXUIElementCopyAttributeValue follows the Create rule.
    Some(unsafe { CFRetained::from_raw(ptr) })
}

fn string_attribute(element: &AXUIElement, attribute: &str) -> Option<String> {
    copy_attribute(element, attribute)?
        .downcast::<CFString>()
        .ok()
        .map(|s| s.to_string())
}

fn bool_attribute(element: &AXUIElement, attribute: &str) -> bool {
    copy_attribute(element, attribute)
        .and_then(|v| v.downcast::<CFBoolean>().ok())
        .is_some_and(|v| v.as_bool())
}

fn children(element: &AXUIElement) -> Vec<CFRetained<AXUIElement>> {
    let Some(value) = copy_attribute(element, "AXChildren") else {
        return Vec::new();
    };
    let Ok(array) = value.downcast::<CFArray>() else {
        return Vec::new();
    };
    // AXChildren is documented as an array of AXUIElementRef. The opaque CFArray
    // type cannot encode that, so cast it narrowly at this boundary and downcast
    // every element defensively anyway.
    let typed: &CFArray<CFType> =
        unsafe { &*(&*array as *const CFArray).cast::<CFArray<CFType>>() };
    let mut out = Vec::new();
    for item in typed.iter() {
        if let Ok(element) = item.downcast::<AXUIElement>() {
            out.push(element);
        }
    }
    out
}

fn first_string(element: &AXUIElement, attributes: &[&str]) -> Option<String> {
    attributes
        .iter()
        .find_map(|attr| string_attribute(element, attr))
}

fn outlook_view_from_address(text: &str) -> Option<WebCalendarView> {
    let lower = text.to_ascii_lowercase();
    if !lower.contains("outlook") || !lower.contains("/calendar/view/") {
        return None;
    }
    if lower.contains("/calendar/view/workweek") {
        Some(WebCalendarView::Workweek)
    } else if lower.contains("/calendar/view/month") {
        Some(WebCalendarView::Month)
    } else if lower.contains("/calendar/view/week") {
        Some(WebCalendarView::Week)
    } else {
        None
    }
}

fn scan_window(
    window: CFRetained<AXUIElement>,
    today: chrono::NaiveDate,
    deadline: Instant,
) -> WebReadResult {
    let mut result = WebReadResult::default();
    let mut stack = vec![window];
    let mut visited = 0usize;

    while let Some(element) = stack.pop() {
        if visited >= MAX_ELEMENTS || Instant::now() >= deadline {
            break;
        }
        visited += 1;
        let role = string_attribute(&element, "AXRole").unwrap_or_default();

        if role == "AXButton" {
            if let Some(label) = first_string(&element, &["AXDescription", "AXTitle"]) {
                if let Some(block) = parse_event_label(&label) {
                    result.blocks.push(block);
                } else if let Some(day) = parse_day_header(&label, today) {
                    result.days.insert(day);
                } else if looks_like_unparsed_event(&label) {
                    result.unparsed += 1;
                }
                // `label` drops here; titles and other label contents are never retained.
            }
        }

        if matches!(role.as_str(), "AXButton" | "AXStaticText" | "AXHeading") {
            if let Some(text) = first_string(&element, &["AXDescription", "AXTitle", "AXValue"]) {
                if let Some(month_year) = parse_month_year(&text) {
                    result.month_years.insert(month_year);
                }
            }
        }

        if result.outlook_view.is_none() {
            if role == "AXWebArea" {
                for attribute in ["AXURL", "AXDocument"] {
                    if let Some(text) = string_attribute(&element, attribute) {
                        result.outlook_view = outlook_view_from_address(&text);
                        if result.outlook_view.is_some() {
                            break;
                        }
                    }
                }
            }
            if result.outlook_view.is_none()
                && matches!(role.as_str(), "AXTextField" | "AXTextArea")
            {
                if let Some(text) = string_attribute(&element, "AXValue") {
                    result.outlook_view = outlook_view_from_address(&text);
                }
            }
        }
        stack.extend(children(&element));
    }

    result
        .days
        .extend(result.blocks.iter().map(|b| b.start.date_naive()));
    if let (Some(min), Some(max)) = (result.days.iter().min(), result.days.iter().max()) {
        if (*max - *min) >= Duration::days(10) {
            // Wide views are month grids. Only expand a month when it contains a
            // day actually observed, preventing mini-month pickers from marking
            // unrelated days as read.
            let observed = result.days.clone();
            for (year, month) in result.month_years.iter().copied() {
                let grid = month_grid_days(year, month);
                if observed.intersection(&grid).next().is_some() {
                    result.days.extend(grid);
                }
            }
        }
    }
    result
}

fn browser_application_element(browser: &str) -> Result<CFRetained<AXUIElement>> {
    if !crate::macos::perms::accessibility_is_trusted(false) {
        return Err(MacOsError::Permission(format!(
            "no Accessibility permission for CalendarWeaveR ({}: switch it on)",
            crate::macos::perms::accessibility_settings_path()
        )));
    }
    let bundle_id = NSString::from_str(browser_bundle_id(browser));
    let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(&bundle_id);
    if apps.count() == 0 {
        return Err(MacOsError::CalendarNotVisible(format!(
            "{browser} is not running"
        )));
    }
    let app = apps.objectAtIndex(0);
    let ax_app = unsafe { AXUIElement::new_application(app.processIdentifier()) };
    unsafe {
        let _ = ax_app.set_messaging_timeout(3.0);
        // Chromium only builds the web accessibility tree when asked to.
        let attr = cfstr("AXManualAccessibility");
        let value = CFBoolean::new(true);
        let _ = ax_app.set_attribute_value(&attr, value.as_ref());
    }
    Ok(ax_app)
}

fn browser_running_application(browser: &str) -> Result<objc2::rc::Retained<NSRunningApplication>> {
    let bundle_id = NSString::from_str(browser_bundle_id(browser));
    let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(&bundle_id);
    if apps.count() == 0 {
        return Err(MacOsError::CalendarNotVisible(format!(
            "{browser} is not running"
        )));
    }
    Ok(apps.objectAtIndex(0))
}

fn press_key(pid: libc::pid_t, keycode: u16, shift: bool, alt: bool) -> Result<()> {
    let mut flags = CGEventFlags::empty();
    if shift {
        flags |= CGEventFlags::MaskShift;
    }
    if alt {
        flags |= CGEventFlags::MaskAlternate;
    }
    for down in [true, false] {
        let Some(event) = CGEvent::new_keyboard_event(None, keycode, down) else {
            return Err(MacOsError::Native(
                "could not create a keyboard event".into(),
            ));
        };
        CGEvent::set_flags(Some(&event), flags);
        CGEvent::post_to_pid(pid, Some(&event));
        std::thread::sleep(StdDuration::from_millis(18));
    }
    Ok(())
}

fn press_key_global(keycode: u16, shift: bool, alt: bool) -> Result<()> {
    let mut flags = CGEventFlags::empty();
    if shift {
        flags |= CGEventFlags::MaskShift;
    }
    if alt {
        flags |= CGEventFlags::MaskAlternate;
    }
    for down in [true, false] {
        let Some(event) = CGEvent::new_keyboard_event(None, keycode, down) else {
            return Err(MacOsError::Native(
                "could not create a keyboard event".into(),
            ));
        };
        CGEvent::set_flags(Some(&event), flags);
        CGEvent::post(CGEventTapLocation::SessionEventTap, Some(&event));
        std::thread::sleep(StdDuration::from_millis(18));
    }
    Ok(())
}

fn focus_web_area(window: &AXUIElement) -> bool {
    let mut stack = vec![CFRetained::from(window)];
    let mut visited = 0usize;
    while let Some(element) = stack.pop() {
        if visited >= MAX_ELEMENTS {
            break;
        }
        visited += 1;
        if string_attribute(&element, "AXRole").as_deref() == Some("AXWebArea") {
            unsafe {
                let yes = CFBoolean::new(true);
                return element.set_attribute_value(&cfstr("AXFocused"), yes.as_ref())
                    == AXError::Success;
            }
        }
        stack.extend(children(&element));
    }
    false
}

fn raise_window(window: &AXUIElement) -> bool {
    for attempt in 0..5 {
        unsafe {
            let _ = window.perform_action(&cfstr("AXRaise"));
            let yes = CFBoolean::new(true);
            let _ = window.set_attribute_value(&cfstr("AXMain"), yes.as_ref());
            let _ = window.set_attribute_value(&cfstr("AXFocused"), yes.as_ref());
        }
        if bool_attribute(window, "AXMain") {
            return true;
        }
        if attempt + 1 < 5 {
            std::thread::sleep(StdDuration::from_millis(120));
        }
    }
    false
}

fn focus_window(app: &NSRunningApplication, window: &AXUIElement) -> bool {
    let _ = app.activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows);
    std::thread::sleep(StdDuration::from_millis(350));
    let raised = raise_window(window);
    let _ = focus_web_area(window);
    std::thread::sleep(StdDuration::from_millis(350));
    raised
}

fn inferred_month(result: &WebReadResult) -> Option<(i32, u32)> {
    if result.month_years.len() == 1 {
        return result.month_years.iter().next().copied();
    }
    let mut best: Option<((i32, u32), usize)> = None;
    for year_month in result.month_years.iter().copied() {
        let grid = month_grid_days(year_month.0, year_month.1);
        let overlap = result.days.intersection(&grid).count();
        if overlap > best.map(|(_, count)| count).unwrap_or(0) {
            best = Some((year_month, overlap));
        }
    }
    if best.is_some() {
        return best.map(|(year_month, _)| year_month);
    }

    // Fallback for a view whose month heading was not exposed: choose the
    // month with the most visible day headers.
    let mut counts = std::collections::BTreeMap::<(i32, u32), usize>::new();
    for day in result.days.iter() {
        *counts.entry((day.year(), day.month())).or_default() += 1;
    }
    counts
        .into_iter()
        .max_by_key(|(_, count)| *count)
        .map(|(year_month, _)| year_month)
}

fn visible_week_monday(result: &WebReadResult) -> Option<chrono::NaiveDate> {
    let first = result.days.iter().min().copied()?;
    Some(first - Duration::days(first.weekday().num_days_from_monday() as i64))
}

fn navigation_difference(result: &WebReadResult, target: &WebSyncTarget) -> Option<i32> {
    match target.view {
        WebCalendarView::Month => {
            let (year, month) = inferred_month(result)?;
            let current = year * 12 + month as i32 - 1;
            Some(target.month_index() - current)
        }
        WebCalendarView::Workweek | WebCalendarView::Week => {
            let current = visible_week_monday(result)?;
            Some((target.monday() - current).num_weeks() as i32)
        }
    }
}

fn target_view_shape_matches(result: &WebReadResult, target: &WebSyncTarget) -> bool {
    if let Some(view) = result.outlook_view {
        return view == target.view;
    }
    let (Some(first), Some(last)) = (
        result.days.iter().min().copied(),
        result.days.iter().max().copied(),
    ) else {
        return false;
    };
    let span = (last - first).num_days();
    match target.view {
        WebCalendarView::Month => span >= 20,
        WebCalendarView::Workweek | WebCalendarView::Week => span < 10,
    }
}

fn target_is_visible(result: &WebReadResult, target: &WebSyncTarget) -> bool {
    target_view_shape_matches(result, target) && navigation_difference(result, target) == Some(0)
}

const KEY_LEFT_ARROW: u16 = 123;
const KEY_RIGHT_ARROW: u16 = 124;
const KEY_2: u16 = 19;
const KEY_3: u16 = 20;
const KEY_4: u16 = 21;

fn view_key(view: WebCalendarView) -> u16 {
    match view {
        WebCalendarView::Workweek => KEY_2,
        WebCalendarView::Week => KEY_3,
        WebCalendarView::Month => KEY_4,
    }
}

/// Move an already-visible Outlook Web calendar to the same period as the
/// dashboard. View selection uses Outlook Web's documented Shift+Alt+2/3/4
/// shortcuts. Month-to-month navigation prefers Outlook Web's go-to-month
/// control (the month/year toolbar heading) over repeated stepping; the
/// standard previous/next toolbar buttons correct any remainder or serve as
/// fallback when the picker does not behave as expected. Keyboard shortcuts
/// are the last resort: they only reach the page when it already has keyboard
/// focus, while the toolbar buttons are reliably exposed through accessibility.
/// Mouse clicks are bounded to the raised calendar window and are only used
/// for manual dashboard refreshes.
fn navigate_browser_calendar(
    browser: &str,
    window_title_contains: Option<&str>,
    target: &WebSyncTarget,
) -> Result<()> {
    let app = browser_running_application(browser)?;
    let pid = app.processIdentifier();
    let windows = calendar_window_refs(browser, StdDuration::from_secs(8))?;
    let needle = window_title_contains.map(str::to_ascii_lowercase);
    let Some((_, initial_result, window)) = windows.into_iter().find(|(title, _, _)| {
        needle
            .as_ref()
            .is_none_or(|needle| title.to_ascii_lowercase().contains(needle))
    }) else {
        return Err(MacOsError::CalendarNotVisible(format!(
            "no Outlook calendar found in the front tab of any {browser} window"
        )));
    };

    // The common case is a refresh of the period already on screen. Do not
    // raise the browser or synthesize input in that case.
    if target_is_visible(&initial_result, target) {
        return Ok(());
    }

    let window_raised = focus_window(&app, &window);

    // Keyboard shortcuts are ignored while the browser chrome or a text field
    // has focus. If the view itself has to change, first use one of Outlook's
    // own navigation buttons; that click focuses the web page and only moves it
    // by one period, which the normal navigation below corrects.
    if !target_view_shape_matches(&initial_result, target)
        && focus_page_with_standard_click(&window, &initial_result)
    {
        std::thread::sleep(StdDuration::from_millis(500));
    }

    // Select the matching Outlook view first. If it is already selected this
    // shortcut is harmless; if not, the subsequent scan measures the period in
    // the correct units (weeks or months). The process-targeted key event is
    // preferred; the next retry falls back to a session event because Chromium
    // does not reliably deliver synthetic process-targeted keys.
    press_key(pid, view_key(target.view), true, true)?;
    std::thread::sleep(StdDuration::from_millis(900));

    let today = Local::now().date_naive();
    let mut last_result = None;
    let mut use_global_view_key = true;
    let mut picker_attempted = false;
    for _round in 0..4 {
        let deadline = Instant::now() + StdDuration::from_secs(6);
        let result = scan_window(window.clone(), today, deadline);
        if !target_view_shape_matches(&result, target) {
            // A scan can catch the old view while Outlook is still replacing
            // it. Reassert the view shortcut and wait rather than measuring a
            // month as if it were a week (or vice versa).
            if use_global_view_key && window_raised && bool_attribute(&window, "AXMain") {
                press_key_global(view_key(target.view), true, true)?;
            } else {
                press_key(pid, view_key(target.view), true, true)?;
            }
            use_global_view_key = !use_global_view_key;
            std::thread::sleep(StdDuration::from_millis(900));
            continue;
        }
        if target_is_visible(&result, target) {
            // Let Outlook finish loading the newly selected period before the
            // real scrape begins.
            std::thread::sleep(StdDuration::from_millis(1200));
            return Ok(());
        }
        let Some(diff) = navigation_difference(&result, target) else {
            return Err(MacOsError::CalendarNotVisible(
                "could not determine which period Outlook Web is showing".into(),
            ));
        };
        if diff == 0 {
            std::thread::sleep(StdDuration::from_millis(1200));
            return Ok(());
        }
        if diff.abs() > 120 {
            return Err(MacOsError::CalendarNotVisible(format!(
                "target {} is too far from the visible Outlook Web period",
                target.describe()
            )));
        }
        // Month targets prefer Outlook Web's go-to-month control: one picker
        // jump replaces any number of previous/next steps. The measured loop
        // below verifies the result and corrects any remainder with the
        // standard period buttons, so a picker failure costs one extra round.
        if target.view == WebCalendarView::Month && !picker_attempted {
            picker_attempted = true;
            if attempt_month_picker_jump(&window, pid, target) {
                continue;
            }
        }
        let forward = diff > 0;
        for _ in 0..diff.abs() {
            // Re-find the button for every step: Outlook replaces bits of its
            // accessibility tree while the grid redraws, so retaining one
            // element across clicks is unreliable. If the button cannot be
            // found or clicked, use the documented Shift+Arrow shortcut as a
            // fallback now that the page has been clicked/focused.
            if !click_period_button(&window, target.view, forward) {
                let key = if forward {
                    KEY_RIGHT_ARROW
                } else {
                    KEY_LEFT_ARROW
                };
                if window_raised && bool_attribute(&window, "AXMain") {
                    press_key_global(key, true, false)?;
                } else {
                    press_key(pid, key, true, false)?;
                }
            }
            std::thread::sleep(StdDuration::from_millis(140));
        }
        last_result = Some(result);
        std::thread::sleep(StdDuration::from_millis(900));
    }

    let detail = last_result
        .as_ref()
        .and_then(|result| navigation_difference(result, target))
        .map(|diff| format!("; still {diff} periods away"))
        .unwrap_or_default();
    Err(MacOsError::CalendarNotVisible(format!(
        "could not navigate Outlook Web to {}{}",
        target.describe(),
        detail
    )))
}

fn calendar_window_refs(
    browser: &str,
    time_budget: StdDuration,
) -> Result<Vec<(String, WebReadResult, CFRetained<AXUIElement>)>> {
    let app = browser_application_element(browser)?;
    for attempt in 0..2 {
        let mut found = Vec::new();
        let today = Local::now().date_naive();
        let deadline = Instant::now() + time_budget;
        let windows_value = copy_attribute(&app, "AXWindows");
        let windows = windows_value.and_then(|v| v.downcast::<CFArray>().ok());
        if let Some(windows) = windows {
            let typed: &CFArray<CFType> =
                unsafe { &*(&*windows as *const CFArray).cast::<CFArray<CFType>>() };
            for item in typed.iter() {
                let Ok(window) = item.downcast::<AXUIElement>() else {
                    continue;
                };
                if bool_attribute(&window, "AXMinimized") {
                    continue;
                }
                let result = scan_window(window.clone(), today, deadline);
                if !result.blocks.is_empty() || !result.days.is_empty() {
                    let title = string_attribute(&window, "AXTitle").unwrap_or_default();
                    found.push((title, result, window.clone()));
                }
            }
        }
        if !found.is_empty() || attempt == 1 {
            return Ok(found);
        }
        // The first scan immediately after AXManualAccessibility can be empty:
        // Chromium builds the AX tree asynchronously.
        std::thread::sleep(StdDuration::from_millis(1500));
    }
    Ok(Vec::new())
}

fn ax_point(element: &AXUIElement, attribute: &str) -> Option<CGPoint> {
    let value = copy_attribute(element, attribute)?
        .downcast::<AXValue>()
        .ok()?;
    let mut point = CGPoint::ZERO;
    let ptr = NonNull::new((&mut point as *mut CGPoint).cast())?;
    unsafe { value.value(AXValueType::CGPoint, ptr) }.then_some(point)
}

fn ax_size(element: &AXUIElement, attribute: &str) -> Option<CGSize> {
    let value = copy_attribute(element, attribute)?
        .downcast::<AXValue>()
        .ok()?;
    let mut size = CGSize::default();
    let ptr = NonNull::new((&mut size as *mut CGSize).cast())?;
    unsafe { value.value(AXValueType::CGSize, ptr) }.then_some(size)
}

fn post_mouse_event(event_type: CGEventType, point: CGPoint) -> bool {
    let Some(event) = CGEvent::new_mouse_event(None, event_type, point, CGMouseButton::Left) else {
        return false;
    };
    CGEvent::post(CGEventTapLocation::SessionEventTap, Some(&event));
    true
}

fn current_mouse_location() -> Option<CGPoint> {
    CGEvent::new(None).map(|event| CGEvent::location(Some(&event)))
}

/// Click the center of an accessibility element after proving that the center
/// lies inside the already-raised target window. The pointer is restored after
/// the click. Process-targeted mouse events are not delivered reliably by
/// Chromium, so this intentionally uses a session event; the caller only uses
/// it for explicit manual refreshes after raising and focusing the exact
/// calendar window.
fn click_element_center(window: &AXUIElement, element: &AXUIElement) -> bool {
    let Some(position) = ax_point(element, "AXPosition") else {
        return false;
    };
    let Some(size) = ax_size(element, "AXSize") else {
        return false;
    };
    let point = CGPoint::new(
        position.x + size.width / 2.0,
        position.y + size.height / 2.0,
    );
    let inside_window = match (ax_point(window, "AXPosition"), ax_size(window, "AXSize")) {
        (Some(window_position), Some(window_size)) => {
            point.x >= window_position.x
                && point.y >= window_position.y
                && point.x <= window_position.x + window_size.width
                && point.y <= window_position.y + window_size.height
        }
        _ => false,
    };
    if !inside_window {
        return false;
    }

    // Chromium can reorder overlapping browser windows asynchronously after a
    // scan. Reassert the target immediately before using global coordinates.
    if !raise_window(window) {
        return false;
    }
    std::thread::sleep(StdDuration::from_millis(180));

    let restore = current_mouse_location();
    for event_type in [
        CGEventType::MouseMoved,
        CGEventType::LeftMouseDown,
        CGEventType::LeftMouseUp,
    ] {
        if !post_mouse_event(event_type, point) {
            return false;
        }
        std::thread::sleep(StdDuration::from_millis(45));
    }
    std::thread::sleep(StdDuration::from_millis(80));
    if let Some(original) = restore {
        let _ = post_mouse_event(CGEventType::MouseMoved, original);
    }
    true
}

fn navigation_label_matches(label: &str, view: WebCalendarView, forward: bool) -> bool {
    let label = label.trim_start();
    let prefixes: &[&str] = match (view, forward) {
        (WebCalendarView::Month, true) => &[
            "go to next month",
            "ga naar volgende maand",
            "ga naar de volgende maand",
        ],
        (WebCalendarView::Month, false) => &[
            "go to previous month",
            "ga naar vorige maand",
            "ga naar de vorige maand",
        ],
        (_, true) => &[
            "go to next week",
            "ga naar volgende week",
            "ga naar de volgende week",
        ],
        (_, false) => &[
            "go to previous week",
            "ga naar vorige week",
            "ga naar de vorige week",
        ],
    };
    prefixes.iter().any(|prefix| label.starts_with(prefix))
}

fn today_label_matches(label: &str) -> bool {
    let label = label.trim_start();
    label.starts_with("go to today") || label.starts_with("ga naar vandaag")
}

/// Find the rightmost matching button. Outlook exposes same-labelled mini-month
/// arrows in the left sidebar in month view; the main period controls are the
/// matching buttons farther right, beside the Today button. The label itself is
/// discarded before returning, preserving this module's privacy invariant.
fn find_standard_button(
    window: &AXUIElement,
    matches: impl Fn(&str) -> bool,
) -> Option<CFRetained<AXUIElement>> {
    let mut stack = vec![CFRetained::from(window)];
    let mut visited = 0usize;
    let mut best: Option<(CFRetained<AXUIElement>, f64)> = None;
    while let Some(element) = stack.pop() {
        if visited >= MAX_ELEMENTS {
            break;
        }
        visited += 1;
        if string_attribute(&element, "AXRole").as_deref() == Some("AXButton") {
            if let Some(label) = first_string(&element, &["AXDescription", "AXTitle"]) {
                // A calendar event whose title happens to begin with a navigation
                // phrase must never be treated as a toolbar control.
                if parse_event_label(&label).is_none()
                    && !looks_like_unparsed_event(&label)
                    && matches(&label.to_ascii_lowercase())
                {
                    let x = ax_point(&element, "AXPosition")
                        .map(|point| point.x)
                        .unwrap_or(f64::NEG_INFINITY);
                    if best.as_ref().is_none_or(|(_, best_x)| x > *best_x) {
                        best = Some((element.clone(), x));
                    }
                }
            }
        }
        stack.extend(children(&element));
    }
    best.map(|(element, _)| element)
}

fn click_button_matching(window: &AXUIElement, matches: impl Fn(&str) -> bool) -> bool {
    let Some(button) = find_standard_button(window, matches) else {
        return false;
    };
    click_element_center(window, &button)
}

fn click_period_button(window: &AXUIElement, view: WebCalendarView, forward: bool) -> bool {
    click_button_matching(window, |label| {
        navigation_label_matches(label, view, forward)
    })
}

fn click_today_button(window: &AXUIElement) -> bool {
    click_button_matching(window, today_label_matches)
}

const KEY_ESCAPE: u16 = 53;

/// The go-to-month entry control: Outlook Web's month/year toolbar heading is a
/// button such as "December 2026, select to change the month" (or the Dutch
/// equivalent with "selecteer"). "select" is a substring of both the English
/// and Dutch phrasings, so one test covers both localizations.
fn month_picker_heading_matches(label: &str) -> bool {
    parse_month_year(label).is_some() && label.to_ascii_lowercase().contains("select")
}

/// A month button inside the go-to-month picker: a bare month name, optionally
/// followed by a 4-digit year — "December", "December 2026", "december 2026".
/// Returns (month, year).
fn bare_month_button(label: &str) -> Option<(u32, Option<i32>)> {
    let mut parts = label.split_whitespace();
    let month = crate::macos::outlook_labels::month_name_number(parts.next()?)?;
    let year = match parts.next() {
        None => None,
        Some(token) => Some(token.parse::<i32>().ok().filter(|y| (2000..=2100).contains(y))?),
    };
    if parts.next().is_some() {
        return None;
    }
    Some((month, year))
}

fn year_nav_label_matches(label: &str, forward: bool) -> bool {
    let label = label.trim_start().to_ascii_lowercase();
    let (en, nl) = if forward {
        (["next year"].as_slice(), ["volgend jaar", "volgende jaar"].as_slice())
    } else {
        (["previous year"].as_slice(), ["vorig jaar", "vorige jaar"].as_slice())
    };
    en.iter().chain(nl.iter()).any(|phrase| label.contains(phrase))
}

/// Privacy-filtered scan of the go-to-month picker: only month numbers, years,
/// and navigation-button presence escape; label text is dropped in-place.
#[derive(Default)]
struct PickerControls {
    /// (month, optional explicit year, element) for bare month buttons found.
    month_buttons: Vec<(u32, Option<i32>, CFRetained<AXUIElement>)>,
    /// Bare 4-digit years shown in headings/static text — the picker's year.
    years: Vec<i32>,
}

fn scan_picker_controls(window: &AXUIElement) -> PickerControls {
    let mut out = PickerControls::default();
    let mut stack = vec![CFRetained::from(window)];
    let mut visited = 0usize;
    while let Some(element) = stack.pop() {
        if visited >= MAX_ELEMENTS {
            break;
        }
        visited += 1;
        let role = string_attribute(&element, "AXRole").unwrap_or_default();
        if role == "AXButton" {
            if let Some(label) = first_string(&element, &["AXDescription", "AXTitle"]) {
                if parse_event_label(&label).is_none() && !looks_like_unparsed_event(&label) {
                    if let Some((month, year)) = bare_month_button(label.trim()) {
                        out.month_buttons.push((month, year, element.clone()));
                    } else if let Ok(year) = label.trim().parse::<i32>() {
                        if (2000..=2100).contains(&year) {
                            out.years.push(year);
                        }
                    }
                }
            }
        } else if matches!(role.as_str(), "AXStaticText" | "AXHeading") {
            if let Some(text) = first_string(&element, &["AXValue", "AXTitle", "AXDescription"]) {
                if let Ok(year) = text.trim().parse::<i32>() {
                    if (2000..=2100).contains(&year) {
                        out.years.push(year);
                    }
                }
            }
        }
        stack.extend(children(&element));
    }
    out
}

/// Navigate month-to-month with Outlook Web's go-to-month control rather than
/// repeated previous/next clicks: open the month/year toolbar heading, step the
/// picker's year when needed, and click the target month directly. Every step
/// is verified by rescanning; any surprise closes the picker with Escape and
/// returns false so the caller falls back to the standard period buttons.
fn attempt_month_picker_jump(
    window: &CFRetained<AXUIElement>,
    pid: libc::pid_t,
    target: &WebSyncTarget,
) -> bool {
    let Some(heading) = find_standard_button(window, month_picker_heading_matches) else {
        return false;
    };
    if !click_element_center(window, &heading) {
        return false;
    }
    std::thread::sleep(StdDuration::from_millis(700));

    let close_and_fail = |pid: libc::pid_t| {
        let _ = press_key(pid, KEY_ESCAPE, false, false);
        std::thread::sleep(StdDuration::from_millis(250));
        false
    };

    let controls = scan_picker_controls(window);
    // A real picker offers most months of a year; anything less is not a
    // layout this implementation understands.
    if controls.month_buttons.len() < 6 {
        return close_and_fail(pid);
    }

    let target_year = target.date.year();
    let target_month = target.date.month();

    // Step the picker year when it is explicit and different. Year navigation
    // buttons are re-found for every click because Outlook rebuilds the picker
    // tree while it redraws, same as the main grid.
    for _ in 0..4 {
        let current_year = scan_picker_controls(window).years.into_iter().max();
        match current_year {
            Some(year) if year != target_year => {
                let forward = target_year > year;
                if !click_button_matching(window, |label| year_nav_label_matches(label, forward)) {
                    return close_and_fail(pid);
                }
                std::thread::sleep(StdDuration::from_millis(350));
            }
            _ => break,
        }
    }

    let controls = scan_picker_controls(window);
    let button = controls.month_buttons.iter().find(|(month, year, _)| {
        // Bare month buttons live in the picker's displayed year (stepped to
        // the target year above); explicit-year buttons must match exactly.
        *month == target_month && (year.is_none() || *year == Some(target_year))
    });
    let Some((_, _, element)) = button else {
        return close_and_fail(pid);
    };
    if !click_element_center(window, element) {
        return close_and_fail(pid);
    }
    std::thread::sleep(StdDuration::from_millis(900));
    true
}

fn result_is_month_shaped(result: &WebReadResult) -> bool {
    if let Some(view) = result.outlook_view {
        return view == WebCalendarView::Month;
    }
    match (
        result.days.iter().min().copied(),
        result.days.iter().max().copied(),
    ) {
        (Some(first), Some(last)) => (last - first).num_days() >= 20,
        _ => false,
    }
}

/// Put keyboard focus in the web page with the least disruptive standard click
/// available. A single period navigation is preferred over Today because it
/// moves the browser by at most one displayed period; the subsequent measured
/// navigation corrects it. Today is the fallback because it is always present
/// in the main calendar toolbar.
fn focus_page_with_standard_click(window: &AXUIElement, result: &WebReadResult) -> bool {
    let current_view = if result_is_month_shaped(result) {
        WebCalendarView::Month
    } else {
        WebCalendarView::Workweek
    };
    click_period_button(window, current_view, true) || click_today_button(window)
}

/// Strictly privacy-filtered diagnostic for Outlook's standard period controls.
/// Only well-known navigation button labels are returned; event labels never match.
pub fn debug_navigation_labels(
    browser: &str,
    window_title_contains: Option<&str>,
) -> Result<Vec<String>> {
    let needle = window_title_contains.map(str::to_ascii_lowercase);
    let mut labels = Vec::new();
    for (title, _, window) in calendar_window_refs(browser, StdDuration::from_secs(8))? {
        if needle
            .as_ref()
            .is_some_and(|needle| !title.to_ascii_lowercase().contains(needle))
        {
            continue;
        }
        let mut stack = vec![window];
        let mut visited = 0usize;
        while let Some(element) = stack.pop() {
            if visited >= MAX_ELEMENTS {
                break;
            }
            visited += 1;
            if string_attribute(&element, "AXRole").as_deref() != Some("AXButton") {
                stack.extend(children(&element));
                continue;
            }
            if let Some(label) = first_string(&element, &["AXDescription", "AXTitle"]) {
                let lower = label.to_ascii_lowercase();
                let standard = lower.starts_with("go to next")
                    || lower.starts_with("go to previous")
                    || lower.starts_with("go to today")
                    || lower.starts_with("ga naar volgende")
                    || lower.starts_with("ga naar vorige")
                    || lower.starts_with("ga naar vandaag")
                    || lower.contains("select to change the month");
                if standard && label.len() < 120 {
                    let pos = ax_point(&element, "AXPosition");
                    let size = ax_size(&element, "AXSize");
                    let geometry = match (pos, size) {
                        (Some(p), Some(z)) => {
                            format!(" x={} y={} w={} h={}", p.x, p.y, z.width, z.height)
                        }
                        _ => " no-geometry".into(),
                    };
                    labels.push(format!("{label}{geometry}"));
                }
            }
            stack.extend(children(&element));
        }
    }
    labels.sort();
    labels.dedup();
    Ok(labels)
}

/// Privacy-filtered probe of the go-to-month picker: clicks the month/year
/// toolbar heading and reports only what the picker scan understands — month
/// numbers, years, year-navigation presence — never label text. Used by the
/// --debug-web-month-picker CLI flag to verify the picker structure live.
pub fn debug_month_picker(
    browser: &str,
    window_title_contains: Option<&str>,
) -> Result<Vec<String>> {
    let needle = window_title_contains.map(str::to_ascii_lowercase);
    let Some((_, _, window)) = calendar_window_refs(browser, StdDuration::from_secs(8))?
        .into_iter()
        .find(|(title, _, _)| {
            needle
                .as_ref()
                .is_none_or(|needle| title.to_ascii_lowercase().contains(needle))
        })
    else {
        return Err(MacOsError::CalendarNotVisible(format!(
            "no Outlook calendar found in the front tab of any {browser} window"
        )));
    };
    let app = browser_running_application(browser)?;
    let _ = focus_window(&app, &window);

    let mut lines = Vec::new();
    let Some(heading) = find_standard_button(&window, month_picker_heading_matches) else {
        lines.push("heading_button=not-found".to_string());
        return Ok(lines);
    };
    lines.push("heading_button=found".to_string());
    if !click_element_center(&window, &heading) {
        lines.push("heading_click=failed".to_string());
        return Ok(lines);
    }
    std::thread::sleep(StdDuration::from_millis(900));

    let controls = scan_picker_controls(&window);
    lines.push(format!("picker_month_buttons={}", controls.month_buttons.len()));
    let mut months: Vec<String> = controls
        .month_buttons
        .iter()
        .map(|(month, year, _)| match year {
            Some(year) => format!("{month}/{year}"),
            None => format!("{month}"),
        })
        .collect();
    months.sort();
    lines.push(format!("picker_months={}", months.join(",")));
    lines.push(format!("picker_years={:?}", controls.years));
    lines.push(format!(
        "year_nav_next={} year_nav_prev={}",
        find_standard_button(&window, |l| year_nav_label_matches(l, true)).is_some(),
        find_standard_button(&window, |l| year_nav_label_matches(l, false)).is_some()
    ));
    // Close the picker again so the probe leaves Outlook as it found it.
    let _ = press_key(app.processIdentifier(), KEY_ESCAPE, false, false);
    Ok(lines)
}

pub fn list_calendar_windows(browser: &str) -> Result<Vec<BrowserWindowSummary>> {
    Ok(calendar_window_refs(browser, StdDuration::from_secs(20))?
        .into_iter()
        .map(|(title, result, _)| BrowserWindowSummary {
            title,
            days: result.days.len(),
            events: result.blocks.len(),
        })
        .collect())
}

pub fn read_browser(
    browser: &str,
    window_title_contains: Option<&str>,
    time_budget: StdDuration,
) -> Result<WebReadResult> {
    let mut out = WebReadResult::default();
    let needle = window_title_contains.map(str::to_ascii_lowercase);
    for (title, result, _) in calendar_window_refs(browser, time_budget)? {
        if needle
            .as_ref()
            .is_some_and(|needle| !title.to_ascii_lowercase().contains(needle))
        {
            continue;
        }
        out.merge(result);
    }
    if out.blocks.is_empty() && out.days.is_empty() {
        let where_clause = window_title_contains
            .map(|v| format!(" whose title contains {v:?}"))
            .unwrap_or_default();
        return Err(MacOsError::CalendarNotVisible(format!(
            "no Outlook calendar found in the front tab of any {browser} window{where_clause}"
        )));
    }
    Ok(out)
}

fn read_browser_twice(browser: &str, window_title_contains: Option<&str>) -> Result<WebReadResult> {
    match read_browser(browser, window_title_contains, StdDuration::from_secs(20)) {
        Ok(result) => Ok(result),
        Err(MacOsError::CalendarNotVisible(_)) => {
            // The page may be mid-redraw; try once more before giving up.
            std::thread::sleep(StdDuration::from_secs(2));
            read_browser(browser, window_title_contains, StdDuration::from_secs(20))
        }
        Err(other) => Err(other),
    }
}

/// Read a browser calendar with the Python app's refresh-time retry/open behavior.
/// Cache writes stay outside this module; this function only performs native
/// browser/AX interaction and returns the parsed blocks. When `sync_target` is
/// present (manual dashboard refreshes only), the visible Outlook view is first
/// moved to the same week or month using Outlook Web's documented keyboard
/// shortcuts.
pub fn read_browser_with_open(
    browser: &str,
    window_title_contains: Option<&str>,
    profile_directory: Option<&str>,
    url: Option<&str>,
    open_if_missing: bool,
    allow_open: bool,
    sync_target: Option<&WebSyncTarget>,
) -> Result<WebReadResult> {
    let initial = match read_browser_twice(browser, window_title_contains) {
        Ok(result) => result,
        Err(MacOsError::CalendarNotVisible(first_error)) => {
            if !(allow_open && open_if_missing && url.is_some()) {
                return Err(MacOsError::CalendarNotVisible(first_error));
            }
            crate::macos::browser::open_in_browser(browser, profile_directory, url)?;
            let deadline = Instant::now() + StdDuration::from_secs(45);
            let mut opened = None;
            while Instant::now() < deadline {
                std::thread::sleep(StdDuration::from_millis(2500));
                if read_browser(browser, window_title_contains, StdDuration::from_secs(5)).is_ok() {
                    // Let the freshly loaded page fill in all events, then read for real.
                    std::thread::sleep(StdDuration::from_secs(3));
                    opened = Some(read_browser(
                        browser,
                        window_title_contains,
                        StdDuration::from_secs(20),
                    )?);
                    break;
                }
            }
            match opened {
                Some(result) => result,
                None => {
                    return Err(MacOsError::CalendarNotVisible(format!(
                    "opened {} in {browser}, but no calendar appeared (signed in? calendar view?)",
                    url.unwrap_or(crate::macos::browser::DEFAULT_OUTLOOK_URL)
                )))
                }
            }
        }
        Err(other) => return Err(other),
    };

    if let Some(target) = sync_target {
        navigate_browser_calendar(browser, window_title_contains, target)?;
        return read_browser(browser, window_title_contains, StdDuration::from_secs(20));
    }
    Ok(initial)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn date(value: &str) -> NaiveDate {
        NaiveDate::parse_from_str(value, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn parses_outlook_view_from_address_without_keeping_url() {
        assert_eq!(
            outlook_view_from_address("https://outlook.office.com/calendar/view/workweek"),
            Some(WebCalendarView::Workweek)
        );
        assert_eq!(
            outlook_view_from_address("outlook.office.com/calendar/view/month?culture=en-us"),
            Some(WebCalendarView::Month)
        );
        assert_eq!(
            outlook_view_from_address("https://outlook.live.com/calendar/view/week"),
            Some(WebCalendarView::Week)
        );
        assert_eq!(outlook_view_from_address("https://example.com/week"), None);
    }

    #[test]
    fn week_navigation_difference_uses_monday_periods() {
        let mut result = WebReadResult::default();
        for day in 0..5 {
            result.days.insert(date("2026-01-05") + Duration::days(day));
        }
        let target = WebSyncTarget {
            view: WebCalendarView::Workweek,
            date: date("2026-01-19"),
        };
        assert_eq!(navigation_difference(&result, &target), Some(2));
        assert!(target_view_shape_matches(&result, &target));
    }

    #[test]
    fn month_navigation_difference_uses_month_index() {
        let mut result = WebReadResult::default();
        result.month_years.insert((2026, 1));
        result.days.extend(month_grid_days(2026, 1));
        let target = WebSyncTarget {
            view: WebCalendarView::Month,
            date: date("2025-11-15"),
        };
        assert_eq!(navigation_difference(&result, &target), Some(-2));
        assert!(target_view_shape_matches(&result, &target));
    }

    #[test]
    fn matches_month_picker_heading_in_both_languages() {
        assert!(month_picker_heading_matches(
            "December 2026, select to change the month"
        ));
        assert!(month_picker_heading_matches(
            "2026 December, select to change the month"
        ));
        assert!(month_picker_heading_matches(
            "december 2026, selecteer om de maand te wijzigen"
        ));
        // Plain grid headings are not clickable picker controls.
        assert!(!month_picker_heading_matches("December 2026"));
        assert!(!month_picker_heading_matches("go to next month"));
    }

    #[test]
    fn parses_bare_month_buttons() {
        assert_eq!(bare_month_button("December"), Some((12, None)));
        assert_eq!(bare_month_button("December 2026"), Some((12, Some(2026))));
        assert_eq!(bare_month_button("december 2026"), Some((12, Some(2026))));
        assert_eq!(bare_month_button("januari"), Some((1, None)));
        assert_eq!(bare_month_button("Dec 2027"), Some((12, Some(2027))));
        // Not month buttons: weekdays, day cells, headings with extra text.
        assert_eq!(bare_month_button("December 2026, select to change the month"), None);
        assert_eq!(bare_month_button("4 december"), None);
        assert_eq!(bare_month_button("next month"), None);
    }

    #[test]
    fn matches_year_navigation_labels() {
        assert!(year_nav_label_matches("go to next year", true));
        assert!(year_nav_label_matches("previous year", false));
        assert!(year_nav_label_matches("ga naar volgend jaar", true));
        assert!(year_nav_label_matches("vorige jaar", false));
        assert!(!year_nav_label_matches("go to next month", true));
        assert!(!year_nav_label_matches("go to previous month", false));
    }

    #[test]
    fn month_target_normalizes_any_day_to_its_month() {
        // FRA-5: any displayed date within a month yields the same month index,
        // so a refresh always syncs the containing month regardless of the day.
        let first = WebSyncTarget {
            view: WebCalendarView::Month,
            date: date("2026-12-01"),
        };
        let mid = WebSyncTarget {
            view: WebCalendarView::Month,
            date: date("2026-12-15"),
        };
        let last = WebSyncTarget {
            view: WebCalendarView::Month,
            date: date("2026-12-31"),
        };
        assert_eq!(first.month_index(), mid.month_index());
        assert_eq!(mid.month_index(), last.month_index());
        assert_eq!(first.describe(), "December 2026");
    }

    #[test]
    fn matches_standard_period_navigation_labels() {
        assert!(navigation_label_matches(
            "go to next week 2026, december 07–11",
            WebCalendarView::Workweek,
            true
        ));
        assert!(navigation_label_matches(
            "go to previous month 2026 november",
            WebCalendarView::Month,
            false
        ));
        assert!(navigation_label_matches(
            "ga naar volgende week",
            WebCalendarView::Week,
            true
        ));
        assert!(!navigation_label_matches(
            "go to next month january",
            WebCalendarView::Workweek,
            true
        ));
    }
}
