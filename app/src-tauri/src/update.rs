//! Check approved stable packages in the background. Reserve the engine only for installation.

use std::thread;
use std::time::{Duration, Instant};

use duma_core::engine::Engine;
use serde_json::{Value, json};
use tauri::{AppHandle, Manager, async_runtime};
use tauri_plugin_opener::OpenerExt;
use tauri_plugin_updater::{Error, UpdaterExt};

const CHECK_INTERVAL: Duration = Duration::from_hours(4);
const QUIET_PERIOD: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_mins(5);
const RELEASES: &str = "https://github.com/ElliotDrel/duma/releases";

fn release_notes_url() -> String {
    format!("{RELEASES}/tag/v{}", duma_core::APP_VERSION)
}

#[tauri::command]
pub(super) async fn release_notes(app: AppHandle) -> Result<(), String> {
    app.opener()
        .open_url(release_notes_url(), None::<&str>)
        .map_err(super::err)
}

pub(super) fn start(app: AppHandle) -> std::io::Result<()> {
    thread::Builder::new()
        .name("duma-updater".into())
        .spawn(move || {
            loop {
                let next_check = Instant::now() + CHECK_INTERVAL;
                if let Err(failure) = check(&app, next_check) {
                    let recover = failure.get("previous_app").is_some();
                    app.state::<Engine>().log_event("update_failed", failure);
                    if recover {
                        // The old bundle is no longer at its install path. Keep
                        // this process usable and leave the backup for recovery.
                        break;
                    }
                }
                thread::sleep(next_check.saturating_duration_since(Instant::now()));
            }
        })?;
    Ok(())
}

// Never record HTTP URLs, tokenized redirects, signatures or manifest bodies.
fn failure(stage: &str, error: &Error) -> Value {
    let reason = match error {
        Error::ReleaseNotFound => "feed_unavailable",
        Error::TargetNotFound(_) | Error::TargetsNotFound(_) => "missing_package",
        Error::Reqwest(e) if e.is_timeout() => "timeout",
        Error::Reqwest(e) if e.is_decode() => "invalid_response",
        Error::Reqwest(_) | Error::Network(_) => "network",
        Error::Serialization(_) | Error::Semver(_) | Error::UrlParse(_) => "invalid_manifest",
        Error::InvalidUpdaterFormat | Error::BinaryNotFoundInArchive => "invalid_package",
        #[cfg(windows)]
        Error::Extract(_) => "archive_extract",
        Error::TempDirNotFound | Error::TempDirNotOnSameMountPoint => "staging_directory",
        Error::FailedToDetermineExtractPath => "install_path",
        Error::AuthenticationFailed => "authorization",
        Error::Io(e) => match e.kind() {
            std::io::ErrorKind::StorageFull => "storage_full",
            std::io::ErrorKind::PermissionDenied => "permission_denied",
            std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::InvalidData => "invalid_data",
            std::io::ErrorKind::Interrupted => "interrupted",
            _ => "io",
        },
        Error::Base64(_) | Error::Minisign(_) | Error::SignatureUtf8(_) => "invalid_signature",
        Error::SignedVersionMismatch { .. } | Error::MissingSignedVersion => "invalid_version",
        Error::PreviousAppNotRestored(path) => {
            return json!({"stage":stage,"error":"restore_failed","previous_app":path});
        }
        _ => "failed",
    };
    json!({"stage":stage, "error":reason})
}

// Tauri already parsed SemVer and rejected versions at or below the installed
// one. Only the stable tag and platform artifact from .github/release.py qualify.
fn stable_package(version: &str, url: &str) -> bool {
    let package = if cfg!(windows) {
        "Duma-windows-setup.exe"
    } else {
        "Duma.app.tar.gz"
    };
    !version.contains(['-', '+']) && url == format!("{RELEASES}/download/v{version}/{package}")
}

fn reserve_if_idle<G>(
    mut busy: impl FnMut() -> tauri::Result<bool>,
    reserve: impl FnOnce() -> Option<G>,
) -> tauri::Result<Option<G>> {
    if !busy()?
        && let Some(guard) = reserve()
        && !busy()?
    {
        return Ok(Some(guard));
    }
    Ok(None)
}

fn check(app: &AppHandle, next_check: Instant) -> Result<(), Value> {
    let engine = app.state::<Engine>();
    engine.log_event("update_checking", json!({}));
    let feed = app
        .updater_builder()
        .timeout(REQUEST_TIMEOUT)
        // Updater 2.14.1 otherwise tears down Windows before ShellExecuteW can fail.
        .on_before_exit(|| {})
        .build()
        .map_err(|e| failure("configuration", &e))?;
    let Some(mut update) =
        async_runtime::block_on(feed.check()).map_err(|e| failure("manifest", &e))?
    else {
        engine.log_event("update_none", json!({}));
        return Ok(());
    };
    if !stable_package(&update.version, update.download_url.as_str()) {
        return Err(json!({"stage":"manifest","error":"unexpected_package"}));
    }
    // The builder timeout applies only to the feed in updater 2.14.1.
    update.timeout = Some(REQUEST_TIMEOUT);
    let version = json!({ "version": update.version });
    engine.log_event("update_downloading", version.clone());
    let bytes = async_runtime::block_on(update.download(|_, _| {}, || {}))
        .map_err(|e| failure("download", &e))?;
    engine.log_event("update_downloaded", version.clone());
    let main = app
        .get_webview_window("main")
        .ok_or_else(|| json!({"stage":"idle","error":"no_window"}))?;
    let overlay = app.get_webview_window("overlay");
    // Visible or minimized windows can regain focus without a tray callback.
    // Hidden windows can reopen only through show_if_running.
    let busy = || {
        if main.is_visible()?
            || main.is_minimized()?
            || super::overlay::reviewing()
            || super::unsaved_feedback()
        {
            return Ok(true);
        }
        overlay
            .as_ref()
            .map_or(Ok(false), tauri::WebviewWindow::is_visible)
    };
    let _restart = loop {
        if Instant::now() >= next_check {
            return Ok(());
        }
        let reservation = reserve_if_idle(busy, || engine.try_reserve_restart(QUIET_PERIOD))
            .map_err(|_| json!({"stage":"idle","error":"window_state"}))?;
        if let Some(guard) = reservation {
            break guard;
        }
        thread::sleep(Duration::from_secs(1));
    };
    engine.log_event("update_installing", version.clone());
    engine.flush_log();
    update.install(bytes).map_err(|e| failure("install", &e))?;
    engine.log_event("update_installed", version);
    engine.flush_log();
    app.restart()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_check_yields_even_to_edits_started_during_reservation() {
        let lock = std::sync::RwLock::new(());
        for (before, after) in [(true, false), (false, true), (false, false)] {
            let mut checks = [before, after].into_iter();
            let guard =
                reserve_if_idle(|| Ok(checks.next().unwrap()), || lock.try_write().ok()).unwrap();
            assert_eq!(guard.is_some(), !before && !after);
            assert_eq!(
                lock.try_read().is_err(),
                guard.is_some(),
                "reopen during install"
            );
            drop(guard);
            assert!(
                lock.try_read().is_ok(),
                "deferred or failed install releases engine"
            );
        }
        assert_eq!(reserve_if_idle(|| Ok(false), || None::<()>).unwrap(), None);
    }

    #[test]
    fn release_notes_target_the_running_app_tag() {
        assert_eq!(
            release_notes_url(),
            concat!(
                "https://github.com/ElliotDrel/duma/releases/tag/v",
                env!("CARGO_PKG_VERSION")
            )
        );
    }

    #[test]
    fn accepts_only_the_matching_stable_release_asset() {
        let package = if cfg!(windows) {
            "Duma-windows-setup.exe"
        } else {
            "Duma.app.tar.gz"
        };
        let url = |v: &str| format!("{RELEASES}/download/v{v}/{package}");
        assert!(stable_package("1.2.3", &url("1.2.3")));
        assert!(!stable_package("1.2.3", &url("1.2.2")));
        assert!(!stable_package("1.2.3", "https://example.invalid/app"));
        for version in ["1.2.3-beta.1", "1.2.3+private"] {
            assert!(!stable_package(version, &url(version)), "{version}");
        }
    }

    #[test]
    fn failures_identify_the_stage_without_logging_network_or_signature_contents() {
        for (error, reason) in [
            (Error::Network("secret".into()), "network"),
            (Error::ReleaseNotFound, "feed_unavailable"),
            (Error::SignatureUtf8("secret".into()), "invalid_signature"),
            (Error::MissingSignedVersion, "invalid_version"),
        ] {
            assert_eq!(
                failure("manifest", &error),
                json!({"stage":"manifest","error":reason})
            );
        }
        for (error, reason) in [
            (Error::InvalidUpdaterFormat, "invalid_package"),
            (Error::BinaryNotFoundInArchive, "invalid_package"),
            (Error::TempDirNotOnSameMountPoint, "staging_directory"),
            (Error::FailedToDetermineExtractPath, "install_path"),
            (
                Error::Io(std::io::ErrorKind::StorageFull.into()),
                "storage_full",
            ),
            (Error::Io(std::io::Error::other("secret")), "io"),
        ] {
            assert_eq!(
                failure("install", &error),
                json!({"stage":"install","error":reason})
            );
        }
        let error = Error::PreviousAppNotRestored("backup".into());
        assert_eq!(failure("install", &error)["previous_app"], "backup");
    }
}
