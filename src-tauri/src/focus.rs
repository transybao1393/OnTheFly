//! Remembering which application the user was in before the bar took focus,
//! and handing focus back to it so that typed text and clicks from a run land
//! there and not in the bar.

#[cfg(target_os = "macos")]
mod imp {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};

    /// Process id of the frontmost application, unless it is us.
    pub fn frontmost() -> Option<isize> {
        // SAFETY: plain AppKit getters on shared singletons; nil is checked.
        unsafe {
            let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
            if workspace.is_null() {
                return None;
            }
            let app: *mut AnyObject = msg_send![workspace, frontmostApplication];
            if app.is_null() {
                return None;
            }
            let pid: i32 = msg_send![app, processIdentifier];
            (pid > 0 && pid as u32 != std::process::id()).then_some(pid as isize)
        }
    }

    pub fn activate(target: isize) {
        // SAFETY: looks up a running application by pid; nil is checked.
        unsafe {
            let app: *mut AnyObject =
                msg_send![class!(NSRunningApplication), runningApplicationWithProcessIdentifier: target as i32];
            if !app.is_null() {
                let _: bool = msg_send![app, activateWithOptions: 0usize];
            }
        }
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow};

    /// Foreground window handle, unless it belongs to us.
    pub fn frontmost() -> Option<isize> {
        // SAFETY: both calls accept any window handle and only read state.
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.0.is_null() {
                return None;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            (pid != std::process::id()).then_some(hwnd.0 as isize)
        }
    }

    pub fn activate(target: isize) {
        // SAFETY: a stale handle makes the call fail harmlessly.
        unsafe {
            let _ = SetForegroundWindow(HWND(target as *mut core::ffi::c_void));
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod imp {
    pub fn frontmost() -> Option<isize> {
        None
    }
    pub fn activate(_target: isize) {}
}

pub use imp::{activate, frontmost};
