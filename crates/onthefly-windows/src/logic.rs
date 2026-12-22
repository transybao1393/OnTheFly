//! OS-independent logic for the Windows backend: coordinate mapping, role
//! normalisation, key tables, input coalescing and input validation.
//!
//! Nothing in here touches Win32, so it is compiled and unit-tested on every
//! host (`cargo test -p onthefly-windows` on a Mac exercises this module).

use onthefly_types::keys::{Key, Modifier};
use onthefly_types::{DisplayInfo, Point, Rect, UiElement, UserInput};

/// `dwExtraInfo` carried by every input event we synthesise ("OTFL"), so the
/// low-level hooks can tell our own events from the user's.
pub const INPUT_TAG: usize = 0x4F54_464C;

/// Longest edge of observation space, in pixels.
pub const MAX_LONG_EDGE: u32 = 1568;

// ------------------------------------------------------------- coordinates

/// A rectangle in physical screen pixels (virtual-desktop coordinates).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

/// Maps between observation space and physical pixels of the captured monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Transform {
    pub monitor: ScreenRect,
    pub obs_width: u32,
    pub obs_height: u32,
}

impl Transform {
    /// Observation space for `monitor`: the monitor scaled down (never up) so
    /// its long edge is at most [`MAX_LONG_EDGE`].
    pub fn new(monitor: ScreenRect) -> Self {
        let w = monitor.width.max(1) as u64;
        let h = monitor.height.max(1) as u64;
        let long = w.max(h);
        let max = MAX_LONG_EDGE as u64;
        let (ow, oh) = if long <= max {
            (w, h)
        } else {
            // Rounded integer scaling; the long edge lands exactly on `max`.
            (((w * max + long / 2) / long).max(1), ((h * max + long / 2) / long).max(1))
        };
        Self {
            monitor: ScreenRect { left: monitor.left, top: monitor.top, width: w as i32, height: h as i32 },
            obs_width: ow as u32,
            obs_height: oh as u32,
        }
    }

    fn sx(&self) -> f64 {
        self.monitor.width as f64 / self.obs_width as f64
    }
    fn sy(&self) -> f64 {
        self.monitor.height as f64 / self.obs_height as f64
    }

    /// Observation-space point to a physical screen pixel. `None` when the
    /// point is not finite or lies outside observation space.
    pub fn to_screen(&self, p: Point) -> Option<(i32, i32)> {
        if !p.x.is_finite() || !p.y.is_finite() {
            return None;
        }
        let (ow, oh) = (self.obs_width as f64, self.obs_height as f64);
        if p.x < 0.0 || p.y < 0.0 || p.x > ow || p.y > oh {
            return None;
        }
        let x = ((p.x * self.sx()).floor() as i32).clamp(0, self.monitor.width - 1);
        let y = ((p.y * self.sy()).floor() as i32).clamp(0, self.monitor.height - 1);
        Some((self.monitor.left + x, self.monitor.top + y))
    }

    /// Physical screen pixel to observation space, clamped to its bounds.
    pub fn point_to_obs(&self, x: i32, y: i32) -> Point {
        let ox = (x as f64 - self.monitor.left as f64) / self.sx();
        let oy = (y as f64 - self.monitor.top as f64) / self.sy();
        Point { x: ox.clamp(0.0, self.obs_width as f64), y: oy.clamp(0.0, self.obs_height as f64) }
    }

    /// Physical screen rectangle (left, top, right, bottom) to observation
    /// space, clipped to the monitor. `None` if nothing of it is on the
    /// monitor or it is degenerate.
    pub fn rect_to_obs(&self, left: f64, top: f64, right: f64, bottom: f64) -> Option<Rect> {
        if !(left.is_finite() && top.is_finite() && right.is_finite() && bottom.is_finite()) {
            return None;
        }
        let m = &self.monitor;
        let l = left.max(m.left as f64);
        let t = top.max(m.top as f64);
        let r = right.min(m.left as f64 + m.width as f64);
        let b = bottom.min(m.top as f64 + m.height as f64);
        if r - l < 1.0 || b - t < 1.0 {
            return None;
        }
        let round1 = |v: f64| (v * 10.0).round() / 10.0;
        Some(Rect {
            x: round1((l - m.left as f64) / self.sx()),
            y: round1((t - m.top as f64) / self.sy()),
            width: round1((r - l) / self.sx()),
            height: round1((b - t) / self.sy()),
        })
    }
}

/// Convert a physical pixel coordinate to the 0..=65535 normalised value that
/// `SendInput` wants with `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK`.
/// `origin` and `extent` describe the virtual desktop on that axis. The value
/// aims at the centre of the pixel so it survives Windows' own rounding.
pub fn normalise_absolute(pixel: i32, origin: i32, extent: i32) -> i32 {
    let extent = extent.max(1) as i64;
    let rel = (pixel as i64 - origin as i64).clamp(0, extent - 1);
    (((2 * rel + 1) * 65536) / (2 * extent)).clamp(0, 65535) as i32
}

// ------------------------------------------------------------------- roles

/// How one UI Automation control type is treated when walking the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Classified {
    /// Normalised role if the control is reported, `None` if it is only a
    /// container (or noise).
    pub role: Option<&'static str>,
    /// Whether to look at its children.
    pub descend: bool,
}

// UI Automation control type ids (UIA_*ControlTypeId).
pub mod control_type {
    pub const BUTTON: i32 = 50000;
    pub const CHECK_BOX: i32 = 50002;
    pub const COMBO_BOX: i32 = 50003;
    pub const EDIT: i32 = 50004;
    pub const HYPERLINK: i32 = 50005;
    pub const IMAGE: i32 = 50006;
    pub const LIST_ITEM: i32 = 50007;
    pub const MENU: i32 = 50009;
    pub const MENU_BAR: i32 = 50010;
    pub const MENU_ITEM: i32 = 50011;
    pub const PROGRESS_BAR: i32 = 50012;
    pub const RADIO_BUTTON: i32 = 50013;
    pub const SCROLL_BAR: i32 = 50014;
    pub const SLIDER: i32 = 50015;
    pub const SPINNER: i32 = 50016;
    pub const TAB_ITEM: i32 = 50019;
    pub const TEXT: i32 = 50020;
    pub const TOOL_TIP: i32 = 50022;
    pub const TREE_ITEM: i32 = 50024;
    pub const THUMB: i32 = 50027;
    pub const DATA_ITEM: i32 = 50029;
    pub const DOCUMENT: i32 = 50030;
    pub const SPLIT_BUTTON: i32 = 50031;
    pub const WINDOW: i32 = 50032;
    pub const HEADER_ITEM: i32 = 50035;
    pub const TITLE_BAR: i32 = 50037;
    pub const SEPARATOR: i32 = 50038;
}

/// Map a UIA control type to a normalised role and a traversal decision.
/// `parent_control_type` tells a menu-bar item from an item inside a menu.
pub fn classify(control_type_id: i32, parent_control_type: i32, is_password: bool, focused: bool) -> Classified {
    use control_type::*;
    let (role, descend) = match control_type_id {
        BUTTON | SPLIT_BUTTON => (Some("button"), false),
        CHECK_BOX => (Some("checkbox"), false),
        COMBO_BOX => (Some("combobox"), false),
        EDIT | SPINNER => (Some(if is_password { "securetextfield" } else { "textfield" }), false),
        HYPERLINK => (Some("link"), false),
        IMAGE => (Some("image"), false),
        MENU_ITEM if parent_control_type == MENU_BAR => (Some("menubaritem"), true),
        MENU_ITEM => (Some("menuitem"), true),
        MENU => (Some("menu"), true),
        // A window inside the window: a dialog or an MDI child.
        WINDOW => (Some("window"), true),
        RADIO_BUTTON => (Some("radio"), false),
        SLIDER => (Some("slider"), false),
        TAB_ITEM => (Some("tab"), true),
        TEXT => (Some("text"), false),
        LIST_ITEM | TREE_ITEM | DATA_ITEM | HEADER_ITEM => (Some("other"), true),
        // A document is usually a container (a web page); it is only worth
        // reporting when it is the thing being typed into (an editor).
        DOCUMENT => (if focused { Some("textfield") } else { None }, true),
        SCROLL_BAR | THUMB | SEPARATOR | PROGRESS_BAR | TOOL_TIP => (None, false),
        _ => (None, true),
    };
    Classified { role, descend }
}

/// Role used in the `System` scope (taskbar, Start, notification area):
/// the things you press there are reported as "dockitem".
pub fn system_role(role: &'static str) -> &'static str {
    match role {
        "button" | "menuitem" | "menubaritem" | "other" => "dockitem",
        other => other,
    }
}

/// True for roles whose `value` must never be read or reported.
pub fn is_secret_role(role: &str) -> bool {
    role == "securetextfield"
}

/// Roles for which the element's Value pattern text is worth reporting.
pub fn role_has_text_value(role: &str) -> bool {
    matches!(role, "textfield" | "combobox" | "slider")
}

/// Collapse whitespace and cap the length (in characters) of text taken from
/// another application.
pub fn clean_text(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut pending_space = false;
    for c in s.chars() {
        if c.is_whitespace() || c.is_control() {
            pending_space = !out.is_empty();
            continue;
        }
        if count + usize::from(pending_space) >= max_chars {
            out.push('…');
            return out;
        }
        if pending_space {
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        out.push(c);
        count += 1;
    }
    out
}

/// An element found in the tree, before ids are assigned.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub role: &'static str,
    pub label: String,
    pub value: Option<String>,
    pub frame: Rect,
    pub enabled: bool,
    pub focused: bool,
    /// Part of a transient surface on top of the window (an open menu, a
    /// pop-up, a dialog): listed first and kept ahead of everything else.
    pub front: bool,
    /// Caller's handle for this candidate, returned by `finalize_elements`.
    pub key: usize,
}

fn rank(c: &Candidate) -> u8 {
    if c.front {
        return 0;
    }
    if c.focused {
        return 1;
    }
    match c.role {
        "text" => 3,
        "image" => 4,
        _ => 2,
    }
}

/// Whether a candidate is worth keeping at all: static text and images
/// without a name carry no information.
pub fn is_useful(role: &str, label: &str) -> bool {
    !(matches!(role, "text" | "image" | "window") && label.is_empty())
}

/// Apply the element cap (transient surfaces first, then the focused
/// control and interactive controls, then static text, then images), order
/// the survivors (transient surfaces first, each group in reading order) and
/// assign ids "e1", "e2", ... Each element comes with its candidate's `key`.
pub fn finalize_elements(mut candidates: Vec<Candidate>, max_elements: usize) -> Vec<(UiElement, usize)> {
    candidates.retain(|c| is_useful(c.role, &c.label));
    if candidates.len() > max_elements {
        // Stable, so tree order breaks ties.
        candidates.sort_by_key(rank);
        candidates.truncate(max_elements);
    }
    // Reading order: rows of ~12 px, left to right within a row.
    candidates.sort_by_key(|c| (!c.front, (c.frame.y / 12.0).floor() as i64, c.frame.x.floor() as i64));
    candidates
        .into_iter()
        .enumerate()
        .map(|(i, c)| {
            let element = UiElement {
                id: format!("e{}", i + 1),
                role: c.role.to_string(),
                label: c.label,
                value: c.value,
                frame: c.frame,
                enabled: c.enabled,
                focused: c.focused,
            };
            (element, c.key)
        })
        .collect()
}

/// The smallest element whose frame contains `p`.
pub fn element_at(elements: &[UiElement], p: Point) -> Option<&UiElement> {
    elements
        .iter()
        .filter(|e| {
            p.x >= e.frame.x
                && p.y >= e.frame.y
                && p.x <= e.frame.x + e.frame.width
                && p.y <= e.frame.y + e.frame.height
        })
        .min_by(|a, b| {
            let (aa, ab) = (a.frame.width * a.frame.height, b.frame.width * b.frame.height);
            aa.partial_cmp(&ab).unwrap_or(std::cmp::Ordering::Equal)
        })
}

// -------------------------------------------------------------------- keys

/// How to press one key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCode {
    /// A fixed virtual-key code. `extended` keys need KEYEVENTF_EXTENDEDKEY.
    Vk { vk: u16, extended: bool },
    /// A character that has to be looked up in the active keyboard layout.
    Layout(char),
}

pub mod vk {
    pub const BACK: u16 = 0x08;
    pub const TAB: u16 = 0x09;
    pub const RETURN: u16 = 0x0D;
    pub const SHIFT: u16 = 0x10;
    pub const CONTROL: u16 = 0x11;
    pub const MENU: u16 = 0x12;
    pub const ESCAPE: u16 = 0x1B;
    pub const SPACE: u16 = 0x20;
    pub const PRIOR: u16 = 0x21;
    pub const NEXT: u16 = 0x22;
    pub const END: u16 = 0x23;
    pub const HOME: u16 = 0x24;
    pub const LEFT: u16 = 0x25;
    pub const UP: u16 = 0x26;
    pub const RIGHT: u16 = 0x27;
    pub const DOWN: u16 = 0x28;
    pub const DELETE: u16 = 0x2E;
    pub const LWIN: u16 = 0x5B;
    pub const F1: u16 = 0x70;
    pub const OEM_PLUS: u16 = 0xBB;
    pub const OEM_COMMA: u16 = 0xBC;
    pub const OEM_MINUS: u16 = 0xBD;
    pub const OEM_PERIOD: u16 = 0xBE;
}

/// Virtual key for a modifier. `Cmd` is the (left) Windows key.
pub fn modifier_key(m: Modifier) -> KeyCode {
    match m {
        Modifier::Cmd => KeyCode::Vk { vk: vk::LWIN, extended: true },
        Modifier::Ctrl => KeyCode::Vk { vk: vk::CONTROL, extended: false },
        Modifier::Alt => KeyCode::Vk { vk: vk::MENU, extended: false },
        Modifier::Shift => KeyCode::Vk { vk: vk::SHIFT, extended: false },
    }
}

/// Virtual key for a parsed key. `None` only for an out-of-range F key.
pub fn key_code(key: Key) -> Option<KeyCode> {
    let plain = |vk| Some(KeyCode::Vk { vk, extended: false });
    let ext = |vk| Some(KeyCode::Vk { vk, extended: true });
    match key {
        Key::Enter => plain(vk::RETURN),
        Key::Tab => plain(vk::TAB),
        Key::Escape => plain(vk::ESCAPE),
        Key::Space => plain(vk::SPACE),
        Key::Backspace => plain(vk::BACK),
        Key::Delete => ext(vk::DELETE),
        Key::Up => ext(vk::UP),
        Key::Down => ext(vk::DOWN),
        Key::Left => ext(vk::LEFT),
        Key::Right => ext(vk::RIGHT),
        Key::Home => ext(vk::HOME),
        Key::End => ext(vk::END),
        Key::PageUp => ext(vk::PRIOR),
        Key::PageDown => ext(vk::NEXT),
        Key::F(n) if (1..=24).contains(&n) => plain(vk::F1 + (n as u16 - 1)),
        Key::F(_) => None,
        Key::Char(c) => match c {
            'a'..='z' => plain(c.to_ascii_uppercase() as u16),
            'A'..='Z' | '0'..='9' => plain(c as u16),
            ' ' => plain(vk::SPACE),
            // These four have layout-independent virtual keys.
            '+' => plain(vk::OEM_PLUS),
            ',' => plain(vk::OEM_COMMA),
            '-' => plain(vk::OEM_MINUS),
            '.' => plain(vk::OEM_PERIOD),
            other => Some(KeyCode::Layout(other)),
        },
    }
}

/// One step of typing literal text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeUnit {
    /// Press Enter (from "\n", "\r\n" or a lone "\r").
    Enter,
    /// Press Tab.
    Tab,
    /// Send as a Unicode character (may need a surrogate pair).
    Char(char),
}

/// Break text into typing steps. Line breaks and tabs become real key
/// presses (applications expect those); other control characters are dropped.
pub fn type_units(text: &str) -> impl Iterator<Item = TypeUnit> + '_ {
    let mut chars = text.chars().peekable();
    std::iter::from_fn(move || {
        loop {
            let c = chars.next()?;
            match c {
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    return Some(TypeUnit::Enter);
                }
                '\n' => return Some(TypeUnit::Enter),
                '\t' => return Some(TypeUnit::Tab),
                c if c.is_control() => continue,
                c => return Some(TypeUnit::Char(c)),
            }
        }
    })
}

/// Most wheel "lines" sent for one scroll action, per axis.
pub const MAX_SCROLL_LINES: i32 = 50;

/// Number of wheel notches and the `mouseData` of each, for a vertical
/// scroll. Positive `dy` scrolls content down, which is a negative wheel delta.
pub fn vertical_wheel(dy: i32) -> (u32, i32) {
    let lines = dy.clamp(-MAX_SCROLL_LINES, MAX_SCROLL_LINES);
    (lines.unsigned_abs(), if lines > 0 { -120 } else { 120 })
}

/// Same for the horizontal wheel. Positive `dx` scrolls content right, which
/// is a positive horizontal wheel delta.
pub fn horizontal_wheel(dx: i32) -> (u32, i32) {
    let lines = dx.clamp(-MAX_SCROLL_LINES, MAX_SCROLL_LINES);
    (lines.unsigned_abs(), if lines > 0 { 120 } else { -120 })
}

// ------------------------------------------------------------- user input

/// A physical input event as seen by the low-level hooks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawInput {
    Move { x: i32, y: i32 },
    /// Button press or wheel.
    Button,
    KeyDown { escape: bool },
    KeyUp { escape: bool },
}

/// Pointer movement smaller than this (in pixels, from where it last rested
/// or was last reported) is ignored.
pub const POINTER_DEADBAND_PX: i64 = 4;
/// Minimum gap between two reports of the same kind.
pub const COALESCE_MS: u32 = 100;
/// After this long without movement the deadband anchor resets, so slow
/// sensor drift never adds up to a report.
pub const POINTER_REST_MS: u32 = 1000;

/// Turns the raw hook stream into at most ~10 reports per second per kind.
/// Escape presses are never rate-limited (two quick presses mean "stop"),
/// but key auto-repeat is collapsed into one report.
#[derive(Debug, Default)]
pub struct Coalescer {
    anchor: Option<(i32, i32)>,
    last_move_ms: u32,
    last_pointer: Option<u32>,
    last_button: Option<u32>,
    last_key: Option<u32>,
    escape_down: bool,
}

fn due(last: &mut Option<u32>, now_ms: u32) -> bool {
    match *last {
        // Wrapping: the tick count rolls over every ~49.7 days.
        Some(t) if now_ms.wrapping_sub(t) < COALESCE_MS => false,
        _ => {
            *last = Some(now_ms);
            true
        }
    }
}

impl Coalescer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one event with its timestamp (milliseconds, wrapping). Returns
    /// what to report, if anything. Cheap: no allocation, no system calls.
    pub fn feed(&mut self, now_ms: u32, ev: RawInput) -> Option<UserInput> {
        match ev {
            RawInput::Move { x, y } => {
                let rested = now_ms.wrapping_sub(self.last_move_ms) > POINTER_REST_MS;
                self.last_move_ms = now_ms;
                let (ax, ay) = match self.anchor {
                    Some(a) if !rested => a,
                    _ => {
                        self.anchor = Some((x, y));
                        return None;
                    }
                };
                let (dx, dy) = (x as i64 - ax as i64, y as i64 - ay as i64);
                if dx * dx + dy * dy < POINTER_DEADBAND_PX * POINTER_DEADBAND_PX {
                    return None;
                }
                self.anchor = Some((x, y));
                due(&mut self.last_pointer, now_ms).then_some(UserInput::Pointer)
            }
            RawInput::Button => due(&mut self.last_button, now_ms).then_some(UserInput::Button),
            RawInput::KeyDown { escape: true } => {
                if self.escape_down {
                    None
                } else {
                    self.escape_down = true;
                    Some(UserInput::Escape)
                }
            }
            RawInput::KeyUp { escape: true } => {
                self.escape_down = false;
                None
            }
            RawInput::KeyDown { escape: false } => due(&mut self.last_key, now_ms).then_some(UserInput::Key),
            RawInput::KeyUp { escape: false } => None,
        }
    }
}

// -------------------------------------------------------------- validation

/// Accept only absolute http(s) URLs that are safe to hand to the shell:
/// no whitespace, control characters or quotes (a quote could smuggle extra
/// arguments into the browser's command line).
pub fn validate_http_url(url: &str) -> Result<(), String> {
    if url.len() > 4096 {
        return Err("URL is too long".into());
    }
    let lower = url.to_ascii_lowercase();
    let rest = if let Some(r) = lower.strip_prefix("https://") {
        r
    } else if let Some(r) = lower.strip_prefix("http://") {
        r
    } else {
        return Err("only http:// and https:// URLs can be opened".into());
    };
    if url.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '\'' | '`' | '<' | '>' | '\\' | '^' | '|')) {
        return Err("URL contains characters that are not allowed (spaces, quotes, backslashes); percent-encode them".into());
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    // Strip optional userinfo and port.
    let host = host.rsplit('@').next().unwrap_or("");
    let host = if host.starts_with('[') { host } else { host.split(':').next().unwrap_or("") };
    if host.is_empty() {
        return Err("URL has no host".into());
    }
    Ok(())
}

/// An application name must look like a name, never like a path, a URL, a
/// command line or a shell namespace reference.
pub fn validate_app_name(name: &str) -> Result<&str, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("application name is empty".into());
    }
    if name.chars().count() > 100 {
        return Err("application name is too long".into());
    }
    if name.starts_with('.') || name.starts_with('-') {
        return Err("application name must not start with '.' or '-'".into());
    }
    let bad = |c: char| c.is_control() || matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '%' | '^' | ';' | '=' | '`' | '$' | '{' | '}');
    if name.chars().any(bad) {
        return Err("application name must be a plain name, not a path, URL or command".into());
    }
    Ok(name)
}

fn fold(s: &str) -> String {
    s.to_lowercase()
}

/// Strip a trailing ".exe" (any case).
pub fn strip_exe(name: &str) -> &str {
    let n = name.len();
    if n >= 4 && name.is_char_boundary(n - 4) && name[n - 4..].eq_ignore_ascii_case(".exe") { &name[..n - 4] } else { name }
}

/// Pick the installed application whose display name best matches `query`:
/// an exact match, then a match on whole words ("chrome" in "Google
/// Chrome"), then the start of a word ("calc" in "Calculator"), then any
/// substring; ties go to the shortest name. Case-insensitive.
pub fn best_app_match<S: AsRef<str>>(query: &str, names: &[S]) -> Option<usize> {
    let q = fold(strip_exe(query.trim()));
    if q.is_empty() {
        return None;
    }
    let mut best: Option<(u8, usize, usize)> = None; // (class, length, index)
    for (i, name) in names.iter().enumerate() {
        let n = fold(name.as_ref().trim());
        let class = if n == q {
            0
        } else {
            // Best class over every place the query occurs in the name.
            let mut class = None;
            for (at, _) in n.match_indices(&q) {
                let starts_word = !n[..at].ends_with(|c: char| c.is_alphanumeric());
                let ends_word = !n[at + q.len()..].starts_with(|c: char| c.is_alphanumeric());
                let here = match (starts_word, ends_word) {
                    (true, true) => 1,
                    (true, false) => 2,
                    _ => 3,
                };
                class = Some(class.map_or(here, |c: u8| c.min(here)));
            }
            match class {
                Some(c) => c,
                None => continue,
            }
        };
        let key = (class, n.chars().count(), i);
        if best.is_none_or(|b| key < b) {
            best = Some(key);
        }
    }
    best.map(|b| b.2)
}

/// Whether a running process (by executable file stem) is the application
/// the caller named, e.g. "Chrome" / "chrome.exe" vs stem "chrome", or
/// "Visual Studio Code" vs "code" is NOT matched (only exact, ignoring case,
/// spaces and a trailing ".exe").
pub fn exe_matches(query: &str, exe_stem: &str) -> bool {
    let squash = |s: &str| fold(strip_exe(s.trim())).chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let (q, e) = (squash(query), squash(exe_stem));
    !q.is_empty() && q == e
}

/// File stem of a Windows path ("C:\\x\\Chrome.exe" -> "Chrome").
pub fn exe_stem(path: &str) -> &str {
    let file = path.rsplit(['\\', '/']).next().unwrap_or(path);
    strip_exe(file)
}

// ---------------------------------------------------------------- displays

/// One monitor as Windows describes it (physical pixels, virtual desktop).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorDesc {
    pub rect: ScreenRect,
    pub primary: bool,
    /// Effective DPI (96 = 100 %).
    pub dpi: u32,
    /// Device name, e.g. "DISPLAY1".
    pub name: String,
}

/// Give monitors a stable order: the primary first, then left to right, top
/// to bottom. The position in this order is the display index.
pub fn order_monitors(monitors: &mut [MonitorDesc]) {
    monitors.sort_by_key(|m| (!m.primary, m.rect.left, m.rect.top));
}

/// Device names look like `\\.\DISPLAY1`; keep the readable tail.
pub fn display_name(device: &str) -> String {
    device.trim_start_matches(['\\', '.']).to_string()
}

pub fn display_infos(monitors: &[MonitorDesc]) -> Vec<DisplayInfo> {
    monitors
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let t = Transform::new(m.rect);
            DisplayInfo {
                index: i as u32,
                name: m.name.clone(),
                primary: m.primary,
                width: t.obs_width,
                height: t.obs_height,
                bounds: Rect {
                    x: m.rect.left as f64,
                    y: m.rect.top as f64,
                    width: m.rect.width as f64,
                    height: m.rect.height as f64,
                },
                scale: m.dpi.max(1) as f64 / 96.0,
            }
        })
        .collect()
}

/// Index of the monitor that holds most of a window (left, top, right,
/// bottom in physical pixels). Falls back to the nearest monitor, then 0.
pub fn monitor_for_rect(monitors: &[MonitorDesc], left: i32, top: i32, right: i32, bottom: i32) -> usize {
    let overlap = |m: &MonitorDesc| {
        let w = (right.min(m.rect.left + m.rect.width) as i64 - left.max(m.rect.left) as i64).max(0);
        let h = (bottom.min(m.rect.top + m.rect.height) as i64 - top.max(m.rect.top) as i64).max(0);
        w * h
    };
    if let Some((i, m)) = monitors.iter().enumerate().max_by_key(|(i, m)| (overlap(m), std::cmp::Reverse(*i)))
        && overlap(m) > 0
    {
        return i;
    }
    // Nothing overlaps (minimised or off-screen window): nearest by centre.
    let (cx, cy) = ((left as i64 + right as i64) / 2, (top as i64 + bottom as i64) / 2);
    let distance = |m: &MonitorDesc| {
        let dx = (m.rect.left as i64 - cx).max(cx - (m.rect.left + m.rect.width) as i64).max(0);
        let dy = (m.rect.top as i64 - cy).max(cy - (m.rect.top + m.rect.height) as i64).max(0);
        dx * dx + dy * dy
    };
    monitors.iter().enumerate().min_by_key(|(i, m)| (distance(m), *i)).map(|(i, _)| i).unwrap_or(0)
}

// ------------------------------------------------------------- pointer paths

/// Longest step between two pointer positions while a button is down.
pub const DRAG_STEP_PX: i64 = 40;
/// Bounds on the number of steps per segment, so short drags still cross the
/// drag threshold in several moves and long ones do not take seconds.
pub const DRAG_MIN_STEPS: i64 = 6;
pub const DRAG_MAX_STEPS: i64 = 40;

/// Every pointer position of a drag after the press: straight segments
/// through `points` (press point first), each cut into small steps so the
/// application sees a pointer travelling, not teleporting. The press point
/// itself is not included; the last entry is always the last point.
pub fn drag_path(points: &[(i32, i32)]) -> Vec<(i32, i32)> {
    let mut path = Vec::new();
    for pair in points.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let (dx, dy) = (b.0 as i64 - a.0 as i64, b.1 as i64 - a.1 as i64);
        let longest = dx.abs().max(dy.abs());
        let steps = (longest / DRAG_STEP_PX).clamp(DRAG_MIN_STEPS, DRAG_MAX_STEPS);
        for i in 1..=steps {
            path.push(((a.0 as i64 + dx * i / steps) as i32, (a.1 as i64 + dy * i / steps) as i32));
        }
    }
    path
}

/// Longest `hold_ms` honoured for a long press.
pub const MAX_HOLD_MS: u32 = 10_000;

// -------------------------------------------------------------- ghost mode

/// How a plain left click on an element can be done through UI Automation
/// instead of the pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GhostPattern {
    /// Invoke pattern: buttons, links.
    Invoke,
    /// Toggle pattern: check boxes.
    Toggle,
    /// SelectionItem pattern: radio buttons, tabs, list and tree items.
    Select,
    /// ExpandCollapse pattern: combo boxes.
    ExpandCollapse,
    /// ExpandCollapse when the item has a submenu, otherwise Invoke.
    ExpandOrInvoke,
    /// Give it keyboard focus: text fields.
    Focus,
}

/// The pattern that stands in for a single left click on a control of this
/// role. `None`: only the pointer will do (sliders, images, text, ...).
pub fn ghost_pattern(role: &str) -> Option<GhostPattern> {
    match role {
        "button" | "link" | "dockitem" => Some(GhostPattern::Invoke),
        "checkbox" => Some(GhostPattern::Toggle),
        // "other" is a list, tree or grid item: a click selects it. (Invoke
        // would be a double-click, e.g. opening a file.)
        "radio" | "tab" | "other" => Some(GhostPattern::Select),
        "combobox" => Some(GhostPattern::ExpandCollapse),
        "menuitem" | "menubaritem" => Some(GhostPattern::ExpandOrInvoke),
        "textfield" | "securetextfield" => Some(GhostPattern::Focus),
        _ => None,
    }
}

// ------------------------------------------------------ transient surfaces

/// What a top-level window lying above the foreground window is to us.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceKind {
    Menu,
    Window,
}

/// Decide whether a visible top-level window above the foreground window is
/// one of its transient surfaces (open menu, pop-up, drop-down, dialog).
pub fn surface_kind(class_name: &str, same_process: bool, owned_by_foreground: bool) -> Option<SurfaceKind> {
    // The classic menu window class: always a menu, whoever owns it.
    if class_name == "#32768" {
        return Some(SurfaceKind::Menu);
    }
    // Shell furniture that shares a process with Explorer windows, and
    // helper windows that are never something to click.
    const NEVER: [&str; 9] = [
        "Shell_TrayWnd",
        "Shell_SecondaryTrayWnd",
        "Progman",
        "WorkerW",
        "tooltips_class32",
        "IME",
        "MSCTFIME UI",
        "Default IME",
        "SysShadow",
    ];
    if NEVER.contains(&class_name) {
        return None;
    }
    if !(same_process || owned_by_foreground) {
        return None;
    }
    let lower = class_name.to_ascii_lowercase();
    if lower.contains("menu") || lower.contains("dropdown") || lower == "combolbox" {
        Some(SurfaceKind::Menu)
    } else {
        Some(SurfaceKind::Window)
    }
}

// ---------------------------------------------------------------- shortcuts

/// Split classic menu item text: "&Save\tCtrl+S" -> ("Save", Some("Ctrl+S")).
/// Removes the `&` that marks the access key ("&&" is a literal ampersand).
pub fn split_menu_text(text: &str) -> (String, Option<String>) {
    let (label, accel) = match text.split_once('\t') {
        Some((l, a)) => (l, Some(a.trim())),
        None => (text, None),
    };
    let mut clean = String::with_capacity(label.len());
    let mut chars = label.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&' {
            if chars.peek() == Some(&'&') {
                chars.next();
                clean.push('&');
            }
            continue;
        }
        clean.push(c);
    }
    // East Asian menus write the access key as a suffix: "保存(S)".
    let mut clean = clean.trim().trim_end_matches('…').trim_end_matches("...").trim().to_string();
    if clean.ends_with(')')
        && let Some(open) = clean.rfind('(')
        && clean[open..].chars().count() == 3
        && open > 0
    {
        clean.truncate(open);
        clean = clean.trim().to_string();
    }
    (clean, accel.filter(|a| !a.is_empty()).map(str::to_string))
}

fn accelerator_modifier(word: &str) -> Option<Modifier> {
    // English plus the names Windows uses in German, French, Spanish,
    // Italian, Portuguese and Dutch menus.
    match word {
        "ctrl" | "control" | "ctl" | "strg" | "steuerung" => Some(Modifier::Ctrl),
        "alt" | "option" => Some(Modifier::Alt),
        "shift" | "umschalt" | "umschalttaste" | "maj" | "mayús" | "mayus" | "maiusc" | "maiús" => {
            Some(Modifier::Shift)
        }
        "win" | "windows" | "cmd" | "super" | "meta" => Some(Modifier::Cmd),
        _ => None,
    }
}

fn accelerator_key(word: &str) -> Option<String> {
    let named = match word {
        "esc" | "escape" | "échap" | "echap" => "escape",
        "del" | "delete" | "entf" | "suppr" | "supr" | "canc" => "delete",
        "enter" | "return" | "eingabe" | "entrée" | "entree" | "intro" | "invio" => "enter",
        "tab" | "tabulator" => "tab",
        "space" | "spacebar" | "leertaste" | "espace" | "espacio" | "barra espaciadora" => "space",
        "backspace" | "bksp" | "rücktaste" | "retour arrière" | "retroceso" => "backspace",
        "home" | "pos1" | "inicio" | "origine" => "home",
        "end" | "ende" | "fin" | "fine" => "end",
        "pgup" | "page up" | "pageup" | "bild auf" | "re pág" => "pageup",
        "pgdn" | "pgdown" | "page down" | "pagedown" | "bild ab" | "av pág" => "pagedown",
        "up" | "up arrow" | "arrow up" | "nach-oben" => "up",
        "down" | "down arrow" | "arrow down" | "nach-unten" => "down",
        "left" | "left arrow" | "arrow left" | "nach-links" => "left",
        "right" | "right arrow" | "arrow right" | "nach-rechts" => "right",
        "plus" | "+" => "plus",
        "minus" | "-" => "minus",
        "comma" | "," => "comma",
        "period" | "." => "period",
        "slash" | "/" => "slash",
        _ => "",
    };
    if !named.is_empty() {
        return Some(named.to_string());
    }
    let mut chars = word.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if !c.is_whitespace() && !c.is_control() => Some(c.to_string()),
        (Some('f'), Some(_)) => match word[1..].parse::<u8>() {
            Ok(n) if (1..=24).contains(&n) => Some(format!("f{n}")),
            _ => None,
        },
        _ => None,
    }
}

fn normalise_one_accelerator(text: &str) -> Option<String> {
    let lower = text.trim().to_lowercase();
    if lower.is_empty() || lower.chars().count() > 40 {
        return None;
    }
    // "Ctrl++" and "Ctrl + +": a trailing plus is the key itself.
    let (body, trailing_plus) = match lower.strip_suffix('+') {
        Some(rest) if rest.is_empty() || rest.trim_end().ends_with('+') => (rest.trim_end(), true),
        _ => (lower.as_str(), false),
    };
    let mut parts: Vec<&str> = body.split('+').map(str::trim).filter(|p| !p.is_empty()).collect();
    if trailing_plus {
        parts.push("+");
    }
    let (key_part, modifier_parts) = parts.split_last()?;
    let mut modifiers: Vec<Modifier> = Vec::new();
    for part in modifier_parts {
        let m = accelerator_modifier(part)?;
        if !modifiers.contains(&m) {
            modifiers.push(m);
        }
    }
    let key = accelerator_key(key_part)?;
    // A lone printable character is an access key or noise, not a shortcut
    // worth remembering; function and named keys stand on their own.
    let stands_alone = matches!(key.as_str(), "delete" | "escape" | "backspace" | "home" | "end" | "pageup" | "pagedown")
        || (key.len() > 1 && key.starts_with('f') && key[1..].bytes().all(|b| b.is_ascii_digit()));
    if modifiers.is_empty() && !stands_alone {
        return None;
    }
    let mut out = String::new();
    for (m, name) in
        [(Modifier::Ctrl, "ctrl"), (Modifier::Alt, "alt"), (Modifier::Shift, "shift"), (Modifier::Cmd, "cmd")]
    {
        if modifiers.contains(&m) {
            out.push_str(name);
            out.push('+');
        }
    }
    out.push_str(&key);
    // Only ever hand out something `Action::Key` will accept.
    onthefly_types::keys::parse_combo(&out).ok().map(|_| out)
}

/// Turn accelerator text from an application ("Ctrl+Shift+Esc", "Strg+S",
/// "Alt+F4", "F5", "Del", "Ctrl+C, Ctrl+Ins") into `Action::Key` form
/// ("ctrl+shift+escape"). `None` if it is not a shortcut we can press.
/// When several are listed, the first usable one wins.
pub fn normalise_accelerator(text: &str) -> Option<String> {
    text.split(", ").flat_map(|part| part.split(';')).find_map(normalise_one_accelerator)
}

/// A key for `Action::KeyDown` / `Action::KeyUp`: a modifier name or one
/// plain key, never a chord.
pub fn parse_hold_key(key: &str) -> Result<KeyCode, String> {
    if let Some(m) = onthefly_types::keys::parse_modifier(key) {
        return Ok(modifier_key(m));
    }
    let combo = onthefly_types::keys::parse_combo(key)?;
    if !combo.modifiers.is_empty() {
        return Err(format!("\"{key}\" is a chord; hold one key at a time"));
    }
    key_code(combo.key).ok_or_else(|| format!("unknown key \"{key}\""))
}

// ------------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(left: i32, top: i32, w: i32, h: i32) -> ScreenRect {
        ScreenRect { left, top, width: w, height: h }
    }

    #[test]
    fn observation_size_caps_long_edge() {
        let t = Transform::new(mon(0, 0, 3840, 2160));
        assert_eq!((t.obs_width, t.obs_height), (1568, 882));
        let t = Transform::new(mon(0, 0, 1280, 720));
        assert_eq!((t.obs_width, t.obs_height), (1280, 720));
        let t = Transform::new(mon(0, 0, 1440, 2560));
        assert_eq!((t.obs_width, t.obs_height), (882, 1568));
        let t = Transform::new(mon(0, 0, 0, 0));
        assert_eq!((t.obs_width, t.obs_height), (1, 1));
    }

    #[test]
    fn maps_points_both_ways() {
        let t = Transform::new(mon(0, 0, 3840, 2160));
        assert_eq!(t.to_screen(Point { x: 0.0, y: 0.0 }), Some((0, 0)));
        assert_eq!(t.to_screen(Point { x: 784.0, y: 441.0 }), Some((1920, 1080)));
        // The far edge is inside the screen, not one pixel past it.
        assert_eq!(t.to_screen(Point { x: 1568.0, y: 882.0 }), Some((3839, 2159)));
        assert_eq!(t.to_screen(Point { x: -1.0, y: 5.0 }), None);
        assert_eq!(t.to_screen(Point { x: 1569.0, y: 5.0 }), None);
        assert_eq!(t.to_screen(Point { x: f64::NAN, y: 5.0 }), None);
        let p = t.point_to_obs(1920, 1080);
        assert!((p.x - 784.0).abs() < 0.01 && (p.y - 441.0).abs() < 0.01);
        // Cursor on another monitor is clamped.
        assert_eq!(t.point_to_obs(-500, 99999), Point { x: 0.0, y: 882.0 });
    }

    #[test]
    fn round_trips_every_observation_pixel_centre() {
        let t = Transform::new(mon(0, 0, 2560, 1440));
        for ox in 0..t.obs_width {
            let (sx, _) = t.to_screen(Point { x: ox as f64 + 0.5, y: 0.5 }).unwrap();
            let back = t.point_to_obs(sx, 0);
            assert!((back.x - (ox as f64 + 0.5)).abs() <= 1.0, "{ox} -> {sx} -> {}", back.x);
        }
    }

    #[test]
    fn honours_monitor_origin() {
        // Primary is always at (0,0) on Windows, but do not rely on it.
        let t = Transform::new(mon(-1920, 100, 1920, 1080));
        assert_eq!(t.to_screen(Point { x: 10.0, y: 10.0 }), Some((-1908, 112)));
        let r = t.rect_to_obs(-1920.0, 100.0, -1920.0 + 196.0, 149.0).unwrap();
        assert_eq!(r, Rect { x: 0.0, y: 0.0, width: 160.1, height: 40.0 });
    }

    #[test]
    fn clips_rects_to_monitor() {
        let t = Transform::new(mon(0, 0, 1000, 500));
        assert_eq!(t.rect_to_obs(-50.0, -50.0, 100.0, 100.0), Some(Rect { x: 0.0, y: 0.0, width: 100.0, height: 100.0 }));
        assert_eq!(t.rect_to_obs(1200.0, 10.0, 1300.0, 20.0), None);
        assert_eq!(t.rect_to_obs(10.0, 10.0, 10.0, 20.0), None);
        assert_eq!(t.rect_to_obs(f64::INFINITY, 0.0, 1.0, 1.0), None);
    }

    #[test]
    fn normalised_coordinates_survive_windows_rounding() {
        // Two documented/observed conversions Windows may apply.
        let a = |n: i64, ext: i64| (n * ext) / 65536;
        let b = |n: i64, ext: i64| (n * (ext - 1) + 32767) / 65535;
        for &(origin, extent) in &[(0, 1920), (0, 3840), (-1920, 5760), (-2560, 6400), (0, 1)] {
            for rel in (0..extent).step_by(7).chain([extent - 1]) {
                let px = origin + rel;
                let n = normalise_absolute(px, origin, extent) as i64;
                assert!((0..=65535).contains(&n));
                assert_eq!(a(n, extent as i64), rel as i64, "floor model, px {px} of {extent}");
                assert_eq!(b(n, extent as i64), rel as i64, "rounded model, px {px} of {extent}");
            }
        }
        // Out-of-range pixels clamp to the desktop.
        assert_eq!(normalise_absolute(-10, 0, 1920), normalise_absolute(0, 0, 1920));
        assert_eq!(normalise_absolute(5000, 0, 1920), normalise_absolute(1919, 0, 1920));
    }

    #[test]
    fn classifies_control_types() {
        use control_type::*;
        assert_eq!(classify(BUTTON, 0, false, false).role, Some("button"));
        assert_eq!(classify(EDIT, 0, false, false).role, Some("textfield"));
        assert_eq!(classify(EDIT, 0, true, false).role, Some("securetextfield"));
        assert_eq!(classify(HYPERLINK, 0, false, false).role, Some("link"));
        assert_eq!(classify(TAB_ITEM, 0, false, false).role, Some("tab"));
        assert_eq!(classify(LIST_ITEM, 0, false, false), Classified { role: Some("other"), descend: true });
        assert_eq!(classify(DOCUMENT, 0, false, false), Classified { role: None, descend: true });
        assert_eq!(classify(DOCUMENT, 0, false, true).role, Some("textfield"));
        assert_eq!(classify(SCROLL_BAR, 0, false, false), Classified { role: None, descend: false });
        // Window, pane, group, unknown: containers.
        assert_eq!(classify(50033, 0, false, false), Classified { role: None, descend: true });
        assert_eq!(classify(1, 0, false, false), Classified { role: None, descend: true });
        assert!(is_secret_role("securetextfield") && !is_secret_role("textfield"));
        assert!(role_has_text_value("textfield") && !role_has_text_value("securetextfield"));
    }

    #[test]
    fn cleans_text() {
        assert_eq!(clean_text("  Save\r\n  As…  ", 50), "Save As…");
        assert_eq!(clean_text("abcdef", 3), "abc…");
        assert_eq!(clean_text("ab cd", 3), "ab…");
        assert_eq!(clean_text("Tiếng Việt 日本語", 50), "Tiếng Việt 日本語");
        assert_eq!(clean_text("", 5), "");
    }

    fn cand(role: &'static str, label: &str, x: f64, y: f64, focused: bool) -> Candidate {
        Candidate {
            role,
            label: label.into(),
            value: None,
            frame: Rect { x, y, width: 50.0, height: 20.0 },
            enabled: true,
            focused,
            front: false,
            key: 0,
        }
    }

    fn fin(candidates: Vec<Candidate>, max: usize) -> Vec<UiElement> {
        finalize_elements(candidates, max).into_iter().map(|(e, _)| e).collect()
    }

    #[test]
    fn caps_and_orders_elements() {
        let c = vec![
            cand("text", "Heading", 0.0, 0.0, false),
            cand("image", "", 5.0, 5.0, false),
            cand("button", "B", 300.0, 100.0, false),
            cand("text", "focused text", 0.0, 400.0, true),
            cand("button", "A", 10.0, 102.0, false),
            cand("image", "Logo", 0.0, 500.0, false),
        ];
        let all = fin(c.clone(), 10);
        let labels: Vec<_> = all.iter().map(|e| e.label.as_str()).collect();
        assert_eq!(labels, ["Heading", "A", "B", "focused text", "Logo"]);
        assert_eq!(all[0].id, "e1");
        assert_eq!(all[4].id, "e5");

        let capped = fin(c, 3);
        let labels: Vec<_> = capped.iter().map(|e| e.label.as_str()).collect();
        // Focused element and the buttons win over plain text and images.
        assert_eq!(labels, ["A", "B", "focused text"]);
        assert_eq!(fin(vec![cand("button", "x", 0.0, 0.0, false)], 0).len(), 0);
    }

    #[test]
    fn finds_smallest_element_at_point() {
        let mut els = fin(vec![cand("other", "row", 0.0, 0.0, false), cand("button", "x", 10.0, 5.0, false)], 10);
        els[0].frame = Rect { x: 0.0, y: 0.0, width: 500.0, height: 40.0 };
        els[1].frame = Rect { x: 10.0, y: 5.0, width: 20.0, height: 20.0 };
        assert_eq!(element_at(&els, Point { x: 15.0, y: 10.0 }).unwrap().label, "x");
        assert_eq!(element_at(&els, Point { x: 200.0, y: 10.0 }).unwrap().label, "row");
        assert!(element_at(&els, Point { x: 200.0, y: 100.0 }).is_none());
    }

    #[test]
    fn maps_keys() {
        use onthefly_types::keys::parse_combo;
        let k = |s: &str| key_code(parse_combo(s).unwrap().key).unwrap();
        assert_eq!(k("a"), KeyCode::Vk { vk: 0x41, extended: false });
        assert_eq!(k("cmd+shift+t"), KeyCode::Vk { vk: 0x54, extended: false });
        assert_eq!(k("7"), KeyCode::Vk { vk: 0x37, extended: false });
        assert_eq!(k("enter"), KeyCode::Vk { vk: 0x0D, extended: false });
        assert_eq!(k("delete"), KeyCode::Vk { vk: 0x2E, extended: true });
        assert_eq!(k("left"), KeyCode::Vk { vk: 0x25, extended: true });
        assert_eq!(k("f1"), KeyCode::Vk { vk: 0x70, extended: false });
        assert_eq!(k("f24"), KeyCode::Vk { vk: 0x87, extended: false });
        assert_eq!(k("ctrl+plus"), KeyCode::Vk { vk: 0xBB, extended: false });
        assert_eq!(k("ctrl+minus"), KeyCode::Vk { vk: 0xBD, extended: false });
        assert_eq!(k("ctrl+/"), KeyCode::Layout('/'));
        assert_eq!(k("é"), KeyCode::Layout('é'));
        assert_eq!(key_code(Key::F(0)), None);
        assert_eq!(key_code(Key::F(25)), None);
        assert_eq!(modifier_key(Modifier::Cmd), KeyCode::Vk { vk: 0x5B, extended: true });
        assert_eq!(modifier_key(Modifier::Alt), KeyCode::Vk { vk: 0x12, extended: false });
    }

    #[test]
    fn splits_text_into_typing_steps() {
        use TypeUnit::*;
        let u: Vec<_> = type_units("a\r\nb\nc\rd\t\u{7}é😀").collect();
        assert_eq!(u, [Char('a'), Enter, Char('b'), Enter, Char('c'), Enter, Char('d'), Tab, Char('é'), Char('😀')]);
        assert_eq!(type_units("").count(), 0);
        // The emoji needs a surrogate pair when sent.
        assert_eq!('😀'.len_utf16(), 2);
    }

    #[test]
    fn wheel_direction_and_cap() {
        assert_eq!(vertical_wheel(3), (3, -120));
        assert_eq!(vertical_wheel(-2), (2, 120));
        assert_eq!(vertical_wheel(0).0, 0);
        assert_eq!(vertical_wheel(10_000), (MAX_SCROLL_LINES as u32, -120));
        assert_eq!(vertical_wheel(i32::MIN), (MAX_SCROLL_LINES as u32, 120));
        assert_eq!(horizontal_wheel(2), (2, 120));
        assert_eq!(horizontal_wheel(-2), (2, -120));
    }

    #[test]
    fn pointer_deadband_and_coalescing() {
        let mut c = Coalescer::new();
        let mv = |x, y| RawInput::Move { x, y };
        assert_eq!(c.feed(5000, mv(100, 100)), None); // first sighting sets the anchor
        assert_eq!(c.feed(5010, mv(101, 101)), None); // jitter
        assert_eq!(c.feed(5020, mv(102, 102)), None);
        assert_eq!(c.feed(5030, mv(104, 100)), Some(UserInput::Pointer));
        // Moving fast: only one report per 100 ms.
        let mut reports = 0;
        for i in 1..=99u32 {
            if c.feed(5030 + i * 10, mv(104 + 10 * i as i32, 100)).is_some() {
                reports += 1;
            }
        }
        assert!((9..=10).contains(&reports), "{reports}");
    }

    #[test]
    fn slow_drift_never_reports() {
        let mut c = Coalescer::new();
        c.feed(0, RawInput::Move { x: 0, y: 0 });
        for i in 1..50 {
            // One pixel every two seconds.
            assert_eq!(c.feed(i * 2000, RawInput::Move { x: i as i32, y: 0 }), None);
        }
    }

    #[test]
    fn keys_buttons_and_escape() {
        let mut c = Coalescer::new();
        let down = RawInput::KeyDown { escape: false };
        assert_eq!(c.feed(0, down), Some(UserInput::Key));
        assert_eq!(c.feed(30, down), None);
        assert_eq!(c.feed(99, down), None);
        assert_eq!(c.feed(100, down), Some(UserInput::Key));
        assert_eq!(c.feed(101, RawInput::KeyUp { escape: false }), None);
        // A different kind is not held back by the key report.
        assert_eq!(c.feed(102, RawInput::Button), Some(UserInput::Button));
        assert_eq!(c.feed(103, RawInput::Button), None);

        // Two quick Escape presses are both reported; auto-repeat is not.
        let esc = RawInput::KeyDown { escape: true };
        let esc_up = RawInput::KeyUp { escape: true };
        assert_eq!(c.feed(200, esc), Some(UserInput::Escape));
        assert_eq!(c.feed(210, esc), None);
        assert_eq!(c.feed(220, esc_up), None);
        assert_eq!(c.feed(230, esc), Some(UserInput::Escape));
    }

    #[test]
    fn coalescing_survives_tick_wraparound() {
        let mut c = Coalescer::new();
        let down = RawInput::KeyDown { escape: false };
        assert_eq!(c.feed(u32::MAX - 20, down), Some(UserInput::Key));
        assert_eq!(c.feed(10, down), None); // 31 ms later
        assert_eq!(c.feed(90, down), Some(UserInput::Key)); // 111 ms later
    }

    #[test]
    fn validates_urls() {
        assert!(validate_http_url("https://example.com").is_ok());
        assert!(validate_http_url("HTTP://Example.com/a?b=c#d").is_ok());
        assert!(validate_http_url("https://user@example.com:8443/x").is_ok());
        assert!(validate_http_url("https://[::1]:8080/").is_ok());
        assert!(validate_http_url("https://vi.wikipedia.org/wiki/Việt_Nam").is_ok());
        for bad in [
            "",
            "example.com",
            "file:///C:/Windows/System32/calc.exe",
            "ms-settings:privacy",
            "javascript:alert(1)",
            "C:\\Windows\\System32\\calc.exe",
            "https://",
            "https:///path",
            "https://:80/",
            "https://example.com/ --flag",
            "https://example.com/\" --flag",
            "https://example.com/\n",
            "https://example.com\\evil",
            " https://example.com",
        ] {
            assert!(validate_http_url(bad).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn validates_app_names() {
        assert_eq!(validate_app_name("  Google Chrome "), Ok("Google Chrome"));
        assert!(validate_app_name("Notepad++").is_ok());
        assert!(validate_app_name("Zalo").is_ok());
        assert!(validate_app_name("AT&T (beta) 2.0").is_ok());
        for bad in [
            "",
            "   ",
            "C:\\Windows\\System32\\cmd.exe",
            "..\\evil",
            "\\\\server\\share\\evil.exe",
            "cmd /c del",
            "https://example.com",
            "shell:startup",
            "calc\" & whoami",
            "%COMSPEC%",
            "-flag",
            ".hidden",
            "a\nb",
        ] {
            assert!(validate_app_name(bad).is_err(), "{bad:?} should be rejected");
        }
        assert!(validate_app_name(&"x".repeat(101)).is_err());
    }

    #[test]
    fn matches_app_names() {
        let names = ["Google Chrome", "Chrome Remote Desktop", "Notepad", "Notepad++", "Visual Studio Code", "Code Writer", "Word", "WordPad"];
        let pick = |q: &str| best_app_match(q, &names).map(|i| names[i]);
        assert_eq!(pick("notepad"), Some("Notepad"));
        assert_eq!(pick("Notepad++"), Some("Notepad++"));
        assert_eq!(pick("chrome"), Some("Google Chrome"));
        assert_eq!(pick("chrome.exe"), Some("Google Chrome"));
        assert_eq!(pick("word"), Some("Word"));
        assert_eq!(pick("visual studio"), Some("Visual Studio Code"));
        assert_eq!(pick("code"), Some("Code Writer"));
        assert_eq!(pick("wordp"), Some("WordPad"));
        assert_eq!(pick("studio c"), Some("Visual Studio Code"));
        assert_eq!(pick("pad"), Some("Notepad"));
        assert_eq!(pick("spotify"), None);
        assert_eq!(pick(""), None);
    }

    #[test]
    fn matches_running_executables() {
        assert!(exe_matches("Chrome", "chrome"));
        assert!(exe_matches("chrome.exe", "Chrome"));
        assert!(exe_matches("Win Word", "WINWORD"));
        assert!(!exe_matches("Visual Studio Code", "Code"));
        assert!(!exe_matches("", ""));
        assert_eq!(exe_stem("C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe"), "chrome");
        assert_eq!(exe_stem("notepad.EXE"), "notepad");
        assert_eq!(exe_stem("weird"), "weird");
    }

    #[test]
    fn menu_roles_depend_on_the_parent() {
        use control_type::*;
        assert_eq!(classify(MENU_ITEM, MENU_BAR, false, false).role, Some("menubaritem"));
        assert_eq!(classify(MENU_ITEM, MENU, false, false).role, Some("menuitem"));
        assert_eq!(classify(MENU, 0, false, false), Classified { role: Some("menu"), descend: true });
        assert_eq!(classify(MENU_BAR, 0, false, false), Classified { role: None, descend: true });
        assert_eq!(classify(TITLE_BAR, 0, false, false), Classified { role: None, descend: true });
        assert_eq!(classify(WINDOW, 0, false, false).role, Some("window"));
        assert_eq!(system_role("button"), "dockitem");
        assert_eq!(system_role("text"), "text");
    }

    #[test]
    fn transient_surfaces_come_first_and_survive_the_cap() {
        let mut c = vec![
            cand("button", "A", 0.0, 0.0, false),
            cand("button", "B", 0.0, 30.0, false),
            cand("textfield", "focused", 0.0, 60.0, true),
        ];
        for (i, label) in ["Paste", "Copy", "Cut"].iter().enumerate() {
            let mut m = cand("menuitem", label, 400.0, 500.0 - 30.0 * i as f64, false);
            m.front = true;
            m.key = 10 + i;
            c.push(m);
        }
        let all = finalize_elements(c.clone(), 10);
        let labels: Vec<_> = all.iter().map(|(e, _)| e.label.as_str()).collect();
        assert_eq!(labels, ["Cut", "Copy", "Paste", "A", "B", "focused"]);
        assert_eq!(all[0].0.id, "e1");
        assert_eq!(all[0].1, 12); // keys travel with their elements
        let capped = fin(c, 4);
        let labels: Vec<_> = capped.iter().map(|e| e.label.as_str()).collect();
        assert_eq!(labels, ["Cut", "Copy", "Paste", "focused"]);
    }

    fn desc(left: i32, top: i32, w: i32, h: i32, primary: bool, dpi: u32, name: &str) -> MonitorDesc {
        MonitorDesc { rect: mon(left, top, w, h), primary, dpi, name: name.into() }
    }

    /// A 4K laptop panel at 200 % as primary, a 1440p monitor at 100 % to
    /// its left and slightly above, and a portrait 1080p at 125 % on the right.
    fn mixed_desktop() -> Vec<MonitorDesc> {
        let mut m = vec![
            desc(3840, -400, 1080, 1920, false, 120, "DISPLAY3"),
            desc(0, 0, 3840, 2160, true, 192, "DISPLAY1"),
            desc(-2560, -300, 2560, 1440, false, 96, "DISPLAY2"),
        ];
        order_monitors(&mut m);
        m
    }

    #[test]
    fn orders_and_describes_displays() {
        let m = mixed_desktop();
        let names: Vec<_> = m.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["DISPLAY1", "DISPLAY2", "DISPLAY3"]);
        let infos = display_infos(&m);
        assert_eq!(infos[0].index, 0);
        assert!(infos[0].primary && !infos[1].primary);
        assert_eq!((infos[0].width, infos[0].height, infos[0].scale), (1568, 882, 2.0));
        assert_eq!((infos[1].width, infos[1].height, infos[1].scale), (1568, 882, 1.0));
        assert_eq!((infos[2].width, infos[2].height, infos[2].scale), (882, 1568, 1.25));
        assert_eq!(infos[1].bounds, Rect { x: -2560.0, y: -300.0, width: 2560.0, height: 1440.0 });
        assert_eq!(display_name("\\\\.\\DISPLAY12"), "DISPLAY12");
    }

    #[test]
    fn finds_the_display_of_a_window() {
        let m = mixed_desktop();
        assert_eq!(monitor_for_rect(&m, 100, 100, 900, 700), 0);
        assert_eq!(monitor_for_rect(&m, -2000, 0, -1000, 600), 1);
        assert_eq!(monitor_for_rect(&m, 3900, 0, 4800, 900), 2);
        // Straddling: most of it is on the left monitor.
        assert_eq!(monitor_for_rect(&m, -900, 100, 300, 700), 1);
        // Minimised windows sit at (-32000, -32000): nearest monitor.
        assert_eq!(monitor_for_rect(&m, -32000, -32000, -31840, -31972), 1);
        assert_eq!(monitor_for_rect(&[], 0, 0, 10, 10), 0);
    }

    #[test]
    fn maps_points_on_every_display_of_a_mixed_desktop() {
        let m = mixed_desktop();
        // The virtual desktop spans all three.
        let (vx, vy) = (-2560, -400);
        let (vw, vh) = (3840 + 1080 + 2560, 2160 + 400);
        let windows = |n: i32, extent: i32| ((n as i64 * extent as i64) / 65536) as i32;
        for d in &m {
            let t = Transform::new(d.rect);
            // Corners and centre of observation space land inside the
            // monitor, at the matching physical pixel, through SendInput's
            // normalised coordinates and back.
            for (ox, oy) in [(0.0, 0.0), (t.obs_width as f64, t.obs_height as f64), (t.obs_width as f64 / 2.0, 10.5)] {
                let (sx, sy) = t.to_screen(Point { x: ox, y: oy }).unwrap();
                assert!(sx >= d.rect.left && sx < d.rect.left + d.rect.width, "{}: x {sx}", d.name);
                assert!(sy >= d.rect.top && sy < d.rect.top + d.rect.height, "{}: y {sy}", d.name);
                let nx = normalise_absolute(sx, vx, vw);
                let ny = normalise_absolute(sy, vy, vh);
                assert_eq!(vx + windows(nx, vw), sx, "{}", d.name);
                assert_eq!(vy + windows(ny, vh), sy, "{}", d.name);
                let back = t.point_to_obs(sx, sy);
                assert!((back.x - ox).abs() <= 1.0 && (back.y - oy).abs() <= 1.0, "{}", d.name);
            }
        }
        // Left monitor (negative origin): its top-left pixel and a frame.
        let t = Transform::new(m[1].rect);
        assert_eq!(t.to_screen(Point { x: 0.0, y: 0.0 }), Some((-2560, -300)));
        assert_eq!(t.to_screen(Point { x: 784.0, y: 441.0 }), Some((-1280, 420)));
        let r = t.rect_to_obs(-2560.0, -300.0, -1280.0, 420.0).unwrap();
        assert_eq!(r, Rect { x: 0.0, y: 0.0, width: 784.0, height: 441.0 });
        // An element on another display is not in this observation space.
        assert_eq!(t.rect_to_obs(100.0, 100.0, 300.0, 200.0), None);
        // Portrait monitor above the primary's top edge.
        let t = Transform::new(m[2].rect);
        assert_eq!(t.to_screen(Point { x: 0.0, y: 0.0 }), Some((3840, -400)));
        assert_eq!(t.point_to_obs(3840 + 540, -400 + 960), Point { x: 441.0, y: 784.0 });
    }

    #[test]
    fn drag_paths_travel_in_small_steps() {
        let p = drag_path(&[(0, 0), (400, 0)]);
        assert_eq!(p.len(), 10);
        assert_eq!(p.first(), Some(&(40, 0)));
        assert_eq!(p.last(), Some(&(400, 0)));
        // A short drag still moves several times.
        let p = drag_path(&[(10, 10), (16, 10)]);
        assert_eq!(p.len(), DRAG_MIN_STEPS as usize);
        assert_eq!(p.last(), Some(&(16, 10)));
        // A very long one is capped.
        assert_eq!(drag_path(&[(-3000, 0), (3000, 0)]).len(), DRAG_MAX_STEPS as usize);
        // Waypoints are passed through exactly, in order, across negative space.
        let p = drag_path(&[(-500, -100), (-100, -100), (-100, 300)]);
        assert!(p.contains(&(-100, -100)));
        assert_eq!(p.last(), Some(&(-100, 300)));
        let corner = p.iter().position(|q| *q == (-100, -100)).unwrap();
        assert!(p[..corner].iter().all(|q| q.1 == -100) && p[corner..].iter().all(|q| q.0 == -100));
        assert!(p.windows(2).all(|w| (w[1].0 - w[0].0).abs() <= 40 && (w[1].1 - w[0].1).abs() <= 40));
        assert!(drag_path(&[(5, 5)]).is_empty());
        assert!(drag_path(&[]).is_empty());
    }

    #[test]
    fn picks_ghost_patterns() {
        assert_eq!(ghost_pattern("button"), Some(GhostPattern::Invoke));
        assert_eq!(ghost_pattern("link"), Some(GhostPattern::Invoke));
        assert_eq!(ghost_pattern("checkbox"), Some(GhostPattern::Toggle));
        assert_eq!(ghost_pattern("radio"), Some(GhostPattern::Select));
        assert_eq!(ghost_pattern("tab"), Some(GhostPattern::Select));
        assert_eq!(ghost_pattern("other"), Some(GhostPattern::Select));
        assert_eq!(ghost_pattern("combobox"), Some(GhostPattern::ExpandCollapse));
        assert_eq!(ghost_pattern("menubaritem"), Some(GhostPattern::ExpandOrInvoke));
        assert_eq!(ghost_pattern("textfield"), Some(GhostPattern::Focus));
        for role in ["slider", "text", "image", "menu", "window", ""] {
            assert_eq!(ghost_pattern(role), None, "{role}");
        }
    }

    #[test]
    fn recognises_transient_surfaces() {
        use SurfaceKind::*;
        assert_eq!(surface_kind("#32768", false, false), Some(Menu));
        assert_eq!(surface_kind("Chrome_WidgetWin_2", true, false), Some(Window));
        assert_eq!(surface_kind("#32770", false, true), Some(Window));
        assert_eq!(surface_kind("ComboLBox", true, false), Some(Menu));
        assert_eq!(surface_kind("Net UI Tool Window Layered DropDown", true, true), Some(Menu));
        assert_eq!(surface_kind("Shell_TrayWnd", true, false), None);
        assert_eq!(surface_kind("tooltips_class32", true, true), None);
        assert_eq!(surface_kind("SomeOtherAppWindow", false, false), None);
    }

    #[test]
    fn splits_menu_text() {
        assert_eq!(split_menu_text("&Save\tCtrl+S"), ("Save".into(), Some("Ctrl+S".into())));
        assert_eq!(split_menu_text("Save &As...\tCtrl+Shift+S"), ("Save As".into(), Some("Ctrl+Shift+S".into())));
        assert_eq!(split_menu_text("Find && Replace…"), ("Find & Replace".into(), None));
        assert_eq!(split_menu_text("E&xit"), ("Exit".into(), None));
        assert_eq!(split_menu_text("保存(&S)\tCtrl+S"), ("保存".into(), Some("Ctrl+S".into())));
        assert_eq!(split_menu_text("Lưu\t"), ("Lưu".into(), None));
        assert_eq!(split_menu_text(""), (String::new(), None));
    }

    #[test]
    fn normalises_accelerators() {
        let n = |s: &str| normalise_accelerator(s);
        assert_eq!(n("Ctrl+S").as_deref(), Some("ctrl+s"));
        assert_eq!(n("Ctrl+Shift+Esc").as_deref(), Some("ctrl+shift+escape"));
        assert_eq!(n("Shift+Ctrl+Esc").as_deref(), Some("ctrl+shift+escape"));
        assert_eq!(n("Alt+F4").as_deref(), Some("alt+f4"));
        assert_eq!(n("F5").as_deref(), Some("f5"));
        assert_eq!(n("Del").as_deref(), Some("delete"));
        assert_eq!(n("Ctrl + Shift + N").as_deref(), Some("ctrl+shift+n"));
        assert_eq!(n("Ctrl++").as_deref(), Some("ctrl+plus"));
        assert_eq!(n("Ctrl+Plus").as_deref(), Some("ctrl+plus"));
        assert_eq!(n("Ctrl+-").as_deref(), Some("ctrl+minus"));
        assert_eq!(n("Ctrl+,").as_deref(), Some("ctrl+comma"));
        assert_eq!(n("Ctrl+PgDn").as_deref(), Some("ctrl+pagedown"));
        assert_eq!(n("Alt+Left Arrow").as_deref(), Some("alt+left"));
        assert_eq!(n("Win+E").as_deref(), Some("cmd+e"));
        assert_eq!(n("Ctrl+C, Ctrl+Ins").as_deref(), Some("ctrl+c"));
        assert_eq!(n("Ctrl+Ins, Ctrl+C").as_deref(), Some("ctrl+c"));
        // Localised menus.
        assert_eq!(n("Strg+Umschalt+S").as_deref(), Some("ctrl+shift+s"));
        assert_eq!(n("Strg+Entf").as_deref(), Some("ctrl+delete"));
        assert_eq!(n("Ctrl+Maj+N").as_deref(), Some("ctrl+shift+n"));
        assert_eq!(n("Ctrl+Mayús+T").as_deref(), Some("ctrl+shift+t"));
        assert_eq!(n("Ctrl+Maiusc+Canc").as_deref(), Some("ctrl+shift+delete"));
        // Not shortcuts we can or should press.
        for bad in ["", "S", "Ctrl", "Ctrl+", "Ctrl+Ins", "Hyper+X", "Ctrl+K Ctrl+S", "F99", "see manual", "+", "Enter", "Space", "Up"] {
            assert_eq!(n(bad), None, "{bad:?}");
        }
        // Everything we hand out parses as an Action::Key combo.
        for good in ["Ctrl+Shift+Esc", "Alt+F4", "F5", "Del", "Ctrl++", "Strg+Entf", "Win+Shift+S", "Ctrl+/"] {
            let keys = n(good).unwrap();
            assert!(onthefly_types::keys::parse_combo(&keys).is_ok(), "{good} -> {keys}");
        }
    }

    #[test]
    fn parses_keys_to_hold() {
        assert_eq!(parse_hold_key("shift"), Ok(KeyCode::Vk { vk: 0x10, extended: false }));
        assert_eq!(parse_hold_key("Cmd"), Ok(KeyCode::Vk { vk: 0x5B, extended: true }));
        assert_eq!(parse_hold_key("space"), Ok(KeyCode::Vk { vk: 0x20, extended: false }));
        assert_eq!(parse_hold_key("w"), Ok(KeyCode::Vk { vk: 0x57, extended: false }));
        assert_eq!(parse_hold_key("left"), Ok(KeyCode::Vk { vk: 0x25, extended: true }));
        assert_eq!(parse_hold_key("é"), Ok(KeyCode::Layout('é')));
        assert!(parse_hold_key("ctrl+c").is_err());
        assert!(parse_hold_key("").is_err());
        assert!(parse_hold_key("banana").is_err());
    }
}
