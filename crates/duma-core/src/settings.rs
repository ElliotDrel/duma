//! User settings, stored as JSON in the channel's data folder: hotkeys, the microphone, audio
//! saving and excluded apps. Missing fields fall back to defaults.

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
    /// Fill unfinished equations in the selection without changing prose.
    pub solve_math: String,
    /// Paste Duma's last result at the cursor (recovery when a paste could not land).
    pub paste_last: String,
    /// Paste the last dictation as transcribed, before cleanup.
    pub paste_raw: String,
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
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub show_menu_bar_icon: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub math_dictation: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub math_spell_check: bool,
    pub hotkeys: Hotkeys,
    /// Input device ID; `None` uses the system default.
    pub microphone: Option<String>,
    pub capture: Capture,
}

// Device overrides are shared across accounts. Never copy legacy writing
// preferences into a new profile or overwrite the old settings file.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Device {
    microphone: Option<String>,
    show_menu_bar_icon: bool,
    hotkeys: Option<Hotkeys>,
    capture: Option<Capture>,
}

// Only files written before shortcuts could be cleared need the empty Math repair.
#[derive(Deserialize, Serialize)]
struct SavedSettings<T> {
    #[serde(default)]
    shortcuts_version: u8,
    #[serde(flatten)]
    settings: T,
}

impl Settings {
    pub(crate) fn profile(
        device: &crate::paths::Paths,
        paths: &crate::paths::Paths,
    ) -> (Self, Option<String>) {
        // A damaged account file must never erase the device's capture safeguards.
        let account = paths
            .ensure()
            .map_err(anyhow::Error::from)
            .and_then(|()| Self::load(&paths.settings()));
        let (mut settings, warning) = match account {
            Ok(settings) => (settings, None),
            Err(error) => (Self::default(), Some(error.to_string())),
        };
        let warning = match (warning, settings.apply_device(device)) {
            (warning, Ok(())) => warning,
            (Some(account), Err(error)) => Some(format!("{account} {error}")),
            (None, Err(error)) => Some(error.to_string()),
        };
        if warning.is_some() {
            // Repairing another preference must never opt the user into audio retention.
            settings.capture.save_audio = false;
        }
        (settings, warning)
    }

    fn apply_device(&mut self, device: &crate::paths::Paths) -> Result<()> {
        let overrides = device.root.join("device.json");
        let path = if overrides.try_exists()? {
            overrides
        } else {
            device.settings()
        };
        if path.try_exists()? {
            let bytes = std::fs::read(&path)?;
            let Ok(SavedSettings {
                shortcuts_version,
                settings: prefs,
            }) = serde_json::from_slice::<SavedSettings<Device>>(&bytes)
            else {
                let backup = Self::preserve(&path, &bytes)?;
                anyhow::bail!(
                    "Invalid device settings. A copy is in {}.",
                    backup.display()
                );
            };
            if let Some(capture) = prefs.capture {
                self.capture = capture;
            }
            self.microphone = prefs.microphone;
            self.show_menu_bar_icon = prefs.show_menu_bar_icon;
            if let Some(mut keys) = prefs.hotkeys {
                if shortcuts_version == 0 && keys.solve_math.is_empty() {
                    keys.solve_math = Hotkeys::default().solve_math;
                }
                self.hotkeys = keys;
            }
        }
        Ok(())
    }

    pub(crate) fn save_profile(
        &self,
        device: &crate::paths::Paths,
        paths: &crate::paths::Paths,
    ) -> Result<()> {
        let prefs = Device {
            microphone: self.microphone.clone(),
            show_menu_bar_icon: self.show_menu_bar_icon,
            hotkeys: Some(self.hotkeys.clone()),
            capture: Some(self.capture.clone()),
        };
        let tmp = device.root.join("device.json.tmp");
        std::fs::write(
            &tmp,
            serde_json::to_vec_pretty(&SavedSettings {
                shortcuts_version: 1,
                settings: prefs,
            })?,
        )?;
        // Stage shared choices first but never publish them on a failed account save.
        let path = paths.settings();
        let previous = std::fs::read(&path)?;
        self.save(&path)?;
        if let Err(error) = std::fs::rename(tmp, device.root.join("device.json")) {
            let rollback = path.with_extension("json.tmp");
            std::fs::write(&rollback, previous)?;
            std::fs::rename(rollback, path)?;
            return Err(error.into());
        }
        Ok(())
    }

    /// Preserve malformed files before offering temporary defaults.
    pub(crate) fn load(path: &Path) -> Result<Self> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let defaults = Self::default();
                defaults.save(path)?;
                return Ok(defaults);
            }
            Err(e) => return Err(e.into()),
        };
        if let Ok(SavedSettings {
            shortcuts_version,
            mut settings,
        }) = serde_json::from_slice::<SavedSettings<Self>>(&bytes)
        {
            // The first Math Mode build saved an empty string on upgrades.
            if shortcuts_version == 0 && settings.hotkeys.solve_math.is_empty() {
                settings.hotkeys.solve_math = Hotkeys::default().solve_math;
            }
            return Ok(settings);
        }
        let backup = Self::preserve(path, &bytes)?;
        anyhow::bail!(
            "Invalid settings.json. The original is unchanged and a copy is in {}.",
            backup.display()
        )
    }

    fn preserve(path: &Path, bytes: &[u8]) -> Result<std::path::PathBuf> {
        use std::io::Write;
        let mut backup = path.with_extension("invalid.json");
        if backup.try_exists()? {
            if std::fs::read(&backup)? == bytes {
                return Ok(backup);
            }
            backup = path.with_extension(format!("invalid-{}.json", uuid::Uuid::now_v7()));
        }
        std::fs::File::create_new(&backup)?.write_all(bytes)?;
        Ok(backup)
    }

    /// Atomic write: a crash mid-save never leaves a truncated file.
    pub fn save(&self, path: &Path) -> Result<()> {
        let tmp = path.with_extension("json.tmp");
        let saved = SavedSettings {
            shortcuts_version: 1,
            settings: self,
        };
        std::fs::write(&tmp, serde_json::to_vec_pretty(&saved)?)?;
        std::fs::rename(tmp, path)?;
        Ok(())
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
    fn math_shortcut_fills_empty_bindings_and_keeps_custom_ones() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        for (saved, expected) in [
            ("", Hotkeys::default().solve_math),
            ("Alt+K", "Alt+K".into()),
        ] {
            std::fs::write(
                &path,
                serde_json::json!({"hotkeys":{"solve_math":saved}}).to_string(),
            )
            .unwrap();
            assert_eq!(Settings::load(&path).unwrap().hotkeys.solve_math, expected);
        }
    }

    #[test]
    fn migration_preserves_capture_and_failed_profile_saves_keep_both_files() {
        use crate::paths::Paths;
        let dir = tempfile::tempdir().unwrap();
        let device = Paths {
            root: dir.path().to_owned(),
        };
        let profile = device.scoped(Some(uuid::Uuid::now_v7()));
        profile.ensure().unwrap();
        let mut before = Settings::default();
        before.capture.save_audio = false;
        before.capture.excluded_apps.push("Private".into());
        before.save(&device.settings()).unwrap();
        let mut current = Settings::profile(&device, &profile).0;
        assert_eq!(current.capture, before.capture);
        current.save_profile(&device, &profile).unwrap();
        let saved = std::fs::read(device.root.join("device.json")).unwrap();
        let original = std::fs::read(profile.settings()).unwrap();
        current.microphone = Some("changed".into());
        current.math_spell_check = true;
        std::fs::create_dir(profile.settings().with_extension("json.tmp")).unwrap();
        assert!(current.save_profile(&device, &profile).is_err());
        assert_eq!(
            std::fs::read(device.root.join("device.json")).unwrap(),
            saved
        );
        assert_eq!(std::fs::read(profile.settings()).unwrap(), original);
        let other = device.scoped(Some(uuid::Uuid::now_v7()));
        other.ensure().unwrap();
        assert_eq!(Settings::profile(&device, &other).0.capture, before.capture);
    }

    #[test]
    fn clearing_math_survives_device_migration_and_account_changes() {
        let dir = tempfile::tempdir().unwrap();
        let device = crate::paths::Paths {
            root: dir.path().to_owned(),
        };
        let owner = device.scoped(Some(uuid::Uuid::now_v7()));
        let other = device.scoped(Some(uuid::Uuid::now_v7()));
        std::fs::write(device.settings(), br#"{"hotkeys":{"solve_math":""}}"#).unwrap();
        let (mut prefs, warning) = Settings::profile(&device, &owner);
        assert!(warning.is_none());
        assert_eq!(prefs.hotkeys.solve_math, Hotkeys::default().solve_math);
        prefs.hotkeys.solve_math.clear();
        prefs.save_profile(&device, &owner).unwrap();
        for account in [&owner, &other] {
            let (prefs, warning) = Settings::profile(&device, account);
            assert!(warning.is_none());
            assert_eq!(prefs.hotkeys.solve_math, "");
        }
    }

    #[test]
    fn damaged_profile_without_device_overrides_never_opts_into_audio() {
        let dir = tempfile::tempdir().unwrap();
        let device = crate::paths::Paths {
            root: dir.path().to_owned(),
        };
        let owner = device.scoped(Some(uuid::Uuid::now_v7()));
        owner.ensure().unwrap();
        std::fs::write(owner.settings(), b"{broken").unwrap();
        let (mut prefs, warning) = Settings::profile(&device, &owner);
        assert!(warning.is_some());
        assert!(!prefs.capture.save_audio);
        prefs.math_spell_check = true;
        prefs.save_profile(&device, &owner).unwrap();
        let (repaired, warning) = Settings::profile(&device, &owner);
        assert!(warning.is_none());
        assert!(repaired.math_spell_check);
        assert!(!repaired.capture.save_audio);
    }

    #[test]
    fn missing_fields_get_defaults_but_explicit_removals_survive_relaunch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(
            &path,
            r#"{"hotkeys":{"dictate":"Ctrl+K"},"microphone":"test"}"#,
        )
        .unwrap();
        let mut settings = Settings::load(&path).unwrap();
        assert_eq!(settings.hotkeys.solve_math, Hotkeys::default().solve_math);
        assert_eq!(settings.hotkeys.dictate, "Ctrl+K");
        settings.hotkeys.solve_math.clear();
        settings.hotkeys.dictate.clear();
        settings.hotkeys.spell_check.clear();
        settings.hotkeys.cancel.clear();
        settings.hotkeys.paste_last.clear();
        settings.hotkeys.paste_raw.clear();
        settings.save(&path).unwrap();
        let restored = Settings::load(&path).unwrap();
        assert_eq!(restored, settings);
        assert_eq!(restored.hotkeys.bindings(crate::engine::Mode::Active), []);
    }

    #[test]
    fn menu_bar_is_opt_in_for_new_and_existing_installs() {
        let mut settings: Settings = serde_json::from_str(r#"{"microphone":null}"#).unwrap();
        assert!(!settings.show_menu_bar_icon);
        assert!(
            serde_json::to_value(&settings)
                .unwrap()
                .get("show_menu_bar_icon")
                .is_none()
        );
        settings.show_menu_bar_icon = true;
        let saved = serde_json::to_string(&settings).unwrap();
        assert!(
            serde_json::from_str::<Settings>(&saved)
                .unwrap()
                .show_menu_bar_icon
        );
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
        use crate::engine::Mode;
        let settings = Settings::default();
        assert!(
            !settings
                .hotkeys
                .bindings(Mode::Idle)
                .iter()
                .any(|(n, _)| n == "cancel")
        );
        assert!(
            settings
                .hotkeys
                .bindings(Mode::Active)
                .iter()
                .any(|(n, _)| n == "cancel")
        );
    }
}
