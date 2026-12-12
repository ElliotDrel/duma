//! One background worker checks for signed releases and waits for a break in dictation.

use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use duma_core::engine::{Engine, UiEvent};
use serde_json::json;
use tauri::{AppHandle, Manager, async_runtime};
use tauri_plugin_updater::UpdaterExt;

const CHECK_INTERVAL: Duration = Duration::from_secs(4 * 60 * 60);
// A stalled download must not prevent future checks.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, Default)]
pub(super) struct Activity {
    busy: Mutex<bool>,
    idle: Condvar,
}

impl Activity {
    pub(super) fn on_event(&self, event: &UiEvent) {
        let busy = match event {
            UiEvent::Listening { .. } | UiEvent::Working { .. } => true,
            // Shortcut warnings can arrive during a run. Errors and info end a job.
            UiEvent::Message { level, .. } if level == "warning" => return,
            UiEvent::Partial { .. } => return,
            UiEvent::Idle | UiEvent::Done { .. } | UiEvent::Message { .. } => false,
        };
        *self.busy.lock().expect("activity lock poisoned") = busy;
        if !busy {
            self.idle.notify_one();
        }
    }

    fn wait_for_idle(&self) {
        let busy = self.busy.lock().expect("activity lock poisoned");
        drop(
            self.idle
                .wait_while(busy, |busy| *busy)
                .expect("activity lock poisoned"),
        );
    }
}

pub(super) fn start(app: AppHandle, activity: Arc<Activity>) -> std::io::Result<()> {
    thread::Builder::new()
        .name("duma-updater".into())
        .spawn(move || {
            loop {
                if let Err(error) = check(&app, &activity) {
                    app.state::<Engine>()
                        .log_event("update_failed", json!({ "error": error.to_string() }));
                }
                thread::sleep(CHECK_INTERVAL);
            }
        })?;
    Ok(())
}

fn check(app: &AppHandle, activity: &Arc<Activity>) -> tauri_plugin_updater::Result<()> {
    let engine = app.state::<Engine>();
    engine.log_event("update_checking", json!({}));
    let builder = app.updater_builder().timeout(REQUEST_TIMEOUT);
    // Windows exits inside install(). Recheck after extraction, preserving Tauri's cleanup.
    #[cfg(windows)]
    let builder = {
        let activity = Arc::clone(activity);
        let app = app.clone();
        builder.on_before_exit(move || {
            activity.wait_for_idle();
            app.state::<Engine>().log_event("update_handoff", json!({}));
            app.cleanup_before_exit();
        })
    };
    let Some(update) = async_runtime::block_on(builder.build()?.check())? else {
        engine.log_event("update_none", json!({}));
        return Ok(());
    };
    let version = json!({ "version": update.version });
    engine.log_event("update_downloading", version.clone());
    let bytes = async_runtime::block_on(update.download(|_, _| {}, || {}))?;
    engine.log_event("update_downloaded", version.clone());
    activity.wait_for_idle();
    engine.log_event("update_installing", version.clone());
    update.install(bytes)?;
    engine.log_event("update_installed", version);
    activity.wait_for_idle();
    app.restart()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_terminal_events_release_a_pending_update() {
        let activity = Activity::default();
        let busy = || *activity.busy.lock().unwrap();
        assert!(!busy());
        activity.on_event(&UiEvent::Listening {
            action: "dictate".into(),
        });
        activity.on_event(&UiEvent::Partial {
            text: "hello".into(),
        });
        assert!(busy());
        activity.on_event(&UiEvent::Working {
            label: "Polishing".into(),
        });
        activity.on_event(&UiEvent::Message {
            level: "warning".into(),
            text: String::new(),
        });
        assert!(busy());
        activity.on_event(&UiEvent::Done {
            action: "dictate".into(),
            text: "Hello".into(),
            ms: 1,
        });
        assert!(!busy());
        activity.on_event(&UiEvent::Working {
            label: "Spell check".into(),
        });
        assert!(busy());
        activity.on_event(&UiEvent::Message {
            level: "error".into(),
            text: String::new(),
        });
        assert!(!busy());
        activity.on_event(&UiEvent::Listening {
            action: "dictate".into(),
        });
        activity.on_event(&UiEvent::Idle);
        assert!(!busy());
    }
}
