//! SMAppService login-item integration for the main app bundle.
//!
//! SMAppService requires a properly code-signed app bundle. In unsigned or
//! ad-hoc local builds, registration can fail with a ServiceManagement error;
//! that error is surfaced rather than hidden.

use crate::macos::types::{MacOsError, Result};
use objc2_service_management::{SMAppService, SMAppServiceStatus};

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LoginItemStatus {
    NotRegistered,
    Enabled,
    RequiresApproval,
    NotFound,
}

fn service() -> objc2::rc::Retained<SMAppService> {
    unsafe { SMAppService::mainAppService() }
}

pub fn login_item_status() -> LoginItemStatus {
    let status = unsafe { service().status() };
    if status == SMAppServiceStatus::Enabled {
        LoginItemStatus::Enabled
    } else if status == SMAppServiceStatus::RequiresApproval {
        LoginItemStatus::RequiresApproval
    } else if status == SMAppServiceStatus::NotFound {
        LoginItemStatus::NotFound
    } else {
        LoginItemStatus::NotRegistered
    }
}

fn service_error(
    operation: &str,
    error: objc2::rc::Retained<objc2_foundation::NSError>,
) -> MacOsError {
    MacOsError::Native(format!(
        "could not {operation} login item: {} (the app bundle must be code signed)",
        error.localizedDescription()
    ))
}

/// Register the main application to launch at login.
pub fn enable_login_item() -> Result<()> {
    unsafe { service().registerAndReturnError() }.map_err(|error| service_error("enable", error))
}

/// Unregister the main application so it no longer launches at login.
pub fn disable_login_item() -> Result<()> {
    unsafe { service().unregisterAndReturnError() }.map_err(|error| service_error("disable", error))
}

pub fn set_login_item_enabled(enabled: bool) -> Result<()> {
    if enabled {
        enable_login_item()
    } else {
        disable_login_item()
    }
}

/// Open System Settings at Login Items. This is a static SMAppService method;
/// failure is not reported by macOS, so this helper is infallible.
pub fn open_login_items_settings() {
    unsafe { SMAppService::openSystemSettingsLoginItems() }
}
