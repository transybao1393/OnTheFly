//! Input validation: reject malformed or absurd actions before anything else
//! looks at them. Pure functions; the error string is shown to the model.

use onthefly_types::keys;
use onthefly_types::{Action, Target};

pub const MAX_TEXT_CHARS: usize = 10_000;
pub const MAX_WAIT_MS: u64 = 10_000;
/// Wheel lines per scroll action, each axis.
pub const MAX_SCROLL: i32 = 100;
pub const MAX_URL_CHARS: usize = 2_048;
pub const MAX_APP_NAME_CHARS: usize = 100;
pub const MAX_ELEMENT_ID_CHARS: usize = 64;

/// Longest long-press, in milliseconds.
pub const MAX_HOLD_MS: u32 = 5_000;
/// Most intermediate points in one drag.
pub const MAX_DRAG_VIA: usize = 16;

fn check_modifiers(modifiers: &[String]) -> Result<(), String> {
    if modifiers.len() > 4 {
        return Err("too many modifiers".into());
    }
    for m in modifiers {
        if keys::parse_modifier(m).is_none() {
            return Err(format!("unknown modifier \"{}\"", clip(m)));
        }
    }
    Ok(())
}

/// Checks that need no knowledge of the screen.
pub fn check(action: &Action) -> Result<(), String> {
    match action {
        Action::Click { target, count, modifiers, hold_ms, .. } => {
            check_target(target)?;
            if !(1..=3).contains(count) {
                return Err(format!("click count must be 1, 2 or 3, not {count}"));
            }
            if *hold_ms > MAX_HOLD_MS {
                return Err(format!("hold_ms must be at most {MAX_HOLD_MS}"));
            }
            check_modifiers(modifiers)
        }
        Action::Move { target } | Action::MouseDown { target, .. } => check_target(target),
        Action::MouseUp { target, .. } => target.as_ref().map_or(Ok(()), check_target),
        Action::Drag { from, to, via, modifiers, .. } => {
            check_target(from)?;
            check_target(to)?;
            if via.len() > MAX_DRAG_VIA {
                return Err(format!("a drag can pass through at most {MAX_DRAG_VIA} points"));
            }
            via.iter().try_for_each(check_target)?;
            check_modifiers(modifiers)
        }
        Action::Scroll { at, dx, dy, modifiers } => {
            if let Some(at) = at {
                check_target(at)?;
            }
            if *dx == 0 && *dy == 0 {
                return Err("scroll needs a non-zero dx or dy".into());
            }
            // unsigned_abs: i32::MIN has no positive counterpart.
            if dx.unsigned_abs() > MAX_SCROLL as u32 || dy.unsigned_abs() > MAX_SCROLL as u32 {
                return Err(format!("scroll amount must be within {MAX_SCROLL} lines"));
            }
            check_modifiers(modifiers)
        }
        Action::KeyDown { key } | Action::KeyUp { key } => {
            crate::risk::parse_single_key(key).map(|_| ()).map_err(|e| clip(&e))
        }
        Action::TypeText { text } => {
            if text.is_empty() {
                return Err("text is empty".into());
            }
            if text.chars().count() > MAX_TEXT_CHARS {
                return Err(format!("text is longer than {MAX_TEXT_CHARS} characters; type it in smaller pieces"));
            }
            Ok(())
        }
        Action::Key { combo } => keys::parse_combo(combo).map(|_| ()).map_err(|e| clip(&e)),
        Action::OpenApp { name } => check_app_name(name),
        Action::OpenUrl { url } => check_url(url),
        Action::Wait { ms } => {
            if *ms > MAX_WAIT_MS {
                return Err(format!("wait must be at most {MAX_WAIT_MS} ms"));
            }
            Ok(())
        }
    }
}

/// Checks that every coordinate lies inside observation space.
pub fn check_points(action: &Action, width: u32, height: u32) -> Result<(), String> {
    let inside = |t: &Target| match t {
        Target::Point { x, y } => {
            if *x >= 0.0 && *y >= 0.0 && *x < f64::from(width) && *y < f64::from(height) {
                Ok(())
            } else {
                Err(format!("({x:.0}, {y:.0}) is outside the {width}x{height} screen; observe again"))
            }
        }
        Target::Element { .. } => Ok(()),
    };
    match action {
        Action::Click { target, .. } | Action::Move { target } | Action::MouseDown { target, .. } => inside(target),
        Action::Drag { from, to, via, .. } => {
            inside(from)?;
            via.iter().try_for_each(inside)?;
            inside(to)
        }
        Action::Scroll { at: Some(at), .. } | Action::MouseUp { target: Some(at), .. } => inside(at),
        _ => Ok(()),
    }
}

fn check_target(target: &Target) -> Result<(), String> {
    match target {
        Target::Point { x, y } => {
            if x.is_finite() && y.is_finite() {
                Ok(())
            } else {
                Err("coordinates must be finite numbers".into())
            }
        }
        Target::Element { element } => {
            if element.trim().is_empty() {
                Err("element id is empty".into())
            } else if element.chars().count() > MAX_ELEMENT_ID_CHARS || element.chars().any(char::is_control) {
                Err("element id is not valid".into())
            } else {
                Ok(())
            }
        }
    }
}

/// An application *name*: never a path, a command line or a URL.
fn check_app_name(name: &str) -> Result<(), String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("app name is empty".into());
    }
    if trimmed.chars().count() > MAX_APP_NAME_CHARS {
        return Err("app name is too long".into());
    }
    if trimmed.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':' | '"' | '\'' | '`' | '|' | '<' | '>')) {
        return Err("give the application's name, not a path or a command".into());
    }
    if trimmed.starts_with('-') {
        return Err("app name must not start with a dash".into());
    }
    Ok(())
}

/// http(s) only, with a host, and none of the characters a valid URL must
/// percent-encode anyway.
fn check_url(url: &str) -> Result<(), String> {
    if url.chars().count() > MAX_URL_CHARS {
        return Err(format!("URL is longer than {MAX_URL_CHARS} characters"));
    }
    let lower = url.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .ok_or_else(|| "only http:// and https:// URLs can be opened".to_string())?;
    if url.chars().any(|c| c.is_control() || c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '<' | '>' | '\\' | '^' | '|' | '{' | '}')) {
        return Err("URL contains characters that must be percent-encoded".into());
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    // Drop any userinfo and port.
    let host = host.rsplit('@').next().unwrap_or("");
    let host = host.split(':').next().unwrap_or("");
    if host.is_empty() || host.starts_with('-') {
        return Err("URL has no host".into());
    }
    Ok(())
}

fn clip(s: &str) -> String {
    let mut out: String = s.chars().filter(|c| !c.is_control()).take(120).collect();
    if s.chars().count() > 120 {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use onthefly_types::MouseButton;

    fn click_at(x: f64, y: f64, count: u8, modifiers: &[&str]) -> Action {
        Action::Click {
            target: Target::Point { x, y },
            button: MouseButton::Left,
            count,
            modifiers: mods(modifiers),
            hold_ms: 0,
        }
    }

    fn mods(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    fn drag(from: Target, to: Target) -> Action {
        Action::Drag { from, to, via: vec![], button: MouseButton::Left, modifiers: vec![] }
    }

    fn scroll(at: Option<Target>, dx: i32, dy: i32) -> Action {
        Action::Scroll { at, dx, dy, modifiers: vec![] }
    }

    fn el(id: &str) -> Target {
        Target::Element { element: id.into() }
    }

    #[test]
    fn static_checks() {
        let p = Target::Point { x: 1.0, y: 1.0 };
        let table: Vec<(Action, bool)> = vec![
            (click_at(1.0, 1.0, 1, &[]), true),
            (click_at(1.0, 1.0, 3, &["cmd", "shift"]), true),
            (click_at(1.0, 1.0, 0, &[]), false),
            (click_at(1.0, 1.0, 4, &[]), false),
            (click_at(1.0, 1.0, 1, &["hyper"]), false),
            (click_at(f64::NAN, 1.0, 1, &[]), false),
            (click_at(1.0, f64::INFINITY, 1, &[]), false),
            (Action::Move { target: el("e1") }, true),
            (Action::Move { target: el("") }, false),
            (Action::Move { target: el("  ") }, false),
            (Action::Move { target: el(&"e".repeat(65)) }, false),
            (Action::Move { target: el("e1\n") }, false),
            (drag(p.clone(), el("e2")), true),
            (drag(p.clone(), el("")), false),
            (scroll(None, 0, 5), true),
            (scroll(None, -100, 100), true),
            (scroll(None, 0, 0), false),
            (scroll(None, 0, 101), false),
            (scroll(None, i32::MIN, 0), false),
            (scroll(Some(el("")), 0, 1), false),
            (Action::TypeText { text: "xin chào".into() }, true),
            (Action::TypeText { text: "a".repeat(MAX_TEXT_CHARS) }, true),
            (Action::TypeText { text: String::new() }, false),
            (Action::TypeText { text: "a".repeat(MAX_TEXT_CHARS + 1) }, false),
            (Action::Key { combo: "cmd+shift+t".into() }, true),
            (Action::Key { combo: "enter".into() }, true),
            (Action::Key { combo: String::new() }, false),
            (Action::Key { combo: "cmd+".into() }, false),
            (Action::Key { combo: "hyper+a".into() }, false),
            (Action::Key { combo: "cmd+banana".into() }, false),
            (Action::OpenApp { name: "Safari".into() }, true),
            (Action::OpenApp { name: "Visual Studio Code".into() }, true),
            (Action::OpenApp { name: "  ".into() }, false),
            (Action::OpenApp { name: "/bin/sh".into() }, false),
            (Action::OpenApp { name: "C:\\Windows\\cmd.exe".into() }, false),
            (Action::OpenApp { name: "..\\evil".into() }, false),
            (Action::OpenApp { name: "-n Terminal".into() }, false),
            (Action::OpenApp { name: "Safari\nTerminal".into() }, false),
            (Action::OpenApp { name: "a".repeat(101) }, false),
            (Action::OpenUrl { url: "https://example.com".into() }, true),
            (Action::OpenUrl { url: "HTTP://Example.com/a?b=c&d=e#f".into() }, true),
            (Action::OpenUrl { url: "https://user@example.com:8443/x".into() }, true),
            (Action::OpenUrl { url: "file:///etc/passwd".into() }, false),
            (Action::OpenUrl { url: "javascript:alert(1)".into() }, false),
            (Action::OpenUrl { url: "ms-settings:privacy".into() }, false),
            (Action::OpenUrl { url: "example.com".into() }, false),
            (Action::OpenUrl { url: "https://".into() }, false),
            (Action::OpenUrl { url: "https:///path".into() }, false),
            (Action::OpenUrl { url: "https://a.com/ b".into() }, false),
            (Action::OpenUrl { url: "https://a.com/\"&calc".into() }, false),
            (Action::OpenUrl { url: " https://a.com".into() }, false),
            (Action::OpenUrl { url: format!("https://a.com/{}", "a".repeat(MAX_URL_CHARS)) }, false),
            // Long press.
            (Action::Click { target: p.clone(), button: MouseButton::Left, count: 1, modifiers: vec![], hold_ms: 5_000 }, true),
            (Action::Click { target: p.clone(), button: MouseButton::Left, count: 1, modifiers: vec![], hold_ms: 5_001 }, false),
            // Drag through points, with a button and modifiers.
            (Action::Drag { from: p.clone(), to: p.clone(), via: vec![p.clone(); MAX_DRAG_VIA], button: MouseButton::Right, modifiers: mods(&["alt"]) }, true),
            (Action::Drag { from: p.clone(), to: p.clone(), via: vec![p.clone(); MAX_DRAG_VIA + 1], button: MouseButton::Left, modifiers: vec![] }, false),
            (Action::Drag { from: p.clone(), to: p.clone(), via: vec![el("")], button: MouseButton::Left, modifiers: vec![] }, false),
            (Action::Drag { from: p.clone(), to: p.clone(), via: vec![Target::Point { x: f64::NAN, y: 0.0 }], button: MouseButton::Left, modifiers: vec![] }, false),
            (Action::Drag { from: p.clone(), to: p.clone(), via: vec![], button: MouseButton::Left, modifiers: mods(&["hyper"]) }, false),
            (Action::Scroll { at: None, dx: 0, dy: 1, modifiers: mods(&["ctrl"]) }, true),
            (Action::Scroll { at: None, dx: 0, dy: 1, modifiers: mods(&["zoom"]) }, false),
            (Action::Scroll { at: None, dx: 0, dy: 1, modifiers: mods(&["cmd", "ctrl", "alt", "shift", "cmd"]) }, false),
            // Press and release.
            (Action::MouseDown { target: p.clone(), button: MouseButton::Left }, true),
            (Action::MouseDown { target: el(""), button: MouseButton::Left }, false),
            (Action::MouseUp { target: None, button: MouseButton::Left }, true),
            (Action::MouseUp { target: Some(el("e1")), button: MouseButton::Right }, true),
            (Action::MouseUp { target: Some(el("")), button: MouseButton::Left }, false),
            (Action::KeyDown { key: "cmd".into() }, true),
            (Action::KeyDown { key: "a".into() }, true),
            (Action::KeyDown { key: "enter".into() }, true),
            (Action::KeyDown { key: "cmd+a".into() }, false),
            (Action::KeyDown { key: String::new() }, false),
            (Action::KeyDown { key: "banana".into() }, false),
            (Action::KeyUp { key: "shift".into() }, true),
            (Action::KeyUp { key: "shift+a".into() }, false),
            (Action::Wait { ms: 0 }, true),
            (Action::Wait { ms: MAX_WAIT_MS }, true),
            (Action::Wait { ms: MAX_WAIT_MS + 1 }, false),
        ];
        for (action, ok) in table {
            let got = check(&action);
            let shown = format!("{action:?}");
            let shown: String = shown.chars().take(80).collect();
            assert_eq!(got.is_ok(), ok, "{shown} -> {got:?}");
        }
    }

    #[test]
    fn coordinates_must_be_on_screen() {
        let table: &[(f64, f64, bool)] = &[
            (0.0, 0.0, true),
            (99.9, 49.9, true),
            (50.0, 25.0, true),
            (100.0, 25.0, false),
            (50.0, 50.0, false),
            (-1.0, 25.0, false),
            (50.0, -0.5, false),
            (1e9, 1e9, false),
        ];
        for (x, y, ok) in table {
            let p = Target::Point { x: *x, y: *y };
            let on = Target::Point { x: 1.0, y: 1.0 };
            let actions = [
                click_at(*x, *y, 1, &[]),
                Action::Move { target: p.clone() },
                drag(p.clone(), on.clone()),
                drag(on.clone(), p.clone()),
                scroll(Some(p.clone()), 0, 1),
                Action::Drag { from: on.clone(), to: on.clone(), via: vec![on.clone(), p.clone()], button: MouseButton::Left, modifiers: vec![] },
                Action::MouseDown { target: p.clone(), button: MouseButton::Left },
                Action::MouseUp { target: Some(p.clone()), button: MouseButton::Left },
            ];
            for action in actions {
                assert_eq!(check_points(&action, 100, 50).is_ok(), *ok, "{action:?}");
            }
        }
        // Elements and actions without a position are not this check's business.
        assert!(check_points(&Action::Move { target: el("e1") }, 100, 50).is_ok());
        assert!(check_points(&scroll(None, 0, 1), 100, 50).is_ok());
        assert!(check_points(&Action::TypeText { text: "x".into() }, 100, 50).is_ok());
        assert!(check_points(&Action::MouseUp { target: None, button: MouseButton::Left }, 100, 50).is_ok());
    }
}
