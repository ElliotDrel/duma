//! Tauri shell: tray, overlay, main window and the commands the UI calls. All real work is in `duma-core`.

mod overlay;
mod update;

use std::sync::Arc;

use duma_core::engine::{Engine, Status, UiEvent, UiSink};
use duma_core::paths::{Channel, Paths};
use duma_core::settings::Settings;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};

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
fn save_settings(engine: State<'_, Engine>, settings: Settings) -> CommandResult<()> {
    engine.set_settings(settings).map_err(err)
}

#[tauri::command]
#[expect(clippy::needless_pass_by_value, reason = "Tauri takes State by value")]
fn set_api_key(engine: State<'_, Engine>, key: &str) -> CommandResult<()> {
    engine.set_api_key(key).map_err(err)
}

#[tauri::command]
fn request_accessibility() {
    duma_core::platform::request_accessibility();
}

fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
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
            "quit" => app.exit(0),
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Startup {
    Normal,
    Smoke,
}

fn setup(app: &mut tauri::App, startup: Startup) -> Result<(), Box<dyn std::error::Error>> {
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
            overlay::on_event(&ui_handle, &event);
            let _ = ui_handle.emit("duma://ui", &event);
        }
    });
    let engine = Engine::start(Paths::for_channel(Channel::current()), ui)
        .map_err(|error| format!("starting engine: {error:#}"))?;
    let status = engine
        .status()
        .map_err(|error| format!("reading engine status: {error:#}"))?;
    app.manage(engine);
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
    build_tray(&handle).map_err(|error| format!("creating tray: {error}"))?;
    if startup == Startup::Smoke {
        return Ok(());
    }
    if status.api_key.is_none()
        || !status.accessibility_trusted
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
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main(app);
        }));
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
                    println!("Duma startup smoke passed (engine, overlay, main window, tray)");
                    app.handle().exit(0);
                }
                Err(error) => {
                    eprintln!("Duma startup smoke failed: {error}");
                    app.handle().exit(1);
                }
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the main window keeps Duma running in the tray.
            if let WindowEvent::CloseRequested { api, .. } = event
                && window.label() == "main"
            {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            status,
            get_settings,
            save_settings,
            set_api_key,
            request_accessibility,
        ])
        .run(context)
}
