//! User settings, stored as JSON in the channel's data folder: the four hotkeys, the microphone, audio
//! saving and excluded apps. Missing fields fall back to defaults and unknown ones are ignored, so files
//! written by older versions (with models, prompts, presets and more) still load. Everything else is fixed
//! in [`crate::config`].

use std::path::Path;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::paths::Channel;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Hotkeys {
    /// Hold to dictate, release to paste.
    pub dictate: String,
    /// Replace the selected text with a spelling- and grammar-corrected version.
    pub spell_check: String,
    /// Paste Duma's last result at the cursor (recovery when a paste could not land).
    pub paste_last: String,
    /// Only registered while Duma is listening or working.
    pub cancel: String,
}

impl Default for Hotkeys {
    fn default() -> Self {
        Channel::current().hotkeys()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Capture {
    /// Keep the audio of every dictation.
    pub save_audio: bool,
    /// App names or ids (case-insensitive substring) where Duma reads no field text.
    pub excluded_apps: Vec<String>,
}

impl Default for Capture {
    fn default() -> Self {
        Self {
            save_audio: true,
            excluded_apps: [
                "1Password",
                "Bitwarden",
                "KeePass",
                "LastPass",
                "Dashlane",
                "Keychain Access",
                "Passwords",
            ]
            .map(String::from)
            .to_vec(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub hotkeys: Hotkeys,
    /// Input device name; `None` uses the system default.
    pub microphone: Option<String>,
    pub capture: Capture,
}

impl Settings {
    pub fn load(path: &Path) -> Self {
        let mut settings: Self = std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        // Earlier dev builds saved the entire production set on first launch.
        if Channel::current() == Channel::Dev && settings.hotkeys == Channel::Prod.hotkeys() {
            settings.hotkeys = Channel::Dev.hotkeys();
        }
        settings
    }

    /// Atomic write: a crash mid-save never leaves a truncated file.
    pub fn save(&self, path: &Path) -> Result<()> {
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(tmp, path)?;
        Ok(())
    }

    /// Hotkey bindings as (action name, shortcut).
    pub fn bindings(&self, include_cancel: bool) -> Vec<(String, String)> {
        let mut bindings = vec![
            ("dictate".to_string(), self.hotkeys.dictate.clone()),
            ("spell_check".to_string(), self.hotkeys.spell_check.clone()),
            ("paste_last".to_string(), self.hotkeys.paste_last.clone()),
        ];
        if include_cancel {
            bindings.push(("cancel".to_string(), self.hotkeys.cancel.clone()));
        }
        bindings
    }

    pub fn is_excluded(&self, app_name: Option<&str>, app_id: Option<&str>) -> bool {
        let haystack =
            format!("{} {}", app_name.unwrap_or(""), app_id.unwrap_or("")).to_lowercase();
        self.capture
            .excluded_apps
            .iter()
            .any(|e| !e.trim().is_empty() && haystack.contains(&e.trim().to_lowercase()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_legacy_defaults_follow_the_channel_but_custom_bindings_survive() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut old = Settings {
            hotkeys: Channel::Prod.hotkeys(),
            ..Settings::default()
        };
        old.save(&path).unwrap();
        assert_eq!(Settings::load(&path).hotkeys, Hotkeys::default());
        old.hotkeys.dictate = "Ctrl+Shift+D".into();
        old.save(&path).unwrap();
        assert_eq!(Settings::load(&path), old);
    }

    #[test]
    fn old_settings_file_still_loads() {
        let old = r#"{
            "hotkeys": { "dictate": "Ctrl+Shift+D", "edit": "Ctrl+Alt+E", "undo": "Ctrl+Alt+Z",
                         "paste_last": "Ctrl+Alt+P", "cancel": "Escape" },
            "cleanup": { "model": "x", "reasoning_effort": "none", "verbosity": null, "timeout_ms": 6000 },
            "presets": [{ "id": "spell-check", "name": "Spell check", "prompt": "Fix it", "hotkey": "Ctrl+Alt+1" }],
            "vocabulary": ["Duma"],
            "selection_mode": "instruct",
            "capture": { "save_audio": false, "watch_edits": true, "watch_seconds": 60,
                         "log_context_chars": 2000, "model_context_chars": 600, "excluded_apps": ["Vault"] },
            "openai_store": false,
            "microphone": "USB Mic",
            "tap_toggle_ms": 300,
            "rules_only_max_words": 0
        }"#;
        let settings: Settings = serde_json::from_str(old).unwrap();
        assert_eq!(settings.hotkeys.dictate, "Ctrl+Shift+D");
        assert_eq!(settings.hotkeys.paste_last, "Ctrl+Alt+P");
        assert_eq!(settings.hotkeys.spell_check, Hotkeys::default().spell_check);
        assert_eq!(settings.microphone.as_deref(), Some("USB Mic"));
        assert!(!settings.capture.save_audio);
        assert_eq!(settings.capture.excluded_apps, vec!["Vault"]);
    }

    #[test]
    fn exclusions_match_name_or_id() {
        let settings = Settings::default();
        assert!(settings.is_excluded(Some("1Password 8"), None));
        assert!(settings.is_excluded(None, Some("C:\\Program Files\\Bitwarden\\Bitwarden.exe")));
        assert!(!settings.is_excluded(Some("Slack"), None));
    }

    #[test]
    fn cancel_binding_only_on_request() {
        let settings = Settings::default();
        assert!(!settings.bindings(false).iter().any(|(n, _)| n == "cancel"));
        assert!(settings.bindings(true).iter().any(|(n, _)| n == "cancel"));
    }
}
