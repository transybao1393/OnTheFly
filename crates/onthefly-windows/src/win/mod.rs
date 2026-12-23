//! The Windows-only half: everything that touches Win32.
//!
//! Threads owned by this backend:
//!
//! * `onthefly-win` (always, one): owns COM and UI Automation and runs every
//!   `observe` and `perform`, one at a time. It blocks on a channel, so it
//!   costs nothing while idle.
//! * `onthefly-hooks` and `onthefly-input-dispatch` (only while a user-input
//!   callback is installed): the low-level hook message loop, and the thread
//!   that runs the callback so a slow callback can never stall system input.
//! * short-lived threads for shell launches (`OpenApp`, `OpenUrl`, settings).

mod capture;
mod hooks;
mod input;
mod menu;
mod shell;
mod uia;
mod window;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use onthefly_types::keys::Modifier;
use onthefly_types::{
    Action, ActionOutcome, AppShortcut, Backend, DesktopError, DisplayInfo, ElementScope, Frontmost, MouseButton,
    Observation, ObserveOptions, PermissionKind, Permissions, Point, PointerMode, Target, UiElement,
    UserInputCallback,
};
use tokio::sync::oneshot;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::UI::Accessibility::IUIAutomationElement;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};

use crate::logic::{self, MonitorDesc, Transform};

/// Longest `Wait` honoured, so a bad request cannot park a run for hours.
const MAX_WAIT_MS: u64 = 60_000;
/// Limits for `menu_shortcuts`.
const SHORTCUT_BUDGET: Duration = Duration::from_millis(500);
const MAX_SHORTCUTS: usize = 600;
/// Ghost mode: how long a click gets to land before the pointer goes back.
const GHOST_SETTLE: Duration = Duration::from_millis(80);

pub(crate) fn platform(context: &str, err: impl std::fmt::Display) -> DesktopError {
    DesktopError::Platform(format!("{context}: {err}"))
}

/// A poisoned lock only means another thread panicked; the data is plain
/// state that is still usable, and a panic here would be worse.
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Make the calling thread per-monitor DPI aware, so every coordinate and
/// size it sees is in physical pixels even if the process manifest is wrong.
pub(crate) fn make_thread_dpi_aware() {
    // SAFETY: plain Win32 call; affects only the calling thread.
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// Run `work` per-monitor DPI aware on a thread we do not own, then put the
/// thread back as it was.
fn with_dpi_awareness<T>(work: impl FnOnce() -> T) -> T {
    // SAFETY: plain Win32 calls; affect only the calling thread.
    let previous = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let result = work();
    if previous != DPI_AWARENESS_CONTEXT::default() {
        // SAFETY: `previous` is the context this thread had a moment ago.
        unsafe {
            SetThreadDpiAwarenessContext(previous);
        }
    }
    result
}

/// What observation space currently refers to.
#[derive(Clone, Copy)]
struct Observed {
    transform: Transform,
    display: u32,
}

/// State shared between the worker thread and the synchronous trait methods.
struct Shared {
    /// Elements of the most recent observation ("e1", "e2", ...).
    elements: Mutex<Vec<UiElement>>,
    /// Display and mapping of the most recent observation.
    observed: Mutex<Option<Observed>>,
    input: input::InputState,
    /// Ghost pointer mode (see `PointerMode`). Starts off: real pointer.
    ghost: AtomicBool,
}

enum Job {
    Observe(ObserveOptions, oneshot::Sender<Result<Observation, DesktopError>>),
    Perform(Action, oneshot::Sender<Result<ActionOutcome, DesktopError>>),
    Frontmost(oneshot::Sender<Result<Frontmost, DesktopError>>),
    FocusedElement(oneshot::Sender<Option<UiElement>>),
    MenuShortcuts(oneshot::Sender<Vec<AppShortcut>>),
}

/// Raw, unguarded access to the Windows desktop.
///
/// Notes for the host application:
///
/// * Declare per-monitor DPI awareness v2 in the application manifest. This
///   backend also sets it on its own threads, but UI Automation rectangles
///   are only guaranteed to be physical pixels when the process is aware.
/// * Windows (UIPI) does not let a normal process send input to, or read the
///   UI of, a window that runs elevated ("as administrator"). Actions aimed
///   at such a window fail or are silently ignored unless this process is
///   elevated too.
pub struct WindowsBackend {
    shared: Arc<Shared>,
    jobs: Mutex<mpsc::Sender<Job>>,
    watcher: Mutex<Option<hooks::Watcher>>,
}

impl WindowsBackend {
    pub fn new() -> Result<Self, DesktopError> {
        let shared = Arc::new(Shared {
            elements: Mutex::new(Vec::new()),
            observed: Mutex::new(None),
            input: input::InputState::new(),
            ghost: AtomicBool::new(false),
        });
        let (jobs, rx) = mpsc::channel::<Job>();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), DesktopError>>(1);
        let worker_shared = shared.clone();
        std::thread::Builder::new()
            .name("onthefly-win".into())
            .spawn(move || worker_main(worker_shared, rx, ready_tx))
            .map_err(|e| platform("could not start the Windows worker thread", e))?;
        ready_rx
            .recv()
            .map_err(|_| DesktopError::Platform("the Windows worker thread exited during start-up".into()))??;
        Ok(Self { shared, jobs: Mutex::new(jobs), watcher: Mutex::new(None) })
    }

    fn submit(&self, job: Job) -> Result<(), DesktopError> {
        lock(&self.jobs).send(job).map_err(|_| DesktopError::Platform("the Windows worker thread has stopped".into()))
    }
}

impl Drop for WindowsBackend {
    fn drop(&mut self) {
        if let Some(w) = lock(&self.watcher).take() {
            w.stop();
        }
        self.shared.input.release_all();
        // Dropping `jobs` ends the worker loop; the thread is not joined so
        // a drop can never block behind a slow application.
    }
}

fn dropped() -> DesktopError {
    DesktopError::Platform("the Windows worker thread dropped the request".into())
}

#[async_trait]
impl Backend for WindowsBackend {
    async fn observe(&self, opts: &ObserveOptions) -> Result<Observation, DesktopError> {
        let (tx, rx) = oneshot::channel();
        self.submit(Job::Observe(opts.clone(), tx))?;
        rx.await.map_err(|_| dropped())?
    }

    async fn perform(&self, action: &Action) -> Result<ActionOutcome, DesktopError> {
        // Waiting needs no OS access: do it here so the worker stays free.
        if let Action::Wait { ms } = action {
            let ms = (*ms).min(MAX_WAIT_MS);
            tokio::time::sleep(Duration::from_millis(ms)).await;
            return Ok(ActionOutcome { message: format!("Waited {ms} ms") });
        }
        let (tx, rx) = oneshot::channel();
        self.submit(Job::Perform(action.clone(), tx))?;
        rx.await.map_err(|_| dropped())?
    }

    async fn frontmost(&self) -> Result<Frontmost, DesktopError> {
        let (tx, rx) = oneshot::channel();
        self.submit(Job::Frontmost(tx))?;
        rx.await.map_err(|_| dropped())?
    }

    async fn focused_element(&self) -> Option<UiElement> {
        let (tx, rx) = oneshot::channel();
        self.submit(Job::FocusedElement(tx)).ok()?;
        rx.await.ok()?
    }

    async fn menu_shortcuts(&self) -> Vec<AppShortcut> {
        let (tx, rx) = oneshot::channel();
        if self.submit(Job::MenuShortcuts(tx)).is_err() {
            return Vec::new();
        }
        rx.await.unwrap_or_default()
    }

    async fn front_window_title(&self) -> String {
        // Two plain window queries with no COM in them, so they need not go
        // through the worker thread.
        window::window_info(window::frontmost_window()).1
    }

    fn set_pointer_mode(&self, mode: PointerMode) {
        self.shared.ghost.store(mode == PointerMode::Ghost, Ordering::SeqCst);
    }

    fn displays(&self) -> Vec<DisplayInfo> {
        // Called on whatever thread the host likes; only monitor queries.
        with_dpi_awareness(|| capture::monitors().map(|m| logic::display_infos(&m)).unwrap_or_default())
    }

    fn element(&self, id: &str) -> Option<UiElement> {
        lock(&self.shared.elements).iter().find(|e| e.id == id).cloned()
    }

    fn element_at(&self, point: Point) -> Option<UiElement> {
        logic::element_at(&lock(&self.shared.elements), point).cloned()
    }

    fn permissions(&self) -> Permissions {
        Permissions { screen_recording: true, accessibility: true }
    }

    fn open_permission_settings(&self, kind: PermissionKind) {
        if kind == PermissionKind::Microphone {
            shell::open_microphone_settings();
        }
    }

    fn watch_user_input(&self, callback: Option<UserInputCallback>) -> Result<(), DesktopError> {
        let mut watcher = lock(&self.watcher);
        // Replacing a callback restarts the hooks: simple, and it is rare.
        if let Some(old) = watcher.take() {
            old.stop();
        }
        if let Some(cb) = callback {
            *watcher = Some(hooks::Watcher::start(cb)?);
        }
        Ok(())
    }

    fn release_all(&self) {
        self.shared.input.release_all();
    }
}

// ------------------------------------------------------------------ worker

/// Everything that lives on the worker thread. The COM objects in here never
/// leave it.
struct Worker {
    shared: Arc<Shared>,
    /// Created on first use and kept: creating it costs tens of ms.
    uia: Option<uia::Uia>,
    /// The live element behind each entry of `Shared::elements` (same
    /// order), for ghost mode. Replaced on every observation.
    handles: Vec<IUIAutomationElement>,
}

fn worker_main(shared: Arc<Shared>, rx: mpsc::Receiver<Job>, ready: mpsc::SyncSender<Result<(), DesktopError>>) {
    make_thread_dpi_aware();
    // SAFETY: balanced by CoUninitialize below, on this same thread.
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if hr.is_err() {
        let _ = ready.send(Err(platform("could not initialise COM", hr.message())));
        return;
    }
    let _ = ready.send(Ok(()));
    drop(ready);

    {
        let mut worker = Worker { shared, uia: None, handles: Vec::new() };
        // Blocks while idle; ends when the backend is dropped.
        for job in rx {
            match job {
                Job::Observe(opts, reply) => {
                    let _ = reply.send(worker.observe(&opts));
                }
                Job::Perform(action, reply) => {
                    let _ = reply.send(worker.perform(&action));
                }
                Job::Frontmost(reply) => {
                    let _ = reply.send(worker.frontmost());
                }
                Job::FocusedElement(reply) => {
                    let _ = reply.send(worker.focused_element());
                }
                Job::MenuShortcuts(reply) => {
                    let _ = reply.send(worker.menu_shortcuts());
                }
            }
        }
        // `worker` (COM objects) is dropped here, before COM is torn down.
    }
    // SAFETY: pairs with the successful CoInitializeEx above.
    unsafe { CoUninitialize() };
}

/// Index of the display that holds most of `hwnd` (the primary if unknown).
fn display_of(hwnd: HWND, monitors: &[MonitorDesc]) -> usize {
    if hwnd.is_invalid() {
        return 0;
    }
    match window::window_rect(hwnd) {
        Some(r) => logic::monitor_for_rect(monitors, r.left, r.top, r.right, r.bottom),
        None => 0,
    }
}

/// How an action touched the pointer, for the outcome message.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PointerNote {
    /// Real pointer mode: nothing to add.
    Real,
    Returned,
    HeldInPlace,
    LeftInPlace,
}

impl PointerNote {
    fn text(self) -> &'static str {
        match self {
            PointerNote::Real => "",
            PointerNote::Returned => " with the pointer, which was then put back where it was",
            PointerNote::HeldInPlace => " with the pointer, which stays there while the button is held",
            PointerNote::LeftInPlace => " (the pointer stays there: hovering needs the real pointer)",
        }
    }
}

fn parse_modifiers(names: &[String]) -> Result<Vec<Modifier>, DesktopError> {
    names
        .iter()
        .map(|m| {
            onthefly_types::keys::parse_modifier(m)
                .ok_or_else(|| DesktopError::InvalidInput(format!("unknown modifier \"{m}\"")))
        })
        .collect()
}

fn button_name(button: MouseButton) -> &'static str {
    match button {
        MouseButton::Left => "left",
        MouseButton::Right => "right",
        MouseButton::Middle => "middle",
    }
}

impl Worker {
    /// UI Automation, created on first use.
    fn ensure_uia(&mut self) -> Option<&uia::Uia> {
        if self.uia.is_none() {
            match uia::Uia::new() {
                Ok(u) => self.uia = Some(u),
                Err(e) => tracing::warn!("UI Automation is unavailable: {e}"),
            }
        }
        self.uia.as_ref()
    }

    fn observe(&mut self, opts: &ObserveOptions) -> Result<Observation, DesktopError> {
        let monitors = capture::monitors()?;
        let hwnd = window::frontmost_window();
        let index = match opts.display {
            Some(i) if (i as usize) < monitors.len() => i as usize,
            Some(i) => {
                return Err(DesktopError::InvalidInput(format!(
                    "there is no display {i}; displays are numbered 0 to {}",
                    monitors.len() - 1
                )));
            }
            None => display_of(hwnd, &monitors),
        };
        let transform = Transform::new(monitors[index].rect);
        let (app, window_title) = window::window_info(hwnd);

        let screenshot = if opts.screenshot { Some(capture::capture(&transform)?) } else { None };

        let mut collected = uia::Collected { elements: Vec::new(), handles: Vec::new() };
        if opts.elements && opts.max_elements > 0 {
            let surfaces = match opts.scope {
                ElementScope::Window => window::transient_surfaces(hwnd),
                ElementScope::MenuBar => Vec::new(),
                ElementScope::System => window::system_surfaces(),
            };
            if let Some(u) = self.ensure_uia() {
                collected = u.collect(opts.scope, hwnd, &surfaces, &transform, opts.max_elements);
            }
        }

        let cursor = match input::cursor_position() {
            Some((x, y)) => transform.point_to_obs(x, y),
            None => Point { x: 0.0, y: 0.0 },
        };

        // From here on, coordinates and element ids refer to this display.
        *lock(&self.shared.observed) = Some(Observed { transform, display: index as u32 });
        *lock(&self.shared.elements) = collected.elements.clone();
        self.handles = collected.handles;

        Ok(Observation {
            width: transform.obs_width,
            height: transform.obs_height,
            display: index as u32,
            displays: logic::display_infos(&monitors),
            screenshot,
            elements: collected.elements,
            app,
            window_title,
            cursor,
            address: String::new(),
            purpose: String::new(),
        })
    }

    /// The display observation space refers to: the one last observed, or,
    /// before any observation, the one a first observation would pick.
    /// Never writes shared state.
    fn observed(&self) -> Result<Observed, DesktopError> {
        if let Some(o) = *lock(&self.shared.observed) {
            return Ok(o);
        }
        let monitors = capture::monitors()?;
        let index = display_of(window::frontmost_window(), &monitors);
        Ok(Observed { transform: Transform::new(monitors[index].rect), display: index as u32 })
    }

    /// Cheap: a few window and monitor queries. Touches no shared state, so
    /// the elements and ids of the last observation stay valid.
    fn frontmost(&self) -> Result<Frontmost, DesktopError> {
        let (app, _title) = window::window_info(window::frontmost_window());
        let o = self.observed()?;
        Ok(Frontmost { app, width: o.transform.obs_width, height: o.transform.obs_height, display: o.display })
    }

    /// Reads shared state (the last observation's mapping) but never writes it.
    fn focused_element(&mut self) -> Option<UiElement> {
        let transform = self.observed().ok()?.transform;
        self.ensure_uia()?.focused(&transform)
    }

    /// Shortcuts of the foreground window: its classic menu (read as data,
    /// nothing is opened) and whatever declares an accelerator key through
    /// UI Automation. Touches no shared state.
    fn menu_shortcuts(&mut self) -> Vec<AppShortcut> {
        let deadline = Instant::now() + SHORTCUT_BUDGET;
        let hwnd = window::frontmost_window();
        let mut out: Vec<AppShortcut> = Vec::new();
        if hwnd.is_invalid() {
            return out;
        }
        menu::classic_menu_shortcuts(hwnd, deadline, MAX_SHORTCUTS, &mut out);

        let budget = deadline.saturating_duration_since(Instant::now());
        if out.len() < MAX_SHORTCUTS
            && let Some(u) = self.ensure_uia()
        {
            for raw in u.shortcuts(hwnd, budget, MAX_SHORTCUTS * 2) {
                if out.len() >= MAX_SHORTCUTS {
                    break;
                }
                let (label, in_name) = if raw.is_menu_item {
                    logic::split_menu_text(&raw.name)
                } else {
                    (raw.name.clone(), None)
                };
                let keys = logic::normalise_accelerator(&raw.accelerator)
                    .or_else(|| in_name.as_deref().and_then(logic::normalise_accelerator));
                let label = logic::clean_text(&label, 80);
                let Some(keys) = keys else { continue };
                if label.is_empty() {
                    continue;
                }
                // The classic menu walk may already have it, with its path.
                let known = out.iter().any(|s| s.keys == keys && (s.action == label || s.action.ends_with(&format!("> {label}"))));
                if !known {
                    out.push(AppShortcut { keys, action: label });
                }
            }
        }
        out
    }

    /// Resolve a target to a physical screen pixel on the observed display.
    fn resolve(&self, transform: &Transform, target: &Target) -> Result<(i32, i32), DesktopError> {
        let point = match target {
            Target::Element { element } => lock(&self.shared.elements)
                .iter()
                .find(|e| &e.id == element)
                .map(|e| e.frame.center())
                .ok_or_else(|| DesktopError::ElementNotFound(element.clone()))?,
            Target::Point { x, y } => Point { x: *x, y: *y },
        };
        transform.to_screen(point).ok_or_else(|| {
            DesktopError::InvalidInput(format!(
                "point ({:.0}, {:.0}) is outside the observed display ({} x {})",
                point.x, point.y, transform.obs_width, transform.obs_height
            ))
        })
    }

    /// The live UI Automation element, role and enabled state behind an id.
    fn handle_for(&self, id: &str) -> Option<(IUIAutomationElement, String, bool)> {
        let elements = lock(&self.shared.elements);
        let index = elements.iter().position(|e| e.id == id)?;
        let element = &elements[index];
        Some((self.handles.get(index)?.clone(), element.role.clone(), element.enabled))
    }

    fn perform(&mut self, action: &Action) -> Result<ActionOutcome, DesktopError> {
        let result = self.perform_inner(action);
        // Whatever happened, never leave a key or button down after an
        // action, except the ones MouseDown / KeyDown asked to keep.
        self.shared.input.release_transient();
        result.map(|message| ActionOutcome { message })
    }

    /// Run an action that moves the pointer. In ghost mode the user's
    /// pointer is put back afterwards, unless a button is still held (then
    /// it is put back when that button is released) or `hover` is set.
    fn with_pointer(
        &self,
        inject: &input::Injector<'_>,
        hover: bool,
        act: impl FnOnce() -> Result<(), DesktopError>,
    ) -> Result<PointerNote, DesktopError> {
        if !self.shared.ghost.load(Ordering::SeqCst) {
            act()?;
            return Ok(PointerNote::Real);
        }
        let before = input::cursor_position();
        let result = act();
        if matches!(result, Err(DesktopError::Stopped)) {
            // The user has taken over; their pointer is theirs.
            return Err(DesktopError::Stopped);
        }
        if inject.any_button_held() {
            if let Some(home) = before {
                inject.remember_home(home);
            }
            result?;
            return Ok(PointerNote::HeldInPlace);
        }
        if hover {
            result?;
            return Ok(PointerNote::LeftInPlace);
        }
        // Our own tagged move, so the input hooks do not take it for the user.
        if let Some((x, y)) = inject.take_home().or(before) {
            let _ = inject.pause(GHOST_SETTLE).and_then(|()| inject.move_to(x, y));
        }
        result?;
        Ok(PointerNote::Returned)
    }

    fn perform_inner(&mut self, action: &Action) -> Result<String, DesktopError> {
        let inject = self.shared.input.injector();
        match action {
            Action::Click { target, button, count, modifiers, hold_ms } => {
                if !(1..=3).contains(count) {
                    return Err(DesktopError::InvalidInput(format!("click count must be 1, 2 or 3, not {count}")));
                }
                let mods = parse_modifiers(modifiers)?;
                let transform = self.observed()?.transform;
                let (x, y) = self.resolve(&transform, target)?;

                // Ghost mode: a plain left click on a known control is done
                // through UI Automation, without the pointer.
                let plain = *button == MouseButton::Left && *count == 1 && mods.is_empty() && *hold_ms == 0;
                if plain
                    && self.shared.ghost.load(Ordering::SeqCst)
                    && let Target::Element { element } = target
                    && let Some((handle, role, true)) = self.handle_for(element)
                    && let Some(u) = self.uia.as_ref()
                    && let uia::Pressed::Done(how) = u.press(&handle, &role)
                {
                    return Ok(format!(
                        "{} through accessibility ({how}); the pointer did not move",
                        action.summary()
                    ));
                }

                let note = self.with_pointer(&inject, false, || inject.click(x, y, *button, *count, &mods, *hold_ms))?;
                Ok(format!("{}{}", action.summary(), note.text()))
            }
            Action::Move { target } => {
                let transform = self.observed()?.transform;
                let (x, y) = self.resolve(&transform, target)?;
                let note = self.with_pointer(&inject, true, || inject.move_to(x, y))?;
                Ok(format!("{}{}", action.summary(), note.text()))
            }
            Action::Drag { from, to, via, button, modifiers } => {
                let mods = parse_modifiers(modifiers)?;
                let transform = self.observed()?.transform;
                let mut points = Vec::with_capacity(via.len() + 2);
                points.push(self.resolve(&transform, from)?);
                for waypoint in via {
                    points.push(self.resolve(&transform, waypoint)?);
                }
                points.push(self.resolve(&transform, to)?);
                let note = self.with_pointer(&inject, false, || inject.drag(&points, *button, &mods))?;
                Ok(format!("{}{}", action.summary(), note.text()))
            }
            Action::Scroll { at, dx, dy, modifiers } => {
                let mods = parse_modifiers(modifiers)?;
                let note = match at {
                    Some(target) => {
                        let transform = self.observed()?.transform;
                        let at = self.resolve(&transform, target)?;
                        self.with_pointer(&inject, false, || inject.scroll(Some(at), *dx, *dy, &mods))?
                    }
                    // Scrolls wherever the pointer already is.
                    None => {
                        inject.scroll(None, *dx, *dy, &mods)?;
                        PointerNote::Real
                    }
                };
                Ok(format!("{}{}", action.summary(), note.text()))
            }
            Action::MouseDown { target, button } => {
                let transform = self.observed()?.transform;
                let (x, y) = self.resolve(&transform, target)?;
                let note = self.with_pointer(&inject, false, || inject.mouse_down(x, y, *button))?;
                Ok(format!("{}{}", action.summary(), note.text()))
            }
            Action::MouseUp { target, button } => {
                let to = match target {
                    Some(target) => {
                        let transform = self.observed()?.transform;
                        Some(self.resolve(&transform, target)?)
                    }
                    None => None,
                };
                let mut was_held = false;
                let note = self.with_pointer(&inject, false, || {
                    was_held = inject.mouse_up(to, *button)?;
                    Ok(())
                })?;
                if was_held {
                    Ok(format!("Released the {} mouse button{}", button_name(*button), note.text()))
                } else {
                    Ok(format!("The {} mouse button was not being held", button_name(*button)))
                }
            }
            Action::KeyDown { key } => {
                let code = logic::parse_hold_key(key).map_err(DesktopError::InvalidInput)?;
                inject.key_hold(code)?;
                Ok(format!("Holding {key}"))
            }
            Action::KeyUp { key } => {
                let code = logic::parse_hold_key(key).map_err(DesktopError::InvalidInput)?;
                if inject.key_release(code)? {
                    Ok(format!("Released {key}"))
                } else {
                    Ok(format!("{key} was not being held"))
                }
            }
            Action::TypeText { text } => {
                let typed = inject.type_text(text)?;
                Ok(format!("Typed {typed} characters"))
            }
            Action::Key { combo } => {
                let parsed = onthefly_types::keys::parse_combo(combo).map_err(DesktopError::InvalidInput)?;
                inject.key_combo(&parsed)?;
                Ok(format!("Pressed {combo}"))
            }
            Action::OpenApp { name } => {
                let name = logic::validate_app_name(name).map_err(DesktopError::InvalidInput)?;
                shell::open_app(name)
            }
            Action::OpenUrl { url } => {
                logic::validate_http_url(url).map_err(DesktopError::InvalidInput)?;
                shell::open_url(url)?;
                Ok(format!("Opened {url}"))
            }
            // Handled before the job is queued; kept for completeness.
            Action::Wait { ms } => {
                let ms = (*ms).min(MAX_WAIT_MS);
                inject.pause(Duration::from_millis(ms))?;
                Ok(format!("Waited {ms} ms"))
            }
        }
    }
}
