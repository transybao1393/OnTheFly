//! A small diagnostic log, written to `onthefly.log` in the app's data
//! folder. It records what happened and when (key presses of our own
//! shortcuts, recordings, errors) in numbers and short labels. It never
//! records audio, transcripts, prompts or anything typed.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

static LOG: OnceLock<Mutex<File>> = OnceLock::new();

/// Larger than this at start-up and the log starts again from empty.
const MAX_BYTES: u64 = 512 * 1024;

pub fn init(data_dir: &Path) {
    let path = data_dir.join("onthefly.log");
    let _ = std::fs::create_dir_all(data_dir);
    let too_big = std::fs::metadata(&path).is_ok_and(|m| m.len() > MAX_BYTES);
    let file = OpenOptions::new().create(true).append(!too_big).write(true).truncate(too_big).open(&path);
    if let Ok(file) = file {
        let _ = LOG.set(Mutex::new(file));
        write(format_args!("---- OnTheFly {} started, pid {}", env!("CARGO_PKG_VERSION"), std::process::id()));
    }
}

pub fn write(message: std::fmt::Arguments) {
    let Some(log) = LOG.get() else { return };
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = now.as_secs();
    let (h, m, s, ms) = ((secs / 3600) % 24, (secs / 60) % 60, secs % 60, now.subsec_millis());
    if let Ok(mut file) = log.lock() {
        let _ = writeln!(file, "{h:02}:{m:02}:{s:02}.{ms:03}Z {message}");
    }
}

/// `trace!("voice: started in {} ms", n)`
#[macro_export]
macro_rules! trace {
    ($($arg:tt)*) => { $crate::trace::write(format_args!($($arg)*)) };
}
