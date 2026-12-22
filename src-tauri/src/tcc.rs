//! Asking macOS for the privacy permissions OnTheFly needs.
//!
//! macOS lists an application under Screen Recording or Accessibility only
//! after that application has asked. These calls make the system show its own
//! prompt (once) and add OnTheFly to the list, so the user has something to
//! switch on. They run only when the user presses a button in settings.

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::c_void;
    use std::ptr;

    #[repr(C)]
    struct Opaque {
        _private: [u8; 0],
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGRequestScreenCaptureAccess() -> bool;
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        static kAXTrustedCheckOptionPrompt: *const c_void;
        fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFBooleanTrue: *const c_void;
        static kCFTypeDictionaryKeyCallBacks: Opaque;
        static kCFTypeDictionaryValueCallBacks: Opaque;
        fn CFDictionaryCreate(
            allocator: *const c_void,
            keys: *const *const c_void,
            values: *const *const c_void,
            count: isize,
            key_callbacks: *const Opaque,
            value_callbacks: *const Opaque,
        ) -> *const c_void;
        fn CFRelease(object: *const c_void);
    }

    pub fn request_screen_recording() {
        // SAFETY: takes no arguments and only asks the system to prompt.
        unsafe {
            CGRequestScreenCaptureAccess();
        }
    }

    pub fn request_accessibility() {
        // SAFETY: builds a one-entry CFDictionary { prompt: true } from system
        // constants, passes it to the system call, and releases it.
        unsafe {
            let keys = [kAXTrustedCheckOptionPrompt];
            let values = [kCFBooleanTrue];
            let options = CFDictionaryCreate(
                ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                1,
                &raw const kCFTypeDictionaryKeyCallBacks,
                &raw const kCFTypeDictionaryValueCallBacks,
            );
            if !options.is_null() {
                AXIsProcessTrustedWithOptions(options);
                CFRelease(options);
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    pub fn request_screen_recording() {}
    pub fn request_accessibility() {}
}

pub use imp::{request_accessibility, request_screen_recording};
