//! The active keyboard layout: which key produces which character, and
//! whether an input method (Telex, VNI, Pinyin...) sits on top of it.
//!
//! Chords such as cmd+a must press the key that carries "a" on the user's
//! layout (AZERTY, Dvorak...), not the US position. With an input method
//! active macOS still has an underlying Latin layout, and that is the one
//! `TISCopyCurrentKeyboardLayoutInputSource` reports, so chords are correct
//! under Telex/VNI too.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::ffi::*;
use crate::mainthread::on_main;

pub type KeyMap = HashMap<char, (u16, bool)>;

const MAIN_TIMEOUT: Duration = Duration::from_millis(150);

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    static kTISPropertyUnicodeKeyLayoutData: CFStringRef;
    static kTISPropertyInputSourceID: CFStringRef;
    static kTISPropertyInputSourceType: CFStringRef;
    static kTISTypeKeyboardLayout: CFStringRef;
    fn TISCopyCurrentKeyboardInputSource() -> CFTypeRef;
    fn TISCopyCurrentKeyboardLayoutInputSource() -> CFTypeRef;
    fn TISCopyCurrentASCIICapableKeyboardLayoutInputSource() -> CFTypeRef;
    fn TISGetInputSourceProperty(source: CFTypeRef, key: CFStringRef) -> *const c_void;
    fn TISSelectInputSource(source: CFTypeRef) -> i32;
    fn LMGetKbdType() -> u8;
    fn UCKeyTranslate(
        layout: *const u8,
        keycode: u16,
        action: u16,
        modifiers: u32,
        keyboard_type: u32,
        options: u32,
        dead_key_state: *mut u32,
        max_len: usize,
        actual_len: *mut usize,
        out: *mut u16,
    ) -> i32;
}

/// What the keyboard is set to right now.
#[derive(Debug, Clone, Default)]
pub struct InputState {
    /// Selected input source, e.g. "com.apple.keylayout.ABC" or
    /// "com.apple.inputmethod.VietnameseIM.VietnameseTelex".
    pub source_id: String,
    /// False when an input method is composing on top of the layout.
    pub plain_layout: bool,
    /// The underlying keyboard layout.
    pub layout_id: String,
    pub keys: Arc<KeyMap>,
}

static CACHE: Mutex<Option<(String, Arc<KeyMap>)>> = Mutex::new(None);

/// Keys that carry characters on the main block of the keyboard (no keypad,
/// no Return/Tab/Space/Delete).
fn printable_keycodes() -> impl Iterator<Item = u16> {
    (0u16..=50).filter(|c| !matches!(c, 36 | 48 | 49 | 51))
}

/// Build the character table from a `(keycode, shift) -> char` function.
/// Unshifted positions win over shifted ones, lower key codes over higher.
pub fn build_key_map(translate: impl Fn(u16, bool) -> Option<char>) -> KeyMap {
    let mut map = KeyMap::new();
    for shift in [false, true] {
        for code in printable_keycodes() {
            if let Some(c) = translate(code, shift) {
                if c.is_control() || c.is_whitespace() {
                    continue;
                }
                map.entry(c).or_insert((code, shift));
            }
        }
    }
    map
}

fn translate_with(layout: &[u8], keyboard_type: u32, code: u16, shift: bool) -> Option<char> {
    let mut dead: u32 = 0;
    let mut len: usize = 0;
    let mut out = [0u16; 4];
    // kUCKeyActionDisplay = 3, shift = shiftKey >> 8 = 2, kUCKeyTranslateNoDeadKeysMask = 1
    let status = unsafe {
        UCKeyTranslate(
            layout.as_ptr(),
            code,
            3,
            if shift { 2 } else { 0 },
            keyboard_type,
            1,
            &mut dead,
            out.len(),
            &mut len,
            out.as_mut_ptr(),
        )
    };
    if status != 0 || len == 0 {
        return None;
    }
    let mut chars = char::decode_utf16(out[..len.min(out.len())].iter().copied());
    match (chars.next(), chars.next()) {
        (Some(Ok(c)), None) => Some(c),
        _ => None,
    }
}

struct Raw {
    source_id: String,
    plain_layout: bool,
    layout_id: String,
    /// Layout bytes and keyboard type, only when the layout is not the cached one.
    data: Option<(Vec<u8>, u32)>,
}

/// Must run on the main thread.
fn read_on_main(cached_layout: Option<String>) -> Raw {
    unsafe {
        let prop_string = |source: CFTypeRef, key: CFStringRef| {
            if source.is_null() { None } else { string_from(TISGetInputSourceProperty(source, key), 200) }
        };
        let current = Cf::owned(TISCopyCurrentKeyboardInputSource());
        let cur = current.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
        let source_id = prop_string(cur, kTISPropertyInputSourceID).unwrap_or_default();
        let ty = if cur.is_null() { std::ptr::null() } else { TISGetInputSourceProperty(cur, kTISPropertyInputSourceType) };
        let plain_layout = !ty.is_null() && CFEqual(ty, kTISTypeKeyboardLayout) != 0;

        let mut layout = Cf::owned(TISCopyCurrentKeyboardLayoutInputSource());
        let mut bytes = layout
            .as_ref()
            .map_or(std::ptr::null(), |l| TISGetInputSourceProperty(l.as_ptr(), kTISPropertyUnicodeKeyLayoutData));
        if bytes.is_null() {
            // Some layouts carry no Unicode data: use the Latin one beside them.
            layout = Cf::owned(TISCopyCurrentASCIICapableKeyboardLayoutInputSource());
            bytes = layout
                .as_ref()
                .map_or(std::ptr::null(), |l| TISGetInputSourceProperty(l.as_ptr(), kTISPropertyUnicodeKeyLayoutData));
        }
        let layout_id = layout
            .as_ref()
            .and_then(|l| prop_string(l.as_ptr(), kTISPropertyInputSourceID))
            .unwrap_or_default();
        let data = if bytes.is_null() || cached_layout.as_deref() == Some(layout_id.as_str()) {
            None
        } else {
            let len = CFDataGetLength(bytes).max(0) as usize;
            let ptr = CFDataGetBytePtr(bytes);
            (!ptr.is_null() && len > 0)
                .then(|| (std::slice::from_raw_parts(ptr, len).to_vec(), LMGetKbdType() as u32))
        };
        Raw { source_id, plain_layout, layout_id, data }
    }
}

/// The current input state, or `None` when the main thread cannot be reached
/// (callers then fall back to the US table). Costs one hop to the main
/// thread; the character table is rebuilt only when the layout changed.
pub fn current() -> Option<InputState> {
    let cached_id = CACHE.lock().unwrap().as_ref().map(|(id, _)| id.clone());
    let raw = on_main(MAIN_TIMEOUT, move || read_on_main(cached_id))?;
    let mut cache = CACHE.lock().unwrap();
    if let Some((bytes, keyboard_type)) = raw.data {
        let map = build_key_map(|code, shift| translate_with(&bytes, keyboard_type, code, shift));
        *cache = Some((raw.layout_id.clone(), Arc::new(map)));
    }
    let keys = match cache.as_ref() {
        Some((id, map)) if *id == raw.layout_id => map.clone(),
        _ => Arc::new(KeyMap::new()),
    };
    Some(InputState { source_id: raw.source_id, plain_layout: raw.plain_layout, layout_id: raw.layout_id, keys })
}

/// Restores the user's input source when dropped.
pub struct LayoutSwitch {
    previous: Option<Cf>,
}

impl LayoutSwitch {
    pub fn switched(&self) -> bool {
        self.previous.is_some()
    }
}

impl Drop for LayoutSwitch {
    fn drop(&mut self) {
        if let Some(previous) = self.previous.take() {
            // Give it longer than usual: not restoring would leave the user
            // on the wrong input source.
            let _ = on_main(Duration::from_secs(2), move || unsafe {
                TISSelectInputSource(previous.as_ptr());
            });
        }
    }
}

/// If an input method is selected, switch to the plain Latin layout until the
/// returned guard is dropped, so that literal text is not re-composed (Telex
/// would turn "as" into "á"). Does nothing when a plain layout is active or
/// the main thread cannot be reached.
pub fn suspend_input_method() -> LayoutSwitch {
    let previous = on_main(MAIN_TIMEOUT, || unsafe {
        let current = Cf::owned(TISCopyCurrentKeyboardInputSource())?;
        let ty = TISGetInputSourceProperty(current.as_ptr(), kTISPropertyInputSourceType);
        if !ty.is_null() && CFEqual(ty, kTISTypeKeyboardLayout) != 0 {
            return None;
        }
        let ascii = Cf::owned(TISCopyCurrentASCIICapableKeyboardLayoutInputSource())?;
        (TISSelectInputSource(ascii.as_ptr()) == 0).then_some(current)
    })
    .flatten();
    LayoutSwitch { previous }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::char_keycode;

    #[test]
    fn builds_the_us_table() {
        // A fake layout that is exactly the ANSI table.
        let us = "asdfhgzxcv?bqweryt123465=97-80]ou[ip?lj'k;\\,/nm.??`";
        let map = build_key_map(|code, shift| {
            let c = us.chars().nth(code as usize).filter(|c| *c != '?')?;
            Some(if shift { c.to_ascii_uppercase() } else { c }).filter(|x| !shift || *x != c)
        });
        for c in "abcxyz0123456789-=[];',./`".chars() {
            assert_eq!(map.get(&c).copied(), char_keycode(c), "{c}");
        }
        assert_eq!(map.get(&'A'), Some(&(0, true)));
    }

    #[test]
    fn other_layouts_move_keys() {
        // AZERTY-like: the A and Q keys are swapped, digits need Shift.
        let map = build_key_map(|code, shift| match (code, shift) {
            (0, false) => Some('q'),
            (12, false) => Some('a'),
            (18, false) => Some('&'),
            (18, true) => Some('1'),
            (36 | 48 | 49 | 51, _) => Some('x'),
            _ => None,
        });
        assert_eq!(map.get(&'a'), Some(&(12, false)));
        assert_eq!(map.get(&'q'), Some(&(0, false)));
        assert_eq!(map.get(&'1'), Some(&(18, true)));
        assert_eq!(map.get(&'&'), Some(&(18, false)));
        // Non-printing keys are never used for characters.
        assert!(!map.contains_key(&'x'));
    }

    #[test]
    fn unshifted_position_wins() {
        let map = build_key_map(|code, shift| match (code, shift) {
            (5, true) => Some('m'),
            (46, false) => Some('m'),
            _ => None,
        });
        assert_eq!(map.get(&'m'), Some(&(46, false)));
    }
}
