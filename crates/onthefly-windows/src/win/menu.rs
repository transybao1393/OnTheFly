//! Shortcuts from a window's classic (Win32) menu.
//!
//! Classic menus are plain data that the system keeps for the window, so the
//! whole tree can be read without opening a single menu: each item's text is
//! "&Save\tCtrl+S", with the shortcut after the tab.

use std::time::Instant;

use onthefly_types::AppShortcut;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    GetMenu, GetMenuItemCount, GetMenuStringW, GetSubMenu, HMENU, MF_BYPOSITION,
};

use crate::logic;

const MAX_DEPTH: usize = 6;
const MAX_ITEMS_PER_MENU: i32 = 200;

/// Append the shortcuts of `hwnd`'s menu bar to `out`, as "File > Save".
pub fn classic_menu_shortcuts(hwnd: HWND, deadline: Instant, max: usize, out: &mut Vec<AppShortcut>) {
    if hwnd.is_invalid() {
        return;
    }
    // SAFETY: a window without a menu yields a null handle, checked in `walk`.
    let menu = unsafe { GetMenu(hwnd) };
    walk(menu, "", 0, deadline, max, out);
}

fn walk(menu: HMENU, path: &str, depth: usize, deadline: Instant, max: usize, out: &mut Vec<AppShortcut>) {
    if menu.0.is_null() || depth >= MAX_DEPTH {
        return;
    }
    // SAFETY: `menu` is a non-null handle from the system; a stale handle
    // makes these calls fail (-1 / 0), which is handled.
    let count = unsafe { GetMenuItemCount(Some(menu)) }.min(MAX_ITEMS_PER_MENU);
    for position in 0..count.max(0) {
        if out.len() >= max || Instant::now() >= deadline {
            return;
        }
        let mut buf = [0u16; 256];
        // SAFETY: `buf` is a valid, writable buffer; the length is taken from it.
        let n = unsafe { GetMenuStringW(menu, position as u32, Some(&mut buf), MF_BYPOSITION) };
        let text = String::from_utf16_lossy(&buf[..n.clamp(0, buf.len() as i32) as usize]);
        let (label, accelerator) = logic::split_menu_text(&text);
        if label.is_empty() {
            continue; // separator or owner-drawn item
        }
        let label = logic::clean_text(&label, 80);
        let item_path = if path.is_empty() { label } else { format!("{path} > {label}") };
        if let Some(keys) = accelerator.as_deref().and_then(logic::normalise_accelerator) {
            out.push(AppShortcut { keys, action: item_path.clone() });
        }
        // SAFETY: as above; null when the item has no submenu.
        let submenu = unsafe { GetSubMenu(menu, position) };
        walk(submenu, &item_path, depth + 1, deadline, max, out);
    }
}
