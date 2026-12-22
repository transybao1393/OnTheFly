//! Launching things through the Windows shell: applications by name, http(s)
//! URLs and the microphone privacy page.
//!
//! Nothing here ever builds a command line. Applications are resolved against
//! the system's own list of installed apps (the `AppsFolder` shell folder,
//! which is what the Start menu shows) and launched by item identity; the
//! caller has already validated names and URLs (`logic::validate_*`).
//!
//! Shell calls want a single-threaded COM apartment, so each launch runs on
//! its own short-lived thread instead of the (multi-threaded) worker.

use std::ffi::c_void;

use onthefly_types::DesktopError;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, KF_FLAG_DEFAULT, SEE_MASK_FLAG_NO_UI,
    SEE_MASK_INVOKEIDLIST, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, SHGetIDListFromObject, SHGetKnownFolderItem, SIGDN,
    SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetForegroundWindow, GetWindow, GetWindowTextLengthW, IsIconic, IsWindowVisible,
    SW_RESTORE, SW_SHOWNORMAL, SetForegroundWindow, ShowWindow,
};
use windows::core::{BOOL, PCWSTR, w};

use super::platform;
use super::window::process_path;
use crate::logic;

/// Installed applications looked at when resolving a name.
const MAX_APPS: usize = 4000;

/// COM single-threaded apartment for the current thread, left on drop.
struct Apartment;

impl Apartment {
    fn enter() -> Result<Self, DesktopError> {
        // SAFETY: balanced by CoUninitialize in Drop, on the same thread.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        if hr.is_err() { Err(platform("could not initialise COM", hr.message())) } else { Ok(Self) }
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: pairs with the successful CoInitializeEx in `enter`.
        unsafe { CoUninitialize() };
    }
}

/// Run `work` inside a fresh single-threaded apartment and wait for it.
fn on_shell_thread<T, F>(work: F) -> Result<T, DesktopError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, DesktopError> + Send + 'static,
{
    std::thread::Builder::new()
        .name("onthefly-shell".into())
        .spawn(move || {
            super::make_thread_dpi_aware();
            let _apartment = Apartment::enter()?;
            work()
        })
        .map_err(|e| platform("could not start a shell thread", e))?
        .join()
        .map_err(|_| DesktopError::Platform("the shell thread failed".into()))?
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Ask the shell to open `target` (a URL, a URI or an executable name) with
/// its default handler. `target` is passed as a single item, never as a
/// command line, and no parameters are ever supplied.
fn shell_open(target: &str) -> windows::core::Result<()> {
    let file = wide(target);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        // NOASYNC: this thread ends right after the call. NO_UI: failures
        // come back as errors instead of a dialog nobody is there to read.
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: w!("open"),
        lpFile: PCWSTR(file.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: `info` is fully initialised and `file` outlives the call.
    unsafe { ShellExecuteExW(&mut info) }
}

pub fn open_url(url: &str) -> Result<(), DesktopError> {
    let url = url.to_string();
    on_shell_thread(move || shell_open(&url).map_err(|e| platform("could not open the URL", e)))
}

/// Fire and forget: called from a synchronous trait method that must not block.
pub fn open_microphone_settings() {
    let spawned = std::thread::Builder::new().name("onthefly-shell".into()).spawn(|| {
        let Ok(_apartment) = Apartment::enter() else { return };
        if let Err(e) = shell_open("ms-settings:privacy-microphone") {
            tracing::warn!("could not open the microphone privacy settings: {e}");
        }
    });
    if let Err(e) = spawned {
        tracing::warn!("could not start a shell thread: {e}");
    }
}

/// Focus the application if it has a window, otherwise launch it.
/// `name` has passed `logic::validate_app_name`.
pub fn open_app(name: &str) -> Result<String, DesktopError> {
    if let Some(hwnd) = find_window(name)
        && focus(hwnd) {
            return Ok(format!("Focused {name}"));
        }
        // Windows refused the focus change (its foreground lock). Launching
        // normally brings the running application forward instead.
    let query = name.to_string();
    let launched = on_shell_thread(move || launch(&query))?;
    Ok(format!("Opened {launched}"))
}

// ------------------------------------------------------ existing windows

struct WindowSearch<'a> {
    query: &'a str,
    found: Option<HWND>,
}

unsafe extern "system" fn enum_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` is the `&mut WindowSearch` passed to EnumWindows by
    // `find_window`, which outlives the enumeration.
    let search = unsafe { &mut *(lparam.0 as *mut WindowSearch<'_>) };
    // SAFETY: plain queries on a window handle supplied by the system.
    let is_app_window = unsafe {
        IsWindowVisible(hwnd).as_bool() && GetWindow(hwnd, GW_OWNER).is_err() && GetWindowTextLengthW(hwnd) > 0
    };
    if is_app_window
        && let Some(path) = process_path(hwnd)
            && logic::exe_matches(search.query, logic::exe_stem(&path)) {
                search.found = Some(hwnd);
                return BOOL(0); // stop
            }
    BOOL(1)
}

/// Topmost visible main window whose executable is named like `name`.
fn find_window(name: &str) -> Option<HWND> {
    let mut search = WindowSearch { query: name, found: None };
    // SAFETY: the callback only uses `search` during this call. Stopping the
    // enumeration early is reported as an error, which is expected.
    unsafe {
        let _ = EnumWindows(Some(enum_window), LPARAM(&mut search as *mut WindowSearch<'_> as isize));
    }
    search.found
}

fn focus(hwnd: HWND) -> bool {
    // SAFETY: plain window calls; a stale handle just makes them fail.
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
        GetForegroundWindow() == hwnd
    }
}

// ------------------------------------------------------------- launching

/// Launch by name. Returns the name of what was launched.
fn launch(name: &str) -> Result<String, DesktopError> {
    match find_installed(name) {
        Ok(Some((display_name, item))) => {
            launch_item(&item).map_err(|e| platform(&format!("could not open {display_name}"), e))?;
            return Ok(display_name);
        }
        Ok(None) => {}
        Err(e) => tracing::debug!("could not list installed applications: {e}"),
    }
    // Not in the Start menu: let the shell look the program up by its
    // executable name (registered "App Paths" and the search path).
    let exe = format!("{}.exe", logic::strip_exe(name));
    match shell_open(&exe) {
        Ok(()) => Ok(name.to_string()),
        Err(_) => Err(DesktopError::Platform(format!("no installed application matches \"{name}\""))),
    }
}

/// Read a shell item's name and free the string the shell allocated.
fn item_name(item: &IShellItem, kind: SIGDN) -> Option<String> {
    // SAFETY: on success the shell returns a NUL-terminated string that we
    // own and must free with CoTaskMemFree.
    unsafe {
        let raw = item.GetDisplayName(kind).ok()?;
        if raw.is_null() {
            return None;
        }
        let text = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0 as *const c_void));
        text
    }
}

/// Best match for `name` among the installed applications.
fn find_installed(name: &str) -> windows::core::Result<Option<(String, IShellItem)>> {
    let mut names: Vec<String> = Vec::new();
    let mut items: Vec<IShellItem> = Vec::new();
    // SAFETY: COM is initialised on this thread (see `on_shell_thread`); the
    // out buffer for Next is a valid one-element slice.
    unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
        let apps: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
        while items.len() < MAX_APPS {
            let mut slot: [Option<IShellItem>; 1] = [None];
            let mut fetched = 0u32;
            // S_FALSE (nothing left) is a success code: check the count.
            if apps.Next(&mut slot, Some(&mut fetched)).is_err() || fetched == 0 {
                break;
            }
            let Some(item) = slot[0].take() else { break };
            if let Some(display_name) = item_name(&item, SIGDN_NORMALDISPLAY) {
                names.push(display_name);
                items.push(item);
            }
        }
    }
    Ok(logic::best_app_match(name, &names).map(|i| (names.swap_remove(i), items.swap_remove(i))))
}

/// Launch an item of the applications folder the way a double-click would.
fn launch_item(item: &IShellItem) -> windows::core::Result<()> {
    // SAFETY: the ID list returned by the shell is valid until we free it,
    // which happens after ShellExecuteExW has returned.
    let by_identity = unsafe {
        let id_list = SHGetIDListFromObject(item)?;
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_INVOKEIDLIST | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
            lpIDList: id_list as *mut c_void,
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        let result = ShellExecuteExW(&mut info);
        CoTaskMemFree(Some(id_list as *const c_void));
        result
    };
    if by_identity.is_ok() {
        return by_identity;
    }
    // Second route: the item's application id, as reported by the system
    // (never text from the caller), through the shell's apps namespace.
    match item_name(item, SIGDN_PARENTRELATIVEPARSING) {
        Some(app_id) if !app_id.is_empty() => shell_open(&format!("shell:AppsFolder\\{app_id}")),
        _ => by_identity,
    }
}
