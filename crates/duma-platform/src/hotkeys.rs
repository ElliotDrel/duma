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
}

impl State {
    fn forward(&mut self, raw: &KeyEvent) -> Result<(), std::sync::mpsc::SendError<HotkeyEvent>> {
        let at = Instant::now();
        for (&hotkey, name) in &self.names {
            let modifiers_match = hotkey.modifiers.matches(raw.modifiers);
            let changed = if raw.is_key_down {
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
                self.events.send(HotkeyEvent {
                    name: name.clone(),
                    pressed: raw.is_key_down,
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
    worker: Option<JoinHandle<()>>,
    stop: Sender<()>,
}

impl Drop for Hook {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Owns the hotkey hook. Bindings can be replaced at runtime.
#[derive(Clone, Debug)]
pub struct Hotkeys {
    hook: Arc<Hook>,
}

impl Hotkeys {
    /// Starts the hook and forwards press/release events for registered bindings to `events`.
    ///
    /// # Errors
    /// Returns an error if the system hook or its worker cannot start.
    pub fn start(events: Sender<HotkeyEvent>) -> Result<Self> {
        let blocking = Arc::new(Mutex::new(HashSet::new()));
        let listener = KeyboardListener::new_with_blocking(Arc::clone(&blocking))
            .context("starting the global hotkey listener")?;
        let state = Arc::new(Mutex::new(State {
            names: HashMap::new(),
            held: HashSet::new(),
            events,
        }));
        let thread_state = Arc::clone(&state);
        let (stop, stopping) = std::sync::mpsc::channel::<()>();
        let worker = std::thread::Builder::new()
            .name("duma-hotkeys".into())
            .spawn(move || {
                // handy-keys 0.3.5 exposes no way to interrupt recv() while it owns
                // the listener. The timeout bounds idle shutdown without delaying events.
                while matches!(
                    stopping.try_recv(),
                    Err(std::sync::mpsc::TryRecvError::Empty)
                ) {
                    let raw = match listener.recv_timeout(Duration::from_millis(100)) {
                        Ok(raw) => raw,
                        Err(Error::Timeout) => continue,
                        Err(error) => {
                            log::error!("the global hotkey listener stopped: {error}");
                            // No release can arrive any more. End a dictation that is being
                            // held instead of leaving the microphone open.
                            if let Ok(mut state) = thread_state.lock() {
                                state.release_all();
                            }
                            return;
                        }
                    };
                    let Ok(mut state) = thread_state.lock() else {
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
                worker: Some(worker),
                stop,
            }),
        })
    }

    /// Whether the listener thread is still delivering shortcuts.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.hook
            .worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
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
                    wanted.insert(name, hotkey);
                }
                Err(_) => failed.push((name.clone(), format!("{binding}: not a valid shortcut"))),
            }
        }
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
                state.names.insert(hotkey, name.clone());
            } else {
                failed.push((name.clone(), format!("hotkey already registered: {hotkey}")));
            }
        }
        failed
    }
}
