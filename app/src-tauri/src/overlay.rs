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
static CHOICES: AtomicU64 = AtomicU64::new(0);
const CHOICE: (f64, f64) = (430.0, 42.0);
const EDITOR_WITH_CHOICE: (f64, f64) = (430.0, 258.0);
static EDITING: AtomicBool = AtomicBool::new(false);
// Closing a note during a recording must restore the live, click-through pill.
static BUSY: AtomicBool = AtomicBool::new(false);
const BOTTOM_MARGIN: f64 = 72.0;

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
    Ok(())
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
pub(super) fn feedback_editor(
    epoch: uuid::Uuid,
    engine: tauri::State<'_, duma_core::engine::Engine>,
    window: tauri::WebviewWindow,
    editing: bool,
) {
    if window.label() == LABEL {
        let _ = engine.scoped(epoch).with_profile(|_| {
            if editing {
                show_editor(window.app_handle());
            } else {
                close(window.app_handle());
            }
            Ok(())
        });
    }
}

pub(super) fn editing() -> bool {
    EDITING.load(Ordering::SeqCst)
}

pub(super) fn show_editor(app: &AppHandle) {
    EDITING.store(true, Ordering::SeqCst);
    show(app, Some(EDITOR));
}

pub(super) fn close(app: &AppHandle) {
    GENERATION.fetch_add(1, Ordering::SeqCst);
    EDITING.store(false, Ordering::SeqCst);
    if CHOICES.load(Ordering::SeqCst) > 0 {
        show(app, Some(CHOICE));
    } else if BUSY.load(Ordering::SeqCst) {
        show(app, None);
    } else {
        hide_after(app, Duration::ZERO);
    }
}

// A formatting decision changes only the size of an existing feedback panel.
// Never resign key focus or steal it back if the user has switched apps.
fn resize_editor(app: &AppHandle, (width, height): (f64, f64)) {
    if let Some(window) = app.get_webview_window(LABEL) {
        let _ = window.set_size(tauri::LogicalSize::new(width, height));
    }
}

fn show(app: &AppHandle, interactive: Option<(f64, f64)>) {
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    super::show_if_running(app, move |handle| {
        if GENERATION.load(Ordering::SeqCst) != generation {
            return;
        }
        let Some(window) = handle.get_webview_window(LABEL) else {
            return;
        };
        let (width, height) = interactive.unwrap_or((WIDTH, HEIGHT));
        let _ = window.set_ignore_cursor_events(interactive.is_none());
        let _ = window.set_size(tauri::LogicalSize::new(width, height));
        if let Some((x, y)) = position(handle, (width, height)) {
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
    }) {
        log::error!("scheduling overlay hide: {error}");
    }
}

#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "Tauri injects the calling window"
)]
pub(super) fn formatting_choice(
    window: tauri::WebviewWindow,
    run_id: uuid::Uuid,
    choice: duma_core::engine::FormattingChoice,
) {
    if window.label() == LABEL {
        duma_core::engine::answer_formatting(run_id, choice);
    }
}

/// Shows or hides the pill for an engine event. The pill's content is rendered by `overlay.html`.
pub(super) fn on_event(app: &AppHandle, event: &UiEvent) {
    // Pin a choice independently of progress and keep a feedback draft mounted.
    if let UiEvent::Formatting { open, .. } = event {
        if *open {
            CHOICES.fetch_add(1, Ordering::SeqCst);
            if EDITING.load(Ordering::SeqCst) {
                resize_editor(app, EDITOR_WITH_CHOICE);
            } else {
                show(app, Some(CHOICE));
            }
        } else if CHOICES.fetch_sub(1, Ordering::SeqCst) == 1 {
            if EDITING.load(Ordering::SeqCst) {
                resize_editor(app, EDITOR);
            } else if BUSY.load(Ordering::SeqCst) {
                show(app, None);
            } else {
                hide_after(app, Duration::ZERO);
            }
        }
        return;
    }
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
    if EDITING.load(Ordering::SeqCst) || CHOICES.load(Ordering::SeqCst) > 0 {
        return;
    }
    match event {
        UiEvent::Synced
        | UiEvent::AccountChanged
        | UiEvent::ShowSettings
        | UiEvent::Level { .. }
        | UiEvent::Secondary { .. }
        | UiEvent::Formatting { .. } => (),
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
