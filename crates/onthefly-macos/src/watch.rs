//! Physical-input watcher: a listen-only CGEventTap on its own thread with
//! its own run loop. The thread exists only while a callback is installed and
//! sleeps in the kernel between events.

use std::cell::Cell;
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;

use onthefly_types::{DesktopError, PermissionKind, UserInput, UserInputCallback};

use crate::ffi::*;
use crate::input::SYNTHETIC_EVENT_TAG;
use crate::keymap::KEY_ESCAPE;

/// Pointer travel (in points) that counts as the user moving the mouse.
const POINTER_DEADBAND: f64 = 4.0;
/// Minimum spacing between callbacks, except Escape which is never dropped.
const MIN_INTERVAL_NS: u64 = 100_000_000;

/// What the tap callback decides to do with one event. Pure, for testing.
#[derive(Default)]
pub(crate) struct Filter {
    anchor: Cell<Option<(f64, f64)>>,
    last_emit_ns: Cell<Option<u64>>,
}

pub(crate) struct RawEvent {
    pub ty: u32,
    pub tagged: bool,
    pub at: (f64, f64),
    pub keycode: i64,
    pub autorepeat: bool,
    pub timestamp_ns: u64,
}

impl Filter {
    pub(crate) fn classify(&self, ev: &RawEvent) -> Option<UserInput> {
        let is_pointer = matches!(ev.ty, EV_MOUSE_MOVED | EV_LEFT_DRAGGED | EV_RIGHT_DRAGGED | EV_OTHER_DRAGGED);
        if ev.tagged {
            // Our own event: remember where it put the pointer so the next
            // physical move is measured from there.
            if is_pointer || matches!(ev.ty, EV_LEFT_DOWN | EV_RIGHT_DOWN | EV_OTHER_DOWN) {
                self.anchor.set(Some(ev.at));
            }
            return None;
        }
        let kind = match ev.ty {
            _ if is_pointer => {
                let Some(anchor) = self.anchor.get() else {
                    self.anchor.set(Some(ev.at));
                    return None;
                };
                let (dx, dy) = (ev.at.0 - anchor.0, ev.at.1 - anchor.1);
                if dx * dx + dy * dy < POINTER_DEADBAND * POINTER_DEADBAND {
                    return None;
                }
                self.anchor.set(Some(ev.at));
                UserInput::Pointer
            }
            EV_LEFT_DOWN | EV_RIGHT_DOWN | EV_OTHER_DOWN | EV_SCROLL => UserInput::Button,
            EV_KEY_DOWN if ev.keycode == KEY_ESCAPE as i64 => {
                // Every distinct press counts (double Escape means stop).
                return (!ev.autorepeat).then_some(UserInput::Escape);
            }
            EV_KEY_DOWN | EV_FLAGS_CHANGED => UserInput::Key,
            _ => return None,
        };
        if let Some(last) = self.last_emit_ns.get()
            && ev.timestamp_ns.wrapping_sub(last) < MIN_INTERVAL_NS
        {
            return None;
        }
        self.last_emit_ns.set(Some(ev.timestamp_ns));
        Some(kind)
    }
}

struct TapState {
    callback: UserInputCallback,
    port: Cell<CFTypeRef>,
    filter: Filter,
    stop: Arc<AtomicBool>,
}

unsafe extern "C" fn tap_callback(_proxy: *mut c_void, ty: u32, event: CGEventRef, user: *mut c_void) -> CGEventRef {
    let state = unsafe { &*(user as *const TapState) };
    if ty == EV_TAP_DISABLED_BY_TIMEOUT || ty == EV_TAP_DISABLED_BY_USER {
        let port = state.port.get();
        if !port.is_null() {
            unsafe { CGEventTapEnable(port, true) };
        }
        return event;
    }
    // Once stopped, no new callback starts.
    if event.is_null() || state.stop.load(Ordering::SeqCst) {
        return event;
    }
    let raw = unsafe {
        let at = CGEventGetLocation(event);
        let is_key = ty == EV_KEY_DOWN;
        RawEvent {
            ty,
            tagged: CGEventGetIntegerValueField(event, FIELD_SOURCE_USER_DATA) == SYNTHETIC_EVENT_TAG,
            at: (at.x, at.y),
            keycode: if is_key { CGEventGetIntegerValueField(event, FIELD_KEYCODE) } else { -1 },
            autorepeat: is_key && CGEventGetIntegerValueField(event, FIELD_KEY_AUTOREPEAT) != 0,
            timestamp_ns: CGEventGetTimestamp(event),
        }
    };
    if let Some(kind) = state.filter.classify(&raw) {
        // A panic must not unwind into CoreGraphics.
        let _ = catch_unwind(AssertUnwindSafe(|| (state.callback)(kind)));
    }
    event
}

/// Handle to the tap thread. Dropping it stops the tap without waiting for
/// the thread, so it is safe to drop while a callback is still running (even
/// one blocked on a lock the dropping thread holds).
pub struct Watcher {
    run_loop: usize,
    stop: Arc<AtomicBool>,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRunLoopPerformBlock(rl: CFRunLoopRef, mode: CFTypeRef, block: &block2::Block<dyn Fn()>);
}

impl Watcher {
    pub fn start(callback: UserInputCallback) -> Result<Watcher, DesktopError> {
        // Without Accessibility the tap cannot be created; asking anyway
        // would only make macOS show an Input Monitoring prompt.
        if !crate::ax::is_trusted() {
            return Err(DesktopError::PermissionMissing(PermissionKind::Accessibility));
        }
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let (ready_tx, ready_rx) = channel::<Result<usize, DesktopError>>();

        let spawned = std::thread::Builder::new()
            .name("onthefly-input-watch".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                let state = Box::new(TapState {
                    callback,
                    port: Cell::new(std::ptr::null()),
                    filter: Filter::default(),
                    stop: thread_stop.clone(),
                });
                let mask: u64 = [
                    EV_MOUSE_MOVED,
                    EV_LEFT_DRAGGED,
                    EV_RIGHT_DRAGGED,
                    EV_OTHER_DRAGGED,
                    EV_LEFT_DOWN,
                    EV_RIGHT_DOWN,
                    EV_OTHER_DOWN,
                    EV_SCROLL,
                    EV_KEY_DOWN,
                    EV_FLAGS_CHANGED,
                ]
                .iter()
                .fold(0, |m, ty| m | 1u64 << ty);
                unsafe {
                    // kCGHeadInsertEventTap = 0, kCGEventTapOptionListenOnly = 1
                    let port = CGEventTapCreate(
                        kCGSessionEventTap,
                        0,
                        1,
                        mask,
                        tap_callback,
                        &*state as *const TapState as *mut c_void,
                    );
                    if port.is_null() {
                        let _ = ready_tx.send(Err(DesktopError::PermissionMissing(PermissionKind::Accessibility)));
                        return;
                    }
                    state.port.set(port);
                    let source = CFMachPortCreateRunLoopSource(std::ptr::null(), port, 0);
                    let run_loop = CFRunLoopGetCurrent();
                    CFRunLoopAddSource(run_loop, source, kCFRunLoopCommonModes);
                    CGEventTapEnable(port, true);
                    CFRetain(run_loop);
                    let _ = ready_tx.send(Ok(run_loop as usize));

                    // Sleeps in mach_msg until an event arrives or we are stopped.
                    while !thread_stop.load(Ordering::SeqCst) {
                        // 2 = kCFRunLoopRunStopped; anything else means the
                        // source is gone, so do not spin.
                        if CFRunLoopRunInMode(kCFRunLoopDefaultMode, 1.0e10, 0) != 2 {
                            break;
                        }
                    }

                    CGEventTapEnable(port, false);
                    CFMachPortInvalidate(port);
                    CFRelease(source);
                    CFRelease(port);
                }
                drop(state);
            });
        // Detached: the thread cleans up after itself when stopped.
        drop(spawned.map_err(|e| DesktopError::Platform(format!("could not start input watcher: {e}")))?);

        match ready_rx.recv() {
            Ok(Ok(run_loop)) => Ok(Watcher { run_loop, stop }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(DesktopError::Platform("input watcher failed to start".into())),
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let run_loop = self.run_loop as CFRunLoopRef;
        // Queued on the tap thread's run loop, so it takes effect even if
        // that thread has not entered the loop yet. Never blocks.
        let stop_loop = block2::RcBlock::new(|| unsafe { CFRunLoopStop(CFRunLoopGetCurrent()) });
        unsafe {
            CFRunLoopPerformBlock(run_loop, kCFRunLoopDefaultMode, &stop_loop);
            CFRunLoopWakeUp(run_loop);
            CFRelease(run_loop);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(ty: u32, at: (f64, f64), ms: u64) -> RawEvent {
        RawEvent { ty, tagged: false, at, keycode: -1, autorepeat: false, timestamp_ns: ms * 1_000_000 }
    }
    fn key(code: u16, ms: u64) -> RawEvent {
        RawEvent { keycode: code as i64, ..ev(EV_KEY_DOWN, (0.0, 0.0), ms) }
    }

    #[test]
    fn pointer_deadband() {
        let f = Filter::default();
        assert_eq!(f.classify(&ev(EV_MOUSE_MOVED, (100.0, 100.0), 0)), None);
        assert_eq!(f.classify(&ev(EV_MOUSE_MOVED, (102.0, 101.0), 10)), None);
        assert_eq!(f.classify(&ev(EV_MOUSE_MOVED, (105.0, 100.0), 20)), Some(UserInput::Pointer));
    }

    #[test]
    fn our_own_events_are_ignored_and_reset_the_anchor() {
        let f = Filter::default();
        assert_eq!(f.classify(&ev(EV_MOUSE_MOVED, (0.0, 0.0), 0)), None);
        let synthetic = RawEvent { tagged: true, ..ev(EV_MOUSE_MOVED, (500.0, 500.0), 10) };
        assert_eq!(f.classify(&synthetic), None);
        let click = RawEvent { tagged: true, ..ev(EV_LEFT_DOWN, (500.0, 500.0), 20) };
        assert_eq!(f.classify(&click), None);
        let typed = RawEvent { tagged: true, ..key(0, 25) };
        assert_eq!(f.classify(&typed), None);
        // A tiny physical wobble after our jump is not "the user moved".
        assert_eq!(f.classify(&ev(EV_MOUSE_MOVED, (501.0, 500.0), 30)), None);
        assert_eq!(f.classify(&ev(EV_MOUSE_MOVED, (510.0, 500.0), 40)), Some(UserInput::Pointer));
    }

    #[test]
    fn coalesces_to_ten_per_second() {
        let f = Filter::default();
        let mut emitted = 0;
        for ms in 0..1000 {
            if f.classify(&key(0, ms)).is_some() {
                emitted += 1;
            }
        }
        assert_eq!(emitted, 10);
        assert_eq!(f.classify(&ev(EV_LEFT_DOWN, (0.0, 0.0), 950)), None);
        assert_eq!(f.classify(&ev(EV_SCROLL, (0.0, 0.0), 1100)), Some(UserInput::Button));
    }

    #[test]
    fn escape_is_never_coalesced_but_ignores_autorepeat() {
        let f = Filter::default();
        assert_eq!(f.classify(&key(0, 0)), Some(UserInput::Key));
        assert_eq!(f.classify(&key(KEY_ESCAPE, 5)), Some(UserInput::Escape));
        assert_eq!(f.classify(&key(KEY_ESCAPE, 60)), Some(UserInput::Escape));
        let held = RawEvent { autorepeat: true, ..key(KEY_ESCAPE, 70) };
        assert_eq!(f.classify(&held), None);
        assert_eq!(f.classify(&ev(EV_FLAGS_CHANGED, (0.0, 0.0), 500)), Some(UserInput::Key));
    }
}
