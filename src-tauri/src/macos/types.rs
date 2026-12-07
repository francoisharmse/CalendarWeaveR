//! Narrow data types exposed by the native macOS slice.
//!
//! TODO(integration): dev-core owns the canonical Event/Block model.  These
//! types deliberately mirror only the fields commands.rs needs and should be
//! replaced by, or converted into, core types during integration.

use crate::core::model::WebCalendarView;
use chrono::{DateTime, Local, NaiveDate};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppleCalendarInfo {
    pub id: String,
    pub title: String,
    pub account: String,
    #[serde(rename = "type")]
    pub account_type: String,
}

#[derive(Clone, Debug, Default)]
pub struct AppleSourceFilter {
    pub key: String,
    pub label: String,
    pub color: String,
    pub id: Option<String>,
    pub title: Option<String>,
    pub account: Option<String>,
    pub skip_free: bool,
}

impl AppleSourceFilter {
    pub fn matches(&self, calendar: &AppleCalendarInfo) -> bool {
        if let Some(id) = &self.id {
            return &calendar.id == id;
        }
        if self.title.is_none() && self.account.is_none() {
            return false;
        }
        self.title.as_ref().is_none_or(|v| &calendar.title == v)
            && self.account.as_ref().is_none_or(|v| &calendar.account == v)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AgendaEvent {
    pub start: DateTime<Local>,
    pub end: DateTime<Local>,
    pub label: String,
    pub color: String,
    pub source: String,
    pub tentative: bool,
    pub all_day: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum BusyStatus {
    Busy,
    Tentative,
    Free,
    Other,
}

impl BusyStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Busy => "busy",
            Self::Tentative => "tentative",
            Self::Free => "free",
            Self::Other => "other",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct BusyBlock {
    pub start: DateTime<Local>,
    pub end: DateTime<Local>,
    pub status: BusyStatus,
}

#[derive(Clone, Debug, Default)]
pub struct WebReadResult {
    pub blocks: Vec<BusyBlock>,
    pub days: HashSet<NaiveDate>,
    pub unparsed: usize,
    pub month_years: HashSet<(i32, u32)>,
    /// Outlook view parsed transiently from the browser address field. The URL
    /// itself is never stored.
    pub outlook_view: Option<WebCalendarView>,
}

impl WebReadResult {
    pub fn merge(&mut self, other: WebReadResult) {
        self.blocks.extend(other.blocks);
        self.days.extend(other.days);
        self.unparsed += other.unparsed;
        self.month_years.extend(other.month_years);
        if other.outlook_view.is_some() {
            self.outlook_view = other.outlook_view;
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct BrowserWindowSummary {
    pub title: String,
    pub days: usize,
    pub events: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct BrowserProfile {
    pub dir: String,
    pub name: String,
    pub email: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CalendarPermission {
    Full,
    WriteOnly,
    Denied,
    Restricted,
    NotDetermined,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PermissionStatus {
    pub calendar: CalendarPermission,
    pub accessibility: bool,
    pub accessibility_pane: String,
}

#[derive(Debug, thiserror::Error)]
pub enum MacOsError {
    #[error("{0}")]
    Permission(String),
    #[error("{0}")]
    CalendarNotVisible(String),
    #[error("{0}")]
    Native(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, MacOsError>;
