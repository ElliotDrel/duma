//! One background worker checks for signed releases and waits for a break in dictation.

use std::thread;
use std::time::Duration;

use duma_core::engine::Engine;
use serde_json::json;
use tauri::{AppHandle, Manager, async_runtime};
use tauri_plugin_updater::UpdaterExt;

const CHECK_INTERVAL: Duration = Duration::from_hours(4);
// A stalled download must not prevent future checks.
const REQUEST_TIMEOUT: Duration = Duration::from_mins(5);

/// Blocks until the engine reports no dictation, spell check or paste in progress.
fn wait_for_idle(engine: &Engine) -> std::io::Result<()> {
    while engine.status().map_err(std::io::Error::other)?.busy {
        thread::sleep(Duration::from_millis(500));
    }
    Ok(())
}

pub(super) fn start(app: AppHandle) -> std::io::Result<()> {
    thread::Builder::new()
        .name("duma-updater".into())
        .spawn(move || {
            loop {
                if let Err(error) = check(&app) {
                    app.state::<Engine>()
                        .log_event("update_failed", json!({ "error": error.to_string() }));
                }
                thread::sleep(CHECK_INTERVAL);
            }
        })?;
    Ok(())
}

fn check(app: &AppHandle) -> tauri_plugin_updater::Result<()> {
    let engine = app.state::<Engine>();
    engine.log_event("update_checking", json!({}));
    let builder = app.updater_builder().timeout(REQUEST_TIMEOUT);
    // Windows exits inside install(). Recheck after extraction, preserving Tauri's cleanup.
    #[cfg(windows)]
    let builder = {
        let app = app.clone();
        builder.on_before_exit(move || {
            let engine = app.state::<Engine>();
            // Returning from this callback launches the installer, even after an error.
            while let Err(error) = wait_for_idle(&engine) {
                engine.log_event("update_failed", json!({ "error": error.to_string() }));
                thread::sleep(CHECK_INTERVAL);
            }
            engine.log_event("update_handoff", json!({}));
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
    wait_for_idle(&engine)?;
    engine.log_event("update_installing", version.clone());
    update.install(bytes)?;
    engine.log_event("update_installed", version);
    wait_for_idle(&engine)?;
    app.restart()
}
