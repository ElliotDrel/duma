//! Only an explicit feedback click should give the floating status pill focus.
//! a non-activating `NSPanel` on macOS, a `WS_EX_NOACTIVATE` window shown with `SW_SHOWNOACTIVATE` on Windows.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use duma_core::engine::UiEvent;
use duma_core::paths::Channel;
#[cfg(target_os = "macos")]
use duma_core::platform::FeedbackEvent;
use tauri::{AppHandle, Manager, WebviewUrl};

const LABEL: &str = "overlay";
const WIDTH: f64 = 460.0;
const HEIGHT: f64 = 120.0;
const RESULT: (f64, f64) = (256.0, 28.0);
const EDITOR: (f64, f64) = (364.0, 248.0);
const CHOICE: (f64, f64) = (430.0, 42.0);
const GAP: f64 = 4.0;
static CHOICES: AtomicU64 = AtomicU64::new(0);
static REVIEW: Mutex<Option<(f64, f64)>> = Mutex::new(None);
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

fn position(app: &AppHandle, size: (f64, f64)) -> Option<(f64, f64)> {
    Some(origin(&app.primary_monitor().ok().flatten()?, size))
}

fn origin(monitor: &tauri::Monitor, (width, height): (f64, f64)) -> (f64, f64) {
    let scale = monitor.scale_factor();
    let size = monitor.work_area().size.to_logical::<f64>(scale);
    let origin = monitor.work_area().position.to_logical::<f64>(scale);
    (
        origin.x + (size.width - width) / 2.0,
        origin.y + size.height - height - BOTTOM_MARGIN,
    )
}

// The panel grows upwards. Only return a row counted from the bottom,
// never the desktop coordinates or any position outside the result area.
fn hovered_result(app: &AppHandle, rows: u8) -> Option<u8> {
    let monitor = app.primary_monitor().ok().flatten()?;
    let (left, top) = origin(&monitor, RESULT);
    let point = app
        .cursor_position()
        .ok()?
        .to_logical::<f64>(monitor.scale_factor());
    result_row(rows, point.x - left, point.y - top)
}

fn result_row(rows: u8, x: f64, y: f64) -> Option<u8> {
    if !(0.0..RESULT.0).contains(&x) {
        return None;
    }
    (0..rows.min(2)).find(|&row| (0.0..RESULT.1).contains(&(y + f64::from(row) * (RESULT.1 + GAP))))
}

#[test]
fn stationary_pointer_targets_only_the_visible_result_rows() {
    assert_eq!(result_row(1, 100.0, 12.0), Some(0));
    assert_eq!(result_row(2, 100.0, -20.0), Some(1));
    assert_eq!(result_row(1, 100.0, -20.0), None);
    assert_eq!(result_row(2, 100.0, -2.0), None);
    assert_eq!(result_row(3, 100.0, -50.0), None);
    assert_eq!(result_row(2, RESULT.0, 12.0), None);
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
    // Tao forwards windowDidBecomeKey and windowDidResignKey as focus
    // events. Keep its delegate so window close and focus still work.
    if let Some(window) = app.get_webview_window(LABEL) {
        window.on_window_event(|event| {
            if let tauri::WindowEvent::Focused(key) = event {
                FeedbackEvent::Focused(*key).notify();
            }
        });
    }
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
    rows: u8,
    notice: bool,
) -> Option<u8> {
    let mut hovered = None;
    if window.label() == LABEL {
        let _ = engine.scoped(epoch).with_profile(|_| {
            if editing {
                // Switching notes can reuse a panel that already has the key.
                #[cfg(target_os = "macos")]
                FeedbackEvent::Opened.notify();
                show_editor(window.app_handle());
            } else if rows > 0 {
                // At most two rated results and a live status. Keep the native
                // hit area tight and never focus a window just for a result.
                let height = (RESULT.1 + GAP) * f64::from(rows.min(3)) - GAP;
                show_review(window.app_handle(), (RESULT.0, height));
                hovered = hovered_result(window.app_handle(), rows);
            } else if notice {
                // A newer notice outlived the last result. React still owns its
                // timeout, but no feedback row should intercept clicks.
                *review() = None;
                show(window.app_handle(), None);
            } else {
                close(window.app_handle());
            }
            Ok(())
        });
    }
    hovered
}

fn review() -> MutexGuard<'static, Option<(f64, f64)>> {
    REVIEW
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn show_review(app: &AppHandle, size: (f64, f64)) {
    *review() = Some(size);
    show(app, Some(size));
}

// A hovered result, comparison or note remains active until React releases it.
pub(super) fn reviewing() -> bool {
    review().is_some()
}

#[test]
fn compact_results_and_open_notes_both_defer_updates_until_closed() {
    for size in [RESULT, EDITOR] {
        *review() = Some(size);
        assert!(reviewing());
        *review() = None;
        assert!(!reviewing());
    }
}

pub(super) fn show_editor(app: &AppHandle) {
    show_review(app, EDITOR);
}

pub(super) fn close(app: &AppHandle) {
    GENERATION.fetch_add(1, Ordering::SeqCst);
    *review() = None;
    restore(app);
}

fn restore(app: &AppHandle) {
    let panel = *review();
    let pending = CHOICES.load(Ordering::SeqCst) > 0;
    if panel == Some(EDITOR) {
        // Never resign key focus or steal it back if the user switched apps.
        if let Some(window) = app.get_webview_window(LABEL) {
            let size = if pending { with_choice(EDITOR) } else { EDITOR };
            resize(app, &window, size);
        }
    } else if panel.is_some() || pending || BUSY.load(Ordering::SeqCst) {
        show(app, panel);
    } else {
        hide_after(app, Duration::ZERO);
    }
}

fn with_choice((width, height): (f64, f64)) -> (f64, f64) {
    (width.max(CHOICE.0), height + GAP + CHOICE.1)
}

fn resize(app: &AppHandle, window: &tauri::WebviewWindow, (width, height): (f64, f64)) {
    let _ = window.set_size(tauri::LogicalSize::new(width, height));
    if let Some((x, y)) = position(app, (width, height)) {
        let _ = window.set_position(tauri::LogicalPosition::new(x, y));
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
        let pending = CHOICES.load(Ordering::SeqCst) > 0;
        let size = if pending {
            interactive.map_or(CHOICE, with_choice)
        } else {
            interactive.unwrap_or((WIDTH, HEIGHT))
        };
        let _ = window.set_ignore_cursor_events(!pending && interactive.is_none());
        #[cfg(windows)]
        let _ = window.set_focusable(interactive == Some(EDITOR));
        resize(handle, &window, size);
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
            if interactive == Some(EDITOR) {
                let _ = window.set_focus();
            }
            return;
        }
        #[cfg(target_os = "macos")]
        {
            use tauri_nspanel::ManagerExt;
            if let Ok(panel) = handle.get_webview_panel(LABEL) {
                if interactive == Some(EDITOR) {
                    // Fence pending deliveries before AppKit changes the target,
                    // then reconcile a failed activation or a successful resign.
                    FeedbackEvent::Focused(true).notify();
                    panel.make_key_and_order_front();
                } else {
                    if panel.as_panel().isKeyWindow() {
                        panel.resign_key_window();
                    }
                    panel.show();
                }
                FeedbackEvent::Focused(panel.as_panel().isKeyWindow()).notify();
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
                    FeedbackEvent::Focused(false).notify();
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
    if let UiEvent::Formatting { open, .. } = event {
        let changed = if *open {
            CHOICES.fetch_add(1, Ordering::SeqCst) == 0
        } else {
            CHOICES.fetch_sub(1, Ordering::SeqCst) == 1
        };
        if changed {
            restore(app);
        }
        return;
    }
    // The webview combines secondary results with live status without taking focus.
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
    // React owns the lifetime of the interactive stack, including hover and drafts.
    if reviewing() || CHOICES.load(Ordering::SeqCst) > 0 {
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
