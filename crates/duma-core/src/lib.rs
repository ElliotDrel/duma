//! Duma engine.
//!
//! - [`settings`]: user settings (hotkeys, microphone, audio saving, excluded apps).
//! - [`config`]: fixed configuration (models, timeouts, context sizes).
//! - [`log`]: the append-only JSONL event log, the source of truth for analysis and training data.
//! - [`prompts`]: model instructions and request builders.
//! - [`engine`]: the hotkey-driven pipeline (dictate, spell check, paste last, cancel).

pub mod config;
pub mod engine;
pub mod log;
pub mod paths;
pub mod prompts;
pub mod secrets;
pub mod settings;
mod text;

pub use duma_platform as platform;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
