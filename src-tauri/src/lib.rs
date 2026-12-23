//! The OnTheFly desktop shell: owns the windows, tray and global shortcuts,
//! and wires the core crates to the web UI. The command and event names here
//! are the contract in `src/api.ts`.

mod bridge;
mod focus;
mod layer;
mod overlay;
mod own;
mod tcc;
mod trace;

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use onthefly_agent::{
    AnthropicProvider, ClaudeCodeProvider, McpServerHandle, OpenAiProvider, Provider, claude_mcp_add_command, find_claude,
    start_mcp_server,
};
use onthefly_control::{GuardConfig, GuardedDesktop};
use onthefly_types::{
    Backend, Desktop, EventSink, Lang, PermissionKind, ProviderKind, SessionEvent, SessionStatus, Settings, VoiceModelInfo,
};
use onthefly_voice::{MicPermission, VoiceEngine, VoiceError};
use serde::Serialize;
use tauri::menu::{Menu, MenuItem};
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};
use tokio_util::sync::CancellationToken;

use bridge::{BAR, UiConfirmer, UiSink};

const SETTINGS: &str = "settings";
const KEYRING_SERVICE: &str = "dev.onthefly.app";
const KEYRING_USER: &str = "anthropic-api-key";
const KEYRING_USER_OPENAI: &str = "openai-api-key";
const DEFAULT_VOICE_MODEL: &str = "large-v3-turbo";
/// Loudest sample below this (of 1.0) means the microphone delivered nothing.
const SILENT_PEAK: f32 = 0.001;

struct Hotkeys {
    bar: Option<Shortcut>,
    talk: Option<Shortcut>,
}

pub(crate) struct Shell {
    settings: Mutex<Settings>,
    desktop: Arc<GuardedDesktop>,
    sink: Arc<UiSink>,
    confirmer: Arc<UiConfirmer>,
    voice: VoiceEngine,
    mcp_token: String,
    mcp: Mutex<Option<McpServerHandle>>,
    /// The run in progress, if any: its id and the handle that cancels it.
    run: Mutex<Option<(String, CancellationToken)>>,
    hotkeys: Mutex<Hotkeys>,
    /// The application that was in front before the bar took focus.
    previous_app: Mutex<Option<isize>>,
    /// Where shortcuts learned from application menus are remembered.
    shortcuts_file: std::path::PathBuf,
    /// The automatic first-launch voice model download, while it runs.
    voice_setup: Mutex<Option<VoiceSetup>>,
    /// The talk shortcut is down. Opening the microphone takes most of a
    /// second, so "held" cannot be read from "is recording".
    talk_held: std::sync::atomic::AtomicBool,
    /// Set from the talk key going down until the microphone has opened (or
    /// failed to), so that a release which arrives in the meantime waits for
    /// the recording it has to end.
    talk_opening: std::sync::atomic::AtomicBool,
    /// Counts recordings; a live-text task stops when this moves on.
    live_text: std::sync::atomic::AtomicU64,
    /// Counts bar drags; a drag loop stops when this moves on.
    bar_drag: std::sync::atomic::AtomicU64,
    /// Where the user last dragged the bar (physical pixels), and whether
    /// that still needs writing to disk.
    bar_position: Mutex<(Option<(i32, i32)>, bool)>,
    /// The bar is shown as a quick box hanging under the menu bar icon
    /// (the tray icon on Windows) instead of at its own place on screen.
    bar_quick: AtomicBool,
    /// Where the bar was on screen before it became a quick box.
    bar_home: Mutex<Option<(i32, i32)>>,
}

struct VoiceSetup {
    id: String,
    received: u64,
    total: u64,
    cancel: CancellationToken,
}

type Shared<'a> = State<'a, Arc<Shell>>;

fn make_backend() -> Result<Arc<dyn Backend>, String> {
    #[cfg(target_os = "macos")]
    {
        onthefly_macos::MacBackend::new().map(|b| Arc::new(b) as Arc<dyn Backend>).map_err(|e| e.to_string())
    }
    #[cfg(target_os = "windows")]
    {
        onthefly_windows::WindowsBackend::new().map(|b| Arc::new(b) as Arc<dyn Backend>).map_err(|e| e.to_string())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Err("OnTheFly supports macOS and Windows in this version.".into())
    }
}

/// Beside the remembered shortcuts: what the model has noted about sites
/// and applications the built-in table does not have.
fn places_file(shortcuts_file: &std::path::Path) -> std::path::PathBuf {
    shortcuts_file.with_file_name("places.json")
}

fn guard_config(settings: &Settings, shortcuts_file: &std::path::Path) -> GuardConfig {
    GuardConfig {
        confirm_mode: settings.confirm_mode,
        blocked_apps: settings.blocked_apps.clone(),
        language: lang_of(settings),
        pointer_mode: settings.pointer_mode,
        custom_shortcuts: settings.custom_shortcuts.clone(),
        shortcuts_file: Some(shortcuts_file.to_path_buf()),
        places_file: Some(places_file(shortcuts_file)),
    }
}

// ---------------------------------------------------------------- language

/// The interface language: the user's setting, or the system language.
/// The interface language. An explicit choice wins; left on automatic it
/// follows the language the user speaks to OnTheFly (someone who chose
/// Vietnamese for voice wants Vietnamese text), and only then the system.
fn lang_of(settings: &Settings) -> Lang {
    let system = sys_locale::get_locale().unwrap_or_default();
    let fallback = match settings.voice_language.as_str() {
        spoken @ ("vi" | "en" | "ja") => spoken,
        _ => system.as_str(),
    };
    Lang::resolve(&settings.ui_language, fallback)
}

fn current_lang(shell: &Shell) -> Lang {
    lang_of(&shell.settings.lock().unwrap())
}

/// Pick the text for `lang`. Every message the shell shows has both.
fn t(lang: Lang, en: &str, vi: &str, ja: &str) -> String {
    match lang {
        Lang::En => en.to_string(),
        Lang::Vi => vi.to_string(),
        Lang::Ja => ja.to_string(),
    }
}

/// Voice errors the user is likely to meet, in their language.
fn voice_message(lang: Lang, error: &VoiceError) -> String {
    if lang == Lang::En {
        return error.to_string();
    }
    if lang == Lang::Ja {
        return match error {
            VoiceError::ModelNotDownloaded(id) => {
                format!("音声モデル {id} はまだダウンロードされていません。OnTheFly の設定でダウンロードしてください。")
            }
            VoiceError::NoMicrophone => "マイクが見つかりません。".into(),
            VoiceError::PermissionDenied => {
                "OnTheFly にマイクの使用が許可されていません。システムのプライバシー設定で許可してください。".into()
            }
            VoiceError::Download(detail) => format!("ダウンロードに失敗しました: {detail}"),
            VoiceError::ChecksumMismatch { .. } => {
                "ダウンロードしたモデルファイルが壊れていたため削除しました。もう一度ダウンロードしてください。".into()
            }
            other => other.to_string(),
        };
    }
    match error {
        VoiceError::ModelNotDownloaded(id) => {
            format!("Mô hình giọng nói {id} chưa được tải về. Hãy tải trong phần Cài đặt của OnTheFly.")
        }
        VoiceError::NoMicrophone => "Không tìm thấy micrô nào.".into(),
        VoiceError::PermissionDenied => {
            "OnTheFly chưa được phép dùng micrô. Hãy cấp quyền trong phần quyền riêng tư của hệ thống.".into()
        }
        VoiceError::Download(detail) => format!("Tải về thất bại: {detail}"),
        VoiceError::ChecksumMismatch { .. } => "Tệp mô hình tải về bị hỏng và đã được xóa. Hãy tải lại.".into(),
        other => other.to_string(),
    }
}

fn tray_menu(app: &AppHandle, lang: Lang) -> tauri::Result<Menu<tauri::Wry>> {
    let item = |id: &str, en: &str, vi: &str, ja: &str| MenuItem::with_id(app, id, t(lang, en, vi, ja), true, None::<&str>);
    let show = item("show", "Open on screen", "Mở trên màn hình", "画面に表示")?;
    let talk = item("talk", "Open on screen and talk", "Mở trên màn hình và nói", "画面に表示して話す")?;
    let hide = item("hide", "Hide OnTheFly", "Ẩn OnTheFly", "OnTheFly を隠す")?;
    let stop = item("stop", "Stop what it is doing", "Dừng việc đang làm", "実行中の操作を停止")?;
    let settings = item("settings", "Settings…", "Cài đặt…", "設定…")?;
    let quit = item("quit", "Quit OnTheFly", "Thoát OnTheFly", "OnTheFly を終了")?;
    Menu::with_items(app, &[&show, &talk, &hide, &stop, &settings, &quit])
}

/// Which saved key: Anthropic's, or the one for the OpenAI-compatible server.
fn key_entry(openai: bool) -> Result<keyring::Entry, String> {
    let user = if openai { KEYRING_USER_OPENAI } else { KEYRING_USER };
    keyring::Entry::new(KEYRING_SERVICE, user).map_err(|e| e.to_string())
}

fn read_key(openai: bool) -> Option<String> {
    key_entry(openai).ok()?.get_password().ok().filter(|key| !key.is_empty())
}

fn save_key(openai: bool, key: &str) -> Result<(), String> {
    let entry = key_entry(openai)?;
    let key = key.trim();
    if key.is_empty() {
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    } else {
        entry.set_password(key).map_err(|e| e.to_string())
    }
}

// ---------------------------------------------------------------- windows

fn show_bar(app: &AppHandle, shell: &Shell, take_focus: bool) {
    let Some(bar) = app.get_webview_window(BAR) else { return };
    if take_focus
        && let Some(front) = focus::frontmost() {
            *shell.previous_app.lock().unwrap() = Some(front);
        }
    let _ = bar.show();
    own::bar_visible(true);
    if take_focus {
        let _ = bar.set_focus();
        let _ = app.emit_to(BAR, "bar://shown", ());
    }
}

/// Write the bar's position to disk if the user moved it since the last save.
/// Called when the bar hides and at quit, never while it is being dragged.
fn save_bar_position(app: &AppHandle, shell: &Shell) {
    let mut state = shell.bar_position.lock().unwrap();
    if let (Some(position), true) = *state {
        bridge::store_bar_position(app, position);
        state.1 = false;
    }
}

/// Put the bar back where the user left it, as long as that spot is still on
/// a connected monitor (monitors get unplugged).
fn restore_bar_position(app: &AppHandle) {
    let (Some(bar), Some((x, y))) = (app.get_webview_window(BAR), bridge::load_bar_position(app)) else { return };
    let Ok(monitors) = bar.available_monitors() else { return };
    let visible = monitors.iter().any(|monitor| {
        let (origin, size) = (monitor.position(), monitor.size());
        // The grip is at the bar's top-left, so that corner must be reachable.
        x >= origin.x
            && x < origin.x + size.width as i32 - 80
            && y >= origin.y
            && y < origin.y + size.height as i32 - 40
    });
    if visible {
        let _ = bar.set_position(tauri::PhysicalPosition::new(x, y));
    }
}

/// Show the bar as a quick box right under the icon that was clicked in the
/// menu bar (above it for a tray at the bottom of the screen), ready to type
/// or talk. Its own place on screen is remembered for "open on screen".
/// Draws the menu bar mark's ring white on a dark menu bar and black on a
/// light one; the dot stays red. The menu bar's shade follows the wallpaper
/// as well as the system theme, so it is read from the icon's own button
/// rather than from the theme: at start, when the theme changes, and on a
/// click on the icon.
#[cfg(target_os = "macos")]
fn match_menu_bar(app: &AppHandle) {
    let app = app.clone();
    // Off the calling thread: reading the icon waits for the main thread.
    std::thread::spawn(move || {
        // Give a freshly made icon, or a theme change, a moment to settle.
        std::thread::sleep(Duration::from_millis(400));
        let Some(tray) = app.tray_by_id("main") else { return };
        let dark = tray.with_inner_tray_icon(|inner| {
            use objc2::msg_send;
            use objc2::runtime::AnyObject;
            let Some(item) = inner.ns_status_item() else { return true };
            let item = objc2::rc::Retained::as_ptr(&item) as *const AnyObject;
            // SAFETY: on the main thread, with a live status item; every
            // object is checked for nil before it is used.
            unsafe {
                let button: *mut AnyObject = msg_send![item, button];
                if button.is_null() {
                    return true;
                }
                let appearance: *mut AnyObject = msg_send![button, effectiveAppearance];
                if appearance.is_null() {
                    return true;
                }
                let name: *mut AnyObject = msg_send![appearance, name];
                if name.is_null() {
                    return true;
                }
                let text: *const std::ffi::c_char = msg_send![name, UTF8String];
                text.is_null() || std::ffi::CStr::from_ptr(text).to_string_lossy().contains("Dark")
            }
        });
        let dark = dark.unwrap_or(true);
        static SHOWN_DARK: AtomicBool = AtomicBool::new(true);
        if SHOWN_DARK.swap(dark, Ordering::SeqCst) == dark {
            return;
        }
        ui_trace(format!("menu bar icon: for a {} menu bar", if dark { "dark" } else { "light" }));
        let image = if dark { tauri::include_image!("icons/tray-dark.png") } else { tauri::include_image!("icons/tray-light.png") };
        let _ = tray.set_icon(Some(image));
    });
}

#[cfg(not(target_os = "macos"))]
fn match_menu_bar(_app: &AppHandle) {}

fn show_quick(app: &AppHandle, shell: &Shell, icon: tauri::Rect) {
    let Some(bar) = app.get_webview_window(BAR) else { return };
    let scale = bar.scale_factor().unwrap_or(1.0);
    let at = icon.position.to_physical::<f64>(scale);
    let icon_size = icon.size.to_physical::<f64>(scale);
    let size = bar.outer_size().map(|s| (s.width as f64, s.height as f64)).unwrap_or((720.0 * scale, 130.0 * scale));
    if !shell.bar_quick.swap(true, Ordering::SeqCst)
        && let Ok(home) = bar.outer_position()
    {
        *shell.bar_home.lock().unwrap() = Some((home.x, home.y));
    }
    let centre = at.x + icon_size.width / 2.0;
    let mut x = centre - size.0 / 2.0;
    let mut y = at.y + icon_size.height;
    let mut above = false;
    // Keep the whole box on the monitor the icon is on.
    if let Ok(monitors) = bar.available_monitors()
        && let Some(monitor) = monitors.iter().find(|m| {
            let (origin, extent) = (m.position(), m.size());
            centre >= origin.x as f64 && centre < origin.x as f64 + extent.width as f64
                && at.y >= origin.y as f64 && at.y < origin.y as f64 + extent.height as f64
        })
    {
        let (origin, extent) = (monitor.position(), monitor.size());
        let margin = 8.0 * scale;
        let (left, right) = (origin.x as f64 + margin, origin.x as f64 + extent.width as f64 - size.0 - margin);
        x = x.clamp(left, right.max(left));
        // A tray at the bottom: the box goes above the icon.
        if y + size.1 > origin.y as f64 + extent.height as f64 {
            y = at.y - size.1;
            above = true;
        }
    }
    let _ = bar.set_position(tauri::PhysicalPosition::new(x.round() as i32, y.round() as i32));
    // Where the icon is along the box, for the small triangle that points at it.
    let _ = app.emit_to(BAR, "bar://quick", Some(serde_json::json!({ "x": (centre - x.round()) / scale, "above": above })));
    show_bar(app, shell, true);
}

/// Show the bar at its own place on screen, where the user last left it.
fn show_on_screen(app: &AppHandle, shell: &Shell) {
    if shell.bar_quick.swap(false, Ordering::SeqCst)
        && let Some(bar) = app.get_webview_window(BAR)
    {
        let home = shell.bar_home.lock().unwrap().take();
        match home {
            Some((x, y)) => {
                let _ = bar.set_position(tauri::PhysicalPosition::new(x, y));
            }
            None => restore_bar_position(app),
        }
        let _ = app.emit_to(BAR, "bar://quick", None::<()>);
    }
    show_bar(app, shell, true);
}

/// Is the primary mouse button down right now? `None` where we cannot tell.
fn primary_button_down() -> Option<bool> {
    #[cfg(target_os = "macos")]
    {
        use objc2::{class, msg_send};
        // SAFETY: a class property that only reads the current button state.
        let buttons: usize = unsafe { msg_send![class!(NSEvent), pressedMouseButtons] };
        Some(buttons & 1 != 0)
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// The pointer went down on one of the bar's drag areas: keep the bar under
/// the pointer until the button comes up. Following the pointer ourselves is
/// steadier than asking the system to start a window drag from the page.
#[tauri::command]
fn bar_drag_start(app: AppHandle, shell: Shared) {
    let Some(bar) = app.get_webview_window(BAR) else { return };
    let (Ok(cursor), Ok(origin)) = (app.cursor_position(), bar.outer_position()) else { return };
    let offset = (cursor.x - origin.x as f64, cursor.y - origin.y as f64);
    let drag = shell.bar_drag.fetch_add(1, Ordering::SeqCst) + 1;
    // Dragged away from the icon, the quick box becomes the bar on screen,
    // and where it is dropped is its place from now on.
    if shell.bar_quick.swap(false, Ordering::SeqCst) {
        *shell.bar_home.lock().unwrap() = None;
        let _ = app.emit_to(BAR, "bar://quick", None::<()>);
    }
    let shell = shell.inner().clone();
    tauri::async_runtime::spawn(async move {
        let began = std::time::Instant::now();
        let mut last = (origin.x, origin.y);
        // Runs only while a drag is in progress; a minute is a backstop.
        while shell.bar_drag.load(Ordering::SeqCst) == drag && began.elapsed() < Duration::from_secs(60) {
            if primary_button_down() == Some(false) {
                break;
            }
            if let Ok(cursor) = app.cursor_position() {
                let next = ((cursor.x - offset.0).round() as i32, (cursor.y - offset.1).round() as i32);
                if next != last {
                    last = next;
                    let _ = bar.set_position(tauri::PhysicalPosition::new(next.0, next.1));
                }
            }
            tokio::time::sleep(Duration::from_millis(8)).await;
        }
    });
}

#[tauri::command]
fn bar_drag_end(shell: Shared) {
    shell.bar_drag.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

fn toggle_bar(app: &AppHandle, shell: &Shell) {
    let Some(bar) = app.get_webview_window(BAR) else { return };
    let visible = bar.is_visible().unwrap_or(false);
    let focused = bar.is_focused().unwrap_or(false);
    if visible && focused {
        let _ = bar.hide();
        own::bar_visible(false);
        save_bar_position(app, shell);
        return_focus(app, shell);
    } else {
        show_bar(app, shell, true);
    }
}

/// Give keyboard focus back to the application the user was in, so that what
/// a run types and clicks goes there. The bar stays visible on top.
/// Note which application is in front, just before OnTheFly takes the
/// keyboard, so that it can be handed back to that one and no other.
pub(crate) fn remember_front(app: &AppHandle) {
    if let Some(front) = focus::frontmost()
        && let Some(shell) = app.try_state::<Arc<Shell>>()
    {
        *shell.previous_app.lock().unwrap() = Some(front);
    }
}

/// Give the keyboard back to the application the user (or the task) is in.
fn return_focus(app: &AppHandle, shell: &Shell) {
    let front = focus::frontmost();
    let remembered = *shell.previous_app.lock().unwrap();
    trace!("focus: handing back; another app in front: {}, remembered one: {}", front.is_some(), remembered.is_some());
    let app_handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        // Another application is already in front (the bar is a panel that
        // takes keys without becoming the active application): it only has
        // to get its keyboard back. Activating the remembered application
        // here could pull a different one forward, with its full-screen
        // space, in the middle of a task.
        if front.is_some() {
            // A hidden bar holds no keyboard, and must not be shown again.
            if !own::is_bar_visible() || !own::bar_has_keyboard() {
                return;
            }
        }
        if front.is_some()
            && let Some(bar) = app_handle.get_webview_window(BAR)
            && layer::release_keyboard(&bar)
        {
            return;
        }
        if let Some(target) = remembered {
            focus::activate(target);
        }
    });
}

fn open_settings(app: &AppHandle, section: Option<String>) -> Result<(), String> {
    const SECTIONS: [&str; 5] = ["connection", "voice", "safety", "permissions", "about"];
    let section = section.filter(|s| SECTIONS.contains(&s.as_str()));
    if let Some(window) = app.get_webview_window(SETTINGS) {
        let _ = window.show();
        let _ = window.set_focus();
        if let Some(section) = section {
            let _ = app.emit_to(SETTINGS, "settings://navigate", section);
        }
        return Ok(());
    }
    let url = match &section {
        Some(section) => format!("settings.html#{section}"),
        None => "settings.html".to_string(),
    };
    WebviewWindowBuilder::new(app, SETTINGS, WebviewUrl::App(url.into()))
        .title(t(current_lang(app.state::<Arc<Shell>>().inner()), "OnTheFly settings", "Cài đặt OnTheFly", "OnTheFly 設定"))
        .inner_size(780.0, 600.0)
        .min_inner_size(640.0, 480.0)
        .content_protected(true)
        .build()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

// -------------------------------------------------------------- shortcuts

fn apply_hotkeys(app: &AppHandle, shell: &Shell, settings: &Settings) -> Result<(), String> {
    let lang = lang_of(settings);
    let parse = |text: &str| -> Result<Option<Shortcut>, String> {
        if text.trim().is_empty() {
            return Ok(None);
        }
        text.parse::<Shortcut>().map(Some).map_err(|e| match lang {
            Lang::En => format!("The shortcut \"{text}\" is not valid: {e}"),
            Lang::Vi => format!("Phím tắt \"{text}\" không hợp lệ: {e}"),
            Lang::Ja => format!("ショートカット「{text}」は無効です: {e}"),
        })
    };
    let bar = parse(&settings.bar_hotkey)?;
    let talk = parse(&settings.talk_hotkey)?;
    if bar.is_some() && bar == talk {
        return Err(t(lang, "The bar and talk shortcuts must be different.", "Phím tắt mở thanh lệnh và phím tắt nói phải khác nhau.", "バーを開くショートカットと話すショートカットは別のものにしてください。"));
    }
    let shortcuts = app.global_shortcut();
    let _ = shortcuts.unregister_all();
    let mut problems = Vec::new();
    for (text, shortcut) in [(&settings.bar_hotkey, bar), (&settings.talk_hotkey, talk)] {
        if let Some(shortcut) = shortcut
            && let Err(e) = shortcuts.register(shortcut)
        {
            problems.push(match lang {
                Lang::En => format!("The shortcut {text} could not be registered (another app may use it): {e}"),
                Lang::Vi => format!("Không đăng ký được phím tắt {text} (có thể ứng dụng khác đang dùng): {e}"),
                Lang::Ja => format!("ショートカット {text} を登録できませんでした（ほかのアプリが使用している可能性があります）: {e}"),
            });
        }
    }
    *shell.hotkeys.lock().unwrap() = Hotkeys { bar, talk };
    if problems.is_empty() { Ok(()) } else { Err(problems.join(" ")) }
}

fn on_shortcut(app: &AppHandle, shortcut: &Shortcut, state: ShortcutState) {
    let shell = app.state::<Arc<Shell>>().inner().clone();
    let (is_bar, is_talk) = {
        let hotkeys = shell.hotkeys.lock().unwrap();
        (hotkeys.bar.as_ref() == Some(shortcut), hotkeys.talk.as_ref() == Some(shortcut))
    };
    if is_bar && state == ShortcutState::Pressed {
        toggle_bar(app, &shell);
    } else if is_talk {
        match state {
            ShortcutState::Pressed => talk_key_down(app, &shell),
            ShortcutState::Released => talk_key_up(app, shell),
        }
    }
}

/// Start recording, making sure macOS has been asked for the microphone
/// first. Without the question a first recording is pure silence.
fn start_listening(shell: &Shell) -> Result<(), String> {
    let lang = current_lang(shell);
    let permission = shell.voice.microphone_permission();
    trace!("voice: start requested, microphone permission {permission:?}, already recording {}", shell.voice.is_recording());
    if permission == MicPermission::NotDetermined {
        let voice = shell.voice.clone();
        std::thread::spawn(move || {
            tauri::async_runtime::block_on(voice.request_microphone_permission());
        });
        return Err(t(
            lang,
            "macOS is asking whether OnTheFly may use the microphone. Choose Allow, then talk again.",
            "macOS đang hỏi có cho OnTheFly dùng micrô không. Hãy chọn Cho phép, rồi nói lại.", "macOS が OnTheFly にマイクの使用を許可するか確認しています。「許可」を選んでから、もう一度話してください。",
        ));
    }
    let began = std::time::Instant::now();
    let result = shell.voice.start_recording();
    match &result {
        Ok(()) => trace!(
            "voice: microphone \"{}\" open after {} ms; {}",
            shell.voice.input_level().map(|l| l.device).unwrap_or_default(),
            began.elapsed().as_millis(),
            shell.voice.detector_note()
        ),
        Err(e) => trace!("voice: microphone failed to open after {} ms: {e}", began.elapsed().as_millis()),
    }
    result.map_err(|e| voice_message(lang, &e))
}

/// While a recording is open, show what has been said so far: re-read the
/// growing recording about once a second and send the text to the bar. Runs
/// only while someone is talking; the final text still comes from one pass
/// over the whole recording when they stop.
fn spawn_live_text(app: &AppHandle, shell: &Arc<Shell>) {
    let (app, shell) = (app.clone(), shell.clone());
    let run = shell.live_text.fetch_add(1, Ordering::SeqCst) + 1;
    tauri::async_runtime::spawn(async move {
        let mut shown_at = 0.0f32;
        loop {
            tokio::time::sleep(Duration::from_millis(250)).await;
            if shell.live_text.load(Ordering::SeqCst) != run {
                break;
            }
            let Some(activity) = shell.voice.activity() else { break };
            if activity.seconds < shown_at {
                shown_at = 0.0; // leading silence was dropped
            }
            // Only when there is something new, and not during the pause
            // that is about to end the request: the final pass needs the
            // model then.
            if !activity.heard_speech || activity.silence_seconds > 0.6 || activity.seconds - shown_at < 0.7 {
                continue;
            }
            let (model, language) = {
                let settings = shell.settings.lock().unwrap();
                (settings.voice_model.clone(), settings.voice_language.clone())
            };
            let Some(result) = shell.voice.transcribe_so_far(&model, &language).await else { break };
            // The recording ended while we were reading it: the final text
            // is on its way and must not be overwritten by an older one.
            if !shell.voice.is_recording() || shell.live_text.load(Ordering::SeqCst) != run {
                break;
            }
            shown_at = activity.seconds;
            if let Ok(text) = result {
                let _ = app.emit("voice://partial", text.trim().to_string());
            }
        }
    });
}

fn talk_key_down(app: &AppHandle, shell: &Arc<Shell>) {
    // Key auto-repeat sends more presses while the key is still down.
    if shell.talk_held.swap(true, Ordering::SeqCst) {
        return;
    }
    trace!("talk key: pressed");
    if let Some(front) = focus::frontmost() {
        *shell.previous_app.lock().unwrap() = Some(front);
    }
    show_bar(app, shell, false);
    let _ = app.emit("voice://talk-key", true);
    // Opening the microphone can take most of a second. Off this thread, or
    // the whole app (and the key release behind it) waits for it.
    shell.talk_opening.store(true, Ordering::SeqCst);
    let (app, shell) = (app.clone(), shell.clone());
    std::thread::spawn(move || {
        let result = start_listening(&shell);
        shell.talk_opening.store(false, Ordering::SeqCst);
        if result.is_ok() {
            spawn_live_text(&app, &shell);
        }
        if let Err(message) = result {
            shell.talk_held.store(false, Ordering::SeqCst);
            let _ = app.emit("voice://talk-key", false);
            shell.sink.emit(SessionEvent::Error { message });
            let _ = app.emit("voice://transcript", String::new());
        }
    });
}

fn talk_key_up(app: &AppHandle, shell: Arc<Shell>) {
    if !shell.talk_held.swap(false, Ordering::SeqCst) {
        return;
    }
    trace!("talk key: released");
    let _ = app.emit("voice://talk-key", false);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        // If the microphone is still opening, wait for it: the recording
        // that is about to start is the one this release has to end.
        let waiting = std::time::Instant::now();
        while shell.talk_opening.load(Ordering::SeqCst) && waiting.elapsed() < Duration::from_secs(15) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if !shell.voice.is_recording() {
            return;
        }
        // The UI waits for a transcript after every release, even an empty one.
        let text = match transcribe(&shell, false).await {
            Ok(text) => text,
            Err(message) => {
                shell.sink.emit(SessionEvent::Error { message });
                String::new()
            }
        };
        let _ = app.emit("voice://transcript", text);
    });
}

async fn transcribe(shell: &Shell, listen_on: bool) -> Result<String, String> {
    let (model, language) = {
        let settings = shell.settings.lock().unwrap();
        (settings.voice_model.clone(), settings.voice_language.clone())
    };
    let began = std::time::Instant::now();
    let result = if listen_on {
        shell.voice.stop_and_transcribe_listening_on(&model, &language).await
    } else {
        shell.voice.stop_and_transcribe(&model, &language).await
    };
    if listen_on {
        trace!("voice: microphone kept open while recognising: {}", shell.voice.is_recording());
    }
    match (shell.voice.last_capture(), &result) {
        (Some(c), _) => trace!(
            "voice: recorded {:.2} s at {} Hz, loudest sample {:.4} of 1.0",
            c.seconds, c.sample_rate, c.peak
        ),
        (None, _) => trace!("voice: recording could not be read"),
    }
    match &result {
        // Length only: what was said is never logged.
        Ok(text) => trace!(
            "voice: model {model}, language {language} -> {}: {} characters recognised in {} ms",
            shell.voice.language_note(),
            text.trim().chars().count(),
            began.elapsed().as_millis()
        ),
        Err(e) => trace!("voice: model {model}, language {language}: failed after {} ms: {e}", began.elapsed().as_millis()),
    }
    let text = result.map(|text| text.trim().to_string()).map_err(|e| voice_message(current_lang(shell), &e))?;
    // A microphone that is muted, blocked by the system or the wrong device
    // delivers exact or near silence. Say so, instead of "didn't catch that".
    if text.is_empty()
        && let Some(capture) = shell.voice.last_capture()
        && capture.seconds >= 0.5
        && capture.peak < SILENT_PEAK
    {
        return Err(t(
            current_lang(shell),
            "The microphone sent only silence. Check that the right input device is selected in System Settings → Sound, that it is not muted, and that OnTheFly is allowed under Privacy & Security → Microphone.",
            "Micrô chỉ gửi về im lặng. Hãy kiểm tra thiết bị đầu vào trong Cài đặt hệ thống → Âm thanh, micrô có bị tắt tiếng không, và OnTheFly đã được cho phép trong Quyền riêng tư & Bảo mật → Micrô.", "マイクから無音しか届きませんでした。システム設定 → サウンドで正しい入力装置が選ばれているか、消音になっていないか、プライバシーとセキュリティ → マイクで OnTheFly が許可されているかを確認してください。",
        ));
    }
    Ok(text)
}

// --------------------------------------------------------------- MCP server

async fn restart_mcp(shell: &Arc<Shell>) -> Result<(), String> {
    let port = shell.settings.lock().unwrap().mcp_port;
    let previous = shell.mcp.lock().unwrap().take();
    drop(previous);
    let desktop: Arc<dyn Desktop> = shell.desktop.clone();
    let handle = match start_mcp_server(desktop.clone(), port, shell.mcp_token.clone()).await {
        Ok(handle) => handle,
        // The preferred port is taken (perhaps by a second copy): use any free one.
        Err(_) if port != 0 => {
            start_mcp_server(desktop, 0, shell.mcp_token.clone()).await.map_err(|e| e.to_string())?
        }
        Err(e) => return Err(e.to_string()),
    };
    *shell.mcp.lock().unwrap() = Some(handle);
    Ok(())
}

// ---------------------------------------------------------------- commands

#[derive(Serialize)]
struct AppInfo {
    version: &'static str,
    platform: &'static str,
    lang: Lang,
}

#[tauri::command]
fn app_info(shell: Shared) -> AppInfo {
    AppInfo { version: env!("CARGO_PKG_VERSION"), platform: std::env::consts::OS, lang: current_lang(&shell) }
}

#[tauri::command]
fn get_settings(shell: Shared) -> Settings {
    shell.settings.lock().unwrap().clone()
}

#[tauri::command]
async fn save_settings(app: AppHandle, shell: Shared<'_>, mut settings: Settings) -> Result<(), String> {
    let shell = shell.inner().clone();
    let previous = shell.settings.lock().unwrap().clone();
    // Only the shell sets this, and a window holding older settings must not clear it.
    settings.voice_setup_done |= previous.voice_setup_done;
    let hotkeys_changed = previous.bar_hotkey != settings.bar_hotkey || previous.talk_hotkey != settings.talk_hotkey;
    if hotkeys_changed
        && let Err(e) = apply_hotkeys(&app, &shell, &settings) {
            // Keep the shortcuts that worked.
            let _ = apply_hotkeys(&app, &shell, &previous);
            return Err(e);
        }
    bridge::store_settings(&app, &settings)?;
    shell.desktop.set_config(guard_config(&settings, &shell.shortcuts_file));
    shell.voice.set_microphone(Some(settings.voice_microphone.clone()));
    shell.voice.set_names(Some(&settings.voice_names));
    if previous.voice_model != settings.voice_model {
        shell.voice.unload();
    }
    let port_changed = previous.mcp_port != settings.mcp_port;
    let lang = lang_of(&settings);
    if lang != lang_of(&previous) {
        let for_menu = app.clone();
        let _ = app.run_on_main_thread(move || {
            if let (Some(tray), Ok(menu)) = (for_menu.tray_by_id("main"), tray_menu(&for_menu, lang)) {
                let _ = tray.set_menu(Some(menu));
            }
        });
    }
    let _ = app.emit("settings://changed", SettingsChanged { settings: settings.clone(), lang });
    *shell.settings.lock().unwrap() = settings;
    if port_changed {
        restart_mcp(&shell).await?;
    }
    Ok(())
}

#[derive(Clone, Serialize)]
struct SettingsChanged {
    settings: Settings,
    lang: Lang,
}

#[tauri::command]
fn set_api_key(key: String) -> Result<(), String> {
    save_key(false, &key)
}

#[tauri::command]
fn has_api_key() -> bool {
    read_key(false).is_some()
}

#[tauri::command]
fn set_openai_key(key: String) -> Result<(), String> {
    save_key(true, &key)
}

#[tauri::command]
fn has_openai_key() -> bool {
    read_key(true).is_some()
}

#[derive(Serialize)]
struct PermissionState {
    screen_recording: bool,
    accessibility: bool,
    microphone: bool,
}

#[tauri::command]
fn get_permissions(shell: Shared) -> PermissionState {
    let control = shell.desktop.permissions();
    PermissionState {
        screen_recording: control.screen_recording,
        accessibility: control.accessibility,
        // "Unknown" (Windows) and "not asked yet" are not problems to flag:
        // the system asks the first time the microphone is used.
        microphone: shell.voice.microphone_permission() != MicPermission::Denied,
    }
}

/// The user pressed "grant" for one permission: have the system ask (which
/// also adds OnTheFly to the list in System Settings), then open that page.
#[tauri::command]
fn open_permission_settings(shell: Shared, kind: PermissionKind) {
    let already = shell.desktop.permissions();
    match kind {
        PermissionKind::ScreenRecording if !already.screen_recording => tcc::request_screen_recording(),
        PermissionKind::Accessibility if !already.accessibility => tcc::request_accessibility(),
        PermissionKind::Microphone if shell.voice.microphone_permission() == MicPermission::NotDetermined => {
            // The system's own prompt is the whole interaction here. Its
            // future is not `Send`, so it gets a thread of its own.
            let voice = shell.voice.clone();
            std::thread::spawn(move || {
                tauri::async_runtime::block_on(voice.request_microphone_permission());
            });
            return;
        }
        _ => {}
    }
    shell.desktop.backend().open_permission_settings(kind);
}

#[tauri::command]
async fn submit_prompt(app: AppHandle, shell: Shared<'_>, text: String) -> Result<String, String> {
    let shell = shell.inner().clone();
    let lang = current_lang(&shell);
    let prompt = text.trim().to_string();
    if prompt.is_empty() {
        return Err(t(lang, "Type or say what you would like done.", "Hãy gõ hoặc nói điều bạn muốn làm.", "してほしいことを入力するか、話してください。"));
    }
    if prompt.chars().count() > 8000 {
        return Err(t(lang, "That request is too long.", "Yêu cầu này quá dài.", "依頼が長すぎます。"));
    }

    let (provider_kind, model, openai_url, openai_model, claude_code_model) = {
        let settings = shell.settings.lock().unwrap();
        (
            settings.provider,
            settings.anthropic_model.clone(),
            settings.openai_base_url.trim().to_string(),
            settings.openai_model.trim().to_string(),
            settings.claude_code_model.clone(),
        )
    };
    let sink: Arc<dyn EventSink> = shell.sink.clone();
    let provider: Box<dyn Provider> = match provider_kind {
        ProviderKind::ClaudeCode => {
            let claude = find_claude().ok_or_else(|| {
                t(
                    lang,
                    "Claude Code was not found on this computer. Install it, or choose an API key in settings.",
                    "Không tìm thấy Claude Code trên máy này. Hãy cài đặt, hoặc chọn dùng khóa API trong phần Cài đặt.", "このコンピュータに Claude Code が見つかりません。インストールするか、設定で API キーを選んでください。",
                )
            })?;
            let url = shell
                .mcp
                .lock()
                .unwrap()
                .as_ref()
                .map(|handle| handle.url.clone())
                .ok_or_else(|| {
                    t(
                        lang,
                        "OnTheFly's local connection is not running. Restart OnTheFly.",
                        "Kết nối nội bộ của OnTheFly chưa chạy. Hãy khởi động lại OnTheFly.", "OnTheFly のローカル接続が動作していません。OnTheFly を再起動してください。",
                    )
                })?;
            Box::new(
                ClaudeCodeProvider::new(url, shell.mcp_token.clone(), sink)
                    .with_executable(claude)
                    .with_model(claude_code_model),
            )
        }
        ProviderKind::AnthropicApi => {
            let key = read_key(false).ok_or_else(|| {
                t(lang, "No API key is saved. Add one in settings.", "Chưa lưu khóa API nào. Hãy thêm trong phần Cài đặt.", "API キーが保存されていません。設定で追加してください。")
            })?;
            let desktop: Arc<dyn Desktop> = shell.desktop.clone();
            Box::new(AnthropicProvider::new(key, model, desktop, sink))
        }
        ProviderKind::OpenAi => {
            // OpenAI's own service needs a key; a model on this computer or
            // another compatible server may not.
            let key = read_key(true).unwrap_or_default();
            if key.is_empty() && (openai_url.is_empty() || openai_url.contains("api.openai.com")) {
                return Err(t(
                    lang,
                    "No OpenAI API key is saved. Add one in settings.",
                    "Chưa lưu khóa API của OpenAI. Hãy thêm trong phần Cài đặt.",
                    "OpenAI の API キーが保存されていません。設定で追加してください。",
                ));
            }
            let desktop: Arc<dyn Desktop> = shell.desktop.clone();
            Box::new(OpenAiProvider::new(key, openai_url, openai_model, desktop, sink).with_lang(lang))
        }
    };

    let run_id = format!("run-{}", SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0));
    let cancel = CancellationToken::new();
    {
        let mut run = shell.run.lock().unwrap();
        if run.is_some() {
            return Err(t(
                lang,
                "OnTheFly is still working. Stop it first, or wait.",
                "OnTheFly vẫn đang làm việc. Hãy dừng lại trước, hoặc chờ thêm.", "OnTheFly はまだ作業中です。先に停止するか、お待ちください。",
            ));
        }
        *run = Some((run_id.clone(), cancel.clone()));
    }

    // A new request from the user clears an earlier pause or stop, and what
    // the run types must land in the user's application, not in the bar.
    shell.desktop.finish();
    return_focus(&app, &shell);

    let id = run_id.clone();
    tauri::async_runtime::spawn(async move {
        // What is in front as the request arrives, with OnTheFly's notes on
        // it, so a request about "this site" needs no first look.
        let context = shell.desktop.whereabouts().await.unwrap_or_default();
        trace!("run: started with notes on the place in front: {}", !context.is_empty());
        provider.run_with_context(id.clone(), prompt, context, cancel).await;
        let mut run = shell.run.lock().unwrap();
        if run.as_ref().is_some_and(|(current, _)| *current == id) {
            *run = None;
            drop(run);
            shell.desktop.finish();
        }
    });
    Ok(run_id)
}

/// Sites and applications the model has noted the purpose of.
#[tauri::command]
fn learned_places(shell: Shared) -> Vec<onthefly_control::purpose::LearnedPlace> {
    shell.desktop.learned_places()
}

#[tauri::command]
fn forget_places(shell: Shared) {
    shell.desktop.forget_places();
}

#[tauri::command]
fn get_status(shell: Shared) -> SessionStatus {
    shell.desktop.status()
}

#[tauri::command]
fn stop_session(shell: Shared) {
    shell.desktop.stop();
    if let Some((_, cancel)) = shell.run.lock().unwrap().take() {
        cancel.cancel();
    }
}

#[tauri::command]
fn resume_session(app: AppHandle, shell: Shared) {
    shell.desktop.resume();
    return_focus(&app, &shell);
}

#[tauri::command]
fn confirm_response(app: AppHandle, shell: Shared, id: String, approved: bool) {
    if approved {
        // The approved action must land in the user's application.
        return_focus(&app, &shell);
    }
    shell.confirmer.answer(&id, approved);
}

#[tauri::command]
fn get_action_log(shell: Shared) -> Vec<SessionEvent> {
    shell.sink.history()
}

/// Async, and the opening itself on a blocking thread: a plain command would
/// freeze the app, and with it the mouse release, for as long as the
/// microphone takes to open.
#[tauri::command]
async fn voice_start(app: AppHandle, shell: Shared<'_>) -> Result<(), String> {
    let shell = shell.inner().clone();
    // Listening continuously asks for the microphone at every turn of its
    // loop; when it is already open there is nothing to do.
    if shell.voice.is_recording() {
        return Ok(());
    }
    trace!("mic button: start");
    let opening = shell.clone();
    tokio::task::spawn_blocking(move || start_listening(&opening)).await.map_err(|e| e.to_string())??;
    spawn_live_text(&app, &shell);
    Ok(())
}

#[tauri::command]
async fn voice_stop(app: AppHandle, shell: Shared<'_>, listen_on: Option<bool>) -> Result<String, String> {
    let shell = shell.inner().clone();
    let listen_on = listen_on == Some(true);
    trace!("mic button: stop{}", if listen_on { " (and go on listening)" } else { "" });
    // The words of the next sentence are shown as they are spoken, too.
    // Started before recognition ends: the new recording is already open.
    let result = transcribe(&shell, listen_on).await;
    if listen_on && shell.voice.is_recording() {
        spawn_live_text(&app, &shell);
    }
    result
}

/// How long a pause after speech ends the request.
const END_OF_SPEECH_SECS: f32 = 1.2;
/// Exact silence for this long means the microphone is not delivering sound.
const DEAD_MICROPHONE_SECS: f32 = 2.5;
/// How long to wait for someone to start speaking before giving up.
const NO_SPEECH_SECS: f32 = 8.0;

/// Wait until the person has stopped talking. Resolves with "ended" (they
/// spoke, then paused: stop and transcribe now), "silent" (nobody spoke),
/// or "gone" (the recording was stopped or cancelled some other way).
/// Polls three numbers ten times a second, only while a recording is open.
#[tauri::command]
async fn voice_until_silence(shell: Shared<'_>) -> Result<&'static str, String> {
    let shell = shell.inner().clone();
    loop {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let Some(activity) = shell.voice.activity() else { return Ok("gone") };
        // A microphone that has produced exact digital silence for seconds
        // is not a quiet room: it is muted, virtual or not really connected.
        // Say so now, not after the user has talked to it for a minute.
        if let Some(level) = shell.voice.input_level()
            && level.seconds >= DEAD_MICROPHONE_SECS
            && level.peak == 0.0
        {
            trace!("voice: microphone \"{}\" delivered only silence for {:.1} s", level.device, level.seconds);
            shell.voice.cancel_recording();
            let device = level.device;
            return Err(match current_lang(&shell) {
                Lang::En => format!(
                    "The microphone \"{device}\" is sending no sound at all. Choose another microphone in OnTheFly settings → Voice, or in System Settings → Sound → Input."
                ),
                Lang::Vi => format!(
                    "Micrô \"{device}\" không gửi về âm thanh nào. Hãy chọn micrô khác trong Cài đặt OnTheFly → Giọng nói, hoặc trong Cài đặt hệ thống → Âm thanh → Đầu vào."
                ),
                Lang::Ja => format!(
                    "マイク「{device}」から音がまったく届いていません。OnTheFly の設定 → 音声、またはシステム設定 → サウンド → 入力で別のマイクを選んでください。"
                ),
            });
        }
        if activity.heard_speech && activity.silence_seconds >= END_OF_SPEECH_SECS {
            trace!("voice: end of speech after {:.1} s", activity.seconds);
            return Ok("ended");
        }
        if !activity.heard_speech && activity.seconds >= NO_SPEECH_SECS {
            // Listening continuously: stay open and keep waiting, holding on
            // to only the last moment of silence.
            if shell.settings.lock().unwrap().voice_hands_free {
                shell.voice.drop_leading_silence(1.0);
                continue;
            }
            trace!("voice: nobody spoke for {:.1} s", activity.seconds);
            return Ok("silent");
        }
        // A voice that has not paused for most of a minute is not a request:
        // it is a song, a television or a conversation at the speaker's
        // level. Throw it away; sending it would hand lyrics to the model.
        if activity.seconds >= 55.0 {
            trace!("voice: no pause in {:.0} s, discarded", activity.seconds);
            return Ok("silent");
        }
    }
}

/// The microphones the system offers, the default first.
#[tauri::command]
async fn voice_microphones(shell: Shared<'_>) -> Result<Vec<onthefly_voice::Microphone>, String> {
    let voice = shell.voice.clone();
    // Asking the audio system for its devices can take a moment.
    tokio::task::spawn_blocking(move || voice.microphones()).await.map_err(|e| e.to_string())
}

/// A line for the diagnostic log from the bar: which control ended or
/// started something. Short labels only, never what was said or typed.
#[tauri::command]
fn ui_trace(what: String) {
    let what: String = what.chars().filter(|c| c.is_ascii_alphanumeric() || " -_:".contains(*c)).take(160).collect();
    trace!("bar: {what}");
}

#[tauri::command]
fn voice_cancel(shell: Shared) {
    trace!("mic button: cancel (recording thrown away)");
    shell.voice.cancel_recording();
}

#[tauri::command]
fn voice_models(shell: Shared) -> Vec<VoiceModelInfo> {
    shell.voice.models()
}

#[derive(Clone, Serialize)]
struct DownloadProgress {
    id: String,
    received: u64,
    total: u64,
}

#[tauri::command]
async fn voice_download_model(app: AppHandle, shell: Shared<'_>, id: String) -> Result<(), String> {
    let voice = shell.voice.clone();
    let lang = current_lang(&shell);
    let model = id.clone();
    voice
        .download_model(&id, move |received, total| {
            let _ = app.emit("voice://download", DownloadProgress { id: model.clone(), received, total });
        })
        .await
        .map_err(|e| voice_message(lang, &e))
}

#[tauri::command]
fn voice_delete_model(shell: Shared, id: String) -> Result<(), String> {
    shell.voice.delete_model(&id).map_err(|e| e.to_string())
}

// ------------------------------------------------- first-launch voice setup

#[derive(Clone, Serialize)]
struct VoiceSetupEvent {
    id: String,
    state: &'static str,
    message: Option<String>,
}

/// Change the stored settings from inside the shell and tell every window.
fn update_settings(app: &AppHandle, shell: &Shell, change: impl FnOnce(&mut Settings)) {
    let settings = {
        let mut settings = shell.settings.lock().unwrap();
        change(&mut settings);
        settings.clone()
    };
    let _ = bridge::store_settings(app, &settings);
    let lang = lang_of(&settings);
    let _ = app.emit("settings://changed", SettingsChanged { settings, lang });
}

/// The model to use for a speech language: the light one is accurate for
/// English; every other language (and "auto") needs the large one.
fn recommended_voice_model(language: &str) -> &'static str {
    if language == "en" { "base" } else { DEFAULT_VOICE_MODEL }
}

/// Download voice model `id` in the background, tracked so that every window
/// can show its progress and cancel it. Replaces a tracked download already
/// running for another model.
fn start_voice_download(app: &AppHandle, shell: &Arc<Shell>, id: &'static str) {
    {
        let mut setup = shell.voice_setup.lock().unwrap();
        match setup.as_ref() {
            Some(current) if current.id == id => return,
            Some(current) => current.cancel.cancel(),
            None => {}
        }
        *setup = Some(VoiceSetup { id: id.to_string(), received: 0, total: 0, cancel: CancellationToken::new() });
    }
    let cancel = shell.voice_setup.lock().unwrap().as_ref().map(|s| s.cancel.clone()).unwrap_or_default();
    let _ = app.emit("voice://setup", VoiceSetupEvent { id: id.to_string(), state: "started", message: None });

    let app = app.clone();
    let shell = shell.clone();
    tauri::async_runtime::spawn(async move {
        let progress = {
            let (app, shell) = (app.clone(), shell.clone());
            move |received: u64, total: u64| {
                if let Some(setup) = shell.voice_setup.lock().unwrap().as_mut()
                    && setup.id == id
                {
                    setup.received = received;
                    setup.total = total;
                }
                let _ = app.emit("voice://download", DownloadProgress { id: id.to_string(), received, total });
            }
        };
        let outcome = tokio::select! {
            result = shell.voice.download_model(id, progress) => Some(result),
            _ = cancel.cancelled() => None,
        };
        {
            // A newer download may have replaced this one; leave its record alone.
            let mut setup = shell.voice_setup.lock().unwrap();
            if setup.as_ref().is_some_and(|current| current.id == id) {
                *setup = None;
            }
        }
        let (state, message) = match outcome {
            Some(Ok(())) => ("done", None),
            None => ("cancelled", None),
            Some(Err(e)) => ("failed", Some(voice_message(current_lang(&shell), &e))),
        };
        let _ = app.emit("voice://setup", VoiceSetupEvent { id: id.to_string(), state, message });
    });
}

/// If the app was closed in the middle of the download the user asked for,
/// carry on with it at the next launch.
fn resume_voice_setup(app: &AppHandle, shell: &Arc<Shell>) {
    let (done, model) = {
        let settings = shell.settings.lock().unwrap();
        (settings.voice_setup_done, settings.voice_model.clone())
    };
    if !done {
        return;
    }
    let models = shell.voice.models();
    if models.iter().any(|m| m.downloaded) {
        return;
    }
    if let Some(id) = ["tiny", "base", "small", DEFAULT_VOICE_MODEL].into_iter().find(|id| *id == model) {
        start_voice_download(app, shell, id);
    }
}

#[derive(Serialize)]
struct VoiceRecommendation {
    id: &'static str,
    size_mb: u32,
    downloaded: bool,
}

/// Which model OnTheFly would use for a speech language, so the UI can say
/// what will be downloaded before the user chooses.
#[tauri::command]
fn voice_recommendation(shell: Shared, language: String) -> VoiceRecommendation {
    let id = recommended_voice_model(&language);
    let info = shell.voice.models().into_iter().find(|m| m.id == id);
    VoiceRecommendation {
        id,
        size_mb: info.as_ref().map(|m| m.size_mb).unwrap_or(0),
        downloaded: info.is_some_and(|m| m.downloaded),
    }
}

/// The user chose the language they will speak ("auto", or a two-letter
/// code): remember it, pick the model for it, and fetch that model if needed.
#[tauri::command]
fn voice_choose_language(app: AppHandle, shell: Shared, language: String) -> Result<(), String> {
    let shell = shell.inner().clone();
    let language = language.trim().to_ascii_lowercase();
    let valid = language == "auto" || (language.len() == 2 && language.chars().all(|c| c.is_ascii_lowercase()));
    if !valid {
        return Err(t(current_lang(&shell), "That language is not recognised.", "Không nhận ra ngôn ngữ này.", "この言語は認識できません。"));
    }
    let id = recommended_voice_model(&language);
    shell.voice.unload();
    update_settings(&app, &shell, |s| {
        s.voice_language = language;
        s.voice_model = id.to_string();
        s.voice_setup_done = true;
    });
    if !shell.voice.models().iter().any(|m| m.id == id && m.downloaded) {
        start_voice_download(&app, &shell, id);
    }
    Ok(())
}

/// The user does not want voice for now: stop asking at launch.
#[tauri::command]
fn voice_skip_setup(app: AppHandle, shell: Shared) {
    update_settings(&app, &shell, |s| s.voice_setup_done = true);
}

#[derive(Serialize)]
struct VoiceSetupStatus {
    id: String,
    received: u64,
    total: u64,
}

#[tauri::command]
fn voice_setup_status(shell: Shared) -> Option<VoiceSetupStatus> {
    shell.voice_setup.lock().unwrap().as_ref().map(|setup| VoiceSetupStatus {
        id: setup.id.clone(),
        received: setup.received,
        total: setup.total,
    })
}

#[tauri::command]
fn voice_cancel_setup(shell: Shared) {
    if let Some(setup) = shell.voice_setup.lock().unwrap().as_ref() {
        setup.cancel.cancel();
    }
}

#[derive(Serialize)]
struct McpInfo {
    url: String,
    claude_command: String,
    claude_found: bool,
    /// How to connect other programs to OnTheFly's tools.
    clients: Vec<McpClient>,
}

/// One program that can use OnTheFly's tools, and what to give it.
#[derive(Serialize)]
struct McpClient {
    id: &'static str,
    name: &'static str,
    /// "command": run `text` once in a terminal. "file": add `text` to the
    /// settings file `file`. "manual": enter the values in `text` by hand.
    kind: &'static str,
    file: &'static str,
    text: String,
}

fn mcp_clients(url: &str, token: &str, claude_command: &str) -> Vec<McpClient> {
    vec![
        McpClient { id: "claude", name: "Claude Code", kind: "command", file: "", text: claude_command.to_string() },
        McpClient {
            id: "codex",
            name: "Codex (OpenAI)",
            kind: "file",
            file: "~/.codex/config.toml",
            text: format!("[mcp_servers.onthefly]\nurl = \"{url}\"\nhttp_headers = {{ \"Authorization\" = \"Bearer {token}\" }}"),
        },
        McpClient {
            id: "gemini",
            name: "Gemini CLI",
            kind: "file",
            file: "~/.gemini/settings.json",
            text: format!(
                "{{\n  \"mcpServers\": {{\n    \"onthefly\": {{\n      \"httpUrl\": \"{url}\",\n      \"headers\": {{ \"Authorization\": \"Bearer {token}\" }}\n    }}\n  }}\n}}"
            ),
        },
        McpClient {
            id: "other",
            name: "",
            kind: "manual",
            file: "",
            text: format!("URL: {url}\nTransport: Streamable HTTP\nAuthorization: Bearer {token}"),
        },
    ]
}

#[tauri::command]
fn get_mcp_info(shell: Shared) -> McpInfo {
    let url = shell.mcp.lock().unwrap().as_ref().map(|handle| handle.url.clone()).unwrap_or_default();
    let claude_command = if url.is_empty() { String::new() } else { claude_mcp_add_command(&url, &shell.mcp_token) };
    let clients = if url.is_empty() { Vec::new() } else { mcp_clients(&url, &shell.mcp_token, &claude_command) };
    McpInfo { url, claude_command, claude_found: find_claude().is_some(), clients }
}

#[tauri::command]
async fn open_settings_window(app: AppHandle, section: Option<String>) -> Result<(), String> {
    open_settings(&app, section)
}

/// Put the bar away. It stays running in the menu bar (the tray on Windows).
fn hide_bar_now(app: &AppHandle, shell: &Shell) {
    if let Some(bar) = app.get_webview_window(BAR) {
        let _ = bar.hide();
        own::bar_visible(false);
    }
    save_bar_position(app, shell);
    return_focus(app, shell);
}

#[tauri::command]
fn hide_bar(app: AppHandle, shell: Shared) {
    hide_bar_now(&app, &shell);
}

#[tauri::command]
fn quit_app(app: AppHandle, shell: Shared) {
    save_bar_position(&app, &shell);
    shutdown(&shell);
    app.exit(0);
}

fn shutdown(shell: &Shell) {
    shell.desktop.stop();
    if let Some((_, cancel)) = shell.run.lock().unwrap().take() {
        cancel.cancel();
    }
    shell.voice.cancel_recording();
}

// ------------------------------------------------------------------- setup

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(target_os = "macos")]
    app.set_activation_policy(tauri::ActivationPolicy::Accessory);

    let handle = app.handle().clone();
    trace::init(&bridge::data_dir(&handle));
    if trace::ENABLED {
        onthefly_types::diag::set_sink(|line| trace::write(format_args!("{line}")));
    }
    let settings = bridge::load_settings(&handle);
    let sink = UiSink::new(handle.clone());
    let confirmer = UiConfirmer::new(handle.clone());
    let backend = make_backend()?;
    let shortcuts_file = bridge::data_dir(&handle).join("shortcuts.json");
    let _ = std::fs::create_dir_all(bridge::data_dir(&handle));
    let desktop =
        GuardedDesktop::new(backend, confirmer.clone(), sink.clone(), guard_config(&settings, &shortcuts_file));
    desktop.set_own_input(Box::new(own::is_ours));
    // If the user was typing into the bar when the next action is due, the
    // keyboard goes back to the application being worked in first: nothing
    // the model types may land in OnTheFly's own text box.
    let for_focus = handle.clone();
    desktop.set_before_act(Arc::new(move || {
        if !own::has_keyboard() {
            return false;
        }
        trace!("focus: OnTheFly had the keyboard before an action (bar {})", own::bar_has_keyboard());
        if let Some(shell) = for_focus.try_state::<Arc<Shell>>() {
            return_focus(&for_focus, shell.inner());
        }
        true
    }));
    let voice = VoiceEngine::new(bridge::data_dir(&handle).join("voice-models"));
    voice.set_microphone(Some(settings.voice_microphone.clone()));
    voice.set_names(Some(&settings.voice_names));
    let mcp_token = bridge::load_or_create_mcp_token(&handle)?;

    let shell = Arc::new(Shell {
        settings: Mutex::new(settings.clone()),
        desktop,
        sink,
        confirmer,
        voice,
        mcp_token,
        mcp: Mutex::new(None),
        run: Mutex::new(None),
        hotkeys: Mutex::new(Hotkeys { bar: None, talk: None }),
        previous_app: Mutex::new(None),
        shortcuts_file,
        voice_setup: Mutex::new(None),
        bar_position: Mutex::new((None, false)),
        bar_quick: AtomicBool::new(false),
        bar_home: Mutex::new(None),
        bar_drag: std::sync::atomic::AtomicU64::new(0),
        live_text: std::sync::atomic::AtomicU64::new(0),
        talk_held: std::sync::atomic::AtomicBool::new(false),
        talk_opening: std::sync::atomic::AtomicBool::new(false),
    });
    app.manage(shell.clone());

    // The model may end a request with its last steps, giving its closing
    // sentence up front: the run is cut there instead of waiting through one
    // more round trip for the same sentence.
    {
        let weak = Arc::downgrade(&shell);
        shell.desktop.set_on_conclude(Arc::new(move |sentence: String| {
            let Some(shell) = weak.upgrade() else { return false };
            let run = shell.run.lock().unwrap();
            let Some((run_id, cancel)) = run.as_ref() else { return false };
            trace!("run: ended by the model's last steps, without a closing round trip");
            shell.sink.emit(SessionEvent::AssistantText { run_id: run_id.clone(), text: sentence.clone() });
            shell.sink.conclude(sentence);
            // The run's own task sees this, finishes and returns to idle.
            cancel.cancel();
            true
        }));
    }

    if let Err(message) = apply_hotkeys(&handle, &shell, &settings) {
        shell.sink.emit(SessionEvent::Error { message });
    }

    let for_mcp = shell.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = restart_mcp(&for_mcp).await {
            let message = match current_lang(&for_mcp) {
                Lang::En => format!("The local connection could not start: {e}"),
                Lang::Vi => format!("Không khởi động được kết nối nội bộ: {e}"),
                Lang::Ja => format!("ローカル接続を開始できませんでした: {e}"),
            };
            for_mcp.sink.emit(SessionEvent::Error { message });
        }
    });

    let menu = tray_menu(&handle, lang_of(&settings))?;
    // A click on the icon in the menu bar (the tray on Windows) hides the bar
    // into it or brings it back; the menu is on the other mouse button.
    let mut tray = TrayIconBuilder::with_id("main")
        .tooltip("OnTheFly")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| {
            if let tauri::tray::TrayIconEvent::Click {
                button: tauri::tray::MouseButton::Left,
                button_state: tauri::tray::MouseButtonState::Up,
                rect,
                ..
            } = event
            {
                // A click opens the quick box under the icon; a second click
                // puts it away.
                let app = tray.app_handle();
                match_menu_bar(app);
                let shell = app.state::<Arc<Shell>>().inner().clone();
                let visible = app.get_webview_window(BAR).and_then(|bar| bar.is_visible().ok()).unwrap_or(false);
                if visible && shell.bar_quick.load(Ordering::SeqCst) {
                    hide_bar_now(app, &shell);
                } else {
                    show_quick(app, &shell, rect);
                }
            }
        })
        .on_menu_event(|app, event| {
        let shell = app.state::<Arc<Shell>>().inner().clone();
        match event.id.as_ref() {
            "show" => show_on_screen(app, &shell),
            // Open the bar and start listening, as a click on its microphone would.
            "talk" => {
                show_on_screen(app, &shell);
                let _ = app.emit_to(BAR, "bar://talk", ());
            }
            "hide" => hide_bar_now(app, &shell),
            "stop" => {
                shell.desktop.stop();
                if let Some((_, cancel)) = shell.run.lock().unwrap().take() {
                    cancel.cancel();
                }
            }
            "settings" => {
                let _ = open_settings(app, None);
            }
            "quit" => {
                save_bar_position(app, &shell);
                shutdown(&shell);
                app.exit(0);
            }
            _ => {}
        }
    });
    // macOS: the ring with its red dot. The ring is white or black to suit
    // the menu bar, which `match_menu_bar` checks. Elsewhere: the app icon.
    #[cfg(target_os = "macos")]
    {
        tray = tray.icon(tauri::include_image!("icons/tray-dark.png"));
    }
    #[cfg(not(target_os = "macos"))]
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    match_menu_bar(&handle);

    if let Some(bar) = handle.get_webview_window(BAR) {
        // The bar is configured as hidden from screen captures, so the model
        // never sees it. On macOS the capture already leaves out OnTheFly's
        // windows, and the protection would only stop the user from taking
        // a screenshot of the bar; so it is lifted there.
        #[cfg(target_os = "macos")]
        let _ = bar.set_content_protected(false);
        layer::raise(&bar, layer::BAR, true);
    }
    resume_voice_setup(&handle, &shell);
    restore_bar_position(&handle);

    // First launch: there is no hotkey habit yet, so show the bar.
    show_bar(&handle, &shell, true);
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| on_shortcut(app, shortcut, event.state()))
                .build(),
        )
        .on_window_event(|window, event| {
            // Remember where the user drags the bar. Memory only: this fires
            // many times during a drag.
            let label = window.label();
            if label == BAR || label == SETTINGS {
                let bar = label == BAR;
                match event {
                    tauri::WindowEvent::Focused(focused) => {
                        own::focused(bar, *focused);
                        own::placed(window, bar);
                    }
                    tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_) => own::placed(window, bar),
                    tauri::WindowEvent::Destroyed if !bar => own::settings_closed(),
                    tauri::WindowEvent::ThemeChanged(_) => match_menu_bar(window.app_handle()),
                    _ => {}
                }
            }
            if window.label() == BAR
                && let tauri::WindowEvent::Moved(position) = event
                && let Some(shell) = window.app_handle().try_state::<Arc<Shell>>()
                // Hanging under the icon is not a place the user chose.
                && !shell.bar_quick.load(Ordering::SeqCst)
            {
                *shell.bar_position.lock().unwrap() = (Some((position.x, position.y)), true);
            }
        })
        .setup(setup)
        .invoke_handler(tauri::generate_handler![
            app_info,
            get_settings,
            save_settings,
            set_api_key,
            has_api_key,
            set_openai_key,
            has_openai_key,
            get_permissions,
            open_permission_settings,
            submit_prompt,
            get_status,
            stop_session,
            resume_session,
            confirm_response,
            get_action_log,
            voice_start,
            voice_stop,
            voice_cancel,
            voice_until_silence,
            voice_microphones,
            ui_trace,
            bar_drag_start,
            bar_drag_end,
            voice_models,
            voice_download_model,
            voice_delete_model,
            voice_setup_status,
            voice_cancel_setup,
            voice_recommendation,
            voice_choose_language,
            voice_skip_setup,
            get_mcp_info,
            learned_places,
            forget_places,
            open_settings_window,
            hide_bar,
            quit_app,
        ])
        .build(tauri::generate_context!())
        .expect("error while building OnTheFly")
        .run(|app, event| match event {
            // Closing the settings window must not quit a tray application.
            tauri::RunEvent::ExitRequested { api, code, .. } if code.is_none() => api.prevent_exit(),
            // Quitting closes every window: put the converted ones back
            // first, or closing them crashes (see `layer::restore`).
            tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit => {
                for label in [BAR, overlay::OVERLAY] {
                    if let Some(window) = app.get_webview_window(label) {
                        layer::restore(&window);
                    }
                }
            }
            _ => {}
        });
}
