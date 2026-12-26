//! Only an explicit feedback click should give the floating status pill focus.
//! a non-activating `NSPanel` on macOS, a `WS_EX_NOACTIVATE` window shown with `SW_SHOWNOACTIVATE` on Windows.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use duma_core::engine::UiEvent;
use duma_core::paths::Channel;
use tauri::{AppHandle, Manager, WebviewUrl};

const LABEL: &str = "overlay";
const WIDTH: f64 = 460.0;
const HEIGHT: f64 = 120.0;
const RESULT: (f64, f64) = (144.0, 26.0);
const EDITOR: (f64, f64) = (340.0, 212.0);
static EDITING: AtomicBool = AtomicBool::new(false);
// Closing a note during a recording must restore the live, click-through pill.
static BUSY: AtomicBool = AtomicBool::new(false);
const BOTTOM_MARGIN: f64 = 72.0;
/// Long enough that back-to-back dictations never wait for a resume.
#[cfg(windows)]
const REST_AFTER: Duration = Duration::from_secs(10);

/// Bumped on every show; a delayed hide only runs if nothing was shown since.
static GENERATION: AtomicU64 = AtomicU64::new(0);

#[cfg(target_os = "macos")]
tauri_nspanel::tauri_panel! {
    panel!(DumaOverlayPanel {
        config: {
            can_become_key_window: true,
            is_floating_panel: true
        }
    })
}

fn position(app: &AppHandle, (width, height): (f64, f64)) -> Option<(f64, f64)> {
    let monitor = app.primary_monitor().ok().flatten()?;
    let scale = monitor.scale_factor();
    let size = monitor.work_area().size.to_logical::<f64>(scale);
    let origin = monitor.work_area().position.to_logical::<f64>(scale);
    Some((
        origin.x + (size.width - width) / 2.0,
        origin.y + size.height - height - BOTTOM_MARGIN,
    ))
}

#[cfg(not(target_os = "macos"))]
pub(super) fn create(app: &AppHandle) -> tauri::Result<()> {
    let (x, y) = position(app, (WIDTH, HEIGHT)).unwrap_or((200.0, 200.0));
    tauri::WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("overlay.html".into()))
        .title(Channel::current().display_name())
        .inner_size(WIDTH, HEIGHT)
        .position(x, y)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focusable(false)
        .focused(false)
        .visible(false)
        .build()?;
    hide_after(app, Duration::ZERO);
    Ok(())
}

/// Suspends the hidden pill's renderer and lets Windows reclaim its memory. macOS does this itself.
/// Call on the main thread. Messages sent after a resume arrive in order.
#[cfg(windows)]
fn rest(window: &tauri::WebviewWindow, resting: bool) {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW as LOW,
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL as NORMAL, ICoreWebView2_19,
    };
    use webview2_com::TrySuspendCompletedHandler;
    use windows::core::Interface;
    let result = window.with_webview(move |webview| {
        let apply = || -> windows::core::Result<()> {
            let controller = webview.controller();
            // SAFETY: Tauri runs this closure on the UI thread that owns the live controller.
            let core: ICoreWebView2_19 = unsafe { controller.CoreWebView2() }?.cast()?;
            // SAFETY: as above.
            unsafe { controller.SetIsVisible(!resting) }?;
            // SAFETY: as above.
            unsafe { core.SetMemoryUsageTargetLevel(if resting { LOW } else { NORMAL }) }?;
            if resting {
                let done = TrySuspendCompletedHandler::create(Box::new(|_, _| Ok(())));
                // SAFETY: as above. WebView2 keeps its own reference to the handler.
                unsafe { core.TrySuspend(&done) }?;
            }
            Ok(())
        };
        // An older runtime without these calls only uses more memory.
        if let Err(error) = apply() {
            log::warn!("changing the overlay's memory use: {error}");
        }
    });
    if let Err(error) = result {
        log::warn!("reaching the overlay webview: {error}");
    }
}

#[cfg(target_os = "macos")]
pub(super) fn create(app: &AppHandle) -> tauri::Result<()> {
    use tauri_nspanel::{CollectionBehavior, PanelBuilder, PanelLevel, StyleMask};
    let (x, y) = position(app, (WIDTH, HEIGHT)).unwrap_or((200.0, 200.0));
    let panel = PanelBuilder::<_, DumaOverlayPanel>::new(app, LABEL)
        .url(WebviewUrl::App("overlay.html".into()))
        .title(Channel::current().display_name())
        .position(tauri::Position::Logical(tauri::LogicalPosition { x, y }))
        .size(tauri::Size::Logical(tauri::LogicalSize {
            width: WIDTH,
            height: HEIGHT,
        }))
        .level(PanelLevel::Status)
        .has_shadow(false)
        .transparent(true)
        .no_activate(true)
        .corner_radius(0.0)
        .style_mask(StyleMask::empty().borderless().nonactivating_panel())
        .with_window(|w| {
            w.visible(false)
                .decorations(false)
                .transparent(true)
                .focused(false)
        })
        .collection_behavior(
            CollectionBehavior::new()
                .can_join_all_spaces()
                .full_screen_auxiliary(),
        )
        .build()?;
    panel.hide();
    Ok(())
}

#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    clippy::fn_params_excessive_bools,
    reason = "Tauri injects the calling window"
)]
pub(super) fn feedback_editor(window: tauri::WebviewWindow, editing: bool) {
    if window.label() != LABEL {
        return;
    }
    if editing {
        show_editor(window.app_handle());
    } else {
        close(window.app_handle());
    }
}

pub(super) fn show_editor(app: &AppHandle) {
    EDITING.store(true, Ordering::SeqCst);
    show(app, Some(EDITOR));
}

pub(super) fn close(app: &AppHandle) {
    EDITING.store(false, Ordering::SeqCst);
    if BUSY.load(Ordering::SeqCst) {
        show(app, None);
    } else {
        hide_after(app, Duration::ZERO);
    }
}

fn show(app: &AppHandle, interactive: Option<(f64, f64)>) {
    GENERATION.fetch_add(1, Ordering::SeqCst);
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Some(window) = handle.get_webview_window(LABEL) else {
            return;
        };
        #[cfg(windows)]
        rest(&window, false);
        let (width, height) = interactive.unwrap_or((WIDTH, HEIGHT));
        let _ = window.set_ignore_cursor_events(interactive.is_none());
        let _ = window.set_size(tauri::LogicalSize::new(width, height));
        if let Some((x, y)) = position(&handle, (width, height)) {
            let _ = window.set_position(tauri::LogicalPosition::new(x, y));
        }
        #[cfg(windows)]
        if let Ok(hwnd) = window.hwnd() {
            use windows::Win32::Foundation::HWND;
            use windows::Win32::UI::WindowsAndMessaging::{
                HWND_TOPMOST, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
                SetWindowPos, ShowWindow,
            };
            let hwnd = HWND(hwnd.0);
            // SAFETY: Tauri supplied the live overlay handle on its owning UI thread.
            let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
            // SAFETY: The overlay still owns this handle and HWND_TOPMOST is a valid z-order.
            let _ = unsafe {
                SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                )
            };
            return;
        }
        #[cfg(target_os = "macos")]
        {
            use tauri_nspanel::ManagerExt;
            if let Ok(panel) = handle.get_webview_panel(LABEL) {
                if interactive == Some(EDITOR) {
                    panel.make_key_and_order_front();
                } else {
                    if window.is_focused().unwrap_or(false) {
                        panel.resign_key_window();
                    }
                    panel.show();
                }
                return;
            }
        }
        let _ = window.show();
    });
}

fn hide_after(app: &AppHandle, delay: Duration) {
    let generation = GENERATION.load(Ordering::SeqCst);
    let handle = app.clone();
    if let Err(error) = std::thread::Builder::new().spawn(move || {
        std::thread::sleep(delay);
        if GENERATION.load(Ordering::SeqCst) != generation {
            return;
        }
        let inner = handle.clone();
        let _ = handle.run_on_main_thread(move || {
            if GENERATION.load(Ordering::SeqCst) != generation {
                return;
            }
            #[cfg(target_os = "macos")]
            {
                use tauri_nspanel::ManagerExt;
                if let Ok(panel) = inner.get_webview_panel(LABEL) {
                    panel.hide();
                    return;
                }
            }
            if let Some(window) = inner.get_webview_window(LABEL) {
                let _ = window.hide();
            }
        });
        #[cfg(windows)]
        {
            std::thread::sleep(REST_AFTER);
            let inner = handle.clone();
            let _ = handle.run_on_main_thread(move || {
                if GENERATION.load(Ordering::SeqCst) == generation
                    && let Some(window) = inner.get_webview_window(LABEL)
                {
                    rest(&window, true);
                }
            });
        }
    }) {
        log::error!("scheduling overlay hide: {error}");
    }
}

/// Shows or hides the pill for an engine event. The pill's content is rendered by `overlay.html`.
pub(super) fn on_event(app: &AppHandle, event: &UiEvent) {
    // Secondary status fits inside the existing click-through recording window.
    // It must never resize, hide or take focus from the primary action.
    if matches!(event, UiEvent::Secondary { .. }) {
        return;
    }
    BUSY.store(
        matches!(
            event,
            UiEvent::Listening | UiEvent::HandsFree | UiEvent::Working { .. }
        ),
        Ordering::SeqCst,
    );
    // React still receives the event and shows it inside the open editor.
    if EDITING.load(Ordering::SeqCst) {
        return;
    }
    match event {
        UiEvent::ShowSettings | UiEvent::Level { .. } | UiEvent::Secondary { .. } => (),
        UiEvent::Listening | UiEvent::HandsFree | UiEvent::Working { .. } => show(app, None),
        UiEvent::Done { run_id, .. } => {
            // Paste shortcuts can complete without a preceding listening or working event.
            show(app, run_id.map(|_| RESULT));
            hide_after(
                app,
                Duration::from_millis(if run_id.is_some() { 4000 } else { 900 }),
            );
        }
        UiEvent::Message { .. } => {
            show(app, None);
            hide_after(app, Duration::from_millis(4000));
        }
        UiEvent::Idle => hide_after(app, Duration::from_millis(150)),
    }
}
