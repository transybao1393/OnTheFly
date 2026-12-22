//! Telling the user's input to OnTheFly itself apart from input to the
//! applications it is working in.
//!
//! While a task runs, a key press or a click from the user pauses it: they
//! have taken the computer back. But typing the next request into the bar,
//! or pressing its buttons, is talking to OnTheFly, not taking over.
//!
//! Window events (main thread) keep a small record up to date; the input
//! watcher's thread only reads it.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use onthefly_types::UserInput;

static BAR_FOCUSED: AtomicBool = AtomicBool::new(false);
static SETTINGS_FOCUSED: AtomicBool = AtomicBool::new(false);
static BAR_VISIBLE: AtomicBool = AtomicBool::new(true);

/// Screen rectangle (x, y, width, height) in the system's own units.
type Frame = (f64, f64, f64, f64);
static BAR_FRAME: Mutex<Option<Frame>> = Mutex::new(None);
static SETTINGS_FRAME: Mutex<Option<Frame>> = Mutex::new(None);

/// A window of ours gained or lost the keyboard.
pub fn focused(bar: bool, focused: bool) {
    let flag = if bar { &BAR_FOCUSED } else { &SETTINGS_FOCUSED };
    flag.store(focused, Ordering::Relaxed);
}

pub fn bar_visible(visible: bool) {
    BAR_VISIBLE.store(visible, Ordering::Relaxed);
    if !visible {
        BAR_FOCUSED.store(false, Ordering::Relaxed);
    }
}

/// The settings window is gone.
pub fn settings_closed() {
    SETTINGS_FOCUSED.store(false, Ordering::Relaxed);
    *SETTINGS_FRAME.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// A window of ours moved, changed size or gained focus: note where it is.
/// Main thread only.
pub fn placed(window: &tauri::Window, bar: bool) {
    let frame = frame_of(window);
    let slot = if bar { &BAR_FRAME } else { &SETTINGS_FRAME };
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = frame;
}

/// One of OnTheFly's own windows has the keyboard, so keys typed now, by
/// anyone, land in it.
pub fn has_keyboard() -> bool {
    BAR_FOCUSED.load(Ordering::Relaxed) || SETTINGS_FOCUSED.load(Ordering::Relaxed)
}

pub fn is_bar_visible() -> bool {
    BAR_VISIBLE.load(Ordering::Relaxed)
}

/// The bar, specifically, has the keyboard.
pub fn bar_has_keyboard() -> bool {
    BAR_FOCUSED.load(Ordering::Relaxed)
}

/// Was this input meant for OnTheFly itself? Called on the input watcher's
/// thread. When it cannot tell, the answer is no: pausing is the safe side.
pub fn is_ours(input: UserInput) -> bool {
    match input {
        UserInput::Key => has_keyboard(),
        UserInput::Button => {
            let Some((x, y)) = pointer() else { return false };
            let inside = |slot: &Mutex<Option<Frame>>| {
                slot.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_some_and(|(fx, fy, w, h)| x >= fx && x < fx + w && y >= fy && y < fy + h)
            };
            // The bar floats above everything, so a click inside it lands on
            // it. The settings window can be covered: only when it is in use.
            (BAR_VISIBLE.load(Ordering::Relaxed) && inside(&BAR_FRAME))
                || (SETTINGS_FOCUSED.load(Ordering::Relaxed) && inside(&SETTINGS_FRAME))
        }
        _ => false,
    }
}

#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Clone, Copy)]
struct NsPoint {
    x: f64,
    y: f64,
}
#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Clone, Copy)]
struct NsRect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}
// SAFETY: these mirror CGPoint and CGRect.
#[cfg(target_os = "macos")]
unsafe impl objc2::Encode for NsPoint {
    const ENCODING: objc2::Encoding = objc2::Encoding::Struct("CGPoint", &[objc2::Encoding::Double, objc2::Encoding::Double]);
}
#[cfg(target_os = "macos")]
unsafe impl objc2::Encode for NsRect {
    const ENCODING: objc2::Encoding = objc2::Encoding::Struct(
        "CGRect",
        &[
            objc2::Encoding::Struct("CGPoint", &[objc2::Encoding::Double, objc2::Encoding::Double]),
            objc2::Encoding::Struct("CGSize", &[objc2::Encoding::Double, objc2::Encoding::Double]),
        ],
    );
}

#[cfg(target_os = "macos")]
fn frame_of(window: &tauri::Window) -> Option<Frame> {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    let ns_window = window.ns_window().ok()? as *mut AnyObject;
    if ns_window.is_null() {
        return None;
    }
    // SAFETY: the window's live NSWindow, on the main thread.
    let r: NsRect = unsafe { msg_send![ns_window, frame] };
    Some((r.x, r.y, r.w, r.h))
}

/// Where the pointer is, in the same units and origin as the frames.
#[cfg(target_os = "macos")]
fn pointer() -> Option<(f64, f64)> {
    use objc2::{class, msg_send};
    // SAFETY: a class property that only reads the pointer's position.
    let p: NsPoint = unsafe { msg_send![class!(NSEvent), mouseLocation] };
    Some((p.x, p.y))
}

// On Windows the pointer test is not written yet: a click on the bar still
// pauses there. Typing into the bar does not.
#[cfg(not(target_os = "macos"))]
fn frame_of(_window: &tauri::Window) -> Option<Frame> {
    None
}
#[cfg(not(target_os = "macos"))]
fn pointer() -> Option<(f64, f64)> {
    None
}
