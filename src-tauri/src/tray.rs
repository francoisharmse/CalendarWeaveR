use crate::commands::{show_about, show_help, show_week_view};
use crate::state::AppState;
use std::thread;
use std::time::Duration;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{TrayIcon, TrayIconBuilder};
use tauri::{AppHandle, Emitter, Manager};

fn login_item_checked() -> bool {
    #[cfg(target_os = "macos")]
    {
        matches!(
            crate::macos::loginitem::login_item_status(),
            crate::macos::loginitem::LoginItemStatus::Enabled
                | crate::macos::loginitem::LoginItemStatus::RequiresApproval
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

fn build_menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let menu = Menu::new(app)?;
    let state = app.state::<AppState>();
    let today = chrono::Local::now().date_naive();
    let header = MenuItem::with_id(
        app,
        "today-header",
        today.format("%A %d %B").to_string(),
        false,
        None::<&str>,
    )?;
    menu.append(&header)?;

    if let Ok(cfg) = state.load_config_model() {
        let agenda = state.agenda_for(&cfg, today, 1);
        if agenda.events.is_empty() {
            let item = MenuItem::with_id(
                app,
                "today-empty",
                "No appointments today",
                false,
                None::<&str>,
            )?;
            menu.append(&item)?;
        }
        for (index, event) in agenda.events.iter().enumerate() {
            let text = format!(
                "{}{}  {}{}",
                if event.overlap { "⚠ " } else { "    " },
                event.time_range(Some(today)),
                event.label,
                if event.tentative { " ?" } else { "" }
            );
            let item = MenuItem::with_id(app, format!("event-{index}"), text, false, None::<&str>)?;
            menu.append(&item)?;
        }
        for (index, notice) in agenda.notices.iter().enumerate() {
            let text = format!("◌ {}", notice.chars().take(90).collect::<String>());
            let item =
                MenuItem::with_id(app, format!("notice-{index}"), text, false, None::<&str>)?;
            menu.append(&item)?;
        }
    } else {
        let item = MenuItem::with_id(
            app,
            "config-error",
            "Error: could not read configuration",
            false,
            None::<&str>,
        )?;
        menu.append(&item)?;
    }

    menu.append(&PredefinedMenuItem::separator(app)?)?;
    for (id, text) in [
        ("refresh", "Refresh now"),
        ("week", "Open week view"),
        ("calendars", "Calendars…"),
        ("help", "Help"),
        ("about", "About CalendarWeaveR"),
    ] {
        menu.append(&MenuItem::with_id(app, id, text, true, None::<&str>)?)?;
    }
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&CheckMenuItem::with_id(
        app,
        "login",
        "Open at login",
        true,
        login_item_checked(),
        None::<&str>,
    )?)?;
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&MenuItem::with_id(
        app,
        "quit",
        "Quit CalendarWeaveR",
        true,
        None::<&str>,
    )?)?;
    Ok(menu)
}

pub fn setup_tray(app: &AppHandle) -> tauri::Result<TrayIcon> {
    let menu = build_menu(app)?;
    let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/icon-256.png"))?;

    let tray = TrayIconBuilder::with_id("main")
        .icon(icon)
        .tooltip("CalendarWeaveR")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "refresh" => {
                let app_bg = app.clone();
                let state = app.state::<AppState>().inner().clone();
                thread::spawn(move || {
                    let _ = app_bg.emit("refresh-started", ());
                    state.run_refresh(true, None);
                    let _ = app_bg.emit("refresh-finished", ());
                    let _ = app_bg.emit("agenda-changed", ());
                    state.wake();
                });
            }
            "week" => {
                let _ = show_week_view(app, None);
            }
            "calendars" => {
                let _ = show_week_view(app, Some("calendars"));
            }
            "help" => {
                let _ = show_help(app);
            }
            "about" => {
                let _ = show_about(app);
            }
            "login" => {
                #[cfg(target_os = "macos")]
                {
                    let enabled = login_item_checked();
                    if crate::macos::loginitem::set_login_item_enabled(!enabled).is_ok() {
                        if let (Some(tray), Ok(menu)) = (app.tray_by_id("main"), build_menu(app)) {
                            let _ = tray.set_menu(Some(menu));
                        }
                    }
                }
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .build(app)?;

    let tray_for_timer = tray.clone();
    let app_for_timer = app.clone();
    thread::Builder::new()
        .name("calendarweaver-tray-title".into())
        .spawn(move || loop {
            let title = app_for_timer.state::<AppState>().tray_title();
            let _ = tray_for_timer.set_title(Some(title));
            if let Ok(menu) = build_menu(&app_for_timer) {
                let _ = tray_for_timer.set_menu(Some(menu));
            }
            thread::sleep(Duration::from_secs(30));
        })?;

    Ok(tray)
}
