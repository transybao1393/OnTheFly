//! The safety layer of OnTheFly.
//!
//! [`GuardedDesktop`] wraps a raw [`Backend`] and is the only implementation
//! of [`Desktop`]. Every observation and action a model asks for passes
//! through here before it reaches the operating system:
//!
//! 1. **State**: nothing runs while the session is `Paused` or `Stopped`.
//!    Physical input from the user pauses it; Escape twice (or `stop()`)
//!    stops it. Only [`GuardedDesktop::resume`], called from the local UI,
//!    lets it run again.
//! 2. **Validation** ([`validate`]): malformed or absurd actions are refused.
//! 3. **Blocked apps**: nothing is captured from or done in an app the user
//!    has blocked, and OnTheFly never acts on its own windows.
//! 4. **Risk rules** ([`risk`]): actions that look irreversible need the
//!    user's approval on the local screen.
//!
//! All `act` calls are serialised by one async mutex that stays held while a
//! confirmation is pending, so no action can run while a confirmation card is
//! on screen: the model cannot click its own Confirm button.
//!
//! ## Cost
//!
//! No threads, timers or tasks exist while the session is idle and nothing is
//! held (each held key or button has one one-shot timer, cancelled when it is
//! released). Physical input
//! is watched only while `Running`. Timeouts (idle, double Escape, rate limit)
//! are evaluated lazily when the next call or input event arrives. One
//! short-lived thread is started when the user takes over, to release held
//! keys and stop the input watcher away from the backend's event thread.
//!
//! ## Requirements on collaborators
//!
//! * [`EventSink::emit`] is called with internal locks held. It may call
//!   `status()`, but must not call `stop`, `resume`, `finish` or `set_config`.
//! * Keys and buttons held with `KeyDown` / `MouseDown` are tracked: the
//!   risk rules see the chord they form with the next key, at most
//!   [`MAX_HOLDS`] can be held, and everything is released on leaving
//!   `Running` and after [`HOLD_LIMIT`].
//! * `Backend::observe` is called only to serve a `Desktop::observe` call.
//!   Before an action the guard asks `Backend::frontmost` and, where a rule
//!   needs it, `Backend::focused_element`; neither expires element ids.

mod catalog;
mod describe;
pub mod purpose;
pub mod risk;
pub mod shortcuts;
pub mod text;
pub mod validate;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use async_trait::async_trait;
use onthefly_types::{
    Action, ActionOutcome, ActionRequest, Backend, ConfirmMode, ConfirmRequest, Confirmer, CustomShortcut, Desktop,
    DesktopError, EventSink, Lang, MouseButton, Observation, ObserveOptions, Permissions, PlaceNote, Point,
    PointerKind, PointerMode, SessionEvent, SessionState, SessionStatus, ShortcutList, Target, UiElement, UserInput,
    UserInputCallback,
};
use risk::SingleKey;
use tokio::sync::Notify;
use tokio::time::Instant;

pub use risk::Platform;

/// A confirmation nobody answers is treated as denied after this long.
pub const CONFIRM_TIMEOUT: Duration = Duration::from_secs(60);
/// Two Escape presses within this window stop the session.
pub const DOUBLE_ESCAPE_WINDOW: Duration = Duration::from_secs(1);
/// A `Running` session with no call for this long is treated as `Idle`.
pub const IDLE_AFTER: Duration = Duration::from_secs(600);
/// After the user resumes or approves a confirmation, their hand is still on
/// the mouse: pointer and key input does not pause the session for this long.
/// Double Escape works throughout.
pub const INPUT_GRACE: Duration = Duration::from_secs(1);
/// At most this many `act` calls are accepted per second.
pub const MAX_ACTIONS_PER_SECOND: usize = 20;
/// The name the frontmost-app check knows OnTheFly's own windows by.
pub const SELF_APP_NAME: &str = "OnTheFly";

/// A key or button held with `KeyDown` / `MouseDown` is let go after this
/// long, whatever the model does.
pub const HOLD_LIMIT: Duration = Duration::from_secs(30);
/// At most this many keys and buttons can be held at once.
pub const MAX_HOLDS: usize = 4;

const MAX_OBSERVE_ELEMENTS: usize = 1_000;

#[derive(Debug, Clone)]
pub struct GuardConfig {
    pub confirm_mode: ConfirmMode,
    /// Application names OnTheFly must never act in or capture. Compared
    /// against the whole name with [`risk::same_app`]: case, spacing and
    /// `.app` / `.exe` are ignored, and common apps match under both their
    /// display name ("Google Chrome") and executable name ("chrome").
    pub blocked_apps: Vec<String>,
    /// The language of everything the guard writes for the user:
    /// confirmation cards and the activity log. Errors returned to the model
    /// are always English.
    pub language: Lang,
    /// Ghost (the default): the user merely moving the mouse does not pause
    /// the session. Real: it does. Passed on to the backend.
    pub pointer_mode: PointerMode,
    /// Shortcuts the user wrote down in settings, offered by
    /// [`Desktop::shortcuts`] ahead of everything else.
    pub custom_shortcuts: Vec<CustomShortcut>,
    /// Where shortcuts read from application menus are remembered between
    /// runs. `None` keeps them in memory only.
    pub shortcuts_file: Option<PathBuf>,
    /// Where what the model has said about sites and applications is kept
    /// between runs (see [`purpose`]). `None` keeps it in memory only.
    pub places_file: Option<PathBuf>,
}

impl Default for GuardConfig {
    fn default() -> Self {
        Self {
            confirm_mode: ConfirmMode::RiskyOnly,
            blocked_apps: Vec::new(),
            language: Lang::En,
            pointer_mode: PointerMode::default(),
            custom_shortcuts: Vec::new(),
            shortcuts_file: None,
            places_file: None,
        }
    }
}

/// A key or a mouse button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Holdable {
    Key(SingleKey),
    Button(MouseButton),
}

/// Something a `KeyDown` or `MouseDown` is still holding.
struct Hold {
    what: Holdable,
    /// The key as the model named it, for summaries.
    name: String,
    since: Instant,
    /// The one-shot timer that lets go after [`HOLD_LIMIT`].
    timer: Option<tokio::task::AbortHandle>,
}

/// What an action does to the set of held inputs.
enum HoldChange {
    None,
    Press(Holdable, String),
    Release(Holdable),
}

fn hold_change(action: &Action) -> HoldChange {
    let key = |key: &str| risk::parse_single_key(key).ok().map(Holdable::Key);
    match action {
        Action::KeyDown { key: k } => match key(k) {
            Some(what) => HoldChange::Press(what, describe::clean(&k.trim().to_lowercase(), 20)),
            None => HoldChange::None,
        },
        Action::KeyUp { key: k } => key(k).map_or(HoldChange::None, HoldChange::Release),
        Action::MouseDown { button, .. } => HoldChange::Press(Holdable::Button(*button), String::new()),
        Action::MouseUp { button, .. } => HoldChange::Release(Holdable::Button(*button)),
        _ => HoldChange::None,
    }
}

/// Forget every hold and cancel its timer. The caller releases the inputs
/// themselves with `Backend::release_all`.
fn clear_holds(g: &mut Inner) {
    for hold in g.holds.drain(..) {
        if let Some(timer) = hold.timer {
            timer.abort();
        }
    }
    g.last_pointer = None;
}

/// Controls walked by the look that opens a request: enough to reach a
/// browser's page behind its toolbar and tabs.
const WHEREABOUTS_ELEMENTS: usize = 150;

/// The place in front at the last observation.
#[derive(Debug, Clone)]
struct Here {
    /// The application it was seen in.
    app: String,
    place: purpose::Place,
    takes_money: Option<bool>,
}

struct Inner {
    config: GuardConfig,
    state: SessionState,
    actions_taken: u64,
    /// Incremented every time the session leaves `Running`. A call that
    /// started under an older epoch must not touch the OS any more.
    epoch: u64,
    last_call: Option<Instant>,
    last_escape: Option<Instant>,
    /// A single Escape was seen outside a confirmation. The session pauses at
    /// the next call unless a second Escape stops it first.
    escape_seen: bool,
    grace_until: Option<Instant>,
    /// Set while a confirmation card is on screen.
    confirming: Option<Arc<Notify>>,
    /// The user declined an action of this request (or did not answer in
    /// time). Nothing more is done for it: a "no" must not be something the
    /// model can get around by another route. Cleared when the request ends.
    declined: bool,
    /// What the last observation of this request showed to be in front.
    /// Notes are only taken about this. Cleared when the request ends.
    here: Option<Here>,
    recent_actions: VecDeque<Instant>,
    /// Keys and buttons currently held down. Empty outside `Running`.
    holds: Vec<Hold>,
    /// Where the last pointer action ended, in observation space: where a
    /// held button would come up if it were released without a target.
    last_pointer: Option<Point>,
}

pub struct GuardedDesktop {
    backend: Arc<dyn Backend>,
    confirmer: Arc<dyn Confirmer>,
    sink: Arc<dyn EventSink>,
    platform: Platform,
    me: Weak<GuardedDesktop>,
    /// Serialises `act`, including the wait for a confirmation.
    act_lock: tokio::sync::Mutex<()>,
    inner: Mutex<Inner>,
    /// Copy of the public status, so `status()` never waits on `inner`.
    status: Mutex<SessionStatus>,
    /// Whether the backend's input watcher is installed. Held across the
    /// backend call so that starting and stopping cannot interleave.
    watching: Mutex<bool>,
    cleanup: Mutex<Option<std::thread::JoinHandle<()>>>,
    /// Says whether a piece of user input was meant for OnTheFly's own
    /// windows (typing the next request, pressing its buttons) and so is
    /// not the user taking the computer back.
    own_input: Mutex<Option<OwnInput>>,
    /// Run before each action; see [`GuardedDesktop::set_before_act`].
    before_act: Mutex<Option<Arc<BeforeAct>>>,
    on_conclude: Mutex<Option<Arc<OnConclude>>>,
    next_confirm_id: AtomicU64,
    /// Shortcuts read from application menus. Never held across an await.
    shortcut_store: Mutex<shortcuts::Store>,
    places: Mutex<purpose::Learned>,
}

/// See [`GuardedDesktop::set_before_act`].
pub type BeforeAct = dyn Fn() -> bool + Send + Sync;

/// Ends the request in progress with the model's closing sentence.
pub type OnConclude = dyn Fn(String) -> bool + Send + Sync;
/// How long a change of keyboard focus is given to take effect.
const FOCUS_SETTLE: Duration = Duration::from_millis(200);

/// See [`GuardedDesktop::set_own_input`].
pub type OwnInput = Box<dyn Fn(UserInput) -> bool + Send + Sync>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic elsewhere must not take the safety layer down with it.
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn invalid(message: impl Into<String>) -> DesktopError {
    DesktopError::InvalidInput(message.into())
}

fn state_error(state: SessionState) -> DesktopError {
    match state {
        SessionState::Paused => DesktopError::Paused,
        _ => DesktopError::Stopped,
    }
}

/// Clears the pending-confirmation marker even if the `act` future is dropped
/// while the card is on screen.
struct ConfirmGuard<'a>(&'a GuardedDesktop);

impl Drop for ConfirmGuard<'_> {
    fn drop(&mut self) {
        lock(&self.0.inner).confirming = None;
    }
}

impl GuardedDesktop {
    pub fn new(
        backend: Arc<dyn Backend>,
        confirmer: Arc<dyn Confirmer>,
        sink: Arc<dyn EventSink>,
        config: GuardConfig,
    ) -> Arc<Self> {
        Self::new_on(Platform::current(), backend, confirmer, sink, config)
    }

    /// [`GuardedDesktop::new`] for a given platform's rules and shortcut
    /// table, whatever this binary was built for.
    fn new_on(
        platform: Platform,
        backend: Arc<dyn Backend>,
        confirmer: Arc<dyn Confirmer>,
        sink: Arc<dyn EventSink>,
        config: GuardConfig,
    ) -> Arc<Self> {
        backend.set_pointer_mode(config.pointer_mode);
        let shortcut_store = Mutex::new(shortcuts::Store::new(config.shortcuts_file.clone()));
        let places = Mutex::new(purpose::Learned::new(config.places_file.clone()));
        Arc::new_cyclic(|me| GuardedDesktop {
            backend,
            confirmer,
            sink,
            platform,
            shortcut_store,
            places,
            me: me.clone(),
            act_lock: tokio::sync::Mutex::new(()),
            inner: Mutex::new(Inner {
                config,
                state: SessionState::Idle,
                actions_taken: 0,
                epoch: 0,
                last_call: None,
                last_escape: None,
                escape_seen: false,
                grace_until: None,
                confirming: None,
                declined: false,
                here: None,
                recent_actions: VecDeque::with_capacity(MAX_ACTIONS_PER_SECOND),
                holds: Vec::new(),
                last_pointer: None,
            }),
            status: Mutex::new(SessionStatus { state: SessionState::Idle, actions_taken: 0 }),
            watching: Mutex::new(false),
            cleanup: Mutex::new(None),
            own_input: Mutex::new(None),
            before_act: Mutex::new(None),
            on_conclude: Mutex::new(None),
            next_confirm_id: AtomicU64::new(1),
        })
    }

    /// Replace the settings. Takes effect from the next call.
    /// Tell the guard how to recognise input meant for OnTheFly itself.
    /// The test runs on the backend's event thread and must not block.
    pub fn set_own_input(&self, test: OwnInput) {
        *lock(&self.own_input) = Some(test);
    }

    /// Something to do just before each action. It returns true when it
    /// moved the keyboard focus (away from OnTheFly's own window, back to the
    /// application being worked in), so the action waits a moment for that
    /// to take effect instead of typing into OnTheFly itself.
    pub fn set_before_act(&self, hook: Arc<BeforeAct>) {
        *lock(&self.before_act) = Some(hook);
    }

    /// How a request is ended when the model says its last steps completed
    /// it (see [`Desktop::conclude`]). The hook gets the model's closing
    /// sentence and returns true when it ended a request in progress.
    pub fn set_on_conclude(&self, hook: Arc<OnConclude>) {
        *lock(&self.on_conclude) = Some(hook);
    }

    /// What the model has noted about sites and applications, for the list
    /// in settings.
    pub fn learned_places(&self) -> Vec<purpose::LearnedPlace> {
        lock(&self.places).list()
    }

    /// Forget every such note, in memory and on disk.
    pub fn forget_places(&self) {
        lock(&self.places).clear();
        lock(&self.inner).here = None;
    }

    /// The application in front and OnTheFly's notes on it, for the start
    /// of a request. A quiet look at the window's controls: nothing is
    /// captured, and a blocked application, a pause or a stop gives `None`.
    pub async fn whereabouts(&self) -> Option<String> {
        let opts = ObserveOptions {
            screenshot: false,
            elements: true,
            max_elements: WHEREABOUTS_ELEMENTS,
            repeat: true,
            ..ObserveOptions::default()
        };
        let seen = self.observe(opts).await.ok()?;
        if seen.purpose.is_empty() {
            return None;
        }
        Some(format!("application: {}\n{}", describe::clean(seen.app.trim(), 100), seen.purpose))
    }

    /// Put OnTheFly's notes on the place in front at the top of an
    /// observation, and remember the place for this request.
    fn add_purpose(&self, observation: &mut Observation, with_elements: bool) {
        // The address is only for this; it goes no further.
        let address = std::mem::take(&mut observation.address);
        if Self::is_self(&observation.app) {
            return;
        }
        let Some(place) = purpose::place(&observation.app, &address) else { return };
        // A look without elements cannot see a browser's address: say
        // nothing rather than replace what an earlier look found.
        if !with_elements && place.is_browser() {
            return;
        }
        let told = purpose::hint(&place, &mut lock(&self.places), shortcuts::now_unix());
        // Fixed words only: never which site or application.
        onthefly_types::diag::note(|| {
            format!(
                "purpose: {} {}, page {}",
                if place.is_site { "site" } else { "application" },
                match told.source {
                    purpose::Source::BuiltIn => "built in",
                    purpose::Source::Learned => "learned",
                    purpose::Source::Unknown => "not known",
                },
                if told.page_found { "recognised" } else { "not recognised" },
            )
        });
        observation.purpose = told.text;
        lock(&self.inner).here = Some(Here { app: observation.app.clone(), place, takes_money: told.takes_money });
    }

    pub fn set_config(&self, config: GuardConfig) {
        let mode = config.pointer_mode;
        lock(&self.shortcut_store).set_file(config.shortcuts_file.clone());
        lock(&self.places).set_file(config.places_file.clone());
        let changed = {
            let mut g = lock(&self.inner);
            let changed = g.config.pointer_mode != mode;
            g.config = config;
            changed
        };
        if changed {
            self.backend.set_pointer_mode(mode);
        }
    }

    /// `Paused`/`Stopped` -> `Running`. Call this only from a gesture in the
    /// local UI; it is deliberately not part of [`Desktop`].
    pub fn resume(&self) {
        {
            let mut g = lock(&self.inner);
            if !matches!(g.state, SessionState::Paused | SessionState::Stopped) {
                return;
            }
            let now = Instant::now();
            g.last_call = Some(now);
            g.grace_until = Some(now + INPUT_GRACE);
            self.set_state(&mut g, SessionState::Running);
        }
        if let Err(e) = self.sync_watcher() {
            // Without the watcher the user could not take over. Do not run.
            self.leave_running(SessionState::Stopped);
            let lang = lock(&self.inner).config.language;
            self.sink.emit(SessionEvent::Error { message: describe::clean(&text::cannot_resume(lang, &e), 300) });
        }
    }

    /// A run ended: any state -> `Idle`. Stops watching input and releases
    /// held keys. This clears `Paused`/`Stopped`, so call it only when a run
    /// the user started has really ended, never on a model's request.
    pub fn finish(&self) {
        self.leave_running(SessionState::Idle);
    }

    /// The raw backend, for the shell's permission UI only.
    pub fn backend(&self) -> &Arc<dyn Backend> {
        &self.backend
    }

    /// Wait for the clean-up thread of the last takeover, if any.
    #[cfg(test)]
    fn settle(&self) {
        let handle = lock(&self.cleanup).take();
        if let Some(handle) = handle {
            handle.join().unwrap();
        }
    }

    // ------------------------------------------------------------- state

    /// The only place the state changes. Caller holds `inner`.
    fn set_state(&self, g: &mut Inner, new: SessionState) {
        let old = g.state;
        if old == new {
            return;
        }
        if old == SessionState::Running {
            g.declined = false;
            g.here = None;
            g.epoch += 1;
            g.last_escape = None;
            g.escape_seen = false;
            g.grace_until = None;
            if let Some(pending) = &g.confirming {
                pending.notify_one();
            }
            // Every way out of `Running` is followed by `release_all`.
            clear_holds(g);
        }
        if old == SessionState::Idle && new == SessionState::Running {
            g.actions_taken = 0;
        }
        g.state = new;
        let status = SessionStatus { state: new, actions_taken: g.actions_taken };
        *lock(&self.status) = status;
        self.sink.emit(SessionEvent::StatusChanged { status });
    }

    /// Move to a non-running state from an ordinary thread, release held keys
    /// and stop the watcher.
    fn leave_running(&self, new: SessionState) {
        {
            let mut g = lock(&self.inner);
            self.set_state(&mut g, new);
        }
        self.backend.release_all();
        let _ = self.sync_watcher();
    }

    /// Make the backend's input watcher match the state: installed exactly
    /// while `Running`. Never called on the backend's own event thread.
    fn sync_watcher(&self) -> Result<(), DesktopError> {
        let mut installed = lock(&self.watching);
        let want = lock(&self.status).state == SessionState::Running;
        if want && !*installed {
            let me = self.me.clone();
            let callback: UserInputCallback = Box::new(move |input| {
                if let Some(me) = me.upgrade() {
                    me.on_user_input(input);
                }
            });
            self.backend.watch_user_input(Some(callback))?;
            *installed = true;
        } else if !want && *installed {
            *installed = false;
            self.backend.watch_user_input(None)?;
        }
        Ok(())
    }

    /// Physical input from the user, on the backend's event thread.
    fn on_user_input(&self, input: UserInput) {
        let now = Instant::now();
        // Typing into OnTheFly's bar or clicking in its windows is talking
        // to it, not taking over. Escape keeps its meaning everywhere.
        if matches!(input, UserInput::Key | UserInput::Button)
            && lock(&self.own_input).as_ref().is_some_and(|ours| ours(input))
        {
            return;
        }
        {
            let mut g = lock(&self.inner);
            if g.state != SessionState::Running {
                return;
            }
            // With a ghost pointer the user's own pointer stays theirs:
            // moving it is not a takeover. Clicking or typing still is.
            if input == UserInput::Pointer && g.config.pointer_mode == PointerMode::Ghost {
                return;
            }
            if input == UserInput::Escape {
                let double = g.last_escape.is_some_and(|t| now.duration_since(t) <= DOUBLE_ESCAPE_WINDOW);
                if !double {
                    g.last_escape = Some(now);
                    // On a confirmation card Escape belongs to the card.
                    g.escape_seen = g.confirming.is_none();
                    return;
                }
                self.set_state(&mut g, SessionState::Stopped);
            } else {
                // Answering a confirmation takes the mouse; that is not a
                // takeover. Neither is the tail of the gesture that resumed.
                if g.confirming.is_some() || g.grace_until.is_some_and(|until| now < until) {
                    return;
                }
                self.set_state(&mut g, SessionState::Paused);
            }
        }
        // Stopping the watcher from inside its own callback can deadlock a
        // backend, so the clean-up runs on a short-lived thread.
        let Some(me) = self.me.upgrade() else { return };
        let spawned = std::thread::Builder::new().name("onthefly-takeover".into()).spawn(move || {
            me.backend.release_all();
            let _ = me.sync_watcher();
        });
        match spawned {
            Ok(handle) => *lock(&self.cleanup) = Some(handle),
            // Out of threads: at least let go of the keys. The watcher is
            // removed by the next call.
            Err(_) => self.backend.release_all(),
        }
    }

    /// Entry check for `observe` and `act`. Returns the epoch the call runs
    /// under.
    fn enter(&self) -> Result<u64, DesktopError> {
        let now = Instant::now();
        let mut left_running = false;
        let entered = {
            let mut g = lock(&self.inner);
            if g.state == SessionState::Running {
                if g.last_call.is_some_and(|t| now.duration_since(t) >= IDLE_AFTER) {
                    // The previous run was abandoned. Start a fresh one.
                    self.set_state(&mut g, SessionState::Idle);
                    left_running = true;
                } else if g.escape_seen {
                    self.set_state(&mut g, SessionState::Paused);
                    left_running = true;
                }
            }
            match g.state {
                SessionState::Paused | SessionState::Stopped => Err(state_error(g.state)),
                SessionState::Running if g.declined => Err(DesktopError::Denied),
                SessionState::Idle | SessionState::Running => {
                    self.set_state(&mut g, SessionState::Running);
                    g.last_call = Some(now);
                    Ok(g.epoch)
                }
            }
        };
        if left_running {
            self.backend.release_all();
        }
        if let Err(e) = self.sync_watcher()
            && entered.is_ok()
        {
            // No watcher means the user could not take over. Do not run.
            self.leave_running(SessionState::Idle);
            return Err(e);
        }
        entered
    }

    // -------------------------------------------------------------- holds

    /// What is held right now, for the risk rules and for summaries.
    fn held(&self) -> (risk::Held, Vec<String>) {
        let g = lock(&self.inner);
        let mut held = risk::Held::default();
        let mut names = Vec::new();
        for hold in &g.holds {
            match hold.what {
                Holdable::Key(SingleKey::Modifier(m)) => held.modifiers.push(m),
                Holdable::Key(SingleKey::Key(k)) => held.keys.push(k),
                Holdable::Button(_) => held.button = true,
            }
            if !hold.name.is_empty() {
                names.push(hold.name.clone());
            }
        }
        (held, names)
    }

    /// Let go of everything if any hold has reached [`HOLD_LIMIT`]. Called
    /// with the `act` lock held, so no action is in flight.
    fn expire_holds(&self) {
        let now = Instant::now();
        let expired = {
            let mut g = lock(&self.inner);
            let any = g.holds.iter().any(|h| now.duration_since(h.since) >= HOLD_LIMIT);
            if any {
                clear_holds(&mut g);
            }
            any
        };
        if expired {
            self.backend.release_all();
        }
    }

    /// One one-shot timer per hold, so a forgotten key comes up even if the
    /// model never calls again. It is cancelled when the hold ends, so no
    /// timer exists while nothing is held.
    fn arm_hold_timer(&self) -> Option<tokio::task::AbortHandle> {
        let me = self.me.clone();
        let runtime = tokio::runtime::Handle::try_current().ok()?;
        // Fixed now, not when the task first runs.
        let deadline = Instant::now() + HOLD_LIMIT;
        let task = runtime.spawn(async move {
            tokio::time::sleep_until(deadline).await;
            let Some(me) = me.upgrade() else { return };
            // Wait for any action in flight: `release_all` would abort it.
            let _serial = me.act_lock.lock().await;
            me.expire_holds();
        });
        Some(task.abort_handle())
    }

    fn apply_hold_change(&self, change: HoldChange, epoch: u64) {
        let timer = matches!(change, HoldChange::Press(..)).then(|| self.arm_hold_timer()).flatten();
        let mut g = lock(&self.inner);
        if g.epoch != epoch || g.state != SessionState::Running {
            // The session was left while the action ran; everything has
            // been released already.
            if let Some(timer) = timer {
                timer.abort();
            }
            return;
        }
        match change {
            HoldChange::Press(what, name) => g.holds.push(Hold { what, name, since: Instant::now(), timer }),
            HoldChange::Release(what) => {
                if let Some(i) = g.holds.iter().position(|h| h.what == what)
                    && let Some(timer) = g.holds.remove(i).timer
                {
                    timer.abort();
                }
            }
            HoldChange::None => {}
        }
    }

    /// Fails if the session left `Running` since `epoch` was taken.
    fn still_running(&self, epoch: u64) -> Result<(), DesktopError> {
        let g = lock(&self.inner);
        if g.epoch == epoch && g.state == SessionState::Running { Ok(()) } else { Err(state_error(g.state)) }
    }

    fn touch(&self) {
        lock(&self.inner).last_call = Some(Instant::now());
    }

    fn rate_limit(&self) -> Result<(), DesktopError> {
        let now = Instant::now();
        let mut g = lock(&self.inner);
        while g.recent_actions.front().is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(1)) {
            g.recent_actions.pop_front();
        }
        if g.recent_actions.len() >= MAX_ACTIONS_PER_SECOND {
            return Err(invalid(format!("too many actions: at most {MAX_ACTIONS_PER_SECOND} per second")));
        }
        g.recent_actions.push_back(now);
        Ok(())
    }

    // ------------------------------------------------------ blocked apps

    fn is_blocked(&self, app: &str) -> bool {
        lock(&self.inner).config.blocked_apps.iter().any(|b| risk::same_app(b, app))
    }

    fn is_self(app: &str) -> bool {
        risk::same_app(app, SELF_APP_NAME)
    }

    fn blocked_message(app: &str) -> DesktopError {
        invalid(format!(
            "{} is in front and the user has blocked OnTheFly from it. Open another app first, or ask the user.",
            describe::clean(app.trim(), 60)
        ))
    }

    fn check_act_allowed(&self, action: &Action, front: &str) -> Result<(), DesktopError> {
        if let Action::OpenApp { name } = action {
            // Switching away is always possible, but never into a blocked app.
            if Self::is_self(name) || self.is_blocked(name) {
                return Err(invalid(format!(
                    "{} is blocked: OnTheFly may not open or control it.",
                    describe::clean(name.trim(), 60)
                )));
            }
            return Ok(());
        }
        if Self::is_self(front) {
            return Err(invalid(
                "OnTheFly's own window is in front, and OnTheFly never controls itself. Open the app you want to work in first.",
            ));
        }
        if self.is_blocked(front) {
            return Err(Self::blocked_message(front));
        }
        Ok(())
    }

    // ----------------------------------------------------------- targets

    fn lookup(&self, target: &Target, at_point: bool) -> Result<Option<UiElement>, DesktopError> {
        match target {
            Target::Element { element } => self
                .backend
                .element(element)
                .map(Some)
                .ok_or_else(|| DesktopError::ElementNotFound(describe::clean(element, 64))),
            Target::Point { x, y } if at_point => Ok(self.backend.element_at(Point { x: *x, y: *y })),
            Target::Point { .. } => Ok(None),
        }
    }

    /// The elements an action's targets refer to, in order. Element ids must
    /// exist. What is under a bare point matters only where something gets
    /// pressed or dropped: a click, either end of a drag, a button going
    /// down or coming up, and a move while a button is held.
    fn resolve(&self, action: &Action, button_held: bool) -> Result<Vec<Option<UiElement>>, DesktopError> {
        Ok(match action {
            Action::Click { target, .. } | Action::MouseDown { target, .. } => vec![self.lookup(target, true)?],
            Action::Drag { from, to, via, .. } => {
                for point in via {
                    self.lookup(point, false)?;
                }
                vec![self.lookup(from, true)?, self.lookup(to, true)?]
            }
            Action::MouseUp { target: Some(target), .. } => vec![self.lookup(target, true)?],
            // Released where the pointer was last put.
            Action::MouseUp { target: None, .. } => {
                let last = lock(&self.inner).last_pointer;
                last.map(|p| vec![self.backend.element_at(p)]).unwrap_or_default()
            }
            Action::Move { target } => vec![self.lookup(target, button_held)?],
            Action::Scroll { at: Some(target), .. } => vec![self.lookup(target, false)?],
            _ => Vec::new(),
        })
    }

    /// Where a pointer action lands, in observation space, for the ghost
    /// pointer: the start, and for a drag also the end.
    fn pointer_path(&self, action: &Action, targets: &[Option<UiElement>]) -> Vec<(Point, PointerKind)> {
        let at = |target: &Target, i: usize| match target {
            Target::Point { x, y } => Some(Point { x: *x, y: *y }),
            Target::Element { .. } => targets.get(i).and_then(Option::as_ref).map(|e| e.frame.center()),
        };
        let one = |p: Option<Point>, kind| p.map(|p| vec![(p, kind)]).unwrap_or_default();
        match action {
            Action::Click { target, .. } => one(at(target, 0), PointerKind::Click),
            Action::Move { target } => one(at(target, 0), PointerKind::Move),
            Action::MouseDown { target, .. } => one(at(target, 0), PointerKind::Press),
            Action::MouseUp { target: Some(target), .. } => one(at(target, 0), PointerKind::Release),
            Action::MouseUp { target: None, .. } => one(lock(&self.inner).last_pointer, PointerKind::Release),
            Action::Scroll { at: Some(target), .. } => one(at(target, 0), PointerKind::Scroll),
            Action::Drag { from, to, .. } => {
                let mut path = one(at(from, 0), PointerKind::Press);
                path.extend(one(at(to, 1), PointerKind::Drag));
                path
            }
            _ => Vec::new(),
        }
    }

    // ------------------------------------------------------ confirmation

    async fn confirm(&self, request: ConfirmRequest, epoch: u64) -> Result<(), DesktopError> {
        let cancel = Arc::new(Notify::new());
        {
            let mut g = lock(&self.inner);
            if g.epoch != epoch || g.state != SessionState::Running {
                return Err(state_error(g.state));
            }
            g.confirming = Some(cancel.clone());
        }
        let guard = ConfirmGuard(self);
        let approved = tokio::select! {
            biased;
            () = cancel.notified() => false,
            answer = self.confirmer.confirm(request) => answer,
            () = tokio::time::sleep(CONFIRM_TIMEOUT) => false,
        };
        drop(guard);

        let mut g = lock(&self.inner);
        if g.epoch != epoch || g.state != SessionState::Running {
            return Err(state_error(g.state));
        }
        if !approved {
            g.declined = true;
            return Err(DesktopError::Denied);
        }
        let now = Instant::now();
        g.grace_until = Some(now + INPUT_GRACE);
        g.last_call = Some(now);
        Ok(())
    }

    // --------------------------------------------------------------- act

    /// Everything between the entry check and the result. `summary` is what
    /// the log shows for this action; it starts out free of typed text and is
    /// replaced once the screen is known.
    async fn act_checked(
        &self,
        req: &ActionRequest,
        intent: &Option<String>,
        epoch: u64,
        lang: Lang,
        summary: &mut String,
    ) -> Result<ActionOutcome, DesktopError> {
        let action = &req.action;
        validate::check(action).map_err(DesktopError::InvalidInput)?;

        // Holds first. Letting go of something that is not held, or holding
        // what is already held, changes nothing and reaches nothing.
        let change = hold_change(action);
        {
            let g = lock(&self.inner);
            let is_held = |what: &Holdable| g.holds.iter().any(|h| h.what == *what);
            match &change {
                HoldChange::Release(what) if !is_held(what) => {
                    return Ok(ActionOutcome { message: "Nothing to release: that was not being held.".into() });
                }
                HoldChange::Press(what, _) if is_held(what) => {
                    return Ok(ActionOutcome { message: "Already held.".into() });
                }
                HoldChange::Press(..) if g.holds.len() >= MAX_HOLDS => {
                    return Err(invalid(format!(
                        "at most {MAX_HOLDS} keys and buttons can be held at once; release one first"
                    )));
                }
                _ => {}
            }
        }
        let (held, held_names) = self.held();

        // Ask the backend, cheaply and without capturing anything: which app
        // is in front, how large is observation space and, where a rule needs
        // it, which control has keyboard focus. A wait needs none of it.
        let mut app = String::new();
        let mut focused: Option<UiElement> = None;
        let mut space = None;
        if !matches!(action, Action::Wait { .. }) {
            let front = self.backend.frontmost().await?;
            self.still_running(epoch)?;
            self.check_act_allowed(action, &front.app)?;
            validate::check_points(action, front.width, front.height).map_err(DesktopError::InvalidInput)?;
            if risk::needs_focus(action) {
                focused = self.backend.focused_element().await;
                self.still_running(epoch)?;
            }
            space = Some((front.display, f64::from(front.width.max(1)), f64::from(front.height.max(1))));
            app = front.app;
        }

        // What the keys do in this app, or on the site in this browser tab,
        // according to the built-in shortcut list. The window title is read
        // only in a browser, and only for a chord that some site marks.
        let chords = risk::chords(action, &held);
        let mut title = None;
        if catalog::needs_title(self.platform, &app, &chords) {
            title = Some(self.backend.front_window_title().await);
            self.still_running(epoch)?;
        }
        let listed = catalog::consequence(self.platform, &app, title.as_deref(), &chords);

        let targets = self.resolve(action, held.button)?;
        let known: Vec<UiElement> = targets.iter().flatten().cloned().collect();
        let (mode, takes_money) = {
            let g = lock(&self.inner);
            // Only while the application the place was seen in is in front.
            let here = g.here.as_ref().filter(|h| risk::same_app(&h.app, &app));
            (g.config.confirm_mode, here.and_then(|h| h.takes_money))
        };
        let risk = risk::assess(&risk::Context {
            action,
            model_risky: req.risky,
            mode,
            platform: self.platform,
            app: &app,
            targets: &known,
            focused: focused.as_ref(),
            held: &held,
            listed: listed.as_ref(),
            takes_money,
        });
        let secure = risk::types_into_secure_field(action, focused.as_ref(), &held);
        *summary = describe::summary_held(lang, action, &targets, secure, &app, &held_names);
        self.sink.emit(SessionEvent::ActionStarted { summary: summary.clone(), intent: intent.clone() });

        if let Some(risk) = risk {
            let request = ConfirmRequest {
                id: format!("confirm-{}", self.next_confirm_id.fetch_add(1, Ordering::Relaxed)),
                summary: summary.clone(),
                reason: risk.reason.text(lang),
                intent: intent.clone(),
                action: describe::redact(action, secure),
            };
            self.confirm(request, epoch).await?;
            // The user approved what was on screen when the card appeared.
            // If the target is something else by now, do not press it.
            let now = self.resolve(action, held.button)?;
            let same = now.len() == targets.len()
                && now.iter().zip(&targets).all(|(a, b)| match (a, b) {
                    (Some(a), Some(b)) => a.role == b.role && a.label == b.label,
                    (None, None) => true,
                    _ => false,
                });
            if !same {
                return Err(invalid("the screen changed while waiting for confirmation; observe again"));
            }
        }

        self.still_running(epoch)?;
        // Tell the shell where the ghost pointer goes. Only now: a refused
        // action never moves it.
        let path = self.pointer_path(action, &targets);
        if let Some((display, width, height)) = space {
            for (point, pointer) in &path {
                self.sink.emit(SessionEvent::Pointer {
                    display,
                    x: (point.x / width).clamp(0.0, 1.0),
                    y: (point.y / height).clamp(0.0, 1.0),
                    pointer: *pointer,
                });
            }
        }
        let outcome = match action {
            Action::Wait { ms } => {
                tokio::time::sleep(Duration::from_millis(*ms)).await;
                ActionOutcome { message: format!("Waited {ms} ms") }
            }
            _ => {
                let outcome = match self.backend.perform(action).await {
                    // A takeover releases held keys, which makes the backend
                    // abort the action in flight with `Stopped`. Tell the
                    // model what really happened: paused, not stopped.
                    Err(DesktopError::Stopped) if lock(&self.inner).state == SessionState::Paused => {
                        return Err(DesktopError::Paused);
                    }
                    other => other?,
                };
                if secure { ActionOutcome { message: "Typed into a password field".into() } } else { outcome }
            }
        };
        self.apply_hold_change(change, epoch);
        let mut g = lock(&self.inner);
        if g.epoch == epoch
            && let Some((end, _)) = path.last()
        {
            g.last_pointer = Some(*end);
        }
        g.actions_taken += 1;
        lock(&self.status).actions_taken = g.actions_taken;
        Ok(outcome)
    }
}

#[async_trait]
impl Desktop for GuardedDesktop {
    async fn observe(&self, opts: ObserveOptions) -> Result<Observation, DesktopError> {
        let epoch = self.enter()?;
        let opts = ObserveOptions { max_elements: opts.max_elements.min(MAX_OBSERVE_ELEMENTS), ..opts };
        if let Some(display) = opts.display
            && !self.backend.displays().iter().any(|d| d.index == display)
        {
            return Err(invalid(format!(
                "there is no display {display}; the displays are listed in every observation"
            )));
        }

        // Never capture a blocked app: find out what is in front before
        // taking the real observation. Skipped when nothing is blocked.
        let any_blocked = !lock(&self.inner).config.blocked_apps.is_empty();
        if any_blocked {
            let front = self.backend.frontmost().await?;
            if self.is_blocked(&front.app) {
                return Err(Self::blocked_message(&front.app));
            }
        }

        let mut observation = self.backend.observe(&opts).await?;
        // The front app may have changed in between; the user may have taken
        // over. Either way the model does not get to see this capture.
        if self.is_blocked(&observation.app) {
            return Err(Self::blocked_message(&observation.app));
        }
        self.still_running(epoch)?;
        for element in &mut observation.elements {
            if risk::is_secure_field(element) {
                element.value = None;
            }
        }
        self.add_purpose(&mut observation, opts.elements);
        self.touch();
        if !opts.repeat {
            self.sink.emit(SessionEvent::Observed {
                app: describe::clean(&observation.app, 100),
                window_title: describe::clean(&observation.window_title, 200),
                with_screenshot: observation.screenshot.is_some(),
                elements: observation.elements.len(),
            });
        }
        Ok(observation)
    }

    async fn act(&self, req: ActionRequest) -> Result<ActionOutcome, DesktopError> {
        // Held until this action is over, including any wait for the user's
        // answer: while a confirmation card is up, nothing else can act.
        let _serial = self.act_lock.lock().await;
        // Anything held for too long comes up before anything else happens.
        self.expire_holds();
        // Refusals for state and rate are not logged: a model retrying
        // against a paused session must not flood the activity log.
        let epoch = self.enter()?;
        self.rate_limit()?;
        let hook = lock(&self.before_act).clone();
        let mut own_pause = false;
        if hook.is_some_and(|hook| hook()) {
            own_pause = true;
            tokio::time::sleep(FOCUS_SETTLE).await;
            // The user may have stopped or taken over meanwhile.
            self.still_running(epoch)?;
        }

        let intent = req.intent.as_deref().map(|s| describe::clean(s.trim(), describe::MAX_INTENT));
        let lang = lock(&self.inner).config.language;
        let mut summary = describe::early(lang, &req.action);
        let result = self.act_checked(&req, &intent, epoch, lang, &mut summary).await;
        self.touch();
        let (ok, message) = match &result {
            // The log is for the user, in their language. The model gets
            // the outcome or the error itself, in English.
            Ok(_) => (true, text::done(lang).to_string()),
            Err(e) => (false, describe::clean(&text::failure(lang, e), 300)),
        };
        // A pause of OnTheFly's own is said to be its own.
        let message =
            if own_pause { format!("{message} {}", text::own_pause(lang, FOCUS_SETTLE.as_millis())) } else { message };
        self.sink.emit(SessionEvent::ActionFinished { summary, ok, message });
        result
    }

    async fn shortcuts(&self, query: Option<String>) -> Result<ShortcutList, DesktopError> {
        // Read-only, but it looks at the front app, so it is gated like an
        // observation: refused while paused or stopped, and for blocked apps.
        let epoch = self.enter()?;
        let front = self.backend.frontmost().await?;
        self.still_running(epoch)?;
        if self.is_blocked(&front.app) {
            return Err(Self::blocked_message(&front.app));
        }
        let (lang, custom) = {
            let g = lock(&self.inner);
            (g.config.language, g.config.custom_shortcuts.clone())
        };

        // The app's own menus: from memory or disk if read within the last
        // day, otherwise from the backend, falling back to what is remembered.
        let key = risk::app_key(&front.app);
        let mut from_app = Vec::new();
        if !key.is_empty() && !Self::is_self(&front.app) {
            let now = shortcuts::now_unix();
            let (remembered, fresh) = lock(&self.shortcut_store).cached(&key, now);
            from_app = remembered;
            if !fresh {
                let read = shortcuts::sanitise(self.backend.menu_shortcuts().await);
                self.still_running(epoch)?;
                if !read.is_empty() {
                    lock(&self.shortcut_store).put(&key, &front.app, read.clone(), now);
                    from_app = read;
                }
            }
        }

        // The window title says which site a browser tab is showing. It is
        // only compared with a few product names and goes no further.
        let title = if Self::is_self(&front.app) { String::new() } else { self.backend.front_window_title().await };
        self.still_running(epoch)?;

        let (shortcuts, truncated) =
            shortcuts::merge(&front.app, &title, from_app, &custom, self.platform, lang, query.as_deref());
        self.touch();
        Ok(ShortcutList { app: describe::clean(front.app.trim(), 100), shortcuts, truncated, lang })
    }

    fn status(&self) -> SessionStatus {
        *lock(&self.status)
    }

    fn stop(&self) {
        self.leave_running(SessionState::Stopped);
    }

    fn permissions(&self) -> Permissions {
        self.backend.permissions()
    }

    fn conclude(&self, sentence: String) -> bool {
        // Only a request that is still running can be ended this way: never
        // one the user has paused or stopped.
        if self.status().state != SessionState::Running {
            return false;
        }
        let hook = lock(&self.on_conclude).clone();
        hook.is_some_and(|hook| hook(describe::clean(sentence.trim(), 300)))
    }

    fn note_place(&self, note: PlaceNote) -> Result<String, DesktopError> {
        let here = {
            let g = lock(&self.inner);
            if matches!(g.state, SessionState::Paused | SessionState::Stopped) {
                return Err(state_error(g.state));
            }
            g.here.clone()
        };
        // A note is about what OnTheFly itself last saw in front, never
        // about a place the model (or a page) merely names.
        let Some(here) = here else {
            return Err(invalid("nothing was noted: look at the screen first, so OnTheFly knows what is in front"));
        };
        if !here.place.is_called(&note.name) {
            return Err(invalid(format!(
                "nothing was noted: a note is only taken about what is in front, which is {}",
                here.place.name
            )));
        }
        lock(&self.places).note(&here.place, &note, shortcuts::now_unix()).map_err(invalid)
    }
}

impl Drop for GuardedDesktop {
    fn drop(&mut self) {
        if *lock(&self.watching) {
            let _ = self.backend.watch_user_input(None);
            self.backend.release_all();
        }
    }
}

#[cfg(test)]
mod tests;
