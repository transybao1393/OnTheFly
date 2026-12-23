//! Every sentence the guard writes for a person, in every language, side by
//! side: confirmation reasons, the words action summaries are built from,
//! and the result lines of the activity log.
//!
//! Each string goes through [`pick`], which takes all languages at once, and
//! [`pick`] matches on [`Lang`] exhaustively. A new sentence therefore cannot
//! be added in one language only, and a new language does not compile until
//! every sentence has it.
//!
//! Nothing here is ever sent to the model: `DesktopError` text stays English.
//! Element labels, app names, key names and URLs are never translated.

use onthefly_types::{DesktopError, Lang, MouseButton, PermissionKind};

use crate::catalog;
use crate::risk::{ChordKind, LabelKind, Platform, UrlKind};

fn pick<'a>(lang: Lang, en: &'a str, vi: &'a str, ja: &'a str) -> &'a str {
    match lang {
        Lang::En => en,
        Lang::Vi => vi,
        Lang::Ja => ja,
    }
}

// ---------------------------------------------------------------- reasons

/// Why the guard asks for approval. One variant per distinct sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    PasswordField,
    /// Payment details typed where paying is no part of the site.
    OutOfPlace,
    Label(LabelKind),
    Chord(ChordKind),
    Url(UrlKind),
    /// A built-in shortcut marked as having consequences, where it applies,
    /// and the app it is pressed in.
    Shortcut(catalog::Entry, catalog::Scope, String),
    /// A terminal or settings app, by the name it was opened or reported as.
    SensitiveApp(String),
    ModelFlag,
    EveryAction,
}

impl Reason {
    /// The sentence shown on the confirmation card.
    pub fn text(&self, lang: Lang) -> String {
        let fixed = |en, vi, ja| pick(lang, en, vi, ja).to_string();
        match self {
            Reason::PasswordField => fixed(
                "This types into a password field.",
                "Thao tác này gõ vào ô mật khẩu.",
                "パスワード欄に入力します。",
            ),
            Reason::OutOfPlace => fixed(
                "This types payment details into a site that is not for paying.",
                "Thao tác này gõ thông tin thanh toán vào một trang không dùng để thanh toán.",
                "支払い用ではないサイトに支払い情報を入力します。",
            ),
            Reason::Label(kind) => match kind {
                LabelKind::Delete => fixed(
                    "This looks like it deletes, resets or overwrites something.",
                    "Thao tác này có vẻ sẽ xóa, đặt lại hoặc ghi đè dữ liệu.",
                    "何かを削除、リセット、または上書きする操作のようです。",
                ),
                LabelKind::Send => fixed(
                    "This looks like it sends or publishes something.",
                    "Thao tác này có vẻ sẽ gửi đi hoặc đăng công khai nội dung.",
                    "何かを送信または公開する操作のようです。",
                ),
                LabelKind::Money => fixed(
                    "This looks like it spends or moves money.",
                    "Thao tác này có vẻ sẽ thanh toán hoặc chuyển tiền.",
                    "支払いや送金を行う操作のようです。",
                ),
                LabelKind::Confirm => fixed(
                    "This looks like it confirms something that may be hard to undo.",
                    "Thao tác này có vẻ sẽ xác nhận một việc khó hoàn tác.",
                    "取り消しにくい内容を確定する操作のようです。",
                ),
                LabelKind::Session => fixed(
                    "This looks like it signs you out or shuts the computer down.",
                    "Thao tác này có vẻ sẽ đăng xuất hoặc tắt máy.",
                    "サインアウトまたはシステム終了を行う操作のようです。",
                ),
            },
            Reason::Chord(kind) => match kind {
                ChordKind::Quit => fixed(
                    "This shortcut quits or closes an app; unsaved work may be lost.",
                    "Phím tắt này thoát hoặc đóng ứng dụng; phần chưa lưu có thể bị mất.",
                    "このショートカットはアプリを終了または閉じます。保存していない内容が失われることがあります。",
                ),
                ChordKind::Delete => fixed(
                    "This shortcut deletes something.",
                    "Phím tắt này xóa dữ liệu.",
                    "このショートカットは何かを削除します。",
                ),
                ChordKind::System => fixed(
                    "This shortcut locks, signs out of or interrupts the whole computer.",
                    "Phím tắt này khóa máy, đăng xuất hoặc làm gián đoạn toàn bộ máy tính.",
                    "このショートカットはコンピュータ全体をロック、サインアウト、または中断します。",
                ),
                ChordKind::Send => fixed(
                    "This shortcut sends or submits in many apps.",
                    "Trong nhiều ứng dụng, phím tắt này dùng để gửi.",
                    "このショートカットは多くのアプリで送信に使われます。",
                ),
                ChordKind::Run => fixed(
                    "This shortcut opens the Run dialog, which can start any program.",
                    "Phím tắt này mở hộp thoại Run, nơi có thể chạy bất kỳ chương trình nào.",
                    "このショートカットは「ファイル名を指定して実行」を開きます。そこからどのプログラムでも起動できます。",
                ),
            },
            Reason::Url(kind) => match kind {
                UrlKind::Query => fixed(
                    "This address carries data to the site (everything after the \"?\").",
                    "Liên kết này có kèm dữ liệu gửi đến trang web (phần sau dấu \"?\").",
                    "このアドレスはサイトにデータを渡します（「?」より後ろの部分）。",
                ),
                UrlKind::Fragment => fixed(
                    "This address carries data to the page (everything after the \"#\").",
                    "Liên kết này có kèm dữ liệu gửi đến trang (phần sau dấu \"#\").",
                    "このアドレスはページにデータを渡します（「#」より後ろの部分）。",
                ),
                UrlKind::UserInfo => fixed(
                    "This address carries a user name or password.",
                    "Liên kết này có kèm tên đăng nhập hoặc mật khẩu.",
                    "このアドレスにはユーザ名またはパスワードが含まれています。",
                ),
                UrlKind::Long => fixed(
                    "This address is unusually long and may carry data to the site.",
                    "Liên kết này dài bất thường và có thể kèm dữ liệu gửi đến trang web.",
                    "このアドレスは異常に長く、サイトにデータを渡している可能性があります。",
                ),
            },
            Reason::Shortcut(entry, scope, app) => {
                let text = entry.action(lang);
                let (place, what) = match scope {
                    catalog::Scope::App => (app.as_str(), text),
                    _ => text.split_once(": ").unwrap_or((pick(lang, "this page", "trang này", "このページ"), text)),
                };
                match (lang, scope) {
                    (Lang::En, catalog::Scope::UnknownSite) => format!(
                        "This shortcut could not be checked against the page in front. In {place} it means: {what}."
                    ),
                    (Lang::Vi, catalog::Scope::UnknownSite) => format!(
                        "Không xác định được trang đang mở để kiểm tra phím tắt này. Trong {place}, phím tắt này là: {what}."
                    ),
                    (Lang::Ja, catalog::Scope::UnknownSite) => format!(
                        "表示中のページを確認できなかったため、このショートカットを照合できませんでした。{place} での意味: {what}"
                    ),
                    (Lang::En, _) => format!("This shortcut in {place}: {what}."),
                    (Lang::Vi, _) => format!("Phím tắt này trong {place}: {what}."),
                    (Lang::Ja, _) => format!("{place} でのこのショートカット: {what}"),
                }
            }
            Reason::SensitiveApp(app) => match lang {
                Lang::En => format!("{app} can run commands or change system settings."),
                Lang::Vi => format!("{app} có thể chạy lệnh hoặc thay đổi cài đặt hệ thống."),
                Lang::Ja => format!("{app} はコマンドの実行やシステム設定の変更ができます。"),
            },
            Reason::ModelFlag => fixed(
                "The assistant flagged this as something that may not be undoable.",
                "Trợ lý đánh dấu đây là thao tác có thể không hoàn tác được.",
                "アシスタントが、取り消せない可能性のある操作だと判断しました。",
            ),
            Reason::EveryAction => fixed(
                "You asked to approve every action.",
                "Bạn đã bật chế độ hỏi trước mọi thao tác.",
                "すべての操作を事前に確認する設定になっています。",
            ),
        }
    }
}

// -------------------------------------------------------------- summaries

/// "Click", "Double-click", ... as the start of a sentence; the target
/// follows directly.
pub fn click(lang: Lang, button: MouseButton, count: u8) -> &'static str {
    match (button, count) {
        (MouseButton::Right, _) => pick(lang, "Right-click", "Nhấp chuột phải vào", "右クリック:"),
        (MouseButton::Middle, _) => pick(lang, "Middle-click", "Nhấp chuột giữa vào", "中クリック:"),
        (MouseButton::Left, 2) => pick(lang, "Double-click", "Nhấp đúp vào", "ダブルクリック:"),
        (MouseButton::Left, 3) => pick(lang, "Triple-click", "Nhấp ba lần vào", "トリプルクリック:"),
        (MouseButton::Left, _) => pick(lang, "Click", "Nhấp vào", "クリック:"),
    }
}

/// A long press: "<click ...> and hold for 800 ms".
pub fn and_hold(lang: Lang, ms: u32) -> String {
    match lang {
        Lang::En => format!(" and hold for {ms} ms"),
        Lang::Vi => format!(" và giữ {ms} ms"),
        Lang::Ja => format!("（{ms} ms 長押し）"),
    }
}

pub fn button(lang: Lang, button: MouseButton) -> &'static str {
    match button {
        MouseButton::Left => pick(lang, "the left mouse button", "nút chuột trái", "左ボタン"),
        MouseButton::Right => pick(lang, "the right mouse button", "nút chuột phải", "右ボタン"),
        MouseButton::Middle => pick(lang, "the middle mouse button", "nút chuột giữa", "中ボタン"),
    }
}

/// "Press and hold the left mouse button at <target>".
pub fn mouse_down(lang: Lang, b: MouseButton, target: &str) -> String {
    let b = button(lang, b);
    match lang {
        Lang::En => format!("Press and hold {b} at {target}"),
        Lang::Vi => format!("Nhấn giữ {b} tại {target}"),
        Lang::Ja => format!("{b}を押したままにする: {target}"),
    }
}

/// "Release the left mouse button [at <target>]".
pub fn mouse_up(lang: Lang, b: MouseButton, target: Option<&str>) -> String {
    let b = button(lang, b);
    match (lang, target) {
        (Lang::En, Some(target)) => format!("Release {b} at {target}"),
        (Lang::En, None) => format!("Release {b}"),
        (Lang::Vi, Some(target)) => format!("Thả {b} tại {target}"),
        (Lang::Vi, None) => format!("Thả {b}"),
        (Lang::Ja, Some(target)) => format!("{b}を放す: {target}"),
        (Lang::Ja, None) => format!("{b}を放す"),
    }
}

pub fn key_down(lang: Lang, key: &str) -> String {
    match lang {
        Lang::En => format!("Press and hold the {key} key"),
        Lang::Vi => format!("Nhấn giữ phím {key}"),
        Lang::Ja => format!("{key} キーを押したままにする"),
    }
}

pub fn key_up(lang: Lang, key: &str) -> String {
    match lang {
        Lang::En => format!("Release the {key} key"),
        Lang::Vi => format!("Thả phím {key}"),
        Lang::Ja => format!("{key} キーを放す"),
    }
}

/// A drag with a button other than the left one: "<drag ...> with the right mouse button".
pub fn with_button(lang: Lang, b: MouseButton) -> String {
    let b = button(lang, b);
    match lang {
        Lang::En => format!(" with {b}"),
        Lang::Vi => format!(" bằng {b}"),
        Lang::Ja => format!("（{b}）"),
    }
}

/// A drag that passes through points on the way: "<drag ...> through 3 points".
pub fn through(lang: Lang, points: usize) -> String {
    match (lang, points) {
        (Lang::En, 1) => " through 1 point".to_string(),
        (Lang::En, n) => format!(" through {n} points"),
        (Lang::Vi, n) => format!(" qua {n} điểm"),
        (Lang::Ja, n) => format!("（{n} 点を経由）"),
    }
}

/// "<click> holding cmd+shift".
pub fn holding(lang: Lang, modifiers: &str) -> String {
    match lang {
        Lang::En => format!(" holding {modifiers}"),
        Lang::Vi => format!(" trong khi giữ {modifiers}"),
        Lang::Ja => format!("（{modifiers} を押しながら）"),
    }
}

/// A control without a label, by its role: "the button" / "nút".
pub fn role(lang: Lang, role: &str) -> &'static str {
    match role.to_ascii_lowercase().as_str() {
        "button" => pick(lang, "the button", "nút", "ボタン"),
        "link" => pick(lang, "the link", "liên kết", "リンク"),
        "textfield" => pick(lang, "the text field", "ô nhập", "入力欄"),
        "securetextfield" => pick(lang, "the password field", "ô mật khẩu", "パスワード欄"),
        "checkbox" => pick(lang, "the checkbox", "ô đánh dấu", "チェックボックス"),
        "radio" => pick(lang, "the radio button", "nút chọn", "ラジオボタン"),
        "menuitem" => pick(lang, "the menu item", "mục menu", "メニュー項目"),
        "tab" => pick(lang, "the tab", "thẻ", "タブ"),
        "combobox" => pick(lang, "the drop-down list", "danh sách thả xuống", "ドロップダウンリスト"),
        "slider" => pick(lang, "the slider", "thanh trượt", "スライダ"),
        "text" => pick(lang, "the text", "đoạn văn bản", "テキスト"),
        "image" => pick(lang, "the image", "hình ảnh", "画像"),
        _ => pick(lang, "the control", "thành phần", "項目"),
    }
}

/// "<the button> at (10, 20)".
pub fn at_point(lang: Lang, what: &str, x: f64, y: f64) -> String {
    match lang {
        Lang::En => format!("{what} at ({x:.0}, {y:.0})"),
        Lang::Vi => format!("{what} tại ({x:.0}, {y:.0})"),
        Lang::Ja => format!("{what}（{x:.0}, {y:.0}）"),
    }
}

/// A target known only by its id: "element e5".
pub fn element(lang: Lang, id: &str) -> String {
    match lang {
        Lang::En => format!("element {id}"),
        Lang::Vi => format!("thành phần {id}"),
        Lang::Ja => format!("要素 {id}"),
    }
}

pub fn drag(lang: Lang, from: &str, to: &str) -> String {
    match lang {
        Lang::En => format!("Drag {from} to {to}"),
        Lang::Vi => format!("Kéo {from} đến {to}"),
        Lang::Ja => format!("ドラッグ: {from} → {to}"),
    }
}

pub fn move_to(lang: Lang, target: &str) -> String {
    match lang {
        Lang::En => format!("Move pointer to {target}"),
        Lang::Vi => format!("Di chuyển con trỏ đến {target}"),
        Lang::Ja => format!("ポインタを移動: {target}"),
    }
}

pub fn scroll(lang: Lang, dx: i32, dy: i32) -> String {
    match lang {
        Lang::En => format!("Scroll ({dx}, {dy})"),
        Lang::Vi => format!("Cuộn ({dx}, {dy})"),
        Lang::Ja => format!("スクロール（{dx}, {dy}）"),
    }
}

pub fn type_secure(lang: Lang) -> &'static str {
    pick(lang, "Type into a password field", "Gõ vào ô mật khẩu", "パスワード欄に入力")
}

/// `shown` is the text, possibly cut short; `total` its real length.
pub fn type_text(lang: Lang, shown: &str, total: usize, truncated: bool) -> String {
    match (lang, truncated) {
        (Lang::En, false) => format!("Type \"{shown}\""),
        (Lang::En, true) => format!("Type \"{shown}\" ({total} characters in total)"),
        (Lang::Vi, false) => format!("Gõ \"{shown}\""),
        (Lang::Vi, true) => format!("Gõ \"{shown}\" (tổng cộng {total} ký tự)"),
        (Lang::Ja, false) => format!("「{shown}」と入力"),
        (Lang::Ja, true) => format!("「{shown}」と入力（全 {total} 文字）"),
    }
}

/// Typed text before anything is known about where it goes: length only.
pub fn type_count(lang: Lang, total: usize) -> String {
    match lang {
        Lang::En => format!("Type {total} characters"),
        Lang::Vi => format!("Gõ {total} ký tự"),
        Lang::Ja => format!("{total} 文字を入力"),
    }
}

pub fn press(lang: Lang, combo: &str) -> String {
    match lang {
        Lang::En => format!("Press {combo}"),
        Lang::Vi => format!("Nhấn {combo}"),
        Lang::Ja => format!("{combo} を押す"),
    }
}

/// An app or a URL.
pub fn open(lang: Lang, what: &str) -> String {
    match lang {
        Lang::En => format!("Open {what}"),
        Lang::Vi => format!("Mở {what}"),
        Lang::Ja => format!("{what} を開く"),
    }
}

/// A wait the model asked for. Says so, because the user wants to know who
/// is making them wait: the model, or OnTheFly (see `own_pause`).
pub fn wait(lang: Lang, ms: u64) -> String {
    match lang {
        Lang::En => format!("Wait {ms} ms (asked by the model)"),
        Lang::Vi => format!("Chờ {ms} ms (mô hình yêu cầu)"),
        Lang::Ja => format!("{ms} ms 待つ（モデルの指示）"),
    }
}

/// Added to an action's result when OnTheFly itself paused before it, to
/// hand the keyboard back to the application in front.
pub fn own_pause(lang: Lang, ms: u128) -> String {
    match lang {
        Lang::En => format!("(OnTheFly waited {ms} ms to hand the keyboard back)"),
        Lang::Vi => format!("(OnTheFly chờ {ms} ms để trả bàn phím)"),
        Lang::Ja => format!("（OnTheFly がキーボードを戻すため {ms} ms 待機）"),
    }
}

/// "<summary> in Finder".
pub fn in_app(lang: Lang, summary: &str, app: &str) -> String {
    match lang {
        Lang::En => format!("{summary} in {app}"),
        Lang::Vi => format!("{summary} trong {app}"),
        Lang::Ja => format!("{summary}（{app}）"),
    }
}

// ------------------------------------------------------- system shortcuts

/// An operating-system shortcut that application menus do not list. Most
/// useful first: a call without a query shows the top of the table. What a
/// particular application does with its own keys is in [`crate::catalog`].
pub struct SystemShortcut {
    /// In `Action::Key` form.
    pub keys: &'static str,
    en: &'static str,
    vi: &'static str,
    /// Pressing it has consequences that the chord rules in `risk` do not
    /// already cover, so the user is asked first (see `catalog::ask`).
    pub asks: bool,
}

impl SystemShortcut {
    pub fn action(&self, lang: Lang) -> &'static str {
        pick(lang, self.en, self.vi, self.en) // not translated to Japanese yet
    }

    /// The same shortcut in the form the per-application lists use.
    pub(crate) fn entry(&self) -> catalog::Entry {
        catalog::Entry::new(self.keys, self.en, self.vi, self.asks)
    }
}

const fn sys(keys: &'static str, en: &'static str, vi: &'static str) -> SystemShortcut {
    SystemShortcut { keys, en, vi, asks: false }
}

/// A system shortcut that asks first, in any application.
const fn sys_ask(keys: &'static str, en: &'static str, vi: &'static str) -> SystemShortcut {
    SystemShortcut { keys, en, vi, asks: true }
}

const MACOS_SHORTCUTS: &[SystemShortcut] = &[
    sys("cmd+tab", "Switch to the next app", "Chuyển sang ứng dụng kế tiếp"),
    sys("cmd+`", "Switch between windows of the current app", "Chuyển giữa các cửa sổ của ứng dụng hiện tại"),
    sys("cmd+space", "Open Spotlight search", "Mở tìm kiếm Spotlight"),
    sys("ctrl+up", "Open Mission Control", "Mở Mission Control"),
    sys("ctrl+down", "Show all windows of the current app", "Hiện tất cả cửa sổ của ứng dụng hiện tại"),
    sys("ctrl+left", "Move to the desktop on the left", "Chuyển sang màn hình nền bên trái"),
    sys("ctrl+right", "Move to the desktop on the right", "Chuyển sang màn hình nền bên phải"),
    sys("cmd+shift+3", "Take a screenshot of the whole screen", "Chụp toàn bộ màn hình"),
    sys("cmd+shift+4", "Take a screenshot of a selected area", "Chụp một vùng màn hình được chọn"),
    sys("cmd+shift+5", "Open the screenshot and screen recording tools", "Mở công cụ chụp và quay màn hình"),
    sys("cmd+h", "Hide the current app", "Ẩn ứng dụng hiện tại"),
    sys("cmd+q", "Quit the current app", "Thoát ứng dụng hiện tại"),
    sys("cmd+w", "Close the current window or tab", "Đóng cửa sổ hoặc thẻ hiện tại"),
    sys("cmd+m", "Minimise the current window", "Thu nhỏ cửa sổ hiện tại"),
    sys("cmd+comma", "Open the current app's settings", "Mở cài đặt của ứng dụng hiện tại"),
    sys("cmd+ctrl+f", "Enter or leave full screen", "Bật hoặc tắt chế độ toàn màn hình"),
    sys("cmd+alt+d", "Show or hide the Dock", "Hiện hoặc ẩn Dock"),
    sys("cmd+alt+escape", "Open the Force Quit window", "Mở cửa sổ Buộc thoát"),
    sys("cmd+ctrl+q", "Lock the screen", "Khóa màn hình"),
    sys("cmd+shift+tab", "Switch to the previous app", "Chuyển về ứng dụng trước đó"),
    sys("cmd+alt+h", "Hide all other apps", "Ẩn tất cả ứng dụng khác"),
    sys("cmd+alt+m", "Minimise all windows of the current app", "Thu nhỏ tất cả cửa sổ của ứng dụng hiện tại"),
    sys_ask("cmd+alt+w", "Close all windows of the current app", "Đóng tất cả cửa sổ của ứng dụng hiện tại"),
    sys("cmd+ctrl+space", "Open the emoji and symbols picker", "Mở bảng biểu tượng cảm xúc và ký hiệu"),
    sys("cmd+alt+space", "Open a Finder search window", "Mở cửa sổ tìm kiếm của Finder"),
    sys(
        "cmd+ctrl+shift+3",
        "Copy a screenshot of the whole screen to the clipboard",
        "Chụp toàn bộ màn hình vào bộ nhớ tạm",
    ),
    sys(
        "cmd+ctrl+shift+4",
        "Copy a screenshot of a selected area to the clipboard",
        "Chụp một vùng được chọn vào bộ nhớ tạm",
    ),
    sys("cmd+shift+slash", "Open the Help menu and its search field", "Mở menu Trợ giúp và ô tìm kiếm trong menu"),
    sys("cmd+shift+q", "Log out of the user account (asks first)", "Đăng xuất khỏi tài khoản người dùng (có hỏi lại)"),
    sys("cmd+shift+z", "Redo the last undone change", "Làm lại thao tác vừa hoàn tác"),
    sys("cmd+alt+shift+v", "Paste and match the surrounding style", "Dán theo định dạng của văn bản xung quanh"),
    sys("cmd+left", "In text: move to the start of the line", "Trong văn bản: về đầu dòng"),
    sys("cmd+right", "In text: move to the end of the line", "Trong văn bản: đến cuối dòng"),
    sys("cmd+up", "In text: move to the start of the document", "Trong văn bản: về đầu tài liệu"),
    sys("cmd+down", "In text: move to the end of the document", "Trong văn bản: đến cuối tài liệu"),
    sys("alt+left", "In text: move to the start of the previous word", "Trong văn bản: lùi về đầu từ trước"),
    sys("alt+right", "In text: move to the end of the next word", "Trong văn bản: tiến đến cuối từ sau"),
    sys("alt+backspace", "In text: delete the word before the cursor", "Trong văn bản: xóa từ đứng trước con trỏ"),
];

const WINDOWS_SHORTCUTS: &[SystemShortcut] = &[
    sys("alt+tab", "Switch to the next window", "Chuyển sang cửa sổ kế tiếp"),
    sys("ctrl+escape", "Open the Start menu", "Mở menu Start"),
    sys("win+d", "Show the desktop", "Hiện màn hình nền"),
    sys("win+e", "Open File Explorer", "Mở File Explorer"),
    sys("win+r", "Open the Run dialog", "Mở hộp thoại Run"),
    sys("win+l", "Lock the computer", "Khóa máy tính"),
    sys("win+s", "Open search", "Mở tìm kiếm"),
    sys("win+v", "Open clipboard history", "Mở lịch sử bộ nhớ tạm"),
    sys("win+shift+s", "Take a screenshot of a selected area", "Chụp một vùng màn hình được chọn"),
    sys("win+left", "Snap the window to the left half of the screen", "Ghim cửa sổ vào nửa trái màn hình"),
    sys("win+right", "Snap the window to the right half of the screen", "Ghim cửa sổ vào nửa phải màn hình"),
    sys("win+up", "Maximise the window", "Phóng to cửa sổ"),
    sys("win+down", "Restore or minimise the window", "Khôi phục hoặc thu nhỏ cửa sổ"),
    sys("win+tab", "Open Task View", "Mở Task View"),
    sys("win+i", "Open Settings", "Mở Cài đặt"),
    sys("win+a", "Open quick settings", "Mở cài đặt nhanh"),
    sys("win+period", "Open the emoji panel", "Mở bảng biểu tượng cảm xúc"),
    sys("alt+f4", "Close the current window or app", "Đóng cửa sổ hoặc ứng dụng hiện tại"),
    sys("ctrl+shift+escape", "Open Task Manager", "Mở Task Manager"),
    sys("alt+shift+tab", "Switch to the previous window", "Chuyển về cửa sổ trước đó"),
    sys("win+m", "Minimise all windows", "Thu nhỏ tất cả cửa sổ"),
    sys("win+shift+m", "Restore the minimised windows", "Khôi phục các cửa sổ đã thu nhỏ"),
    sys("win+home", "Minimise every window except the active one", "Thu nhỏ mọi cửa sổ trừ cửa sổ đang dùng"),
    sys("win+shift+left", "Move the window to the monitor on the left", "Chuyển cửa sổ sang màn hình bên trái"),
    sys("win+shift+right", "Move the window to the monitor on the right", "Chuyển cửa sổ sang màn hình bên phải"),
    sys("win+z", "Open snap layouts (Windows 11)", "Mở bố cục ghim cửa sổ (Windows 11)"),
    sys("win+ctrl+d", "Add a virtual desktop", "Thêm màn hình nền ảo"),
    sys("win+ctrl+left", "Switch to the virtual desktop on the left", "Chuyển sang màn hình nền ảo bên trái"),
    sys("win+ctrl+right", "Switch to the virtual desktop on the right", "Chuyển sang màn hình nền ảo bên phải"),
    sys_ask("win+ctrl+f4", "Close the current virtual desktop", "Đóng màn hình nền ảo hiện tại"),
    sys("win+1", "Open the first app pinned to the taskbar", "Mở ứng dụng đầu tiên được ghim trên thanh tác vụ"),
    sys("win+x", "Open the Quick Link menu", "Mở menu Quick Link"),
    sys(
        "win+n",
        "Open notification center and calendar (Windows 11)",
        "Mở trung tâm thông báo và lịch (Windows 11)",
    ),
    sys("win+w", "Open Widgets (Windows 11)", "Mở Widgets (Windows 11)"),
    sys("win+h", "Start voice typing", "Bật nhập liệu bằng giọng nói"),
    sys("win+p", "Choose a display mode for projecting", "Chọn chế độ trình chiếu màn hình"),
    sys("win+k", "Open Cast to connect to a wireless display", "Mở Cast để kết nối màn hình không dây"),
    sys("win+u", "Open the Accessibility settings", "Mở cài đặt Trợ năng"),
    sys("win+g", "Open Game Bar", "Mở Game Bar"),
    sys("alt+space", "Open the window menu of the active window", "Mở menu cửa sổ của cửa sổ đang dùng"),
    sys("shift+f10", "Open the context menu of the selected item", "Mở menu ngữ cảnh của mục đang chọn"),
    sys("f10", "Activate the menu bar of the active app", "Kích hoạt thanh menu của ứng dụng đang dùng"),
    sys(
        "ctrl+shift+v",
        "Paste as plain text (not in every app)",
        "Dán dạng văn bản thuần (không phải ứng dụng nào cũng hỗ trợ)",
    ),
    sys("ctrl+y", "Redo the last undone change", "Làm lại thao tác vừa hoàn tác"),
    sys("ctrl+left", "In text: move to the previous word", "Trong văn bản: lùi về từ trước"),
    sys("ctrl+right", "In text: move to the next word", "Trong văn bản: tiến đến từ sau"),
    sys("ctrl+home", "In text: move to the start of the document", "Trong văn bản: về đầu tài liệu"),
    sys("ctrl+end", "In text: move to the end of the document", "Trong văn bản: đến cuối tài liệu"),
    sys("ctrl+backspace", "In text: delete the word before the cursor", "Trong văn bản: xóa từ đứng trước con trỏ"),
];

/// Shortcuts of the operating system itself. Product names (Spotlight,
/// Mission Control, Dock, Start, Task Manager) are kept as the OS shows them.
pub fn system_shortcuts(platform: Platform) -> &'static [SystemShortcut] {
    match platform {
        Platform::MacOs => MACOS_SHORTCUTS,
        Platform::Windows => WINDOWS_SHORTCUTS,
        Platform::Other => &[],
    }
}

// ------------------------------------------------------------ log results

/// The activity-log line for an action that succeeded.
pub fn done(lang: Lang) -> &'static str {
    pick(lang, "Done", "Đã xong", "完了")
}

fn permission(lang: Lang, kind: PermissionKind) -> &'static str {
    match kind {
        PermissionKind::ScreenRecording => pick(lang, "screen recording", "ghi màn hình", "画面収録"),
        PermissionKind::Accessibility => pick(lang, "accessibility", "trợ năng", "アクセシビリティ"),
        PermissionKind::Microphone => pick(lang, "microphone", "micrô", "マイク"),
    }
}

/// The activity-log line for an action that did not happen. Written for the
/// user; the model receives the error's own (English) text instead. The
/// detail of an invalid request or a platform error is technical text meant
/// for the model and is appended as it is.
pub fn failure(lang: Lang, error: &DesktopError) -> String {
    match error {
        DesktopError::PermissionMissing(kind) => {
            let kind = permission(lang, *kind);
            match lang {
                Lang::En => format!("OnTheFly does not have the {kind} permission."),
                Lang::Vi => format!("OnTheFly chưa được cấp quyền {kind}."),
                Lang::Ja => format!("OnTheFly に{kind}の権限がありません。"),
            }
        }
        DesktopError::Stopped => pick(lang, "Not done: you stopped the session.", "Chưa thực hiện: bạn đã dừng phiên.", "未実行: セッションを停止しました。").into(),
        DesktopError::Paused => pick(
            lang,
            "Not done: paused because you are using the mouse or keyboard.",
            "Chưa thực hiện: đã tạm dừng vì bạn đang dùng chuột hoặc bàn phím.",
            "未実行: マウスまたはキーボードを使用中のため一時停止しました。",
        )
        .into(),
        DesktopError::Denied => pick(lang, "You declined this action.", "Bạn đã từ chối thao tác này.", "この操作は拒否されました。").into(),
        DesktopError::ElementNotFound(id) => match lang {
            Lang::En => format!("Could not find that control on screen any more ({id})."),
            Lang::Vi => format!("Không còn tìm thấy thành phần đó trên màn hình ({id})."),
            Lang::Ja => format!("その項目は画面上に見つからなくなりました（{id}）。"),
        },
        DesktopError::InvalidInput(detail) => match lang {
            Lang::En => format!("Refused: {detail}"),
            Lang::Vi => format!("Đã từ chối: {detail}"),
            Lang::Ja => format!("拒否しました: {detail}"),
        },
        DesktopError::Platform(detail) => match lang {
            Lang::En => format!("The system reported an error: {detail}"),
            Lang::Vi => format!("Hệ thống báo lỗi: {detail}"),
            Lang::Ja => format!("システムがエラーを報告しました: {detail}"),
        },
    }
}

/// The `Error` event when a resume could not take effect.
pub fn cannot_resume(lang: Lang, error: &DesktopError) -> String {
    let why = failure(lang, error);
    match lang {
        Lang::En => format!("Could not resume. {why}"),
        Lang::Vi => format!("Không thể tiếp tục. {why}"),
        Lang::Ja => format!("再開できませんでした。{why}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_reasons() -> Vec<Reason> {
        let mut all = vec![Reason::PasswordField, Reason::OutOfPlace, Reason::SensitiveApp("Terminal".into()), Reason::ModelFlag, Reason::EveryAction];
        let send = catalog::Entry::new("cmd+shift+d", "Send the message being written", "Gửi thư đang soạn", true);
        let site = catalog::Entry::new("e", "Gmail: Archive the conversation", "Gmail: Lưu trữ cuộc trò chuyện", true);
        all.push(Reason::Shortcut(send, catalog::Scope::App, "Mail".into()));
        all.push(Reason::Shortcut(site, catalog::Scope::Site, "Safari".into()));
        all.push(Reason::Shortcut(site, catalog::Scope::UnknownSite, "Safari".into()));
        assert_eq!(all[all.len() - 3].text(Lang::En), "This shortcut in Mail: Send the message being written.");
        assert_eq!(all[all.len() - 3].text(Lang::Vi), "Phím tắt này trong Mail: Gửi thư đang soạn.");
        assert_eq!(all[all.len() - 2].text(Lang::En), "This shortcut in Gmail: Archive the conversation.");
        assert_eq!(all[all.len() - 2].text(Lang::Vi), "Phím tắt này trong Gmail: Lưu trữ cuộc trò chuyện.");
        all.extend(
            [LabelKind::Delete, LabelKind::Send, LabelKind::Money, LabelKind::Confirm, LabelKind::Session]
                .map(Reason::Label),
        );
        all.extend(
            [ChordKind::Quit, ChordKind::Delete, ChordKind::System, ChordKind::Send, ChordKind::Run].map(Reason::Chord),
        );
        all.extend([UrlKind::Query, UrlKind::Fragment, UrlKind::UserInfo, UrlKind::Long].map(Reason::Url));
        all
    }

    #[test]
    fn every_reason_has_its_own_sentence_in_both_languages() {
        let reasons = all_reasons();
        let mut seen = std::collections::HashSet::new();
        for reason in &reasons {
            let en = reason.text(Lang::En);
            let vi = reason.text(Lang::Vi);
            assert!(!en.trim().is_empty() && !vi.trim().is_empty(), "{reason:?}");
            assert_ne!(en, vi, "{reason:?} is not translated");
            assert!(en.is_ascii(), "{reason:?}: English text has non-ASCII characters: {en}");
            assert!(!vi.is_ascii(), "{reason:?}: Vietnamese text has no diacritics: {vi}");
            assert!(en.ends_with('.') && vi.ends_with('.'), "{reason:?}");
            assert!(seen.insert(en) && seen.insert(vi), "{reason:?} repeats another reason's sentence");
        }
        // Names are kept as they are.
        assert!(Reason::SensitiveApp("Terminal".into()).text(Lang::Vi).starts_with("Terminal "));
    }

    #[test]
    fn every_failure_has_a_line_in_both_languages() {
        let errors = [
            DesktopError::PermissionMissing(PermissionKind::ScreenRecording),
            DesktopError::PermissionMissing(PermissionKind::Accessibility),
            DesktopError::PermissionMissing(PermissionKind::Microphone),
            DesktopError::Stopped,
            DesktopError::Paused,
            DesktopError::Denied,
            DesktopError::ElementNotFound("e7".into()),
            DesktopError::InvalidInput("detail".into()),
            DesktopError::Platform("detail".into()),
        ];
        for error in &errors {
            let en = failure(Lang::En, error);
            let vi = failure(Lang::Vi, error);
            assert!(!en.is_empty() && !vi.is_empty());
            assert_ne!(en, vi, "{error:?}");
            assert!(!vi.is_ascii(), "{error:?}: {vi}");
            assert_ne!(cannot_resume(Lang::En, error), cannot_resume(Lang::Vi, error));
        }
        assert_ne!(done(Lang::En), done(Lang::Vi));
    }

    #[test]
    fn summary_words_differ_between_languages() {
        for (button, count) in [
            (MouseButton::Left, 1),
            (MouseButton::Left, 2),
            (MouseButton::Left, 3),
            (MouseButton::Right, 1),
            (MouseButton::Middle, 1),
        ] {
            assert_ne!(click(Lang::En, button, count), click(Lang::Vi, button, count));
        }
        let roles = [
            "button", "link", "textfield", "securetextfield", "checkbox", "radio", "menuitem", "tab", "combobox",
            "slider", "text", "image", "other", "something-new",
        ];
        for r in roles {
            assert_ne!(role(Lang::En, r), role(Lang::Vi, r), "{r}");
        }
        assert_eq!(role(Lang::Vi, "Button"), "nút");
        assert_ne!(type_secure(Lang::En), type_secure(Lang::Vi));
        assert_ne!(type_count(Lang::En, 3), type_count(Lang::Vi, 3));
        assert_ne!(type_text(Lang::En, "a", 1, false), type_text(Lang::Vi, "a", 1, false));
        assert_ne!(type_text(Lang::En, "a", 9, true), type_text(Lang::Vi, "a", 9, true));
        assert_ne!(holding(Lang::En, "cmd"), holding(Lang::Vi, "cmd"));
        assert_ne!(at_point(Lang::En, "x", 1.0, 2.0), at_point(Lang::Vi, "x", 1.0, 2.0));
        assert_ne!(element(Lang::En, "e1"), element(Lang::Vi, "e1"));
        assert_ne!(drag(Lang::En, "a", "b"), drag(Lang::Vi, "a", "b"));
        assert_ne!(move_to(Lang::En, "a"), move_to(Lang::Vi, "a"));
        assert_ne!(scroll(Lang::En, 0, 1), scroll(Lang::Vi, 0, 1));
        assert_ne!(press(Lang::En, "cmd+q"), press(Lang::Vi, "cmd+q"));
        assert_ne!(open(Lang::En, "Notes"), open(Lang::Vi, "Notes"));
        assert_ne!(wait(Lang::En, 5), wait(Lang::Vi, 5));
        assert_ne!(in_app(Lang::En, "x", "Finder"), in_app(Lang::Vi, "x", "Finder"));
        assert_ne!(and_hold(Lang::En, 800), and_hold(Lang::Vi, 800));
        assert_ne!(key_down(Lang::En, "cmd"), key_down(Lang::Vi, "cmd"));
        assert_ne!(key_up(Lang::En, "cmd"), key_up(Lang::Vi, "cmd"));
        assert_ne!(through(Lang::En, 1), through(Lang::Vi, 1));
        assert_ne!(through(Lang::En, 3), through(Lang::Vi, 3));
        for b in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
            assert_ne!(button(Lang::En, b), button(Lang::Vi, b));
            assert_ne!(mouse_down(Lang::En, b, "x"), mouse_down(Lang::Vi, b, "x"));
            assert_ne!(mouse_up(Lang::En, b, Some("x")), mouse_up(Lang::Vi, b, Some("x")));
            assert_ne!(mouse_up(Lang::En, b, None), mouse_up(Lang::Vi, b, None));
            assert_ne!(with_button(Lang::En, b), with_button(Lang::Vi, b));
        }
    }

    #[test]
    fn system_shortcuts_are_valid_and_bilingual() {
        use onthefly_types::keys::parse_combo;
        for platform in [Platform::MacOs, Platform::Windows] {
            let table = system_shortcuts(platform);
            assert!(table.len() >= 15, "{platform:?}");
            let mut seen = std::collections::HashSet::new();
            for s in table {
                assert!(parse_combo(s.keys).is_ok(), "{platform:?}: {} does not parse", s.keys);
                assert!(seen.insert(s.keys), "{platform:?}: {} listed twice", s.keys);
                let (en, vi) = (s.action(Lang::En), s.action(Lang::Vi));
                assert!(!en.is_empty() && !vi.is_empty() && en != vi, "{}", s.keys);
                assert!(en.is_ascii(), "{en}");
                assert!(!vi.is_ascii(), "{vi}");
            }
        }
        // What the brief asks for is there.
        let has = |p, keys| system_shortcuts(p).iter().any(|s| s.keys == keys);
        for keys in ["cmd+tab", "cmd+space", "ctrl+up", "cmd+shift+4", "cmd+h", "cmd+q", "cmd+w", "cmd+m", "cmd+alt+escape", "cmd+ctrl+q"] {
            assert!(has(Platform::MacOs, keys), "{keys}");
        }
        for keys in ["alt+tab", "ctrl+escape", "win+d", "win+e", "win+r", "win+l", "win+s", "win+v", "win+shift+s", "win+left", "win+up", "alt+f4", "ctrl+shift+escape", "win+tab"] {
            assert!(has(Platform::Windows, keys), "{keys}");
        }
        assert!(system_shortcuts(Platform::Other).is_empty());
    }
}
