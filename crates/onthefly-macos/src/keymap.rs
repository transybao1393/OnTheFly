//! Pure key mapping: `onthefly_types::keys` -> macOS virtual key codes and
//! event flags (US ANSI layout), plus text chunking for Unicode typing.

use onthefly_types::keys::{Key, KeyCombo, Modifier};

pub const FLAG_SHIFT: u64 = 0x0002_0000;
pub const FLAG_CTRL: u64 = 0x0004_0000;
pub const FLAG_ALT: u64 = 0x0008_0000;
pub const FLAG_CMD: u64 = 0x0010_0000;
pub const FLAG_NUMPAD: u64 = 0x0020_0000;
pub const FLAG_FN: u64 = 0x0080_0000;

pub const KEY_RETURN: u16 = 36;
pub const KEY_TAB: u16 = 48;
pub const KEY_ESCAPE: u16 = 53;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mapped {
    /// A virtual key with event flags.
    Stroke { code: u16, flags: u64 },
    /// A character with no key on the US layout and no modifiers: type it.
    Unicode(char),
}

pub fn modifier_flag(m: Modifier) -> u64 {
    match m {
        Modifier::Cmd => FLAG_CMD,
        Modifier::Ctrl => FLAG_CTRL,
        Modifier::Alt => FLAG_ALT,
        Modifier::Shift => FLAG_SHIFT,
    }
}

pub fn modifier_flags(mods: &[Modifier]) -> u64 {
    mods.iter().fold(0, |acc, m| acc | modifier_flag(*m))
}

/// Key code for a character on the US ANSI layout, and whether it needs Shift.
pub fn char_keycode(c: char) -> Option<(u16, bool)> {
    let base = |c: char| -> Option<u16> {
        Some(match c {
            'a' => 0, 's' => 1, 'd' => 2, 'f' => 3, 'h' => 4, 'g' => 5, 'z' => 6, 'x' => 7,
            'c' => 8, 'v' => 9, 'b' => 11, 'q' => 12, 'w' => 13, 'e' => 14, 'r' => 15,
            'y' => 16, 't' => 17, '1' => 18, '2' => 19, '3' => 20, '4' => 21, '6' => 22,
            '5' => 23, '=' => 24, '9' => 25, '7' => 26, '-' => 27, '8' => 28, '0' => 29,
            ']' => 30, 'o' => 31, 'u' => 32, '[' => 33, 'i' => 34, 'p' => 35, 'l' => 37,
            'j' => 38, '\'' => 39, 'k' => 40, ';' => 41, '\\' => 42, ',' => 43, '/' => 44,
            'n' => 45, 'm' => 46, '.' => 47, '`' => 50, ' ' => 49,
            _ => return None,
        })
    };
    if let Some(code) = base(c) {
        return Some((code, false));
    }
    if c.is_ascii_uppercase() {
        return base(c.to_ascii_lowercase()).map(|code| (code, true));
    }
    let unshifted = match c {
        '!' => '1', '@' => '2', '#' => '3', '$' => '4', '%' => '5', '^' => '6', '&' => '7',
        '*' => '8', '(' => '9', ')' => '0', '_' => '-', '+' => '=', '{' => '[', '}' => ']',
        '|' => '\\', ':' => ';', '"' => '\'', '<' => ',', '>' => '.', '?' => '/', '~' => '`',
        _ => return None,
    };
    base(unshifted).map(|code| (code, true))
}

/// Virtual key code of a modifier key (the left-hand one).
pub fn modifier_keycode(m: Modifier) -> u16 {
    match m {
        Modifier::Cmd => 55,
        Modifier::Shift => 56,
        Modifier::Alt => 58,
        Modifier::Ctrl => 59,
    }
}

/// Parse a list of modifier names ("cmd", "option"...) into event flags.
pub fn parse_modifier_flags(names: &[String]) -> Result<u64, String> {
    let mut flags = 0;
    for name in names {
        let m = onthefly_types::keys::parse_modifier(name).ok_or_else(|| format!("unknown modifier \"{name}\""))?;
        flags |= modifier_flag(m);
    }
    Ok(flags)
}

/// Name (in `Action::Key` form) of a virtual key code on the US layout.
pub fn keycode_name(code: u16) -> Option<String> {
    let name = match code {
        36 | 76 => "enter",
        48 => "tab",
        49 => "space",
        51 => "backspace",
        53 => "escape",
        117 => "delete",
        126 => "up",
        125 => "down",
        123 => "left",
        124 => "right",
        115 => "home",
        119 => "end",
        116 => "pageup",
        121 => "pagedown",
        24 => "=",
        _ => {
            const F: [u16; 20] =
                [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111, 105, 107, 113, 106, 64, 79, 80, 90];
            if let Some(i) = F.iter().position(|c| *c == code) {
                return Some(format!("f{}", i + 1));
            }
            return "abcdefghijklmnopqrstuvwxyz0123456789-[];'\\,./`"
                .chars()
                .find(|c| char_keycode(*c) == Some((code, false)))
                .map(String::from);
        }
    };
    Some(name.to_string())
}

/// Map a combo to a key press. `layout` is the active keyboard layout's
/// character table; characters it does not carry (and every character when
/// it is `None`) fall back to the US ANSI positions, which is also what
/// macOS itself does for Command shortcuts on non-Latin layouts.
pub fn map_combo(combo: &KeyCombo, layout: Option<&std::collections::HashMap<char, (u16, bool)>>) -> Result<Mapped, String> {
    let mods = modifier_flags(&combo.modifiers);
    let (code, extra) = match combo.key {
        Key::Char(c) => match layout.and_then(|l| l.get(&c).copied()).or_else(|| char_keycode(c)) {
            Some((code, shift)) => (code, if shift { FLAG_SHIFT } else { 0 }),
            None if combo.modifiers.is_empty() && !c.is_control() => return Ok(Mapped::Unicode(c)),
            None => return Err(format!("no key for \"{c}\" on the US keyboard layout")),
        },
        Key::Enter => (KEY_RETURN, 0),
        Key::Tab => (KEY_TAB, 0),
        Key::Escape => (KEY_ESCAPE, 0),
        Key::Space => (49, 0),
        Key::Backspace => (51, 0),
        Key::Delete => (117, FLAG_FN),
        Key::Up => (126, FLAG_FN | FLAG_NUMPAD),
        Key::Down => (125, FLAG_FN | FLAG_NUMPAD),
        Key::Left => (123, FLAG_FN | FLAG_NUMPAD),
        Key::Right => (124, FLAG_FN | FLAG_NUMPAD),
        Key::Home => (115, FLAG_FN),
        Key::End => (119, FLAG_FN),
        Key::PageUp => (116, FLAG_FN),
        Key::PageDown => (121, FLAG_FN),
        Key::F(n) => {
            const F: [u16; 20] =
                [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111, 105, 107, 113, 106, 64, 79, 80, 90];
            match F.get((n as usize).wrapping_sub(1)) {
                Some(code) => (*code, FLAG_FN),
                None => return Err(format!("F{n} does not exist on macOS (F1 to F20 only)")),
            }
        }
    };
    Ok(Mapped::Stroke { code, flags: mods | extra })
}

/// One step of typing literal text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeStep {
    /// UTF-16 for one user-perceived character (base + combining marks).
    Text(Vec<u16>),
    Return,
    Tab,
}

fn is_joiner_or_mark(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F
        | 0xFE00..=0xFE0F | 0x200D | 0x1F3FB..=0x1F3FF | 0xE0100..=0xE01EF)
}

/// Split text into typing steps. Combining marks, variation selectors and
/// ZWJ sequences stay with their base character so no event splits a
/// character in half; "\r\n" becomes a single Return.
pub fn type_steps(text: &str) -> Vec<TypeStep> {
    const MAX_UNITS: usize = 20;
    let mut steps: Vec<TypeStep> = Vec::new();
    let mut join_next = false;
    let mut prev_cr = false;
    for c in text.chars() {
        let was_cr = std::mem::replace(&mut prev_cr, c == '\r');
        match c {
            '\n' if was_cr => {}
            '\n' | '\r' => {
                steps.push(TypeStep::Return);
                join_next = false;
            }
            '\t' => {
                steps.push(TypeStep::Tab);
                join_next = false;
            }
            c if c.is_control() => {}
            c => {
                let mut buf = [0u16; 2];
                let units = c.encode_utf16(&mut buf);
                let attach = join_next || is_joiner_or_mark(c);
                match steps.last_mut() {
                    Some(TypeStep::Text(last)) if attach && last.len() + units.len() <= MAX_UNITS => {
                        last.extend_from_slice(units)
                    }
                    _ => steps.push(TypeStep::Text(units.to_vec())),
                }
                join_next = c == '\u{200D}';
            }
        }
    }
    steps
}

#[cfg(test)]
mod tests {
    use super::*;
    use onthefly_types::keys::parse_combo;

    fn stroke(s: &str) -> (u16, u64) {
        match map_combo(&parse_combo(s).unwrap(), None).unwrap() {
            Mapped::Stroke { code, flags } => (code, flags),
            other => panic!("{s}: {other:?}"),
        }
    }

    #[test]
    fn maps_chords() {
        assert_eq!(stroke("cmd+c"), (8, FLAG_CMD));
        assert_eq!(stroke("ctrl+shift+t"), (17, FLAG_CTRL | FLAG_SHIFT));
        assert_eq!(stroke("win+alt+space"), (49, FLAG_CMD | FLAG_ALT));
        assert_eq!(stroke("enter"), (36, 0));
        assert_eq!(stroke("escape"), (53, 0));
        assert_eq!(stroke("backspace"), (51, 0));
        assert_eq!(stroke("delete"), (117, FLAG_FN));
        assert_eq!(stroke("cmd+left"), (123, FLAG_CMD | FLAG_FN | FLAG_NUMPAD));
        assert_eq!(stroke("f5"), (96, FLAG_FN));
        assert_eq!(stroke("f20"), (90, FLAG_FN));
    }

    #[test]
    fn shifted_symbols_add_shift() {
        assert_eq!(stroke("cmd+plus"), (24, FLAG_CMD | FLAG_SHIFT));
        assert_eq!(stroke("cmd+minus"), (27, FLAG_CMD));
        assert_eq!(stroke("?"), (44, FLAG_SHIFT));
        assert_eq!(stroke("cmd+,"), (43, FLAG_CMD));
    }

    #[test]
    fn unmapped_keys() {
        assert_eq!(map_combo(&parse_combo("é").unwrap(), None), Ok(Mapped::Unicode('é')));
        assert!(map_combo(&parse_combo("cmd+é").unwrap(), None).is_err());
        assert!(map_combo(&parse_combo("f21").unwrap(), None).is_err());
    }

    #[test]
    fn chords_follow_the_active_layout() {
        // AZERTY: "a" sits on the US "q" key, "é" on the "2" key, "1" needs Shift.
        let layout: std::collections::HashMap<char, (u16, bool)> =
            [('a', (12, false)), ('é', (19, false)), ('1', (18, true))].into_iter().collect();
        let go = |s: &str| map_combo(&parse_combo(s).unwrap(), Some(&layout)).unwrap();
        assert_eq!(go("cmd+a"), Mapped::Stroke { code: 12, flags: FLAG_CMD });
        assert_eq!(go("cmd+é"), Mapped::Stroke { code: 19, flags: FLAG_CMD });
        assert_eq!(go("cmd+1"), Mapped::Stroke { code: 18, flags: FLAG_CMD | FLAG_SHIFT });
        // Not on this layout: US position, as macOS does for Command shortcuts.
        assert_eq!(go("cmd+c"), Mapped::Stroke { code: 8, flags: FLAG_CMD });
        // Named keys never depend on the layout.
        assert_eq!(go("cmd+enter"), Mapped::Stroke { code: 36, flags: FLAG_CMD });
    }

    #[test]
    fn key_names_reverse_the_table() {
        assert_eq!(keycode_name(0).as_deref(), Some("a"));
        assert_eq!(keycode_name(43).as_deref(), Some(","));
        assert_eq!(keycode_name(76).as_deref(), Some("enter"));
        assert_eq!(keycode_name(90).as_deref(), Some("f20"));
        assert_eq!(keycode_name(127), None);
        for name in ["enter", "tab", "space", "backspace", "escape", "delete", "up", "home", "pagedown", "f7", "k", "="] {
            let Mapped::Stroke { code, .. } = map_combo(&parse_combo(name).unwrap(), None).unwrap() else { panic!() };
            assert_eq!(keycode_name(code).as_deref(), Some(name));
        }
    }

    #[test]
    fn modifier_lists() {
        assert_eq!(parse_modifier_flags(&["cmd".into(), "Option".into()]), Ok(FLAG_CMD | FLAG_ALT));
        assert_eq!(parse_modifier_flags(&[]), Ok(0));
        assert!(parse_modifier_flags(&["hyper".into()]).is_err());
        assert_eq!(modifier_keycode(Modifier::Shift), 56);
    }

    #[test]
    fn every_keycode_is_unique() {
        let mut seen = std::collections::HashMap::new();
        for c in "abcdefghijklmnopqrstuvwxyz0123456789=-[]';\\,./` ".chars() {
            let (code, shift) = char_keycode(c).unwrap();
            assert!(!shift);
            assert!(seen.insert(code, c).is_none(), "duplicate key code {code} for {c}");
        }
        assert_eq!(seen.len(), 48);
    }

    fn text(s: &str) -> TypeStep {
        TypeStep::Text(s.encode_utf16().collect())
    }

    #[test]
    fn typing_keeps_characters_whole() {
        // Precomposed Vietnamese: one step per letter.
        assert_eq!(type_steps("Việt"), vec![text("V"), text("i"), text("ệ"), text("t")]);
        // Decomposed: e + dot below + circumflex stay together.
        assert_eq!(type_steps("e\u{0323}\u{0302}x"), vec![text("e\u{0323}\u{0302}"), text("x")]);
        // Astral characters keep their surrogate pair; ZWJ sequences stay joined.
        assert_eq!(type_steps("a😀"), vec![text("a"), text("😀")]);
        assert_eq!(type_steps("👩\u{200D}💻"), vec![text("👩\u{200D}💻")]);
    }

    #[test]
    fn typing_maps_whitespace_keys() {
        assert_eq!(
            type_steps("a\r\nb\tc\nd"),
            vec![text("a"), TypeStep::Return, text("b"), TypeStep::Tab, text("c"), TypeStep::Return, text("d")]
        );
        assert_eq!(type_steps("a\u{0007}b"), vec![text("a"), text("b")]);
        assert!(type_steps("").is_empty());
    }
}
