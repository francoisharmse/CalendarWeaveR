//! Read-only import of legacy CalendarAgenda data. The legacy directory is
//! never modified or deleted.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MigrationStatus {
    pub legacy_present: bool,
    pub migrated: bool,
    pub legacy_summary: Option<LegacySummary>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LegacySummary {
    pub calendars: usize,
    pub web_caches: usize,
    pub ics_caches: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImportResult {
    pub copied_config: bool,
    pub copied_web: usize,
    pub copied_ics: usize,
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

pub fn legacy_dir() -> Option<PathBuf> {
    home().map(|p| p.join("Library/Application Support/CalendarAgenda"))
}

pub fn data_dir() -> Option<PathBuf> {
    home().map(|p| p.join("Library/Application Support/CalendarWeaveR"))
}

fn count_json(path: &Path) -> usize {
    fs::read_dir(path)
        .map(|entries| {
            entries
                .filter_map(std::result::Result::ok)
                .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
                .count()
        })
        .unwrap_or(0)
}

fn legacy_summary_at(path: &Path) -> Option<LegacySummary> {
    if !path.is_dir() {
        return None;
    }
    let config = path.join("config.yaml");
    let calendars = fs::read_to_string(config)
        .ok()
        .map(|text| {
            text.lines()
                .filter(|line| line.trim_start().starts_with("- label:"))
                .count()
        })
        .unwrap_or(0);
    Some(LegacySummary {
        calendars,
        web_caches: count_json(&path.join("web")),
        ics_caches: count_json(&path.join("ics")),
    })
}

pub fn migration_status() -> MigrationStatus {
    let legacy = legacy_dir();
    let data = data_dir();
    MigrationStatus {
        legacy_present: legacy.as_ref().is_some_and(|p| p.is_dir()),
        migrated: data
            .as_ref()
            .is_some_and(|p| p.join("migration.json").is_file()),
        legacy_summary: legacy.as_deref().and_then(legacy_summary_at),
    }
}

fn copy_dir_json(src: &Path, dst: &Path, overwrite: bool) -> std::io::Result<usize> {
    if !src.is_dir() {
        return Ok(0);
    }
    fs::create_dir_all(dst)?;
    let mut copied = 0;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "json") {
            let target = dst.join(entry.file_name());
            if overwrite || !target.exists() {
                fs::copy(&path, target)?;
                copied += 1;
            }
        }
    }
    Ok(copied)
}

/// Import legacy config and caches. Existing files in the new data directory
/// are not overwritten unless overwrite=true. The source tree is strictly read-only.
pub fn import_legacy_data(overwrite: bool) -> std::io::Result<ImportResult> {
    let legacy = legacy_dir()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "missing HOME"))?;
    let data = data_dir()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "missing HOME"))?;
    fs::create_dir_all(data.join("web"))?;
    fs::create_dir_all(data.join("ics"))?;

    let mut copied_config = false;
    let legacy_config = legacy.join("config.yaml");
    let new_config = data.join("config.yaml");
    if legacy_config.is_file() && (overwrite || !new_config.exists()) {
        fs::copy(&legacy_config, &new_config)?;
        copied_config = true;
    }
    let copied_web = copy_dir_json(&legacy.join("web"), &data.join("web"), overwrite)?;
    let copied_ics = copy_dir_json(&legacy.join("ics"), &data.join("ics"), overwrite)?;
    let marker = serde_json::json!({
        "migrated_from": legacy,
        "at": chrono::Local::now().to_rfc3339(),
    });
    fs::write(
        data.join("migration.json"),
        serde_json::to_vec_pretty(&marker)?,
    )?;
    Ok(ImportResult {
        copied_config,
        copied_web,
        copied_ics,
    })
}
