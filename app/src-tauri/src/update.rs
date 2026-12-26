//! One background worker checks for signed releases and waits for a break in dictation.

use std::thread;
use std::time::{Duration, Instant};

use duma_core::engine::Engine;
use serde_json::json;
use tauri::{AppHandle, Manager, async_runtime};
use tauri_plugin_updater::UpdaterExt;

const CHECK_INTERVAL: Duration = Duration::from_hours(4);
const QUIET_PERIOD: Duration = Duration::from_secs(10);
// A stalled download must not prevent future checks.
const REQUEST_TIMEOUT: Duration = Duration::from_mins(5);

pub(super) fn start(app: AppHandle) -> std::io::Result<()> {
    thread::Builder::new()
        .name("duma-updater".into())
        .spawn(move || {
            loop {
                let next_check = Instant::now() + CHECK_INTERVAL;
                if let Err(error) = check(&app, next_check) {
                    app.state::<Engine>()
                        .log_event("update_failed", json!({ "error": error.to_string() }));
                }
                thread::sleep(next_check.saturating_duration_since(Instant::now()));
            }
        })?;
    Ok(())
}

fn check(app: &AppHandle, next_check: Instant) -> Result<(), Box<dyn std::error::Error>> {
    let engine = app.state::<Engine>();
    engine.log_event("update_checking", json!({}));
    // Updater 2.14.1 runs the default Windows cleanup *before* ShellExecuteW can fail.
    // Keep the tray and windows intact on failure. On success the plugin exits directly,
    // so Windows may briefly show a stale tray icon.
    let builder = app
        .updater_builder()
        .timeout(REQUEST_TIMEOUT)
        .on_before_exit(|| {});
    let Some(update) = async_runtime::block_on(builder.build()?.check())? else {
        engine.log_event("update_none", json!({}));
        return Ok(());
    };
    let version = json!({ "version": update.version });
    engine.log_event("update_downloading", version.clone());
    let bytes = async_runtime::block_on(update.download(|_, _| {}, || {}))?;
    engine.log_event("update_downloaded", version.clone());
    // The window only exists while it's in use.
    let editing = || {
        app.get_webview_window("main")
            .map_or(Ok(false), |main| main.is_focused())
    };
    let _restart = loop {
        // Recheck the release if Duma has stayed busy for the entire interval.
        if Instant::now() >= next_check {
            return Ok(());
        }
        // Some edits are only saved on blur. The engine also protects work outside the window.
        if super::pending_feedback().is_none()
            && !editing()?
            && let Some(reservation) = engine.try_reserve_restart(QUIET_PERIOD)
            && !editing()?
        {
            break reservation;
        }
        thread::sleep(Duration::from_secs(1));
    };
    engine.log_event("update_installing", version.clone());
    engine.flush_log();
    update.install(bytes)?;
    engine.log_event("update_installed", version);
    engine.flush_log();
    app.restart()
}
