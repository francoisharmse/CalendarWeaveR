use crate::core::model::{WebCalendarView, WebSyncTarget};
use crate::state::{week_start_today, AppState};
use chrono::NaiveDate;
use serde_json::{json, Value};
#[cfg(target_os = "macos")]
use tauri::window::{Effect, EffectState, EffectsBuilder};
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, PhysicalPosition, State,
    TitleBarStyle, WebviewUrl, WebviewWindowBuilder,
};

const DEFAULT_OUTLOOK_URL: &str = "https://outlook.office.com/calendar/view/workweek";

#[cfg(target_os = "macos")]
fn glass_effects() -> tauri::utils::config::WindowEffectsConfig {
    EffectsBuilder::new()
        .effects([Effect::LiquidGlassRegular, Effect::WindowBackground])
        .state(EffectState::Active)
        .radius(14.0)
        .interactive(true)
        .build()
}


/// Bring the application itself to the foreground. CalendarWeaveR is an
/// LSUIElement menu-bar agent: `window.set_focus()` only makes a window key
/// within the app, it does not raise the app above other applications, so
/// windows can open behind whatever the user was doing. Windows also get
/// media/event throttling while their app is inactive, which freezes the
/// splash video. NSApplication activation fixes both.
#[cfg(target_os = "macos")]
fn activate_app(app: &AppHandle) {
    let _ = app.run_on_main_thread(move || {
        let Some(mtm) = objc2::MainThreadMarker::new() else {
            return;
        };
        let ns_app = objc2_app_kit::NSApplication::sharedApplication(mtm);
        ns_app.activate();
        // Belt-and-braces for accessory apps on older macOS behaviors; deprecated
        // since macOS 14 but still functional and harmless after activate().
        #[allow(deprecated)]
        ns_app.activateIgnoringOtherApps(true);
    });
}

#[cfg(not(target_os = "macos"))]
fn activate_app(_app: &AppHandle) {}

#[tauri::command]
pub fn get_week(
    state: State<'_, AppState>,
    start: Option<String>,
    days: Option<u64>,
) -> Result<Value, String> {
    let cfg = state.load_config_model()?;
    let first = match start {
        Some(value) => NaiveDate::parse_from_str(&value, "%Y-%m-%d")
            .map_err(|_| format!("invalid start date {value:?}"))?,
        None => week_start_today(),
    };
    let days = days.unwrap_or(7).clamp(1, 42) as usize;
    let agenda = state.agenda_for(&cfg, first, days);
    let mut out = serde_json::to_value(&agenda).map_err(|e| e.to_string())?;
    if let Some(obj) = out.as_object_mut() {
        obj.insert(
            "settings".into(),
            json!({
                "day_start_hour": cfg.day_start_hour,
                "day_end_hour": cfg.day_end_hour,
                "refresh_minutes": cfg.refresh_minutes
            }),
        );
        obj.insert("last_refresh".into(), state.last_refresh());
    }
    Ok(out)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn refresh(
    app: AppHandle,
    state: State<'_, AppState>,
    open_missing: Option<bool>,
    sync_view: Option<String>,
    sync_date: Option<String>,
) -> Result<Value, String> {
    let state = state.inner().clone();
    let allow_open = open_missing.unwrap_or(false);
    let sync_target = match (sync_view, sync_date) {
        (Some(view), Some(date)) => {
            let view = WebCalendarView::parse(&view)
                .ok_or_else(|| format!("invalid calendar sync view {view:?}"))?;
            let date = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
                .map_err(|_| format!("invalid calendar sync date {date:?}"))?;
            Some(WebSyncTarget { view, date })
        }
        (None, None) => None,
        _ => {
            return Err(
                "sync_view and sync_date must either both be present or both be absent".into(),
            )
        }
    };
    let _ = app.emit("refresh-started", ());
    let results = tauri::async_runtime::spawn_blocking(move || {
        state.run_refresh(allow_open, sync_target.as_ref())
    })
    .await
    .map_err(|e| format!("refresh worker failed: {e}"))?;
    let _ = app.emit("refresh-finished", ());
    let _ = app.emit("agenda-changed", ());
    app.state::<AppState>().wake();
    Ok(json!({ "results": results }))
}

#[tauri::command]
pub fn fit_calendar_window(app: AppHandle, width: f64, height: f64) -> Result<(), String> {
    let Some(window) = app.get_webview_window("main") else {
        return Ok(());
    };

    let mut width = width.clamp(680.0, 2400.0);
    let mut height = height.clamp(480.0, 1800.0);
    let work_area = window
        .current_monitor()
        .ok()
        .flatten()
        .map(|monitor| (monitor.work_area().to_owned(), monitor.scale_factor()));

    if let Some((work_area, scale)) = &work_area {
        let max_width = ((work_area.size.width as f64 / scale) - 24.0).max(680.0);
        let max_height = ((work_area.size.height as f64 / scale) - 24.0).max(480.0);
        width = width.min(max_width);
        height = height.min(max_height);
    }

    window
        .set_min_size(Some(LogicalSize::new(width, height)))
        .map_err(|e| e.to_string())?;

    let scale = window.scale_factor().unwrap_or(1.0);
    if let Ok(inner) = window.inner_size() {
        let current_width = inner.width as f64 / scale;
        let current_height = inner.height as f64 / scale;
        if current_width + 0.5 < width || current_height + 0.5 < height {
            window
                .set_size(LogicalSize::new(
                    width.max(current_width),
                    height.max(current_height),
                ))
                .map_err(|e| e.to_string())?;
        }
    }

    if let (Some((work_area, _)), Ok(position), Ok(size)) =
        (work_area, window.outer_position(), window.outer_size())
    {
        let min_x = work_area.position.x + 8;
        let min_y = work_area.position.y + 8;
        let max_x =
            (work_area.position.x + work_area.size.width as i32 - size.width as i32 - 8).max(min_x);
        let max_y = (work_area.position.y + work_area.size.height as i32 - size.height as i32 - 8)
            .max(min_y);
        let x = position.x.clamp(min_x, max_x);
        let y = position.y.clamp(min_y, max_y);
        if x != position.x || y != position.y {
            let _ = window.set_position(PhysicalPosition::new(x, y));
        }
    }

    Ok(())
}

#[tauri::command]
pub fn get_config(state: State<'_, AppState>) -> Result<Value, String> {
    let config = state.load_config()?;
    Ok(json!({
        "config": config,
        "types": ["apple", "web", "ics"],
        "browsers": {
            "edge": "Microsoft Edge",
            "chrome": "Google Chrome",
            "brave": "Brave Browser"
        },
        "default_outlook_url": DEFAULT_OUTLOOK_URL,
        "config_path": state.config_path().display().to_string()
    }))
}

#[tauri::command]
pub fn save_config(
    app: AppHandle,
    state: State<'_, AppState>,
    config: Value,
) -> Result<Value, String> {
    let normalized = state.save_config(config)?;
    let _ = app.emit("agenda-changed", ());
    Ok(json!({ "ok": true, "config": normalized }))
}

#[cfg(target_os = "macos")]
#[tauri::command]
pub async fn list_apple_calendars() -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(|| {
        if crate::macos::eventkit::calendar_authorization_status()
            == crate::macos::types::CalendarPermission::NotDetermined
        {
            let _ = crate::macos::eventkit::request_calendar_access(60.0);
        }
        let calendars = crate::macos::eventkit::list_calendars().map_err(|e| e.to_string())?;
        Ok(json!({ "calendars": serde_json::to_value(calendars).map_err(|e| e.to_string())? }))
    })
    .await
    .map_err(|e| format!("calendar worker failed: {e}"))?
}

#[cfg(not(target_os = "macos"))]
#[tauri::command]
pub async fn list_apple_calendars() -> Result<Value, String> {
    Ok(json!({ "calendars": [] }))
}

#[cfg(target_os = "macos")]
#[tauri::command]
pub async fn list_browser_windows(browser: Option<String>) -> Result<Value, String> {
    let browser = browser.unwrap_or_else(|| "edge".into());
    tauri::async_runtime::spawn_blocking(
        move || match crate::macos::axreader::list_calendar_windows(&browser) {
            Ok(windows) => {
                Ok(json!({ "windows": serde_json::to_value(windows).map_err(|e| e.to_string())? }))
            }
            Err(err) => Ok(json!({ "windows": [], "error": err.to_string() })),
        },
    )
    .await
    .map_err(|e| format!("browser window worker failed: {e}"))?
}

#[cfg(not(target_os = "macos"))]
#[tauri::command]
pub async fn list_browser_windows(_browser: Option<String>) -> Result<Value, String> {
    Ok(json!({ "windows": [], "error": "browser calendars require macOS" }))
}

#[cfg(target_os = "macos")]
#[tauri::command]
pub fn list_browser_profiles(browser: Option<String>) -> Result<Value, String> {
    let browser = browser.unwrap_or_else(|| "edge".into());
    let profiles = crate::macos::browser::browser_profiles(&browser);
    Ok(json!({ "profiles": serde_json::to_value(profiles).map_err(|e| e.to_string())? }))
}

#[cfg(not(target_os = "macos"))]
#[tauri::command]
pub fn list_browser_profiles(_browser: Option<String>) -> Result<Value, String> {
    Ok(json!({ "profiles": [] }))
}

#[cfg(target_os = "macos")]
#[tauri::command]
pub fn get_permission_status() -> Result<Value, String> {
    serde_json::to_value(crate::macos::perms::permission_status()).map_err(|e| e.to_string())
}

#[cfg(not(target_os = "macos"))]
#[tauri::command]
pub fn get_permission_status() -> Result<Value, String> {
    Ok(
        json!({ "calendar": "not_determined", "accessibility": false, "accessibility_pane": "Accessibility" }),
    )
}

#[cfg(target_os = "macos")]
#[tauri::command]
pub async fn request_calendar_access() -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let status = crate::macos::eventkit::request_calendar_access(60.0)
            .unwrap_or_else(|_| crate::macos::eventkit::calendar_authorization_status());
        serde_json::to_value(status)
            .map_err(|e| e.to_string())?
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "invalid permission status".into())
    })
    .await
    .map_err(|e| format!("calendar permission worker failed: {e}"))?
}

#[cfg(not(target_os = "macos"))]
#[tauri::command]
pub async fn request_calendar_access() -> Result<String, String> {
    Ok("not_determined".into())
}

#[cfg(target_os = "macos")]
#[tauri::command]
pub fn open_permission_settings(pane: String) -> Result<(), String> {
    crate::macos::browser::open_permission_settings(&pane).map_err(|e| e.to_string())
}

#[cfg(not(target_os = "macos"))]
#[tauri::command]
pub fn open_permission_settings(_pane: String) -> Result<(), String> {
    Err("System Settings integration requires macOS".into())
}

#[cfg(target_os = "macos")]
#[tauri::command]
pub fn get_migration_status() -> Result<Value, String> {
    serde_json::to_value(crate::macos::migrate::migration_status()).map_err(|e| e.to_string())
}

#[cfg(not(target_os = "macos"))]
#[tauri::command]
pub fn get_migration_status() -> Result<Value, String> {
    Ok(json!({ "legacy_present": false, "migrated": false }))
}

#[cfg(target_os = "macos")]
fn hide_native_window_title(window: &tauri::WebviewWindow) {
    // AppKit window mutations must happen on the main thread. Window creation can be
    // requested from the single-instance handler, which is not necessarily main-thread.
    let window = window.clone();
    let callback_window = window.clone();
    let _ = window.run_on_main_thread(move || {
        if let Ok(ptr) = callback_window.ns_window() {
            unsafe {
                let ns_window: &objc2_app_kit::NSWindow = &*ptr.cast();
                ns_window.setTitleVisibility(objc2_app_kit::NSWindowTitleVisibility::Hidden);
            }
        }
    });
}

#[cfg(target_os = "macos")]
#[tauri::command]
pub fn start_window_drag(window: tauri::WebviewWindow) -> Result<(), String> {
    // tao currently passes macOS 27's asynchronous AppKitDefined current-event to
    // performWindowDragWithEvent. Construct a real left-mouse-down event at the
    // current pointer instead; by the time IPC arrives the physical button is
    // normally still down, which is all performWindowDragWithEvent needs.
    let callback_window = window.clone();
    window
        .run_on_main_thread(move || {
            if let Ok(ptr) = callback_window.ns_window() {
                unsafe {
                    use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
                    use objc2_foundation::NSProcessInfo;

                    if NSEvent::pressedMouseButtons() & 1 == 0 {
                        return;
                    }
                    let ns_window: &objc2_app_kit::NSWindow = &*ptr.cast();
                    let location = ns_window.convertPointFromScreen(NSEvent::mouseLocation());
                    let Some(event) = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                        NSEventType::LeftMouseDown,
                        location,
                        NSEventModifierFlags::empty(),
                        NSProcessInfo::processInfo().systemUptime(),
                        ns_window.windowNumber(),
                        None,
                        0,
                        1,
                        1.0,
                    ) else {
                        return;
                    };
                    ns_window.performWindowDragWithEvent(&event);
                }
            }
        })
        .map_err(|e| e.to_string())
}

#[cfg(not(target_os = "macos"))]
#[tauri::command]
pub fn start_window_drag() -> Result<(), String> {
    Ok(())
}

#[tauri::command]
pub fn close_window(window: tauri::WebviewWindow) -> Result<(), String> {
    window.close().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn about_info() -> Value {
    json!({
        "name": "CalendarWeaveR",
        "version": env!("CARGO_PKG_VERSION"),
        "license": "MIT",
        "author": "Francois Harmse",
        "description": "A privacy-focused macOS menu-bar calendar that weaves Apple Calendar, browser-based Outlook calendars, and ICS feeds into one read-only agenda."
    })
}

pub fn show_about(app: &AppHandle) -> Result<(), String> {
    if let Some(window) = app.get_webview_window("main") {
        window
            .eval("location.href = 'about.html'")
            .map_err(|e| e.to_string())?;
        activate_app(app);
        let _ = window.unminimize();
        let _ = window.show();
        window.set_focus().map_err(|e| e.to_string())?;
        return Ok(());
    }
    activate_app(app);
    let builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("about.html".into()))
        .title("About CalendarWeaveR")
        .inner_size(940.0, 1030.0)
        .min_inner_size(680.0, 950.0);
    #[cfg(target_os = "macos")]
    let builder = builder
        .transparent(true)
        .effects(glass_effects())
        .title_bar_style(TitleBarStyle::Overlay)
        .traffic_light_position(LogicalPosition::new(14.0, 18.0));
    let window = builder.build().map_err(|e| e.to_string())?;
    #[cfg(target_os = "macos")]
    hide_native_window_title(&window);
    Ok(())
}

fn splash_marker(state: &AppState) -> std::path::PathBuf {
    state.data_dir().join(".splash_seen")
}

pub fn show_splash_if_first_run(app: &AppHandle, state: &AppState) -> Result<bool, String> {
    if splash_marker(state).exists() {
        return Ok(false);
    }
    show_splash(app, state)?;
    Ok(true)
}

pub fn show_splash(app: &AppHandle, state: &AppState) -> Result<(), String> {
    if let Some(window) = app.get_webview_window("splash") {
        activate_app(app);
        let _ = window.unminimize();
        let _ = window.show();
        window.set_focus().map_err(|e| e.to_string())?;
        return Ok(());
    }
    activate_app(app);
    let builder = WebviewWindowBuilder::new(app, "splash", WebviewUrl::App("splash.html".into()))
        .title("Welcome to CalendarWeaveR")
        .inner_size(620.0, 650.0)
        .resizable(false)
        .maximizable(false)
        .center();
    #[cfg(target_os = "macos")]
    let builder = builder
        .transparent(true)
        .effects(glass_effects())
        .title_bar_style(TitleBarStyle::Overlay)
        .traffic_light_position(LogicalPosition::new(14.0, 18.0));
    let window = builder.build().map_err(|e| e.to_string())?;
    let marker = splash_marker(state);
    window.on_window_event(move |event| {
        if matches!(event, tauri::WindowEvent::CloseRequested { .. }) {
            let _ = std::fs::write(&marker, "seen\n");
        }
    });
    #[cfg(target_os = "macos")]
    hide_native_window_title(&window);
    Ok(())
}

#[tauri::command]
pub fn complete_splash(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    std::fs::write(splash_marker(state.inner()), "seen\n")
        .map_err(|e| format!("could not save first-run state: {e}"))?;
    if let Some(window) = app.get_webview_window("splash") {
        let _ = window.close();
    }
    show_week_view(&app, None)
}

#[tauri::command]
pub fn import_legacy_data(
    app: AppHandle,
    state: State<'_, AppState>,
    overwrite: Option<bool>,
) -> Result<Value, String> {
    let result = crate::macos::migrate::import_legacy_data(overwrite.unwrap_or(false))
        .map_err(|e| e.to_string())?;
    state.wake();
    let _ = app.emit("agenda-changed", ());
    serde_json::to_value(result).map_err(|e| e.to_string())
}

#[cfg(not(target_os = "macos"))]
#[tauri::command]
pub fn import_legacy_data(_overwrite: Option<bool>) -> Result<Value, String> {
    Ok(json!({ "copied_config": false, "copied_web": 0, "copied_ics": 0 }))
}

pub fn show_week_view(app: &AppHandle, section: Option<&str>) -> Result<(), String> {
    let hash = match section {
        Some("calendars") => "#calendars",
        Some("add") => "#add",
        _ => "",
    };
    if let Some(window) = app.get_webview_window("main") {
        let script = format!(
            "if (location.pathname.endsWith('index.html')) {{ location.hash = {:?}; }} else {{ location.href = 'index.html' + {:?}; }}",
            hash, hash
        );
        let _ = window.eval(&script);
        activate_app(app);
        let _ = window.unminimize();
        let _ = window.show();
        window.set_focus().map_err(|e| e.to_string())?;
        return Ok(());
    }
    let url = format!("index.html{hash}");
    activate_app(app);
    let builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::App(url.into()))
        .title("CalendarWeaveR")
        .inner_size(1180.0, 1000.0)
        .min_inner_size(720.0, 480.0);
    #[cfg(target_os = "macos")]
    let builder = builder
        .transparent(true)
        .effects(glass_effects())
        .title_bar_style(TitleBarStyle::Overlay)
        .traffic_light_position(LogicalPosition::new(14.0, 18.0));
    let window = builder.build().map_err(|e| e.to_string())?;
    #[cfg(target_os = "macos")]
    hide_native_window_title(&window);
    Ok(())
}

pub fn show_help(app: &AppHandle) -> Result<(), String> {
    if let Some(window) = app.get_webview_window("main") {
        window
            .eval("location.href = 'help.html'")
            .map_err(|e| e.to_string())?;
        activate_app(app);
        let _ = window.unminimize();
        let _ = window.show();
        window.set_focus().map_err(|e| e.to_string())?;
        return Ok(());
    }
    activate_app(app);
    let builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("help.html".into()))
        .title("CalendarWeaveR Help")
        .inner_size(980.0, 760.0)
        .min_inner_size(680.0, 460.0);
    #[cfg(target_os = "macos")]
    let builder = builder
        .transparent(true)
        .effects(glass_effects())
        .title_bar_style(TitleBarStyle::Overlay)
        .traffic_light_position(LogicalPosition::new(14.0, 18.0));
    let window = builder.build().map_err(|e| e.to_string())?;
    #[cfg(target_os = "macos")]
    hide_native_window_title(&window);
    Ok(())
}

#[tauri::command]
pub fn open_week_view(app: AppHandle, section: Option<String>) -> Result<(), String> {
    show_week_view(&app, section.as_deref())
}

#[tauri::command]
pub fn open_help(app: AppHandle) -> Result<(), String> {
    show_help(&app)
}

#[tauri::command]
pub fn open_about(app: AppHandle) -> Result<(), String> {
    show_about(&app)
}
