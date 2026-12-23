//! Accessibility: who is frontmost, the controls on screen, the menu
//! shortcuts, and pressing a control without the mouse. Every walk is bounded
//! by element count, depth, node count and wall-clock time, and every AX
//! message has a timeout, so a hung or huge app cannot stall us.

use std::ffi::c_void;
use std::time::{Duration, Instant};

use onthefly_types::{ElementScope, Rect};

use crate::ffi::*;
use crate::geometry::intersects;
use crate::roles::{is_context_only, is_surface, normalise_role, opens_submenu, reports_value, trim_to_budget};
use crate::shortcuts::shortcut_keys;

/// Per-message timeout for accessibility calls made by this process.
const MESSAGING_TIMEOUT_SECS: f32 = 0.2;
const MAX_DEPTH: u16 = 40;
const MAX_NODES: usize = 3000;
const LABEL_UNITS: usize = 120;
const VALUE_UNITS: usize = 200;
/// Do not pull the contents of text areas longer than this over IPC.
const MAX_VALUE_FETCH_CHARS: i64 = 20_000;

const SHORTCUT_BUDGET: Duration = Duration::from_millis(500);
const MAX_SHORTCUTS: usize = 600;
const MAX_MENU_NODES: usize = 5000;

/// An element in global display points, before ids are assigned.
pub struct RawElement {
    pub role: &'static str,
    pub label: String,
    pub value: Option<String>,
    pub frame: Rect,
    pub enabled: bool,
    pub focused: bool,
    /// The live accessibility object, for pressing it in ghost-pointer mode.
    pub handle: Option<Cf>,
}

#[derive(Default)]
pub struct Snapshot {
    pub window_title: String,
    pub elements: Vec<RawElement>,
    /// Nodes visited and whether a cap or the time budget cut the walk short.
    pub visited: usize,
    pub truncated: bool,
    /// Diagnostics, in numbers only. Which limit cut the walk short ("" if
    /// none): "time", "nodes", "elements" or "depth".
    pub cut: &'static str,
    /// Nodes that did not answer (timed out or failed).
    pub unanswered: usize,
    /// Whether the focused window is in full screen, when the app says.
    pub fullscreen: Option<bool>,
    /// Windows the application reports.
    pub windows: usize,
    /// Web pages met on the walk and how many children they had in all. A
    /// page with no children has not exposed its content.
    pub web_areas: usize,
    pub web_children: usize,
    /// Address of the first web page met on the walk ("" if none).
    pub address: String,
}

pub fn is_trusted() -> bool {
    unsafe { AXIsProcessTrusted() != 0 }
}

fn copy_attr(el: AXUIElementRef, name: &Cf) -> Option<Cf> {
    let mut out: CFTypeRef = std::ptr::null();
    let err = unsafe { AXUIElementCopyAttributeValue(el, name.as_ptr(), &mut out) };
    if err != 0 {
        if !out.is_null() {
            unsafe { CFRelease(out) };
        }
        return None;
    }
    Cf::owned(out)
}

fn attr(el: &Cf, name: &str) -> Option<Cf> {
    copy_attr(el.as_ptr(), &cfstr(name))
}

fn attr_string(el: &Cf, name: &str, max_units: usize) -> Option<String> {
    attr(el, name).and_then(|v| string_from(v.as_ptr(), max_units))
}

fn is_ax_element(v: &Cf) -> bool {
    unsafe { CFGetTypeID(v.as_ptr()) == AXUIElementGetTypeID() }
}

/// The elements of an array attribute, at most `max`.
fn element_list(array: Option<Cf>, max: isize) -> Vec<Cf> {
    let Some(array) = array.filter(|a| is_array(a.as_ptr())) else { return Vec::new() };
    unsafe {
        (0..CFArrayGetCount(array.as_ptr()).min(max))
            .filter_map(|i| Cf::retained(CFArrayGetValueAtIndex(array.as_ptr(), i)))
            .filter(is_ax_element)
            .collect()
    }
}

fn rect_of(dict: CFDictionaryRef) -> Option<Rect> {
    if dict.is_null() {
        return None;
    }
    let mut r = CGRect::default();
    unsafe { CGRectMakeWithDictionaryRepresentation(dict, &mut r) }
        .then_some(Rect { x: r.origin.x, y: r.origin.y, width: r.size.width, height: r.size.height })
}

pub struct FrontWindow {
    pub app: String,
    pub bounds: Option<Rect>,
}

/// Topmost normal window from the window server's front-to-back list: the
/// first one owned by `prefer_pid` if given, else the first that is not
/// ours. Needs no permission (titles would, so none are read).
pub fn front_window(own_pid: i32, prefer_pid: Option<i32>) -> Option<FrontWindow> {
    // kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements
    let list = Cf::owned(unsafe { CGWindowListCopyWindowInfo(1 | 16, 0) })?;
    let mut fallback = None;
    unsafe {
        for i in 0..CFArrayGetCount(list.as_ptr()) {
            let dict = CFArrayGetValueAtIndex(list.as_ptr(), i);
            if dict.is_null() || i64_from(CFDictionaryGetValue(dict, kCGWindowLayer)) != Some(0) {
                continue;
            }
            let Some(pid) = i64_from(CFDictionaryGetValue(dict, kCGWindowOwnerPID)).map(|p| p as i32) else {
                continue;
            };
            if pid == own_pid {
                continue;
            }
            let window = || FrontWindow {
                app: string_from(CFDictionaryGetValue(dict, kCGWindowOwnerName), LABEL_UNITS).unwrap_or_default(),
                bounds: rect_of(CFDictionaryGetValue(dict, kCGWindowBounds)),
            };
            match prefer_pid {
                None => return Some(window()),
                Some(p) if p == pid => return Some(window()),
                Some(_) => {
                    if fallback.is_none() {
                        fallback = Some(window());
                    }
                }
            }
        }
    }
    // The preferred app has no window on screen: say nothing rather than
    // describe some other app's window.
    if prefer_pid.is_some() { None } else { fallback }
}

unsafe extern "C" {
    fn dlopen(path: *const std::ffi::c_char, mode: std::ffi::c_int) -> *mut c_void;
}

/// Process ids of running applications with this bundle identifier.
fn pids_of_bundle(bundle_id: &str) -> Vec<i32> {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject};
    static LOAD: std::sync::Once = std::sync::Once::new();
    // Already loaded in the app; a no-op there.
    LOAD.call_once(|| unsafe {
        dlopen(c"/System/Library/Frameworks/AppKit.framework/AppKit".as_ptr(), 1);
    });
    let Some(class) = AnyClass::get(c"NSRunningApplication") else { return Vec::new() };
    objc2::rc::autoreleasepool(|_| unsafe {
        // CFString is toll-free bridged to NSString.
        let id = cfstr(bundle_id);
        let apps: *mut AnyObject =
            msg_send![class, runningApplicationsWithBundleIdentifier: id.as_ptr() as *mut AnyObject];
        if apps.is_null() {
            return Vec::new();
        }
        let count: usize = msg_send![apps, count];
        (0..count.min(4))
            .map(|i| {
                let app: *mut AnyObject = msg_send![apps, objectAtIndex: i];
                let pid: i32 = msg_send![app, processIdentifier];
                pid
            })
            .collect()
    })
}

/// Bundle identifier of a running application ("" if unknown).
pub fn bundle_id_of(pid: i32) -> String {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject};
    let Some(class) = AnyClass::get(c"NSRunningApplication") else { return String::new() };
    objc2::rc::autoreleasepool(|_| unsafe {
        let app: *mut AnyObject = msg_send![class, runningApplicationWithProcessIdentifier: pid];
        if app.is_null() {
            return String::new();
        }
        let id: *mut AnyObject = msg_send![app, bundleIdentifier];
        // NSString is toll-free bridged to CFString.
        string_from(id as CFTypeRef, 200).unwrap_or_default()
    })
}

/// The application's accessibility object, with our message timeout set.
pub fn application(pid: i32) -> Option<Cf> {
    let app = Cf::owned(unsafe { AXUIElementCreateApplication(pid) })?;
    unsafe { AXUIElementSetMessagingTimeout(app.as_ptr(), MESSAGING_TIMEOUT_SECS) };
    Some(app)
}

/// A yes/no attribute of an element (`None` if it has none).
pub fn flag(el: &Cf, name: &str) -> Option<bool> {
    attr(el, name).and_then(|v| bool_from(v.as_ptr()))
}

/// Set a yes/no attribute. True when the application accepted it.
pub fn set_flag(el: &Cf, name: &str, on: bool) -> bool {
    let name = cfstr(name);
    let value = unsafe { if on { kCFBooleanTrue } else { kCFBooleanFalse } };
    unsafe { AXUIElementSetAttributeValue(el.as_ptr(), name.as_ptr(), value) == 0 }
}

/// Processes that own the Dock and the menu-bar extras. The Dock is found by
/// bundle identifier; extras by bundle identifier (the system's) and by
/// window level (everyone else's), so it works in every system language.
/// (dock pids, status-item pids)
pub fn system_surface_pids(own_pid: i32) -> (Vec<i32>, Vec<i32>) {
    let dock = pids_of_bundle("com.apple.dock");
    let mut status = pids_of_bundle("com.apple.controlcenter");
    status.extend(pids_of_bundle("com.apple.systemuiserver"));
    let Some(list) = Cf::owned(unsafe { CGWindowListCopyWindowInfo(1, 0) }) else { return (dock, status) };
    unsafe {
        for i in 0..CFArrayGetCount(list.as_ptr()) {
            let dict = CFArrayGetValueAtIndex(list.as_ptr(), i);
            // kCGStatusWindowLevel = 25
            if dict.is_null() || i64_from(CFDictionaryGetValue(dict, kCGWindowLayer)) != Some(25) {
                continue;
            }
            let Some(pid) = i64_from(CFDictionaryGetValue(dict, kCGWindowOwnerPID)).map(|p| p as i32) else {
                continue;
            };
            if pid != own_pid && !status.contains(&pid) && status.len() < 16 {
                status.push(pid);
            }
        }
    }
    (dock, status)
}

pub struct TargetApp {
    pub element: Cf,
    pub pid: i32,
    pub name: String,
}

/// The application the user is working in: the focused application, unless
/// that is us (our own bar has focus), in which case the app behind it.
/// Requires Accessibility permission.
pub fn target_app(own_pid: i32) -> Option<TargetApp> {
    unsafe {
        let system = Cf::owned(AXUIElementCreateSystemWide())?;
        // On the system-wide element this sets the timeout for the process.
        AXUIElementSetMessagingTimeout(system.as_ptr(), MESSAGING_TIMEOUT_SECS);
        let mut found: Option<(Cf, i32)> = None;
        if let Some(app) = attr(&system, "AXFocusedApplication").filter(is_ax_element) {
            let mut pid: i32 = 0;
            if AXUIElementGetPid(app.as_ptr(), &mut pid) == 0 && pid != own_pid {
                found = Some((app, pid));
            }
        }
        let (element, pid, fallback_name) = match found {
            Some((app, pid)) => (app, pid, String::new()),
            None => {
                let list = Cf::owned(CGWindowListCopyWindowInfo(1 | 16, 0))?;
                let mut hit = None;
                for i in 0..CFArrayGetCount(list.as_ptr()) {
                    let dict = CFArrayGetValueAtIndex(list.as_ptr(), i);
                    if dict.is_null() || i64_from(CFDictionaryGetValue(dict, kCGWindowLayer)) != Some(0) {
                        continue;
                    }
                    match i64_from(CFDictionaryGetValue(dict, kCGWindowOwnerPID)) {
                        Some(pid) if pid as i32 != own_pid => {
                            let name = string_from(CFDictionaryGetValue(dict, kCGWindowOwnerName), LABEL_UNITS);
                            hit = Some((pid as i32, name.unwrap_or_default()));
                            break;
                        }
                        _ => {}
                    }
                }
                let (pid, name) = hit?;
                (Cf::owned(AXUIElementCreateApplication(pid))?, pid, name)
            }
        };
        AXUIElementSetMessagingTimeout(element.as_ptr(), MESSAGING_TIMEOUT_SECS);
        let name = attr_string(&element, "AXTitle", LABEL_UNITS).filter(|n| !n.is_empty()).unwrap_or(fallback_name);
        Some(TargetApp { element, pid, name })
    }
}

struct Attrs {
    batch: Cf,
    _names: Vec<Cf>,
    value: Cf,
    placeholder: Cf,
    char_count: Cf,
    title: Cf,
    description: Cf,
    role: Cf,
}

// Order of the batched attributes.
const A_ROLE: isize = 0;
const A_SUBROLE: isize = 1;
const A_TITLE: isize = 2;
const A_DESCRIPTION: isize = 3;
const A_POSITION: isize = 4;
const A_SIZE: isize = 5;
const A_ENABLED: isize = 6;
const A_FOCUSED: isize = 7;
const A_CHILDREN: isize = 8;
const A_SELECTED: isize = 9;

fn attr_batch(names: &[&str]) -> Option<(Cf, Vec<Cf>)> {
    let names: Vec<Cf> = names.iter().map(|n| cfstr(n)).collect();
    let ptrs: Vec<*const c_void> = names.iter().map(|n| n.as_ptr()).collect();
    let batch = Cf::owned(unsafe {
        CFArrayCreate(std::ptr::null(), ptrs.as_ptr(), ptrs.len() as isize, &raw const kCFTypeArrayCallBacks)
    })?;
    Some((batch, names))
}

/// One round trip for several attributes. Missing ones come back as error
/// placeholders, which the `*_from` helpers read as `None`.
fn copy_batch(el: &Cf, batch: &Cf, count: isize) -> Option<Cf> {
    let mut raw: CFArrayRef = std::ptr::null();
    let err = unsafe { AXUIElementCopyMultipleAttributeValues(el.as_ptr(), batch.as_ptr(), 0, &mut raw) };
    let vals = Cf::owned(raw)?;
    (err == 0 && unsafe { CFArrayGetCount(vals.as_ptr()) } >= count).then_some(vals)
}

impl Attrs {
    fn new() -> Option<Self> {
        let (batch, names) = attr_batch(&[
            "AXRole",
            "AXSubrole",
            "AXTitle",
            "AXDescription",
            "AXPosition",
            "AXSize",
            "AXEnabled",
            "AXFocused",
            "AXChildren",
            "AXSelected",
        ])?;
        Some(Self {
            batch,
            _names: names,
            value: cfstr("AXValue"),
            placeholder: cfstr("AXPlaceholderValue"),
            char_count: cfstr("AXNumberOfCharacters"),
            title: cfstr("AXTitle"),
            description: cfstr("AXDescription"),
            role: cfstr("AXRole"),
        })
    }
}

fn clean(s: String) -> String {
    let s = s.trim();
    if s.contains(['\n', '\r', '\t']) { s.replace(['\n', '\r', '\t'], " ") } else { s.to_string() }
}

fn number_text(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 { format!("{}", v as i64) } else { format!("{v:.3}") }
}

/// The value of a control as short text. Never called for secure fields.
fn fetch_value(el: AXUIElementRef, role: &str, attrs: &Attrs) -> Option<String> {
    if role == "AXTextArea" {
        let count = copy_attr(el, &attrs.char_count).and_then(|c| i64_from(c.as_ptr()));
        if count.is_some_and(|n| n > MAX_VALUE_FETCH_CHARS) {
            return None;
        }
    }
    let v = copy_attr(el, &attrs.value)?;
    if let Some(s) = string_from(v.as_ptr(), VALUE_UNITS) {
        return Some(clean(s));
    }
    f64_from(v.as_ptr()).map(number_text)
}

/// First text found on the direct children (links and buttons in web content
/// often keep their text in a child).
fn label_from_children(children: CFTypeRef, attrs: &Attrs) -> String {
    if !is_array(children) {
        return String::new();
    }
    unsafe {
        for i in 0..CFArrayGetCount(children).min(4) {
            let child = CFArrayGetValueAtIndex(children, i);
            if child.is_null() {
                continue;
            }
            for attr in [&attrs.value, &attrs.title, &attrs.description] {
                let text = copy_attr(child, attr)
                    .and_then(|v| string_from(v.as_ptr(), LABEL_UNITS))
                    .map(clean)
                    .unwrap_or_default();
                if !text.is_empty() {
                    return text;
                }
            }
        }
    }
    String::new()
}

struct Walker<'a> {
    attrs: &'a Attrs,
    deadline: Instant,
    cap: usize,
    out: Vec<RawElement>,
    visited: usize,
    truncated: bool,
    cut: &'static str,
    unanswered: usize,
    web_areas: usize,
    web_children: usize,
    address: String,
}

/// Longest address kept. Only the site and the path are ever used.
const MAX_ADDRESS_UNITS: usize = 2000;

/// The address a web page reports, as text.
fn address_of(page: &Cf) -> Option<String> {
    let value = attr(page, "AXURL")?;
    unsafe {
        if CFGetTypeID(value.as_ptr()) == CFURLGetTypeID() {
            // Owned by the URL: borrowed here, copied by `string_from`.
            string_from(CFURLGetString(value.as_ptr()), MAX_ADDRESS_UNITS)
        } else {
            string_from(value.as_ptr(), MAX_ADDRESS_UNITS)
        }
    }
}

impl Walker<'_> {
    fn spent(&mut self) -> bool {
        let limit = if self.visited >= MAX_NODES {
            "nodes"
        } else if self.out.len() >= self.cap {
            "elements"
        } else if Instant::now() >= self.deadline {
            "time"
        } else {
            ""
        };
        if !limit.is_empty() {
            self.truncated = true;
            if self.cut.is_empty() {
                self.cut = limit;
            }
        }
        self.truncated
    }

    /// Depth-first walk of one surface.
    ///
    /// * `clip_to_root`: skip subtrees that lie outside the root's frame
    ///   (content scrolled out of a window).
    /// * `root_as`: also list the root itself under this role.
    /// * `sheets_first`: visit the root's sheets and popovers before its
    ///   other children, so they are listed first.
    fn walk(&mut self, root: Cf, clip_to_root: bool, root_as: Option<&'static str>, sheets_first: bool) {
        let attrs = self.attrs;
        let mut clip: Option<Rect> = None;
        let mut stack: Vec<(Cf, u16)> = vec![(root, 0)];

        while let Some((el, depth)) = stack.pop() {
            if self.spent() {
                break;
            }
            self.visited += 1;
            let Some(vals) = copy_batch(&el, &attrs.batch, A_SELECTED + 1) else {
                self.unanswered += 1;
                continue;
            };
            let at = |i: isize| unsafe { CFArrayGetValueAtIndex(vals.as_ptr(), i) };

            let frame = match (point_from(at(A_POSITION)), size_from(at(A_SIZE))) {
                (Some(p), Some(s)) => Some(Rect { x: p.x, y: p.y, width: s.width, height: s.height }),
                _ => None,
            };
            let has_area = frame.is_some_and(|f| f.width > 0.0 && f.height > 0.0);
            if depth == 0 {
                clip = frame.filter(|_| has_area && clip_to_root);
            } else if let (Some(f), Some(c)) = (frame, clip)
                && has_area
                && !intersects(&f, &c)
            {
                // Scrolled out of the window: skip the whole subtree.
                continue;
            }

            let role = string_from(at(A_ROLE), 64).unwrap_or_default();
            let subrole = string_from(at(A_SUBROLE), 64).unwrap_or_default();
            let children = at(A_CHILDREN);
            if role == "AXWebArea" {
                self.web_areas += 1;
                // The walk is depth-first from the window, so the first page
                // met is the document itself, ahead of any frame inside it.
                if self.address.is_empty() {
                    self.address = address_of(&el).unwrap_or_default();
                }
                if is_array(children) {
                    self.web_children += unsafe { CFArrayGetCount(children) }.max(0) as usize;
                }
            }
            let kind = if depth == 0 && root_as.is_some() { root_as } else { normalise_role(&role, &subrole) };
            let mut descend = true;
            // A closed menu (and everything in it) has no area: not on screen.
            if !has_area && matches!(kind, Some("menu" | "menuitem" | "menubaritem")) {
                continue;
            }

            if let (Some(kind), Some(frame), true) = (kind, frame, has_area) {
                let mut label = string_from(at(A_TITLE), LABEL_UNITS).map(clean).unwrap_or_default();
                if label.is_empty() {
                    label = string_from(at(A_DESCRIPTION), LABEL_UNITS).map(clean).unwrap_or_default();
                }
                let mut value = None;
                if kind == "text" {
                    if label.is_empty() {
                        label = copy_attr(el.as_ptr(), &attrs.value)
                            .and_then(|v| string_from(v.as_ptr(), LABEL_UNITS))
                            .map(clean)
                            .unwrap_or_default();
                    }
                } else if reports_value(kind) {
                    value = fetch_value(el.as_ptr(), &role, attrs);
                }
                if label.is_empty() && kind == "textfield" {
                    label = copy_attr(el.as_ptr(), &attrs.placeholder)
                        .and_then(|v| string_from(v.as_ptr(), LABEL_UNITS))
                        .map(clean)
                        .unwrap_or_default();
                }
                let container = is_surface(kind) || opens_submenu(kind);
                if label.is_empty() && !container && !is_context_only(kind) && !kind.ends_with("textfield") {
                    label = label_from_children(children, attrs);
                }
                // Surfaces are walked into; a menu item only while its
                // submenu is open; every other control is a leaf, because its
                // children only repeat the label.
                descend = is_surface(kind) || (opens_submenu(kind) && bool_from(at(A_SELECTED)) == Some(true));
                // Unlabelled text, images and menu separators say nothing.
                let silent = label.is_empty() && (is_context_only(kind) || kind == "menuitem");
                if !silent {
                    self.out.push(RawElement {
                        role: kind,
                        label,
                        value,
                        frame,
                        enabled: bool_from(at(A_ENABLED)).unwrap_or(true),
                        focused: bool_from(at(A_FOCUSED)).unwrap_or(false),
                        handle: Some(el),
                    });
                }
            }

            if !descend || !is_array(children) {
                continue;
            }
            if depth >= MAX_DEPTH {
                self.truncated = true;
                if self.cut.is_empty() {
                    self.cut = "depth";
                }
                continue;
            }
            unsafe {
                let count = CFArrayGetCount(children);
                let mut first: Vec<Cf> = Vec::new();
                // Reverse, so that popping visits children in reading order.
                for i in (0..count).rev() {
                    let Some(child) = Cf::retained(CFArrayGetValueAtIndex(children, i)) else { continue };
                    if depth == 0 && sheets_first && count <= 60 {
                        let child_role =
                            copy_attr(child.as_ptr(), &attrs.role).and_then(|r| string_from(r.as_ptr(), 32));
                        if matches!(child_role.as_deref(), Some("AXSheet" | "AXPopover" | "AXMenu")) {
                            first.push(child);
                            continue;
                        }
                    }
                    stack.push((child, depth + 1));
                }
                // Pushed last, so popped first (and still in reading order).
                stack.extend(first.into_iter().map(|c| (c, depth + 1)));
            }
        }
    }
}

/// Menus that are open right now: pulled down from the menu bar, or a
/// context / pop-up menu holding the keyboard focus.
fn open_menus(app: &Cf) -> Vec<Cf> {
    let mut roots = Vec::new();
    if let Some(bar) = attr(app, "AXMenuBar").filter(is_ax_element) {
        for item in element_list(attr(&bar, "AXChildren"), 40) {
            if attr(&item, "AXSelected").and_then(|v| bool_from(v.as_ptr())) == Some(true) {
                roots.extend(element_list(attr(&item, "AXChildren"), 1));
            }
        }
    }
    if let Some(focused) = attr(app, "AXFocusedUIElement").filter(is_ax_element) {
        let role = attr_string(&focused, "AXRole", 32).unwrap_or_default();
        if role == "AXMenu" || role == "AXMenuItem" {
            let mut top = (role == "AXMenu").then(|| focused.clone());
            let mut current = focused;
            let mut under_menu_bar = false;
            for _ in 0..8 {
                let Some(parent) = attr(&current, "AXParent").filter(is_ax_element) else { break };
                match attr_string(&parent, "AXRole", 32).as_deref() {
                    Some("AXMenu") => top = Some(parent.clone()),
                    Some("AXMenuItem") => {}
                    Some("AXMenuBarItem") => {
                        // Already found through the menu bar above.
                        under_menu_bar = true;
                        break;
                    }
                    _ => break,
                }
                current = parent;
            }
            if let (Some(top), false) = (top, under_menu_bar) {
                roots.push(top);
            }
        }
    }
    roots
}

/// Dialogs and floating panels of the app other than its focused window.
fn extra_windows(app: &Cf, focused: Option<&Cf>) -> Vec<Cf> {
    let mut roots = Vec::new();
    for window in element_list(attr(app, "AXWindows"), 12) {
        if focused.is_some_and(|f| unsafe { CFEqual(f.as_ptr(), window.as_ptr()) } != 0) {
            continue;
        }
        let subrole = attr_string(&window, "AXSubrole", 40).unwrap_or_default();
        if matches!(subrole.as_str(), "AXDialog" | "AXSystemDialog" | "AXFloatingWindow" | "AXSystemFloatingWindow") {
            roots.push(window);
            if roots.len() == 3 {
                break;
            }
        }
    }
    roots
}

fn focused_window(app: &Cf) -> Option<Cf> {
    attr(app, "AXFocusedWindow")
        .filter(is_ax_element)
        .or_else(|| attr(app, "AXMainWindow").filter(is_ax_element))
}

/// The focused window's title and (optionally) the elements of `scope`.
/// Requires Accessibility permission; returns an empty snapshot otherwise.
pub fn snapshot(
    target: Option<&TargetApp>,
    own_pid: i32,
    scope: ElementScope,
    want_elements: bool,
    max_elements: usize,
    budget: Duration,
) -> Snapshot {
    let deadline = Instant::now() + budget;
    let mut snap = Snapshot::default();
    let window = target.and_then(|t| focused_window(&t.element));
    if let Some(window) = &window {
        snap.window_title = attr_string(window, "AXTitle", LABEL_UNITS).map(clean).unwrap_or_default();
    }
    if want_elements && let Some(target) = target {
        snap.fullscreen = window.as_ref().and_then(|w| attr(w, "AXFullScreen")).and_then(|v| bool_from(v.as_ptr()));
        snap.windows = element_list(attr(&target.element, "AXWindows"), 64).len();
    }
    if !want_elements || max_elements == 0 {
        return snap;
    }
    let Some(attrs) = Attrs::new() else { return snap };
    // Collect a little more than asked for, so that trimming can favour real
    // controls over static text.
    let cap = max_elements.saturating_mul(3).clamp(max_elements, 1200);
    let mut walker = Walker {
        attrs: &attrs,
        deadline,
        cap,
        out: Vec::new(),
        visited: 0,
        truncated: false,
        cut: "",
        unanswered: 0,
        web_areas: 0,
        web_children: 0,
        address: String::new(),
    };

    match (scope, target) {
        (ElementScope::Window, Some(target)) => {
            // Whatever is open on top goes first, so it survives the budget.
            for menu in open_menus(&target.element) {
                walker.walk(menu, false, None, false);
            }
            for extra in extra_windows(&target.element, window.as_ref()) {
                walker.walk(extra, true, Some("window"), true);
            }
            if let Some(window) = window {
                walker.walk(window, true, None, true);
            }
        }
        (ElementScope::MenuBar, Some(target)) => {
            if let Some(bar) = attr(&target.element, "AXMenuBar").filter(is_ax_element) {
                walker.walk(bar, false, None, false);
            }
        }
        (ElementScope::System, _) => {
            let (dock, status) = system_surface_pids(own_pid);
            for pid in dock {
                if let Some(app) = Cf::owned(unsafe { AXUIElementCreateApplication(pid) }) {
                    walker.walk(app, false, None, false);
                }
            }
            for pid in status {
                let bar = Cf::owned(unsafe { AXUIElementCreateApplication(pid) })
                    .and_then(|app| attr(&app, "AXExtrasMenuBar"))
                    .filter(is_ax_element);
                if let Some(bar) = bar {
                    walker.walk(bar, false, None, false);
                }
            }
        }
        (_, None) => {}
    }

    snap.visited = walker.visited;
    snap.truncated = walker.truncated;
    snap.cut = walker.cut;
    snap.unanswered = walker.unanswered;
    snap.web_areas = walker.web_areas;
    snap.web_children = walker.web_children;
    snap.address = walker.address;
    snap.elements = walker.out;
    trim_to_budget(&mut snap.elements, max_elements, |e| e.role);
    snap
}

/// The control with keyboard focus in the target application, asked directly
/// (no tree walk). Its frame is zero-sized when the app does not report one.
pub fn focused_element(target: &TargetApp) -> Option<RawElement> {
    let el = attr(&target.element, "AXFocusedUIElement").filter(is_ax_element)?;
    let attrs = Attrs::new()?;
    let vals = copy_batch(&el, &attrs.batch, A_SELECTED + 1)?;
    let at = |i: isize| unsafe { CFArrayGetValueAtIndex(vals.as_ptr(), i) };
    let role = string_from(at(A_ROLE), 64).unwrap_or_default();
    let subrole = string_from(at(A_SUBROLE), 64).unwrap_or_default();
    let kind = normalise_role(&role, &subrole).unwrap_or("other");
    let frame = match (point_from(at(A_POSITION)), size_from(at(A_SIZE))) {
        (Some(p), Some(s)) => Rect { x: p.x, y: p.y, width: s.width, height: s.height },
        _ => Rect { x: 0.0, y: 0.0, width: 0.0, height: 0.0 },
    };
    let mut label = string_from(at(A_TITLE), LABEL_UNITS).map(clean).unwrap_or_default();
    if label.is_empty() {
        label = string_from(at(A_DESCRIPTION), LABEL_UNITS).map(clean).unwrap_or_default();
    }
    if label.is_empty() && kind == "textfield" {
        label = copy_attr(el.as_ptr(), &attrs.placeholder)
            .and_then(|v| string_from(v.as_ptr(), LABEL_UNITS))
            .map(clean)
            .unwrap_or_default();
    }
    // `reports_value` is false for secure fields: their value is never read.
    let value = if kind != "other" && reports_value(kind) { fetch_value(el.as_ptr(), &role, &attrs) } else { None };
    Some(RawElement {
        role: kind,
        label,
        value,
        frame,
        enabled: bool_from(at(A_ENABLED)).unwrap_or(true),
        focused: true,
        handle: None,
    })
}

/// Every enabled menu item of the app that has a key equivalent, as
/// (keys in `Action::Key` form, menu path). Reads the menu bar only; opens
/// nothing.
pub fn menu_shortcuts(target: &TargetApp) -> Vec<(String, String)> {
    const ROLE: isize = 0;
    const TITLE: isize = 1;
    const ENABLED: isize = 2;
    const CMD_CHAR: isize = 3;
    const CMD_VKEY: isize = 4;
    const CMD_GLYPH: isize = 5;
    const CMD_MODS: isize = 6;
    const CHILDREN: isize = 7;

    let deadline = Instant::now() + SHORTCUT_BUDGET;
    let mut out = Vec::new();
    let Some(bar) = attr(&target.element, "AXMenuBar").filter(is_ax_element) else { return out };
    let Some((batch, _names)) = attr_batch(&[
        "AXRole",
        "AXTitle",
        "AXEnabled",
        "AXMenuItemCmdChar",
        "AXMenuItemCmdVirtualKey",
        "AXMenuItemCmdGlyph",
        "AXMenuItemCmdModifiers",
        "AXChildren",
    ]) else {
        return out;
    };

    let mut stack: Vec<(Cf, String)> =
        element_list(attr(&bar, "AXChildren"), 40).into_iter().rev().map(|c| (c, String::new())).collect();
    let mut visited = 0;
    while let Some((el, path)) = stack.pop() {
        if visited >= MAX_MENU_NODES || out.len() >= MAX_SHORTCUTS || Instant::now() >= deadline {
            break;
        }
        visited += 1;
        let Some(vals) = copy_batch(&el, &batch, CHILDREN + 1) else { continue };
        let at = |i: isize| unsafe { CFArrayGetValueAtIndex(vals.as_ptr(), i) };
        let role = string_from(at(ROLE), 32).unwrap_or_default();
        let title = string_from(at(TITLE), LABEL_UNITS).map(clean).unwrap_or_default();

        let child_path = match role.as_str() {
            // The menu itself adds nothing to the path.
            "AXMenu" => path,
            "AXMenuBarItem" => title,
            "AXMenuItem" => {
                if title.is_empty() {
                    continue;
                }
                let full = if path.is_empty() { title } else { format!("{path} > {title}") };
                if bool_from(at(ENABLED)) != Some(false) {
                    let cmd_char = string_from(at(CMD_CHAR), 8);
                    let keys = shortcut_keys(
                        cmd_char.as_deref(),
                        i64_from(at(CMD_VKEY)),
                        i64_from(at(CMD_GLYPH)),
                        i64_from(at(CMD_MODS)).unwrap_or(0),
                    );
                    if let Some(keys) = keys {
                        out.push((keys, full.clone()));
                    }
                }
                full
            }
            _ => continue,
        };
        let children = at(CHILDREN);
        if is_array(children) {
            unsafe {
                for i in (0..CFArrayGetCount(children)).rev() {
                    if let Some(child) = Cf::retained(CFArrayGetValueAtIndex(children, i)) {
                        stack.push((child, child_path.clone()));
                    }
                }
            }
        }
    }
    out
}

/// Result of asking a control to press itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    /// The application confirmed the press.
    Done,
    /// The press was sent but the application did not answer in time, which
    /// is normal when it opens a menu or a dialog. It must NOT be repeated
    /// with a click: that could act twice.
    Unconfirmed,
    /// Certainly not pressed (no such action, stale or moved element).
    NotPerformed,
}

/// How an `AXUIElementPerformAction` error code is to be understood.
pub fn classify_press_error(err: i32) -> Press {
    match err {
        0 => Press::Done,
        // kAXErrorCannotComplete, kAXErrorFailure: the message may well have
        // been acted on.
        -25204 | -25200 => Press::Unconfirmed,
        _ => Press::NotPerformed,
    }
}

/// Press a control through accessibility, if it still is where the last
/// observation saw it (`expected`, global points) and offers a press action.
pub fn press(el: &Cf, expected: &Rect) -> Press {
    let mut raw: CFArrayRef = std::ptr::null();
    if unsafe { AXUIElementCopyActionNames(el.as_ptr(), &mut raw) } != 0 {
        return Press::NotPerformed;
    }
    let Some(names) = Cf::owned(raw) else { return Press::NotPerformed };
    let offered: Vec<String> = unsafe {
        (0..CFArrayGetCount(names.as_ptr()))
            .filter_map(|i| string_from(CFArrayGetValueAtIndex(names.as_ptr(), i), 40))
            .collect()
    };
    let Some(action) = ["AXPress", "AXPick"].into_iter().find(|a| offered.iter().any(|o| o == a)) else {
        return Press::NotPerformed;
    };
    // Stale or moved: let the caller click the coordinates instead.
    let position = attr(el, "AXPosition").and_then(|v| point_from(v.as_ptr()));
    let size = attr(el, "AXSize").and_then(|v| size_from(v.as_ptr()));
    let (Some(p), Some(s)) = (position, size) else { return Press::NotPerformed };
    let moved = (p.x - expected.x).abs() > 3.0
        || (p.y - expected.y).abs() > 3.0
        || (s.width - expected.width).abs() > 3.0
        || (s.height - expected.height).abs() > 3.0;
    if moved || attr(el, "AXEnabled").and_then(|v| bool_from(v.as_ptr())) == Some(false) {
        return Press::NotPerformed;
    }
    classify_press_error(unsafe { AXUIElementPerformAction(el.as_ptr(), cfstr(action).as_ptr()) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn press_errors_never_cause_a_double_action() {
        assert_eq!(classify_press_error(0), Press::Done);
        // Timed out or failed vaguely: might have happened, so no fallback click.
        assert_eq!(classify_press_error(-25204), Press::Unconfirmed);
        assert_eq!(classify_press_error(-25200), Press::Unconfirmed);
        // Definitely did not happen: safe to click instead.
        for err in [-25201, -25202, -25205, -25206, -25208, -25211] {
            assert_eq!(classify_press_error(err), Press::NotPerformed, "{err}");
        }
    }

    /// Reads the window list only: no permission needed, nothing is changed.
    #[test]
    fn window_list_queries_do_not_need_permission() {
        let own = std::process::id() as i32;
        let front = front_window(own, None);
        let (dock, status) = system_surface_pids(own);
        println!(
            "front app: {:?}, bounds: {:?}; dock pids: {dock:?}; status-item pids: {status:?}",
            front.as_ref().map(|f| f.app.as_str()),
            front.as_ref().and_then(|f| f.bounds)
        );
        assert!(front_window(own, Some(-1)).is_none());
    }
}
