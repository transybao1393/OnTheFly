//! Watching the user's own mouse and keyboard with low-level hooks.
//!
//! The hooks exist only while a callback is installed. Windows calls a
//! low-level hook on the thread that installed it, from inside that thread's
//! message loop, and holds up the input event until the hook returns. So the
//! hook procedures only filter (our own tagged events, deadband, rate limit)
//! and push to a bounded queue; a second thread runs the callback.

use std::cell::RefCell;
use std::sync::mpsc;
use std::thread::JoinHandle;

use onthefly_types::{DesktopError, UserInput, UserInputCallback};
use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, PeekMessageW,
    PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP,
    WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT, WM_RBUTTONDOWN,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WM_USER, WM_XBUTTONDOWN,
};
use windows::core::PCWSTR;

use super::platform;
use crate::logic::{Coalescer, INPUT_TAG, RawInput, vk};

/// Reports waiting for the callback thread. Reports are already rate-limited,
/// so this only fills if the callback itself is stuck; extra ones are dropped.
const QUEUE: usize = 32;

struct HookContext {
    reports: mpsc::SyncSender<UserInput>,
    coalescer: Coalescer,
}

thread_local! {
    /// Set on the hook thread only, for exactly as long as the hooks exist.
    static CONTEXT: RefCell<Option<HookContext>> = const { RefCell::new(None) };
}

/// Running hooks. Dropping it without `stop` leaves them running.
pub struct Watcher {
    thread_id: u32,
    hook_thread: JoinHandle<()>,
}

impl Watcher {
    pub fn start(callback: UserInputCallback) -> Result<Self, DesktopError> {
        let (reports, queue) = mpsc::sync_channel::<UserInput>(QUEUE);

        // Runs the callback. Ends by itself when the hook thread exits and
        // drops the sending side, so it is never joined (the callback may be
        // the very code that asks us to stop).
        std::thread::Builder::new()
            .name("onthefly-input-dispatch".into())
            .spawn(move || {
                for input in queue {
                    callback(input);
                }
            })
            .map_err(|e| platform("could not start the input dispatch thread", e))?;

        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<u32, String>>(1);
        let hook_thread = std::thread::Builder::new()
            .name("onthefly-hooks".into())
            .spawn(move || hook_thread_main(reports, ready_tx))
            .map_err(|e| platform("could not start the input hook thread", e))?;

        match ready_rx.recv() {
            Ok(Ok(thread_id)) => Ok(Self { thread_id, hook_thread }),
            Ok(Err(message)) => {
                let _ = hook_thread.join();
                Err(DesktopError::Platform(message))
            }
            Err(_) => Err(DesktopError::Platform("the input hook thread exited during start-up".into())),
        }
    }

    /// Remove the hooks and end both threads.
    pub fn stop(self) {
        // SAFETY: posting a thread message has no memory-safety conditions.
        // The thread's queue exists: it was created before `start` returned.
        let posted = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if posted.is_ok() {
            // Quick: the loop only ever runs our two short hook procedures.
            let _ = self.hook_thread.join();
        }
    }
}

fn hook_thread_main(reports: mpsc::SyncSender<UserInput>, ready: mpsc::SyncSender<Result<u32, String>>) {
    // SAFETY: standard hook set-up and message loop. The hook procedures are
    // `extern "system"` functions with the required signature and are
    // removed before this function returns.
    unsafe {
        // Force the message queue into existence so WM_QUIT can be posted
        // as soon as `start` returns.
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);

        CONTEXT.with(|c| *c.borrow_mut() = Some(HookContext { reports, coalescer: Coalescer::new() }));

        let module = GetModuleHandleW(PCWSTR::null()).ok().map(|m| HINSTANCE(m.0));
        let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), module, 0);
        let keyboard = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), module, 0);

        match (&mouse, &keyboard) {
            (Ok(_), Ok(_)) => {
                let _ = ready.send(Ok(GetCurrentThreadId()));
                // Blocks in the kernel between events: no CPU while the user
                // is idle. Returns 0 on WM_QUIT and -1 on error.
                while GetMessageW(&mut msg, None, 0, 0).0 > 0 {}
            }
            (Err(e), _) | (_, Err(e)) => {
                let _ = ready.send(Err(format!("could not install the input hooks: {e}")));
            }
        }

        if let Ok(hook) = mouse {
            let _ = UnhookWindowsHookEx(hook);
        }
        if let Ok(hook) = keyboard {
            let _ = UnhookWindowsHookEx(hook);
        }
        // Dropping the sender ends the dispatch thread.
        CONTEXT.with(|c| c.borrow_mut().take());
    }
}

/// Runs on the hook thread, inside the hook. Must not block or panic.
fn report(time_ms: u32, raw: RawInput) {
    let _ = CONTEXT.try_with(|c| {
        if let Ok(mut guard) = c.try_borrow_mut()
            && let Some(ctx) = guard.as_mut()
                && let Some(input) = ctx.coalescer.feed(time_ms, raw) {
                    // Never blocks; a full queue drops the report.
                    let _ = ctx.reports.try_send(input);
                }
    });
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam.0 != 0 {
        // SAFETY: for HC_ACTION, lparam points at a MSLLHOOKSTRUCT that is
        // valid for the duration of this call.
        let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        if info.dwExtraInfo != INPUT_TAG {
            let raw = match wparam.0 as u32 {
                WM_MOUSEMOVE => Some(RawInput::Move { x: info.pt.x, y: info.pt.y }),
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN | WM_MOUSEWHEEL
                | WM_MOUSEHWHEEL => Some(RawInput::Button),
                _ => None,
            };
            if let Some(raw) = raw {
                report(info.time, raw);
            }
        }
    }
    // SAFETY: passing the event on unchanged, as every hook must.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam.0 != 0 {
        // SAFETY: for HC_ACTION, lparam points at a KBDLLHOOKSTRUCT that is
        // valid for the duration of this call.
        let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if info.dwExtraInfo != INPUT_TAG {
            let escape = info.vkCode == vk::ESCAPE as u32;
            let raw = match wparam.0 as u32 {
                WM_KEYDOWN | WM_SYSKEYDOWN => Some(RawInput::KeyDown { escape }),
                WM_KEYUP | WM_SYSKEYUP => Some(RawInput::KeyUp { escape }),
                _ => None,
            };
            if let Some(raw) = raw {
                report(info.time, raw);
            }
        }
    }
    // SAFETY: passing the event on unchanged, as every hook must.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}
