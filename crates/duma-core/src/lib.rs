//! Duma engine.
//!
//! - [`settings`]: user settings (hotkeys, microphone, audio saving, excluded apps).
//! - [`config`]: fixed configuration (Supabase, context sizes).
//! - [`log`]: the append-only JSONL event log, the source of truth for analysis and training data.
//! - [`engine`]: the hotkey-driven pipeline (dictate, spell check, paste last, cancel).

mod backend;
pub mod config;
pub mod dictionary;
pub mod engine;
pub mod history;
pub mod log;
mod math;
pub mod paths;
mod secrets;
pub mod settings;
mod text;

pub use duma_platform as platform;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
