//! The ghost pointer: a transparent, click-through window laid over one
//! display, on which the web UI draws OnTheFly's own pointer. It exists only
//! while a session is running, so it costs nothing when idle.

use std::sync::Arc;
use std::time::Duration;

use onthefly_types::{Desktop, DisplayInfo, PointerKind, PointerMode, SessionState};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::Shell;

pub const OVERLAY: &str = "overlay";

#[derive(Clone, Serialize)]
struct GhostPointer {
    x: f64,
    y: f64,
    pointer: PointerKind,
}

fn build(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    let window = WebviewWindowBuilder::new(app, OVERLAY, WebviewUrl::App("overlay.html".into()))
        .title("OnTheFly")
        .transparent(true)
        .decorations(false)
        .shadow(false)
        .always_on_top(true)
        .visible_on_all_workspaces(true)
        .skip_taskbar(true)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .closable(false)
        .focused(false)
        .focusable(false)
        // Kept out of screen captures, so the model never sees its own
        // pointer. On macOS the capture already leaves out every OnTheFly
        // window, and protecting it would only stop the user's own
        // screenshots and recordings from showing it.
        .content_protected(!cfg!(target_os = "macos"))
        .visible(false)
        .build()?;
    // Clicks must pass straight through to whatever is underneath.
    window.set_ignore_cursor_events(true)?;
    crate::layer::raise(&window, crate::layer::POINTER, false);
    Ok(window)
}

fn place(window: &WebviewWindow, display: &DisplayInfo) {
    let b = display.bounds;
    // `bounds` is in the units each OS places windows in.
    #[cfg(target_os = "windows")]
    {
        let _ = window.set_position(tauri::PhysicalPosition::new(b.x as i32, b.y as i32));
        let _ = window.set_size(tauri::PhysicalSize::new(b.width as u32, b.height as u32));
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = window.set_position(tauri::LogicalPosition::new(b.x, b.y));
        let _ = window.set_size(tauri::LogicalSize::new(b.width, b.height));
    }
}

/// Show the ghost pointer at a fraction of `display`. Called from the event
/// sink, so it only schedules work and returns.
pub fn point(app: &AppHandle, display: u32, x: f64, y: f64, pointer: PointerKind) {
    let Some(shell) = app.try_state::<Arc<Shell>>() else { return };
    let shell = shell.inner().clone();
    if shell.settings.lock().unwrap().pointer_mode != PointerMode::Ghost {
        return;
    }
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let displays = shell.desktop.backend().displays();
        let Some(target) = displays.iter().find(|d| d.index == display) else { return };
        let payload = GhostPointer { x: x.clamp(0.0, 1.0), y: y.clamp(0.0, 1.0), pointer };
        match handle.get_webview_window(OVERLAY) {
            Some(window) => {
                place(&window, target);
                let _ = window.show();
                let _ = handle.emit_to(OVERLAY, "pointer://move", payload);
            }
            None => {
                let Ok(window) = build(&handle) else { return };
                place(&window, target);
                let _ = window.show();
                // The page is still loading and would miss the event: send it
                // once the page has had time to start listening.
                let later = handle.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(350)).await;
                    let _ = later.emit_to(OVERLAY, "pointer://move", payload);
                });
            }
        }
    });
}

/// Fade the ghost pointer out and, if the session is still not running a
/// moment later, close the window to give its memory back.
pub fn hide(app: &AppHandle) {
    if app.get_webview_window(OVERLAY).is_none() {
        return;
    }
    let _ = app.emit_to(OVERLAY, "pointer://hide", ());
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(600)).await;
        let Some(shell) = handle.try_state::<Arc<Shell>>() else { return };
        if shell.desktop.status().state == SessionState::Running {
            return;
        }
        if let Some(window) = handle.get_webview_window(OVERLAY) {
            // On the main thread, and as an ordinary window again first:
            // closing it while it is still a panel crashes (see
            // `layer::restore`). If it cannot be put back, keep it hidden.
            let closing = window.clone();
            let _ = window.run_on_main_thread(move || {
                if crate::layer::restore(&closing) {
                    let _ = closing.close();
                } else {
                    let _ = closing.hide();
                }
            });
        }
    });
}
