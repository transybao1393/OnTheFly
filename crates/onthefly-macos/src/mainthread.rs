//! Run a short closure on the main thread. A few Carbon text-input calls
//! (TIS*) abort the process when called anywhere else.

use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::sync_channel;
use std::time::Duration;

unsafe extern "C" {
    static _dispatch_main_q: c_void;
    fn dispatch_async_f(queue: *const c_void, context: *mut c_void, work: extern "C" fn(*mut c_void));
    fn pthread_main_np() -> i32;
}

/// Set while a job sits undelivered: the main thread is not servicing its
/// queue (a command-line tool, or a test), so do not queue more or wait again.
static MAIN_STUCK: AtomicBool = AtomicBool::new(false);

type Job = Box<dyn FnOnce() + Send>;

extern "C" fn trampoline(context: *mut c_void) {
    let job = unsafe { Box::from_raw(context as *mut Job) };
    let _ = catch_unwind(AssertUnwindSafe(job));
}

/// Run `f` on the main thread and wait for it, at most `timeout`. `None` if
/// the main thread did not get to it in time; `f` is then never run.
pub fn on_main<R: Send + 'static>(timeout: Duration, f: impl FnOnce() -> R + Send + 'static) -> Option<R> {
    if unsafe { pthread_main_np() } != 0 {
        return Some(f());
    }
    if MAIN_STUCK.load(Ordering::SeqCst) {
        return None;
    }
    let (tx, rx) = sync_channel::<R>(1);
    let abandoned = Arc::new(AtomicBool::new(false));
    let flag = abandoned.clone();
    let job: Job = Box::new(move || {
        MAIN_STUCK.store(false, Ordering::SeqCst);
        if !flag.load(Ordering::SeqCst) {
            let _ = tx.send(f());
        }
    });
    let context = Box::into_raw(Box::new(job)) as *mut c_void;
    unsafe { dispatch_async_f(&raw const _dispatch_main_q, context, trampoline) };
    match rx.recv_timeout(timeout) {
        Ok(result) => Some(result),
        Err(_) => {
            abandoned.store(true, Ordering::SeqCst);
            MAIN_STUCK.store(true, Ordering::SeqCst);
            None
        }
    }
}
