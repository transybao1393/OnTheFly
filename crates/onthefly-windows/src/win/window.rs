//! Top-level windows: which one the user is working in, what lies on top of
//! it, and the system's own surfaces. Plain Win32 queries, all cheap.

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, FindWindowW, GA_ROOTOWNER, GW_HWNDNEXT, GW_OWNER, GetAncestor, GetClassNameW,
    GetForegroundWindow, GetWindow, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
    IsWindowVisible,
};
use windows::core::{BOOL, PCWSTR, PWSTR, w};

use crate::logic::{self, SurfaceKind};

/// Transient surfaces looked at per observation.
const MAX_SURFACES: usize = 8;
/// Taskbars looked at in the system scope (one per monitor).
const MAX_TASKBARS: usize = 8;

pub fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: `pid` is a valid out pointer.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

/// The window the user is working in: the foreground window, or, when that
/// is one of OnTheFly's own (its bar has focus), the next application window
/// below it. May be null.
pub fn frontmost_window() -> HWND {
    // SAFETY: plain window queries; null and stale handles are handled.
    unsafe {
        let foreground = GetForegroundWindow();
        let own = GetCurrentProcessId();
        if foreground.is_invalid() || window_pid(foreground) != own {
            return foreground;
        }
        let mut next = GetWindow(foreground, GW_HWNDNEXT);
        // Bounded: a Z-order walk is normally a few dozen windows.
        for _ in 0..512 {
            let Ok(hwnd) = next else { break };
            if IsWindowVisible(hwnd).as_bool()
                && window_pid(hwnd) != own
                && GetWindow(hwnd, GW_OWNER).is_err()
                && GetWindowTextLengthW(hwnd) > 0
                && !is_cloaked(hwnd)
            {
                return hwnd;
            }
            next = GetWindow(hwnd, GW_HWNDNEXT);
        }
        HWND::default()
    }
}

/// Application name (executable file stem, e.g. "chrome") and window title.
pub fn window_info(hwnd: HWND) -> (String, String) {
    if hwnd.is_invalid() {
        return (String::new(), String::new());
    }
    let mut buf = [0u16; 512];
    // SAFETY: `buf` is a valid, writable buffer; the length is taken from it.
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) }.clamp(0, buf.len() as i32) as usize;
    let title = logic::clean_text(&String::from_utf16_lossy(&buf[..n]), 200);
    let app = process_path(hwnd).map(|p| logic::exe_stem(&p).to_string()).unwrap_or_default();
    (app, title)
}

/// Full path of the executable that owns `hwnd`, if we are allowed to ask.
pub fn process_path(hwnd: HWND) -> Option<String> {
    let pid = window_pid(hwnd);
    if pid == 0 {
        return None;
    }
    // SAFETY: the handle is closed below; the buffer and its length match.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let result = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(process);
        result.ok()?;
        Some(String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())]))
    }
}

pub fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    // SAFETY: `buf` is a valid, writable buffer; the length is taken from it.
    let n = unsafe { GetClassNameW(hwnd, &mut buf) }.clamp(0, buf.len() as i32) as usize;
    String::from_utf16_lossy(&buf[..n])
}

/// Window rectangle in physical pixels (the thread is DPI aware).
pub fn window_rect(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    // SAFETY: `rect` is a valid out pointer.
    unsafe { GetWindowRect(hwnd, &mut rect) }.ok().map(|()| rect)
}

/// "Visible" windows that the compositor is hiding (suspended store apps,
/// windows on another virtual desktop).
fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: the out buffer is a u32 and its size is passed.
    let result = unsafe {
        DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, size_of::<u32>() as u32)
    };
    result.is_ok() && cloaked != 0
}

/// A window to list elements from, besides the foreground window.
#[derive(Clone, Copy)]
pub struct Surface {
    pub hwnd: HWND,
    pub kind: SurfaceKind,
}

struct SurfaceSearch {
    foreground: HWND,
    foreground_pid: u32,
    own_pid: u32,
    found: Vec<Surface>,
}

unsafe extern "system" fn enum_surface(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` is the `&mut SurfaceSearch` passed to EnumWindows by
    // `transient_surfaces`, which outlives the enumeration.
    let search = unsafe { &mut *(lparam.0 as *mut SurfaceSearch) };
    // Windows are enumerated top to bottom: everything after the foreground
    // window is underneath it.
    if hwnd == search.foreground || search.found.len() >= MAX_SURFACES {
        return BOOL(0);
    }
    // SAFETY: plain queries on a window handle supplied by the system.
    let visible = unsafe { IsWindowVisible(hwnd) }.as_bool();
    let pid = window_pid(hwnd);
    if !visible || pid == search.own_pid || is_cloaked(hwnd) {
        return BOOL(1);
    }
    let has_area = window_rect(hwnd).is_some_and(|r| r.right - r.left > 1 && r.bottom - r.top > 1);
    if !has_area {
        return BOOL(1);
    }
    // SAFETY: as above.
    let owned = unsafe { GetAncestor(hwnd, GA_ROOTOWNER) } == search.foreground;
    if let Some(kind) = logic::surface_kind(&class_name(hwnd), pid == search.foreground_pid, owned) {
        search.found.push(Surface { hwnd, kind });
    }
    BOOL(1)
}

/// Menus, pop-ups, drop-downs and dialogs that are open on top of
/// `foreground`: separate top-level windows the user sees as part of it.
/// Topmost first.
pub fn transient_surfaces(foreground: HWND) -> Vec<Surface> {
    if foreground.is_invalid() {
        return Vec::new();
    }
    let mut search = SurfaceSearch {
        foreground,
        foreground_pid: window_pid(foreground),
        // SAFETY: no preconditions.
        own_pid: unsafe { GetCurrentProcessId() },
        found: Vec::new(),
    };
    // SAFETY: the callback only uses `search` during this call. Stopping the
    // enumeration early is reported as an error, which is expected.
    unsafe {
        let _ = EnumWindows(Some(enum_surface), LPARAM(&mut search as *mut SurfaceSearch as isize));
    }
    search.found
}

/// The taskbar of every monitor (Start button, task buttons, notification
/// area).
pub fn system_surfaces() -> Vec<Surface> {
    let mut out = Vec::new();
    // SAFETY: class names are valid literals; a missing window is an error
    // result, not undefined behaviour.
    unsafe {
        if let Ok(main) = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) {
            out.push(Surface { hwnd: main, kind: SurfaceKind::Window });
        }
        let mut after: Option<HWND> = None;
        while out.len() < MAX_TASKBARS {
            match FindWindowExW(None, after, w!("Shell_SecondaryTrayWnd"), PCWSTR::null()) {
                Ok(hwnd) => {
                    out.push(Surface { hwnd, kind: SurfaceKind::Window });
                    after = Some(hwnd);
                }
                Err(_) => break,
            }
        }
    }
    out
}
