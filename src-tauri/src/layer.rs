//! Keeping OnTheFly's own windows above everything else on screen,
//! full-screen applications included.
//!
//! Tauri's "always on top" is macOS's floating level: above ordinary windows,
//! but below the Dock and other applications' panels. And macOS lets another
//! application's window into a full-screen space only if it is a
//! non-activating *panel* (the kind Spotlight uses); an ordinary window stays
//! behind on the desktop it came from, whatever its level. So on macOS the
//! bar and the ghost pointer are turned into such panels and given a high
//! level. On Windows "always on top" already means topmost.

use tauri::WebviewWindow;

/// The command bar: above the Dock and floating panels.
pub const BAR: isize = 25; // NSStatusWindowLevel
/// The ghost pointer: above the bar, since it points at things.
pub const POINTER: isize = 26;

/// Must be called on the main thread. `takes_keys`: the window is typed into
/// (the bar) rather than only looked at (the pointer).
#[cfg(target_os = "macos")]
pub fn raise(window: &WebviewWindow, level: isize, takes_keys: bool) {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;

    const CAN_JOIN_ALL_SPACES: usize = 1 << 0;
    const FULL_SCREEN_AUXILIARY: usize = 1 << 8;
    const NONACTIVATING_PANEL: usize = 1 << 7;

    let Ok(ptr) = window.ns_window() else { return };
    let ns_window = ptr as *mut AnyObject;
    if ns_window.is_null() {
        return;
    }
    // SAFETY: `ns_window` is this window's live NSWindow and we are on the
    // main thread. The class swap is checked inside `panel::adopt`.
    unsafe {
        let is_panel = panel::adopt(&*ns_window, takes_keys);
        if is_panel {
            let mask: usize = msg_send![ns_window, styleMask];
            let _: () = msg_send![ns_window, setStyleMask: mask | NONACTIVATING_PANEL];
            let _: () = msg_send![ns_window, setFloatingPanel: true];
            let _: () = msg_send![ns_window, setHidesOnDeactivate: false];
        }
        crate::trace!("window {}: level {level}, panel {is_panel}", window.label());
        let _: () = msg_send![ns_window, setLevel: level];
        let _: () = msg_send![ns_window, setCollectionBehavior: CAN_JOIN_ALL_SPACES | FULL_SCREEN_AUXILIARY];
    }
}

/// Make the bar give up the keyboard without activating any application:
/// whatever application is in front keeps the keys. (Activating "the app
/// that was in front when the bar opened" instead would drag the user back
/// to that app, and to its full-screen space, before every action.)
/// Must be called on the main thread. Returns false where it cannot.
#[cfg(target_os = "macos")]
pub fn release_keyboard(window: &WebviewWindow) -> bool {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    let Ok(ptr) = window.ns_window() else { return false };
    let ns_window = ptr as *mut AnyObject;
    if ns_window.is_null() {
        return false;
    }
    // SAFETY: this window's live NSWindow, on the main thread. Taking a
    // panel off screen and putting it back without making it key hands the
    // keyboard to the front application's own window.
    unsafe {
        let nil: *const AnyObject = std::ptr::null();
        let _: () = msg_send![ns_window, orderOut: nil];
        let _: () = msg_send![ns_window, orderFrontRegardless];
    }
    true
}

#[cfg(not(target_os = "macos"))]
pub fn release_keyboard(_window: &WebviewWindow) -> bool {
    false
}

#[cfg(not(target_os = "macos"))]
pub fn raise(_window: &WebviewWindow, _level: isize, _takes_keys: bool) {}

/// Undo `raise`'s panel conversion, which must happen before the window is
/// closed: the web view registered itself as an observer of the window while
/// it was still the toolkit's class, and macOS only lets it unregister from
/// that same class. Closing a still-converted window throws inside WebKit
/// and takes the whole application down.
///
/// Must be called on the main thread. Returns false if the window cannot be
/// put back, in which case it must be hidden rather than closed.
#[cfg(target_os = "macos")]
pub fn restore(window: &WebviewWindow) -> bool {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    const NONACTIVATING_PANEL: usize = 1 << 7;
    let Ok(ptr) = window.ns_window() else { return true };
    let ns_window = ptr as *mut AnyObject;
    if ns_window.is_null() {
        return true;
    }
    // SAFETY: this window's live NSWindow, on the main thread.
    unsafe {
        let restored = panel::restore(&*ns_window);
        if restored {
            let mask: usize = msg_send![ns_window, styleMask];
            let _: () = msg_send![ns_window, setStyleMask: mask & !NONACTIVATING_PANEL];
        }
        crate::trace!("window {}: restored for closing: {restored}", window.label());
        restored
    }
}

#[cfg(not(target_os = "macos"))]
pub fn restore(_window: &WebviewWindow) -> bool {
    true
}

/// Turning a window the toolkit made into an NSPanel.
#[cfg(target_os = "macos")]
mod panel {
    use std::collections::HashMap;
    use std::ffi::CStr;
    use std::sync::{Mutex, OnceLock};

    /// The class each converted window had before, by the window's address,
    /// so it can be put back before the window closes.
    static ORIGINAL: Mutex<Option<HashMap<usize, usize>>> = Mutex::new(None);

    use objc2::runtime::{AnyClass, AnyObject, Bool, ClassBuilder, Sel};
    use objc2::{class, sel};

    unsafe extern "C" {
        fn class_getInstanceSize(cls: *const AnyClass) -> usize;
    }

    extern "C-unwind" fn yes(_this: &AnyObject, _cmd: Sel) -> Bool {
        Bool::YES
    }
    extern "C-unwind" fn no(_this: &AnyObject, _cmd: Sel) -> Bool {
        Bool::NO
    }

    /// An NSPanel subclass. A borderless panel refuses the keyboard unless
    /// told otherwise, and the bar is typed into.
    fn class(takes_keys: bool) -> Option<&'static AnyClass> {
        static KEYS: OnceLock<Option<&'static AnyClass>> = OnceLock::new();
        static NO_KEYS: OnceLock<Option<&'static AnyClass>> = OnceLock::new();
        let build = |name: &CStr, key: bool| {
            let mut builder = ClassBuilder::new(name, class!(NSPanel))?;
            let answer = if key { yes } else { no };
            // SAFETY: both selectors take no arguments and return BOOL.
            unsafe {
                builder.add_method(sel!(canBecomeKeyWindow), answer as extern "C-unwind" fn(_, _) -> _);
                builder.add_method(sel!(canBecomeMainWindow), no as extern "C-unwind" fn(_, _) -> _);
            }
            Some(builder.register())
        };
        if takes_keys {
            *KEYS.get_or_init(|| build(c"OnTheFlyKeyPanel", true))
        } else {
            *NO_KEYS.get_or_init(|| build(c"OnTheFlyPanel", false))
        }
    }

    /// Make `window` an instance of our panel class. Returns whether it is
    /// one afterwards.
    ///
    /// The window was allocated as the toolkit's NSWindow subclass, which
    /// keeps its own state after NSWindow's. That is only safe to reinterpret
    /// as an NSPanel if NSPanel adds no storage of its own to NSWindow, so
    /// that is checked first; otherwise the window is left as it is.
    ///
    /// # Safety
    /// `window` must be a live NSWindow, on the main thread.
    pub unsafe fn adopt(window: &AnyObject, takes_keys: bool) -> bool {
        let Some(panel) = class(takes_keys) else { return false };
        if std::ptr::eq(window.class(), panel) {
            return true;
        }
        // SAFETY: plain runtime queries on registered classes.
        let same_layout =
            unsafe { class_getInstanceSize(class!(NSPanel)) == class_getInstanceSize(class!(NSWindow)) };
        if !same_layout {
            return false;
        }
        let address = window as *const AnyObject as usize;
        let original = window.class() as *const AnyClass as usize;
        ORIGINAL.lock().unwrap().get_or_insert_with(HashMap::new).insert(address, original);
        // SAFETY: the layouts agree (checked above) and the panel class adds
        // no instance variables.
        unsafe { AnyObject::set_class(window, panel) };
        true
    }

    /// Give `window` back the class it had before `adopt`. True if it has
    /// its own class afterwards (including when it was never converted).
    /// False if something has subclassed the panel class in the meantime
    /// (key-value observing does), when swapping back would break that.
    ///
    /// # Safety
    /// `window` must be a live NSWindow, on the main thread.
    pub unsafe fn restore(window: &AnyObject) -> bool {
        let address = window as *const AnyObject as usize;
        let Some(original) = ORIGINAL.lock().unwrap().as_ref().and_then(|map| map.get(&address).copied()) else {
            return true;
        };
        let ours = [class(true), class(false)].into_iter().flatten().any(|panel| std::ptr::eq(window.class(), panel));
        if !ours {
            return false;
        }
        // SAFETY: `original` is the registered class this same object had
        // when it was converted, and classes are never unregistered.
        unsafe { AnyObject::set_class(window, &*(original as *const AnyClass)) };
        if let Some(map) = ORIGINAL.lock().unwrap().as_mut() {
            map.remove(&address);
        }
        true
    }
}
