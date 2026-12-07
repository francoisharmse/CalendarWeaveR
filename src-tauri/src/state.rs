use crate::core::agenda::{build_agenda, AppleFetch};
use crate::core::config::{save_config as core_save_config, Config};
use crate::core::model::{range_bounds, Agenda, Event, ReadResult, WebSyncTarget};
use chrono::{Datelike, Local, NaiveDate};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, SystemTime};
use tauri::{AppHandle, Emitter};

#[derive(Clone)]
pub struct AppState {
    inner: Arc<Inner>,
}

struct Inner {
    data_dir: PathBuf,
    config_path: PathBuf,
    refresh_mutex: Mutex<()>,
    last_refresh: Mutex<Value>,
    wake_mutex: Mutex<()>,
    wake: Condvar,
    worker_started: AtomicBool,
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

impl AppState {
    pub fn new() -> Self {
        let data_dir = dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Library")
            .join("Application Support")
            .join("CalendarWeaveR");
        let inner = Inner {
            config_path: data_dir.join("config.yaml"),
            data_dir,
            refresh_mutex: Mutex::new(()),
            last_refresh: Mutex::new(json!({})),
            wake_mutex: Mutex::new(()),
            wake: Condvar::new(),
            worker_started: AtomicBool::new(false),
        };
        Self {
            inner: Arc::new(inner),
        }
    }

    pub fn data_dir(&self) -> PathBuf {
        self.inner.data_dir.clone()
    }

    pub fn config_path(&self) -> PathBuf {
        self.inner.config_path.clone()
    }

    pub fn ensure_data_dir(&self) -> Result<(), String> {
        fs::create_dir_all(&self.inner.data_dir)
            .map_err(|e| format!("could not create data directory: {e}"))
    }

    pub fn ensure_config(&self) -> Result<(), String> {
        if self.inner.config_path.exists() {
            return Ok(());
        }
        self.ensure_data_dir()?;
        core_save_config(default_yaml(), &self.inner.config_path)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    pub fn load_config_model(&self) -> Result<Config, String> {
        self.ensure_config()?;
        crate::core::config::load_config(&self.inner.config_path, true)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "config file not found".to_string())
    }

    pub fn load_config(&self) -> Result<Value, String> {
        Ok(self.load_config_model()?.to_json_value())
    }

    pub fn save_config(&self, config: Value) -> Result<Value, String> {
        let yaml =
            serde_yaml::to_value(config).map_err(|e| format!("could not encode config: {e}"))?;
        let saved = core_save_config(yaml, &self.inner.config_path).map_err(|e| e.to_string())?;
        self.wake();
        Ok(saved.to_json_value())
    }

    pub fn last_refresh(&self) -> Value {
        self.inner
            .last_refresh
            .lock()
            .map(|v| v.clone())
            .unwrap_or_else(|_| json!({}))
    }

    pub fn set_last_refresh(&self, value: Value) {
        if let Ok(mut slot) = self.inner.last_refresh.lock() {
            *slot = value;
        }
    }

    pub fn wake(&self) {
        if let Ok(_guard) = self.inner.wake_mutex.lock() {
            self.inner.wake.notify_one();
        }
    }

    pub fn run_refresh(&self, allow_open: bool, sync_target: Option<&WebSyncTarget>) -> Vec<Value> {
        // Serialize refreshes rather than dropping a manual request because a
        // background refresh happens to be in progress. In particular, a manual
        // dashboard refresh carries the visible week/month and must still get
        // its chance to navigate the browser after any background work finishes.
        let _serialization_guard = match self.inner.refresh_mutex.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let results = self.refresh_sources(allow_open, sync_target);
        let at = Local::now().to_rfc3339();
        self.set_last_refresh(json!({ "at": at, "results": results }));
        results
    }

    fn refresh_sources(&self, allow_open: bool, sync_target: Option<&WebSyncTarget>) -> Vec<Value> {
        let cfg = match self.load_config_model() {
            Ok(cfg) => cfg,
            Err(err) => {
                return vec![
                    json!({ "label": "configuration", "type": "ics", "ok": false, "message": err }),
                ]
            }
        };
        let mut out = Vec::new();

        #[cfg(target_os = "macos")]
        if !cfg.of_type("apple").is_empty() {
            if crate::macos::eventkit::calendar_authorization_status()
                == crate::macos::types::CalendarPermission::NotDetermined
            {
                let _ = crate::macos::eventkit::request_calendar_access(120.0);
            }
            let _ = crate::macos::eventkit::refresh_sources();
        }

        #[cfg(target_os = "macos")]
        if !cfg.of_type("web").is_empty() {
            self.maybe_prompt_accessibility();
        }

        for source in cfg.of_type("web") {
            let (ok, message) = self.refresh_web_source(source, allow_open, sync_target);
            out.push(json!({ "label": source.label, "type": "web", "ok": ok, "message": message }));
        }
        for source in cfg.of_type("ics") {
            let (ok, message) = match crate::core::ics::refresh_ics(source, &self.inner.data_dir) {
                Ok(message) => (true, message),
                Err(message) => {
                    let _ =
                        crate::core::ics::record_ics_error(source, &self.inner.data_dir, &message);
                    (false, message)
                }
            };
            out.push(json!({ "label": source.label, "type": "ics", "ok": ok, "message": message }));
        }
        out
    }

    #[cfg(target_os = "macos")]
    fn maybe_prompt_accessibility(&self) {
        if crate::macos::perms::accessibility_is_trusted(false) {
            return;
        }
        let marker = self.inner.data_dir.join(".ax_prompted");
        let stale = fs::metadata(&marker)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|at| SystemTime::now().duration_since(at).ok())
            .is_none_or(|age| age >= Duration::from_secs(24 * 60 * 60));
        if stale {
            let _ = fs::write(&marker, Local::now().to_rfc3339());
            let _ = crate::macos::perms::accessibility_is_trusted(true);
        }
    }

    #[cfg(target_os = "macos")]
    fn refresh_web_source(
        &self,
        source: &crate::core::config::Source,
        allow_open: bool,
        sync_target: Option<&WebSyncTarget>,
    ) -> (bool, String) {
        let result = crate::macos::axreader::read_browser_with_open(
            &source.browser,
            source.window_title_contains.as_deref(),
            source.profile_directory.as_deref(),
            source.url.as_deref(),
            source.open_if_missing,
            allow_open,
            sync_target,
        );
        let cache_path = crate::core::webcache::web_cache_path(&self.inner.data_dir, source);
        match result {
            Ok(native) => {
                let converted = convert_web_result(native);
                let count = converted.blocks.len();
                match crate::core::webcache::update_cache(&cache_path, &converted, None, 45) {
                    Ok(_) => (true, format!("read {count} events")),
                    Err(err) => (false, format!("could not write cache: {err}")),
                }
            }
            Err(err) => {
                let message = err.to_string();
                let _ = crate::core::webcache::record_error(&cache_path, &message);
                (false, message)
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn refresh_web_source(
        &self,
        _source: &crate::core::config::Source,
        _allow_open: bool,
        _sync_target: Option<&WebSyncTarget>,
    ) -> (bool, String) {
        (false, "browser calendars require macOS".into())
    }

    pub fn agenda_for(&self, cfg: &Config, first: NaiveDate, days: usize) -> Agenda {
        build_agenda(
            cfg,
            &self.inner.data_dir,
            first,
            days,
            self.fetch_apple(cfg, first, days),
        )
    }

    #[cfg(target_os = "macos")]
    fn fetch_apple(&self, cfg: &Config, first: NaiveDate, days: usize) -> AppleFetch {
        let filters: Vec<crate::macos::types::AppleSourceFilter> = cfg
            .of_type("apple")
            .into_iter()
            .map(|source| crate::macos::types::AppleSourceFilter {
                key: source.key(),
                label: source.label.clone(),
                color: source.color.clone(),
                id: source.id.clone(),
                title: source.title.clone(),
                account: source.account.clone(),
                skip_free: source.skip_free,
            })
            .collect();
        if filters.is_empty() {
            return AppleFetch::Disabled;
        }
        let (start, end) = range_bounds(first, days);
        match crate::macos::eventkit::fetch_events(&filters, start, end, cfg.skip_declined) {
            Ok(events) => AppleFetch::Events(
                events
                    .into_iter()
                    .map(|event| {
                        Event::new(
                            event.start,
                            event.end,
                            event.label,
                            event.color,
                            event.source,
                            event.tentative,
                        )
                        .with_all_day(event.all_day)
                    })
                    .collect(),
            ),
            Err(err) => AppleFetch::Error(err.to_string()),
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn fetch_apple(&self, cfg: &Config, _first: NaiveDate, _days: usize) -> AppleFetch {
        if cfg.of_type("apple").is_empty() {
            AppleFetch::Disabled
        } else {
            AppleFetch::Error("Apple Calendar requires macOS".into())
        }
    }

    pub fn start_background_refresh(&self, app: AppHandle) {
        if self.inner.worker_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let state = self.clone();
        thread::Builder::new()
            .name("calendarweaver-refresh".into())
            .spawn(move || {
                thread::sleep(Duration::from_secs(2));
                loop {
                    let _ = app.emit("refresh-started", ());
                    state.run_refresh(false, None);
                    let _ = app.emit("refresh-finished", ());
                    let _ = app.emit("agenda-changed", ());
                    let minutes = state
                        .load_config_model()
                        .map(|c| c.refresh_minutes)
                        .unwrap_or(15)
                        .clamp(1, 24 * 60) as u64;
                    if let Ok(guard) = state.inner.wake_mutex.lock() {
                        let _ = state
                            .inner
                            .wake
                            .wait_timeout(guard, Duration::from_secs(minutes * 60));
                    }
                }
            })
            .expect("failed to start refresh worker");
    }

    pub fn tray_title(&self) -> String {
        let Ok(cfg) = self.load_config_model() else {
            return "!".into();
        };
        let today = Local::now().date_naive();
        let agenda = self.agenda_for(&cfg, today, 1);
        let now = Local::now();
        let warn = format!(
            "{}{}",
            if agenda.events.iter().any(|e| e.overlap && e.end > now) {
                "⚠ "
            } else {
                ""
            },
            if agenda.notices.is_empty() {
                ""
            } else {
                "◌ "
            }
        );
        if let Some(event) = agenda.events.iter().find(|e| e.start <= now && now < e.end) {
            let range = event.time_range(Some(today));
            let end = range.split('-').nth(1).unwrap_or("").to_string();
            format!("{warn}● {} → {end}", event.label)
        } else if let Some(event) = agenda.events.iter().find(|e| e.start > now) {
            format!("{warn}{} {}", event.start.format("%H:%M"), event.label)
        } else {
            format!("{warn}free")
        }
    }
}

#[cfg(target_os = "macos")]
fn convert_web_result(native: crate::macos::types::WebReadResult) -> ReadResult {
    ReadResult {
        blocks: native
            .blocks
            .into_iter()
            .map(|block| crate::core::model::Block {
                start: block.start,
                end: block.end,
                status: block.status.as_str().into(),
                all_day: false,
            })
            .collect(),
        days: native.days.into_iter().collect::<BTreeSet<_>>(),
        unparsed: native.unparsed,
        month_years: native.month_years.into_iter().collect::<BTreeSet<_>>(),
    }
}

fn default_yaml() -> serde_yaml::Value {
    serde_yaml::from_str(
        "refresh_minutes: 15\nday_start_hour: 8\nday_end_hour: 18\nskip_declined: true\ncalendars: []\n",
    )
    .unwrap_or(serde_yaml::Value::Null)
}

pub fn week_start_today() -> NaiveDate {
    let now = Local::now().date_naive();
    now - chrono::Duration::days(now.weekday().num_days_from_monday() as i64)
}
