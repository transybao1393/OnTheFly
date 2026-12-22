//! Pure conversion of a menu item's key equivalent (as the accessibility API
//! reports it) into `Action::Key` form, e.g. "shift+cmd+g".

use crate::keymap::keycode_name;

// kAXMenuItemModifier*
const MOD_SHIFT: i64 = 1;
const MOD_OPTION: i64 = 2;
const MOD_CONTROL: i64 = 4;
const MOD_NO_COMMAND: i64 = 8;

/// Modifier prefix for an `AXMenuItemCmdModifiers` mask. Command is implied
/// unless the "no command" bit is set.
pub fn modifier_prefix(mask: i64) -> String {
    let mut out = String::new();
    if mask & MOD_CONTROL != 0 {
        out.push_str("ctrl+");
    }
    if mask & MOD_OPTION != 0 {
        out.push_str("alt+");
    }
    if mask & MOD_SHIFT != 0 {
        out.push_str("shift+");
    }
    if mask & MOD_NO_COMMAND == 0 {
        out.push_str("cmd+");
    }
    out
}

/// Key name for an `AXMenuItemCmdChar` string.
pub fn key_from_char(s: &str) -> Option<String> {
    let mut chars = s.chars();
    let c = match (chars.next(), chars.next()) {
        (Some(c), None) => c,
        _ => return None,
    };
    let name = match c {
        '\r' | '\n' | '\u{3}' => "enter",
        '\t' | '\u{19}' => "tab",
        '\u{1b}' => "escape",
        ' ' => "space",
        '\u{8}' | '\u{7f}' => "backspace",
        '+' => "plus",
        // NS*FunctionKey private-use code points.
        '\u{F700}' => "up",
        '\u{F701}' => "down",
        '\u{F702}' => "left",
        '\u{F703}' => "right",
        '\u{F728}' => "delete",
        '\u{F729}' => "home",
        '\u{F72B}' => "end",
        '\u{F72C}' => "pageup",
        '\u{F72D}' => "pagedown",
        '\u{F704}'..='\u{F71B}' => return Some(format!("f{}", c as u32 - 0xF704 + 1)),
        c if c.is_control() || ('\u{F700}'..='\u{F8FF}').contains(&c) => return None,
        c => return Some(c.to_lowercase().collect()),
    };
    Some(name.to_string())
}

/// Key name for an `AXMenuItemCmdGlyph` (the kMenu*Glyph constants).
pub fn key_from_glyph(glyph: i64) -> Option<String> {
    let name = match glyph {
        0x02 | 0x03 => "tab",
        0x04 | 0x0B | 0x0C | 0x0D => "enter",
        0x09 => "space",
        0x0A => "delete",
        0x17 => "backspace",
        0x1B => "escape",
        0x62 => "pageup",
        0x6B => "pagedown",
        0x64 => "left",
        0x65 => "right",
        0x68 => "up",
        0x6A => "down",
        0x66 => "home",
        0x69 => "end",
        0x6F..=0x7A => return Some(format!("f{}", glyph - 0x6F + 1)),
        0x87..=0x89 => return Some(format!("f{}", glyph - 0x87 + 13)),
        _ => return None,
    };
    Some(name.to_string())
}

/// The shortcut for one menu item, or `None` if it has no usable key
/// equivalent. The character is preferred, then the virtual key, then the
/// glyph.
pub fn shortcut_keys(cmd_char: Option<&str>, virtual_key: Option<i64>, glyph: Option<i64>, modifiers: i64) -> Option<String> {
    let key = cmd_char
        .filter(|s| !s.is_empty())
        .and_then(key_from_char)
        .or_else(|| virtual_key.filter(|v| (0..=127).contains(v)).and_then(|v| keycode_name(v as u16)))
        .or_else(|| glyph.and_then(key_from_glyph))?;
    let keys = format!("{}{key}", modifier_prefix(modifiers));
    // Only hand out what the shared parser accepts.
    onthefly_types::keys::parse_combo(&keys).is_ok().then_some(keys)
}

#[cfg(test)]
mod tests {
    use super::*;
    use onthefly_types::keys::{Key, Modifier, parse_combo};

    #[test]
    fn modifier_masks() {
        assert_eq!(modifier_prefix(0), "cmd+");
        assert_eq!(modifier_prefix(MOD_SHIFT), "shift+cmd+");
        assert_eq!(modifier_prefix(MOD_OPTION | MOD_CONTROL), "ctrl+alt+cmd+");
        assert_eq!(modifier_prefix(MOD_NO_COMMAND), "");
        assert_eq!(modifier_prefix(MOD_NO_COMMAND | MOD_CONTROL | MOD_SHIFT), "ctrl+shift+");
        assert_eq!(modifier_prefix(15), "ctrl+alt+shift+");
    }

    #[test]
    fn characters() {
        assert_eq!(shortcut_keys(Some("S"), None, None, 0).as_deref(), Some("cmd+s"));
        assert_eq!(shortcut_keys(Some("G"), None, None, 1).as_deref(), Some("shift+cmd+g"));
        assert_eq!(shortcut_keys(Some(","), None, None, 0).as_deref(), Some("cmd+,"));
        assert_eq!(shortcut_keys(Some("+"), None, None, 0).as_deref(), Some("cmd+plus"));
        assert_eq!(shortcut_keys(Some("-"), None, None, 0).as_deref(), Some("cmd+-"));
        assert_eq!(shortcut_keys(Some(" "), None, None, 4).as_deref(), Some("ctrl+cmd+space"));
        assert_eq!(shortcut_keys(Some("\r"), None, None, 0).as_deref(), Some("cmd+enter"));
        assert_eq!(shortcut_keys(Some("\u{1b}"), None, None, 8).as_deref(), Some("escape"));
        assert_eq!(shortcut_keys(Some("\u{8}"), None, None, 0).as_deref(), Some("cmd+backspace"));
        assert_eq!(shortcut_keys(Some("\u{F728}"), None, None, 8).as_deref(), Some("delete"));
        assert_eq!(shortcut_keys(Some("\u{F702}"), None, None, 2).as_deref(), Some("alt+cmd+left"));
        assert_eq!(shortcut_keys(Some("\u{F708}"), None, None, 8).as_deref(), Some("f5"));
        assert_eq!(shortcut_keys(Some("É"), None, None, 0).as_deref(), Some("cmd+é"));
    }

    #[test]
    fn virtual_keys_and_glyphs() {
        assert_eq!(shortcut_keys(None, Some(36), None, 0).as_deref(), Some("cmd+enter"));
        assert_eq!(shortcut_keys(Some(""), Some(49), None, 4).as_deref(), Some("ctrl+cmd+space"));
        assert_eq!(shortcut_keys(None, Some(53), None, 8).as_deref(), Some("escape"));
        assert_eq!(shortcut_keys(None, Some(51), None, 0).as_deref(), Some("cmd+backspace"));
        assert_eq!(shortcut_keys(None, Some(117), None, 8).as_deref(), Some("delete"));
        assert_eq!(shortcut_keys(None, Some(126), None, 0).as_deref(), Some("cmd+up"));
        assert_eq!(shortcut_keys(None, Some(96), None, 8).as_deref(), Some("f5"));
        assert_eq!(shortcut_keys(None, Some(0), None, 0).as_deref(), Some("cmd+a"));
        assert_eq!(shortcut_keys(None, None, Some(0x17), 0).as_deref(), Some("cmd+backspace"));
        assert_eq!(shortcut_keys(None, None, Some(0x0A), 8).as_deref(), Some("delete"));
        assert_eq!(shortcut_keys(None, None, Some(0x64), 3).as_deref(), Some("alt+shift+cmd+left"));
        assert_eq!(shortcut_keys(None, None, Some(0x1B), 8).as_deref(), Some("escape"));
        assert_eq!(shortcut_keys(None, None, Some(0x09), 0).as_deref(), Some("cmd+space"));
        assert_eq!(shortcut_keys(None, None, Some(0x0B), 0).as_deref(), Some("cmd+enter"));
        assert_eq!(shortcut_keys(None, None, Some(0x7A), 8).as_deref(), Some("f12"));
        assert_eq!(shortcut_keys(None, None, Some(0x87), 8).as_deref(), Some("f13"));
    }

    #[test]
    fn nothing_usable() {
        assert_eq!(shortcut_keys(None, None, None, 0), None);
        assert_eq!(shortcut_keys(Some(""), None, Some(0), 0), None);
        assert_eq!(shortcut_keys(Some("ab"), None, None, 0), None);
        assert_eq!(shortcut_keys(None, Some(999), None, 0), None);
    }

    #[test]
    fn output_round_trips_through_the_shared_parser() {
        let combo = parse_combo(&shortcut_keys(Some("G"), None, None, 1).unwrap()).unwrap();
        assert_eq!(combo.modifiers, vec![Modifier::Shift, Modifier::Cmd]);
        assert_eq!(combo.key, Key::Char('g'));
        for (vk, key) in [(36, Key::Enter), (48, Key::Tab), (49, Key::Space), (53, Key::Escape), (117, Key::Delete), (123, Key::Left), (111, Key::F(12))] {
            let keys = shortcut_keys(None, Some(vk), None, 6).unwrap();
            let combo = parse_combo(&keys).unwrap();
            assert_eq!(combo.key, key, "{keys}");
            assert_eq!(combo.modifiers, vec![Modifier::Ctrl, Modifier::Alt, Modifier::Cmd]);
        }
    }
}
