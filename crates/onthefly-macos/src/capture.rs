//! On-demand screenshot of one display through ScreenCaptureKit
//! (`SCScreenshotManager`, macOS 14+). The window server does the downscale,
//! ImageIO does the JPEG, so we never hold a full-resolution buffer.
//!
//! ScreenCaptureKit is loaded with `dlopen` on first use instead of being
//! linked, so the app still launches on systems that lack it and pays nothing
//! until the first screenshot.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::Once;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::time::Duration;

use block2::RcBlock;
use objc2::msg_send;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject};
use onthefly_types::{DesktopError, PermissionKind};

use crate::ffi::*;

#[link(name = "Foundation", kind = "framework")]
unsafe extern "C" {}

unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
}

const CAPTURE_TIMEOUT: Duration = Duration::from_secs(5);
/// SCStreamErrorUserDeclined: no Screen Recording permission.
const SC_ERROR_USER_DECLINED: isize = -3801;

fn class(name: &CStr) -> Option<&'static AnyClass> {
    static LOAD: Once = Once::new();
    LOAD.call_once(|| unsafe {
        dlopen(c"/System/Library/Frameworks/ScreenCaptureKit.framework/ScreenCaptureKit".as_ptr(), 1);
    });
    AnyClass::get(name)
}

/// A retained CGImage that is released if nobody collects it.
struct OwnedImage(CGImageRef);
unsafe impl Send for OwnedImage {}
impl Drop for OwnedImage {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}

type CaptureResult = Result<OwnedImage, DesktopError>;

/// A capture that is in flight. Call [`Pending::finish`] to wait for it.
pub struct Pending {
    rx: Receiver<CaptureResult>,
}

pub struct Jpeg {
    pub base64: String,
    pub width: u32,
    pub height: u32,
}

unsafe fn describe(error: *mut AnyObject) -> DesktopError {
    if error.is_null() {
        return DesktopError::Platform("screen capture failed".into());
    }
    unsafe {
        let code: isize = msg_send![error, code];
        if code == SC_ERROR_USER_DECLINED {
            return DesktopError::PermissionMissing(PermissionKind::ScreenRecording);
        }
        let desc: *mut AnyObject = msg_send![error, localizedDescription];
        let text = if desc.is_null() {
            String::new()
        } else {
            let utf8: *const c_char = msg_send![desc, UTF8String];
            if utf8.is_null() { String::new() } else { CStr::from_ptr(utf8).to_string_lossy().into_owned() }
        };
        DesktopError::Platform(format!("screen capture failed ({code}): {text}"))
    }
}

/// Start capturing `display_id` scaled to `width` x `height`, leaving out
/// every window owned by `own_pid`. Returns immediately; the work happens on
/// ScreenCaptureKit's queues.
pub fn start(display_id: u32, width: u32, height: u32, own_pid: i32) -> Result<Pending, DesktopError> {
    let missing = || DesktopError::Platform("screenshots need macOS 14 or later (ScreenCaptureKit)".into());
    let content_cls = class(c"SCShareableContent").ok_or_else(missing)?;
    let filter_cls = class(c"SCContentFilter").ok_or_else(missing)?;
    let config_cls = class(c"SCStreamConfiguration").ok_or_else(missing)?;
    let manager_cls = class(c"SCScreenshotManager").ok_or_else(missing)?;
    let array_cls = AnyClass::get(c"NSArray").ok_or_else(missing)?;

    let (tx, rx) = sync_channel::<CaptureResult>(1);
    let tx_image: SyncSender<CaptureResult> = tx.clone();

    let on_image = RcBlock::new(move |image: *mut c_void, error: *mut AnyObject| {
        let result = if image.is_null() {
            Err(unsafe { describe(error) })
        } else {
            unsafe { CFRetain(image) };
            Ok(OwnedImage(image))
        };
        let _ = tx_image.try_send(result);
    });

    let on_content = RcBlock::new(move |content: *mut AnyObject, error: *mut AnyObject| {
        if content.is_null() {
            let _ = tx.try_send(Err(unsafe { describe(error) }));
            return;
        }
        unsafe {
            let displays: *mut AnyObject = msg_send![content, displays];
            let count: usize = msg_send![displays, count];
            let mut display: *mut AnyObject = std::ptr::null_mut();
            for i in 0..count {
                let d: *mut AnyObject = msg_send![displays, objectAtIndex: i];
                let id: u32 = msg_send![d, displayID];
                if id == display_id {
                    display = d;
                    break;
                }
            }
            if display.is_null() {
                let _ = tx.try_send(Err(DesktopError::Platform("main display not available for capture".into())));
                return;
            }

            let apps: *mut AnyObject = msg_send![content, applications];
            let count: usize = msg_send![apps, count];
            let mut own: *mut AnyObject = std::ptr::null_mut();
            for i in 0..count {
                let app: *mut AnyObject = msg_send![apps, objectAtIndex: i];
                let pid: i32 = msg_send![app, processID];
                if pid == own_pid {
                    own = app;
                    break;
                }
            }
            let empty: Retained<AnyObject> = msg_send![array_cls, array];
            let excluded: Retained<AnyObject> =
                if own.is_null() { empty.clone() } else { msg_send![array_cls, arrayWithObject: own] };

            let alloc: Allocated<AnyObject> = msg_send![filter_cls, alloc];
            let filter: Retained<AnyObject> = msg_send![
                alloc,
                initWithDisplay: display,
                excludingApplications: &*excluded,
                exceptingWindows: &*empty
            ];
            let config: Retained<AnyObject> = msg_send![config_cls, new];
            let _: () = msg_send![&*config, setWidth: width as usize];
            let _: () = msg_send![&*config, setHeight: height as usize];
            let _: () = msg_send![&*config, setShowsCursor: true];
            let _: () = msg_send![
                manager_cls,
                captureImageWithFilter: &*filter,
                configuration: &*config,
                completionHandler: &*on_image
            ];
        }
    });

    unsafe {
        let _: () = msg_send![
            content_cls,
            getShareableContentExcludingDesktopWindows: false,
            onScreenWindowsOnly: true,
            completionHandler: &*on_content
        ];
    }
    Ok(Pending { rx })
}

impl Pending {
    /// Wait for the image and encode it. The CGImage and the JPEG bytes are
    /// freed before this returns; only the base64 string survives.
    pub fn finish(self, quality: f64) -> Result<Jpeg, DesktopError> {
        let image = match self.rx.recv_timeout(CAPTURE_TIMEOUT) {
            Ok(result) => result?,
            Err(RecvTimeoutError::Timeout) => return Err(DesktopError::Platform("screen capture timed out".into())),
            Err(RecvTimeoutError::Disconnected) => {
                return Err(DesktopError::Platform("screen capture was cancelled".into()));
            }
        };
        encode_jpeg(&image, quality)
    }
}

fn encode_jpeg(image: &OwnedImage, quality: f64) -> Result<Jpeg, DesktopError> {
    let fail = || DesktopError::Platform("JPEG encoding failed".into());
    unsafe {
        let width = CGImageGetWidth(image.0) as u32;
        let height = CGImageGetHeight(image.0) as u32;
        let data = Cf::owned(CFDataCreateMutable(std::ptr::null(), 0)).ok_or_else(fail)?;
        let ty = cfstr("public.jpeg");
        let dest = Cf::owned(CGImageDestinationCreateWithData(data.as_ptr(), ty.as_ptr(), 1, std::ptr::null()))
            .ok_or_else(fail)?;
        let number = Cf::owned(CFNumberCreate(
            std::ptr::null(),
            kCFNumberFloat64Type,
            &quality as *const f64 as *const c_void,
        ))
        .ok_or_else(fail)?;
        let keys = [kCGImageDestinationLossyCompressionQuality];
        let values = [number.as_ptr()];
        let props = Cf::owned(CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        ))
        .ok_or_else(fail)?;
        CGImageDestinationAddImage(dest.as_ptr(), image.0, props.as_ptr());
        if !CGImageDestinationFinalize(dest.as_ptr()) {
            return Err(fail());
        }
        let len = CFDataGetLength(data.as_ptr()).max(0) as usize;
        let ptr = CFDataGetBytePtr(data.as_ptr());
        if ptr.is_null() || len == 0 {
            return Err(fail());
        }
        let base64 = base64_encode(std::slice::from_raw_parts(ptr, len));
        Ok(Jpeg { base64, width, height })
    }
}

/// Standard base64 with padding.
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let n = (chunk[0] as u32) << 16
            | (*chunk.get(1).unwrap_or(&0) as u32) << 8
            | *chunk.get(2).unwrap_or(&0) as u32;
        out.push(TABLE[(n >> 18) as usize & 63]);
        out.push(TABLE[(n >> 12) as usize & 63]);
        out.push(if chunk.len() > 1 { TABLE[(n >> 6) as usize & 63] } else { b'=' });
        out.push(if chunk.len() > 2 { TABLE[n as usize & 63] } else { b'=' });
    }
    // Only ASCII was pushed.
    unsafe { String::from_utf8_unchecked(out) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc4648_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64_encode(&[0xff, 0xfe, 0xfd]), "//79");
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGColorSpaceCreateDeviceRGB() -> CFTypeRef;
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bits: usize,
            bytes_per_row: usize,
            space: CFTypeRef,
            info: u32,
        ) -> CFTypeRef;
        fn CGBitmapContextCreateImage(ctx: CFTypeRef) -> CGImageRef;
    }

    /// Encodes a synthetic image: needs no permission.
    #[test]
    fn encodes_a_cgimage_as_jpeg() {
        let image = unsafe {
            let space = Cf::owned(CGColorSpaceCreateDeviceRGB()).unwrap();
            // kCGImageAlphaNoneSkipLast
            let ctx = Cf::owned(CGBitmapContextCreate(std::ptr::null_mut(), 64, 48, 8, 0, space.as_ptr(), 5)).unwrap();
            let image = CGBitmapContextCreateImage(ctx.as_ptr());
            assert!(!image.is_null());
            OwnedImage(image)
        };
        let jpeg = encode_jpeg(&image, 0.75).unwrap();
        assert_eq!((jpeg.width, jpeg.height), (64, 48));
        // JPEG magic FF D8 FF in base64.
        assert!(jpeg.base64.starts_with("/9j/"), "{}", &jpeg.base64[..8]);
    }

    /// The ScreenCaptureKit classes and selectors we message exist on this
    /// system. Captures nothing and triggers no permission prompt.
    #[test]
    fn screencapturekit_api_is_present() {
        use objc2::sel;
        let content = class(c"SCShareableContent").expect("SCShareableContent");
        let filter = class(c"SCContentFilter").expect("SCContentFilter");
        let config = class(c"SCStreamConfiguration").expect("SCStreamConfiguration");
        let manager = class(c"SCScreenshotManager").expect("SCScreenshotManager");
        let display = class(c"SCDisplay").expect("SCDisplay");
        let app = class(c"SCRunningApplication").expect("SCRunningApplication");
        assert!(content
            .class_method(sel!(getShareableContentExcludingDesktopWindows:onScreenWindowsOnly:completionHandler:))
            .is_some());
        assert!(manager.class_method(sel!(captureImageWithFilter:configuration:completionHandler:)).is_some());
        assert!(filter.instance_method(sel!(initWithDisplay:excludingApplications:exceptingWindows:)).is_some());
        assert!(content.instance_method(sel!(displays)).is_some());
        assert!(content.instance_method(sel!(applications)).is_some());
        assert!(display.instance_method(sel!(displayID)).is_some());
        assert!(app.instance_method(sel!(processID)).is_some());

        // Message signatures are checked by objc2 in debug builds.
        unsafe {
            let cfg: Retained<AnyObject> = msg_send![config, new];
            let _: () = msg_send![&*cfg, setWidth: 1568usize];
            let _: () = msg_send![&*cfg, setHeight: 882usize];
            let _: () = msg_send![&*cfg, setShowsCursor: true];
            let w: usize = msg_send![&*cfg, width];
            assert_eq!(w, 1568);
            let arrays = AnyClass::get(c"NSArray").unwrap();
            let empty: Retained<AnyObject> = msg_send![arrays, array];
            let one: Retained<AnyObject> = msg_send![arrays, arrayWithObject: &*cfg];
            let n: usize = msg_send![&*one, count];
            let first: *mut AnyObject = msg_send![&*one, objectAtIndex: 0usize];
            assert_eq!((n, first.is_null()), (1, false));
            let n: usize = msg_send![&*empty, count];
            assert_eq!(n, 0);
        }
    }
}
