//! Where Duma keeps its data. Prod and Dev channels never share a folder, so a dev build can run
//! beside the installed app (the Universal Spell Check pattern).
//!
//! - Windows: `%LOCALAPPDATA%\Duma` / `Duma.Dev`
//! - macOS: `~/Library/Application Support/Duma` / `Duma.Dev`

use std::path::PathBuf;

use crate::settings::Hotkeys;

/// The desktop identity shared by the engine and shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Prod,
    Dev,
}

impl Channel {
    /// Debug builds and explicit development runs use the dev identity.
    pub fn current() -> Self {
        if cfg!(debug_assertions) || std::env::var_os("DUMA_DEV").is_some() {
            Self::Dev
        } else {
            Self::Prod
        }
    }

    /// Tauri also uses this identifier for its single-instance mutex or socket.
    pub fn identifier(self, bundle_id: &str) -> String {
        match self {
            Self::Prod => bundle_id.to_owned(),
            Self::Dev => format!("{bundle_id}.dev"),
        }
    }

    /// Title shared by the tray and windows.
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Prod => "Duma",
            Self::Dev => "Duma (dev)",
        }
    }

    fn data_folder(self) -> &'static str {
        match self {
            Self::Prod => "Duma",
            Self::Dev => "Duma.Dev",
        }
    }

    pub(crate) fn hotkeys(self) -> Hotkeys {
        let (dictate, spell_check, paste_last, paste_raw, cancel) = match self {
            #[cfg(target_os = "macos")]
            Self::Prod => (
                "Fn",
                "Cmd+Alt+U",
                "Cmd+Ctrl+V",
                "Cmd+Ctrl+Shift+V",
                "Escape",
            ),
            #[cfg(not(target_os = "macos"))]
            Self::Prod => ("Ctrl+Alt+Space", "Ctrl+Alt+1", "Ctrl+Alt+V", "", "Escape"),
            Self::Dev => (
                "Ctrl+Alt+Shift+Space",
                "Ctrl+Alt+Shift+1",
                "Ctrl+Alt+Shift+V",
                "",
                "Shift+Escape",
            ),
        };
        Hotkeys {
            dictate: dictate.into(),
            spell_check: spell_check.into(),
            solve_math: match self {
                Self::Dev => "Ctrl+Alt+Shift+M",
                Self::Prod if cfg!(target_os = "macos") => "Cmd+Alt+M",
                Self::Prod => "Ctrl+Alt+M",
            }
            .into(),
            paste_last: paste_last.into(),
            paste_raw: paste_raw.into(),
            cancel: cancel.into(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Paths {
    pub root: PathBuf,
}

impl Paths {
    /// All development worktrees share one OS identity, even with a data override.
    /// The OS releases the lock on exit, including a crash.
    pub fn lock_dev_instance() -> std::io::Result<std::fs::File> {
        let base = dirs::data_local_dir()
            .ok_or_else(|| std::io::Error::other("Missing user data directory"))?;
        lock_instance(&base.join(Channel::Dev.data_folder()))
    }

    pub fn for_channel(channel: Channel) -> Self {
        if let Some(root) = std::env::var_os("DUMA_DATA_DIR") {
            return Self { root: root.into() };
        }
        let base = dirs::data_local_dir().unwrap_or_else(std::env::temp_dir);
        Self {
            root: base.join(channel.data_folder()),
        }
    }

    /// No account, including the first login, inherits the legacy channel root.
    #[must_use]
    pub fn scoped(&self, owner: Option<uuid::Uuid>) -> Self {
        Self {
            root: match owner {
                Some(id) => self.root.join("accounts").join(id.to_string()),
                None => self.root.join("unowned"),
            },
        }
    }

    pub fn settings(&self) -> PathBuf {
        self.root.join("settings.json")
    }
    pub fn logs(&self) -> PathBuf {
        self.root.join("logs")
    }
    pub fn audio(&self) -> PathBuf {
        self.root.join("audio")
    }

    pub fn ensure(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(self.logs())?;
        std::fs::create_dir_all(self.audio())
    }
}

fn lock_instance(root: &std::path::Path) -> std::io::Result<std::fs::File> {
    std::fs::create_dir_all(root)?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(root.join("instance.lock"))?;
    file.try_lock().map_err(|err| match err {
        std::fs::TryLockError::WouldBlock => std::io::Error::other("Duma (dev) is already running. Close it before starting another development build or smoke test."),
        std::fs::TryLockError::Error(err) => err,
    })?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn development_lock_has_one_owner_and_survives_a_stale_file() {
        let dir = tempfile::tempdir().unwrap();
        let owner = lock_instance(dir.path()).unwrap();
        assert!(
            lock_instance(dir.path())
                .unwrap_err()
                .to_string()
                .contains("already running")
        );
        drop(owner);
        lock_instance(dir.path()).unwrap();
    }
    use crate::settings::Settings;

    #[test]
    fn dev_and_prod_have_disjoint_identities_and_shortcuts() {
        let prod = Channel::Prod;
        let dev = Channel::Dev;
        let bundle = "app.duma.desktop";
        assert_eq!(prod.identifier(bundle), bundle);
        assert_ne!(dev.identifier(bundle), prod.identifier(bundle));
        assert_ne!(dev.data_folder(), prod.data_folder());
        assert_ne!(dev.display_name(), prod.display_name());
        let mut shortcuts = std::collections::HashSet::new();
        for channel in [prod, dev] {
            let settings = Settings {
                hotkeys: channel.hotkeys(),
                ..Settings::default()
            };
            for (_, shortcut) in settings.hotkeys.bindings(crate::engine::Mode::Active) {
                assert!(
                    shortcuts.insert(shortcut.clone()),
                    "duplicate shortcut {shortcut}"
                );
            }
        }
    }
}
