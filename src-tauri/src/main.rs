#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod core;
#[cfg(target_os = "macos")]
mod macos;
mod state;
mod tray;

use commands::{
    about_info, close_window, complete_splash, fit_calendar_window, get_config, get_migration_status,
    get_permission_status, get_week, import_legacy_data, list_apple_calendars,
    list_browser_profiles, list_browser_windows, open_about, open_help, open_permission_settings,
    open_week_view, refresh, request_calendar_access, save_config, start_window_drag,
};
use state::AppState;

#[cfg(target_os = "macos")]
fn debug_apple() {
    let state = AppState::new();
    if let Err(err) = state.ensure_config() {
        println!("config_error={err}");
        return;
    }
    let cfg = match state.load_config_model() {
        Ok(cfg) => cfg,
        Err(err) => {
            println!("config_error={err}");
            return;
        }
    };
    println!(
        "authorization={:?}",
        macos::eventkit::calendar_authorization_status()
    );
    let filters: Vec<macos::types::AppleSourceFilter> = cfg
        .of_type("apple")
        .into_iter()
        .map(|source| macos::types::AppleSourceFilter {
            key: source.key(),
            label: source.label.clone(),
            color: source.color.clone(),
            id: source.id.clone(),
            title: source.title.clone(),
            account: source.account.clone(),
            skip_free: source.skip_free,
        })
        .collect();
    println!("configured_apple_sources={}", filters.len());
    match macos::eventkit::list_calendars() {
        Ok(calendars) => {
            println!("eventkit_calendars={}", calendars.len());
            for filter in &filters {
                let matches = calendars.iter().filter(|cal| filter.matches(cal)).count();
                println!("filter={} matches={matches}", filter.label);
            }
        }
        Err(err) => println!("list_error={err}"),
    }
    let args: Vec<String> = std::env::args().collect();
    let today = args
        .iter()
        .position(|arg| arg == "--debug-apple")
        .and_then(|index| args.get(index + 1))
        .and_then(|value| chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").ok())
        .unwrap_or_else(|| chrono::Local::now().date_naive());
    let (start, end) = core::model::range_bounds(today, 7);
    match macos::eventkit::fetch_events(&filters, start, end, cfg.skip_declined) {
        Ok(events) => {
            println!("events_next_7d={}", events.len());
            for filter in &filters {
                let count = events
                    .iter()
                    .filter(|event| event.source == filter.key)
                    .count();
                println!("events_for={} count={count}", filter.label);
            }
        }
        Err(err) => println!("fetch_error={err}"),
    }
    let agenda = state.agenda_for(&cfg, today, 7);
    println!("agenda_events_next_7d={}", agenda.events.len());
    println!("agenda_notices={}", agenda.notices.len());
    for source in &agenda.sources {
        println!(
            "source={} type={} status={}",
            source.get("label").and_then(|v| v.as_str()).unwrap_or("?"),
            source.get("type").and_then(|v| v.as_str()).unwrap_or("?"),
            source.get("status").and_then(|v| v.as_str()).unwrap_or("?")
        );
    }
    for event in &agenda.events {
        println!(
            "agenda_event date={} label={} source={}",
            event.start.date_naive(),
            event.label,
            event.source
        );
    }
    println!(
        "serialize_agenda={}",
        serde_json::to_string(&agenda).is_ok()
    );
}

#[cfg(target_os = "macos")]
fn print_web_scan(label: &str, result: &macos::types::WebReadResult) {
    let first = result
        .days
        .iter()
        .min()
        .map(|d| d.to_string())
        .unwrap_or_else(|| "-".into());
    let last = result
        .days
        .iter()
        .max()
        .map(|d| d.to_string())
        .unwrap_or_else(|| "-".into());
    println!(
        "{label}: days={} first={} last={} events={} unparsed={} months={} month_years={:?} view={:?}",
        result.days.len(),
        first,
        last,
        result.blocks.len(),
        result.unparsed,
        result.month_years.len(),
        result.month_years,
        result.outlook_view
    );
}

#[cfg(target_os = "macos")]
fn debug_web() {
    let state = AppState::new();
    if let Err(err) = state.ensure_config() {
        println!("config_error={err}");
        return;
    }
    let cfg = match state.load_config_model() {
        Ok(cfg) => cfg,
        Err(err) => {
            println!("config_error={err}");
            return;
        }
    };
    let Some(source) = cfg.of_type("web").into_iter().next() else {
        println!("config_error=no web calendar source configured");
        return;
    };
    match macos::axreader::read_browser(
        &source.browser,
        source.window_title_contains.as_deref(),
        std::time::Duration::from_secs(20),
    ) {
        Ok(result) => print_web_scan("before", &result),
        Err(err) => println!("before_error={err}"),
    }
    if std::env::args().any(|arg| arg == "--debug-web-controls") {
        match macos::axreader::debug_navigation_labels(
            &source.browser,
            source.window_title_contains.as_deref(),
        ) {
            Ok(labels) => {
                println!("navigation_labels={}", labels.len());
                for label in labels {
                    println!("control={label}");
                }
            }
            Err(err) => println!("controls_error={err}"),
        }
    }
    if std::env::args().any(|arg| arg == "--debug-web-month-picker") {
        match macos::axreader::debug_month_picker(
            &source.browser,
            source.window_title_contains.as_deref(),
        ) {
            Ok(lines) => {
                for line in lines {
                    println!("picker={line}");
                }
            }
            Err(err) => println!("picker_error={err}"),
        }
    }
    let args: Vec<String> = std::env::args().collect();
    let Some(index) = args.iter().position(|arg| arg == "--debug-web-sync") else {
        return;
    };
    let (Some(view), Some(date)) = (args.get(index + 1), args.get(index + 2)) else {
        println!("sync_error=usage: --debug-web-sync workweek|week|month YYYY-MM-DD");
        return;
    };
    let Some(view) = core::model::WebCalendarView::parse(view) else {
        println!("sync_error=invalid view {view:?}");
        return;
    };
    let Ok(date) = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d") else {
        println!("sync_error=invalid date {date:?}");
        return;
    };
    let target = core::model::WebSyncTarget { view, date };
    println!("sync_target={}", target.describe());
    match macos::axreader::read_browser_with_open(
        &source.browser,
        source.window_title_contains.as_deref(),
        source.profile_directory.as_deref(),
        source.url.as_deref(),
        source.open_if_missing,
        false,
        Some(&target),
    ) {
        Ok(result) => print_web_scan("after", &result),
        Err(err) => println!("after_error={err}"),
    }
}

#[cfg(not(target_os = "macos"))]
fn debug_web() {
    println!("browser calendars require macOS");
}

#[cfg(not(target_os = "macos"))]
fn debug_apple() {
    println!("Apple Calendar requires macOS");
}

use tauri::Manager;

fn main() {
    if std::env::args().any(|arg| arg == "--debug-apple") {
        debug_apple();
        return;
    }
    if std::env::args().any(|arg| arg == "--debug-web") {
        debug_web();
        return;
    }

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            if args.iter().any(|arg| arg == "about") {
                let _ = commands::show_about(app);
            } else {
                let _ = commands::show_week_view(app, None);
            }
        }))
        .manage(AppState::new())
        .setup(|app| {
            let state = app.state::<AppState>();
            state.ensure_data_dir()?;
            #[cfg(target_os = "macos")]
            {
                let migration = macos::migrate::migration_status();
                if migration.legacy_present && !migration.migrated {
                    let _ = macos::migrate::import_legacy_data(false);
                }
            }
            state.ensure_config()?;
            state.start_background_refresh(app.handle().clone());
            tray::setup_tray(app.handle())?;
            commands::show_splash_if_first_run(app.handle(), state.inner())?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_week,
            refresh,
            get_config,
            save_config,
            list_apple_calendars,
            list_browser_windows,
            list_browser_profiles,
            get_permission_status,
            request_calendar_access,
            open_permission_settings,
            get_migration_status,
            import_legacy_data,
            open_week_view,
            open_help,
            open_about,
            about_info,
            close_window,
            complete_splash,
            fit_calendar_window,
            start_window_drag
        ])
        .build(tauri::generate_context!())
        .expect("error while building CalendarWeaveR");

    app.run(|_app_handle, event| {
        if let tauri::RunEvent::ExitRequested {
            code: None, api, ..
        } = event
        {
            api.prevent_exit();
        }
    });
}
