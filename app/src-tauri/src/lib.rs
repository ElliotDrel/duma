//! Tauri shell: tray, overlay, main window and the commands the UI calls. All real work is in `duma-core`.

mod overlay;
mod update;

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use duma_core::dictionary::{Change, Dictionary};
use duma_core::engine::{Engine, ShortcutMode, Startup, Status, UiEvent, UiSink};
use duma_core::history;
use duma_core::paths::{Channel, Paths};
use duma_core::platform::audio::{self, InputDevice};
use duma_core::settings::Settings;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_opener::OpenerExt;

type CommandResult<T> = Result<T, String>;

fn err(error: impl std::fmt::Display) -> String {
    error.to_string()
}

#[tauri::command]
#[expect(clippy::needless_pass_by_value, reason = "Tauri takes State by value")]
fn status(engine: State<'_, Engine>) -> CommandResult<Status> {
    engine.status().map_err(err)
}

#[tauri::command]
#[expect(clippy::needless_pass_by_value, reason = "Tauri takes State by value")]
fn cancel_active(epoch: uuid::Uuid, engine: State<'_, Engine>) -> CommandResult<()> {
    engine.scoped(epoch).cancel_active().map_err(err)
}

#[tauri::command]
#[expect(clippy::needless_pass_by_value, reason = "Tauri takes State by value")]
fn get_settings(epoch: uuid::Uuid, engine: State<'_, Engine>) -> CommandResult<Settings> {
    let engine = engine.scoped(epoch);
    engine.settings().map_err(err)
}

#[tauri::command]
#[expect(clippy::needless_pass_by_value, reason = "Tauri takes State by value")]
fn save_settings(
    app: AppHandle,
    epoch: uuid::Uuid,
    engine: State<'_, Engine>,
    settings: Settings,
    math_changes: [bool; 2],
) -> CommandResult<()> {
    let engine = engine.scoped(epoch);
    let visible = settings.show_menu_bar_icon;
    engine.edit_settings(settings, math_changes).map_err(err)?;
    if cfg!(target_os = "macos") {
        if let Some(tray) = app.tray_by_id("duma") {
            tray.set_visible(visible).map_err(err)?;
        } else if visible {
            build_tray(&app).map_err(err)?;
        }
    }
    Ok(())
}

#[tauri::command]
async fn reveal_folder(
    app: AppHandle,
    engine: State<'_, Engine>,
    epoch: uuid::Uuid,
    folder: String,
) -> CommandResult<()> {
    let status = engine.scoped(epoch).status().map_err(err)?;
    app.opener()
        .reveal_item_in_dir(match folder.as_str() {
            "logs" => status.logs_dir,
            "data" => status.data_dir,
            _ => return Err("Unknown folder".into()),
        })
        .map_err(err)
}

#[tauri::command]
async fn request_sync(epoch: uuid::Uuid, engine: State<'_, Engine>) -> CommandResult<()> {
    engine.scoped(epoch).request_sync();
    Ok(())
}

#[tauri::command]
async fn dictionary(
    epoch: uuid::Uuid,
    engine: State<'_, Engine>,
    revision: Option<u64>,
    change: Option<Change>,
) -> CommandResult<Dictionary> {
    let engine = engine.scoped(epoch);
    let changed = change.is_some();
    let book = engine
        .with_profile(|paths| match (revision, change) {
            (Some(revision), Some(change)) => Dictionary::change(&paths.root, revision, change),
            (None, None) => Dictionary::load(&paths.root),
            _ => Err(std::io::Error::other("Reload your dictionary.").into()),
        })
        .map_err(err)?;
    if changed {
        engine.request_sync();
    }
    Ok(book)
}

#[tauri::command]
async fn recent_history(
    epoch: uuid::Uuid,
    engine: State<'_, Engine>,
    limit: usize,
) -> CommandResult<Vec<history::HistoryItem>> {
    let engine = engine.scoped(epoch);
    engine.flush_log();
    engine.request_history(limit);
    engine
        .with_profile(|paths| history::list(paths, limit).map_err(Into::into))
        .map_err(err)
}

#[tauri::command]
async fn feedback_result(
    epoch: uuid::Uuid,
    engine: State<'_, Engine>,
    id: uuid::Uuid,
) -> CommandResult<history::HistoryItem> {
    let engine = engine.scoped(epoch);
    engine.flush_log();
    engine
        .with_profile(|paths| history::require_run(paths, id).map_err(Into::into))
        .map_err(err)
}

#[tauri::command]
async fn set_version(
    epoch: uuid::Uuid,
    engine: State<'_, Engine>,
    id: uuid::Uuid,
    version: history::Version,
) -> CommandResult<()> {
    let engine = engine.scoped(epoch);
    engine
        .with_profile(|paths| history::set_version(paths, id, version).map_err(Into::into))
        .map_err(err)?;
    engine.log_event(
        "history_version",
        serde_json::json!({"source_run_id": id, "version": version}),
    );
    engine.request_sync();
    Ok(())
}

// Both windows can back up, discard or attach to the same run.
static FEEDBACK_WRITES: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[tauri::command]
async fn save_feedback(
    window: tauri::WebviewWindow,
    epoch: uuid::Uuid,
    engine: State<'_, Engine>,
    id: uuid::Uuid,
    feedback: history::Feedback,
    purpose: String,
    expected: Option<history::Feedback>,
) -> CommandResult<Option<history::Feedback>> {
    let engine = engine.scoped(epoch);
    engine.flush_log();
    let _writer = FEEDBACK_WRITES
        .lock()
        .map_err(|_| "Feedback unavailable".to_owned())?;
    if purpose == "discard" {
        let committed = engine
            .with_profile(|paths| {
                history::discard_draft(paths, id, expected.as_ref()).map_err(Into::into)
            })
            .map_err(err)?;
        let other = if window.label() == "overlay" {
            "main"
        } else {
            "overlay"
        };
        let _ = window.emit_to(
            other,
            "duma://draft-discarded",
            serde_json::json!({"epoch":epoch,"id":id,"feedback":committed}),
        );
        return Ok(None);
    }
    if purpose == "draft" {
        return engine
            .with_profile(|paths| {
                history::backup_feedback(paths, id, &feedback).map_err(Into::into)
            })
            .map(|()| None)
            .map_err(err);
    }
    if !matches!(purpose.as_str(), "rating" | "submit") {
        return Err("Unknown feedback action".into());
    }
    let feedback = engine
        .with_profile(|paths| {
            history::submit_feedback(
                paths,
                id,
                &feedback,
                if purpose == "rating" {
                    history::Submission::Rating
                } else {
                    history::Submission::Note
                },
                expected.as_ref(),
            )
            .map_err(Into::into)
        })
        .inspect_err(|error| {
            engine.log_event(
                "feedback_save_failed",
                serde_json::json!({
                    "source_run_id": id, "error": error.to_string()
                }),
            );
        })
        .map_err(err)?;
    let feedback = match feedback {
        history::FeedbackSave::Saved(feedback) => feedback,
        history::FeedbackSave::ConfirmReplacement(previous) => return Ok(Some(previous)),
    };
    engine.request_sync();
    let other = if window.label() == "overlay" {
        "main"
    } else {
        "overlay"
    };
    let _ = window.emit_to(
        other,
        "duma://feedback-saved",
        serde_json::json!({ "epoch":epoch, "id":id, "feedback":feedback, "purpose":purpose }),
    );
    Ok(None)
}

#[tauri::command]
async fn attach_feedback(
    engine: State<'_, Engine>,
    request: tauri::ipc::Request<'_>,
) -> CommandResult<uuid::Uuid> {
    let header = |name: &str| {
        request
            .headers()
            .get(name)
            .and_then(|h| h.to_str().ok())
            .ok_or_else(|| format!("Missing {name}"))
    };
    let id = uuid::Uuid::parse_str(header("x-run-id")?).map_err(err)?;
    let version = match header("x-feedback-version")? {
        "final" => None,
        mask => Some(mask.parse::<usize>().map_err(err)?),
    };
    let name = percent_encoding::percent_decode_str(header("x-file-name")?)
        .decode_utf8()
        .map_err(err)?;
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("Expected file bytes".into());
    };
    let engine = engine.scoped(uuid::Uuid::parse_str(header("x-epoch")?).map_err(err)?);
    engine.flush_log();
    let _writer = FEEDBACK_WRITES
        .lock()
        .map_err(|_| "Feedback unavailable".to_owned())?;
    engine
        .with_profile(|paths| history::attach(paths, id, version, &name, bytes).map_err(Into::into))
        .map_err(err)
}

#[tauri::command]
async fn open_attachment(
    epoch: uuid::Uuid,
    engine: State<'_, Engine>,
    app: AppHandle,
    id: uuid::Uuid,
    attachment_id: uuid::Uuid,
) -> CommandResult<()> {
    let engine = engine.scoped(epoch);
    engine
        .with_profile(|paths| {
            history::require_run(paths, id)?;
            let file = history::attachment(paths, id, attachment_id)?;
            app.opener().reveal_item_in_dir(file).map_err(Into::into)
        })
        .map_err(err)
}

const SAVED: u8 = 0;
const EDITING: u8 = 1;
const HIDDEN_DRAFT: u8 = 2;
static MAIN_PENDING: AtomicU8 = AtomicU8::new(SAVED);
static OVERLAY_PENDING: AtomicU8 = AtomicU8::new(SAVED);

fn pending_for(label: &str) -> &'static AtomicU8 {
    if label == "overlay" {
        &OVERLAY_PENDING
    } else {
        &MAIN_PENDING
    }
}

#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    clippy::fn_params_excessive_bools,
    reason = "Tauri injects the calling window"
)]
fn feedback_pending(
    epoch: uuid::Uuid,
    engine: State<'_, Engine>,
    window: tauri::WebviewWindow,
    pending: bool,
    orphaned: bool,
) {
    let engine = engine.scoped(epoch);
    let _ = engine.with_profile(|_| {
        let state = if pending {
            EDITING
        } else if orphaned {
            HIDDEN_DRAFT
        } else {
            SAVED
        };
        pending_for(window.label()).store(state, Ordering::SeqCst);
        Ok(())
    });
}

fn pending_feedback() -> Option<&'static str> {
    ["overlay", "main"]
        .into_iter()
        .find(|label| pending_for(label).load(Ordering::SeqCst) == EDITING)
}

// Only an editor still on screen can handle a manual Quit prompt. Failed
// saves in hidden History rows also block unattended restarts.
fn unsaved_feedback() -> bool {
    [&MAIN_PENDING, &OVERLAY_PENDING]
        .iter()
        .any(|state| state.load(Ordering::SeqCst) != SAVED)
}

// A new document has a new JS draft registry. Hiding a window or unmounting
// a History row does not reload the document, so those drafts still count.
fn clear_feedback_session(label: &str) {
    pending_for(label).store(SAVED, Ordering::SeqCst);
}

#[test]
fn hidden_drafts_block_an_update_without_prompting_an_unmounted_editor() {
    for label in ["main", "overlay"] {
        let draft = pending_for(label);
        draft.store(EDITING, Ordering::SeqCst);
        assert_eq!(pending_feedback(), Some(label));
        assert!(unsaved_feedback(), "visible draft");
        draft.store(HIDDEN_DRAFT, Ordering::SeqCst);
        assert_eq!(pending_feedback(), None);
        assert!(unsaved_feedback(), "hidden draft");
        draft.store(SAVED, Ordering::SeqCst);
        assert!(!unsaved_feedback(), "saved");
    }
    MAIN_PENDING.store(HIDDEN_DRAFT, Ordering::SeqCst);
    OVERLAY_PENDING.store(EDITING, Ordering::SeqCst);
    clear_feedback_session("main");
    assert_eq!(pending_feedback(), Some("overlay"));
    clear_feedback_session("overlay");
    assert!(!unsaved_feedback(), "both documents reloaded");
}

fn prompt_feedback(app: &AppHandle, label: &str) {
    // A hidden or minimized editor must not make Quit look unresponsive.
    if label == "main" {
        show_main(app);
    } else {
        overlay::show_editor(app);
    }
    let _ = app.emit_to(label, "duma://finish-feedback", ());
}

fn finish_feedback(app: &AppHandle) -> bool {
    if let Some(label) = pending_feedback() {
        prompt_feedback(app, label);
        return true;
    }
    false
}

#[tauri::command]
async fn missing_spell_inputs(
    epoch: uuid::Uuid,
    engine: State<'_, Engine>,
    ids: Vec<uuid::Uuid>,
) -> CommandResult<std::collections::HashMap<String, String>> {
    let engine = engine.scoped(epoch);
    engine.missing_spell_inputs(ids).await.map_err(err)
}

#[tauri::command]
#[expect(clippy::needless_pass_by_value, reason = "Tauri takes State by value")]
fn copy_result(
    epoch: uuid::Uuid,
    engine: State<'_, Engine>,
    id: uuid::Uuid,
    side: &str,
    text: &str,
) -> CommandResult<()> {
    let engine = engine.scoped(epoch);
    let result = engine.with_profile(|paths| {
        let item = history::require_run(paths, id)?;
        let valid = match side {
            "final" => item.text == text,
            "version" => item.can_copy_version(text),
            "original" => {
                item.original.as_deref() == Some(text)
                    || (item.action == "spell_check" && item.original.is_none())
            }
            _ => false,
        };
        if !valid {
            return Err(std::io::Error::other("Invalid copy choice").into());
        }
        duma_core::platform::set_clipboard_text(text)
    });
    engine.log_event(
        "history_copy",
        serde_json::json!({
            "source_run_id": id, "side": side, "success": result.is_ok()
        }),
    );
    engine.request_sync();
    result.map_err(err)
}

#[tauri::command]
async fn retry_recording(
    epoch: uuid::Uuid,
    engine: State<'_, Engine>,
    id: uuid::Uuid,
    mode: duma_core::engine::RetryMode,
) -> CommandResult<uuid::Uuid> {
    let engine = engine.scoped(epoch);
    engine.retry_recording(id, mode).await.map_err(err)
}

#[tauri::command]
async fn recording_audio(
    epoch: uuid::Uuid,
    engine: State<'_, Engine>,
    id: String,
) -> CommandResult<tauri::ipc::Response> {
    let engine = engine.scoped(epoch);
    engine
        .with_profile(|paths| {
            history::audio(paths, &id)
                .map(tauri::ipc::Response::new)
                .map_err(Into::into)
        })
        .map_err(err)
}

#[tauri::command]
async fn sign_in(
    app: AppHandle,
    epoch: uuid::Uuid,
    engine: State<'_, Engine>,
) -> CommandResult<()> {
    let engine = engine.scoped(epoch);
    engine
        .sign_in(
            |url| app.opener().open_url(url, None::<&str>).map_err(Into::into),
            || show_main(&app),
        )
        .await
        .map_err(err)
}

#[tauri::command]
async fn sign_out(epoch: uuid::Uuid, engine: State<'_, Engine>) -> CommandResult<()> {
    let engine = engine.scoped(epoch);
    engine.sign_out().await.map_err(err)
}

#[tauri::command]
#[expect(clippy::needless_pass_by_value, reason = "Tauri takes State by value")]
fn set_shortcut_mode(
    epoch: uuid::Uuid,
    engine: State<'_, Engine>,
    mode: ShortcutMode,
) -> CommandResult<()> {
    let engine = engine.scoped(epoch);
    engine.set_shortcut_mode(mode).map_err(err)
}

#[tauri::command]
fn request_microphone() -> CommandResult<()> {
    #[cfg(target_os = "macos")]
    if audio::permission() == "prompt" {
        audio::request_microphone();
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")
        .status();
    #[cfg(windows)]
    let result = std::process::Command::new("explorer.exe")
        .arg("ms-settings:privacy-microphone")
        .status();
    result.map(|_| ()).map_err(err)
}

#[tauri::command]
async fn input_devices() -> CommandResult<(Vec<InputDevice>, &'static str)> {
    tauri::async_runtime::spawn_blocking(|| {
        let devices = audio::input_devices().map_err(err)?;
        Ok((devices, audio::permission()))
    })
    .await
    .map_err(err)?
}

#[tauri::command]
async fn test_microphone(
    app: AppHandle,
    engine: State<'_, Engine>,
    device: Option<String>,
) -> CommandResult<InputDevice> {
    let activity = engine.settings_activity().map_err(err)?;
    tauri::async_runtime::spawn_blocking(move || {
        let _activity = activity;
        audio::test_microphone(device, move |peak| {
            let _ = app.emit_to("main", "duma-level", peak);
        })
    })
    .await
    .map_err(err)?
    .map_err(|error| {
        log::error!("testing microphone: {error:#}");
        duma_core::engine::microphone_message(&error.to_string()).to_owned()
    })
}

#[tauri::command]
fn request_accessibility() {
    duma_core::platform::request_accessibility();
}

fn show_main(app: &AppHandle) {
    open_page(app, "history");
}

// Acquire the shared guard on the UI thread, where the show actually runs.
// A queued tray click or overlay callback cannot reopen a hidden window after
// the updater takes its exclusive reservation.
fn show_if_running(app: &AppHandle, show: impl FnOnce(&AppHandle) + Send + 'static) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Some(engine) = handle.try_state::<Engine>() else {
            return;
        };
        let Ok(_activity) = engine.settings_activity() else {
            return;
        };
        show(&handle);
    });
}

fn open_page(app: &AppHandle, page: &'static str) {
    show_if_running(app, move |app| {
        let Some(window) = app.get_webview_window("main") else {
            return;
        };
        let _ = window.emit("duma://page", page);
        #[cfg(target_os = "macos")]
        let _ = app.show();
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    });
}

fn build_tray(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let open = MenuItem::with_id(app, "open", "Open Duma", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit Duma", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &quit])?;
    TrayIconBuilder::with_id("duma")
        .icon(
            app.default_window_icon()
                .cloned()
                .ok_or("missing app icon")?,
        )
        .tooltip(Channel::current().display_name())
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show_main(app),
            "quit" if !finish_feedback(app) => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

fn setup(app: &mut tauri::App, startup: Startup) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(target_os = "macos")]
    if startup == Startup::Normal && Channel::current() == Channel::Prod {
        duma_core::platform::globe::restore();
    }
    let handle = app.handle().clone();
    let ui_handle = handle.clone();
    let ui: UiSink = Arc::new(move |event: UiEvent| {
        if startup == Startup::Normal {
            if matches!(event, UiEvent::Synced) {
                let _ = ui_handle.emit_to("main", "duma://synced", ());
                return;
            }
            if matches!(event, UiEvent::AccountChanged) {
                for label in ["main", "overlay"] {
                    clear_feedback_session(label);
                }
                overlay::on_event(&ui_handle, &UiEvent::Idle);
                overlay::close(&ui_handle);
                let _ = ui_handle.emit("duma://account-changed", ());
                return;
            }
            if matches!(event, UiEvent::ShowSettings) {
                // A signed-out shortcut needs the same guided sign-in as a normal launch.
                show_main(&ui_handle);
                return;
            }
            if let UiEvent::Level { peak } = event {
                let _ = ui_handle.emit_to("overlay", "duma-level", peak);
                return;
            }
            overlay::on_event(&ui_handle, &event);
            let _ = ui_handle.emit("duma://ui", &event);
        }
    });
    let paths = Paths::for_channel(Channel::current());
    // The engine creates settings.json on first launch. Respect the OS setting thereafter.
    if startup == Startup::Normal
        && Channel::current() == Channel::Prod
        && matches!(paths.settings().try_exists(), Ok(false))
        && matches!(paths.scoped(None).settings().try_exists(), Ok(false))
        && matches!(paths.root.join("accounts").try_exists(), Ok(false))
        && let Err(error) = app.autolaunch().enable()
    {
        log::error!("enabling launch at login failed: {error}");
    }
    let engine =
        Engine::start(paths, ui, startup).map_err(|error| format!("starting engine: {error:#}"))?;
    let status = engine
        .status()
        .map_err(|error| format!("reading engine status: {error:#}"))?;
    let needs_mic = matches!(audio::permission(), "denied" | "prompt");
    let show_tray = !cfg!(target_os = "macos") || engine.settings()?.show_menu_bar_icon;
    app.manage(engine);
    if let Err(error) = overlay::create(&handle) {
        if startup == Startup::Smoke {
            return Err(format!("creating overlay: {error}").into());
        }
        log::error!("creating the overlay failed: {error}");
    }

    // The page must not invoke commands until the engine is managed.
    let main_config = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == "main")
        .ok_or("missing main window config")?;
    tauri::WebviewWindowBuilder::from_config(&handle, main_config)
        .and_then(|builder| builder.title(Channel::current().display_name()).build())
        .map_err(|error| format!("creating main window: {error}"))?;
    if show_tray {
        build_tray(&handle).map_err(|error| format!("creating tray: {error}"))?;
    }
    if startup == Startup::Smoke {
        return Ok(());
    }
    if interactive_launch(startup)
        || needs_mic
        || !status.signed_in
        || !status.accessibility_trusted
        || !status.listener_running
        || !status.shortcut_errors.is_empty()
        || status.settings_warning.is_some()
    {
        show_main(&handle);
    }
    if Channel::current() == Channel::Prod {
        // Updates are not worth refusing to launch over.
        if let Err(error) = update::start(handle) {
            log::error!("starting the updater failed: {error}");
        }
    }
    Ok(())
}

fn window_event(window: &tauri::Window, event: &WindowEvent) {
    if window.label() == "main" && matches!(event, WindowEvent::Focused(false)) {
        window.state::<Engine>().settings_blurred();
    }
    // Closing the window leaves the shortcuts active.
    if let WindowEvent::CloseRequested { api, .. } = event {
        api.prevent_close();
        if pending_for(window.label()).load(Ordering::SeqCst) == EDITING {
            prompt_feedback(window.app_handle(), window.label());
            return;
        }
        if window.label() == "overlay" {
            let _ = window.emit_to("overlay", "duma://finish-feedback", ());
            overlay::close(window.app_handle());
            return;
        }
        let _ = window.emit("duma://close", ());
        let _ = window.hide();
    }
}

fn interactive_launch(startup: Startup) -> bool {
    cfg!(target_os = "macos")
        && startup == Startup::Normal
        && !std::env::args_os().any(|arg| arg == "--background")
}

fn startup_mode(channel: Channel) -> std::io::Result<(Startup, Option<std::fs::File>)> {
    let startup = if std::env::args_os().any(|arg| arg == "--startup-smoke") {
        Startup::Smoke
    } else {
        Startup::Normal
    };
    if startup == Startup::Smoke
        && std::env::var_os("DUMA_DATA_DIR").is_none_or(|dir| dir.is_empty())
    {
        return Err(std::io::Error::other(
            "Set DUMA_DATA_DIR to a disposable folder for smoke tests.",
        ));
    }
    let instance = (channel == Channel::Dev || startup == Startup::Smoke)
        .then(Paths::lock_dev_instance)
        .transpose()?;
    Ok((startup, instance))
}

fn start_app(app: &mut tauri::App, startup: Startup) -> Result<(), Box<dyn std::error::Error>> {
    let result = setup(app, startup);
    if startup == Startup::Normal {
        return result;
    }
    // Close WebView2 controllers before the process unloads their native windows.
    #[cfg(windows)]
    for window in app.webview_windows().into_values() {
        window.as_ref().close()?;
    }
    match result {
        Ok(()) => {
            println!("Duma startup smoke passed (engine, overlay, main window)");
            app.handle().exit(0);
        }
        Err(error) => {
            eprintln!("Duma startup smoke failed: {error}");
            app.handle().exit(1);
        }
    }
    Ok(())
}

/// Starts the desktop app or checks its startup path and exits.
pub fn run() -> tauri::Result<()> {
    let channel = Channel::current();
    let (startup, _instance) = startup_mode(channel)?;
    let mut context = tauri::generate_context!();
    if channel == Channel::Dev {
        context.set_default_window_icon(Some(tauri::include_image!("icons/dev.png")));
    }
    // Set the identity before Tauri creates webview profiles or initializes plugins.
    let config = context.config_mut();
    let identity = if startup == Startup::Smoke {
        Channel::Dev
    } else {
        channel
    };
    config.identifier = identity.identifier(&config.identifier);
    let mut builder = tauri::Builder::default();
    // Forwarding to an existing instance would exit successfully without running setup.
    if startup == Startup::Normal && channel == Channel::Prod {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            if !args.iter().any(|arg| arg == "--background") {
                show_main(app);
            }
        }));
        let login = tauri_plugin_autostart::Builder::new();
        #[cfg(target_os = "macos")]
        let login = login.arg("--background");
        builder = builder.plugin(login.build());
    }
    #[cfg(target_os = "macos")]
    let builder = builder
        .activate_ignoring_other_apps(interactive_launch(startup))
        .plugin(tauri_nspanel::init());

    let app = builder
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_opener::init())
        .setup(move |app| start_app(app, startup))
        .on_page_load(|webview, payload| {
            if matches!(payload.event(), tauri::webview::PageLoadEvent::Started) {
                clear_feedback_session(webview.label());
                if webview.label() == "overlay" && overlay::reviewing() {
                    overlay::close(webview.app_handle());
                }
            }
        })
        .on_window_event(window_event)
        .invoke_handler(tauri::generate_handler![
            status,
            get_settings,
            save_settings,
            dictionary,
            request_sync,
            recent_history,
            reveal_folder,
            update::release_notes,
            set_version,
            save_feedback,
            feedback_result,
            attach_feedback,
            open_attachment,
            feedback_pending,
            overlay::feedback_editor,
            overlay::formatting_choice,
            missing_spell_inputs,
            recording_audio,
            retry_recording,
            copy_result,
            sign_in,
            sign_out,
            request_accessibility,
            input_devices,
            test_microphone,
            request_microphone,
            set_shortcut_mode,
            cancel_active,
        ])
        .build(context)?;
    // Tao activates the app before setup, so apply the smoke policy before run.
    #[cfg(target_os = "macos")]
    let mut app = app;
    #[cfg(target_os = "macos")]
    if startup == Startup::Smoke {
        app.set_activation_policy(tauri::ActivationPolicy::Accessory);
    }
    app.run(move |app, event| {
        if let tauri::RunEvent::ExitRequested { ref api, .. } = event
            && finish_feedback(app)
        {
            api.prevent_exit();
        }
        #[cfg(target_os = "macos")]
        match event {
            tauri::RunEvent::Ready if channel == Channel::Dev && startup == Startup::Normal => {
                duma_core::platform::set_dock_icon(include_bytes!("../icons/dev.png"));
            }
            tauri::RunEvent::Reopen { .. } => show_main(app),
            tauri::RunEvent::Exit => duma_core::platform::globe::release(),
            _ => {}
        }
    });
    Ok(())
}
