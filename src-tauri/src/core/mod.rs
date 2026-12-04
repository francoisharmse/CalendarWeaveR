//! Pure CalendarWeaveR core logic. No macOS APIs and no Tauri dependencies.

pub mod agenda;
pub mod atomic;
pub mod config;
pub mod ics;
pub mod model;
pub mod outllabels;
pub mod webcache;

pub use agenda::{build_agenda, AppleFetch};
pub use config::{load_config, save_config, Config, ConfigError, Source};
pub use model::{day_bounds, finalize, range_bounds, Agenda, Block, Event, ReadResult};
