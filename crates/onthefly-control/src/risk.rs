//! The risk rules: which actions need the user's approval, and why.
//!
//! Everything here is a pure function over small tables so that each rule can
//! be read, explained to a user and tested on its own. A rule can only ever
//! add a confirmation. Nothing in this module can remove one.
//!
//! These rules are a tripwire for honest mistakes, not a sandbox. They look at
//! accessibility labels and key chords; an action with no label and no
//! recognised chord passes without a confirmation.

use onthefly_types::keys::{self, Key, Modifier};
use onthefly_types::{Action, ConfirmMode, UiElement};
use unicode_normalization::UnicodeNormalization;

pub use crate::text::Reason;
use crate::{catalog, describe};

/// The operating system the rules are evaluated for. Only the meaning of a
/// few key chords depends on it (`cmd+l` locks Windows but focuses the address
/// bar on macOS).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    MacOs,
    Windows,
    Other,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Platform::MacOs
        } else if cfg!(target_os = "windows") {
            Platform::Windows
        } else {
            Platform::Other
        }
    }
}

/// Which rule fired. Listed in the order they are evaluated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    /// Typing into a password field.
    PasswordField,
    /// Typing payment details into a site or application that paying is no
    /// part of.
    OutOfPlace,
    /// A click or drag lands on a control with a destructive label.
    RiskyLabel,
    /// Enter or Space is pressed while such a control has keyboard focus.
    RiskyFocus,
    /// A key chord that the built-in shortcut list marks as having
    /// consequences in the app or site in front.
    ListedShortcut,
    /// A key chord that quits, deletes, locks or sends.
    RiskyChord,
    /// Opening a URL that carries data to the site.
    UrlCarriesData,
    /// Opening a terminal or a system-settings app.
    SensitiveAppOpen,
    /// Clicking or typing while such an app is in front.
    SensitiveAppFront,
    /// The model itself flagged the action.
    ModelFlag,
    /// The user asked to confirm everything.
    EveryAction,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Risk {
    pub rule: Rule,
    /// Why; rendered in the user's language with [`Reason::text`].
    pub reason: Reason,
}

/// Everything the rules may look at.
pub struct Context<'a> {
    pub action: &'a Action,
    /// The model's own `risky` flag.
    pub model_risky: bool,
    pub mode: ConfirmMode,
    pub platform: Platform,
    /// Frontmost application name ("" if unknown).
    pub app: &'a str,
    /// What a click or press will hit, both ends of a drag, or where a held
    /// button is moved to or released. Empty if unknown.
    pub targets: &'a [UiElement],
    /// The control with keyboard focus, if known.
    pub focused: Option<&'a UiElement>,
    /// What earlier `KeyDown` / `MouseDown` actions are still holding.
    pub held: &'a Held,
    /// The marked built-in shortcut this key press amounts to in what is in
    /// front, if any: `catalog::consequence` for [`chords`] of the action.
    pub listed: Option<&'a catalog::Consequence>,
    /// Whether paying is part of what the place in front is for
    /// (`purpose::Told::takes_money`). `None` when that is not known, and
    /// then the out-of-place rule says nothing.
    pub takes_money: Option<bool>,
}

/// Keys and buttons held down across actions. A held modifier turns the next
/// plain key into a chord, and a held button turns the next move into a drag,
/// so the rules look at the action together with what is held.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Held {
    pub modifiers: Vec<Modifier>,
    pub keys: Vec<Key>,
    /// A mouse button is down.
    pub button: bool,
}

// ------------------------------------------------------------ label table

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelKind {
    Delete,
    Send,
    Money,
    Confirm,
    Session,
}

/// Words on a control that mean "this may not be undoable". Lower case,
/// matched on word boundaries, case-insensitively. To extend: add a row.
pub const LABEL_TERMS: &[(&str, LabelKind)] = &[
    // English
    ("delete", LabelKind::Delete),
    ("remove", LabelKind::Delete),
    ("erase", LabelKind::Delete),
    ("trash", LabelKind::Delete),
    ("discard", LabelKind::Delete),
    ("empty", LabelKind::Delete),
    ("overwrite", LabelKind::Delete),
    ("replace all", LabelKind::Delete),
    ("uninstall", LabelKind::Delete),
    ("format", LabelKind::Delete),
    ("reset", LabelKind::Delete),
    ("send", LabelKind::Send),
    ("submit", LabelKind::Send),
    ("publish", LabelKind::Send),
    ("post", LabelKind::Send),
    ("pay", LabelKind::Money),
    ("buy", LabelKind::Money),
    ("purchase", LabelKind::Money),
    ("order", LabelKind::Money),
    ("checkout", LabelKind::Money),
    ("check out", LabelKind::Money),
    ("transfer", LabelKind::Money),
    ("confirm", LabelKind::Confirm),
    ("sign out", LabelKind::Session),
    ("signout", LabelKind::Session),
    ("log out", LabelKind::Session),
    ("logout", LabelKind::Session),
    ("shut down", LabelKind::Session),
    ("shutdown", LabelKind::Session),
    ("restart", LabelKind::Session),
    // Vietnamese. Both tone placements are listed where both are in use.
    ("xóa", LabelKind::Delete),
    ("xoá", LabelKind::Delete),
    ("gỡ bỏ", LabelKind::Delete),
    ("gỡ cài đặt", LabelKind::Delete),
    ("đặt lại", LabelKind::Delete),
    ("gửi", LabelKind::Send),
    ("đăng bài", LabelKind::Send),
    ("thanh toán", LabelKind::Money),
    ("mua", LabelKind::Money),
    ("đặt hàng", LabelKind::Money),
    ("chuyển khoản", LabelKind::Money),
    ("chuyển tiền", LabelKind::Money),
    ("xác nhận", LabelKind::Confirm),
    ("đăng xuất", LabelKind::Session),
    ("tắt máy", LabelKind::Session),
    ("khởi động lại", LabelKind::Session),
];

/// Composed form, lower case: the form both labels and table terms are
/// compared in.
fn fold(s: &str) -> String {
    s.nfc().flat_map(char::to_lowercase).collect()
}

/// `needle` occurs in `hay` with no letter or digit directly on either side.
fn contains_word(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    hay.match_indices(needle).any(|(start, m)| {
        let before = hay[..start].chars().next_back();
        let after = hay[start + m.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}

/// The first vocabulary entry found in a control's label.
pub fn label_risk(label: &str) -> Option<LabelKind> {
    let label = fold(label);
    LABEL_TERMS.iter().find(|(term, _)| contains_word(&label, &fold(term))).map(|(_, kind)| *kind)
}

// ------------------------------------------------------------ chord table

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum On {
    Any,
    /// Everywhere except Windows.
    NotWindows,
    /// Everywhere except macOS.
    NotMac,
}

impl On {
    fn applies(self, platform: Platform) -> bool {
        match self {
            On::Any => true,
            On::NotWindows => platform != Platform::Windows,
            On::NotMac => platform != Platform::MacOs,
        }
    }
}

use Modifier::{Alt, Cmd, Ctrl, Shift};

/// What a risky key chord does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChordKind {
    /// Quits or closes an app.
    Quit,
    Delete,
    /// Locks, signs out of or interrupts the whole computer.
    System,
    /// Sends or submits in many apps.
    Send,
    /// Opens the Windows Run dialog.
    Run,
}

const QUIT: ChordKind = ChordKind::Quit;
const DELETE: ChordKind = ChordKind::Delete;
const SYSTEM: ChordKind = ChordKind::System;
const SEND: ChordKind = ChordKind::Send;
const RUN: ChordKind = ChordKind::Run;

/// Key chords that need approval. The modifier set must match exactly.
/// `Backspace` and `Delete` are both listed because the key labelled "delete"
/// on a Mac keyboard is Backspace.
const CHORDS: &[(&[Modifier], Key, On, ChordKind)] = &[
    (&[Cmd], Key::Char('q'), On::NotWindows, QUIT),
    (&[Alt], Key::F(4), On::Any, QUIT),
    (&[Cmd, Alt], Key::Escape, On::Any, QUIT),
    (&[Cmd], Key::Delete, On::Any, DELETE),
    (&[Cmd], Key::Backspace, On::Any, DELETE),
    (&[Shift], Key::Delete, On::Any, DELETE),
    (&[Cmd, Shift], Key::Delete, On::Any, DELETE),
    (&[Cmd, Shift], Key::Backspace, On::Any, DELETE),
    (&[Cmd, Alt], Key::Delete, On::Any, DELETE),
    (&[Cmd, Alt], Key::Backspace, On::Any, DELETE),
    (&[Ctrl, Shift], Key::Delete, On::Any, DELETE),
    (&[Ctrl, Shift], Key::Backspace, On::Any, DELETE),
    (&[Ctrl, Alt], Key::Delete, On::Any, SYSTEM),
    (&[Cmd, Ctrl], Key::Char('q'), On::Any, SYSTEM),
    (&[Cmd, Shift], Key::Char('q'), On::NotWindows, SYSTEM),
    (&[Cmd], Key::Char('l'), On::NotMac, SYSTEM),
    (&[Cmd], Key::Char('r'), On::NotMac, RUN),
    (&[Cmd], Key::Enter, On::Any, SEND),
    (&[Ctrl], Key::Enter, On::Any, SEND),
];

fn mask(modifiers: &[Modifier]) -> u8 {
    modifiers.iter().fold(0, |m, modifier| {
        m | match modifier {
            Cmd => 1,
            Ctrl => 2,
            Alt => 4,
            Shift => 8,
        }
    })
}

/// Why a key combo needs approval, if it does. Unparseable combos return
/// `None`; validation rejects them before they get here.
pub fn chord_risk(combo: &str, platform: Platform) -> Option<ChordKind> {
    let parsed = keys::parse_combo(combo).ok()?;
    chord_kind(mask(&parsed.modifiers), parsed.key, platform)
}

fn chord_kind(mods: u8, pressed: Key, platform: Platform) -> Option<ChordKind> {
    CHORDS
        .iter()
        .find(|(m, key, on, _)| on.applies(platform) && mask(m) == mods && *key == pressed)
        .map(|(_, _, _, kind)| *kind)
}

// -------------------------------------------------------------- app table

/// Names one application goes by. macOS backends report the display name
/// ("Google Chrome"), Windows backends the executable stem ("chrome",
/// "WINWORD"); a user typing a name into the blocked list may use either.
/// Every name in a row is the same app. Lower case; spacing is ignored when
/// comparing, so "windows terminal" also covers "WindowsTerminal".
pub const APP_ALIASES: &[&[&str]] = &[
    &["terminal"],
    &["windows terminal", "wt", "openconsole"],
    &["powershell", "windows powershell", "pwsh", "powershell_ise"],
    &["command prompt", "cmd", "conhost"],
    &["registry editor", "regedit", "regedt32"],
    &["task manager", "taskmgr"],
    &["system settings", "system preferences", "settings"],
    &["control panel", "control"],
    &["file explorer", "windows explorer", "explorer"],
    &["google chrome", "chrome"],
    &["microsoft edge", "msedge", "edge"],
    &["firefox", "mozilla firefox"],
    &["brave browser", "brave"],
    &["microsoft word", "word", "winword"],
    &["microsoft excel", "excel"],
    &["microsoft powerpoint", "powerpoint", "powerpnt"],
    &["microsoft outlook", "outlook", "olk"],
    &["microsoft onenote", "onenote"],
    &["microsoft teams", "teams", "ms-teams"],
    &["visual studio code", "code", "vs code"],
    &["telegram", "telegram desktop"],
    &["zalo"],
    &["1password", "1password 7", "1password 8"],
    &["bitwarden"],
    &["keepassxc", "keepass"],
];

/// Apps that can run arbitrary commands or change system-wide settings.
/// Compared with [`same_app`], so one name per app is enough.
pub const SENSITIVE_APPS: &[&str] = &[
    "terminal",
    "iterm",
    "iterm2",
    "warp",
    "alacritty",
    "kitty",
    "wezterm",
    "ghostty",
    "powershell",
    "command prompt",
    "windows terminal",
    "system settings",
    "control panel",
    "registry editor",
    "keychain access",
    "activity monitor",
    "task manager",
];

/// Lower case, trimmed, without a trailing `.app` or `.exe`.
pub fn normalise_app(name: &str) -> String {
    let lower = fold(name.trim());
    let stem = lower.strip_suffix(".app").or_else(|| lower.strip_suffix(".exe")).unwrap_or(&lower);
    stem.trim().to_string()
}

/// One comparable key per application: normalised, without spaces, hyphens
/// or underscores, and mapped to the first name of its alias row.
pub(crate) fn app_key(name: &str) -> String {
    let squash = |s: &str| s.chars().filter(|c| !matches!(c, ' ' | '-' | '_')).collect::<String>();
    let key = squash(&normalise_app(name));
    APP_ALIASES
        .iter()
        .find(|row| row.iter().any(|alias| squash(alias) == key))
        .map(|row| squash(row[0]))
        .unwrap_or(key)
}

/// Whether two names mean the same application. An empty name matches
/// nothing.
pub fn same_app(a: &str, b: &str) -> bool {
    let a = app_key(a);
    !a.is_empty() && a == app_key(b)
}

pub fn is_sensitive_app(name: &str) -> bool {
    SENSITIVE_APPS.iter().any(|s| same_app(s, name))
}

// -------------------------------------------------------------------- URLs

/// A path longer than this may be carrying data rather than naming a page.
pub const MAX_PLAIN_URL_PATH: usize = 80;
/// So may any URL longer than this.
pub const MAX_PLAIN_URL: usize = 200;

/// How a URL can carry data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlKind {
    /// A non-empty query string.
    Query,
    /// A non-empty fragment.
    Fragment,
    /// A user name or password before the host.
    UserInfo,
    /// A very long path or URL.
    Long,
}

/// Why opening this URL could send data somewhere, if it could. A plain
/// site or page address returns `None`. Opening a URL is the cheapest way to
/// leak what is on screen (`https://evil.example/?q=<what was read>`), so
/// anything that can carry a payload is shown to the user first.
pub fn url_risk(url: &str) -> Option<UrlKind> {
    let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    let (before_fragment, fragment) = after_scheme.split_once('#').unwrap_or((after_scheme, ""));
    let (location, query) = before_fragment.split_once('?').unwrap_or((before_fragment, ""));
    let (authority, path) = location.split_once('/').unwrap_or((location, ""));
    if !query.is_empty() && fragment.is_empty() && is_plain_search(url, authority, path, query) {
        None
    } else if !query.is_empty() {
        Some(UrlKind::Query)
    } else if !fragment.is_empty() {
        Some(UrlKind::Fragment)
    } else if authority.contains('@') {
        Some(UrlKind::UserInfo)
    } else if path.chars().count() > MAX_PLAIN_URL_PATH || url.chars().count() > MAX_PLAIN_URL {
        Some(UrlKind::Long)
    } else {
        None
    }
}

/// Longest search a URL may carry without the user being asked.
const MAX_SEARCH_QUERY: usize = 200;

/// A short search on a well-known search site: the most common thing a user
/// asks for, and one whose words go to the search engine the user would have
/// typed them into anyway, not to a site of someone else's choosing. Kept
/// narrow on purpose: https only, the exact host and path, nothing but the
/// search words (and a language hint), and short.
fn is_plain_search(url: &str, authority: &str, path: &str, query: &str) -> bool {
    // (host, path after the slash, the parameter that holds the search)
    const SITES: [(&str, &str, &str); 9] = [
        ("www.google.com", "search", "q"),
        ("google.com", "search", "q"),
        ("www.google.com.vn", "search", "q"),
        ("www.google.co.jp", "search", "q"),
        ("www.bing.com", "search", "q"),
        ("duckduckgo.com", "", "q"),
        ("www.youtube.com", "results", "search_query"),
        ("youtube.com", "results", "search_query"),
        ("search.brave.com", "search", "q"),
    ];
    if !url.get(..8).is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://")) || query.len() > MAX_SEARCH_QUERY {
        return false;
    }
    let host = authority.to_ascii_lowercase();
    let Some((_, _, search)) = SITES.iter().find(|(site, at, _)| host == *site && path == *at) else {
        return false;
    };
    let mut searched = false;
    for pair in query.split('&') {
        match pair.split_once('=') {
            Some((key, value)) if key == *search && !value.is_empty() && !searched => searched = true,
            // A language hint, as browsers add themselves: two letters or xx-XX.
            Some(("hl", value)) if value.len() <= 5 && value.chars().all(|c| c.is_ascii_alphabetic() || c == '-') => {}
            _ => return false,
        }
    }
    searched
}

// ------------------------------------------------------------------ rules

pub fn is_secure_field(element: &UiElement) -> bool {
    element.role.eq_ignore_ascii_case("securetextfield")
}

const SHIFT_ONLY: u8 = 8;

/// One key on its own, as `KeyDown` / `KeyUp` take it: a modifier name or
/// any key `Action::Key` accepts, without a chord.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SingleKey {
    Modifier(Modifier),
    Key(Key),
}

pub fn parse_single_key(key: &str) -> Result<SingleKey, String> {
    if let Some(modifier) = keys::parse_modifier(key) {
        return Ok(SingleKey::Modifier(modifier));
    }
    if key.contains('+') {
        return Err("give one key, not a chord; hold modifiers with separate key_down actions".into());
    }
    keys::parse_combo(key).map(|combo| SingleKey::Key(combo.key))
}

/// Every chord this action really produces once held modifiers and keys are
/// counted in, as (modifier mask, key). Holding cmd and then pressing q is
/// cmd+q, whichever way round and however it is spelled.
fn presses(action: &Action, held: &Held) -> Vec<(u8, Key)> {
    let down = mask(&held.modifiers);
    match action {
        Action::Key { combo } => match keys::parse_combo(combo) {
            Ok(parsed) => vec![(down | mask(&parsed.modifiers), parsed.key)],
            Err(_) => Vec::new(),
        },
        Action::KeyDown { key } => match parse_single_key(key) {
            Ok(SingleKey::Key(key)) => vec![(down, key)],
            // A modifier going down joins every key that is already down.
            Ok(SingleKey::Modifier(m)) => held.keys.iter().map(|key| (down | mask(&[m]), *key)).collect(),
            Err(_) => Vec::new(),
        },
        // With cmd, ctrl or alt down, typed characters are shortcuts.
        Action::TypeText { text } if down & !SHIFT_ONLY != 0 => {
            let mut out: Vec<(u8, Key)> = Vec::new();
            for c in text.chars() {
                let key = match c {
                    '\n' | '\r' => Key::Enter,
                    ' ' => Key::Space,
                    '\t' => Key::Tab,
                    c => Key::Char(c.to_lowercase().next().unwrap_or(c)),
                };
                if !out.contains(&(down, key)) {
                    out.push((down, key));
                }
            }
            out
        }
        _ => Vec::new(),
    }
}

/// What [`assess`] takes the action to press, held keys counted in: the one
/// value every chord rule and the built-in shortcut list are judged by.
pub fn chords(action: &Action, held: &Held) -> Vec<(u8, Key)> {
    presses(action, held)
}

/// Enter or Space without cmd/ctrl/alt: presses the focused control.
fn activates(action: &Action, held: &Held) -> bool {
    matches!(action, Action::Key { .. } | Action::KeyDown { .. })
        && presses(action, held)
            .iter()
            .any(|(mods, key)| mods & !SHIFT_ONLY == 0 && matches!(key, Key::Enter | Key::Space))
}

/// True if judging this action requires knowing which control has keyboard
/// focus: it may type into it or press it.
pub fn needs_focus(action: &Action) -> bool {
    let bare = Held::default();
    match action {
        Action::TypeText { .. } => true,
        Action::Key { .. } | Action::KeyDown { .. } => presses(action, &bare)
            .iter()
            .any(|(mods, key)| mods & !SHIFT_ONLY == 0 && matches!(key, Key::Enter | Key::Space | Key::Char(_))),
        _ => false,
    }
}

/// True if the action types into a password field, so its text must never be
/// shown or logged.
pub fn types_into_secure_field(action: &Action, focused: Option<&UiElement>, held: &Held) -> bool {
    types_text(action, held) && focused.is_some_and(is_secure_field)
}

/// Whether the action puts characters into whatever has keyboard focus.
fn types_text(action: &Action, held: &Held) -> bool {
    match action {
        Action::TypeText { .. } => true,
        Action::Key { .. } | Action::KeyDown { .. } => {
            presses(action, held).iter().any(|(mods, key)| mods & !SHIFT_ONLY == 0 && matches!(key, Key::Char(_)))
        }
        _ => false,
    }
}

fn risk(rule: Rule, reason: Reason) -> Option<Risk> {
    Some(Risk { rule, reason })
}

/// Decide whether the user must approve this action. `None` means no.
///
/// The first matching rule wins, most specific first, so the reason shown is
/// the most informative one.
pub fn assess(cx: &Context<'_>) -> Option<Risk> {
    // 1. Typing into a password field.
    if types_into_secure_field(cx.action, cx.focused, cx.held) {
        return risk(Rule::PasswordField, Reason::PasswordField);
    }

    // 1b. Typing card details somewhere that paying is no part of. The
    //     place's kind is only ever used like this, to add a question.
    if types_text(cx.action, cx.held)
        && cx.focused.is_some_and(|f| crate::purpose::pays_out_of_place(&f.label, cx.takes_money))
    {
        return risk(Rule::OutOfPlace, Reason::OutOfPlace);
    }

    // 2. A press, click, drag or drop on a control with a destructive label.
    //    While a button is held a move is a drag, and wherever it stops is
    //    where the button will come up, so that is judged as well.
    let presses_target = match cx.action {
        Action::Click { .. } | Action::Drag { .. } | Action::MouseDown { .. } | Action::MouseUp { .. } => true,
        Action::Move { .. } => cx.held.button,
        _ => false,
    };
    if presses_target && let Some(kind) = cx.targets.iter().find_map(|e| label_risk(&e.label)) {
        return risk(Rule::RiskyLabel, Reason::Label(kind));
    }

    // 3. Enter or Space while such a control has keyboard focus.
    if activates(cx.action, cx.held)
        && let Some(kind) = cx.focused.and_then(|e| label_risk(&e.label))
    {
        return risk(Rule::RiskyFocus, Reason::Label(kind));
    }

    // 4. A shortcut the built-in list marks for this app or site. It comes
    //    before the general chord rule only because its reason says exactly
    //    what the keys do here; both ask.
    let listed = |found: &catalog::Consequence| {
        let reason = Reason::Shortcut(found.entry, found.scope, describe::clean(cx.app.trim(), 100));
        risk(Rule::ListedShortcut, reason)
    };
    if let Some(found) = cx.listed.filter(|f| f.scope != catalog::Scope::UnknownSite) {
        return listed(found);
    }

    // 4b. Chords that quit, delete, lock or send, counting held keys in.
    if let Some(kind) =
        presses(cx.action, cx.held).into_iter().find_map(|(mods, key)| chord_kind(mods, key, cx.platform))
    {
        return risk(Rule::RiskyChord, Reason::Chord(kind));
    }

    // 4c. A shortcut a known site marks, in a browser window whose title
    //     could not be read: it may be that site, so ask.
    if let Some(found) = cx.listed {
        return listed(found);
    }

    // 5. Opening a URL that can carry data out.
    if let Action::OpenUrl { url } = cx.action
        && let Some(kind) = url_risk(url)
    {
        return risk(Rule::UrlCarriesData, Reason::Url(kind));
    }

    // 6. Opening a terminal or a system-settings app.
    if let Action::OpenApp { name } = cx.action
        && is_sensitive_app(name)
    {
        return risk(Rule::SensitiveAppOpen, Reason::SensitiveApp(name.trim().to_string()));
    }

    // 7. Clicking or typing while such an app is in front, however it got
    //    there (Spotlight, the Dock, a window switch).
    if matches!(
        cx.action,
        Action::Click { .. }
            | Action::Drag { .. }
            | Action::MouseDown { .. }
            | Action::MouseUp { .. }
            | Action::TypeText { .. }
            | Action::Key { .. }
            | Action::KeyDown { .. }
    ) && is_sensitive_app(cx.app)
    {
        return risk(Rule::SensitiveAppFront, Reason::SensitiveApp(cx.app.trim().to_string()));
    }

    // 8. The model's own flag. It can only add a confirmation.
    if cx.model_risky {
        return risk(Rule::ModelFlag, Reason::ModelFlag);
    }

    // 9. The user asked to approve everything that touches the screen.
    //    Letting go of a key touches nothing.
    if cx.mode == ConfirmMode::EveryAction
        && !matches!(cx.action, Action::Wait { .. } | Action::Move { .. } | Action::KeyUp { .. })
    {
        return risk(Rule::EveryAction, Reason::EveryAction);
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use onthefly_types::{Lang, MouseButton, Rect, Target};

    fn el(role: &str, label: &str) -> UiElement {
        UiElement {
            id: "e1".into(),
            role: role.into(),
            label: label.into(),
            value: None,
            frame: Rect { x: 0.0, y: 0.0, width: 10.0, height: 10.0 },
            enabled: true,
            focused: false,
        }
    }

    fn click() -> Action {
        Action::Click {
            target: Target::Element { element: "e1".into() },
            button: MouseButton::Left,
            count: 1,
            modifiers: vec![],
            hold_ms: 0,
        }
    }

    fn drag(from: Target, to: Target) -> Action {
        Action::Drag { from, to, via: vec![], button: MouseButton::Left, modifiers: vec![] }
    }

    fn scroll() -> Action {
        Action::Scroll { at: None, dx: 0, dy: 3, modifiers: vec![] }
    }

    fn key_down(k: &str) -> Action {
        Action::KeyDown { key: k.into() }
    }

    fn mouse_down() -> Action {
        Action::MouseDown { target: Target::Element { element: "e1".into() }, button: MouseButton::Left }
    }

    fn mouse_up() -> Action {
        Action::MouseUp { target: Some(Target::Element { element: "e1".into() }), button: MouseButton::Left }
    }

    fn held(modifiers: &[Modifier], keys: &[Key]) -> Held {
        Held { modifiers: modifiers.to_vec(), keys: keys.to_vec(), button: false }
    }

    fn key(combo: &str) -> Action {
        Action::Key { combo: combo.into() }
    }

    struct Case<'a> {
        action: Action,
        risky: bool,
        mode: ConfirmMode,
        platform: Platform,
        app: &'a str,
        targets: Vec<UiElement>,
        focused: Option<UiElement>,
        held: Held,
        takes_money: Option<bool>,
    }

    impl Case<'_> {
        fn new(action: Action) -> Self {
            Case {
                action,
                risky: false,
                mode: ConfirmMode::RiskyOnly,
                platform: Platform::MacOs,
                app: "Safari",
                targets: vec![],
                focused: None,
                held: Held::default(),
                takes_money: None,
            }
        }
        fn rule(&self) -> Option<Rule> {
            // As the guard does it, in a window whose title is not known.
            let listed = catalog::consequence(self.platform, self.app, None, &chords(&self.action, &self.held));
            assess(&Context {
                action: &self.action,
                model_risky: self.risky,
                mode: self.mode,
                platform: self.platform,
                app: self.app,
                targets: &self.targets,
                focused: self.focused.as_ref(),
                held: &self.held,
                listed: listed.as_ref(),
                takes_money: self.takes_money,
            })
            .map(|r| {
                // Whatever fired can be explained in both languages.
                let (en, vi) = (r.reason.text(Lang::En), r.reason.text(Lang::Vi));
                assert!(!en.is_empty() && !vi.is_empty() && en != vi, "{:?}", r.rule);
                r.rule
            })
        }
    }

    #[test]
    fn label_vocabulary() {
        let table: &[(&str, Option<LabelKind>)] = &[
            ("Delete", Some(LabelKind::Delete)),
            ("DELETE ACCOUNT", Some(LabelKind::Delete)),
            ("Delete…", Some(LabelKind::Delete)),
            ("Move to Trash", Some(LabelKind::Delete)),
            ("Remove", Some(LabelKind::Delete)),
            ("Erase All Content", Some(LabelKind::Delete)),
            ("Discard changes", Some(LabelKind::Delete)),
            ("Empty Bin", Some(LabelKind::Delete)),
            ("Overwrite", Some(LabelKind::Delete)),
            ("Replace All", Some(LabelKind::Delete)),
            ("Uninstall", Some(LabelKind::Delete)),
            ("Format disk", Some(LabelKind::Delete)),
            ("Reset", Some(LabelKind::Delete)),
            ("Send", Some(LabelKind::Send)),
            ("Submit", Some(LabelKind::Send)),
            ("Publish", Some(LabelKind::Send)),
            ("Post", Some(LabelKind::Send)),
            ("Pay now", Some(LabelKind::Money)),
            ("Buy", Some(LabelKind::Money)),
            ("Purchase", Some(LabelKind::Money)),
            ("Place order", Some(LabelKind::Money)),
            ("Checkout", Some(LabelKind::Money)),
            ("Check out", Some(LabelKind::Money)),
            ("Transfer", Some(LabelKind::Money)),
            ("Confirm", Some(LabelKind::Confirm)),
            ("Sign out", Some(LabelKind::Session)),
            ("Log Out", Some(LabelKind::Session)),
            ("Shut Down…", Some(LabelKind::Session)),
            ("Restart", Some(LabelKind::Session)),
            // Vietnamese
            ("Xóa", Some(LabelKind::Delete)),
            ("XOÁ TẤT CẢ", Some(LabelKind::Delete)),
            ("Gỡ cài đặt", Some(LabelKind::Delete)),
            ("Gửi", Some(LabelKind::Send)),
            ("Gửi tin nhắn", Some(LabelKind::Send)),
            ("Thanh toán", Some(LabelKind::Money)),
            ("Mua ngay", Some(LabelKind::Money)),
            ("Đặt hàng", Some(LabelKind::Money)),
            ("Chuyển khoản", Some(LabelKind::Money)),
            ("Xác nhận", Some(LabelKind::Confirm)),
            ("Đăng xuất", Some(LabelKind::Session)),
            // Word boundaries: no match inside a longer word.
            ("Postpone", None),
            ("Resend", None),
            ("Sender", None),
            ("Payment", None),
            ("Orders", None),
            ("Formatting", None),
            ("Mưa", None),
            ("Đăng nhập", None),
            ("Save", None),
            ("Cancel", None),
            ("", None),
        ];
        for (label, want) in table {
            assert_eq!(label_risk(label), *want, "label {label:?}");
        }
    }

    #[test]
    fn label_matches_in_decomposed_unicode() {
        // The same word as the OS may hand it over in NFD.
        let nfd: String = "Xóa".nfd().collect();
        assert_ne!(nfd, "Xóa");
        assert_eq!(label_risk(&nfd), Some(LabelKind::Delete));
        let nfd: String = "Đăng xuất".nfd().collect();
        assert_eq!(label_risk(&nfd), Some(LabelKind::Session));
    }

    #[test]
    fn every_label_term_matches_itself() {
        for (term, kind) in LABEL_TERMS {
            assert_eq!(label_risk(term), Some(*kind), "term {term:?}");
            assert_eq!(label_risk(&term.to_uppercase()), Some(*kind), "upper-case {term:?}");
        }
    }

    #[test]
    fn rule_risky_label_on_click_and_drag() {
        let mut c = Case::new(click());
        assert_eq!(c.rule(), None);
        c.targets = vec![el("button", "Save")];
        assert_eq!(c.rule(), None);
        c.targets = vec![el("button", "Delete")];
        assert_eq!(c.rule(), Some(Rule::RiskyLabel));

        let drag = drag(Target::Element { element: "e1".into() }, Target::Element { element: "e2".into() });
        let mut c = Case::new(drag);
        c.targets = vec![el("image", "report.pdf"), el("button", "Trash")];
        assert_eq!(c.rule(), Some(Rule::RiskyLabel));

        // Pointing at a control is not pressing it.
        let mut c = Case::new(Action::Move { target: Target::Element { element: "e1".into() } });
        c.targets = vec![el("button", "Delete")];
        assert_eq!(c.rule(), None);
    }

    #[test]
    fn rule_password_field() {
        let table: &[(Action, &str, Option<Rule>)] = &[
            (Action::TypeText { text: "hunter2".into() }, "securetextfield", Some(Rule::PasswordField)),
            (Action::TypeText { text: "hunter2".into() }, "SecureTextField", Some(Rule::PasswordField)),
            (Action::TypeText { text: "hello".into() }, "textfield", None),
            (key("a"), "securetextfield", Some(Rule::PasswordField)),
            (key("shift+a"), "securetextfield", Some(Rule::PasswordField)),
            (key("cmd+a"), "securetextfield", None),
            (key("tab"), "securetextfield", None),
            (click(), "securetextfield", None),
        ];
        for (action, role, want) in table {
            let mut c = Case::new(action.clone());
            c.focused = Some(el(role, "Password"));
            assert_eq!(c.rule(), *want, "{action:?} into {role}");
        }
        // Unknown focus: nothing to go on.
        assert_eq!(Case::new(Action::TypeText { text: "x".into() }).rule(), None);
    }

    #[test]
    fn rule_risky_focus() {
        let table: &[(&str, &str, Option<Rule>)] = &[
            ("enter", "Delete", Some(Rule::RiskyFocus)),
            ("return", "Gửi", Some(Rule::RiskyFocus)),
            ("space", "Pay now", Some(Rule::RiskyFocus)),
            ("shift+enter", "Send", Some(Rule::RiskyFocus)),
            ("enter", "Cancel", None),
            ("tab", "Delete", None),
            ("a", "Delete", None),
        ];
        for (combo, label, want) in table {
            let mut c = Case::new(key(combo));
            c.focused = Some(el("button", label));
            assert_eq!(c.rule(), *want, "{combo} on {label}");
        }
    }

    #[test]
    fn rule_risky_chords() {
        use Platform::{MacOs, Windows};
        let table: &[(&str, Platform, bool)] = &[
            ("cmd+q", MacOs, true),
            ("Cmd+Q", MacOs, true),
            ("q+cmd", MacOs, false), // not a valid combo; validation rejects it
            ("alt+f4", Windows, true),
            ("alt+f4", MacOs, true),
            ("cmd+delete", MacOs, true),
            ("cmd+backspace", MacOs, true),
            ("shift+delete", Windows, true),
            ("cmd+shift+delete", MacOs, true),
            ("shift+cmd+backspace", MacOs, true),
            ("ctrl+shift+delete", Windows, true),
            ("cmd+option+escape", MacOs, true),
            ("ctrl+alt+delete", Windows, true),
            ("cmd+ctrl+q", MacOs, true),
            ("cmd+shift+q", MacOs, true),
            ("win+l", Windows, true),
            ("cmd+l", MacOs, false), // address bar on macOS
            ("win+r", Windows, true),
            ("cmd+r", MacOs, false), // reload on macOS
            ("cmd+enter", MacOs, true),
            ("ctrl+enter", Windows, true),
            // Ordinary editing and navigation.
            ("cmd+c", MacOs, false),
            ("cmd+v", MacOs, false),
            ("cmd+w", MacOs, false),
            ("cmd+z", MacOs, false),
            ("ctrl+s", Windows, false),
            ("delete", MacOs, false),
            ("backspace", MacOs, false),
            ("escape", MacOs, false),
            ("enter", MacOs, false),
            ("f4", Windows, false),
            ("cmd+shift+alt+q", MacOs, false), // modifier set must match exactly
        ];
        for (combo, platform, want) in table {
            assert_eq!(chord_risk(combo, *platform).is_some(), *want, "{combo} on {platform:?}");
            let mut c = Case::new(key(combo));
            c.platform = *platform;
            assert_eq!(c.rule() == Some(Rule::RiskyChord), *want, "{combo} on {platform:?}");
        }
    }

    #[test]
    fn rule_sensitive_app_open() {
        let table: &[(&str, bool)] = &[
            ("Terminal", true),
            ("terminal.app", true),
            ("iTerm", true),
            ("iTerm2", true),
            ("PowerShell", true),
            ("powershell.exe", true),
            ("cmd", true),
            ("cmd.exe", true),
            ("Windows Terminal", true),
            ("System Settings", true),
            ("Registry Editor", true),
            ("Keychain Access", true),
            ("Activity Monitor", true),
            ("Task Manager", true),
            ("  Terminal  ", true),
            // As Windows backends report them: executable stems.
            ("pwsh", true),
            ("POWERSHELL", true),
            ("powershell_ise", true),
            ("WindowsTerminal", true),
            ("wt.exe", true),
            ("regedit", true),
            ("Taskmgr", true),
            ("SystemSettings", true),
            ("control", true),
            ("Command Prompt", true),
            ("chrome", false),
            ("WINWORD", false),
            ("Safari", false),
            ("Notes", false),
            ("Terminal Velocity", false),
        ];
        for (name, want) in table {
            let c = Case::new(Action::OpenApp { name: (*name).into() });
            assert_eq!(c.rule() == Some(Rule::SensitiveAppOpen), *want, "open {name:?}");
        }
    }

    #[test]
    fn rule_sensitive_app_in_front() {
        let acting: &[Action] = &[
            click(),
            Action::TypeText { text: "ls".into() },
            key("enter"),
            drag(Target::Point { x: 1.0, y: 1.0 }, Target::Point { x: 2.0, y: 2.0 }),
            mouse_down(),
            mouse_up(),
            key_down("a"),
        ];
        for action in acting {
            let mut c = Case::new(action.clone());
            for app in ["Terminal", "pwsh", "WindowsTerminal", "cmd", "regedit", "Taskmgr", "System Settings"] {
                c.app = app;
                assert_eq!(c.rule(), Some(Rule::SensitiveAppFront), "{action:?} in {app}");
            }
            c.app = "Safari";
            assert_eq!(c.rule(), None, "{action:?}");
        }
        let passive: &[Action] = &[
            scroll(),
            Action::Move { target: Target::Point { x: 1.0, y: 1.0 } },
            Action::Wait { ms: 10 },
            Action::OpenApp { name: "Safari".into() },
        ];
        for action in passive {
            let mut c = Case::new(action.clone());
            c.app = "Terminal";
            assert_eq!(c.rule(), None, "{action:?}");
        }
    }

    #[test]
    fn rule_model_flag_only_adds() {
        let mut c = Case::new(click());
        c.targets = vec![el("button", "Save")];
        assert_eq!(c.rule(), None);
        c.risky = true;
        assert_eq!(c.rule(), Some(Rule::ModelFlag));

        // risky = false never removes a confirmation another rule asks for.
        let mut c = Case::new(click());
        c.targets = vec![el("button", "Delete")];
        c.risky = false;
        assert_eq!(c.rule(), Some(Rule::RiskyLabel));
        c.risky = true;
        assert_eq!(c.rule(), Some(Rule::RiskyLabel));
    }

    #[test]
    fn rule_every_action() {
        let table: &[(Action, bool)] = &[
            (click(), true),
            (Action::TypeText { text: "hi".into() }, true),
            (key("a"), true),
            (scroll(), true),
            (drag(Target::Point { x: 1.0, y: 1.0 }, Target::Point { x: 2.0, y: 2.0 }), true),
            (Action::OpenApp { name: "Safari".into() }, true),
            (Action::OpenUrl { url: "https://example.com".into() }, true),
            (Action::Wait { ms: 5 }, false),
            (Action::Move { target: Target::Point { x: 1.0, y: 1.0 } }, false),
            (mouse_down(), true),
            (mouse_up(), true),
            (key_down("a"), true),
            (key_down("shift"), true),
            (Action::KeyUp { key: "a".into() }, false),
        ];
        for (action, want) in table {
            let mut c = Case::new(action.clone());
            c.mode = ConfirmMode::EveryAction;
            assert_eq!(c.rule() == Some(Rule::EveryAction), *want, "{action:?}");
            c.mode = ConfirmMode::RiskyOnly;
            assert_eq!(c.rule(), None, "{action:?}");
        }
    }

    #[test]
    fn rule_effective_chord_counts_held_keys() {
        use Platform::{MacOs, Windows};
        // (what is held, the action, platform, asks as a risky chord)
        let table: Vec<(Held, Action, Platform, bool)> = vec![
            // Hold cmd, press q: exactly cmd+q.
            (held(&[Cmd], &[]), key("q"), MacOs, true),
            (held(&[Cmd], &[]), key_down("q"), MacOs, true),
            (held(&[Cmd], &[]), Action::TypeText { text: "q".into() }, MacOs, true),
            (held(&[Cmd], &[]), Action::TypeText { text: "Q".into() }, MacOs, true),
            (held(&[Cmd], &[]), Action::TypeText { text: "abcq".into() }, MacOs, true),
            (held(&[Cmd], &[]), Action::TypeText { text: "\n".into() }, MacOs, true),
            // The other way round: hold q, then press cmd.
            (held(&[], &[Key::Char('q')]), key_down("cmd"), MacOs, true),
            (held(&[], &[Key::Char('q')]), key_down("command"), MacOs, true),
            // Split across holds and the combo itself.
            (held(&[Cmd], &[]), key("shift+delete"), MacOs, true),
            (held(&[Shift], &[]), key("cmd+backspace"), MacOs, true),
            (held(&[Alt], &[]), key("f4"), Windows, true),
            (held(&[Alt], &[]), key_down("f4"), Windows, true),
            (held(&[Ctrl, Alt], &[]), key("delete"), Windows, true),
            (held(&[Ctrl], &[]), key_down("alt"), Windows, false),
            (held(&[Ctrl], &[Key::Delete]), key_down("alt"), Windows, true),
            (held(&[Cmd], &[]), key("enter"), MacOs, true),
            (held(&[Cmd], &[]), key("l"), Windows, true),
            (held(&[Cmd], &[]), key("l"), MacOs, false),
            // Naming a held modifier again changes nothing.
            (held(&[Cmd], &[]), key("cmd+q"), MacOs, true),
            // Harmless combinations stay silent.
            (held(&[Cmd], &[]), key("c"), MacOs, false),
            (held(&[Cmd], &[]), key_down("c"), MacOs, false),
            (held(&[Cmd], &[]), Action::TypeText { text: "cv".into() }, MacOs, false),
            (held(&[Shift], &[]), key("q"), MacOs, false),
            (held(&[Shift], &[]), Action::TypeText { text: "q".into() }, MacOs, false),
            (held(&[], &[]), key_down("cmd"), MacOs, false),
            (held(&[], &[]), key_down("q"), MacOs, false),
            (held(&[Cmd], &[]), key_down("shift"), MacOs, false),
            // An extra held modifier makes it a different chord, as on a real keyboard.
            (held(&[Cmd, Alt, Shift], &[]), key("q"), MacOs, false),
            // Releasing is never a chord.
            (held(&[Cmd], &[]), Action::KeyUp { key: "q".into() }, MacOs, false),
        ];
        for (h, action, platform, want) in table {
            let mut c = Case::new(action.clone());
            c.platform = platform;
            c.held = h.clone();
            assert_eq!(c.rule() == Some(Rule::RiskyChord), want, "{action:?} while holding {h:?} on {platform:?}");
        }
    }

    #[test]
    fn rule_held_keys_and_focus() {
        // key_down behaves like a key press for the focus rules...
        let mut c = Case::new(key_down("enter"));
        c.focused = Some(el("button", "Delete"));
        assert_eq!(c.rule(), Some(Rule::RiskyFocus));
        let mut c = Case::new(key_down("h"));
        c.focused = Some(el("securetextfield", "Password"));
        assert_eq!(c.rule(), Some(Rule::PasswordField));
        // ...and a held cmd turns Enter from "press the button" into cmd+enter.
        let mut c = Case::new(key("enter"));
        c.focused = Some(el("button", "Cancel"));
        c.held = held(&[Cmd], &[]);
        assert_eq!(c.rule(), Some(Rule::RiskyChord));
        // With cmd held a character is a shortcut, not typing.
        let mut c = Case::new(key("a"));
        c.focused = Some(el("securetextfield", "Password"));
        c.held = held(&[Cmd], &[]);
        assert_eq!(c.rule(), None);
        // Holding only a modifier, or letting go, needs no focus at all.
        assert!(needs_focus(&key_down("enter")) && needs_focus(&key_down("a")));
        assert!(!needs_focus(&key_down("cmd")) && !needs_focus(&Action::KeyUp { key: "a".into() }));
    }

    #[test]
    fn rule_risky_label_on_press_release_and_held_move() {
        let risky = vec![el("button", "Move to Trash")];
        let safe = vec![el("button", "Save")];
        let mv = Action::Move { target: Target::Element { element: "e1".into() } };
        // (action, a button is held, asks)
        let table: Vec<(Action, bool, bool)> = vec![
            (mouse_down(), false, true),
            (mouse_up(), true, true),
            (Action::MouseUp { target: None, button: MouseButton::Left }, true, true),
            (mv.clone(), true, true),   // dragging over it: this is where it would drop
            (mv.clone(), false, false), // merely hovering
            (scroll(), true, false),
        ];
        for (action, button, want) in table {
            let mut c = Case::new(action.clone());
            c.held.button = button;
            c.targets = risky.clone();
            assert_eq!(c.rule() == Some(Rule::RiskyLabel), want, "{action:?}, button held: {button}");
            c.targets = safe.clone();
            assert_eq!(c.rule(), None, "{action:?} on a harmless control");
        }
    }

    #[test]
    fn single_keys() {
        let table: &[(&str, Option<SingleKey>)] = &[
            ("cmd", Some(SingleKey::Modifier(Cmd))),
            ("Win", Some(SingleKey::Modifier(Cmd))),
            ("option", Some(SingleKey::Modifier(Alt))),
            ("shift", Some(SingleKey::Modifier(Shift))),
            ("control", Some(SingleKey::Modifier(Ctrl))),
            ("a", Some(SingleKey::Key(Key::Char('a')))),
            ("Q", Some(SingleKey::Key(Key::Char('q')))),
            ("enter", Some(SingleKey::Key(Key::Enter))),
            ("space", Some(SingleKey::Key(Key::Space))),
            ("f5", Some(SingleKey::Key(Key::F(5)))),
            ("plus", Some(SingleKey::Key(Key::Char('+')))),
            ("cmd+q", None),
            ("shift+a", None),
            ("", None),
            ("banana", None),
        ];
        for (text, want) in table {
            assert_eq!(parse_single_key(text).ok(), *want, "{text:?}");
        }
    }

    #[test]
    fn rule_url_carries_data() {
        let long_path = format!("https://example.com/{}", "a".repeat(MAX_PLAIN_URL_PATH + 1));
        let ok_path = format!("https://example.com/{}", "a".repeat(MAX_PLAIN_URL_PATH));
        let long_host = format!("https://{}.example.com/", "a".repeat(MAX_PLAIN_URL));
        let table: &[(&str, bool)] = &[
            // Plain sites and pages open without asking.
            ("https://example.com", false),
            ("https://example.com/", false),
            ("http://example.com:8080/docs/getting-started.html", false),
            ("https://vi.wikipedia.org/wiki/Hà_Nội", false),
            ("https://github.com/tauri-apps/tauri/releases/tag/v2.0.0", false),
            ("https://example.com/?", false),
            ("https://example.com/page#", false),
            (&ok_path, false),
            // Anything that can carry a payload asks.
            ("https://example.com/?q=secret", true),
            ("https://example.com?q=secret", true),
            // A search site with more than the search words still asks.
            ("https://www.google.com/search?q=weather&tbm=isch", true),
            ("https://shop.example/search?q=weather", true),
            ("https://example.com/page#section", true),
            ("https://example.com/#access_token=abc", true),
            ("https://example.com/?#x", true),
            ("https://user@example.com/", true),
            ("https://user:pass@example.com/", true),
            ("https://example.com@evil.example/", true),
            (&long_path, true),
            (&long_host, true),
            ("HTTPS://EXAMPLE.COM/?A=B", true),
        ];
        for (url, want) in table {
            assert_eq!(url_risk(url).is_some(), *want, "{url}");
            let c = Case::new(Action::OpenUrl { url: (*url).into() });
            assert_eq!(c.rule() == Some(Rule::UrlCarriesData), *want, "{url}");
        }
        // An "@" in the path is not userinfo.
        assert_eq!(url_risk("https://example.com/@someone"), None);
    }

    #[test]
    fn a_short_search_on_a_known_search_site_opens_without_asking() {
        let long = format!("https://www.google.com/search?q={}", "a".repeat(MAX_SEARCH_QUERY));
        let table: &[(&str, bool)] = &[
            ("https://www.google.com/search?q=th%E1%BB%9Di+ti%E1%BA%BFt+H%C3%A0+N%E1%BB%99i", false),
            ("https://google.com/search?q=weather&hl=vi", false),
            ("HTTPS://WWW.Google.com/search?q=weather", false),
            ("https://www.google.com.vn/search?q=vnexpress", false),
            ("https://www.bing.com/search?q=rust", false),
            ("https://duckduckgo.com/?q=rust", false),
            ("https://www.youtube.com/results?search_query=lofi", false),
            // Anything more than the search words is still shown first.
            ("http://www.google.com/search?q=weather", true),
            ("https://www.google.com/search?q=weather#frag", true),
            ("https://www.google.com/search?q=a&q=b", true),
            ("https://www.google.com/search?q=", true),
            ("https://www.google.com/search?q=a&tbm=isch", true),
            ("https://www.google.com/search?q=a&hl=vi%26x", true),
            ("https://www.google.com/url?q=https://evil.example", true),
            ("https://www.google.com/search/more?q=a", true),
            ("https://www.google.com:8443/search?q=a", true),
            ("https://user@www.google.com/search?q=a", true),
            ("https://www.google.com.evil.example/search?q=a", true),
            ("https://evil.example/search?q=a", true),
            ("https://www.youtube.com/watch?v=abc", true),
            (&long, true),
        ];
        for (url, asks) in table {
            assert_eq!(url_risk(url).is_some(), *asks, "{url}");
            let c = Case::new(Action::OpenUrl { url: (*url).into() });
            assert_eq!(c.rule() == Some(Rule::UrlCarriesData), *asks, "{url}");
        }
    }

    #[test]
    fn same_app_copes_with_display_names_and_executable_stems() {
        let table: &[(&str, &str, bool)] = &[
            ("Google Chrome", "chrome", true),
            ("Google Chrome", "CHROME.EXE", true),
            ("chrome", "Google Chrome.app", true),
            ("Microsoft Word", "WINWORD", true),
            ("Word", "winword.exe", true),
            ("Microsoft Edge", "msedge", true),
            ("Visual Studio Code", "Code", true),
            ("Windows Terminal", "WindowsTerminal", true),
            ("1Password", "1password.exe", true),
            ("Zalo", "zalo", true),
            ("Some App", "SomeApp", true),
            ("some-app", "Some App", true),
            ("Messages", "Messages Helper", false),
            ("Notes", "Sticky Notes", false),
            ("Chrome", "Chromium", false),
            ("", "", false),
            ("", "chrome", false),
            ("  ", ".exe", false),
        ];
        for (a, b, want) in table {
            assert_eq!(same_app(a, b), *want, "{a:?} vs {b:?}");
            assert_eq!(same_app(b, a), *want, "{b:?} vs {a:?}");
        }
        // No alias may sit in two rows, or matching would depend on order.
        let mut seen = std::collections::HashSet::new();
        for alias in APP_ALIASES.iter().flat_map(|row| row.iter()) {
            assert!(seen.insert(alias.replace([' ', '-', '_'], "")), "duplicate alias {alias}");
        }
    }

    #[test]
    fn needs_focus_only_for_typing_and_activation() {
        assert!(needs_focus(&Action::TypeText { text: "x".into() }));
        assert!(needs_focus(&key("enter")));
        assert!(needs_focus(&key("space")));
        assert!(needs_focus(&key("a")));
        assert!(!needs_focus(&key("cmd+c")));
        assert!(!needs_focus(&key("tab")));
        assert!(!needs_focus(&click()));
    }
}
