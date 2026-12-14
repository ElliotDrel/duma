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

/// Names the blocking-only copy of the spell check shortcut that includes Fn.
#[cfg(target_os = "macos")]
const SPELL_CHECK_OVER_FN: &str = "spell_check_over_fn";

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
    add_spell_check_over_fn(wanted);
}

/// Blocks the spell check shortcut while Fn is held too. An explicit Fn binding wins.
#[cfg(target_os = "macos")]
fn add_spell_check_over_fn(wanted: &mut HashMap<String, Hotkey>) {
    use handy_keys::Modifiers;
    let Some(&spell) = wanted.get("spell_check") else {
        return;
    };
    if spell.modifiers.contains(Modifiers::FN) {
        return;
    }
    let with_fn = Hotkey {
        modifiers: spell.modifiers | Modifiers::FN,
        key: spell.key,
    };
    // Sides do not separate two shortcuts: both sides of a modifier can be held.
    let groups = |m: Modifiers| {
        [
            Modifiers::CMD,
            Modifiers::SHIFT,
            Modifiers::CTRL,
            Modifiers::OPT,
        ]
        .map(|group| m.intersects(group))
    };
    if !wanted.values().any(|k| {
        k.key == with_fn.key
            && k.modifiers.contains(Modifiers::FN)
            && groups(k.modifiers) == groups(with_fn.modifiers)
    }) {
        wanted.insert(SPELL_CHECK_OVER_FN.into(), with_fn);
    }
}

/// Whether `event` still holds what a held Fn shortcut needs. Extra modifiers, such as
/// a chord typed during dictation, do not end it.
#[cfg(target_os = "macos")]
fn still_holds_fn_shortcut(shortcut: handy_keys::Modifiers, event: handy_keys::Modifiers) -> bool {
    use handy_keys::Modifiers;
    let used = [
        Modifiers::CMD,
        Modifiers::SHIFT,
        Modifiers::CTRL,
        Modifiers::OPT,
    ]
    .into_iter()
    .filter(|&group| shortcut.intersects(group))
    .fold(Modifiers::FN, |used, group| used | group);
    shortcut.matches(event & used)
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
        #[cfg(target_os = "macos")]
        let spell_check_ignores_fn = self.names.values().any(|n| n == SPELL_CHECK_OVER_FN);
        for (&hotkey, name) in &self.names {
            #[cfg(target_os = "macos")]
            let modifiers = {
                // The spell check shortcut itself matches with or without Fn, so that
                // letting go of Fn mid-chord neither releases nor presses it again.
                if name == SPELL_CHECK_OVER_FN {
                    continue;
                }
                if name == "spell_check" && spell_check_ignores_fn {
                    raw.modifiers & !handy_keys::Modifiers::FN
                } else {
                    raw.modifiers
                }
            };
            #[cfg(not(target_os = "macos"))]
            let modifiers = raw.modifiers;
            let modifiers_match = hotkey.modifiers.matches(modifiers);
            let changed = if pressed {
                modifiers_match && hotkey.key == raw.key && self.held.insert(hotkey)
            } else {
                let released = if raw.key.is_some() {
                    hotkey.key == raw.key
                } else {
                    #[cfg(target_os = "macos")]
                    let still_held = if hotkey.key.is_none()
                        && hotkey.modifiers.contains(handy_keys::Modifiers::FN)
                    {
                        still_holds_fn_shortcut(hotkey.modifiers, modifiers)
                    } else {
                        modifiers_match
                    };
                    #[cfg(not(target_os = "macos"))]
                    let still_held = modifiers_match;
                    !still_held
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

    /// Feeds listener events through the bindings Mac registers. Returns what was
    /// forwarded and which key presses the listener would hide from the focused app.
    #[cfg(target_os = "macos")]
    fn run_chord(
        bindings: &[(&str, &str)],
        events: &[(Option<handy_keys::Key>, bool, handy_keys::Modifiers)],
    ) -> (Vec<(String, bool)>, Vec<bool>) {
        use handy_keys::{KeyEvent, Modifiers};
        let mut wanted = bindings
            .iter()
            .map(|(name, key)| ((*name).to_owned(), key.parse().unwrap()))
            .collect();
        super::add_hands_free(&mut wanted);
        let (sender, rx) = std::sync::mpsc::channel();
        let mut state = super::State {
            names: wanted.into_iter().map(|(name, key)| (key, name)).collect(),
            held: std::collections::HashSet::new(),
            events: sender,
            option_key: None,
        };
        let mut before = Modifiers::empty();
        let mut blocked = Vec::new();
        for &(key, is_key_down, modifiers) in events {
            if key.is_some() && is_key_down {
                blocked.push(
                    state
                        .names
                        .keys()
                        .any(|h| h.modifiers.matches(modifiers) && h.key == key),
                );
            }
            state
                .forward(&KeyEvent {
                    modifiers,
                    key,
                    is_key_down,
                    changed_modifier: key.is_none().then(|| before ^ modifiers),
                })
                .unwrap();
            before = modifiers;
        }
        let sent = rx.try_iter().map(|e| (e.name, e.pressed)).collect();
        (sent, blocked)
    }

    #[cfg(target_os = "macos")]
    fn named(events: &[(&str, bool)]) -> Vec<(String, bool)> {
        events
            .iter()
            .map(|(name, pressed)| ((*name).to_owned(), *pressed))
            .collect()
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn spell_check_chord_during_fn_dictation_keeps_fn_held() {
        use handy_keys::{Key, Modifiers};
        let fun = Modifiers::FN;
        let cmd = fun | Modifiers::CMD_LEFT;
        let both = cmd | Modifiers::OPT_LEFT;
        for (binding, key) in [("Cmd+Alt+U", Key::U), ("Cmd+Alt+J", Key::J)] {
            // Release Cmd first, then Option first.
            for remaining in [fun | Modifiers::OPT_LEFT, cmd] {
                let (sent, blocked) = run_chord(
                    &[("dictate", "Fn"), ("spell_check", binding)],
                    &[
                        (None, true, fun),
                        (None, true, cmd),
                        (None, true, both),
                        (Some(key), true, both),
                        (Some(key), true, both), // autorepeat
                        (Some(key), false, both),
                        (None, false, remaining),
                        (None, false, fun),
                        (None, false, Modifiers::empty()),
                    ],
                );
                assert_eq!(
                    sent,
                    named(&[
                        ("dictate", true),
                        ("spell_check", true),
                        ("spell_check", false),
                        ("dictate", false),
                    ])
                );
                assert_eq!(blocked, [true, true]);
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn letting_go_of_fn_mid_chord_does_not_repeat_spell_check() {
        use handy_keys::{Key, Modifiers};
        let chord = Modifiers::CMD_RIGHT | Modifiers::OPT_RIGHT;
        let both = chord | Modifiers::FN;
        let (sent, blocked) = run_chord(
            &[("dictate", "Fn"), ("spell_check", "Cmd+Alt+U")],
            &[
                (None, true, Modifiers::FN),
                (None, true, both),
                (Some(Key::U), true, both),
                (None, false, chord),
                (Some(Key::U), true, chord), // autorepeat
                (Some(Key::U), false, chord),
            ],
        );
        assert_eq!(
            sent,
            named(&[
                ("dictate", true),
                ("spell_check", true),
                ("dictate", false),
                ("spell_check", false),
            ])
        );
        assert_eq!(blocked, [true, true]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn explicit_fn_shortcut_wins_over_spell_check_during_dictation() {
        use handy_keys::{Key, Modifiers};
        let both = Modifiers::FN | Modifiers::CMD_LEFT | Modifiers::OPT_LEFT;
        let (sent, _) = run_chord(
            &[
                ("dictate", "Fn"),
                ("spell_check", "Cmd+Alt+U"),
                ("paste_last", "Fn+CmdLeft+Alt+U"),
            ],
            &[(Some(Key::U), true, both), (Some(Key::U), false, both)],
        );
        assert_eq!(sent, named(&[("paste_last", true), ("paste_last", false)]));

        // Fn+Space stays hands free when spell check is bare Space.
        let (sent, _) = run_chord(
            &[("dictate", "Fn"), ("spell_check", "Space")],
            &[(Some(Key::Space), true, Modifiers::FN)],
        );
        assert_eq!(sent, named(&[("latch", true)]));

        // Without Fn dictation, Fn+chord is left to the focused app.
        let (sent, blocked) = run_chord(
            &[("dictate", "Ctrl+Alt+Space"), ("spell_check", "Cmd+Alt+U")],
            &[(Some(Key::U), true, both)],
        );
        assert_eq!(sent, []);
        assert_eq!(blocked, [false]);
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
