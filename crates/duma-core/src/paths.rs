//! Where Duma keeps its data. Prod and Dev channels never share a folder, so a dev build can run
//! beside the installed app (the Universal Spell Check pattern).
//!
//! - Windows: `%LOCALAPPDATA%\Duma`
//! - macOS: `~/Library/Application Support/Duma`
//! - Debug builds: `target/duma-dev` in their own checkout, so worktrees never share one either

use std::hash::{DefaultHasher, Hash, Hasher};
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
    pub fn for_channel(channel: Channel) -> Self {
        if let Some(root) = std::env::var_os("DUMA_DATA_DIR") {
            return Self { root: root.into() };
        }
        if cfg!(debug_assertions) {
            let checkout = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
            return Self {
                root: [checkout, "target", "duma-dev"].iter().collect(),
            };
        }
        let base = dirs::data_local_dir().unwrap_or_else(std::env::temp_dir);
        Self {
            root: base.join(channel.data_folder()),
        }
    }

    /// Tauri also uses this identifier for its single-instance mutex or socket. One dev instance runs
    /// per data folder, so a second worktree starts its own app instead of focusing the first.
    pub fn identifier(&self, channel: Channel, bundle_id: &str) -> String {
        match channel {
            Channel::Prod => bundle_id.to_owned(),
            Channel::Dev => {
                let mut folder = DefaultHasher::new();
                self.root.hash(&mut folder);
                format!("{bundle_id}.dev-{:x}", folder.finish())
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    #[test]
    fn dev_and_prod_have_disjoint_identities_and_shortcuts() {
        let prod = Channel::Prod;
        let dev = Channel::Dev;
        let bundle = "app.duma.desktop";
        let [one, two] = ["one", "two"].map(|root| Paths { root: root.into() });
        assert_eq!(one.identifier(prod, bundle), bundle);
        assert_ne!(one.identifier(dev, bundle), bundle);
        assert_ne!(one.identifier(dev, bundle), two.identifier(dev, bundle));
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
