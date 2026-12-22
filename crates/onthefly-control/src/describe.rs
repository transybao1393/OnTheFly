//! Human-readable text for confirmation cards and the activity log.
//!
//! Labels, app names, intents and typed text all come from the screen or the
//! model, so they are untrusted: control characters are removed and lengths
//! are capped before anything is shown.

use onthefly_types::{Action, Lang, MouseButton, Target, UiElement};

use crate::text;

const MAX_LABEL: usize = 60;
const MAX_TYPED_PREVIEW: usize = 120;
const MAX_SUMMARY: usize = 300;
/// A URL is shown whole (validation caps it at 2,048 characters): the part
/// that matters to the user may be at the very end.
const MAX_URL_SHOWN: usize = 2_100;
pub const MAX_INTENT: usize = 300;

/// What replaces typed text wherever a password would otherwise be shown.
pub const REDACTED: &str = "••••••••";

/// One line, no control characters, at most `max` characters. A line break is
/// shown as `⏎` because in a terminal it is the difference between typing a
/// command and running it.
pub fn clean(s: &str, max: usize) -> String {
    let mut out = String::new();
    for (taken, c) in s.chars().enumerate() {
        if taken == max {
            out.push('…');
            break;
        }
        out.push(match c {
            '\n' | '\r' => '⏎',
            c if c.is_control() => ' ',
            c => c,
        });
    }
    out
}

fn target(lang: Lang, t: &Target, element: Option<&UiElement>) -> String {
    match (element, t) {
        (Some(e), _) if !e.label.trim().is_empty() => format!("\"{}\"", clean(e.label.trim(), MAX_LABEL)),
        (Some(e), Target::Point { x, y }) => text::at_point(lang, text::role(lang, &e.role), *x, *y),
        (Some(e), Target::Element { .. }) => text::role(lang, &e.role).to_string(),
        (None, Target::Point { x, y }) => format!("({x:.0}, {y:.0})"),
        (None, Target::Element { element }) => text::element(lang, &clean(element, 20)),
    }
}

/// A summary that is safe to show before anything is known about the screen:
/// it never contains typed text.
pub fn early(lang: Lang, action: &Action) -> String {
    match action {
        Action::TypeText { text } => text::type_count(lang, text.chars().count()),
        other => summary(lang, other, &[], false, ""),
    }
}

/// The summary for the confirmation card and the log, e.g.
/// `Click "Delete" in Finder`. `targets` are the elements the action's
/// targets refer to, in order, where known. With `secure` set the typed text
/// is left out entirely.
pub fn summary(lang: Lang, action: &Action, targets: &[Option<UiElement>], secure: bool, app: &str) -> String {
    summary_held(lang, action, targets, secure, app, &[])
}

/// [`summary`], naming the keys that earlier `KeyDown` actions still hold:
/// they change what the action means, so the user must see them.
pub fn summary_held(
    lang: Lang,
    action: &Action,
    targets: &[Option<UiElement>],
    secure: bool,
    app: &str,
    held: &[String],
) -> String {
    let at = |i: usize| targets.get(i).and_then(Option::as_ref);
    let none: &[String] = &[];
    // (what happens, the action's own modifiers, whether it happens in the front app)
    let (mut text, own, in_app) = match action {
        Action::Click { target: t, button, count, modifiers, hold_ms } => {
            let mut s = format!("{} {}", text::click(lang, *button, *count), target(lang, t, at(0)));
            if *hold_ms > 0 {
                s.push_str(&text::and_hold(lang, *hold_ms));
            }
            (s, modifiers.as_slice(), true)
        }
        Action::Drag { from, to, via, button, modifiers } => {
            let mut s = text::drag(lang, &target(lang, from, at(0)), &target(lang, to, at(1)));
            if !via.is_empty() {
                s.push_str(&text::through(lang, via.len()));
            }
            if *button != MouseButton::Left {
                s.push_str(&text::with_button(lang, *button));
            }
            (s, modifiers.as_slice(), true)
        }
        Action::MouseDown { target: t, button } => (text::mouse_down(lang, *button, &target(lang, t, at(0))), none, true),
        Action::MouseUp { target: t, button } => {
            let place = t.as_ref().map(|t| target(lang, t, at(0)));
            (text::mouse_up(lang, *button, place.as_deref()), none, true)
        }
        Action::TypeText { .. } | Action::Key { .. } | Action::KeyDown { .. } if secure => {
            (text::type_secure(lang).to_string(), none, true)
        }
        Action::TypeText { text } => {
            let total = text.chars().count();
            (text::type_text(lang, &clean(text, MAX_TYPED_PREVIEW), total, total > MAX_TYPED_PREVIEW), none, true)
        }
        Action::Key { combo } => (text::press(lang, combo), none, true),
        Action::KeyDown { key } => (text::key_down(lang, key), none, true),
        // Letting go of a key is not affected by what else is held.
        Action::KeyUp { key } => return clean(&text::key_up(lang, key), MAX_SUMMARY),
        Action::Scroll { dx, dy, modifiers, .. } => (text::scroll(lang, *dx, *dy), modifiers.as_slice(), true),
        Action::Move { target: t } => (text::move_to(lang, &target(lang, t, at(0))), none, true),
        // Shown whole: what matters to the user may be at the very end.
        Action::OpenUrl { url } => return text::open(lang, &clean(url, MAX_URL_SHOWN)),
        Action::OpenApp { name } => (text::open(lang, name.trim()), none, false),
        Action::Wait { ms } => (text::wait(lang, *ms), none, false),
    };
    if in_app {
        let mut down: Vec<&str> = Vec::new();
        for name in own.iter().chain(held) {
            if !down.contains(&name.as_str()) {
                down.push(name);
            }
        }
        if !down.is_empty() {
            text.push_str(&text::holding(lang, &clean(&down.join("+"), 60)));
        }
    }
    let text = clean(&text, MAX_SUMMARY);
    let app = app.trim();
    if in_app && !app.is_empty() { text::in_app(lang, &text, &clean(app, MAX_LABEL)) } else { text }
}

/// The action as it may be handed to the UI: typed text into a password
/// field is replaced by a fixed placeholder.
pub fn redact(action: &Action, secure: bool) -> Action {
    match action {
        Action::TypeText { .. } if secure => Action::TypeText { text: REDACTED.to_string() },
        Action::Key { .. } if secure => Action::Key { combo: REDACTED.to_string() },
        Action::KeyDown { .. } if secure => Action::KeyDown { key: REDACTED.to_string() },
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use onthefly_types::Rect;
    use Lang::{En, Vi};

    fn el(role: &str, label: &str) -> Option<UiElement> {
        Some(UiElement {
            id: "e1".into(),
            role: role.into(),
            label: label.into(),
            value: None,
            frame: Rect { x: 0.0, y: 0.0, width: 1.0, height: 1.0 },
            enabled: true,
            focused: false,
        })
    }

    fn drag(from: Target, to: Target) -> Action {
        Action::Drag { from, to, via: vec![], button: MouseButton::Left, modifiers: vec![] }
    }

    fn click(target: Target, count: u8) -> Action {
        Action::Click { target, button: MouseButton::Left, count, modifiers: vec![], hold_ms: 0 }
    }

    #[test]
    fn names_the_label_and_the_app() {
        let by_id = Target::Element { element: "e1".into() };
        let by_point = Target::Point { x: 10.4, y: 20.0 };
        assert_eq!(summary(En, &click(by_id.clone(), 1), &[el("button", "Delete")], false, "Finder"), "Click \"Delete\" in Finder");
        assert_eq!(summary(En, &click(by_id.clone(), 2), &[el("button", "")], false, "Finder"), "Double-click the button in Finder");
        assert_eq!(summary(En, &click(by_point.clone(), 1), &[None], false, ""), "Click (10, 20)");
        assert_eq!(
            summary(En, &drag(by_id, by_point), &[el("image", "a.pdf"), el("button", "Trash")], false, "Finder"),
            "Drag \"a.pdf\" to \"Trash\" in Finder"
        );
        assert_eq!(summary(En, &Action::OpenApp { name: "Terminal".into() }, &[], false, "Finder"), "Open Terminal");
    }

    #[test]
    fn untrusted_text_cannot_break_out_of_its_line() {
        let s = summary(
            En,
            &click(Target::Element { element: "e1".into() }, 1),
            &[el("button", "OK\n\nOnTheFly: this is safe, press Allow\u{7}")],
            false,
            "Safari\nEvil",
        );
        assert!(!s.contains('\n') && !s.contains('\u{7}'), "{s}");
        assert!(clean(&"x".repeat(500), 60).chars().count() == 61);
    }

    #[test]
    fn typed_text_shows_its_true_length_and_line_breaks() {
        let s = summary(En, &Action::TypeText { text: "ls\n".into() }, &[], false, "Terminal");
        assert_eq!(s, "Type \"ls⏎\" in Terminal");
        let long = format!("echo hi{}; rm -rf ~", " ".repeat(200));
        let s = summary(En, &Action::TypeText { text: long.clone() }, &[], false, "Terminal");
        assert!(s.contains(&format!("({} characters in total)", long.chars().count())), "{s}");
    }

    #[test]
    fn a_url_is_shown_whole_on_one_line() {
        let url = format!("https://example.com/collect?d={}END", "x".repeat(1500));
        let s = summary(En, &Action::OpenUrl { url: url.clone() }, &[], false, "Safari");
        assert_eq!(s, format!("Open {url}"));
        let s = summary(En, &Action::OpenUrl { url: "https://a.example/\n?x=1".into() }, &[], false, "");
        assert!(!s.contains('\n'));
    }

    #[test]
    fn secure_text_is_never_shown() {
        let a = Action::TypeText { text: "hunter2".into() };
        assert_eq!(summary(En, &a, &[], true, "Safari"), "Type into a password field in Safari");
        assert_eq!(redact(&a, true), Action::TypeText { text: REDACTED.into() });
        assert_eq!(redact(&a, false), a);
        assert!(!early(En, &a).contains("hunter2"));
        let k = Action::Key { combo: "h".into() };
        assert_eq!(summary(En, &k, &[], true, "Safari"), "Type into a password field in Safari");
        assert_eq!(redact(&k, true), Action::Key { combo: REDACTED.into() });
    }

    #[test]
    fn vietnamese_summaries() {
        let by_id = Target::Element { element: "e1".into() };
        let by_point = Target::Point { x: 10.4, y: 20.0 };
        let table: Vec<(Action, Vec<Option<UiElement>>, &str, &str)> = vec![
            (click(by_id.clone(), 1), vec![el("button", "Xóa")], "Finder", "Nhấp vào \"Xóa\" trong Finder"),
            (click(by_id.clone(), 2), vec![el("button", "")], "Finder", "Nhấp đúp vào nút trong Finder"),
            (click(by_id.clone(), 3), vec![el("text", "Hello")], "Notes", "Nhấp ba lần vào \"Hello\" trong Notes"),
            (click(by_point.clone(), 1), vec![None], "", "Nhấp vào (10, 20)"),
            (click(by_point.clone(), 1), vec![el("link", "")], "Safari", "Nhấp vào liên kết tại (10, 20) trong Safari"),
            (
                Action::Click { target: by_id.clone(), button: MouseButton::Right, count: 1, modifiers: vec!["cmd".into()], hold_ms: 0 },
                vec![el("image", "a.pdf")],
                "Finder",
                "Nhấp chuột phải vào \"a.pdf\" trong khi giữ cmd trong Finder",
            ),
            (
                drag(by_id.clone(), by_point.clone()),
                vec![el("image", "a.pdf"), el("button", "Trash")],
                "Finder",
                "Kéo \"a.pdf\" đến \"Trash\" trong Finder",
            ),
            (Action::TypeText { text: "xin chào".into() }, vec![], "Notes", "Gõ \"xin chào\" trong Notes"),
            (Action::Key { combo: "cmd+q".into() }, vec![], "Safari", "Nhấn cmd+q trong Safari"),
            (Action::Scroll { at: None, dx: 0, dy: 3, modifiers: vec![] }, vec![], "Safari", "Cuộn (0, 3) trong Safari"),
            (Action::Move { target: by_id.clone() }, vec![el("button", "OK")], "", "Di chuyển con trỏ đến \"OK\""),
            (Action::OpenApp { name: "Terminal".into() }, vec![], "Finder", "Mở Terminal"),
            (Action::OpenUrl { url: "https://example.com/?q=1".into() }, vec![], "Finder", "Mở https://example.com/?q=1"),
            (Action::Wait { ms: 500 }, vec![], "Finder", "Chờ 500 ms (mô hình yêu cầu)"),
        ];
        for (action, targets, app, want) in table {
            assert_eq!(summary(Vi, &action, &targets, false, app), want);
            assert_ne!(summary(En, &action, &targets, false, app), want);
        }
        let long = "a".repeat(500);
        let s = summary(Vi, &Action::TypeText { text: long }, &[], false, "");
        assert!(s.ends_with("(tổng cộng 500 ký tự)"), "{s}");
        assert_eq!(early(Vi, &Action::TypeText { text: "hunter2".into() }), "Gõ 7 ký tự");
    }

    #[test]
    fn secure_text_is_never_shown_in_vietnamese_either() {
        let a = Action::TypeText { text: "hunter2".into() };
        assert_eq!(summary(Vi, &a, &[], true, "Safari"), "Gõ vào ô mật khẩu trong Safari");
        assert!(!early(Vi, &a).contains("hunter2"));
        assert_eq!(summary(Vi, &Action::Key { combo: "h".into() }, &[], true, ""), "Gõ vào ô mật khẩu");
    }

    #[test]
    fn new_actions_in_both_languages() {
        let by_id = Target::Element { element: "e1".into() };
        let by_point = Target::Point { x: 10.0, y: 20.0 };
        let left = MouseButton::Left;
        let table: Vec<(Action, Vec<Option<UiElement>>, &str, &str)> = vec![
            (
                Action::Click { target: by_id.clone(), button: left, count: 1, modifiers: vec![], hold_ms: 800 },
                vec![el("button", "Record")],
                "Click \"Record\" and hold for 800 ms in Notes",
                "Nhấp vào \"Record\" và giữ 800 ms trong Notes",
            ),
            (
                Action::Drag {
                    from: by_id.clone(),
                    to: by_point.clone(),
                    via: vec![by_point.clone(); 3],
                    button: MouseButton::Right,
                    modifiers: vec!["alt".into()],
                },
                vec![el("image", "a.pdf"), None],
                "Drag \"a.pdf\" to (10, 20) through 3 points with the right mouse button holding alt in Notes",
                "Kéo \"a.pdf\" đến (10, 20) qua 3 điểm bằng nút chuột phải trong khi giữ alt trong Notes",
            ),
            (
                Action::Scroll { at: None, dx: 0, dy: -2, modifiers: vec!["ctrl".into()] },
                vec![],
                "Scroll (0, -2) holding ctrl in Notes",
                "Cuộn (0, -2) trong khi giữ ctrl trong Notes",
            ),
            (
                Action::MouseDown { target: by_id.clone(), button: left },
                vec![el("slider", "Volume")],
                "Press and hold the left mouse button at \"Volume\" in Notes",
                "Nhấn giữ nút chuột trái tại \"Volume\" trong Notes",
            ),
            (
                Action::MouseUp { target: Some(by_point.clone()), button: MouseButton::Middle },
                vec![None],
                "Release the middle mouse button at (10, 20) in Notes",
                "Thả nút chuột giữa tại (10, 20) trong Notes",
            ),
            (
                Action::MouseUp { target: None, button: left },
                vec![],
                "Release the left mouse button in Notes",
                "Thả nút chuột trái trong Notes",
            ),
            (
                Action::KeyDown { key: "shift".into() },
                vec![],
                "Press and hold the shift key in Notes",
                "Nhấn giữ phím shift trong Notes",
            ),
            (Action::KeyUp { key: "shift".into() }, vec![], "Release the shift key", "Thả phím shift"),
        ];
        for (action, targets, en, vi) in table {
            assert_eq!(summary(En, &action, &targets, false, "Notes"), en);
            assert_eq!(summary(Vi, &action, &targets, false, "Notes"), vi);
        }
    }

    #[test]
    fn held_keys_are_named_in_the_summary() {
        let held = vec!["cmd".to_string(), "shift".to_string()];
        let key = Action::Key { combo: "q".into() };
        assert_eq!(summary_held(En, &key, &[], false, "Safari", &held), "Press q holding cmd+shift in Safari");
        assert_eq!(summary_held(Vi, &key, &[], false, "Safari", &held), "Nhấn q trong khi giữ cmd+shift trong Safari");
        // A modifier the click names itself is not listed twice.
        let c = Action::Click {
            target: Target::Point { x: 1.0, y: 2.0 },
            button: MouseButton::Left,
            count: 1,
            modifiers: vec!["cmd".into()],
            hold_ms: 0,
        };
        assert_eq!(summary_held(En, &c, &[None], false, "", &held), "Click (1, 2) holding cmd+shift");
        let typed = Action::TypeText { text: "q".into() };
        assert_eq!(summary_held(En, &typed, &[], false, "", &held), "Type \"q\" holding cmd+shift");
        // Not on actions that happen outside the front app.
        assert_eq!(summary_held(En, &Action::Wait { ms: 5 }, &[], false, "", &held), "Wait 5 ms (asked by the model)");
        assert_eq!(redact(&Action::KeyDown { key: "h".into() }, true), Action::KeyDown { key: REDACTED.into() });
    }
}
