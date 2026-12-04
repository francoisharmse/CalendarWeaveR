//! macOS permission checks and prompts.

use crate::macos::types::{CalendarPermission, PermissionStatus};
use objc2_application_services::{
    kAXTrustedCheckOptionPrompt, AXIsProcessTrusted, AXIsProcessTrustedWithOptions,
};
use objc2_core_foundation::{CFBoolean, CFDictionary, CFType};

pub fn accessibility_is_trusted(prompt: bool) -> bool {
    unsafe {
        if !prompt {
            return AXIsProcessTrustedWithOptions(None) || AXIsProcessTrusted();
        }
        let key = kAXTrustedCheckOptionPrompt;
        let value = CFBoolean::new(true);
        let dict = CFDictionary::<CFType, CFType>::from_slices(&[key.as_ref()], &[value.as_ref()]);
        AXIsProcessTrustedWithOptions(Some(dict.as_opaque()))
    }
}

/// kern.osproductversion is the user-visible macOS version (including the
/// macOS 27 versioning used by current systems), without spawning a process.
pub fn macos_version() -> (u32, u32) {
    let mut buf = [0_i8; 64];
    let mut len = buf.len();
    let rc = unsafe {
        libc::sysctlbyname(
            c"kern.osproductversion".as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return (0, 0);
    }
    let text = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) }.to_string_lossy();
    let mut parts = text.split('.').filter_map(|p| p.parse::<u32>().ok());
    (parts.next().unwrap_or(0), parts.next().unwrap_or(0))
}

pub fn accessibility_pane_name() -> &'static str {
    let version = macos_version();
    if version >= (27, 0) && version < (27, 3) {
        "Device Control and Data Access"
    } else {
        "Accessibility"
    }
}

pub fn accessibility_settings_path() -> String {
    format!(
        "System Settings > Privacy & Security > {}",
        accessibility_pane_name()
    )
}

pub fn permission_status() -> PermissionStatus {
    PermissionStatus {
        calendar: crate::macos::eventkit::calendar_authorization_status(),
        accessibility: accessibility_is_trusted(false),
        accessibility_pane: accessibility_pane_name().to_string(),
    }
}

pub fn permission_help(status: CalendarPermission) -> &'static str {
    match status {
        CalendarPermission::Full => "Calendar access granted",
        CalendarPermission::WriteOnly => {
            "Calendar access is 'Add events only'; switch it to Full Access in System Settings > Privacy & Security > Calendars"
        }
        CalendarPermission::Denied | CalendarPermission::Restricted => {
            "Calendar access denied: System Settings > Privacy & Security > Calendars"
        }
        CalendarPermission::NotDetermined => {
            "Calendar access not granted: System Settings > Privacy & Security > Calendars"
        }
    }
}
