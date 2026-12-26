//! Tauri shell: tray, overlay, main window and the commands the UI calls. All real work is in `duma-core`.

mod overlay;
mod update;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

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
fn get_settings(engine: State<'_, Engine>) -> CommandResult<Settings> {
    engine.settings().map_err(err)
}

#[tauri::command]
#[expect(clippy::needless_pass_by_value, reason = "Tauri takes State by value")]
fn save_settings(
    app: AppHandle,
    engine: State<'_, Engine>,
    settings: Settings,
) -> CommandResult<()> {
    let visible = settings.show_menu_bar_icon;
    engine.set_settings(settings).map_err(err)?;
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
async fn recent_history(
    engine: State<'_, Engine>,
    limit: usize,
) -> CommandResult<Vec<history::HistoryItem>> {
    engine.flush_log();
    history::list(&Paths::for_channel(Channel::current()), limit).map_err(err)
}

#[tauri::command]
async fn set_version(
    engine: State<'_, Engine>,
    id: uuid::Uuid,
    version: history::Version,
) -> CommandResult<()> {
    history::set_version(&Paths::for_channel(Channel::current()), id, version).map_err(err)?;
    engine.log_event(
        "history_version",
        serde_json::json!({"source_run_id": id, "version": version}),
    );
    Ok(())
}

#[tauri::command]
async fn save_feedback(
    window: tauri::WebviewWindow,
    engine: State<'_, Engine>,
    id: uuid::Uuid,
    feedback: history::Feedback,
) -> CommandResult<()> {
    history::save_feedback(&Paths::for_channel(Channel::current()), id, &feedback)
        .inspect_err(|error| {
            engine.log_event(
                "feedback_save_failed",
                serde_json::json!({
                    "source_run_id": id, "error": error.to_string()
                }),
            );
        })
        .map_err(err)?;
    let other = if window.label() == "overlay" {
        "main"
    } else {
        "overlay"
    };
    let _ = window.emit_to(
        other,
        "duma://feedback-saved",
        serde_json::json!({ "id":id, "feedback":feedback }),
    );
    Ok(())
}

#[tauri::command]
async fn attach_feedback(request: tauri::ipc::Request<'_>) -> CommandResult<uuid::Uuid> {
    let header = |name: &str| {
        request
            .headers()
            .get(name)
            .and_then(|h| h.to_str().ok())
            .ok_or_else(|| format!("Missing {name}"))
    };
    let id = uuid::Uuid::parse_str(header("x-run-id")?).map_err(err)?;
    let name = percent_encoding::percent_decode_str(header("x-file-name")?)
        .decode_utf8()
        .map_err(err)?;
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("Expected file bytes".into());
    };
    history::attach(&Paths::for_channel(Channel::current()), id, &name, bytes).map_err(err)
}

#[tauri::command]
async fn open_attachment(
    app: AppHandle,
    id: uuid::Uuid,
    attachment_id: uuid::Uuid,
) -> CommandResult<()> {
    let dir = history::attachment_dir(&Paths::for_channel(Channel::current()), id, attachment_id);
    let file = std::fs::read_dir(dir)
        .map_err(err)?
        .next()
        .ok_or("Missing file")?
        .map_err(err)?;
    app.opener().reveal_item_in_dir(file.path()).map_err(err)
}

static MAIN_PENDING: AtomicBool = AtomicBool::new(false);
static OVERLAY_PENDING: AtomicBool = AtomicBool::new(false);
/// The main window still holds notes that failed to save and have no open editor.
static MAIN_DRAFTS: AtomicBool = AtomicBool::new(false);

fn pending_for(label: &str) -> &'static AtomicBool {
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
fn feedback_pending(window: tauri::WebviewWindow, pending: bool) {
    pending_for(window.label()).store(pending, Ordering::SeqCst);
}

#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    clippy::fn_params_excessive_bools,
    reason = "Tauri injects the calling window"
)]
fn feedback_drafts(window: tauri::WebviewWindow, held: bool) {
    if window.label() == "main" {
        MAIN_DRAFTS.store(held, Ordering::SeqCst);
    }
}

fn pending_feedback() -> Option<&'static str> {
    ["overlay", "main"]
        .into_iter()
        .find(|label| pending_for(label).load(Ordering::SeqCst))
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
    engine: State<'_, Engine>,
) -> CommandResult<std::collections::HashMap<String, String>> {
    engine
        .missing_spell_inputs(&Paths::for_channel(Channel::current()))
        .await
        .map_err(err)
}

#[tauri::command]
#[expect(clippy::needless_pass_by_value, reason = "Tauri takes State by value")]
fn copy_result(
    engine: State<'_, Engine>,
    id: uuid::Uuid,
    side: &str,
    text: &str,
) -> CommandResult<()> {
    if !matches!(side, "original" | "final") {
        return Err("Invalid copy choice".into());
    }
    let result = duma_core::platform::set_clipboard_text(text);
    engine.log_event(
        "history_copy",
        serde_json::json!({
            "source_run_id": id, "side": side, "success": result.is_ok()
        }),
    );
    result.map_err(err)
}

#[tauri::command]
async fn retry_recording(
    engine: State<'_, Engine>,
    id: uuid::Uuid,
    mode: duma_core::engine::RetryMode,
) -> CommandResult<uuid::Uuid> {
    engine.retry_recording(id, mode).await.map_err(err)
}

#[tauri::command]
async fn recording_audio(id: String) -> CommandResult<tauri::ipc::Response> {
    history::audio(&Paths::for_channel(Channel::current()), &id)
        .map(tauri::ipc::Response::new)
        .map_err(err)
}

#[tauri::command]
async fn sign_in(app: AppHandle, engine: State<'_, Engine>) -> CommandResult<()> {
    engine
        .sign_in(
            |url| app.opener().open_url(url, None::<&str>).map_err(Into::into),
            || show_main(&app),
        )
        .await
        .map_err(err)
}

#[tauri::command]
async fn sign_out(engine: State<'_, Engine>) -> CommandResult<()> {
    engine.sign_out().await.map_err(err)
}

#[tauri::command]
#[expect(clippy::needless_pass_by_value, reason = "Tauri takes State by value")]
fn set_shortcut_mode(engine: State<'_, Engine>, mode: ShortcutMode) -> CommandResult<()> {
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

fn open_page(app: &AppHandle, page: &'static str) {
    // Keep the window that is opening, or was only just closed.
    MAIN_OPENED.fetch_add(1, Ordering::SeqCst);
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.emit("duma://page", page);
        reveal(&window);
        return;
    }
    // Creating a webview inside an event handler deadlocks on Windows.
    let app = app.clone();
    if let Err(error) = std::thread::Builder::new().spawn(move || {
        match create_main(&app, page) {
            Ok(window) => reveal(&window),
            // A second click can arrive while the first is still creating it.
            Err(tauri::Error::WebviewLabelAlreadyExists(_)) => {}
            Err(error) => log::error!("creating the main window: {error}"),
        }
    }) {
        log::error!("opening the main window: {error}");
    }
}

fn reveal(window: &tauri::WebviewWindow) {
    #[cfg(target_os = "macos")]
    let _ = window.app_handle().show();
    let _ = window.show();
    let _ = window.unminimize();
    let _ = window.set_focus();
}

/// Bumped on every open. A delayed unload only runs if the window stayed closed.
static MAIN_OPENED: AtomicU64 = AtomicU64::new(0);
/// Reopening within a minute is instant, and saves started by closing have time to finish.
const UNLOAD_AFTER: Duration = Duration::from_mins(1);

fn create_main(app: &AppHandle, page: &str) -> tauri::Result<tauri::WebviewWindow> {
    let mut config = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == "main")
        .cloned()
        .ok_or(tauri::Error::WindowNotFound)?;
    // The new page isn't listening yet, so the address says where to start.
    config.url = tauri::WebviewUrl::App(format!("index.html#{page}").into());
    tauri::WebviewWindowBuilder::from_config(app, &config)?
        .title(Channel::current().display_name())
        .build()
}

/// A closed window costs about as much memory as an open one, so drop it once nothing needs it.
fn unload_main_later(app: &AppHandle) {
    let opened = MAIN_OPENED.load(Ordering::SeqCst);
    let app = app.clone();
    if let Err(error) = std::thread::Builder::new().spawn(move || {
        loop {
            std::thread::sleep(UNLOAD_AFTER);
            if MAIN_OPENED.load(Ordering::SeqCst) != opened {
                return;
            }
            let unsaved = MAIN_PENDING.load(Ordering::SeqCst) || MAIN_DRAFTS.load(Ordering::SeqCst);
            if !unsaved {
                break;
            }
        }
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.destroy();
        }
    }) {
        log::error!("scheduling the main window unload: {error}");
    }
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
    if let Err(error) = overlay::create(&handle) {
        if startup == Startup::Smoke {
            return Err(format!("creating overlay: {error}").into());
        }
        log::error!("creating the overlay failed: {error}");
    }
    let ui_handle = handle.clone();
    let ui: UiSink = Arc::new(move |event: UiEvent| {
        if startup == Startup::Normal {
            if matches!(event, UiEvent::ShowSettings) {
                open_page(&ui_handle, "settings");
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
    if show_tray {
        build_tray(&handle).map_err(|error| format!("creating tray: {error}"))?;
    }
    if startup == Startup::Smoke {
        create_main(&handle, "").map_err(|error| format!("creating main window: {error}"))?;
        return Ok(());
    }
    let interactive =
        cfg!(target_os = "macos") && !std::env::args_os().any(|arg| arg == "--background");
    if interactive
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
        if pending_for(window.label()).load(Ordering::SeqCst) {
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
        unload_main_later(window.app_handle());
    }
}

/// Starts the desktop app or checks its startup path and exits.
pub fn run() -> tauri::Result<()> {
    let startup = if std::env::args_os().any(|arg| arg == "--startup-smoke") {
        Startup::Smoke
    } else {
        Startup::Normal
    };
    let mut context = tauri::generate_context!();
    // Set the identity before Tauri creates webview profiles or initializes plugins.
    let config = context.config_mut();
    config.identifier = Channel::current().identifier(&config.identifier);
    let mut builder = tauri::Builder::default();
    // Forwarding to an existing instance would exit successfully without running setup.
    if startup == Startup::Normal {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            if !args.iter().any(|arg| arg == "--background") {
                show_main(app);
            }
        }));
        if Channel::current() == Channel::Prod {
            let login = tauri_plugin_autostart::Builder::new();
            #[cfg(target_os = "macos")]
            let login = login.arg("--background");
            builder = builder.plugin(login.build());
        }
    }
    #[cfg(target_os = "macos")]
    let builder = builder.plugin(tauri_nspanel::init());

    builder
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_opener::init())
        .setup(move |app| {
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
        })
        .on_window_event(window_event)
        .invoke_handler(tauri::generate_handler![
            status,
            get_settings,
            save_settings,
            recent_history,
            set_version,
            save_feedback,
            attach_feedback,
            open_attachment,
            feedback_pending,
            feedback_drafts,
            overlay::feedback_editor,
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
        ])
        .build(context)?
        .run(|app, event| {
            if let tauri::RunEvent::ExitRequested { ref api, .. } = event
                && finish_feedback(app)
            {
                api.prevent_exit();
            }
            #[cfg(target_os = "macos")]
            match event {
                tauri::RunEvent::Reopen { .. } => show_main(app),
                tauri::RunEvent::Exit => duma_core::platform::globe::release(),
                _ => {}
            }
        });
    Ok(())
}
