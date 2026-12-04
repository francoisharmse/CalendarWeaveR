//! Chromium browser integration helpers: profile discovery and opening URLs.

use crate::macos::types::{BrowserProfile, MacOsError, Result};
use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;

pub const DEFAULT_OUTLOOK_URL: &str = "https://outlook.office.com/calendar/view/workweek";

pub fn browser_app_name(browser: &str) -> &str {
    match browser {
        "edge" => "Microsoft Edge",
        "chrome" => "Google Chrome",
        "brave" => "Brave Browser",
        other => other,
    }
}

pub fn browser_bundle_id(browser: &str) -> &str {
    match browser {
        "edge" => "com.microsoft.edgemac",
        "chrome" => "com.google.Chrome",
        "brave" => "com.brave.Browser",
        other => other,
    }
}

fn local_state_path(browser: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    let suffix = match browser {
        "edge" => "Library/Application Support/Microsoft Edge/Local State",
        "chrome" => "Library/Application Support/Google/Chrome/Local State",
        "brave" => "Library/Application Support/BraveSoftware/Brave-Browser/Local State",
        _ => return None,
    };
    Some(home.join(suffix))
}

/// Profiles of a Chromium browser: folder name, display name, signed-in account.
/// Malformed/missing Local State is deliberately indistinguishable from no profiles.
pub fn browser_profiles(browser: &str) -> Vec<BrowserProfile> {
    let Some(path) = local_state_path(browser) else {
        return Vec::new();
    };
    browser_profiles_from_path(&path).unwrap_or_default()
}

pub fn browser_profiles_from_path(path: &std::path::Path) -> Result<Vec<BrowserProfile>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let root: Value = serde_json::from_str(&text)?;
    let mut profiles: Vec<BrowserProfile> = root
        .get("profile")
        .and_then(|v| v.get("info_cache"))
        .and_then(Value::as_object)
        .map(|cache| {
            cache
                .iter()
                .map(|(dir, value)| BrowserProfile {
                    dir: dir.clone(),
                    name: value
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(dir)
                        .to_string(),
                    email: value
                        .get("user_name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                })
                .collect()
        })
        .unwrap_or_default();
    profiles.sort_by(|a, b| a.dir.cmp(&b.dir));
    Ok(profiles)
}

/// Open a browser window using LaunchServices via /usr/bin/open. This mirrors
/// the Python behavior and avoids inventing browser-specific AppleScript logic.
pub fn open_in_browser(
    browser: &str,
    profile_directory: Option<&str>,
    url: Option<&str>,
) -> Result<()> {
    let mut cmd = Command::new("/usr/bin/open");
    cmd.arg("-na").arg(browser_app_name(browser)).arg("--args");
    if let Some(profile) = profile_directory.filter(|v| !v.is_empty()) {
        cmd.arg(format!("--profile-directory={profile}"));
    }
    cmd.arg("--new-window")
        .arg(url.unwrap_or(DEFAULT_OUTLOOK_URL));
    let status = cmd.status()?;
    if status.success() {
        Ok(())
    } else {
        Err(MacOsError::Native(format!(
            "open {} exited with {status}",
            browser_app_name(browser)
        )))
    }
}

pub fn open_permission_settings(pane: &str) -> Result<()> {
    let url = match pane {
        "calendar" => "x-apple.systempreferences:com.apple.preference.security?Privacy_Calendars",
        "accessibility" => {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
        }
        _ => return Err(MacOsError::Native(format!("unknown settings pane: {pane}"))),
    };
    let status = Command::new("/usr/bin/open").arg(url).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(MacOsError::Native(format!(
            "open settings exited with {status}"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chromium_local_state_profiles() {
        let file = std::env::temp_dir().join(format!(
            "cwr-local-state-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&file, br#"{"profile":{"info_cache":{"Default":{"name":"Person 1","user_name":"a@example.com"},"Profile 2":{"name":"Work"}}}}"#).unwrap();
        let profiles = browser_profiles_from_path(&file).unwrap();
        assert_eq!(profiles.len(), 2);
        assert_eq!(profiles[0].dir, "Default");
        assert_eq!(profiles[0].email, "a@example.com");
        assert_eq!(profiles[1].name, "Work");
        let _ = std::fs::remove_file(&file);
    }
}
