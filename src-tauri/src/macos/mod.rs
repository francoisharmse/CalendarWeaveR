//! Native macOS integrations. This module is intended to be included with:
//! `#[cfg(target_os = "macos")] mod macos;`
//! Core parsing/data code has no GUI side effects; side-effecting entry points
//! are narrow functions consumed by commands.rs.

pub mod axreader;
pub mod browser;
pub mod eventkit;
pub mod loginitem;
pub mod migrate;
pub mod outlook_labels;
pub mod perms;
pub mod types;

pub use axreader::{list_calendar_windows, read_browser, read_browser_with_open};
pub use browser::{browser_profiles, open_in_browser, open_permission_settings};
pub use eventkit::{
    calendar_authorization_status, fetch_events, list_calendars, refresh_sources,
    request_calendar_access,
};
pub use loginitem::{
    disable_login_item, enable_login_item, login_item_status, open_login_items_settings,
    set_login_item_enabled, LoginItemStatus,
};
pub use perms::{
    accessibility_is_trusted, accessibility_pane_name, accessibility_settings_path,
    permission_status,
};
pub use types::*;
