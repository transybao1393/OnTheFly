//! UI Automation: the element list, the focused control, menu shortcuts and
//! pressing controls without the pointer (ghost pointer mode).
//!
//! Every call into another application's UI tree is a cross-process round
//! trip, so walks are bounded three ways (element count, depth, wall-clock
//! budget) and use a cache request: one `FindAllBuildCache` per visited
//! container returns all of its children with the properties we need.
//!
//! Must only be used on the thread that created it (the worker thread).

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use onthefly_types::{ElementScope, Rect, UiElement};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_BSTR, VT_I4};
use windows::Win32::UI::Accessibility::{
    AutomationElementMode_Full, AutomationElementMode_None, CUIAutomation, CUIAutomation8,
    ExpandCollapseState_Expanded, ExpandCollapseState_LeafNode, IUIAutomation, IUIAutomation2,
    IUIAutomationCacheRequest, IUIAutomationCondition, IUIAutomationElement, IUIAutomationExpandCollapsePattern,
    IUIAutomationInvokePattern, IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern, TreeScope_Children,
    TreeScope_Descendants, UIA_AcceleratorKeyPropertyId, UIA_BoundingRectanglePropertyId,
    UIA_ControlTypePropertyId, UIA_E_TIMEOUT, UIA_ExpandCollapsePatternId, UIA_HasKeyboardFocusPropertyId,
    UIA_InvokePatternId, UIA_IsEnabledPropertyId, UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId,
    UIA_NamePropertyId, UIA_SelectionItemIsSelectedPropertyId, UIA_SelectionItemPatternId, UIA_TogglePatternId,
    UIA_ToggleToggleStatePropertyId, UIA_ValueValuePropertyId,
};
use windows::core::{BSTR, HRESULT, Interface};

use super::window::Surface;
use crate::logic::{self, Candidate, GhostPattern, SurfaceKind, Transform, control_type};

/// Wall-clock budget for one element walk. A single slow call can overshoot
/// it; the transaction timeout below bounds how far.
const BUDGET: Duration = Duration::from_millis(300);
/// Share of the budget that transient surfaces (menus, pop-ups) may use
/// before the main window gets its turn.
const SURFACE_BUDGET: Duration = Duration::from_millis(150);
/// Containers nested deeper than this are not opened.
const MAX_DEPTH: u32 = 24;
/// In the menu-bar scope: how deep to look for a menu bar or title bar.
const MENU_BAR_SEARCH_DEPTH: u32 = 5;
/// Children looked at per container (long lists and grids).
const MAX_CHILDREN: i32 = 400;
/// Containers opened per walk, whatever the clock says.
const MAX_CONTAINERS: usize = 1500;
/// How long UI Automation may wait on an unresponsive application.
const CONNECTION_TIMEOUT_MS: u32 = 500;
const TRANSACTION_TIMEOUT_MS: u32 = 1000;
/// How long a control gets to show the effect of a pattern call.
const VERIFY_POLLS: u32 = 4;
const VERIFY_PAUSE: Duration = Duration::from_millis(40);

const LABEL_CHARS: usize = 120;
const VALUE_CHARS: usize = 200;

pub struct Uia {
    automation: IUIAutomation,
    /// For the timeouts; absent on very old systems.
    automation2: Option<IUIAutomation2>,
    cache: IUIAutomationCacheRequest,
    /// Control view, on screen.
    condition: IUIAutomationCondition,
    /// Name, control type and accelerator only, without element references.
    shortcut_cache: IUIAutomationCacheRequest,
    /// Has an accelerator key, or is a menu item.
    shortcut_condition: IUIAutomationCondition,
}

/// Elements of one observation with the live UI Automation element behind
/// each (same order), kept so ghost mode can press them later.
pub struct Collected {
    pub elements: Vec<UiElement>,
    pub handles: Vec<IUIAutomationElement>,
}

/// One raw shortcut as an application reports it.
pub struct RawShortcut {
    pub name: String,
    pub accelerator: String,
    pub is_menu_item: bool,
}

/// What became of an attempt to press a control without the pointer.
pub enum Pressed {
    /// Done; the text names the pattern used.
    Done(String),
    /// Not possible this way; the pointer has to do it.
    Unavailable,
}

#[derive(Clone, Copy)]
struct WalkMode {
    /// Elements belong to a transient surface.
    front: bool,
    /// System scope: pressable things become "dockitem".
    system: bool,
    /// Menu-bar scope: only report what is under a menu bar or title bar.
    menu_bar_only: bool,
}

struct Walk {
    found: Vec<Candidate>,
    handles: Vec<IUIAutomationElement>,
    cap: usize,
    opened: usize,
}

impl Walk {
    fn full(&self) -> bool {
        self.found.len() >= self.cap
    }

    fn push(&mut self, mut candidate: Candidate, element: &IUIAutomationElement) {
        candidate.key = self.handles.len();
        self.handles.push(element.clone());
        self.found.push(candidate);
    }
}

impl Uia {
    /// Requires COM to be initialised on the calling thread.
    pub fn new() -> windows::core::Result<Self> {
        // SAFETY: COM is initialised on this thread; all arguments are valid
        // for the duration of each call.
        unsafe {
            let automation: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
                .or_else(|_| CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER))?;
            // Do not let one hung application freeze an observation.
            let automation2 = automation.cast::<IUIAutomation2>().ok();
            if let Some(a2) = &automation2 {
                let _ = a2.SetConnectionTimeout(CONNECTION_TIMEOUT_MS);
                let _ = a2.SetTransactionTimeout(TRANSACTION_TIMEOUT_MS);
            }

            // Deliberately not cached: the Value pattern's text. It is read
            // one element at a time, and never for password fields.
            let cache = automation.CreateCacheRequest()?;
            for property in [
                UIA_ControlTypePropertyId,
                UIA_NamePropertyId,
                UIA_BoundingRectanglePropertyId,
                UIA_IsEnabledPropertyId,
                UIA_HasKeyboardFocusPropertyId,
                UIA_IsPasswordPropertyId,
                UIA_ToggleToggleStatePropertyId,
                UIA_SelectionItemIsSelectedPropertyId,
            ] {
                cache.AddProperty(property)?;
            }
            // Full references, because we call FindAll and patterns on them.
            cache.SetAutomationElementMode(AutomationElementMode_Full)?;

            let on_screen = automation.CreatePropertyCondition(UIA_IsOffscreenPropertyId, &VARIANT::from(false))?;
            let control_view = automation.ControlViewCondition()?;
            let condition = automation.CreateAndCondition(&control_view, &on_screen)?;

            let shortcut_cache = automation.CreateCacheRequest()?;
            for property in [UIA_ControlTypePropertyId, UIA_NamePropertyId, UIA_AcceleratorKeyPropertyId] {
                shortcut_cache.AddProperty(property)?;
            }
            shortcut_cache.SetAutomationElementMode(AutomationElementMode_None)?;
            let no_accelerator =
                automation.CreatePropertyCondition(UIA_AcceleratorKeyPropertyId, &VARIANT::from(BSTR::new()))?;
            let has_accelerator = automation.CreateNotCondition(&no_accelerator)?;
            let is_menu_item = automation
                .CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(control_type::MENU_ITEM))?;
            let shortcut_condition = automation.CreateOrCondition(&has_accelerator, &is_menu_item)?;

            Ok(Self { automation, automation2, cache, condition, shortcut_cache, shortcut_condition })
        }
    }

    /// Collect up to `max_elements` elements for `scope`. Never fails:
    /// whatever was found before an error or the deadline is returned.
    ///
    /// * `Window`: `surfaces` (menus, pop-ups, dialogs on top) first, then
    ///   the window itself.
    /// * `MenuBar`: only the window's menu bar and title-bar buttons.
    /// * `System`: `surfaces` are the taskbars; `window` is ignored.
    pub fn collect(
        &self,
        scope: ElementScope,
        window: HWND,
        surfaces: &[Surface],
        transform: &Transform,
        max_elements: usize,
    ) -> Collected {
        let start = Instant::now();
        let deadline = start + BUDGET;
        // Collect somewhat more than asked so that the cap can prefer
        // interactive controls over static text.
        let mut walk = Walk {
            found: Vec::new(),
            handles: Vec::new(),
            cap: max_elements.saturating_mul(2).saturating_add(32),
            opened: 0,
        };

        match scope {
            ElementScope::Window => {
                let mode = WalkMode { front: true, system: false, menu_bar_only: false };
                for surface in surfaces {
                    if let Some(root) = self.root(surface.hwnd) {
                        self.push_surface(&mut walk, &root, surface.kind, transform);
                        self.walk(&mut walk, root, transform, start + SURFACE_BUDGET, mode);
                    }
                }
                if let Some(root) = self.root(window) {
                    let mode = WalkMode { front: false, system: false, menu_bar_only: false };
                    self.walk(&mut walk, root, transform, deadline, mode);
                }
            }
            ElementScope::MenuBar => {
                if let Some(root) = self.root(window) {
                    let mode = WalkMode { front: false, system: false, menu_bar_only: true };
                    self.walk(&mut walk, root, transform, deadline, mode);
                }
            }
            ElementScope::System => {
                let mode = WalkMode { front: false, system: true, menu_bar_only: false };
                for surface in surfaces {
                    if let Some(root) = self.root(surface.hwnd) {
                        self.walk(&mut walk, root, transform, deadline, mode);
                    }
                }
            }
        }

        let Walk { found, handles, .. } = walk;
        let mut out = Collected { elements: Vec::new(), handles: Vec::new() };
        for (element, key) in logic::finalize_elements(found, max_elements) {
            // `key` indexes `handles` by construction (see `Walk::push`).
            if let Some(handle) = handles.get(key) {
                out.elements.push(element);
                out.handles.push(handle.clone());
            }
        }
        out
    }

    fn root(&self, hwnd: HWND) -> Option<IUIAutomationElement> {
        if hwnd.is_invalid() {
            return None;
        }
        // SAFETY: called on the thread that owns these COM objects; `hwnd`
        // may be stale, in which case the call simply fails.
        match unsafe { self.automation.ElementFromHandleBuildCache(hwnd, &self.cache) } {
            Ok(root) => Some(root),
            Err(e) => {
                tracing::debug!("UI Automation could not open a window: {e}");
                None
            }
        }
    }

    /// Report a transient surface itself (the open menu, the dialog), so the
    /// model can tell that something is on top of the window.
    fn push_surface(&self, walk: &mut Walk, root: &IUIAutomationElement, kind: SurfaceKind, transform: &Transform) {
        // SAFETY: cached getters on an element built with our cache request.
        unsafe {
            let Ok(r) = root.CachedBoundingRectangle() else { return };
            let Some(frame) = transform.rect_to_obs(r.left as f64, r.top as f64, r.right as f64, r.bottom as f64)
            else {
                return;
            };
            let is_menu =
                kind == SurfaceKind::Menu || root.CachedControlType().is_ok_and(|t| t.0 == control_type::MENU);
            let mut label =
                root.CachedName().map(|n| logic::clean_text(&n.to_string(), LABEL_CHARS)).unwrap_or_default();
            if label.is_empty() {
                label = if is_menu { "Menu".into() } else { "Pop-up".into() };
            }
            let candidate = Candidate {
                role: if is_menu { "menu" } else { "window" },
                label,
                value: None,
                frame,
                enabled: true,
                focused: false,
                front: true,
                key: 0,
            };
            walk.push(candidate, root);
        }
    }

    /// Breadth first: under a tight budget this covers a window shallowly
    /// instead of one corner of it deeply.
    fn walk(&self, walk: &mut Walk, root: IUIAutomationElement, transform: &Transform, deadline: Instant, mode: WalkMode) {
        // SAFETY (whole function): called on the thread that owns these COM
        // objects; indices stay within the reported array length.
        let root_type = unsafe { root.CachedControlType() }.map(|t| t.0).unwrap_or(0);
        // (element, depth, its control type, inside a menu bar / title bar)
        let mut queue: VecDeque<(IUIAutomationElement, u32, i32, bool)> = VecDeque::new();
        queue.push_back((root, 0, root_type, false));

        while let Some((container, depth, container_type, inside)) = queue.pop_front() {
            if Instant::now() >= deadline || walk.opened >= MAX_CONTAINERS || walk.full() {
                break;
            }
            walk.opened += 1;
            // One cross-process call for all children.
            let Ok(children) =
                (unsafe { container.FindAllBuildCache(TreeScope_Children, &self.condition, &self.cache) })
            else {
                continue;
            };
            let count = unsafe { children.Length() }.unwrap_or(0).min(MAX_CHILDREN);
            for index in 0..count {
                let Ok(child) = (unsafe { children.GetElement(index) }) else { continue };
                let inspected = self.inspect(&child, transform, container_type, mode);
                let child_inside = inside
                    || matches!(inspected.control_type, control_type::MENU_BAR | control_type::TITLE_BAR);
                let report = !mode.menu_bar_only || inside;
                if report
                    && let Some(candidate) = inspected.candidate
                    && logic::is_useful(candidate.role, &candidate.label)
                {
                    walk.push(candidate, &child);
                    if walk.full() {
                        return;
                    }
                }
                let depth_limit =
                    if mode.menu_bar_only && !child_inside { MENU_BAR_SEARCH_DEPTH } else { MAX_DEPTH };
                if inspected.descend && depth + 1 < depth_limit {
                    queue.push_back((child, depth + 1, inspected.control_type, child_inside));
                }
            }
        }
    }

    /// Read one element from its cached properties (no cross-process call,
    /// except for the text value of non-secret text controls).
    fn inspect(
        &self,
        element: &IUIAutomationElement,
        transform: &Transform,
        parent_type: i32,
        mode: WalkMode,
    ) -> Inspected {
        // SAFETY: cached getters on an element built with our cache request;
        // every failure is handled.
        unsafe {
            let control_type = element.CachedControlType().map(|t| t.0).unwrap_or(0);
            let is_password = element.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(false);
            let focused = element.CachedHasKeyboardFocus().map(|b| b.as_bool()).unwrap_or(false);
            let class = logic::classify(control_type, parent_type, is_password, focused);

            // UI Automation reports physical screen pixels.
            let rect = element.CachedBoundingRectangle().ok();
            let (frame, has_area) = match rect {
                Some(r) if r.right > r.left && r.bottom > r.top => {
                    (transform.rect_to_obs(r.left as f64, r.top as f64, r.right as f64, r.bottom as f64), true)
                }
                _ => (None, false),
            };
            // A container with a real rectangle that is entirely off the
            // observed display has nothing for us below it. One without a
            // rectangle (some frameworks do that) may still have children.
            let descend = class.descend && (frame.is_some() || !has_area);

            let (Some(role), Some(frame)) = (class.role, frame) else {
                return Inspected { candidate: None, descend, control_type };
            };
            let role = if mode.system { logic::system_role(role) } else { role };

            let label = element.CachedName().map(|n| logic::clean_text(&n.to_string(), LABEL_CHARS)).unwrap_or_default();
            let enabled = element.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(true);

            let value = if is_password || logic::is_secret_role(role) {
                // Never read, never reported.
                None
            } else if logic::role_has_text_value(role) {
                element
                    .GetCurrentPropertyValue(UIA_ValueValuePropertyId)
                    .ok()
                    .and_then(|v| variant_string(&v))
                    .map(|s| logic::clean_text(&s, VALUE_CHARS))
                    .filter(|s| !s.is_empty())
            } else if role == "checkbox" {
                element.GetCachedPropertyValue(UIA_ToggleToggleStatePropertyId).ok().and_then(|v| variant_i32(&v)).map(
                    |state| match state {
                        0 => "off".to_string(),
                        1 => "on".to_string(),
                        _ => "mixed".to_string(),
                    },
                )
            } else if matches!(role, "radio" | "tab" | "other" | "menuitem" | "dockitem") {
                element
                    .GetCachedPropertyValue(UIA_SelectionItemIsSelectedPropertyId)
                    .ok()
                    .and_then(|v| variant_bool(&v))
                    .filter(|selected| *selected)
                    .map(|_| "selected".to_string())
            } else {
                None
            };

            let candidate = Candidate { role, label, value, frame, enabled, focused, front: mode.front, key: 0 };
            Inspected { candidate: Some(candidate), descend, control_type }
        }
    }

    /// The control that has keyboard focus right now, anywhere on the
    /// desktop. One cross-process call (two for a non-secret text control);
    /// no tree walk. The returned id is not meaningful.
    pub fn focused(&self, transform: &Transform) -> Option<UiElement> {
        // SAFETY: called on the thread that owns these COM objects.
        let element = unsafe { self.automation.GetFocusedElementBuildCache(&self.cache) }.ok()?;
        let mode = WalkMode { front: false, system: false, menu_bar_only: false };
        if let Some(c) = self.inspect(&element, transform, 0, mode).candidate {
            return Some(UiElement {
                id: String::new(),
                role: c.role.to_string(),
                label: c.label,
                value: c.value,
                frame: c.frame,
                enabled: c.enabled,
                focused: true,
            });
        }
        // A container, an unknown control type, or something off the
        // observed display: still report it, so the caller always learns
        // whether focus is in a password field.
        // SAFETY: cached getters on an element built with our cache request.
        let (is_password, label, enabled) = unsafe {
            (
                element.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(false),
                element.CachedName().map(|n| logic::clean_text(&n.to_string(), LABEL_CHARS)).unwrap_or_default(),
                element.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(true),
            )
        };
        Some(UiElement {
            id: String::new(),
            role: if is_password { "securetextfield" } else { "other" }.to_string(),
            label,
            value: None,
            frame: Rect { x: 0.0, y: 0.0, width: 0.0, height: 0.0 },
            enabled,
            focused: true,
        })
    }

    /// Everything in `hwnd`'s window that declares an accelerator key, plus
    /// its menu items (whose names may carry one after a tab). One
    /// cross-process call, cut off after `budget`.
    pub fn shortcuts(&self, hwnd: HWND, budget: Duration, max: usize) -> Vec<RawShortcut> {
        let mut out = Vec::new();
        if hwnd.is_invalid() || budget < Duration::from_millis(20) {
            return out;
        }
        // The search runs inside UI Automation, so the only way to bound it
        // is the transaction timeout; put it back afterwards.
        let limit = budget.as_millis().min(TRANSACTION_TIMEOUT_MS as u128) as u32;
        // SAFETY: called on the thread that owns these COM objects.
        unsafe {
            if let Some(a2) = &self.automation2 {
                let _ = a2.SetTransactionTimeout(limit);
            }
            let found = self
                .automation
                .ElementFromHandle(hwnd)
                .and_then(|root| root.FindAllBuildCache(TreeScope_Descendants, &self.shortcut_condition, &self.shortcut_cache));
            if let Some(a2) = &self.automation2 {
                let _ = a2.SetTransactionTimeout(TRANSACTION_TIMEOUT_MS);
            }
            let Ok(found) = found else { return out };
            let count = found.Length().unwrap_or(0);
            for index in 0..count {
                if out.len() >= max {
                    break;
                }
                let Ok(element) = found.GetElement(index) else { continue };
                let name = element.CachedName().map(|n| n.to_string()).unwrap_or_default();
                let accelerator = element.CachedAcceleratorKey().map(|n| n.to_string()).unwrap_or_default();
                let is_menu_item = element.CachedControlType().is_ok_and(|t| t.0 == control_type::MENU_ITEM);
                if !name.is_empty() {
                    out.push(RawShortcut { name, accelerator, is_menu_item });
                }
            }
        }
        out
    }

    /// Ghost pointer mode: do what a single left click on `element` would
    /// do, through its UI Automation pattern, and check that it took effect.
    pub fn press(&self, element: &IUIAutomationElement, role: &str) -> Pressed {
        let Some(pattern) = logic::ghost_pattern(role) else { return Pressed::Unavailable };
        match pattern {
            GhostPattern::Invoke => self.invoke(element),
            GhostPattern::Toggle => self.toggle(element),
            GhostPattern::Select => self.select(element),
            GhostPattern::ExpandCollapse => self.expand_or_collapse(element).unwrap_or(Pressed::Unavailable),
            GhostPattern::ExpandOrInvoke => match self.expand_or_collapse(element) {
                Some(done) => done,
                None => self.invoke(element),
            },
            GhostPattern::Focus => self.focus(element),
        }
    }

    fn invoke(&self, element: &IUIAutomationElement) -> Pressed {
        // SAFETY: pattern calls on a live element reference; failures are
        // ordinary errors.
        unsafe {
            let Ok(pattern) = element.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) else {
                return Pressed::Unavailable;
            };
            match pattern.Invoke() {
                Ok(()) => Pressed::Done("Invoke".into()),
                Err(e) => after_timeout(e.code(), "Invoke"),
            }
        }
    }

    fn toggle(&self, element: &IUIAutomationElement) -> Pressed {
        // SAFETY: as in `invoke`.
        unsafe {
            let Ok(pattern) = element.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) else {
                return Pressed::Unavailable;
            };
            let Ok(before) = pattern.CurrentToggleState() else { return Pressed::Unavailable };
            if let Err(e) = pattern.Toggle() {
                return after_timeout(e.code(), "Toggle");
            }
            if settles(|| pattern.CurrentToggleState().is_ok_and(|now| now != before)) {
                Pressed::Done("Toggle".into())
            } else {
                Pressed::Unavailable
            }
        }
    }

    fn select(&self, element: &IUIAutomationElement) -> Pressed {
        // SAFETY: as in `invoke`.
        unsafe {
            let Ok(pattern) =
                element.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
            else {
                return Pressed::Unavailable;
            };
            if let Err(e) = pattern.Select() {
                return after_timeout(e.code(), "Select");
            }
            if settles(|| pattern.CurrentIsSelected().is_ok_and(|selected| selected.as_bool())) {
                Pressed::Done("Select".into())
            } else {
                Pressed::Unavailable
            }
        }
    }

    /// `None` when the control cannot expand (no pattern, or a leaf).
    fn expand_or_collapse(&self, element: &IUIAutomationElement) -> Option<Pressed> {
        // SAFETY: as in `invoke`.
        unsafe {
            let pattern = element
                .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                .ok()?;
            let before = pattern.CurrentExpandCollapseState().ok()?;
            if before == ExpandCollapseState_LeafNode {
                return None;
            }
            let (result, what) = if before == ExpandCollapseState_Expanded {
                (pattern.Collapse(), "Collapse")
            } else {
                (pattern.Expand(), "Expand")
            };
            if let Err(e) = result {
                return Some(after_timeout(e.code(), what));
            }
            Some(if settles(|| pattern.CurrentExpandCollapseState().is_ok_and(|now| now != before)) {
                Pressed::Done(what.into())
            } else {
                Pressed::Unavailable
            })
        }
    }

    fn focus(&self, element: &IUIAutomationElement) -> Pressed {
        // SAFETY: as in `invoke`.
        unsafe {
            if element.SetFocus().is_err() {
                return Pressed::Unavailable;
            }
            // SetFocus reports success even when the window could not take
            // focus, so ask the system where focus really is.
            let arrived = settles(|| {
                self.automation
                    .GetFocusedElement()
                    .and_then(|focused| self.automation.CompareElements(element, &focused))
                    .is_ok_and(|same| same.as_bool())
            });
            if arrived { Pressed::Done("SetFocus".into()) } else { Pressed::Unavailable }
        }
    }
}

/// A pattern call that timed out has usually *happened*: the control opened
/// something modal (a dialog, a menu) and only answers once that closes.
/// Clicking again with the pointer would do the action twice, so a timeout
/// counts as done. Any other failure means nothing happened.
fn after_timeout(code: HRESULT, what: &str) -> Pressed {
    if code.0 as u32 == UIA_E_TIMEOUT {
        Pressed::Done(format!("{what}, which the application has not finished answering"))
    } else {
        Pressed::Unavailable
    }
}

/// Wait briefly for `done` to become true (controls in browsers and
/// cross-process frameworks update a moment after the call returns).
fn settles(mut done: impl FnMut() -> bool) -> bool {
    for attempt in 0..VERIFY_POLLS {
        if done() {
            return true;
        }
        if attempt + 1 < VERIFY_POLLS {
            std::thread::sleep(VERIFY_PAUSE);
        }
    }
    false
}

struct Inspected {
    candidate: Option<Candidate>,
    descend: bool,
    control_type: i32,
}

// A property an element does not support comes back as VT_UNKNOWN (the
// "not supported" marker) or VT_EMPTY, so the type tag is always checked
// before the union is read.

fn variant_string(v: &VARIANT) -> Option<String> {
    if v.vt() != VT_BSTR {
        return None;
    }
    // SAFETY: the tag says the union holds a BSTR; it is only borrowed.
    Some(unsafe { v.Anonymous.Anonymous.Anonymous.bstrVal.to_string() })
}

fn variant_i32(v: &VARIANT) -> Option<i32> {
    if v.vt() != VT_I4 {
        return None;
    }
    // SAFETY: the tag says the union holds a 32-bit integer.
    Some(unsafe { v.Anonymous.Anonymous.Anonymous.lVal })
}

fn variant_bool(v: &VARIANT) -> Option<bool> {
    if v.vt() != VT_BOOL {
        return None;
    }
    // SAFETY: the tag says the union holds a VARIANT_BOOL.
    Some(unsafe { v.Anonymous.Anonymous.Anonymous.boolVal.0 != 0 })
}
