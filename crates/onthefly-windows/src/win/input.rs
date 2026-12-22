//! Synthesised mouse and keyboard input through `SendInput`.
//!
//! Every event carries [`INPUT_TAG`] in `dwExtraInfo` so our own hooks ignore
//! it. Every key or button that goes down is recorded first, so
//! [`InputState::release_all`] can always let go of it, from any thread, even
//! in the middle of an action.
//!
//! Holds come in two kinds. A *transient* hold belongs to one action (the
//! button of a click, the modifiers of a chord) and is gone when the action
//! ends. A *sticky* hold was asked for with `MouseDown` / `KeyDown` and lasts
//! until the matching `MouseUp` / `KeyUp` or `release_all`.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use onthefly_types::keys::{KeyCombo, Modifier};
use onthefly_types::{DesktopError, MouseButton};
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC, MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE,
    MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL,
    MOUSEINPUT, MapVirtualKeyW, SendInput, VIRTUAL_KEY, VkKeyScanW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use super::lock;
use crate::logic::{self, INPUT_TAG, KeyCode, TypeUnit, vk};

/// Events per `SendInput` call while typing or scrolling, and the pause
/// between calls. Small batches keep slow applications from dropping input
/// and bound how long a stop request can go unnoticed.
const BATCH_EVENTS: usize = 24;
const BATCH_PAUSE: Duration = Duration::from_millis(4);
/// Longest uninterrupted sleep, so `release_all` is noticed promptly.
const PAUSE_SLICE: Duration = Duration::from_millis(40);
/// Pause between pointer positions while a button is down.
const DRAG_STEP_PAUSE: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// Released when the current action ends.
    Transient,
    /// Released by `MouseUp` / `KeyUp` or `release_all`.
    Sticky,
}

#[derive(Default)]
struct Held {
    /// Virtual keys currently down because of us, with their extended flag.
    keys: Vec<(u16, bool, Hold)>,
    /// Left, right, middle.
    buttons: [Option<Hold>; 3],
    /// Ghost pointer mode: where the user's pointer was before we borrowed
    /// it for a press that is still held, to be put back on release.
    home: Option<(i32, i32)>,
}

pub struct InputState {
    held: Mutex<Held>,
    /// Bumped by `release_all`; an action that started under an older value
    /// stops pressing things.
    epoch: AtomicU64,
}

/// `release_all` was called while this action was in progress.
fn interrupted() -> DesktopError {
    DesktopError::Stopped
}

fn blocked() -> DesktopError {
    DesktopError::Platform(
        "Windows did not accept the input. The target window may be running as administrator, \
         which OnTheFly cannot control unless it is elevated too."
            .into(),
    )
}

fn button_index(button: MouseButton) -> usize {
    match button {
        MouseButton::Left => 0,
        MouseButton::Right => 1,
        MouseButton::Middle => 2,
    }
}

fn button_flags(index: usize) -> (MOUSE_EVENT_FLAGS, MOUSE_EVENT_FLAGS) {
    match index {
        0 => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        1 => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        _ => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
    }
}

fn mouse_event(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32, data: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: INPUT_TAG },
        },
    }
}

fn key_event(vk: u16, extended: bool, up: bool) -> INPUT {
    // The scan code is informational here (the virtual key is what counts),
    // but some applications look at it.
    // SAFETY: pure lookup in the keyboard layout.
    let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: INPUT_TAG },
        },
    }
}

fn unicode_event(unit: u16, up: bool) -> INPUT {
    let flags = if up { KEYEVENTF_UNICODE | KEYEVENTF_KEYUP } else { KEYEVENTF_UNICODE };
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: unit, dwFlags: flags, time: 0, dwExtraInfo: INPUT_TAG },
        },
    }
}

/// An absolute pointer move to a physical pixel of the virtual desktop.
/// `None` if the desktop's size cannot be read.
fn move_event(x: i32, y: i32) -> Option<INPUT> {
    // SAFETY: no preconditions. The calling thread is per-monitor DPI aware,
    // so these are physical pixels; the origin is negative when a monitor
    // sits left of or above the primary one.
    let (vx, vy, vw, vh) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    if vw <= 0 || vh <= 0 {
        return None;
    }
    let nx = logic::normalise_absolute(x, vx, vw);
    let ny = logic::normalise_absolute(y, vy, vh);
    Some(mouse_event(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK, nx, ny, 0))
}

/// Send events; `false` if Windows refused any of them.
fn send(events: &[INPUT]) -> bool {
    if events.is_empty() {
        return true;
    }
    // SAFETY: `events` is a valid slice of fully initialised INPUT values and
    // the size argument is the size of one of them.
    let sent = unsafe { SendInput(events, size_of::<INPUT>() as i32) };
    sent as usize == events.len()
}

/// Where the pointer is, in physical pixels of the virtual desktop.
pub fn cursor_position() -> Option<(i32, i32)> {
    let mut pt = POINT::default();
    // SAFETY: `pt` is a valid out pointer.
    unsafe { GetCursorPos(&mut pt) }.ok().map(|()| (pt.x, pt.y))
}

impl InputState {
    pub fn new() -> Self {
        Self { held: Mutex::new(Held::default()), epoch: AtomicU64::new(0) }
    }

    /// Handle for one action. It stops working once `release_all` is called.
    pub fn injector(&self) -> Injector<'_> {
        Injector { state: self, epoch: self.epoch.load(Ordering::SeqCst) }
    }

    /// Let go of everything we hold, sticky or not, and make any action in
    /// progress stop. Safe to call from any thread at any time.
    pub fn release_all(&self) {
        let mut held = lock(&self.held);
        // Under the lock, so no press can slip in between the bump and the
        // releases below.
        self.epoch.fetch_add(1, Ordering::SeqCst);
        Self::release(&mut held, true);
        // The user has taken over: their pointer stays where they put it.
        held.home = None;
    }

    /// Let go of what the finished action held, keeping sticky holds (used
    /// at the end of each action as a safety net).
    pub fn release_transient(&self) {
        Self::release(&mut lock(&self.held), false);
    }

    fn release(held: &mut Held, sticky_too: bool) {
        let goes = |hold: Hold| sticky_too || hold == Hold::Transient;
        let mut events = Vec::new();
        for (index, slot) in held.buttons.iter_mut().enumerate() {
            if slot.is_some_and(goes) {
                *slot = None;
                events.push(mouse_event(button_flags(index).1, 0, 0, 0));
            }
        }
        // Reverse order: the key pressed last comes up first.
        let mut i = held.keys.len();
        while i > 0 {
            i -= 1;
            if goes(held.keys[i].2) {
                let (vk, extended, _) = held.keys.remove(i);
                events.push(key_event(vk, extended, true));
            }
        }
        send(&events);
    }
}

/// Performs input for one action.
pub struct Injector<'a> {
    state: &'a InputState,
    epoch: u64,
}

impl Injector<'_> {
    fn check(&self) -> Result<(), DesktopError> {
        if self.state.epoch.load(Ordering::SeqCst) == self.epoch { Ok(()) } else { Err(interrupted()) }
    }

    /// Sleep, in slices, giving up as soon as `release_all` is called.
    pub fn pause(&self, total: Duration) -> Result<(), DesktopError> {
        let mut left = total;
        while !left.is_zero() {
            let slice = left.min(PAUSE_SLICE);
            std::thread::sleep(slice);
            left -= slice;
            self.check()?;
        }
        self.check()
    }

    /// Send events that leave nothing held (moves, wheel, complete taps).
    fn send(&self, events: &[INPUT]) -> Result<(), DesktopError> {
        // Hold the lock so a concurrent `release_all` is strictly before or
        // after this batch.
        let _held = lock(&self.state.held);
        self.check()?;
        if send(events) { Ok(()) } else { Err(blocked()) }
    }

    fn key_down(&self, vk: u16, extended: bool, hold: Hold) -> Result<(), DesktopError> {
        let mut held = lock(&self.state.held);
        self.check()?;
        if let Some(entry) = held.keys.iter_mut().find(|k| k.0 == vk) {
            // Already down (for example a sticky Shift under a shift-click):
            // leave it, only ever upgrading transient to sticky.
            if hold == Hold::Sticky {
                entry.2 = Hold::Sticky;
            }
            return Ok(());
        }
        // Recorded before it is pressed, so it can never be left down.
        held.keys.push((vk, extended, hold));
        if send(&[key_event(vk, extended, false)]) { Ok(()) } else { Err(blocked()) }
    }

    /// Release a key. A transient release leaves a sticky hold alone.
    /// Returns whether the key was held and is now up.
    fn key_up(&self, vk: u16, extended: bool, hold: Hold) -> bool {
        let mut held = lock(&self.state.held);
        // Only if still held: `release_all` may already have released it.
        match held.keys.iter().position(|k| k.0 == vk) {
            Some(i) if hold == Hold::Sticky || held.keys[i].2 == Hold::Transient => {
                held.keys.remove(i);
                send(&[key_event(vk, extended, true)]);
                true
            }
            _ => false,
        }
    }

    fn button_down(&self, button: MouseButton, hold: Hold) -> Result<(), DesktopError> {
        let index = button_index(button);
        let mut held = lock(&self.state.held);
        self.check()?;
        held.buttons[index] = Some(match (held.buttons[index], hold) {
            (Some(Hold::Sticky), _) | (_, Hold::Sticky) => Hold::Sticky,
            _ => Hold::Transient,
        });
        if send(&[mouse_event(button_flags(index).0, 0, 0, 0)]) { Ok(()) } else { Err(blocked()) }
    }

    fn button_up(&self, button: MouseButton, hold: Hold) -> bool {
        let index = button_index(button);
        let mut held = lock(&self.state.held);
        match held.buttons[index] {
            Some(current) if hold == Hold::Sticky || current == Hold::Transient => {
                held.buttons[index] = None;
                send(&[mouse_event(button_flags(index).1, 0, 0, 0)]);
                true
            }
            _ => false,
        }
    }

    /// Whether any mouse button is being held across actions.
    pub fn any_button_held(&self) -> bool {
        lock(&self.state.held).buttons.contains(&Some(Hold::Sticky))
    }

    /// Ghost mode: remember where the user's pointer was (first caller wins).
    pub fn remember_home(&self, home: (i32, i32)) {
        lock(&self.state.held).home.get_or_insert(home);
    }

    /// Ghost mode: the remembered position, forgetting it.
    pub fn take_home(&self) -> Option<(i32, i32)> {
        lock(&self.state.held).home.take()
    }

    /// Move the pointer to a physical screen pixel.
    pub fn move_to(&self, x: i32, y: i32) -> Result<(), DesktopError> {
        let event =
            move_event(x, y).ok_or_else(|| DesktopError::Platform("could not read the size of the desktop".into()))?;
        self.send(&[event])
    }

    /// Move through a list of positions, as a hand would while dragging.
    fn travel(&self, path: &[(i32, i32)]) -> Result<(), DesktopError> {
        for &(x, y) in path {
            self.move_to(x, y)?;
            self.pause(DRAG_STEP_PAUSE)?;
        }
        Ok(())
    }

    fn modifiers_down(&self, modifiers: &[Modifier]) -> Result<Vec<(u16, bool)>, DesktopError> {
        let mods = modifier_keys(modifiers);
        for &(vk, ext) in &mods {
            self.key_down(vk, ext, Hold::Transient)?;
        }
        Ok(mods)
    }

    fn modifiers_up(&self, mods: &[(u16, bool)]) {
        for &(vk, ext) in mods.iter().rev() {
            self.key_up(vk, ext, Hold::Transient);
        }
    }

    /// Click. `hold_ms` keeps the button down that long on the last press.
    pub fn click(
        &self,
        x: i32,
        y: i32,
        button: MouseButton,
        count: u8,
        modifiers: &[Modifier],
        hold_ms: u32,
    ) -> Result<(), DesktopError> {
        self.move_to(x, y)?;
        // Give hover states and tooltips a moment, as a person would.
        self.pause(Duration::from_millis(25))?;
        let mods = self.modifiers_down(modifiers)?;
        for i in 0..count {
            if i > 0 {
                // Well inside the double-click time (500 ms by default).
                self.pause(Duration::from_millis(60))?;
            }
            self.button_down(button, Hold::Transient)?;
            let last = i + 1 == count;
            let down_for = if last && hold_ms > 0 { hold_ms.min(logic::MAX_HOLD_MS) as u64 } else { 15 };
            self.pause(Duration::from_millis(down_for))?;
            self.button_up(button, Hold::Transient);
        }
        self.modifiers_up(&mods);
        Ok(())
    }

    /// Press at the first point, travel through the others, release at the
    /// last. `points` has at least two entries.
    pub fn drag(&self, points: &[(i32, i32)], button: MouseButton, modifiers: &[Modifier]) -> Result<(), DesktopError> {
        let Some(&(x, y)) = points.first() else { return Ok(()) };
        self.move_to(x, y)?;
        self.pause(Duration::from_millis(40))?;
        let mods = self.modifiers_down(modifiers)?;
        self.button_down(button, Hold::Transient)?;
        self.pause(Duration::from_millis(80))?;
        // Small steps: applications only start a drag once the pointer has
        // travelled past a threshold with the button down.
        self.travel(&logic::drag_path(points))?;
        self.pause(Duration::from_millis(80))?;
        self.button_up(button, Hold::Transient);
        self.modifiers_up(&mods);
        Ok(())
    }

    pub fn scroll(&self, at: Option<(i32, i32)>, dx: i32, dy: i32, modifiers: &[Modifier]) -> Result<(), DesktopError> {
        if let Some((x, y)) = at {
            self.move_to(x, y)?;
            self.pause(Duration::from_millis(25))?;
        }
        let mods = self.modifiers_down(modifiers)?;
        let (v_count, v_delta) = logic::vertical_wheel(dy);
        let (h_count, h_delta) = logic::horizontal_wheel(dx);
        let mut events = Vec::with_capacity((v_count + h_count) as usize);
        events.extend((0..v_count).map(|_| mouse_event(MOUSEEVENTF_WHEEL, 0, 0, v_delta)));
        events.extend((0..h_count).map(|_| mouse_event(MOUSEEVENTF_HWHEEL, 0, 0, h_delta)));
        let mut first = true;
        for batch in events.chunks(8) {
            if !std::mem::take(&mut first) {
                self.pause(BATCH_PAUSE)?;
            }
            self.send(batch)?;
        }
        if !mods.is_empty() {
            // Let the application see the wheel before the modifier goes up.
            self.pause(Duration::from_millis(20))?;
        }
        self.modifiers_up(&mods);
        Ok(())
    }

    /// Press a button and keep it down across actions.
    pub fn mouse_down(&self, x: i32, y: i32, button: MouseButton) -> Result<(), DesktopError> {
        self.move_to(x, y)?;
        self.pause(Duration::from_millis(30))?;
        self.button_down(button, Hold::Sticky)
    }

    /// Release a held button, first travelling to `target` if given.
    /// Returns whether the button was actually held.
    pub fn mouse_up(&self, target: Option<(i32, i32)>, button: MouseButton) -> Result<bool, DesktopError> {
        if let Some(to) = target {
            match cursor_position() {
                // With a button down this is a drag: arrive in small steps.
                Some(from) if lock(&self.state.held).buttons[button_index(button)].is_some() => {
                    self.travel(&logic::drag_path(&[from, to]))?;
                }
                _ => self.move_to(to.0, to.1)?,
            }
            self.pause(Duration::from_millis(40))?;
        }
        self.check()?;
        Ok(self.button_up(button, Hold::Sticky))
    }

    /// Press a key and keep it down across actions.
    pub fn key_hold(&self, code: KeyCode) -> Result<(), DesktopError> {
        let (vk, extended) = resolve_plain(code)?;
        self.key_down(vk, extended, Hold::Sticky)
    }

    /// Release a held key. Returns whether it was actually held.
    pub fn key_release(&self, code: KeyCode) -> Result<bool, DesktopError> {
        let (vk, extended) = resolve_plain(code)?;
        self.check()?;
        Ok(self.key_up(vk, extended, Hold::Sticky))
    }

    /// Type literal text. Returns the number of characters typed.
    pub fn type_text(&self, text: &str) -> Result<usize, DesktopError> {
        let mut batch: Vec<INPUT> = Vec::with_capacity(BATCH_EVENTS + 4);
        let mut typed = 0usize;
        for unit in logic::type_units(text) {
            match unit {
                TypeUnit::Enter => {
                    batch.push(key_event(vk::RETURN, false, false));
                    batch.push(key_event(vk::RETURN, false, true));
                }
                TypeUnit::Tab => {
                    batch.push(key_event(vk::TAB, false, false));
                    batch.push(key_event(vk::TAB, false, true));
                }
                TypeUnit::Char(c) => push_unicode(&mut batch, c),
            }
            typed += 1;
            if batch.len() >= BATCH_EVENTS {
                self.send(&batch)?;
                batch.clear();
                self.pause(BATCH_PAUSE)?;
            }
        }
        self.send(&batch)?;
        Ok(typed)
    }

    pub fn key_combo(&self, combo: &KeyCombo) -> Result<(), DesktopError> {
        let mut modifiers = combo.modifiers.clone();
        let code = logic::key_code(combo.key)
            .ok_or_else(|| DesktopError::InvalidInput("function keys go from F1 to F24".into()))?;
        let (vk, extended) = match code {
            KeyCode::Vk { vk, extended } => (vk, extended),
            KeyCode::Layout(c) => match layout_key(c) {
                Some((vk, needs)) => {
                    for m in needs {
                        if !modifiers.contains(&m) {
                            modifiers.push(m);
                        }
                    }
                    (vk, false)
                }
                // Not on the keyboard layout: fine as plain text, but there
                // is no key to combine with modifiers.
                None if modifiers.is_empty() => {
                    let mut events = Vec::with_capacity(4);
                    push_unicode(&mut events, c);
                    return self.send(&events);
                }
                None => {
                    return Err(DesktopError::InvalidInput(format!(
                        "the current keyboard layout has no key for \"{c}\", so it cannot be combined with modifiers"
                    )));
                }
            },
        };
        let mods = self.modifiers_down(&modifiers)?;
        self.key_down(vk, extended, Hold::Transient)?;
        self.pause(Duration::from_millis(15))?;
        self.key_up(vk, extended, Hold::Transient);
        self.modifiers_up(&mods);
        Ok(())
    }
}

/// A key that can be held on its own: a fixed virtual key, or a character
/// the active layout produces without any modifier.
fn resolve_plain(code: KeyCode) -> Result<(u16, bool), DesktopError> {
    match code {
        KeyCode::Vk { vk, extended } => Ok((vk, extended)),
        KeyCode::Layout(c) => match layout_key(c) {
            Some((vk, needs)) if needs.is_empty() => Ok((vk, false)),
            _ => Err(DesktopError::InvalidInput(format!(
                "the current keyboard layout has no single key for \"{c}\" to hold down"
            ))),
        },
    }
}

fn modifier_keys(modifiers: &[Modifier]) -> Vec<(u16, bool)> {
    let mut keys: Vec<(u16, bool)> = Vec::with_capacity(modifiers.len());
    for m in modifiers {
        if let KeyCode::Vk { vk, extended } = logic::modifier_key(*m)
            && !keys.iter().any(|k| k.0 == vk)
        {
            keys.push((vk, extended));
        }
    }
    keys
}

/// Append a Unicode character: key-downs for each UTF-16 unit (two for a
/// surrogate pair), then the key-ups.
fn push_unicode(events: &mut Vec<INPUT>, c: char) {
    let mut buf = [0u16; 2];
    let units = c.encode_utf16(&mut buf);
    for unit in units.iter() {
        events.push(unicode_event(*unit, false));
    }
    for unit in units.iter() {
        events.push(unicode_event(*unit, true));
    }
}

/// Look a character up in the active keyboard layout: its virtual key and
/// the modifiers the layout needs to produce it.
fn layout_key(c: char) -> Option<(u16, Vec<Modifier>)> {
    let mut buf = [0u16; 2];
    let units = c.encode_utf16(&mut buf);
    if units.len() != 1 {
        return None;
    }
    // SAFETY: pure lookup in the keyboard layout.
    let scan = unsafe { VkKeyScanW(units[0]) };
    if scan == -1 {
        return None;
    }
    let vk = (scan as u16) & 0xFF;
    let state = ((scan as u16) >> 8) & 0xFF;
    // Bits above shift/ctrl/alt are layout-specific shifter keys (Hankaku,
    // etc.) that we cannot press reliably.
    if vk == 0xFF || state & !0x07 != 0 {
        return None;
    }
    let mut needs = Vec::new();
    if state & 1 != 0 {
        needs.push(Modifier::Shift);
    }
    if state & 2 != 0 {
        needs.push(Modifier::Ctrl);
    }
    if state & 4 != 0 {
        needs.push(Modifier::Alt);
    }
    Some((vk, needs))
}
