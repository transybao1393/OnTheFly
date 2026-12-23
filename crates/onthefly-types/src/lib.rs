//! Shared contract for OnTheFly.
//!
//! Every other crate depends on this one and on nothing else of ours, so the
//! pieces can be built independently:
//!
//! * `onthefly-macos` / `onthefly-windows` implement [`Backend`] (raw, unguarded
//!   screen capture, accessibility and input for one OS).
//! * `onthefly-control` wraps a [`Backend`] in the safety layer and exposes it
//!   as a [`Desktop`]. Nothing outside the control crate may call a `Backend`.
//! * `onthefly-agent` (MCP server and model providers) only ever sees
//!   `Arc<dyn Desktop>`.
//! * The Tauri shell implements [`Confirmer`] and [`EventSink`] and wires it all.
//!
//! ## Coordinate space
//!
//! All coordinates crossing this API are in **observation space**: the pixel
//! grid of the most recently observed display, origin top-left, size
//! [`Observation::width`] x [`Observation::height`]. With several monitors,
//! `observe` picks one display (see [`ObserveOptions::display`]) and every
//! coordinate and element id until the next `observe` refers to that display. Backends downscale the
//! screen to that grid and map coordinates back to native screen coordinates
//! themselves. Element frames are reported in the same space.
//!
//! ## Resource rules (apply to every implementation)
//!
//! OnTheFly must idle at near-zero CPU. No polling loops, no continuous screen
//! capture, no timers that fire while nothing is running. Capture only when
//! `observe` is called. Free large buffers (screenshots, audio, models) as soon
//! as they are no longer needed.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------- geometry

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn center(&self) -> Point {
        Point { x: self.x + self.width / 2.0, y: self.y + self.height / 2.0 }
    }
}

// ------------------------------------------------------------- observation

fn yes() -> bool {
    true
}
fn default_max_elements() -> usize {
    150
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObserveOptions {
    /// Include a screenshot. Turn off when the element list is enough: it is
    /// far cheaper in tokens, CPU and memory.
    #[serde(default = "yes")]
    pub screenshot: bool,
    /// Include interactive elements of the frontmost window from the OS
    /// accessibility tree.
    #[serde(default = "yes")]
    pub elements: bool,
    #[serde(default = "default_max_elements")]
    pub max_elements: usize,
    /// Which display to observe (an index from [`Observation::displays`]).
    /// `None` means the display that holds the frontmost window.
    #[serde(default)]
    pub display: Option<u32>,
    /// Where to collect elements from.
    #[serde(default)]
    pub scope: ElementScope,
    /// A repeat of a look that was just reported (waiting for a control to
    /// appear): it is not announced again, so the activity log is not filled
    /// with the same line. Never set from outside the app.
    #[serde(skip)]
    pub repeat: bool,
}

impl Default for ObserveOptions {
    fn default() -> Self {
        Self {
            screenshot: true,
            elements: true,
            max_elements: default_max_elements(),
            display: None,
            scope: ElementScope::default(),
            repeat: false,
        }
    }
}

/// Which part of the desktop `observe` lists elements from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElementScope {
    /// The frontmost window, plus anything open on top of it: menus, context
    /// menus, pop-ups, sheets and dialogs. These transient surfaces are always
    /// included, and listed first, because they are what the user would be
    /// looking at.
    #[default]
    Window,
    /// The frontmost application's menu bar (macOS) or the window's menu and
    /// title-bar buttons (Windows), without opening any menu.
    MenuBar,
    /// The system's own surfaces: Dock and menu-bar extras (macOS), taskbar,
    /// Start button and notification area (Windows).
    System,
}

/// One monitor.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub index: u32,
    pub name: String,
    pub primary: bool,
    /// Size of this display's observation space.
    pub width: u32,
    pub height: u32,
    /// Position and size on the OS desktop, in the units the OS uses to place
    /// windows: logical points on macOS, physical pixels on Windows. Used by
    /// the shell to lay the ghost-pointer overlay over the display.
    pub bounds: Rect,
    /// Physical pixels per logical point.
    pub scale: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Screenshot {
    /// `image/jpeg` or `image/png`.
    pub mime: String,
    pub data_base64: String,
    pub width: u32,
    pub height: u32,
}

/// One interactive control from the accessibility tree.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiElement {
    /// Stable only until the next `observe` call (e.g. "e12").
    pub id: String,
    /// Normalised role: button, link, textfield, securetextfield, checkbox,
    /// radio, menu, menuitem, menubaritem, dockitem, tab, combobox, slider,
    /// window, text, image, other.
    pub role: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// In observation space.
    pub frame: Rect,
    pub enabled: bool,
    pub focused: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Observation {
    /// Size of observation space. Always set, even without a screenshot.
    pub width: u32,
    pub height: u32,
    /// Index of the display this observation is of.
    #[serde(default)]
    pub display: u32,
    /// Every connected display, so the model can ask for another one.
    #[serde(default)]
    pub displays: Vec<DisplayInfo>,
    pub screenshot: Option<Screenshot>,
    pub elements: Vec<UiElement>,
    /// Frontmost application name and window title ("" if unknown).
    pub app: String,
    pub window_title: String,
    pub cursor: Point,
    /// Address of the web page in front, when the backend can read it. Only
    /// the safety layer uses it, to work out which site this is; it is
    /// cleared before the observation goes any further.
    #[serde(skip)]
    pub address: String,
    /// What the application or site in front is for: OnTheFly's own notes,
    /// written by the safety layer. Unlike everything else in an
    /// observation, this is not on-screen content.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub purpose: String,
}

/// What the model says about the application or site in front. A form, not
/// free text: every value is checked against OnTheFly's own lists.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PlaceNote {
    /// The site ("example.com") or application the note is about. It is
    /// only accepted when that is what OnTheFly itself last saw in front.
    pub name: String,
    /// What it is mainly for: one of the kinds OnTheFly lists.
    #[serde(default)]
    pub kind: Option<String>,
    /// Other kinds it also is.
    #[serde(default)]
    pub also: Vec<String>,
    /// Actions that should ask the user first here.
    #[serde(default)]
    pub risky: Vec<String>,
}

// ----------------------------------------------------------------- actions

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    #[default]
    Left,
    Right,
    Middle,
}

/// Where a pointer action lands: a coordinate, or an element from the last
/// observation (preferred: it survives small layout shifts).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Target {
    Element { element: String },
    Point { x: f64, y: f64 },
}

fn one() -> u8 {
    1
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    Click {
        target: Target,
        #[serde(default)]
        button: MouseButton,
        /// 1 = single, 2 = double, 3 = triple.
        #[serde(default = "one")]
        count: u8,
        /// Modifier keys held during the click, e.g. ["cmd"], ["shift"].
        #[serde(default)]
        modifiers: Vec<String>,
        /// Keep the button down this long before releasing (a long press).
        /// 0 is an ordinary click.
        #[serde(default)]
        hold_ms: u32,
    },
    Move {
        target: Target,
    },
    /// Press at `from`, pass through each point of `via` in order, release
    /// at `to`.
    Drag {
        from: Target,
        to: Target,
        #[serde(default)]
        via: Vec<Target>,
        #[serde(default)]
        button: MouseButton,
        /// Modifier keys held for the whole drag (e.g. ["alt"] to copy).
        #[serde(default)]
        modifiers: Vec<String>,
    },
    /// Scroll by wheel "lines". Positive dy scrolls content down.
    Scroll {
        #[serde(default)]
        at: Option<Target>,
        #[serde(default)]
        dx: i32,
        #[serde(default)]
        dy: i32,
        /// Modifier keys held while scrolling (e.g. ["cmd"] or ["ctrl"] to zoom).
        #[serde(default)]
        modifiers: Vec<String>,
    },
    /// Press a mouse button and keep it down until [`Action::MouseUp`]. For
    /// anything a plain click or drag cannot express. The safety layer
    /// releases it on pause, stop, finish, or after 30 seconds.
    MouseDown {
        target: Target,
        #[serde(default)]
        button: MouseButton,
    },
    /// Release a held mouse button, at `target` or where the pointer is.
    MouseUp {
        #[serde(default)]
        target: Option<Target>,
        #[serde(default)]
        button: MouseButton,
    },
    /// Press one key (a modifier name or any key `Action::Key` accepts,
    /// without a chord) and keep it down until [`Action::KeyUp`]. Released
    /// automatically like `MouseDown`.
    KeyDown {
        key: String,
    },
    KeyUp {
        key: String,
    },
    /// Type literal text into the focused control (any Unicode).
    TypeText {
        text: String,
    },
    /// Press a key or chord: "enter", "escape", "cmd+c", "ctrl+shift+t".
    /// Modifier names: cmd (alias: super, win, meta), ctrl, alt (alias:
    /// option), shift. Backends map `cmd` to the Windows key on Windows.
    Key {
        combo: String,
    },
    /// Launch or focus an application by name.
    OpenApp {
        name: String,
    },
    /// Open a URL in the default browser. Only http(s) is accepted.
    OpenUrl {
        url: String,
    },
    Wait {
        ms: u64,
    },
}

impl Action {
    /// Short human-readable description for logs and confirmation cards.
    pub fn summary(&self) -> String {
        fn t(t: &Target) -> String {
            match t {
                Target::Element { element } => format!("element {element}"),
                Target::Point { x, y } => format!("({x:.0}, {y:.0})"),
            }
        }
        match self {
            Action::Click { target, button, count, .. } => {
                let kind = match count {
                    2 => "Double-click",
                    3 => "Triple-click",
                    _ => "Click",
                };
                match button {
                    MouseButton::Left => format!("{kind} {}", t(target)),
                    MouseButton::Right => format!("Right-click {}", t(target)),
                    MouseButton::Middle => format!("Middle-click {}", t(target)),
                }
            }
            Action::Move { target } => format!("Move pointer to {}", t(target)),
            Action::Drag { from, to, .. } => format!("Drag {} to {}", t(from), t(to)),
            Action::MouseDown { target, .. } => format!("Press and hold the mouse button at {}", t(target)),
            Action::MouseUp { .. } => "Release the mouse button".to_string(),
            Action::KeyDown { key } => format!("Press and hold {key}"),
            Action::KeyUp { key } => format!("Release {key}"),
            Action::Scroll { dx, dy, .. } => format!("Scroll ({dx}, {dy})"),
            Action::TypeText { text } => {
                let short: String = text.chars().take(60).collect();
                if short.len() < text.len() { format!("Type \"{short}…\"") } else { format!("Type \"{short}\"") }
            }
            Action::Key { combo } => format!("Press {combo}"),
            Action::OpenApp { name } => format!("Open {name}"),
            Action::OpenUrl { url } => format!("Open {url}"),
            Action::Wait { ms } => format!("Wait {ms} ms"),
        }
    }
}

/// An action plus what the model says about it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionRequest {
    pub action: Action,
    /// One short sentence from the model on why it is doing this. Shown to the
    /// user in the log and on confirmation cards. Untrusted text.
    #[serde(default)]
    pub intent: Option<String>,
    /// The model's own flag that this sends, buys, deletes, moves or otherwise
    /// cannot be undone. Can only add a confirmation, never remove one.
    #[serde(default)]
    pub risky: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionOutcome {
    pub message: String,
}

// ---------------------------------------------------------------- sessions

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    /// Nothing has acted since start or since the last run finished.
    Idle,
    /// Actions are being accepted.
    Running,
    /// The user touched the mouse or keyboard. Actions are refused until the
    /// user resumes from the local UI.
    Paused,
    /// The user pressed Stop / double Escape. Actions are refused until the
    /// user resumes from the local UI.
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionStatus {
    pub state: SessionState,
    pub actions_taken: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionKind {
    ScreenRecording,
    Accessibility,
    Microphone,
}

/// OS permissions needed for control. On Windows both are always true.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Permissions {
    pub screen_recording: bool,
    pub accessibility: bool,
}

#[derive(Debug, Clone, thiserror::Error, Serialize, Deserialize)]
#[serde(tag = "code", content = "detail", rename_all = "snake_case")]
pub enum DesktopError {
    #[error("permission not granted: {0:?}. Ask the user to grant it in OnTheFly settings.")]
    PermissionMissing(PermissionKind),
    #[error("the user stopped the session. Do not retry; tell the user you have stopped.")]
    Stopped,
    #[error("paused because the user is using the mouse or keyboard. Wait for the user to resume.")]
    Paused,
    #[error("the user declined an action, or did not answer in time, so this request has ended and no further actions are accepted. Do not retry and do not try another way. Tell the user what was declined and ask what they would like instead.")]
    Denied,
    #[error("element not found: {0}. Call observe again; element ids expire on every observe.")]
    ElementNotFound(String),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("{0}")]
    Platform(String),
}

// ------------------------------------------------------------------ traits

/// The guarded desktop. This is the only handle models and MCP clients get.
/// Every `act` passes the safety layer (state check, risk check, local
/// confirmation) before it reaches the OS.
#[async_trait]
pub trait Desktop: Send + Sync {
    async fn observe(&self, opts: ObserveOptions) -> Result<Observation, DesktopError>;
    async fn act(&self, req: ActionRequest) -> Result<ActionOutcome, DesktopError>;
    /// Keyboard shortcuts known for the frontmost application: read from its
    /// menus (and remembered), plus system-wide ones and the user's own.
    /// `query` filters by words in the action name. Pressing one still goes
    /// through `act`, and so through the safety layer.
    async fn shortcuts(&self, query: Option<String>) -> Result<ShortcutList, DesktopError>;
    fn status(&self) -> SessionStatus;
    /// Stop now and release any held keys or buttons. There is deliberately no
    /// `resume` here: resuming is only possible from the local UI.
    fn stop(&self);
    fn permissions(&self) -> Permissions;
    /// The model says its last steps completed the request, and gives its
    /// closing sentence (untrusted text). Returns true when the request in
    /// progress is ended here and now, without another round trip to the
    /// model; false when there is nothing to end, and the model carries on.
    fn conclude(&self, _sentence: String) -> bool {
        false
    }
    /// Record what the model says the application or site in front is for.
    /// Returns a sentence for the model on what was kept. It only ever adds
    /// to OnTheFly's notes for planning; it never changes what needs the
    /// user's approval.
    fn note_place(&self, _note: PlaceNote) -> Result<String, DesktopError> {
        Err(DesktopError::InvalidInput("notes about places are not kept here".into()))
    }
}

/// Physical (not synthetic) input from the user, reported by a backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserInput {
    /// Pointer moved beyond a small deadband.
    Pointer,
    /// A mouse button or wheel.
    Button,
    /// Any key other than Escape.
    Key,
    Escape,
}

pub type UserInputCallback = Box<dyn Fn(UserInput) + Send + Sync + 'static>;

/// One keyboard shortcut.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppShortcut {
    /// In `Action::Key` form, e.g. "cmd+shift+g".
    pub keys: String,
    /// What it does, e.g. "Go > Go to Folder…". Text from the application:
    /// untrusted.
    pub action: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShortcutSource {
    /// Read from the application's own menus.
    App,
    /// Built-in list for common apps.
    Catalog,
    /// Built-in list of operating-system shortcuts.
    System,
    /// Added by the user in settings.
    User,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KnownShortcut {
    pub keys: String,
    pub action: String,
    pub source: ShortcutSource,
    /// Pressing it in this app will ask the user for approval first: it is
    /// a built-in entry marked as having consequences, or a chord the risk
    /// rules always stop. (Other rules may still ask for one that is not
    /// flagged here.)
    #[serde(default)]
    pub approval: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShortcutList {
    pub app: String,
    pub shortcuts: Vec<KnownShortcut>,
    /// More matched than were returned.
    pub truncated: bool,
    /// The language the built-in action names are in.
    #[serde(default)]
    pub lang: Lang,
}

/// A shortcut the user added in settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomShortcut {
    /// Application it belongs to. Empty means every application.
    #[serde(default)]
    pub app: String,
    pub keys: String,
    pub action: String,
}

/// How pointer actions reach the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerMode {
    /// Leave the user's pointer where it is whenever possible: press controls
    /// through the accessibility system, and where that is not possible move
    /// the real pointer, act, and put it back. The shell draws a separate
    /// "ghost" pointer showing where OnTheFly is acting. In this mode the user
    /// merely moving the mouse does not pause the session (clicks and keys
    /// still do).
    #[default]
    Ghost,
    /// Drive the real pointer, and pause as soon as the user moves the mouse.
    Real,
}

/// What kind of pointer action a [`SessionEvent::Pointer`] announces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerKind {
    Move,
    Click,
    Press,
    Release,
    Drag,
    Scroll,
}

/// What is in front, without looking at it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Frontmost {
    /// Application name as the backend reports it in [`Observation::app`].
    pub app: String,
    /// Size of observation space.
    pub width: u32,
    pub height: u32,
    /// Index of the display that observation space currently refers to.
    #[serde(default)]
    pub display: u32,
}

/// Raw, unguarded OS access. One implementation per operating system.
/// Implementations must tag the events they synthesise so that
/// [`Backend::watch_user_input`] never reports them back as user input.
#[async_trait]
pub trait Backend: Send + Sync {
    /// Capture on demand. Must exclude OnTheFly's own windows.
    async fn observe(&self, opts: &ObserveOptions) -> Result<Observation, DesktopError>;
    /// Perform one action with no safety checks.
    async fn perform(&self, action: &Action) -> Result<ActionOutcome, DesktopError>;
    /// The frontmost application and the size of observation space. Called
    /// before almost every action, so it must be cheap (no capture, no tree
    /// walk) and must NOT expire the element ids of the last `observe`.
    async fn frontmost(&self) -> Result<Frontmost, DesktopError>;
    /// The control that currently has keyboard focus, asked directly from the
    /// OS (not from the last observation). Must be cheap and must NOT expire
    /// element ids. The returned `id` is not meaningful. `None` if unknown or
    /// if the accessibility permission is missing.
    async fn focused_element(&self) -> Option<UiElement>;
    /// Shortcuts listed in the frontmost application's menus (macOS: the menu
    /// bar; Windows: accelerator keys of the foreground window's menu items).
    /// Bounded: at most ~500 ms and ~600 entries. Must NOT expire element
    /// ids. Empty if unknown or the accessibility permission is missing.
    async fn menu_shortcuts(&self) -> Vec<AppShortcut>;
    /// Title of the frontmost window, as [`Observation::window_title`] would
    /// report it ("" if unknown). Asked only when shortcuts are looked up, to
    /// recognise a web app in a browser tab. Must be cheap (no capture, no
    /// tree walk) and must NOT expire element ids.
    async fn front_window_title(&self) -> String {
        String::new()
    }
    /// Switch between ghost and real pointer behaviour (see [`PointerMode`]).
    /// Backends start in `Real`.
    fn set_pointer_mode(&self, mode: PointerMode);
    /// Every connected display. Cheap; must NOT expire element ids.
    fn displays(&self) -> Vec<DisplayInfo>;
    /// Look up an element from the most recent observation (used by the
    /// safety layer to judge what a click will hit).
    fn element(&self, id: &str) -> Option<UiElement>;
    /// The element under a point in observation space, if cheap to find.
    fn element_at(&self, point: Point) -> Option<UiElement>;
    fn permissions(&self) -> Permissions;
    /// Open the OS settings page where the user grants `kind`.
    fn open_permission_settings(&self, kind: PermissionKind);
    /// Start (`Some`) or stop (`None`) watching physical input. Must be
    /// event-driven and coalesced (at most ~10 callbacks per second), and must
    /// cost nothing while stopped.
    fn watch_user_input(&self, callback: Option<UserInputCallback>) -> Result<(), DesktopError>;
    /// Release every key and mouse button this backend may be holding down,
    /// and abort an action in flight (which then returns
    /// [`DesktopError::Stopped`]).
    ///
    /// Threading: this and `watch_user_input(None)` may be called from any
    /// thread, including while a user-input callback is still running. The
    /// callback itself never calls back into the backend.
    fn release_all(&self);
}

/// A request for the user to approve one action on the local screen.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfirmRequest {
    pub id: String,
    /// What will happen, e.g. `Click "Delete" in Finder`.
    pub summary: String,
    /// Why the safety layer is asking, e.g. "This looks like it deletes something."
    pub reason: String,
    /// The model's stated intent, if any. Untrusted text.
    pub intent: Option<String>,
    pub action: Action,
}

/// Implemented by the UI shell. Must resolve only from a real local user
/// gesture. Returning `false` (or failing) denies the action. The future is
/// dropped on timeout, stop or finish, and the shell must remove the card
/// when that happens.
#[async_trait]
pub trait Confirmer: Send + Sync {
    async fn confirm(&self, req: ConfirmRequest) -> bool;
}

/// Everything the UI shows in its activity log.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SessionEvent {
    RunStarted { run_id: String, prompt: String },
    /// Text from the model, possibly a partial chunk.
    AssistantText { run_id: String, text: String },
    Observed { app: String, window_title: String, with_screenshot: bool, elements: usize },
    ActionStarted { summary: String, intent: Option<String> },
    /// Where a pointer action is about to land, for the ghost pointer. `x`
    /// and `y` are fractions (0..=1) of the display's width and height.
    Pointer { display: u32, x: f64, y: f64, pointer: PointerKind },
    ActionFinished { summary: String, ok: bool, message: String },
    StatusChanged { status: SessionStatus },
    RunFinished { run_id: String, ok: bool, message: String, cost_usd: Option<f64> },
    Error { message: String },
}

/// Implemented by the UI shell. Must be cheap and non-blocking. `emit` may be
/// called with an internal lock held: it may read `Desktop::status` but must
/// not call back into stop, resume, finish or configuration.
pub trait EventSink: Send + Sync {
    fn emit(&self, event: SessionEvent);
}

// ---------------------------------------------------------------- settings

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    /// The user's own Claude Code install, connected through our MCP server.
    ClaudeCode,
    /// The user's own Anthropic API key.
    AnthropicApi,
    /// Any server that speaks the OpenAI chat format: OpenAI itself (ChatGPT
    /// models) with the user's key, or a model running on this computer.
    #[serde(rename = "openai")]
    OpenAi,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfirmMode {
    /// Ask before actions that look risky.
    RiskyOnly,
    /// Ask before every click and keystroke.
    EveryAction,
}

/// User settings, stored as JSON in the app config directory. Secrets (the
/// API key) are never stored here: they live in the OS keychain.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub provider: ProviderKind,
    /// Model id for the API provider. Empty means the provider's default.
    pub anthropic_model: String,
    /// Model for the Claude Code provider: an alias such as "sonnet" or
    /// "haiku", or a full model id. Empty means Claude Code's own default.
    pub claude_code_model: String,
    /// Address of the OpenAI-compatible server. Empty means OpenAI's own.
    pub openai_base_url: String,
    /// Model id for the OpenAI-compatible provider. Empty means its default.
    pub openai_model: String,
    pub confirm_mode: ConfirmMode,
    /// Global shortcut that shows or hides the bar.
    pub bar_hotkey: String,
    /// Global shortcut held down to talk.
    pub talk_hotkey: String,
    /// Whisper model id, e.g. "base", "small", "large-v3-turbo".
    pub voice_model: String,
    /// "auto" or an ISO 639-1 code such as "en", "vi".
    pub voice_language: String,
    /// Port for the local MCP server. 0 picks a free port.
    pub mcp_port: u16,
    /// Application names OnTheFly must never act in or capture.
    pub blocked_apps: Vec<String>,
    /// Interface language: "auto" (follow the system), "en" or "vi".
    pub ui_language: String,
    pub pointer_mode: PointerMode,
    /// The user's own names for speech recognition to expect (apps, sites,
    /// people), one per line or separated by commas, on top of the built-in
    /// list.
    pub voice_names: String,
    /// Name of the microphone to record from; empty for the system's
    /// default input.
    pub voice_microphone: String,
    /// After a spoken request has been carried out, start listening for the
    /// next one without the user pressing anything.
    pub voice_hands_free: bool,
    /// The user has chosen the language they speak (or skipped voice setup),
    /// so the first-launch question is not shown again.
    pub voice_setup_done: bool,
    /// Shortcuts the user has taught OnTheFly.
    pub custom_shortcuts: Vec<CustomShortcut>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            provider: ProviderKind::ClaudeCode,
            anthropic_model: String::new(),
            claude_code_model: String::new(),
            openai_base_url: String::new(),
            openai_model: String::new(),
            confirm_mode: ConfirmMode::RiskyOnly,
            bar_hotkey: "Ctrl+Alt+Space".into(),
            talk_hotkey: "Ctrl+Alt+T".into(),
            voice_model: "large-v3-turbo".into(),
            voice_language: "auto".into(),
            mcp_port: 47821,
            blocked_apps: Vec::new(),
            ui_language: "auto".into(),
            pointer_mode: PointerMode::Ghost,
            voice_names: String::new(),
            voice_microphone: String::new(),
            voice_hands_free: true,
            voice_setup_done: false,
            custom_shortcuts: Vec::new(),
        }
    }
}

/// A language the interface is available in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lang {
    #[default]
    En,
    Vi,
    Ja,
}

impl Lang {
    /// Resolve the `ui_language` setting. `system_locale` is the OS locale
    /// (e.g. "vi-VN", "en_US"), used when the setting is "auto".
    pub fn resolve(setting: &str, system_locale: &str) -> Lang {
        let pick = |tag: &str| {
            let tag = tag.trim().to_ascii_lowercase();
            if tag == "vi" || tag.starts_with("vi-") || tag.starts_with("vi_") { Some(Lang::Vi) }
            else if tag == "ja" || tag.starts_with("ja-") || tag.starts_with("ja_") { Some(Lang::Ja) }
            else if tag == "en" || tag.starts_with("en-") || tag.starts_with("en_") { Some(Lang::En) }
            else { None }
        };
        pick(setting).or_else(|| pick(system_locale)).unwrap_or(Lang::En)
    }

    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Vi => "vi",
            Lang::Ja => "ja",
        }
    }
}

/// A Whisper model the user can download.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceModelInfo {
    pub id: String,
    pub name: String,
    pub size_mb: u32,
    pub multilingual: bool,
    pub downloaded: bool,
    /// One line on when to choose it.
    pub note: String,
}

// -------------------------------------------------------------------- keys

/// Parsing for [`Action::Key`] combos, shared by every backend.
/// A way for the platform crates to add lines to the app's diagnostic log.
/// The lines say what happened in numbers and short labels; they must never
/// carry text from the screen, window titles, or anything typed or spoken.
/// Without a sink (every build for the public) nothing is even formatted.
pub mod diag {
    use std::sync::OnceLock;

    static SINK: OnceLock<fn(&str)> = OnceLock::new();

    /// Set once, at start-up; later calls are ignored.
    pub fn set_sink(sink: fn(&str)) {
        let _ = SINK.set(sink);
    }

    pub fn note(line: impl FnOnce() -> String) {
        if let Some(sink) = SINK.get() {
            sink(&line());
        }
    }
}

pub mod keys {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub enum Modifier {
        /// Command on macOS, the Windows key on Windows.
        Cmd,
        Ctrl,
        Alt,
        Shift,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Key {
        /// A single printable character, lower-cased ("a", "1", "/").
        Char(char),
        Enter,
        Tab,
        Escape,
        Space,
        Backspace,
        /// Forward delete.
        Delete,
        Up,
        Down,
        Left,
        Right,
        Home,
        End,
        PageUp,
        PageDown,
        /// F1..=F24.
        F(u8),
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct KeyCombo {
        pub modifiers: Vec<Modifier>,
        pub key: Key,
    }

    pub fn parse_modifier(s: &str) -> Option<Modifier> {
        match s.trim().to_ascii_lowercase().as_str() {
            "cmd" | "command" | "super" | "win" | "windows" | "meta" => Some(Modifier::Cmd),
            "ctrl" | "control" => Some(Modifier::Ctrl),
            "alt" | "option" | "opt" => Some(Modifier::Alt),
            "shift" => Some(Modifier::Shift),
            _ => None,
        }
    }

    /// Parse "cmd+shift+t", "enter", "ctrl+plus". A literal plus key is
    /// written "plus".
    pub fn parse_combo(combo: &str) -> Result<KeyCombo, String> {
        let parts: Vec<&str> = combo.split('+').map(str::trim).collect();
        if parts.is_empty() || parts.iter().any(|p| p.is_empty()) {
            return Err(format!("empty key in combo \"{combo}\""));
        }
        let (key_part, mod_parts) = parts.split_last().unwrap();
        let mut modifiers = Vec::new();
        for m in mod_parts {
            let parsed = parse_modifier(m).ok_or_else(|| format!("unknown modifier \"{m}\" in \"{combo}\""))?;
            if !modifiers.contains(&parsed) {
                modifiers.push(parsed);
            }
        }
        let lower = key_part.to_lowercase();
        let key = match lower.as_str() {
            "enter" | "return" => Key::Enter,
            "tab" => Key::Tab,
            "esc" | "escape" => Key::Escape,
            "space" | "spacebar" => Key::Space,
            "backspace" => Key::Backspace,
            "delete" | "del" | "forwarddelete" => Key::Delete,
            "up" | "arrowup" => Key::Up,
            "down" | "arrowdown" => Key::Down,
            "left" | "arrowleft" => Key::Left,
            "right" | "arrowright" => Key::Right,
            "home" => Key::Home,
            "end" => Key::End,
            "pageup" | "pgup" => Key::PageUp,
            "pagedown" | "pgdn" => Key::PageDown,
            "plus" => Key::Char('+'),
            "minus" => Key::Char('-'),
            "comma" => Key::Char(','),
            "period" | "dot" => Key::Char('.'),
            "slash" => Key::Char('/'),
            other => {
                let mut chars = other.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) => Key::Char(c),
                    (Some('f'), Some(_)) => match other[1..].parse::<u8>() {
                        Ok(n) if (1..=24).contains(&n) => Key::F(n),
                        _ => return Err(format!("unknown key \"{key_part}\" in \"{combo}\"")),
                    },
                    _ => return Err(format!("unknown key \"{key_part}\" in \"{combo}\"")),
                }
            }
        };
        Ok(KeyCombo { modifiers, key })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn parses_chords() {
            let c = parse_combo("Cmd+Shift+T").unwrap();
            assert_eq!(c.modifiers, vec![Modifier::Cmd, Modifier::Shift]);
            assert_eq!(c.key, Key::Char('t'));
            assert_eq!(parse_combo("enter").unwrap().key, Key::Enter);
            assert_eq!(parse_combo("ctrl+plus").unwrap().key, Key::Char('+'));
            assert_eq!(parse_combo("F12").unwrap().key, Key::F(12));
            assert_eq!(parse_combo("option+left").unwrap().modifiers, vec![Modifier::Alt]);
        }

        #[test]
        fn rejects_nonsense() {
            assert!(parse_combo("").is_err());
            assert!(parse_combo("cmd+").is_err());
            assert!(parse_combo("hyper+a").is_err());
            assert!(parse_combo("cmd+banana").is_err());
            assert!(parse_combo("f99").is_err());
        }
    }
}
