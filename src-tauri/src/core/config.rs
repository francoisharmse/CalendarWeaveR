use serde::{Deserialize, Serialize};
use serde_yaml::{Mapping, Value};
use std::collections::HashSet;
use std::error::Error;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use crate::core::atomic::write_atomic;

pub const FALLBACK_COLOR: &str = "#8e8e93";
pub const SOURCE_TYPES: [&str; 3] = ["apple", "web", "ics"];
pub const DEFAULT_OUTLOOK_URL: &str = "https://outlook.office.com/calendar/view/workweek";

pub const CONFIG_HEADER: &str = "# CalendarWeaveR configuration.\n\
# Saving from the dashboard rewrites this file (comments are not kept; a backup goes to config.yaml.bak).\n\
#\n\
# calendars[].type:  apple = macOS Calendar (title + account, or id)\n\
#                    web   = read from an open browser tab (Outlook Web)\n\
#                    ics   = .ics / webcal link\n\n";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError(pub String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl Error for ConfigError {}

fn err(message: impl Into<String>) -> ConfigError {
    ConfigError(message.into())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct CalendarInfo {
    pub identifier: String,
    pub title: String,
    pub account: String,
    pub account_type: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct Source {
    pub label: String,
    #[serde(rename = "type")]
    pub source_type: String,
    pub color: String,
    pub enabled: bool,
    pub title: Option<String>,
    pub account: Option<String>,
    pub id: Option<String>,
    pub browser: String,
    pub window_title_contains: Option<String>,
    pub profile_directory: Option<String>,
    pub open_if_missing: bool,
    pub max_age_minutes: i64,
    pub url: Option<String>,
    pub skip_free: bool,
}

impl Default for Source {
    fn default() -> Self {
        Self {
            label: String::new(),
            source_type: "apple".into(),
            color: FALLBACK_COLOR.into(),
            enabled: true,
            title: None,
            account: None,
            id: None,
            browser: "edge".into(),
            window_title_contains: None,
            profile_directory: None,
            open_if_missing: true,
            max_age_minutes: 120,
            url: None,
            skip_free: true,
        }
    }
}

impl Source {
    pub fn key(&self) -> String {
        let mut slug = String::new();
        let mut dash = false;
        for ch in self.label.to_ascii_lowercase().chars() {
            if ch.is_ascii_alphanumeric() {
                slug.push(ch);
                dash = false;
            } else if !dash && !slug.is_empty() {
                slug.push('-');
                dash = true;
            }
        }
        while slug.ends_with('-') {
            slug.pop();
        }
        if slug.is_empty() {
            slug = "calendar".into();
        }
        format!("{}-{slug}", self.source_type)
    }

    pub fn matches(&self, cal: &CalendarInfo) -> bool {
        if self.source_type != "apple" {
            return false;
        }
        if let Some(id) = &self.id {
            return &cal.identifier == id;
        }
        if self.title.is_none() && self.account.is_none() {
            return false;
        }
        self.title.as_ref().is_none_or(|v| v == &cal.title)
            && self.account.as_ref().is_none_or(|v| v == &cal.account)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct Config {
    pub sources: Vec<Source>,
    pub refresh_minutes: i64,
    pub day_start_hour: i64,
    pub day_end_hour: i64,
    pub skip_declined: bool,
    #[serde(skip)]
    pub path: PathBuf,
}

impl Config {
    pub fn of_type(&self, source_type: &str) -> Vec<&Source> {
        self.sources
            .iter()
            .filter(|s| s.enabled && s.source_type == source_type)
            .collect()
    }

    pub fn apple_source_for(&self, cal: &CalendarInfo) -> Option<&Source> {
        self.sources
            .iter()
            .find(|s| s.enabled && s.source_type == "apple" && s.matches(cal))
    }

    /// YAML/JS-object shape compatible with the Python config. `port` and `backend`
    /// are accepted while loading but intentionally omitted here (no server, EventKit-only).
    pub fn to_yaml_value(&self) -> Value {
        let mut root = Mapping::new();
        root.insert(
            Value::String("calendars".into()),
            Value::Sequence(self.sources.iter().map(source_to_yaml).collect()),
        );
        root.insert(
            Value::String("refresh_minutes".into()),
            Value::Number(self.refresh_minutes.into()),
        );
        root.insert(
            Value::String("day_start_hour".into()),
            Value::Number(self.day_start_hour.into()),
        );
        root.insert(
            Value::String("day_end_hour".into()),
            Value::Number(self.day_end_hour.into()),
        );
        root.insert(
            Value::String("skip_declined".into()),
            Value::Bool(self.skip_declined),
        );
        Value::Mapping(root)
    }

    pub fn to_json_value(&self) -> serde_json::Value {
        serde_json::to_value(self.to_yaml_value()).unwrap_or(serde_json::Value::Null)
    }
}

fn bool_value(value: Option<&Value>, default: bool) -> bool {
    match value {
        Some(Value::Bool(v)) => *v,
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        Some(Value::String(s)) => !matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "" | "0" | "false" | "no" | "off"
        ),
        Some(Value::Null) | None => default,
        _ => default,
    }
}

fn opt_string(map: &Mapping, key: &str) -> Option<String> {
    match map.get(Value::String(key.into())) {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

fn get<'a>(map: &'a Mapping, key: &str) -> Option<&'a Value> {
    map.get(Value::String(key.into()))
}

fn hex_color(value: &str) -> bool {
    value.len() == 7 && value.starts_with('#') && value[1..].chars().all(|c| c.is_ascii_hexdigit())
}

fn source_from_yaml(value: &Value, where_: &str) -> Result<Source, ConfigError> {
    let map = value
        .as_mapping()
        .ok_or_else(|| err(format!("{where_}: must be a mapping")))?;
    let label = opt_string(map, "label").ok_or_else(|| err(format!("{where_}: needs a label")))?;
    let source_type = opt_string(map, "type")
        .unwrap_or_else(|| "apple".into())
        .to_ascii_lowercase();
    if !SOURCE_TYPES.contains(&source_type.as_str()) {
        return Err(err(format!(
            "{label}: type must be one of {}",
            SOURCE_TYPES.join(", ")
        )));
    }
    let color = opt_string(map, "color").unwrap_or_else(|| FALLBACK_COLOR.into());
    if !hex_color(&color) {
        return Err(err(format!(
            "{label}: color {color:?} must look like #0078D4"
        )));
    }

    let mut source = Source {
        label: label.clone(),
        source_type: source_type.clone(),
        color,
        enabled: bool_value(get(map, "enabled"), true),
        skip_free: bool_value(get(map, "skip_free"), source_type != "apple"),
        ..Source::default()
    };
    // The Default::default() above would overwrite fields set before it; restore them explicitly.
    source.label = label.clone();
    source.source_type = source_type.clone();
    source.enabled = bool_value(get(map, "enabled"), true);
    source.skip_free = bool_value(get(map, "skip_free"), source_type != "apple");
    source.color = opt_string(map, "color").unwrap_or_else(|| FALLBACK_COLOR.into());

    match source_type.as_str() {
        "apple" => {
            source.title = opt_string(map, "title");
            source.account = opt_string(map, "account");
            source.id = opt_string(map, "id");
            if source.title.is_none() && source.account.is_none() && source.id.is_none() {
                return Err(err(format!(
                    "{label}: an Apple Calendar entry needs a calendar title, account or id"
                )));
            }
        }
        "web" => {
            source.browser = opt_string(map, "browser")
                .unwrap_or_else(|| "edge".into())
                .to_ascii_lowercase();
            if !["edge", "chrome", "brave"].contains(&source.browser.as_str()) {
                return Err(err(format!(
                    "{label}: browser must be one of edge, chrome, brave"
                )));
            }
            source.url = opt_string(map, "url");
            source.profile_directory = opt_string(map, "profile_directory");
            source.window_title_contains = opt_string(map, "window_title_contains");
            source.open_if_missing = bool_value(get(map, "open_if_missing"), true);
            source.max_age_minutes = number_value(map, "max_age_minutes", 120, &label)?.max(5);
            if let Some(url) = &source.url {
                if !url.to_ascii_lowercase().starts_with("https://") {
                    return Err(err(format!("{label}: url must start with https://")));
                }
            }
        }
        "ics" => {
            source.url = opt_string(map, "url");
            let valid = source
                .url
                .as_deref()
                .map(|url| {
                    let lower = url.to_ascii_lowercase();
                    lower.starts_with("https://")
                        || lower.starts_with("http://")
                        || lower.starts_with("webcal://")
                })
                .unwrap_or(false);
            if !valid {
                return Err(err(format!(
                    "{label}: an ICS entry needs an https:// or webcal:// url"
                )));
            }
        }
        _ => unreachable!(),
    }
    Ok(source)
}

fn number_value(map: &Mapping, key: &str, default: i64, label: &str) -> Result<i64, ConfigError> {
    match get(map, key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Number(n)) => n
            .as_i64()
            .ok_or_else(|| err(format!("{label}: {key} must be a number"))),
        Some(Value::String(s)) => s
            .trim()
            .parse::<i64>()
            .map_err(|_| err(format!("{label}: {key} must be a number"))),
        _ => Err(err(format!("{label}: {key} must be a number"))),
    }
}

fn insert_if_some(map: &mut Mapping, key: &str, value: &Option<String>) {
    if let Some(value) = value {
        map.insert(Value::String(key.into()), Value::String(value.clone()));
    }
}

fn source_to_yaml(source: &Source) -> Value {
    let mut map = Mapping::new();
    map.insert(
        Value::String("label".into()),
        Value::String(source.label.clone()),
    );
    map.insert(
        Value::String("type".into()),
        Value::String(source.source_type.clone()),
    );
    map.insert(
        Value::String("color".into()),
        Value::String(source.color.clone()),
    );
    if !source.enabled {
        map.insert(Value::String("enabled".into()), Value::Bool(false));
    }
    match source.source_type.as_str() {
        "apple" => {
            insert_if_some(&mut map, "title", &source.title);
            insert_if_some(&mut map, "account", &source.account);
            insert_if_some(&mut map, "id", &source.id);
        }
        "web" => {
            map.insert(
                Value::String("browser".into()),
                Value::String(source.browser.clone()),
            );
            insert_if_some(&mut map, "url", &source.url);
            insert_if_some(&mut map, "profile_directory", &source.profile_directory);
            insert_if_some(
                &mut map,
                "window_title_contains",
                &source.window_title_contains,
            );
            map.insert(
                Value::String("open_if_missing".into()),
                Value::Bool(source.open_if_missing),
            );
            map.insert(
                Value::String("max_age_minutes".into()),
                Value::Number(source.max_age_minutes.into()),
            );
        }
        "ics" => insert_if_some(&mut map, "url", &source.url),
        _ => {}
    }
    map.insert(
        Value::String("skip_free".into()),
        Value::Bool(source.skip_free),
    );
    Value::Mapping(map)
}

fn config_number(
    root: &Mapping,
    key: &str,
    default: i64,
    lo: i64,
    hi: i64,
) -> Result<i64, ConfigError> {
    let raw = match get(root, key) {
        None | Some(Value::Null) => default,
        Some(Value::Number(n)) => n
            .as_i64()
            .ok_or_else(|| err(format!("{key} must be a whole number")))?,
        Some(Value::String(s)) => s
            .trim()
            .parse::<i64>()
            .map_err(|_| err(format!("{key} must be a whole number")))?,
        _ => return Err(err(format!("{key} must be a whole number"))),
    };
    if !(lo..=hi).contains(&raw) {
        return Err(err(format!("{key} must be between {lo} and {hi}")));
    }
    Ok(raw)
}

pub fn config_from_value(data: Value, path: &Path) -> Result<Config, ConfigError> {
    let root = match data {
        Value::Null => Mapping::new(),
        Value::Mapping(map) => map,
        _ => return Err(err("config must be a mapping")),
    };

    let mut raw = match get(&root, "calendars") {
        Some(Value::Sequence(items)) => items.clone(),
        Some(Value::Null) | None => Vec::new(),
        _ => return Err(err("calendars must be a list")),
    };
    if let Some(old @ Value::Mapping(_)) = get(&root, "outlook_web") {
        let legacy_enabled = old
            .as_mapping()
            .and_then(|map| get(map, "enabled"))
            .map(|value| bool_value(Some(value), true))
            .unwrap_or(true);
        if legacy_enabled {
            let mut item = old.as_mapping().cloned().unwrap_or_default();
            item.insert(Value::String("type".into()), Value::String("web".into()));
            raw.push(Value::Mapping(item));
        }
    }

    let mut sources = Vec::new();
    for (index, item) in raw.iter().enumerate() {
        sources.push(source_from_yaml(item, &format!("calendar #{}", index + 1))?);
    }
    let mut seen = HashSet::new();
    for source in &sources {
        if source.source_type != "apple" && !seen.insert(source.key()) {
            return Err(err(format!(
                "two {} calendars are labelled {:?}; labels must differ",
                source.source_type, source.label
            )));
        }
    }

    // Accepted for migration compatibility and deliberately ignored.
    if let Some(backend) = opt_string(&root, "backend") {
        if !["auto", "eventkit", "applescript"].contains(&backend.to_ascii_lowercase().as_str()) {
            return Err(err("backend must be auto, eventkit or applescript"));
        }
    }

    let config = Config {
        sources,
        refresh_minutes: config_number(&root, "refresh_minutes", 15, 1, 1440)?,
        day_start_hour: config_number(&root, "day_start_hour", 8, 0, 23)?,
        day_end_hour: config_number(&root, "day_end_hour", 18, 1, 24)?,
        skip_declined: bool_value(get(&root, "skip_declined"), true),
        path: path.to_path_buf(),
    };
    if config.day_start_hour >= config.day_end_hour {
        return Err(err("day_start_hour must be before day_end_hour"));
    }
    Ok(config)
}

pub fn load_config(path: &Path, require: bool) -> Result<Option<Config>, ConfigError> {
    if !path.exists() {
        if require {
            return Err(err(format!(
                "config file not found: {} (copy config.example.yaml to config.yaml)",
                path.display()
            )));
        }
        return Ok(None);
    }
    let text = fs::read_to_string(path).map_err(|io| err(format!("{}: {io}", path.display())))?;
    let value: Value = serde_yaml::from_str(&text)
        .map_err(|yaml| err(format!("{}: invalid YAML: {yaml}", path.display())))?;
    config_from_value(value, path).map(Some)
}

pub fn save_config(data: Value, path: &Path) -> Result<Config, ConfigError> {
    let config = config_from_value(data, path)?; // validate before touching the file
    if path.exists() {
        let backup = path.with_file_name(format!(
            "{}.bak",
            path.file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("config.yaml")
        ));
        fs::copy(path, backup)
            .map_err(|io| err(format!("could not back up {}: {io}", path.display())))?;
    }
    let yaml = serde_yaml::to_string(&config.to_yaml_value())
        .map_err(|yaml| err(format!("could not serialize config: {yaml}")))?;
    write_atomic(path, &(CONFIG_HEADER.to_owned() + &yaml), 0o600)
        .map_err(|io| err(format!("could not write {}: {io}", path.display())))?;
    Ok(config)
}

pub fn browser_display_name(browser: &str) -> &str {
    match browser {
        "edge" => "Microsoft Edge",
        "chrome" => "Google Chrome",
        "brave" => "Brave Browser",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_example_shape() {
        let yaml = r#"
calendars:
- label: WORK
  type: apple
  color: '#D83B01'
  title: Calendar
  account: me@example.com
  skip_free: false
- label: CLIENT
  type: web
  color: '#0078D4'
  browser: edge
  url: https://outlook.office.com/calendar/view/workweek
  profile_directory: Profile 1
- label: HOLIDAYS
  type: ics
  color: '#5C5C5C'
  url: webcal://example.com/holidays.ics
refresh_minutes: 15
day_start_hour: 8
day_end_hour: 18
"#;
        let cfg = config_from_value(
            serde_yaml::from_str(yaml).unwrap(),
            Path::new("config.yaml"),
        )
        .unwrap();
        assert_eq!(cfg.sources.len(), 3);
        assert_eq!(cfg.sources[1].key(), "web-client");
        assert_eq!(cfg.sources[2].key(), "ics-holidays");
    }

    #[test]
    fn rejects_invalid_color() {
        let yaml =
            "calendars:\n- label: X\n  type: ics\n  color: red\n  url: https://x.test/x.ics\n";
        let err = config_from_value(
            serde_yaml::from_str(yaml).unwrap(),
            Path::new("config.yaml"),
        )
        .unwrap_err();
        assert!(err.to_string().contains("must look like"));
    }
}
