//! Microphone permission, queried without ever opening the microphone.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MicPermission {
    Granted,
    /// Refused by the user or blocked by a device policy. Recording will not
    /// work until it is changed in the system settings.
    Denied,
    /// macOS has not asked yet. It asks the first time recording starts, or
    /// when `request_microphone_permission` is called.
    NotDetermined,
    /// This platform has no cheap query (Windows in this version). Recording
    /// reports `PermissionDenied` if the system refuses.
    Unknown,
}

#[cfg(target_os = "macos")]
mod imp {
    use super::MicPermission;
    use block2::RcBlock;
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{class, msg_send};
    use std::sync::Mutex;

    #[link(name = "AVFoundation", kind = "framework")]
    unsafe extern "C" {
        /// `AVMediaType` (an `NSString *`) for audio.
        static AVMediaTypeAudio: *const AnyObject;
    }

    pub fn status() -> MicPermission {
        // AVAuthorizationStatus: 0 not determined, 1 restricted, 2 denied,
        // 3 authorised. A plain class-method call with no side effects.
        let raw: isize = unsafe { msg_send![class!(AVCaptureDevice), authorizationStatusForMediaType: AVMediaTypeAudio] };
        match raw {
            3 => MicPermission::Granted,
            0 => MicPermission::NotDetermined,
            _ => MicPermission::Denied,
        }
    }

    pub async fn request() -> MicPermission {
        if status() != MicPermission::NotDetermined {
            return status();
        }
        let (tx, rx) = tokio::sync::oneshot::channel::<bool>();
        let tx = Mutex::new(Some(tx));
        // The system calls the block once, on an arbitrary queue, after the
        // user answers the prompt.
        let block = RcBlock::new(move |granted: Bool| {
            if let Some(tx) = tx.lock().ok().and_then(|mut slot| slot.take()) {
                let _ = tx.send(granted.as_bool());
            }
        });
        unsafe {
            let _: () = msg_send![class!(AVCaptureDevice), requestAccessForMediaType: AVMediaTypeAudio, completionHandler: &*block];
        }
        match rx.await {
            Ok(true) => MicPermission::Granted,
            Ok(false) => MicPermission::Denied,
            Err(_) => status(),
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use super::MicPermission;

    pub fn status() -> MicPermission {
        MicPermission::Unknown
    }

    pub async fn request() -> MicPermission {
        MicPermission::Unknown
    }
}

pub(crate) use imp::{request, status};
