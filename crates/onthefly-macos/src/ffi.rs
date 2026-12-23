//! Hand-written bindings for the handful of CoreFoundation, CoreGraphics,
//! ImageIO and Accessibility calls we need. Kept minimal on purpose: no
//! binding crates, so nothing extra to compile or load.
#![allow(non_upper_case_globals, non_snake_case, dead_code)]

use std::ffi::c_void;

pub type CFTypeRef = *const c_void;
pub type CFStringRef = *const c_void;
pub type CFArrayRef = *const c_void;
pub type CFDictionaryRef = *const c_void;
pub type CFRunLoopRef = *const c_void;
pub type CGEventRef = *const c_void;
pub type CGEventSourceRef = *const c_void;
pub type AXUIElementRef = *const c_void;
pub type CGImageRef = *const c_void;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CGPoint {
    pub x: f64,
    pub y: f64,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CGSize {
    pub width: f64,
    pub height: f64,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CGRect {
    pub origin: CGPoint,
    pub size: CGSize,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CFRange {
    pub location: isize,
    pub length: isize,
}

#[repr(C)]
pub struct Opaque {
    _private: [u8; 0],
}

pub const kCFStringEncodingUTF8: u32 = 0x0800_0100;
pub const kCFNumberSInt64Type: isize = 4;
pub const kCFNumberFloat64Type: isize = 6;

// CGEvent types.
pub const EV_LEFT_DOWN: u32 = 1;
pub const EV_LEFT_UP: u32 = 2;
pub const EV_RIGHT_DOWN: u32 = 3;
pub const EV_RIGHT_UP: u32 = 4;
pub const EV_MOUSE_MOVED: u32 = 5;
pub const EV_LEFT_DRAGGED: u32 = 6;
pub const EV_RIGHT_DRAGGED: u32 = 7;
pub const EV_KEY_DOWN: u32 = 10;
pub const EV_KEY_UP: u32 = 11;
pub const EV_FLAGS_CHANGED: u32 = 12;
pub const EV_SCROLL: u32 = 22;
pub const EV_OTHER_DOWN: u32 = 25;
pub const EV_OTHER_UP: u32 = 26;
pub const EV_OTHER_DRAGGED: u32 = 27;
pub const EV_TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
pub const EV_TAP_DISABLED_BY_USER: u32 = 0xFFFF_FFFF;

// CGEvent fields.
pub const FIELD_MOUSE_CLICK_STATE: u32 = 1;
pub const FIELD_KEY_AUTOREPEAT: u32 = 8;
pub const FIELD_KEYCODE: u32 = 9;
pub const FIELD_SOURCE_USER_DATA: u32 = 42;

pub const kCGHIDEventTap: u32 = 0;
pub const kCGSessionEventTap: u32 = 1;

pub const AX_VALUE_CGPOINT: u32 = 1;
pub const AX_VALUE_CGSIZE: u32 = 2;

pub type CGEventTapCallBack =
    unsafe extern "C" fn(proxy: *mut c_void, ty: u32, event: CGEventRef, user: *mut c_void) -> CGEventRef;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    pub static kCFTypeArrayCallBacks: Opaque;
    pub static kCFTypeDictionaryKeyCallBacks: Opaque;
    pub static kCFTypeDictionaryValueCallBacks: Opaque;
    pub static kCFRunLoopCommonModes: CFStringRef;
    pub static kCFRunLoopDefaultMode: CFStringRef;

    pub fn CFRelease(cf: CFTypeRef);
    pub fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    pub fn CFGetTypeID(cf: CFTypeRef) -> usize;
    pub fn CFStringGetTypeID() -> usize;
    pub fn CFURLGetTypeID() -> usize;
    pub fn CFURLGetString(url: CFTypeRef) -> CFTypeRef;
    pub fn CFArrayGetTypeID() -> usize;
    pub fn CFNumberGetTypeID() -> usize;
    pub fn CFBooleanGetTypeID() -> usize;
    pub fn CFStringCreateWithBytes(
        alloc: *const c_void,
        bytes: *const u8,
        len: isize,
        encoding: u32,
        is_external: u8,
    ) -> CFStringRef;
    pub fn CFStringGetLength(s: CFStringRef) -> isize;
    pub fn CFStringGetBytes(
        s: CFStringRef,
        range: CFRange,
        encoding: u32,
        loss_byte: u8,
        is_external: u8,
        buffer: *mut u8,
        max_len: isize,
        used: *mut isize,
    ) -> isize;
    pub fn CFArrayGetCount(a: CFArrayRef) -> isize;
    pub fn CFArrayGetValueAtIndex(a: CFArrayRef, idx: isize) -> *const c_void;
    pub fn CFArrayCreate(
        alloc: *const c_void,
        values: *const *const c_void,
        count: isize,
        callbacks: *const Opaque,
    ) -> CFArrayRef;
    pub fn CFNumberGetValue(n: CFTypeRef, ty: isize, out: *mut c_void) -> u8;
    pub fn CFNumberCreate(alloc: *const c_void, ty: isize, value: *const c_void) -> CFTypeRef;
    pub fn CFBooleanGetValue(b: CFTypeRef) -> u8;
    pub static kCFBooleanTrue: CFTypeRef;
    pub static kCFBooleanFalse: CFTypeRef;
    pub fn CFDictionaryGetValue(d: CFDictionaryRef, key: *const c_void) -> *const c_void;
    pub fn CFDictionaryCreate(
        alloc: *const c_void,
        keys: *const *const c_void,
        values: *const *const c_void,
        count: isize,
        key_callbacks: *const Opaque,
        value_callbacks: *const Opaque,
    ) -> CFDictionaryRef;
    pub fn CFDataCreateMutable(alloc: *const c_void, capacity: isize) -> CFTypeRef;
    pub fn CFDataGetBytePtr(d: CFTypeRef) -> *const u8;
    pub fn CFDataGetLength(d: CFTypeRef) -> isize;
    pub fn CFRunLoopGetCurrent() -> CFRunLoopRef;
    pub fn CFRunLoopRunInMode(mode: CFStringRef, seconds: f64, return_after_source: u8) -> i32;
    pub fn CFRunLoopStop(rl: CFRunLoopRef);
    pub fn CFRunLoopWakeUp(rl: CFRunLoopRef);
    pub fn CFRunLoopAddSource(rl: CFRunLoopRef, source: CFTypeRef, mode: CFStringRef);
    pub fn CFMachPortCreateRunLoopSource(alloc: *const c_void, port: CFTypeRef, order: isize) -> CFTypeRef;
    pub fn CFMachPortInvalidate(port: CFTypeRef);
    pub fn CFEqual(a: CFTypeRef, b: CFTypeRef) -> u8;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    pub fn AXIsProcessTrusted() -> u8;
    pub fn AXUIElementCreateSystemWide() -> AXUIElementRef;
    pub fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    pub fn AXUIElementCopyAttributeValue(el: AXUIElementRef, attr: CFStringRef, value: *mut CFTypeRef) -> i32;
    pub fn AXUIElementSetAttributeValue(el: AXUIElementRef, attr: CFStringRef, value: CFTypeRef) -> i32;
    pub fn AXUIElementCopyMultipleAttributeValues(
        el: AXUIElementRef,
        attrs: CFArrayRef,
        options: u32,
        values: *mut CFArrayRef,
    ) -> i32;
    pub fn AXUIElementSetMessagingTimeout(el: AXUIElementRef, seconds: f32) -> i32;
    pub fn AXUIElementGetPid(el: AXUIElementRef, pid: *mut i32) -> i32;
    pub fn AXUIElementGetTypeID() -> usize;
    pub fn AXValueGetTypeID() -> usize;
    pub fn AXValueGetValue(v: CFTypeRef, ty: u32, out: *mut c_void) -> u8;
    pub fn AXUIElementCopyActionNames(el: AXUIElementRef, names: *mut CFArrayRef) -> i32;
    pub fn AXUIElementPerformAction(el: AXUIElementRef, action: CFStringRef) -> i32;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    pub static kCGWindowLayer: CFStringRef;
    pub static kCGWindowOwnerPID: CFStringRef;
    pub static kCGWindowOwnerName: CFStringRef;

    pub static kCGWindowBounds: CFStringRef;
    pub fn CGRectMakeWithDictionaryRepresentation(dict: CFDictionaryRef, rect: *mut CGRect) -> bool;
    pub fn CGGetActiveDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
    pub fn CGDisplayIsBuiltin(display: u32) -> u32;
    pub fn CGMainDisplayID() -> u32;
    pub fn CGDisplayBounds(display: u32) -> CGRect;
    pub fn CGDisplayCopyDisplayMode(display: u32) -> *const c_void;
    pub fn CGDisplayModeGetPixelWidth(mode: *const c_void) -> usize;
    pub fn CGDisplayModeGetPixelHeight(mode: *const c_void) -> usize;
    pub fn CGDisplayModeRelease(mode: *const c_void);
    pub fn CGPreflightScreenCaptureAccess() -> bool;
    pub fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> CFArrayRef;

    pub fn CGEventSourceCreate(state: i32) -> CGEventSourceRef;
    pub fn CGEventSourceSetUserData(source: CGEventSourceRef, data: i64);
    pub fn CGEventCreate(source: CGEventSourceRef) -> CGEventRef;
    pub fn CGEventGetLocation(event: CGEventRef) -> CGPoint;
    pub fn CGEventCreateMouseEvent(source: CGEventSourceRef, ty: u32, pos: CGPoint, button: u32) -> CGEventRef;
    pub fn CGEventCreateKeyboardEvent(source: CGEventSourceRef, keycode: u16, down: bool) -> CGEventRef;
    pub fn CGEventCreateScrollWheelEvent2(
        source: CGEventSourceRef,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
        wheel3: i32,
    ) -> CGEventRef;
    pub fn CGEventKeyboardSetUnicodeString(event: CGEventRef, len: usize, chars: *const u16);
    pub fn CGEventSetFlags(event: CGEventRef, flags: u64);
    pub fn CGEventSetIntegerValueField(event: CGEventRef, field: u32, value: i64);
    pub fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
    pub fn CGEventGetTimestamp(event: CGEventRef) -> u64;
    pub fn CGEventPost(tap: u32, event: CGEventRef);
    pub fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        mask: u64,
        callback: CGEventTapCallBack,
        user: *mut c_void,
    ) -> CFTypeRef;
    pub fn CGEventTapEnable(port: CFTypeRef, enable: bool);

    pub fn CGImageGetWidth(image: CGImageRef) -> usize;
    pub fn CGImageGetHeight(image: CGImageRef) -> usize;
}

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    pub static kCGImageDestinationLossyCompressionQuality: CFStringRef;
    pub fn CGImageDestinationCreateWithData(
        data: CFTypeRef,
        ty: CFStringRef,
        count: usize,
        options: CFDictionaryRef,
    ) -> CFTypeRef;
    pub fn CGImageDestinationAddImage(dest: CFTypeRef, image: CGImageRef, properties: CFDictionaryRef);
    pub fn CGImageDestinationFinalize(dest: CFTypeRef) -> bool;
}

/// Owned CoreFoundation reference, released on drop.
pub struct Cf(CFTypeRef);

impl Cf {
    /// Takes ownership of a +1 reference. `None` for null.
    pub fn owned(p: CFTypeRef) -> Option<Cf> {
        if p.is_null() { None } else { Some(Cf(p)) }
    }
    /// Retains a borrowed reference.
    pub fn retained(p: CFTypeRef) -> Option<Cf> {
        if p.is_null() {
            None
        } else {
            unsafe { CFRetain(p) };
            Some(Cf(p))
        }
    }
    pub fn as_ptr(&self) -> CFTypeRef {
        self.0
    }
}

impl Clone for Cf {
    fn clone(&self) -> Self {
        unsafe { CFRetain(self.0) };
        Cf(self.0)
    }
}

// CoreFoundation objects are reference-counted atomically, and the ones we
// keep (strings, arrays, AXUIElement proxies) are safe to use from any thread.
unsafe impl Send for Cf {}
unsafe impl Sync for Cf {}

impl Drop for Cf {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}

pub fn cfstr(s: &str) -> Cf {
    let p = unsafe {
        CFStringCreateWithBytes(std::ptr::null(), s.as_ptr(), s.len() as isize, kCFStringEncodingUTF8, 0)
    };
    Cf::owned(p).expect("CFStringCreateWithBytes failed")
}

/// Copy at most `max_units` UTF-16 units of a CFString. Returns `None` if `v`
/// is null or not a string.
pub fn string_from(v: CFTypeRef, max_units: usize) -> Option<String> {
    unsafe {
        if v.is_null() || CFGetTypeID(v) != CFStringGetTypeID() {
            return None;
        }
        let len = CFStringGetLength(v).max(0) as usize;
        let take = len.min(max_units);
        if take == 0 {
            return Some(String::new());
        }
        let mut buf = vec![0u8; take * 3 + 4];
        let mut used: isize = 0;
        CFStringGetBytes(
            v,
            CFRange { location: 0, length: take as isize },
            kCFStringEncodingUTF8,
            b'?',
            0,
            buf.as_mut_ptr(),
            buf.len() as isize,
            &mut used,
        );
        buf.truncate(used.max(0) as usize);
        let mut s = String::from_utf8_lossy(&buf).into_owned();
        if len > take {
            s.push('…');
        }
        Some(s)
    }
}

pub fn bool_from(v: CFTypeRef) -> Option<bool> {
    unsafe {
        if v.is_null() || CFGetTypeID(v) != CFBooleanGetTypeID() {
            return None;
        }
        Some(CFBooleanGetValue(v) != 0)
    }
}

pub fn f64_from(v: CFTypeRef) -> Option<f64> {
    unsafe {
        if v.is_null() {
            return None;
        }
        let ty = CFGetTypeID(v);
        if ty == CFBooleanGetTypeID() {
            return Some(if CFBooleanGetValue(v) != 0 { 1.0 } else { 0.0 });
        }
        if ty != CFNumberGetTypeID() {
            return None;
        }
        let mut out: f64 = 0.0;
        CFNumberGetValue(v, kCFNumberFloat64Type, &mut out as *mut f64 as *mut c_void);
        Some(out)
    }
}

pub fn i64_from(v: CFTypeRef) -> Option<i64> {
    unsafe {
        if v.is_null() || CFGetTypeID(v) != CFNumberGetTypeID() {
            return None;
        }
        let mut out: i64 = 0;
        CFNumberGetValue(v, kCFNumberSInt64Type, &mut out as *mut i64 as *mut c_void);
        Some(out)
    }
}

pub fn point_from(v: CFTypeRef) -> Option<CGPoint> {
    unsafe {
        if v.is_null() || CFGetTypeID(v) != AXValueGetTypeID() {
            return None;
        }
        let mut p = CGPoint::default();
        (AXValueGetValue(v, AX_VALUE_CGPOINT, &mut p as *mut CGPoint as *mut c_void) != 0).then_some(p)
    }
}

pub fn size_from(v: CFTypeRef) -> Option<CGSize> {
    unsafe {
        if v.is_null() || CFGetTypeID(v) != AXValueGetTypeID() {
            return None;
        }
        let mut s = CGSize::default();
        (AXValueGetValue(v, AX_VALUE_CGSIZE, &mut s as *mut CGSize as *mut c_void) != 0).then_some(s)
    }
}

pub fn is_array(v: CFTypeRef) -> bool {
    !v.is_null() && unsafe { CFGetTypeID(v) == CFArrayGetTypeID() }
}
