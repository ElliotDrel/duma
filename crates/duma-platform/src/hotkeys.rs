//! Global hotkeys via `handy-keys` (low-level hook on Windows, event tap on macOS).
//! Registered hotkeys are blocked from reaching the focused app.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use handy_keys::{BlockingHotkeys, Error, Hotkey, KeyEvent, KeyboardListener};

/// A registered shortcut press, release or synthetic release after rebinding.
#[derive(Clone, Debug)]
pub struct HotkeyEvent {
    /// Logical action name assigned in the bindings.
    pub name: String,
    /// Whether the shortcut was pressed.
    pub pressed: bool,
    /// When the hotkey worker received the event, before it forwards it to the application.
    pub at: Instant,
}

#[derive(Debug)]
struct State {
    names: HashMap<Hotkey, String>,
    held: HashSet<Hotkey>,
    events: Sender<HotkeyEvent>,
    #[cfg(target_os = "macos")]
    option_key: Option<(handy_keys::Key, Option<i32>)>,
}

#[cfg(target_os = "macos")]
fn add_hands_free(wanted: &mut HashMap<String, Hotkey>) {
    use handy_keys::{Key, Modifiers};
    if !wanted
        .get("dictate")
        .is_some_and(|k| k.key.is_none() && k.modifiers == Modifiers::FN)
    {
        return;
    }
    // The listener blocks one non-modifier per shortcut. Combine the two
    // right-Option keys below, without overriding a user's explicit binding.
    if !wanted.values().any(|k| {
        matches!(k.key, Some(Key::Space | Key::Period)) && k.modifiers.matches(Modifiers::OPT_RIGHT)
    }) {
        for (name, key) in [("option_space", Key::Space), ("option_period", Key::Period)] {
            wanted.insert(
                name.into(),
                Hotkey {
                    modifiers: Modifiers::OPT_RIGHT,
                    key: Some(key),
                },
            );
        }
    }
    let latch = Hotkey {
        modifiers: Modifiers::FN,
        key: Some(Key::Space),
    };
    if !wanted.values().any(|k| *k == latch) {
        wanted.insert("latch".into(), latch);
    }
}

impl State {
    fn forward(&mut self, raw: &KeyEvent) -> Result<(), std::sync::mpsc::SendError<HotkeyEvent>> {
        let at = Instant::now();
        // On Mac, handy-keys toggles the direction of each Fn event, but takes the
        // actual Fn flag from macOS. Trust that flag even after a missed event.
        #[cfg(target_os = "macos")]
        let pressed = if raw.changed_modifier == Some(handy_keys::Modifiers::FN) {
            raw.modifiers.contains(handy_keys::Modifiers::FN)
        } else {
            raw.is_key_down
        };
        #[cfg(not(target_os = "macos"))]
        let pressed = raw.is_key_down;
        for (&hotkey, name) in &self.names {
            let modifiers_match = hotkey.modifiers.matches(raw.modifiers);
            let changed = if pressed {
                modifiers_match && hotkey.key == raw.key && self.held.insert(hotkey)
            } else {
                let released = if raw.key.is_some() {
                    hotkey.key == raw.key
                } else {
                    !modifiers_match
                };
                released && self.held.remove(&hotkey)
            };
            if changed {
                #[cfg(target_os = "macos")]
                if matches!(name.as_str(), "option_space" | "option_period") {
                    if pressed {
                        if self.option_key.take().is_some() {
                            self.events.send(HotkeyEvent {
                                name: "hands_free".into(),
                                pressed,
                                at,
                            })?;
                        } else if let Some(key) = hotkey.key {
                            self.option_key = Some((key, crate::native::frontmost_pid()));
                        }
                    } else if let Some((key, Some(pid))) = self.option_key.take() {
                        crate::native::return_option_key(pid, key);
                    }
                    continue;
                }
                if name == "latch" && !pressed {
                    continue;
                }
                self.events.send(HotkeyEvent {
                    name: name.clone(),
                    pressed,
                    at,
                })?;
            }
        }
        Ok(())
    }

    /// Sends a release for every held shortcut.
    fn release_all(&mut self) {
        let at = Instant::now();
        for hotkey in std::mem::take(&mut self.held) {
            if let Some(name) = self.names.get(&hotkey) {
                let _ = self.events.send(HotkeyEvent {
                    name: name.clone(),
                    pressed: false,
                    at,
                });
            }
        }
    }
}

#[derive(Debug)]
struct Hook {
    state: Arc<Mutex<State>>,
    blocking: BlockingHotkeys,
    worker: JoinHandle<()>,
}

/// Check a shortcut against earlier bindings, including when it is currently inactive.
pub fn validate(binding: &str, earlier: &[(String, String)]) -> Result<(), &'static str> {
    if binding.trim().is_empty() {
        return Ok(());
    }
    let key = binding
        .parse::<Hotkey>()
        .map_err(|_| "Choose a valid shortcut.")?;
    if earlier
        .iter()
        .any(|(_, other)| other.parse::<Hotkey>().ok() == Some(key))
    {
        return Err("Already in use. Choose another shortcut.");
    }
    Ok(())
}

/// Owns the hotkey hook. Bindings can be replaced at runtime.
#[derive(Clone, Debug)]
pub struct Hotkeys {
    hook: Arc<Hook>,
}

impl Hotkeys {
    /// Starts the hook and forwards press/release events for registered bindings to `events`.
    pub fn start(events: Sender<HotkeyEvent>) -> Result<Self> {
        let blocking = Arc::new(Mutex::new(HashSet::new()));
        let listener = KeyboardListener::new_with_blocking(Arc::clone(&blocking))
            .context("starting the global hotkey listener")?;
        let state = Arc::new(Mutex::new(State {
            names: HashMap::new(),
            held: HashSet::new(),
            events,
            #[cfg(target_os = "macos")]
            option_key: None,
        }));
        let thread_state = Arc::downgrade(&state);
        let worker = std::thread::Builder::new()
            .name("duma-hotkeys".into())
            .spawn(move || {
                // The listener has no interruptible receive. A weak reference lets the
                // final handle drop without waiting for a key or the timeout.
                loop {
                    let event = listener.recv_timeout(Duration::from_millis(100));
                    let Some(state) = thread_state.upgrade() else {
                        break;
                    };
                    let raw = match event {
                        Ok(raw) => raw,
                        Err(Error::Timeout) => continue,
                        Err(error) => {
                            log::error!("the global hotkey listener stopped: {error}");
                            // No release can arrive any more. End a dictation that is being
                            // held instead of leaving the microphone open.
                            if let Ok(mut state) = state.lock() {
                                state.release_all();
                            }
                            return;
                        }
                    };
                    let Ok(mut state) = state.lock() else {
                        break;
                    };
                    if state.forward(&raw).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            hook: Arc::new(Hook {
                state,
                blocking,
                worker,
            }),
        })
    }

    /// Whether the listener thread is still delivering shortcuts.
    #[must_use]
    pub fn is_running(&self) -> bool {
        !self.hook.worker.is_finished()
    }

    /// Makes the registered bindings equal `bindings` (name to "Ctrl+Alt+Space"). Unchanged bindings
    /// are left alone. A removed binding that is held gets a release event.
    /// Returns the bindings that failed, with the reason.
    pub fn set_bindings(&self, bindings: &[(String, String)]) -> Vec<(String, String)> {
        let mut wanted = HashMap::new();
        let mut failed = Vec::new();
        for (name, binding) in bindings
            .iter()
            .filter(|(_, binding)| !binding.trim().is_empty())
        {
            match binding.parse::<Hotkey>() {
                Ok(hotkey) => {
                    wanted.insert(name.clone(), hotkey);
                }
                Err(_) => failed.push((name.clone(), format!("{binding}: not a valid shortcut"))),
            }
        }
        #[cfg(target_os = "macos")]
        add_hands_free(&mut wanted);
        let (Ok(mut state), Ok(mut blocking)) = (self.hook.state.lock(), self.hook.blocking.lock())
        else {
            return bindings
                .iter()
                .map(|(name, _)| (name.clone(), "the hotkey state is unavailable".into()))
                .collect();
        };
        let old_names = std::mem::take(&mut state.names);
        for (hotkey, name) in old_names {
            if wanted.get(&name) == Some(&hotkey) {
                wanted.remove(&name);
                state.names.insert(hotkey, name);
                continue;
            }
            blocking.remove(&hotkey);
            #[cfg(target_os = "macos")]
            if matches!(name.as_str(), "option_space" | "option_period") {
                state.option_key = None;
            }
            if state.held.remove(&hotkey) {
                let _ = state.events.send(HotkeyEvent {
                    name,
                    pressed: false,
                    at: Instant::now(),
                });
            }
        }
        for (name, hotkey) in wanted {
            if blocking.insert(hotkey) {
                state.names.insert(hotkey, name);
            } else {
                failed.push((name, format!("hotkey already registered: {hotkey}")));
            }
        }
        failed
    }
}

#[cfg(test)]
mod tests {
    use super::validate;

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_shortcuts_fire_once_and_release_cleanly() {
        use handy_keys::{Key, KeyEvent, Modifiers};
        let (events, rx) = std::sync::mpsc::channel();
        let mut state = super::State {
            names: [
                ("Fn".parse().unwrap(), "dictate".into()),
                ("Cmd+Alt+U".parse().unwrap(), "spell_check".into()),
                ("Cmd+Ctrl+V".parse().unwrap(), "paste_last".into()),
                ("Cmd+Ctrl+Shift+V".parse().unwrap(), "paste_raw".into()),
            ]
            .into(),
            held: std::collections::HashSet::new(),
            events,
            option_key: None,
        };
        for (key, modifiers, name) in [
            (None, Modifiers::FN, "dictate"),
            (
                Some(Key::U),
                Modifiers::CMD_LEFT | Modifiers::OPT_LEFT,
                "spell_check",
            ),
            (
                Some(Key::V),
                Modifiers::CMD_LEFT | Modifiers::CTRL_LEFT,
                "paste_last",
            ),
            (
                Some(Key::V),
                Modifiers::CMD_LEFT | Modifiers::CTRL_LEFT | Modifiers::SHIFT_RIGHT,
                "paste_raw",
            ),
        ] {
            for (down, reported) in [(true, true), (true, false), (false, true)] {
                state
                    .forward(&KeyEvent {
                        key,
                        // Simulate a missed Fn event in the listener's toggle state.
                        is_key_down: if key.is_none() { reported } else { down },
                        modifiers: if down { modifiers } else { Modifiers::empty() },
                        changed_modifier: key.is_none().then_some(Modifiers::FN),
                    })
                    .unwrap();
            }
            let received: Vec<_> = rx.try_iter().map(|e| (e.name, e.pressed)).collect();
            assert_eq!(
                received,
                [(name.to_owned(), true), (name.to_owned(), false)]
            );
        }
    }

    #[test]
    fn validate_accepts_blank_and_rejects_duplicates_and_nonsense() {
        let earlier = [("dictate".to_owned(), "Ctrl+Alt+Space".to_owned())];
        assert_eq!(validate("", &earlier), Ok(()));
        assert_eq!(validate("Ctrl+Alt+V", &earlier), Ok(()));
        assert!(validate("Ctrl+Alt+Space", &earlier).is_err());
        assert!(validate("not a shortcut", &earlier).is_err());
    }
}
