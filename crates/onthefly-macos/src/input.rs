//! Synthesised mouse and keyboard input through CGEvent. Every event carries
//! [`SYNTHETIC_EVENT_TAG`] so the input watcher can tell it from the user's.
//!
//! Everything that is down (buttons, keys, modifiers) is tracked here, and
//! `release_all` lets go of all of it and aborts whatever action is running.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::sleep;
use std::time::Duration;

use onthefly_types::keys::Modifier;
use onthefly_types::{DesktopError, MouseButton};

use crate::ffi::*;
use crate::keymap::{KEY_RETURN, KEY_TAB, Mapped, TypeStep, modifier_flag, modifier_keycode};

/// Stored in `kCGEventSourceUserData` of every event we post ("OTFEvt").
pub const SYNTHETIC_EVENT_TAG: i64 = 0x4F54_4645_7674;

/// A key for `KeyDown` / `KeyUp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldKey {
    Modifier(Modifier),
    /// Virtual key code and the flags that belong to the key itself.
    Key { code: u16, flags: u64 },
}

#[derive(Default)]
struct Held {
    /// Bit per `MouseButton` currently down, and where the pointer was last put.
    buttons: u8,
    at: (f64, f64),
    /// Modifier flags held through `KeyDown`; added to every event we post.
    mods: u64,
    /// Ordinary keys held through `KeyDown`.
    keys: Vec<(u16, u64)>,
    /// Key of the stroke in progress.
    stroke: Option<u16>,
}

pub struct Input {
    source: CGEventSourceRef,
    held: Mutex<Held>,
    /// Bumped by `release_all`; a running action that sees it change stops.
    epoch: AtomicU64,
}

// The event source is only read after creation; posting is thread-safe.
unsafe impl Send for Input {}
unsafe impl Sync for Input {}

impl Drop for Input {
    fn drop(&mut self) {
        self.release_all();
        if !self.source.is_null() {
            unsafe { CFRelease(self.source) };
        }
    }
}

fn button_parts(button: MouseButton) -> (u32, u32, u32, u32, u8) {
    // (down, up, dragged, button number, held bit)
    match button {
        MouseButton::Left => (EV_LEFT_DOWN, EV_LEFT_UP, EV_LEFT_DRAGGED, 0, 1),
        MouseButton::Right => (EV_RIGHT_DOWN, EV_RIGHT_UP, EV_RIGHT_DRAGGED, 1, 2),
        MouseButton::Middle => (EV_OTHER_DOWN, EV_OTHER_UP, EV_OTHER_DRAGGED, 2, 4),
    }
}

const ALL_BUTTONS: [MouseButton; 3] = [MouseButton::Left, MouseButton::Right, MouseButton::Middle];
const ALL_MODIFIERS: [Modifier; 4] = [Modifier::Cmd, Modifier::Shift, Modifier::Alt, Modifier::Ctrl];

fn pause(ms: u64) {
    sleep(Duration::from_millis(ms));
}

impl Input {
    pub fn new() -> Self {
        // kCGEventSourceStateHIDSystemState
        let source = unsafe { CGEventSourceCreate(1) };
        if !source.is_null() {
            unsafe { CGEventSourceSetUserData(source, SYNTHETIC_EVENT_TAG) };
        }
        Self { source, held: Mutex::new(Held::default()), epoch: AtomicU64::new(0) }
    }

    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    fn check(&self, epoch: u64) -> Result<(), DesktopError> {
        if self.epoch() == epoch { Ok(()) } else { Err(DesktopError::Stopped) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Sleep that ends early (with `Stopped`) when `release_all` is called.
    fn hold(&self, ms: u64, epoch: u64) -> Result<(), DesktopError> {
        let mut left = ms;
        while left > 0 {
            self.check(epoch)?;
            let slice = left.min(20);
            pause(slice);
            left -= slice;
        }
        self.check(epoch)
    }

    pub fn buttons_held(&self) -> bool {
        self.lock().buttons != 0
    }

    /// Modifier flags currently held through `KeyDown`.
    pub fn held_modifiers(&self) -> u64 {
        self.lock().mods
    }

    fn post(&self, event: CGEventRef) {
        if event.is_null() {
            return;
        }
        unsafe {
            CGEventSetIntegerValueField(event, FIELD_SOURCE_USER_DATA, SYNTHETIC_EVENT_TAG);
            CGEventPost(kCGHIDEventTap, event);
            CFRelease(event);
        }
    }

    fn mouse(&self, ty: u32, at: (f64, f64), button: u32, clicks: i64, flags: u64) {
        unsafe {
            let ev = CGEventCreateMouseEvent(self.source, ty, CGPoint { x: at.0, y: at.1 }, button);
            if ev.is_null() {
                return;
            }
            if clicks > 0 {
                CGEventSetIntegerValueField(ev, FIELD_MOUSE_CLICK_STATE, clicks);
            }
            CGEventSetFlags(ev, flags);
            self.post(ev);
        }
    }

    fn key(&self, code: u16, down: bool, flags: u64, text: Option<&[u16]>) {
        unsafe {
            let ev = CGEventCreateKeyboardEvent(self.source, code, down);
            if ev.is_null() {
                return;
            }
            CGEventSetFlags(ev, flags);
            if let Some(units) = text {
                CGEventKeyboardSetUnicodeString(ev, units.len(), units.as_ptr());
            }
            self.post(ev);
        }
    }

    /// Current pointer position in global points.
    pub fn cursor() -> (f64, f64) {
        unsafe {
            let ev = CGEventCreate(std::ptr::null());
            if ev.is_null() {
                return (0.0, 0.0);
            }
            let p = CGEventGetLocation(ev);
            CFRelease(ev);
            (p.x, p.y)
        }
    }

    /// Move the pointer. While a button is held this is a drag, as it would
    /// be for a person.
    fn move_locked(&self, held: &mut Held, at: (f64, f64)) {
        let dragging = ALL_BUTTONS.iter().map(|b| button_parts(*b)).find(|p| held.buttons & p.4 != 0);
        let (ty, number) = match dragging {
            Some((_, _, dragged, number, _)) => (dragged, number),
            None => (EV_MOUSE_MOVED, 0),
        };
        held.at = at;
        self.mouse(ty, at, number, if dragging.is_some() { 1 } else { 0 }, held.mods);
    }

    pub fn move_to(&self, at: (f64, f64)) {
        let mut held = self.lock();
        self.move_locked(&mut held, at);
    }

    /// Put the pointer back where the user had it: a plain tagged move, never
    /// a drag. Does nothing while a button is held.
    pub fn restore_pointer(&self, at: (f64, f64)) {
        let held = self.lock();
        if held.buttons == 0 {
            self.mouse(EV_MOUSE_MOVED, at, 0, 0, held.mods);
        }
    }

    fn button_down(&self, button: MouseButton, at: (f64, f64), clicks: i64, flags: u64, epoch: u64) -> Result<(), DesktopError> {
        let (down, _, _, number, bit) = button_parts(button);
        let mut held = self.lock();
        self.check(epoch)?;
        held.buttons |= bit;
        held.at = at;
        self.mouse(down, at, number, clicks, flags | held.mods);
        Ok(())
    }

    /// Returns whether the button was down.
    fn button_up(&self, button: MouseButton, at: Option<(f64, f64)>, clicks: i64, flags: u64) -> bool {
        let (_, up, _, number, bit) = button_parts(button);
        let mut held = self.lock();
        // Already released by `release_all`: do not send a second up.
        if held.buttons & bit == 0 {
            return false;
        }
        held.buttons &= !bit;
        let at = at.unwrap_or(held.at);
        self.mouse(up, at, number, clicks, flags | held.mods);
        true
    }

    pub fn click(&self, at: (f64, f64), button: MouseButton, count: u8, flags: u64, hold_ms: u64) -> Result<(), DesktopError> {
        let epoch = self.epoch();
        self.move_to(at);
        pause(20);
        let count = count.clamp(1, 3) as i64;
        for n in 1..=count {
            self.button_down(button, at, n, flags, epoch)?;
            // The long press applies to the last press of the sequence.
            self.hold(if n == count { hold_ms.max(12) } else { 12 }, epoch)?;
            self.button_up(button, Some(at), n, flags);
            if n < count {
                pause(45);
            }
        }
        Ok(())
    }

    /// Follow `path` with the pointer, checking for a stop before each step.
    fn follow(&self, path: &[(f64, f64)], epoch: u64) -> Result<(), DesktopError> {
        for at in path {
            {
                let mut held = self.lock();
                self.check(epoch)?;
                self.move_locked(&mut held, *at);
            }
            pause(8);
        }
        Ok(())
    }

    /// Press at `from`, pass through `path` (see `geometry::drag_path`),
    /// release at its last point.
    pub fn drag(&self, from: (f64, f64), path: &[(f64, f64)], button: MouseButton, flags: u64) -> Result<(), DesktopError> {
        let epoch = self.epoch();
        let to = path.last().copied().unwrap_or(from);
        self.move_to(from);
        pause(30);
        self.button_down(button, from, 1, flags, epoch)?;
        // Long enough that list and Finder items start a drag, not a click.
        self.hold(90, epoch)?;
        // `move_locked` uses the held modifiers only; add this drag's own.
        let (_, _, dragged, number, _) = button_parts(button);
        for at in path {
            {
                let mut held = self.lock();
                self.check(epoch)?;
                held.at = *at;
                self.mouse(dragged, *at, number, 1, flags | held.mods);
            }
            pause(8);
        }
        // Let the drop target notice the pointer before letting go.
        self.hold(90, epoch)?;
        self.button_up(button, Some(to), 1, flags);
        Ok(())
    }

    /// Positive `dy` scrolls the content down (towards the end of the page),
    /// positive `dx` towards the right.
    pub fn scroll(&self, at: Option<(f64, f64)>, dx: i32, dy: i32, flags: u64) -> Result<(), DesktopError> {
        const PER_EVENT: i32 = 5;
        let epoch = self.epoch();
        if let Some(at) = at {
            self.move_to(at);
            pause(20);
        }
        let (mut dx, mut dy) = (dx.clamp(-200, 200), dy.clamp(-200, 200));
        while dx != 0 || dy != 0 {
            self.check(epoch)?;
            let (sx, sy) = (dx.clamp(-PER_EVENT, PER_EVENT), dy.clamp(-PER_EVENT, PER_EVENT));
            dx -= sx;
            dy -= sy;
            // kCGScrollEventUnitLine; a positive wheel value scrolls up / left.
            let ev = unsafe { CGEventCreateScrollWheelEvent2(self.source, 1, 2, -sy, -sx, 0) };
            if !ev.is_null() {
                unsafe { CGEventSetFlags(ev, flags | self.held_modifiers()) };
            }
            self.post(ev);
            pause(8);
        }
        Ok(())
    }

    /// Press a button and leave it down.
    pub fn mouse_down(&self, at: (f64, f64), button: MouseButton) -> Result<(), DesktopError> {
        let epoch = self.epoch();
        self.move_to(at);
        pause(20);
        self.button_down(button, at, 1, 0, epoch)
    }

    /// Release a button, first dragging to `path` if given. Returns whether
    /// it was down.
    pub fn mouse_up(&self, path: &[(f64, f64)], button: MouseButton) -> Result<bool, DesktopError> {
        let epoch = self.epoch();
        let (_, _, _, _, bit) = button_parts(button);
        if self.lock().buttons & bit == 0 {
            return Ok(false);
        }
        if !path.is_empty() {
            self.follow(path, epoch)?;
            self.hold(60, epoch)?;
        }
        Ok(self.button_up(button, path.last().copied(), 1, 0))
    }

    /// Where the pointer was last put by us (meaningful while a button is held).
    pub fn last_position(&self) -> (f64, f64) {
        self.lock().at
    }

    pub fn key_down(&self, key: HeldKey) {
        let mut held = self.lock();
        match key {
            HeldKey::Modifier(m) => {
                if held.mods & modifier_flag(m) == 0 {
                    held.mods |= modifier_flag(m);
                    // A modifier key code makes this a flags-changed event.
                    self.key(modifier_keycode(m), true, held.mods, None);
                }
            }
            HeldKey::Key { code, flags } => {
                if !held.keys.iter().any(|(c, _)| *c == code) {
                    held.keys.push((code, flags));
                }
                // Posting again while held is a key repeat, as on a keyboard.
                self.key(code, true, flags | held.mods, None);
            }
        }
    }

    /// Returns whether the key was held.
    pub fn key_up(&self, key: HeldKey) -> bool {
        let mut held = self.lock();
        match key {
            HeldKey::Modifier(m) => {
                if held.mods & modifier_flag(m) == 0 {
                    return false;
                }
                held.mods &= !modifier_flag(m);
                self.key(modifier_keycode(m), false, held.mods, None);
                true
            }
            HeldKey::Key { code, .. } => match held.keys.iter().position(|(c, _)| *c == code) {
                Some(i) => {
                    let (_, flags) = held.keys.remove(i);
                    self.key(code, false, flags | held.mods, None);
                    true
                }
                None => false,
            },
        }
    }

    fn stroke(&self, code: u16, flags: u64, text: Option<&[u16]>, epoch: u64) -> Result<(), DesktopError> {
        {
            let mut held = self.lock();
            self.check(epoch)?;
            held.stroke = Some(code);
            self.key(code, true, flags | held.mods, text);
        }
        pause(2);
        let mut held = self.lock();
        if held.stroke.take().is_some() {
            self.key(code, false, flags | held.mods, text);
        }
        Ok(())
    }

    pub fn press(&self, mapped: Mapped) -> Result<(), DesktopError> {
        let epoch = self.epoch();
        match mapped {
            Mapped::Stroke { code, flags } => self.stroke(code, flags, None, epoch),
            Mapped::Unicode(c) => {
                let mut buf = [0u16; 2];
                self.stroke(0, 0, Some(c.encode_utf16(&mut buf)), epoch)
            }
        }
    }

    pub fn type_steps(&self, steps: &[TypeStep]) -> Result<(), DesktopError> {
        let epoch = self.epoch();
        for step in steps {
            match step {
                TypeStep::Text(units) => self.stroke(0, 0, Some(units), epoch)?,
                TypeStep::Return => self.stroke(KEY_RETURN, 0, None, epoch)?,
                TypeStep::Tab => self.stroke(KEY_TAB, 0, None, epoch)?,
            }
            pause(3);
        }
        Ok(())
    }

    /// Release anything we hold and make any action in flight stop.
    pub fn release_all(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        let mut held = self.lock();
        if let Some(code) = held.stroke.take() {
            self.key(code, false, held.mods, None);
        }
        for (code, flags) in std::mem::take(&mut held.keys) {
            self.key(code, false, flags | held.mods, None);
        }
        for button in ALL_BUTTONS {
            let (_, up, _, number, bit) = button_parts(button);
            if held.buttons & bit != 0 {
                self.mouse(up, held.at, number, 1, held.mods);
            }
        }
        held.buttons = 0;
        for m in ALL_MODIFIERS {
            if held.mods & modifier_flag(m) != 0 {
                held.mods &= !modifier_flag(m);
                self.key(modifier_keycode(m), false, held.mods, None);
            }
        }
    }
}
