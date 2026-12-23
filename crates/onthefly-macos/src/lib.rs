//! macOS implementation of [`onthefly_types::Backend`]: raw, unguarded screen
//! capture, accessibility and input. Only `onthefly-control` may call it.
//!
//! Resource behaviour: nothing runs unless asked. `observe` captures once and
//! frees the image before returning; the input watcher is a thread that
//! exists only while a callback is installed and sleeps between events.
#![cfg(target_os = "macos")]

mod ax;
mod capture;
mod displays;
mod ffi;
mod geometry;
mod input;
mod keymap;
mod layout;
mod mainthread;
mod roles;
mod shortcuts;
mod wake;
mod watch;

use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use onthefly_types::keys::{parse_combo, parse_modifier};
use onthefly_types::{
    Action, ActionOutcome, AppShortcut, Backend, DesktopError, DisplayInfo, Frontmost, MouseButton, Observation,
    ObserveOptions, PermissionKind, Permissions, Point, PointerMode, Rect, Screenshot, Target, UiElement,
    UserInputCallback,
};

use crate::displays::Display;
use crate::ffi::Cf;
use crate::geometry::{Mapping, contains, drag_path, rect_holding};
use crate::input::{HeldKey, Input};
use crate::keymap::Mapped;

pub use crate::input::SYNTHETIC_EVENT_TAG;

const JPEG_QUALITY: f64 = 0.75;
/// Wall-clock budget for walking the accessibility tree.
const ELEMENT_BUDGET: Duration = Duration::from_millis(300);
const MAX_WAIT_MS: u64 = 60_000;
const MAX_HOLD_MS: u32 = 10_000;

#[derive(Default)]
struct LastObservation {
    /// The display that observation space refers to.
    display: Option<Display>,
    elements: Vec<UiElement>,
    /// Parallel to `elements`: the live accessibility object and its frame
    /// in global points, for pressing it in ghost-pointer mode.
    handles: Vec<Option<(Cf, Rect)>>,
}

/// Where the user's own pointer was before ghost mode borrowed it.
#[derive(Default)]
struct Borrowed {
    origin: Option<(f64, f64)>,
    /// Where we left the real pointer when it could not be returned yet.
    parked: Option<(f64, f64)>,
}

struct Inner {
    pid: i32,
    input: Input,
    last: Mutex<LastObservation>,
    /// One action at a time.
    acting: Mutex<()>,
    watcher: Mutex<Option<watch::Watcher>>,
    ghost: AtomicBool,
    borrowed: Mutex<Borrowed>,
}

/// The macOS backend. Cheap to create; holds no OS resources until used.
pub struct MacBackend {
    inner: Arc<Inner>,
}

impl MacBackend {
    pub fn new() -> Result<Self, DesktopError> {
        Ok(Self {
            inner: Arc::new(Inner {
                pid: std::process::id() as i32,
                input: Input::new(),
                last: Mutex::new(LastObservation::default()),
                acting: Mutex::new(()),
                watcher: Mutex::new(None),
                ghost: AtomicBool::new(false),
                borrowed: Mutex::new(Borrowed::default()),
            }),
        })
    }
}

/// The keyboard input source in effect, for diagnostics and settings UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputSource {
    /// Selected source, e.g. "com.apple.keylayout.ABC" or
    /// "com.apple.inputmethod.VietnameseIM.VietnameseTelex".
    pub id: String,
    /// The keyboard layout underneath it, which key chords are mapped through.
    pub layout: String,
    /// True when an input method is composing on top of the layout.
    pub input_method: bool,
    /// Characters the layout can produce with at most Shift.
    pub mapped_characters: usize,
}

impl MacBackend {
    /// `None` when the main thread is not running an event loop (it is asked
    /// to read this, because macOS only allows that there). Blocks for at
    /// most 150 ms; do not call it from the main thread's own callbacks in a
    /// loop.
    pub fn input_source(&self) -> Option<InputSource> {
        layout::current().map(|s| InputSource {
            id: s.source_id,
            layout: s.layout_id,
            input_method: !s.plain_layout,
            mapped_characters: s.keys.len(),
        })
    }
}

fn current_permissions() -> Permissions {
    Permissions {
        screen_recording: unsafe { ffi::CGPreflightScreenCaptureAccess() },
        accessibility: ax::is_trusted(),
    }
}

fn primary_display() -> Display {
    displays::list()[0]
}

fn pause(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

fn invalid(msg: impl Into<String>) -> DesktopError {
    DesktopError::InvalidInput(msg.into())
}

/// Run `/usr/bin/open` with literal arguments (never through a shell).
fn run_open(args: &[&str]) -> Result<(), DesktopError> {
    let out = Command::new("/usr/bin/open")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| DesktopError::Platform(format!("could not run open: {e}")))?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(DesktopError::Platform(err.trim().chars().take(300).collect()))
    }
}

fn validate_app_name(name: &str) -> Result<&str, DesktopError> {
    let name = name.trim();
    if name.is_empty() || name.len() > 200 {
        return Err(invalid("application name is empty or too long"));
    }
    if name.starts_with('-') || name.contains('/') || name.chars().any(char::is_control) {
        return Err(invalid("application name must be a plain name such as \"Safari\", not a path or option"));
    }
    Ok(name)
}

fn validate_url(url: &str) -> Result<&str, DesktopError> {
    let url = url.trim();
    let lower = url.to_ascii_lowercase();
    let rest = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://"));
    match rest {
        Some(rest) if !rest.is_empty() && !rest.starts_with('/') => {}
        _ => return Err(invalid("only http:// and https:// URLs can be opened")),
    }
    if url.len() > 4096 || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(invalid("URL contains whitespace or control characters, or is too long"));
    }
    Ok(url)
}

impl Inner {
    fn lock_last(&self) -> std::sync::MutexGuard<'_, LastObservation> {
        self.last.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn observe_blocking(&self, opts: &ObserveOptions) -> Result<Observation, DesktopError> {
        let perms = current_permissions();
        if opts.screenshot && !perms.screen_recording {
            return Err(DesktopError::PermissionMissing(PermissionKind::ScreenRecording));
        }
        if opts.elements && !perms.accessibility {
            return Err(DesktopError::PermissionMissing(PermissionKind::Accessibility));
        }
        let all = displays::list();
        let target = if perms.accessibility { ax::target_app(self.pid) } else { None };
        // No window titles without Accessibility; the app name and the
        // window's position are free.
        let front = ax::front_window(self.pid, target.as_ref().map(|t| t.pid));
        let display = match opts.display {
            Some(index) => *all.get(index as usize).ok_or_else(|| {
                invalid(format!("there is no display {index}; displays are numbered 0 to {}", all.len() - 1))
            })?,
            None => {
                let bounds: Vec<Rect> = all.iter().map(|d| d.bounds).collect();
                let holding = front.as_ref().and_then(|f| f.bounds).and_then(|w| rect_holding(&bounds, &w));
                all[holding.unwrap_or(0)]
            }
        };
        let mapping = display.mapping;

        // The capture runs on ScreenCaptureKit's queues while we walk the
        // accessibility tree here.
        let pending = if opts.screenshot {
            Some(capture::start(display.id, mapping.obs_w, mapping.obs_h, self.pid)?)
        } else {
            None
        };

        // Browsers and Electron apps expose their pages only when asked.
        let wake = match &target {
            Some(target) if opts.elements => Some(wake::ensure(target)),
            _ => None,
        };
        let walk_started = std::time::Instant::now();
        let snap = if perms.accessibility {
            ax::snapshot(target.as_ref(), self.pid, opts.scope, opts.elements, opts.max_elements, ELEMENT_BUDGET)
        } else {
            ax::Snapshot::default()
        };
        if opts.elements {
            // Numbers only: nothing here says what is on the screen.
            let walk_ms = walk_started.elapsed().as_millis();
            onthefly_types::diag::note(|| {
                format!(
                    "look: {} nodes visited, {} unanswered, {} controls, {} ms, cut short by {}, full screen {}, {} windows, {} web pages with {} children, page switch {}",
                    snap.visited,
                    snap.unanswered,
                    snap.elements.len(),
                    walk_ms,
                    if snap.cut.is_empty() { "nothing" } else { snap.cut },
                    snap.fullscreen.map_or("unknown", |f| if f { "yes" } else { "no" }),
                    snap.windows,
                    snap.web_areas,
                    snap.web_children,
                    wake.map_or_else(|| "not tried".to_string(), wake::Wake::label),
                )
            });
        }
        let app = match (&target, &front) {
            (Some(t), _) => t.name.clone(),
            (None, Some(f)) => f.app.clone(),
            _ => String::new(),
        };

        let screenshot = match pending {
            Some(pending) => {
                let jpeg = pending.finish(JPEG_QUALITY)?;
                Some(Screenshot {
                    mime: "image/jpeg".into(),
                    data_base64: jpeg.base64,
                    width: jpeg.width,
                    height: jpeg.height,
                })
            }
            None => None,
        };

        let mut elements = Vec::with_capacity(snap.elements.len());
        let mut handles = Vec::with_capacity(snap.elements.len());
        for raw in snap.elements {
            // Elements on other displays are left out.
            let Some(frame) = mapping.rect_to_obs(raw.frame) else { continue };
            elements.push(UiElement {
                id: format!("e{}", elements.len() + 1),
                role: raw.role.to_string(),
                label: raw.label,
                // Belt and braces: a secure field never carries a value.
                value: if raw.role == "securetextfield" { None } else { raw.value },
                frame,
                enabled: raw.enabled,
                focused: raw.focused,
            });
            handles.push(raw.handle.map(|h| (h, raw.frame)));
        }

        let (cx, cy) = Input::cursor();
        let observation = Observation {
            width: mapping.obs_w,
            height: mapping.obs_h,
            display: display.index,
            displays: all.iter().map(displays::info).collect(),
            screenshot,
            elements,
            app,
            window_title: snap.window_title,
            cursor: mapping.to_obs(cx, cy),
            address: snap.address,
            purpose: String::new(),
        };
        let mut last = self.lock_last();
        last.display = Some(display);
        last.elements = observation.elements.clone();
        last.handles = handles;
        Ok(observation)
    }

    /// The display observation space refers to: the last observed one, or
    /// the primary display before any observation.
    fn display(&self) -> Display {
        self.lock_last().display.unwrap_or_else(primary_display)
    }

    fn mapping(&self) -> Mapping {
        self.display().mapping
    }

    /// Same app name `observe` would report. Reads only; stores nothing.
    fn frontmost_blocking(&self) -> Frontmost {
        let app = if ax::is_trusted() {
            ax::target_app(self.pid).map(|t| t.name).unwrap_or_default()
        } else {
            ax::front_window(self.pid, None).map(|f| f.app).unwrap_or_default()
        };
        let display = self.display();
        Frontmost { app, width: display.mapping.obs_w, height: display.mapping.obs_h, display: display.index }
    }

    /// Keyboard-focused control, straight from the OS. Stores nothing.
    fn focused_blocking(&self) -> Option<UiElement> {
        if !ax::is_trusted() {
            return None;
        }
        let raw = ax::focused_element(&ax::target_app(self.pid)?)?;
        let frame = self.mapping().rect_to_obs(raw.frame).unwrap_or(Rect { x: 0.0, y: 0.0, width: 0.0, height: 0.0 });
        Some(UiElement {
            id: "focused".into(),
            role: raw.role.to_string(),
            label: raw.label,
            value: if raw.role == "securetextfield" { None } else { raw.value },
            frame,
            enabled: raw.enabled,
            focused: true,
        })
    }

    /// Title of the frontmost app's focused window: one attribute read, no
    /// tree walk. Stores nothing.
    fn title_blocking(&self) -> String {
        if !ax::is_trusted() {
            return String::new();
        }
        let target = ax::target_app(self.pid);
        ax::snapshot(target.as_ref(), self.pid, onthefly_types::ElementScope::Window, false, 0, Duration::ZERO).window_title
    }

    /// Shortcuts from the frontmost app's menu bar. Stores nothing.
    fn shortcuts_blocking(&self) -> Vec<AppShortcut> {
        if !ax::is_trusted() {
            return Vec::new();
        }
        let Some(target) = ax::target_app(self.pid) else { return Vec::new() };
        ax::menu_shortcuts(&target).into_iter().map(|(keys, action)| AppShortcut { keys, action }).collect()
    }

    /// Resolve a target to global display points.
    fn resolve(&self, target: &Target) -> Result<(f64, f64), DesktopError> {
        let mapping = self.mapping();
        let point = match target {
            Target::Point { x, y } => Point { x: *x, y: *y },
            Target::Element { element } => {
                let last = self.lock_last();
                last.elements
                    .iter()
                    .find(|e| e.id == *element)
                    .map(|e| e.frame.center())
                    .ok_or_else(|| DesktopError::ElementNotFound(element.clone()))?
            }
        };
        mapping.to_global(point).ok_or_else(|| {
            invalid(format!(
                "point ({:.0}, {:.0}) is outside the {}x{} screenshot",
                point.x, point.y, mapping.obs_w, mapping.obs_h
            ))
        })
    }

    fn ghost(&self) -> bool {
        self.ghost.load(Ordering::SeqCst)
    }

    /// Ghost mode: press the control under `target` through accessibility
    /// instead of clicking it. `None` means "not possible, click instead".
    fn press_through_accessibility(&self, target: &Target) -> Option<String> {
        let (handle, frame, role, label) = {
            let last = self.lock_last();
            let index = match target {
                Target::Element { element } => last.elements.iter().position(|e| e.id == *element)?,
                Target::Point { x, y } => {
                    let p = Point { x: *x, y: *y };
                    // The smallest element under the point is the most specific.
                    (0..last.elements.len()).filter(|i| contains(&last.elements[*i].frame, p)).min_by(|a, b| {
                        let area = |i: &usize| last.elements[*i].frame.width * last.elements[*i].frame.height;
                        area(a).total_cmp(&area(b))
                    })?
                }
            };
            let el = &last.elements[index];
            if !roles::press_equals_click(&el.role) {
                return None;
            }
            let (handle, frame) = last.handles.get(index)?.clone()?;
            (handle, frame, el.role.clone(), el.label.clone())
        };
        let label: String = label.chars().take(60).collect();
        match ax::press(&handle, &frame) {
            ax::Press::Done => Some(format!("Pressed {role} \"{label}\" via accessibility (pointer not moved)")),
            ax::Press::Unconfirmed => Some(format!(
                "Pressed {role} \"{label}\" via accessibility (pointer not moved); the app did not confirm in time, \
                 which is normal when a menu or dialog opens. Observe before acting again."
            )),
            ax::Press::NotPerformed => None,
        }
    }

    /// Run a pointer action. In ghost mode the user's pointer position is
    /// remembered first and put back afterwards, unless `keep` (the action
    /// needs the pointer to stay: a hover, or a button left down) or a
    /// button is still held. Returns the action's result and whether the
    /// pointer was put back.
    fn with_pointer<T>(
        &self,
        keep: bool,
        settle_ms: u64,
        action: impl FnOnce() -> Result<T, DesktopError>,
    ) -> Result<(T, bool), DesktopError> {
        if !self.ghost() {
            return action().map(|r| (r, false));
        }
        {
            let mut b = self.borrowed.lock().unwrap_or_else(|e| e.into_inner());
            let now = Input::cursor();
            // If the pointer is no longer where we parked it, the user has
            // moved it: that is the place to return to.
            let still_parked =
                b.parked.is_some_and(|p| (p.0 - now.0).abs() <= 3.0 && (p.1 - now.1).abs() <= 3.0);
            if b.origin.is_none() || !still_parked {
                b.origin = Some(now);
            }
        }
        let result = action();
        let mut b = self.borrowed.lock().unwrap_or_else(|e| e.into_inner());
        let value = match result {
            Ok(value) => value,
            Err(e) => {
                // Stopped: the user has the pointer now. Leave it alone.
                *b = Borrowed::default();
                return Err(e);
            }
        };
        if keep || self.input.buttons_held() {
            b.parked = Some(self.input.last_position());
            return Ok((value, false));
        }
        let origin = b.origin.take();
        b.parked = None;
        drop(b);
        match origin {
            Some(origin) => {
                // Let the target application take the events in first.
                pause(settle_ms);
                self.input.restore_pointer(origin);
                Ok((value, true))
            }
            None => Ok((value, false)),
        }
    }

    fn held_key(&self, key: &str) -> Result<HeldKey, DesktopError> {
        if let Some(m) = parse_modifier(key) {
            return Ok(HeldKey::Modifier(m));
        }
        let combo = parse_combo(key).map_err(invalid)?;
        if !combo.modifiers.is_empty() {
            return Err(invalid("hold one key at a time: press each modifier with its own key_down"));
        }
        let layout = layout::current();
        match keymap::map_combo(&combo, layout.as_ref().map(|l| &*l.keys)).map_err(invalid)? {
            Mapped::Stroke { code, flags } => Ok(HeldKey::Key { code, flags }),
            Mapped::Unicode(c) => Err(invalid(format!("\"{c}\" has no key on this keyboard to hold down"))),
        }
    }

    fn type_text(&self, text: &str) -> Result<String, DesktopError> {
        let steps = keymap::type_steps(text);
        let count = text.chars().count();
        // An input method (Telex, VNI, Pinyin...) would compose our literal
        // text again ("as" -> "á"), so step down to the plain layout while
        // typing and put the user's input source back afterwards.
        let state = layout::current();
        let composing = state.as_ref().is_some_and(|s| !s.plain_layout);
        let guard = composing.then(layout::suspend_input_method);
        let switched = guard.as_ref().is_some_and(|g| g.switched());
        if switched {
            pause(80);
        }
        let result = self.input.type_steps(&steps);
        if switched {
            // The application handles our key events a little later.
            pause(150);
        }
        drop(guard);
        result?;
        Ok(match (composing, switched) {
            (true, true) => format!("Typed {count} characters (input method suspended while typing)"),
            (true, false) => format!(
                "Typed {count} characters; the input method {} is active and may have changed them. Observe to check.",
                state.map(|s| s.source_id).unwrap_or_default()
            ),
            _ => format!("Typed {count} characters"),
        })
    }

    fn perform_blocking(&self, action: &Action) -> Result<ActionOutcome, DesktopError> {
        wake::touch();
        let done = |message: String| Ok(ActionOutcome { message });
        match action {
            Action::OpenApp { name } => {
                let name = validate_app_name(name)?;
                run_open(&["-a", name])?;
                return done(format!("Opened {name}"));
            }
            Action::OpenUrl { url } => {
                let url = validate_url(url)?;
                run_open(&[url])?;
                return done(format!("Opened {url}"));
            }
            Action::Wait { ms } => {
                pause((*ms).min(MAX_WAIT_MS));
                return done(format!("Waited {} ms", (*ms).min(MAX_WAIT_MS)));
            }
            _ => {}
        }

        // Everything below posts input events, which macOS drops silently
        // without Accessibility permission.
        if !ax::is_trusted() {
            return Err(DesktopError::PermissionMissing(PermissionKind::Accessibility));
        }
        let _one_at_a_time = self.acting.lock().unwrap_or_else(|e| e.into_inner());
        let returned = |restored: bool| if restored { "; pointer returned" } else { "" };
        match action {
            Action::Click { target, button, count, modifiers, hold_ms } => {
                if !(1..=3).contains(count) {
                    return Err(invalid("click count must be 1, 2 or 3"));
                }
                if *hold_ms > MAX_HOLD_MS {
                    return Err(invalid(format!("hold_ms can be at most {MAX_HOLD_MS}")));
                }
                let flags = keymap::parse_modifier_flags(modifiers).map_err(invalid)?;
                let at = self.resolve(target)?;
                let plain = *button == MouseButton::Left
                    && *count == 1
                    && flags == 0
                    && *hold_ms == 0
                    && self.input.held_modifiers() == 0
                    && !self.input.buttons_held();
                if plain
                    && self.ghost()
                    && let Some(message) = self.press_through_accessibility(target)
                {
                    return done(message);
                }
                let ((), restored) =
                    self.with_pointer(false, 40, || self.input.click(at, *button, *count, flags, *hold_ms as u64))?;
                let what = match (button, count) {
                    (MouseButton::Right, _) => "Right-clicked",
                    (MouseButton::Middle, _) => "Middle-clicked",
                    (_, 2) => "Double-clicked",
                    (_, 3) => "Triple-clicked",
                    _ if *hold_ms > 0 => "Long-pressed",
                    _ => "Clicked",
                };
                done(format!("{what} at {} with the mouse{}", describe_target(target), returned(restored)))
            }
            Action::Move { target } => {
                let at = self.resolve(target)?;
                // A hover only works while the pointer stays there, so ghost
                // mode returns it after the next pointer action instead.
                self.with_pointer(true, 0, || {
                    self.input.move_to(at);
                    Ok(())
                })?;
                done(format!("Moved pointer to {}", describe_target(target)))
            }
            Action::Drag { from, to, via, button, modifiers } => {
                let flags = keymap::parse_modifier_flags(modifiers).map_err(invalid)?;
                let mut points = vec![self.resolve(from)?];
                for target in via {
                    points.push(self.resolve(target)?);
                }
                points.push(self.resolve(to)?);
                let path = drag_path(&points);
                let ((), restored) =
                    self.with_pointer(false, 60, || self.input.drag(points[0], &path, *button, flags))?;
                done(format!(
                    "Dragged {} to {} with the mouse{}",
                    describe_target(from),
                    describe_target(to),
                    returned(restored)
                ))
            }
            Action::Scroll { at, dx, dy, modifiers } => {
                let flags = keymap::parse_modifier_flags(modifiers).map_err(invalid)?;
                let at = at.as_ref().map(|t| self.resolve(t)).transpose()?;
                // Wheel events go to whatever is under the pointer when they
                // arrive, so wait before taking the pointer away again.
                let ((), restored) = match at {
                    Some(_) => self.with_pointer(false, 80, || self.input.scroll(at, *dx, *dy, flags))?,
                    None => (self.input.scroll(None, *dx, *dy, flags)?, false),
                };
                done(format!("Scrolled ({dx}, {dy}){}", returned(restored)))
            }
            Action::MouseDown { target, button } => {
                let at = self.resolve(target)?;
                self.with_pointer(true, 0, || self.input.mouse_down(at, *button))?;
                done(format!("Mouse button down at {}", describe_target(target)))
            }
            Action::MouseUp { target, button } => {
                let path = match target {
                    Some(t) => drag_path(&[self.input.last_position(), self.resolve(t)?]),
                    None => Vec::new(),
                };
                let (was_down, restored) = self.with_pointer(false, 40, || self.input.mouse_up(&path, *button))?;
                done(if was_down {
                    format!("Mouse button released{}", returned(restored))
                } else {
                    "That mouse button was not held down".to_string()
                })
            }
            Action::KeyDown { key } => {
                self.input.key_down(self.held_key(key)?);
                done(format!("Holding {key}"))
            }
            Action::KeyUp { key } => {
                let was_down = self.input.key_up(self.held_key(key)?);
                done(if was_down { format!("Released {key}") } else { format!("{key} was not held down") })
            }
            Action::TypeText { text } => done(self.type_text(text)?),
            Action::Key { combo } => {
                let parsed = parse_combo(combo).map_err(invalid)?;
                let layout = layout::current();
                let mapped = keymap::map_combo(&parsed, layout.as_ref().map(|l| &*l.keys)).map_err(invalid)?;
                self.input.press(mapped)?;
                done(format!("Pressed {combo}"))
            }
            Action::OpenApp { .. } | Action::OpenUrl { .. } | Action::Wait { .. } => unreachable!(),
        }
    }
}

fn describe_target(target: &Target) -> String {
    match target {
        Target::Element { element } => format!("element {element}"),
        Target::Point { x, y } => format!("({x:.0}, {y:.0})"),
    }
}

fn join_error(e: tokio::task::JoinError) -> DesktopError {
    DesktopError::Platform(format!("backend task failed: {e}"))
}

#[async_trait]
impl Backend for MacBackend {
    async fn observe(&self, opts: &ObserveOptions) -> Result<Observation, DesktopError> {
        let inner = self.inner.clone();
        let opts = opts.clone();
        tokio::task::spawn_blocking(move || objc2::rc::autoreleasepool(|_| inner.observe_blocking(&opts)))
            .await
            .map_err(join_error)?
    }

    async fn perform(&self, action: &Action) -> Result<ActionOutcome, DesktopError> {
        if let Action::Wait { ms } = action {
            let ms = (*ms).min(MAX_WAIT_MS);
            tokio::time::sleep(Duration::from_millis(ms)).await;
            return Ok(ActionOutcome { message: format!("Waited {ms} ms") });
        }
        let inner = self.inner.clone();
        let action = action.clone();
        tokio::task::spawn_blocking(move || inner.perform_blocking(&action)).await.map_err(join_error)?
    }

    async fn frontmost(&self) -> Result<Frontmost, DesktopError> {
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || inner.frontmost_blocking()).await.map_err(join_error)
    }

    async fn menu_shortcuts(&self) -> Vec<AppShortcut> {
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || inner.shortcuts_blocking()).await.unwrap_or_default()
    }

    async fn front_window_title(&self) -> String {
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || inner.title_blocking()).await.unwrap_or_default()
    }

    fn set_pointer_mode(&self, mode: PointerMode) {
        self.inner.ghost.store(mode == PointerMode::Ghost, Ordering::SeqCst);
        *self.inner.borrowed.lock().unwrap_or_else(|e| e.into_inner()) = Borrowed::default();
    }

    fn displays(&self) -> Vec<DisplayInfo> {
        displays::list().iter().map(displays::info).collect()
    }

    async fn focused_element(&self) -> Option<UiElement> {
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || inner.focused_blocking()).await.ok().flatten()
    }

    fn element(&self, id: &str) -> Option<UiElement> {
        self.inner.lock_last().elements.iter().find(|e| e.id == id).cloned()
    }

    fn element_at(&self, point: Point) -> Option<UiElement> {
        let last = self.inner.lock_last();
        // The smallest element under the point is the most specific one.
        last.elements
            .iter()
            .filter(|e| contains(&e.frame, point))
            .min_by(|a, b| (a.frame.width * a.frame.height).total_cmp(&(b.frame.width * b.frame.height)))
            .cloned()
    }

    fn permissions(&self) -> Permissions {
        current_permissions()
    }

    fn open_permission_settings(&self, kind: PermissionKind) {
        let pane = match kind {
            PermissionKind::ScreenRecording => "Privacy_ScreenCapture",
            PermissionKind::Accessibility => "Privacy_Accessibility",
            PermissionKind::Microphone => "Privacy_Microphone",
        };
        let url = format!("x-apple.systempreferences:com.apple.preference.security?{pane}");
        // Off the caller's thread: `open` takes a few tens of milliseconds.
        let _ = std::thread::Builder::new().name("onthefly-open-settings".into()).spawn(move || {
            let _ = run_open(&[&url]);
        });
    }

    fn watch_user_input(&self, callback: Option<UserInputCallback>) -> Result<(), DesktopError> {
        let mut slot = self.inner.watcher.lock().unwrap_or_else(|e| e.into_inner());
        // Tear the old tap down first (joins its thread).
        *slot = None;
        if let Some(callback) = callback {
            *slot = Some(watch::Watcher::start(callback)?);
        }
        Ok(())
    }

    fn release_all(&self) {
        self.inner.input.release_all();
        // The user has the pointer now: never move it back under them. A
        // poisoned or busy lock just means the action in flight clears it.
        if let Ok(mut borrowed) = self.inner.borrowed.try_lock() {
            *borrowed = Borrowed::default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_must_be_http() {
        assert!(validate_url("https://example.com/a?b=c").is_ok());
        assert!(validate_url("HTTP://example.com").is_ok());
        for bad in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "x-apple.systempreferences:foo",
            "example.com",
            "https://",
            "https:///x",
            "-a Terminal",
            "https://a b.com",
            "https://a.com/\nx",
            "",
        ] {
            assert!(matches!(validate_url(bad), Err(DesktopError::InvalidInput(_))), "{bad}");
        }
    }

    #[test]
    fn app_names_are_plain_names() {
        assert_eq!(validate_app_name(" Visual Studio Code ").unwrap(), "Visual Studio Code");
        for bad in ["", "-n", "--args", "/Applications/Evil.app", "../x", "a\nb"] {
            assert!(matches!(validate_app_name(bad), Err(DesktopError::InvalidInput(_))), "{bad}");
        }
    }

    #[test]
    fn element_lookup_and_hit_test() {
        let backend = MacBackend::new().unwrap();
        let el = |id: &str, x: f64, y: f64, w: f64, h: f64| UiElement {
            id: id.into(),
            role: "button".into(),
            label: id.into(),
            value: None,
            frame: Rect { x, y, width: w, height: h },
            enabled: true,
            focused: false,
        };
        backend.inner.lock_last().elements =
            vec![el("e1", 0.0, 0.0, 500.0, 500.0), el("e2", 100.0, 100.0, 50.0, 20.0)];
        assert_eq!(backend.element("e2").unwrap().label, "e2");
        assert!(backend.element("e9").is_none());
        assert_eq!(backend.element_at(Point { x: 110.0, y: 110.0 }).unwrap().id, "e2");
        assert_eq!(backend.element_at(Point { x: 10.0, y: 10.0 }).unwrap().id, "e1");
        assert!(backend.element_at(Point { x: 900.0, y: 10.0 }).is_none());
        assert!(matches!(
            backend.inner.resolve(&Target::Element { element: "e9".into() }),
            Err(DesktopError::ElementNotFound(_))
        ));
    }
}
