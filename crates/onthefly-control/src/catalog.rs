//! Built-in shortcuts for common applications, so that nobody has to type
//! them in.
//!
//! The operating system's own shortcuts live in [`crate::text`]; this is the
//! per-application list: desktop apps by name, and web apps (Gmail, Google
//! Docs, YouTube...) by the title of the browser window they are in.
//!
//! A wrong entry makes the model press the wrong keys on a real computer, so
//! the rule for this file is *fewer and right*: entries come from the
//! vendors' own shortcut pages, anything doubtful is left out, and anything
//! that sends, deletes, closes or records says so in plain words. Pressing
//! one still goes through `act` and its risk rules like any other key.
//!
//! What an application lists in its own menus on this machine always wins
//! over this file (see `shortcuts::merge`): the menus know the real version,
//! language and any remapping.
//!
//! Keys are written the way `Action::Key` takes them. A key is a physical
//! key on the US layout, so "cmd+shift+period" is what a vendor writes as
//! ⇧⌘> and "shift+slash" is "?". On macOS the key labelled "delete" is
//! `backspace`. On Windows the four punctuation keys with layout-independent
//! codes are always written by name (`plus`, `minus`, `comma`, `period`).

use onthefly_types::Lang;
use onthefly_types::keys::{self, Key, Modifier};

use crate::risk::{self, Platform};
use crate::shortcuts::fold;

/// One built-in shortcut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    /// In `Action::Key` form.
    pub keys: &'static str,
    en: &'static str,
    vi: &'static str,
    /// Pressing it has consequences, so the user is asked first. See [`ask`].
    pub asks: bool,
}

type Row = Entry;

impl Entry {
    pub(crate) const fn new(keys: &'static str, en: &'static str, vi: &'static str, asks: bool) -> Entry {
        Entry { keys, en, vi, asks }
    }

    pub fn action(&self, lang: Lang) -> &'static str {
        match lang {
            // The catalogue is not translated to Japanese yet.
            Lang::En | Lang::Ja => self.en,
            Lang::Vi => self.vi,
        }
    }
}

/// A shortcut that only navigates, shows, formats, selects, finds, creates
/// something new or edits inside a document.
const fn k(keys: &'static str, en: &'static str, vi: &'static str) -> Row {
    Entry::new(keys, en, vi, false)
}

/// A shortcut with consequences: pressing it in its app (or on its site)
/// always asks the user first, whatever the other risk rules say. Mark an
/// entry this way when it
///
/// * sends or publishes something to other people, including turning the
///   user's own microphone or camera on or off in a call;
/// * starts, joins, leaves or ends a call, meeting or huddle, or accepts or
///   declines one;
/// * starts, pauses or stops screen sharing or recording;
/// * affects other participants (mute everyone, admit from the lobby);
/// * closes more than the current tab or document, closes a terminal
///   session, or closes a document in an editor (`cmd/ctrl+w` there can
///   discard unsaved work; in a browser it is left unmarked);
/// * starts, interrupts or stops a running program, test run or build;
/// * deletes, archives, moves, converts or otherwise changes the user's
///   existing data outside ordinary editing, even if it can be undone;
/// * ejects a disk, quits or logs out.
///
/// When in doubt, mark it: the cost is one question to the user. A test
/// fails if an entry whose text says "send", "delete", "record" and the like
/// is left unmarked without being named in its exception list.
const fn ask(keys: &'static str, en: &'static str, vi: &'static str) -> Row {
    Entry::new(keys, en, vi, true)
}

/// A desktop application and its lists (shared lists first or last, as
/// reads best: the order here is the order the model sees).
struct App {
    /// Compared with [`risk::same_app`]: one name per alias row is enough.
    names: &'static [&'static str],
    lists: &'static [&'static [Row]],
}

/// An application that runs inside a browser tab.
struct WebApp {
    /// What the site puts in the window title, as one whole part of it
    /// ("Inbox - me@example.com - Gmail" has the part "Gmail"). Compared
    /// without case or diacritics.
    titles: &'static [&'static str],
    /// Where the site puts its name: at the start of the title ("Google
    /// Calendar - Week of...") or after the name of the page ("Inbox -
    /// Gmail"). A name in the other place is something else: a web search
    /// for "gmail" is titled "gmail - Google Search".
    leads: bool,
    mac: &'static [Row],
    windows: &'static [Row],
}

/// A key combination in comparable form, however it was spelled.
pub(crate) type Chord = (u8, Key);

/// `None` if the keys do not parse.
pub(crate) fn chord(combo: &str) -> Option<Chord> {
    let parsed = keys::parse_combo(combo).ok()?;
    let mask = parsed.modifiers.iter().fold(0, |m, modifier| {
        m | match modifier {
            Modifier::Cmd => 1,
            Modifier::Ctrl => 2,
            Modifier::Alt => 4,
            Modifier::Shift => 8,
        }
    });
    Some((mask, parsed.key))
}

/// Browsers whose window title is the page title, so a web app can be
/// recognised in them.
const BROWSERS: &[&str] = &["Google Chrome", "Microsoft Edge", "Firefox", "Safari", "Arc", "Brave Browser"];

fn is_browser(app: &str) -> bool {
    BROWSERS.iter().any(|b| risk::same_app(b, app))
}

/// What a browser appends to the page title for its own name.
const BROWSER_TITLE_PARTS: &[&str] = &["google chrome", "microsoft edge", "mozilla firefox", "firefox", "brave"];

/// The parts of the page title in a window title: "Budget - Google Sheets -
/// Google Chrome" is "budget", "google sheets". Lower case, no diacritics.
fn title_parts(title: &str) -> Vec<String> {
    // Edge writes its name with an invisible space in it.
    let folded: String = fold(title).chars().filter(|c| !matches!(c, '\u{200b}'..='\u{200d}' | '\u{feff}')).collect();
    let mut parts = vec![folded.as_str()];
    for separator in [" - ", " \u{2013} ", " \u{2014} ", " | ", " \u{b7} "] {
        parts = parts.into_iter().flat_map(|p| p.split(separator)).collect();
    }
    parts
        .into_iter()
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty() && !BROWSER_TITLE_PARTS.contains(&p.as_str()))
        .collect()
}

impl WebApp {
    fn list(&self, platform: Platform) -> &'static [Row] {
        if platform == Platform::MacOs { self.mac } else { self.windows }
    }

    fn shows_in(&self, parts: &[String]) -> bool {
        let named = |part: &String| self.titles.iter().any(|t| fold(t) == *part);
        match parts {
            [] => false,
            [only] => named(only),
            [first, rest @ ..] => {
                if self.leads {
                    named(first)
                } else {
                    rest.iter().any(named)
                }
            }
        }
    }
}

/// The built-in shortcuts for what is in front: the web app in the browser
/// tab (if it is one we know), then the application itself. Most specific
/// first; keys that a more specific list already uses are not repeated.
pub fn entries(platform: Platform, app: &str, window_title: &str) -> Vec<Entry> {
    let apps = match platform {
        Platform::MacOs => MAC_APPS,
        Platform::Windows => WINDOWS_APPS,
        Platform::Other => return Vec::new(),
    };
    let mut lists: Vec<&'static [Row]> = Vec::new();
    if is_browser(app) {
        let parts = title_parts(window_title);
        let web = WEB_APPS.iter().find(|w| w.shows_in(&parts));
        if let Some(web) = web {
            lists.push(web.list(platform));
        }
    }
    if let Some(found) = apps.iter().find(|a| a.names.iter().any(|n| risk::same_app(n, app))) {
        lists.extend(found.lists.iter().copied());
    }

    let mut seen: Vec<Chord> = Vec::new();
    let mut out = Vec::new();
    for entry in lists.into_iter().flatten() {
        let Some(c) = chord(entry.keys) else { continue };
        if !seen.contains(&c) {
            seen.push(c);
            out.push(*entry);
        }
    }
    out
}

/// Where a marked shortcut applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// In the application in front (or everywhere, for a system shortcut).
    App,
    /// On the site in the browser tab, recognised by the window title.
    Site,
    /// On a site we know, and the browser window's title could not be read,
    /// so the page in front may be that site.
    UnknownSite,
}

/// A marked shortcut that a key press amounts to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Consequence {
    pub entry: Entry,
    pub scope: Scope,
}

fn marked<'a>(list: &'a [Row], chords: &[Chord]) -> Option<&'a Entry> {
    list.iter().find(|e| e.asks && chord(e.keys).is_some_and(|c| chords.contains(&c)))
}

/// Whether [`consequence`] needs the window title to judge these chords:
/// only in a browser, and only when some site we know marks one of them.
/// Everything else is decided from the app name alone.
pub(crate) fn needs_title(platform: Platform, app: &str, chords: &[Chord]) -> bool {
    !chords.is_empty()
        && platform != Platform::Other
        && is_browser(app)
        && WEB_APPS.iter().any(|w| marked(w.list(platform), chords).is_some())
}

/// The marked entry, if any, that one of `chords` is in what is in front:
/// the site in the browser tab, the application, or the operating system.
/// `chords` are what the action really presses, held keys counted in
/// (`risk::chords`). `window_title` is `None` when it was not read, and
/// `Some("")` when it was read and came back empty: then, in a browser, a
/// chord that a known site marks is reported as [`Scope::UnknownSite`]
/// rather than let through. A marked meaning anywhere wins: this only ever
/// adds a question.
pub(crate) fn consequence(
    platform: Platform,
    app: &str,
    window_title: Option<&str>,
    chords: &[Chord],
) -> Option<Consequence> {
    if chords.is_empty() {
        return None;
    }
    let apps = match platform {
        Platform::MacOs => MAC_APPS,
        Platform::Windows => WINDOWS_APPS,
        Platform::Other => return None,
    };
    let found = |entry: &Entry, scope| Some(Consequence { entry: *entry, scope });
    let browser = is_browser(app);
    let title = window_title.map(str::trim);
    if browser && let Some(title) = title.filter(|t| !t.is_empty()) {
        let parts = title_parts(title);
        let site = WEB_APPS.iter().find(|w| w.shows_in(&parts)).and_then(|w| marked(w.list(platform), chords));
        if let Some(entry) = site {
            return found(entry, Scope::Site);
        }
    }
    let in_app = apps
        .iter()
        .find(|a| a.names.iter().any(|n| risk::same_app(n, app)))
        .and_then(|a| a.lists.iter().find_map(|l| marked(l, chords)));
    if let Some(entry) = in_app {
        return found(entry, Scope::App);
    }
    let system = crate::text::system_shortcuts(platform)
        .iter()
        .map(|s| s.entry())
        .find(|e| e.asks && chord(e.keys).is_some_and(|c| chords.contains(&c)));
    if let Some(entry) = system {
        return found(&entry, Scope::App);
    }
    if browser && title == Some("") {
        return WEB_APPS
            .iter()
            .find_map(|w| marked(w.list(platform), chords))
            .and_then(|entry| found(entry, Scope::UnknownSite));
    }
    None
}

// ================================================================== macOS

/// What Safari, Chrome, Edge and Firefox agree on.
const MAC_BROWSER: &[Row] = &[
    k("cmd+t", "Open a new tab", "Mở thẻ mới"),
    k("cmd+w", "Close the current tab", "Đóng thẻ hiện tại"),
    k("cmd+shift+t", "Reopen the last closed tab", "Mở lại thẻ vừa đóng"),
    k("cmd+l", "Jump to the address bar", "Chuyển đến thanh địa chỉ"),
    k("cmd+r", "Reload the page", "Tải lại trang"),
    k("cmd+[", "Go back one page", "Quay lại trang trước"),
    k("cmd+]", "Go forward one page", "Tiến tới trang sau"),
    k("ctrl+tab", "Switch to the next tab", "Chuyển sang thẻ kế tiếp"),
    k("ctrl+shift+tab", "Switch to the previous tab", "Chuyển về thẻ trước"),
    k("cmd+1", "Switch to the first tab (cmd+2 to cmd+8 for the next ones)", "Chuyển sang thẻ đầu tiên (cmd+2 đến cmd+8 cho các thẻ sau)"),
    k("cmd+9", "Switch to the last tab", "Chuyển sang thẻ cuối cùng"),
    k("cmd+n", "Open a new window", "Mở cửa sổ mới"),
    k("cmd+f", "Find on the page", "Tìm trong trang"),
    k("cmd+g", "Find the next match", "Tìm kết quả kế tiếp"),
    k("cmd+shift+g", "Find the previous match", "Tìm kết quả trước đó"),
    k("cmd+=", "Zoom in on the page", "Phóng to trang"),
    k("cmd+minus", "Zoom out on the page", "Thu nhỏ trang"),
    k("cmd+0", "Reset the page zoom", "Đặt lại mức thu phóng của trang"),
    k("cmd+d", "Bookmark the current page", "Đánh dấu trang hiện tại"),
    k("cmd+p", "Print the page", "In trang"),
    k("cmd+s", "Save the page", "Lưu trang"),
    k("space", "Scroll down one screen", "Cuộn xuống một màn hình"),
    k("shift+space", "Scroll up one screen", "Cuộn lên một màn hình"),
    k("cmd+up", "Scroll to the top of the page", "Cuộn lên đầu trang"),
    k("cmd+down", "Scroll to the bottom of the page", "Cuộn xuống cuối trang"),
];

const MAC_SAFARI: &[Row] = &[
    k("cmd+shift+n", "Open a new private window", "Mở cửa sổ riêng tư mới"),
    k("cmd+shift+]", "Switch to the next tab", "Chuyển sang thẻ kế tiếp"),
    k("cmd+shift+[", "Switch to the previous tab", "Chuyển về thẻ trước"),
    k("cmd+shift+\\", "Show the tab overview", "Hiện tổng quan các thẻ"),
    k("cmd+shift+r", "Show Reader for the page", "Hiện trang ở chế độ Trình đọc"),
    k("cmd+shift+d", "Add the page to the Reading List", "Thêm trang vào Danh sách đọc"),
    k("cmd+shift+h", "Go to the home page", "Đi đến trang chủ"),
    k("cmd+y", "Show all history", "Hiện toàn bộ lịch sử"),
    k("cmd+alt+l", "Show downloads", "Hiện các tệp đã tải về"),
    k("cmd+shift+l", "Show or hide the sidebar", "Hiện hoặc ẩn thanh bên"),
    k("cmd+ctrl+1", "Show or hide the bookmarks sidebar", "Hiện hoặc ẩn thanh bên dấu trang"),
    k("cmd+ctrl+2", "Show or hide the Reading List sidebar", "Hiện hoặc ẩn thanh bên Danh sách đọc"),
    k("cmd+shift+b", "Show or hide the Favourites bar", "Hiện hoặc ẩn thanh Mục ưa thích"),
    k("cmd+alt+b", "Edit bookmarks", "Sửa dấu trang"),
    k("cmd+period", "Stop loading the page", "Dừng tải trang"),
    ask("cmd+shift+w", "Close the current window with all its tabs", "Đóng cửa sổ hiện tại cùng mọi thẻ trong đó"),
];

const MAC_CHROME: &[Row] = &[
    k("cmd+shift+n", "Open a new Incognito window", "Mở cửa sổ ẩn danh mới"),
    k("cmd+alt+right", "Switch to the next tab", "Chuyển sang thẻ kế tiếp"),
    k("cmd+alt+left", "Switch to the previous tab", "Chuyển về thẻ trước"),
    ask("cmd+shift+w", "Close the current window with all its tabs", "Đóng cửa sổ hiện tại cùng mọi thẻ trong đó"),
    k("cmd+shift+r", "Reload the page, ignoring cached content", "Tải lại trang, bỏ qua bộ nhớ đệm"),
    k("cmd+y", "Open the History page in a new tab", "Mở trang Lịch sử trong thẻ mới"),
    k("cmd+shift+j", "Open the Downloads page in a new tab", "Mở trang Tệp đã tải xuống trong thẻ mới"),
    k("cmd+shift+b", "Show or hide the bookmarks bar", "Hiện hoặc ẩn thanh dấu trang"),
    k("cmd+alt+b", "Open the Bookmark Manager", "Mở trình quản lý dấu trang"),
    k("cmd+shift+d", "Save all open tabs as bookmarks in a new folder", "Lưu mọi thẻ đang mở thành dấu trang trong thư mục mới"),
    k("cmd+alt+i", "Open Developer Tools", "Mở Công cụ cho nhà phát triển"),
    k("cmd+alt+j", "Open the JavaScript console", "Mở bảng điều khiển JavaScript"),
    k("cmd+alt+u", "View the page source", "Xem mã nguồn trang"),
    ask("cmd+shift+backspace", "Open the Delete Browsing Data options", "Mở tùy chọn Xóa dữ liệu duyệt web"),
    k("cmd+shift+m", "Switch to another Chrome profile or browse as a guest", "Chuyển sang hồ sơ Chrome khác hoặc duyệt với tư cách khách"),
    k("cmd+shift+h", "Open the home page in the current tab", "Mở trang chủ trong thẻ hiện tại"),
    k("cmd+alt+f", "Search the web from the address bar", "Tìm kiếm trên web từ thanh địa chỉ"),
];

const MAC_EDGE: &[Row] = &[
    k("cmd+shift+n", "Open a new InPrivate window", "Mở cửa sổ InPrivate mới"),
    ask("cmd+shift+w", "Close the current window with all its tabs", "Đóng cửa sổ hiện tại cùng mọi thẻ trong đó"),
    k("cmd+shift+r", "Reload the page, ignoring cached content", "Tải lại trang, bỏ qua bộ nhớ đệm"),
    k("cmd+y", "Open History", "Mở Lịch sử"),
    k("cmd+alt+l", "Open Downloads", "Mở Tệp đã tải xuống"),
    k("cmd+shift+b", "Show or hide the favourites bar", "Hiện hoặc ẩn thanh mục yêu thích"),
    ask("cmd+shift+backspace", "Open the Delete browsing data options", "Mở tùy chọn Xóa dữ liệu duyệt web"),
    k("cmd+shift+u", "Start or stop Read Aloud", "Bật hoặc tắt Đọc to"),
    k("cmd+shift+e", "Open search in the sidebar", "Mở tìm kiếm trong thanh bên"),
    k("cmd+shift+m", "Sign in as another user or browse as a guest", "Đăng nhập bằng người dùng khác hoặc duyệt với tư cách khách"),
];

const MAC_FIREFOX: &[Row] = &[
    k("cmd+shift+p", "Open a new private window", "Mở cửa sổ riêng tư mới"),
    k("cmd+shift+n", "Reopen the last closed window", "Mở lại cửa sổ vừa đóng"),
    ask("cmd+shift+w", "Close the current window with all its tabs", "Đóng cửa sổ hiện tại cùng mọi thẻ trong đó"),
    k("cmd+shift+r", "Reload the page, ignoring cached content", "Tải lại trang, bỏ qua bộ nhớ đệm"),
    k("cmd+k", "Jump to the search bar", "Chuyển đến thanh tìm kiếm"),
    k("cmd+j", "Open Downloads", "Mở Tệp đã tải xuống"),
    k("cmd+b", "Show or hide the bookmarks sidebar", "Hiện hoặc ẩn thanh bên dấu trang"),
    k("cmd+shift+b", "Show or hide the bookmarks toolbar", "Hiện hoặc ẩn thanh công cụ dấu trang"),
    k("cmd+shift+o", "Show all bookmarks in the Library window", "Hiện tất cả dấu trang trong cửa sổ Thư viện"),
    k("cmd+shift+a", "Open Add-ons and themes", "Mở Tiện ích và chủ đề"),
    k("cmd+alt+i", "Open the developer tools", "Mở công cụ dành cho nhà phát triển"),
    k("cmd+alt+k", "Open the web console", "Mở bảng điều khiển web"),
    k("cmd+u", "View the page source", "Xem mã nguồn trang"),
    k("cmd+alt+r", "Turn Reader View on or off", "Bật hoặc tắt Chế độ đọc"),
    k("cmd+shift+s", "Take a screenshot of the page", "Chụp ảnh trang"),
    ask("cmd+shift+backspace", "Open the Clear Recent History options", "Mở tùy chọn Xóa lịch sử gần đây"),
];

/// Arc uses several browser keys for other things, so it has its own list.
const MAC_ARC: &[Row] = &[
    k("cmd+t", "Open the command bar to search or open a new tab", "Mở thanh lệnh để tìm kiếm hoặc mở thẻ mới"),
    k("cmd+l", "Edit the address of the current tab", "Sửa địa chỉ của thẻ hiện tại"),
    k("cmd+w", "Close the current tab", "Đóng thẻ hiện tại"),
    k("cmd+shift+t", "Reopen the last closed tab", "Mở lại thẻ vừa đóng"),
    k("cmd+s", "Show or hide the sidebar", "Hiện hoặc ẩn thanh bên"),
    k("cmd+shift+c", "Copy the address of the current page", "Sao chép địa chỉ trang hiện tại"),
    k("cmd+alt+n", "Open a Little Arc window", "Mở cửa sổ Little Arc"),
    k("cmd+n", "Open a new window", "Mở cửa sổ mới"),
    k("cmd+shift+n", "Open a new Incognito window", "Mở cửa sổ ẩn danh mới"),
    k("cmd+r", "Reload the page", "Tải lại trang"),
    k("cmd+[", "Go back one page", "Quay lại trang trước"),
    k("cmd+]", "Go forward one page", "Tiến tới trang sau"),
    k("cmd+f", "Find on the page", "Tìm trong trang"),
    k("cmd+=", "Zoom in on the page", "Phóng to trang"),
    k("cmd+minus", "Zoom out on the page", "Thu nhỏ trang"),
];

const MAC_FINDER: &[Row] = &[
    k("cmd+n", "Open a new Finder window", "Mở cửa sổ Finder mới"),
    k("cmd+t", "Open a new tab", "Mở thẻ mới"),
    k("cmd+shift+n", "Create a new folder", "Tạo thư mục mới"),
    k("cmd+shift+g", "Open the Go to Folder box to type a path", "Mở hộp Đi tới thư mục để gõ đường dẫn"),
    k("cmd+down", "Open the selected item", "Mở mục đang chọn"),
    k("cmd+up", "Open the folder that contains the current folder", "Mở thư mục chứa thư mục hiện tại"),
    k("cmd+[", "Go back to the previous folder", "Quay lại thư mục trước"),
    k("cmd+]", "Go forward to the next folder", "Tiến tới thư mục sau"),
    k("enter", "Rename the selected item", "Đổi tên mục đang chọn"),
    k("cmd+i", "Show the Get Info window for the selected item", "Hiện cửa sổ Lấy thông tin của mục đang chọn"),
    k("cmd+d", "Duplicate the selected items", "Nhân bản các mục đang chọn"),
    ask("cmd+alt+v", "Move the copied items here (instead of copying them)", "Di chuyển các mục đã sao chép đến đây (thay vì tạo bản sao)"),
    ask("cmd+backspace", "Move the selected items to the Trash", "Chuyển các mục đang chọn vào Thùng rác"),
    ask("cmd+shift+backspace", "Empty the Trash (asks first; cannot be undone)", "Dọn sạch Thùng rác (có hỏi lại; không thể hoàn tác)"),
    k("cmd+y", "Preview the selected items with Quick Look", "Xem nhanh các mục đang chọn bằng Quick Look"),
    k("space", "Preview the selected item with Quick Look", "Xem nhanh mục đang chọn bằng Quick Look"),
    k("cmd+f", "Search in the Finder window", "Tìm kiếm trong cửa sổ Finder"),
    k("cmd+1", "View as icons", "Xem dạng biểu tượng"),
    k("cmd+2", "View as a list", "Xem dạng danh sách"),
    k("cmd+3", "View as columns", "Xem dạng cột"),
    k("cmd+4", "View as a gallery", "Xem dạng thư viện ảnh"),
    k("cmd+shift+period", "Show or hide hidden files", "Hiện hoặc ẩn các tệp ẩn"),
    k("cmd+shift+d", "Open the Desktop folder", "Mở thư mục Màn hình nền (Desktop)"),
    k("cmd+shift+o", "Open the Documents folder", "Mở thư mục Tài liệu (Documents)"),
    k("cmd+alt+l", "Open the Downloads folder", "Mở thư mục Tải về (Downloads)"),
    k("cmd+shift+a", "Open the Applications folder", "Mở thư mục Ứng dụng (Applications)"),
    k("cmd+shift+u", "Open the Utilities folder", "Mở thư mục Tiện ích (Utilities)"),
    k("cmd+shift+h", "Open the Home folder of the current user", "Mở thư mục Nhà của người dùng hiện tại"),
    k("cmd+shift+c", "Open the Computer window", "Mở cửa sổ Máy tính"),
    k("cmd+shift+f", "Open Recents", "Mở mục Gần đây"),
    k("cmd+shift+i", "Open iCloud Drive", "Mở iCloud Drive"),
    k("cmd+shift+r", "Open the AirDrop window", "Mở cửa sổ AirDrop"),
    k("cmd+shift+k", "Open the Network window", "Mở cửa sổ Mạng"),
    k("cmd+k", "Open the Connect to Server window", "Mở cửa sổ Kết nối máy chủ"),
    ask("cmd+e", "Eject the selected disk or volume", "Tháo đĩa hoặc ổ đang chọn"),
    k("cmd+j", "Show View Options", "Hiện Tùy chọn xem"),
    k("cmd+alt+s", "Show or hide the sidebar", "Hiện hoặc ẩn thanh bên"),
    k("cmd+alt+p", "Show or hide the path bar", "Hiện hoặc ẩn thanh đường dẫn"),
    k("cmd+/", "Show or hide the status bar", "Hiện hoặc ẩn thanh trạng thái"),
    k("cmd+shift+p", "Show or hide the preview pane", "Hiện hoặc ẩn khung xem trước"),
    ask("cmd+ctrl+n", "Create a new folder containing the selected items", "Tạo thư mục mới chứa các mục đang chọn"),
];

const MAC_MAIL: &[Row] = &[
    k("cmd+n", "Start a new message", "Soạn thư mới"),
    k("cmd+r", "Reply to the selected message", "Trả lời thư đang chọn"),
    k("cmd+shift+r", "Reply to all recipients of the selected message", "Trả lời tất cả người nhận của thư đang chọn"),
    k("cmd+shift+f", "Forward the selected message", "Chuyển tiếp thư đang chọn"),
    ask("cmd+shift+d", "Send the message being written", "Gửi thư đang soạn"),
    k("cmd+shift+a", "Attach files to the message", "Đính kèm tệp vào thư"),
    k("cmd+shift+n", "Get new mail", "Lấy thư mới"),
    k("cmd+alt+f", "Search the mailbox", "Tìm kiếm trong hộp thư"),
    k("cmd+shift+u", "Mark the selected messages as read or unread", "Đánh dấu thư đang chọn là đã đọc hoặc chưa đọc"),
    k("cmd+shift+l", "Flag or unflag the selected messages", "Gắn hoặc bỏ cờ cho thư đang chọn"),
    ask("cmd+ctrl+a", "Archive the selected messages", "Lưu trữ thư đang chọn"),
    ask("cmd+shift+j", "Move the selected messages to Junk", "Chuyển thư đang chọn vào Thư rác"),
    ask("cmd+backspace", "Delete the selected messages (moves them to the Trash)", "Xóa thư đang chọn (chuyển vào Thùng rác)"),
    k("cmd+l", "Turn the message filter on or off", "Bật hoặc tắt bộ lọc thư"),
    k("cmd+ctrl+s", "Show or hide the sidebar", "Hiện hoặc ẩn thanh bên"),
    k("cmd+alt+b", "Show the Bcc field in the message", "Hiện trường Bcc trong thư"),
    k("cmd+shift+v", "Paste as a quotation", "Dán dưới dạng trích dẫn"),
    ask("cmd+shift+t", "Switch the message between plain text and rich text", "Chuyển thư giữa văn bản thuần và văn bản định dạng"),
    k("cmd+0", "Show the main Mail window", "Hiện cửa sổ chính của Mail"),
    ask("cmd+w", "Close the current window (asks about a message being written)", "Đóng cửa sổ hiện tại (có hỏi về thư đang soạn)"),
];

const MAC_NOTES: &[Row] = &[
    k("cmd+n", "Create a new note", "Tạo ghi chú mới"),
    k("cmd+shift+n", "Create a new folder", "Tạo thư mục mới"),
    k("cmd+d", "Duplicate the note", "Nhân bản ghi chú"),
    k("cmd+alt+f", "Search all notes", "Tìm trong tất cả ghi chú"),
    k("cmd+f", "Find in the current note", "Tìm trong ghi chú hiện tại"),
    k("cmd+ctrl+s", "Show or hide the sidebar", "Hiện hoặc ẩn thanh bên"),
    k("cmd+1", "Show notes as a list", "Hiện ghi chú dạng danh sách"),
    k("cmd+2", "Show notes as a gallery", "Hiện ghi chú dạng thư viện ảnh"),
    k("cmd+3", "Show attachments", "Hiện các tệp đính kèm"),
    k("cmd+shift+a", "Attach a file", "Đính kèm tệp"),
    k("cmd+k", "Add a link", "Thêm liên kết"),
    k("cmd+alt+t", "Insert a table", "Chèn bảng"),
    k("cmd+shift+t", "Apply the Title style", "Áp dụng kiểu Tiêu đề"),
    k("cmd+shift+h", "Apply the Heading style", "Áp dụng kiểu Đầu mục"),
    k("cmd+shift+j", "Apply the Subheading style", "Áp dụng kiểu Đầu mục con"),
    k("cmd+shift+b", "Apply the Body style", "Áp dụng kiểu Nội dung"),
    k("cmd+shift+m", "Apply the Monostyled format", "Áp dụng kiểu chữ đơn cách"),
    k("cmd+shift+7", "Format as a bulleted list", "Định dạng thành danh sách dấu đầu dòng"),
    k("cmd+shift+8", "Format as a dashed list", "Định dạng thành danh sách gạch đầu dòng"),
    k("cmd+shift+9", "Format as a numbered list", "Định dạng thành danh sách đánh số"),
    k("cmd+shift+l", "Format as a checklist", "Định dạng thành danh sách kiểm"),
    k("cmd+shift+u", "Mark or unmark the checklist item", "Đánh dấu hoặc bỏ đánh dấu mục trong danh sách kiểm"),
    k("cmd+'", "Format as a block quote", "Định dạng thành khối trích dẫn"),
    k("cmd+]", "Increase the list level", "Tăng cấp danh sách"),
    k("cmd+[", "Decrease the list level", "Giảm cấp danh sách"),
    k("cmd+p", "Print the note", "In ghi chú"),
];

const MAC_MESSAGES: &[Row] = &[
    k("cmd+n", "Start a new message", "Soạn tin nhắn mới"),
    k("ctrl+tab", "Go to the next conversation", "Chuyển sang cuộc trò chuyện kế tiếp"),
    k("ctrl+shift+tab", "Go to the previous conversation", "Chuyển về cuộc trò chuyện trước"),
    k("cmd+r", "Reply to the last message", "Trả lời tin nhắn gần nhất"),
    k("cmd+e", "Edit the last message you sent", "Sửa tin nhắn gần nhất bạn đã gửi"),
    ask("cmd+t", "Add a Tapback to the last message", "Thêm Tapback cho tin nhắn gần nhất"),
];

const MAC_CALENDAR: &[Row] = &[
    k("cmd+n", "Add a new event", "Thêm sự kiện mới"),
    k("cmd+t", "Go to today", "Đi đến hôm nay"),
    k("cmd+shift+t", "Go to a specific date", "Đi đến một ngày cụ thể"),
    k("cmd+1", "Switch to Day view", "Chuyển sang chế độ xem Ngày"),
    k("cmd+2", "Switch to Week view", "Chuyển sang chế độ xem Tuần"),
    k("cmd+3", "Switch to Month view", "Chuyển sang chế độ xem Tháng"),
    k("cmd+4", "Switch to Year view", "Chuyển sang chế độ xem Năm"),
    k("cmd+right", "Go to the next day, week, month or year", "Đến ngày, tuần, tháng hoặc năm kế tiếp"),
    k("cmd+left", "Go to the previous day, week, month or year", "Về ngày, tuần, tháng hoặc năm trước"),
    k("cmd+e", "Edit the selected event", "Sửa sự kiện đang chọn"),
    k("cmd+i", "Show information for the selected calendar or event", "Hiện thông tin của lịch hoặc sự kiện đang chọn"),
    k("cmd+f", "Search for events", "Tìm sự kiện"),
    k("cmd+r", "Refresh all calendars", "Làm mới tất cả lịch"),
];

const MAC_PREVIEW: &[Row] = &[
    k("cmd+shift+a", "Show or hide the Markup toolbar", "Hiện hoặc ẩn thanh công cụ Đánh dấu"),
    ask("cmd+r", "Rotate right", "Xoay sang phải"),
    ask("cmd+l", "Rotate left", "Xoay sang trái"),
    ask("cmd+k", "Crop to the selection", "Cắt theo vùng chọn"),
    k("cmd+=", "Zoom in", "Phóng to"),
    k("cmd+minus", "Zoom out", "Thu nhỏ"),
    k("cmd+0", "Show at actual size", "Hiện ở kích thước thật"),
    k("cmd+9", "Zoom to fit", "Thu phóng vừa cửa sổ"),
    k("alt+down", "Go to the next page", "Đến trang kế tiếp"),
    k("alt+up", "Go to the previous page", "Về trang trước"),
    k("cmd+alt+g", "Go to a page by number", "Đi đến trang theo số"),
    k("cmd+alt+2", "Show thumbnails in the sidebar", "Hiện hình thu nhỏ trong thanh bên"),
    k("cmd+alt+1", "Hide the sidebar", "Ẩn thanh bên"),
    k("cmd+i", "Show or hide the Inspector", "Hiện hoặc ẩn Trình kiểm tra"),
    k("cmd+ctrl+h", "Highlight the selected text", "Tô sáng văn bản đang chọn"),
    k("cmd+f", "Find in the document", "Tìm trong tài liệu"),
    k("cmd+shift+s", "Duplicate the document", "Nhân bản tài liệu"),
    k("cmd+p", "Print", "In tài liệu"),
    ask("cmd+w", "Close the document (changes made to it are saved)", "Đóng tài liệu (các thay đổi đã thực hiện sẽ được lưu)"),
];

const MAC_TEXTEDIT: &[Row] = &[
    ask("cmd+shift+t", "Switch between rich text and plain text", "Chuyển giữa văn bản định dạng và văn bản thuần"),
    k("cmd+b", "Bold", "In đậm"),
    k("cmd+i", "Italic", "In nghiêng"),
    k("cmd+u", "Underline", "Gạch chân"),
    k("cmd+=", "Make the text bigger", "Tăng cỡ chữ"),
    k("cmd+minus", "Make the text smaller", "Giảm cỡ chữ"),
    k("cmd+shift+[", "Align left", "Căn trái"),
    k("cmd+shift+\\", "Centre", "Căn giữa"),
    k("cmd+shift+]", "Align right", "Căn phải"),
    k("cmd+t", "Show or hide the Fonts window", "Hiện hoặc ẩn cửa sổ Phông chữ"),
    k("cmd+shift+c", "Show or hide the Colours window", "Hiện hoặc ẩn cửa sổ Màu"),
    k("cmd+k", "Add a link", "Thêm liên kết"),
    k("cmd+f", "Find", "Tìm trong văn bản"),
    k("cmd+alt+f", "Find and replace", "Tìm và thay thế"),
    k("cmd+r", "Show or hide the ruler", "Hiện hoặc ẩn thước"),
    k("cmd+shift+w", "Wrap to the page or to the window", "Ngắt dòng theo trang hoặc theo cửa sổ"),
    k("cmd+shift+s", "Duplicate the document", "Nhân bản tài liệu"),
    ask("cmd+w", "Close the document (asks about unsaved changes)", "Đóng tài liệu (có hỏi về thay đổi chưa lưu)"),
];

const MAC_TERMINAL: &[Row] = &[
    k("cmd+n", "Open a new window", "Mở cửa sổ mới"),
    k("cmd+t", "Open a new tab", "Mở thẻ mới"),
    ask("cmd+w", "Close the tab (ends what is running in it)", "Đóng thẻ (kết thúc chương trình đang chạy trong thẻ)"),
    ask("cmd+shift+w", "Close the window (ends what is running in it)", "Đóng cửa sổ (kết thúc chương trình đang chạy trong đó)"),
    k("ctrl+tab", "Switch to the next tab", "Chuyển sang thẻ kế tiếp"),
    k("ctrl+shift+tab", "Switch to the previous tab", "Chuyển về thẻ trước"),
    k("cmd+d", "Split the window into two panes", "Chia cửa sổ thành hai khung"),
    ask("cmd+shift+d", "Close the split pane", "Đóng khung đã chia"),
    ask("cmd+k", "Clear the terminal window, including what has scrolled away", "Xóa sạch cửa sổ terminal, kể cả phần đã cuộn qua"),
    ask("ctrl+c", "Interrupt the running command", "Ngắt lệnh đang chạy"),
    k("cmd+f", "Find", "Tìm trong cửa sổ"),
    k("cmd+g", "Find the next match", "Tìm kết quả kế tiếp"),
    k("cmd+=", "Make the font bigger", "Tăng cỡ chữ"),
    k("cmd+minus", "Make the font smaller", "Giảm cỡ chữ"),
    k("cmd+i", "Show or hide the Inspector", "Hiện hoặc ẩn Trình kiểm tra"),
    k("cmd+home", "Scroll to the top", "Cuộn lên đầu"),
    k("cmd+end", "Scroll to the bottom", "Cuộn xuống cuối"),
    k("cmd+up", "Jump to the previous mark", "Nhảy đến dấu mốc trước"),
    k("cmd+down", "Jump to the next mark", "Nhảy đến dấu mốc sau"),
];

const MAC_SYSTEM_SETTINGS: &[Row] = &[
    k("cmd+f", "Search the settings", "Tìm trong cài đặt"),
    k("cmd+[", "Go back", "Quay lại"),
    k("cmd+]", "Go forward", "Tiến tới"),
];

/// Shared by Pages, Numbers and Keynote.
const MAC_IWORK: &[Row] = &[
    k("cmd+alt+i", "Show or hide the Format sidebar", "Hiện hoặc ẩn thanh bên Định dạng"),
    k("cmd+alt+t", "Show or hide the toolbar", "Hiện hoặc ẩn thanh công cụ"),
    k("cmd+r", "Show or hide the rulers", "Hiện hoặc ẩn thước"),
    k("cmd+b", "Bold", "In đậm"),
    k("cmd+i", "Italic", "In nghiêng"),
    k("cmd+u", "Underline", "Gạch chân"),
    k("cmd+k", "Add a link", "Thêm liên kết"),
    k("cmd+shift+k", "Add a comment", "Thêm nhận xét"),
    k("cmd+alt+c", "Copy the style", "Sao chép kiểu"),
    k("cmd+alt+v", "Paste the style", "Dán kiểu"),
    k("cmd+alt+shift+v", "Paste and match the style of the destination", "Dán theo kiểu của nơi dán"),
    k("cmd+alt+g", "Group the selected objects", "Nhóm các đối tượng đang chọn"),
    k("cmd+alt+shift+g", "Ungroup the selected objects", "Bỏ nhóm các đối tượng đang chọn"),
    k("cmd+shift+f", "Bring the selected object to the front", "Đưa đối tượng đang chọn lên trên cùng"),
    k("cmd+shift+b", "Send the selected object to the back", "Đưa đối tượng đang chọn xuống dưới cùng"),
    k("cmd+l", "Lock the selected objects", "Khóa các đối tượng đang chọn"),
    k("cmd+alt+l", "Unlock the selected objects", "Mở khóa các đối tượng đang chọn"),
    k("cmd+t", "Show or hide the Fonts window", "Hiện hoặc ẩn cửa sổ Phông chữ"),
    k("cmd+shift+c", "Show or hide the Colours window", "Hiện hoặc ẩn cửa sổ Màu"),
    k("cmd+f", "Find", "Tìm trong tài liệu"),
    k("cmd+shift+s", "Duplicate the document", "Nhân bản tài liệu"),
    ask("cmd+w", "Close the document (asks about unsaved changes)", "Đóng tài liệu (có hỏi về thay đổi chưa lưu)"),
];

const MAC_PAGES: &[Row] = &[
    k("cmd+shift+w", "Show or hide the word count", "Hiện hoặc ẩn số từ"),
    k("cmd+shift+i", "Show or hide invisible characters", "Hiện hoặc ẩn các ký tự ẩn"),
    k("cmd+shift+l", "Show or hide the layout boundaries", "Hiện hoặc ẩn đường biên bố cục"),
];

const MAC_NUMBERS: &[Row] = &[
    k("alt+up", "Add a row above the selected cells", "Thêm hàng phía trên các ô đang chọn"),
    k("alt+down", "Add a row below the selected cells", "Thêm hàng phía dưới các ô đang chọn"),
    k("alt+right", "Add a column to the right of the selected cells", "Thêm cột bên phải các ô đang chọn"),
    k("alt+left", "Add a column to the left of the selected cells", "Thêm cột bên trái các ô đang chọn"),
];

const MAC_KEYNOTE: &[Row] = &[
    k("cmd+shift+n", "Add a new slide", "Thêm trang chiếu mới"),
    k("cmd+d", "Duplicate the selected slide or object", "Nhân bản trang chiếu hoặc đối tượng đang chọn"),
    k("cmd+alt+p", "Play the slideshow", "Trình chiếu bài thuyết trình"),
    k("cmd+shift+h", "Skip or unskip the selected slide", "Bỏ qua hoặc thôi bỏ qua trang chiếu đang chọn"),
    k("cmd+shift+p", "Show or hide the presenter notes", "Hiện hoặc ẩn ghi chú thuyết trình"),
];

const MAC_WORD: &[Row] = &[
    k("cmd+n", "Create a new document", "Tạo tài liệu mới"),
    k("cmd+o", "Open a document", "Mở tài liệu"),
    k("cmd+s", "Save the document", "Lưu tài liệu"),
    k("cmd+shift+s", "Save the document under a new name (Save As)", "Lưu tài liệu với tên mới (Save As)"),
    k("cmd+p", "Print", "In tài liệu"),
    k("cmd+f", "Find", "Tìm trong tài liệu"),
    k("ctrl+h", "Find and replace", "Tìm và thay thế"),
    k("cmd+alt+g", "Go to a page, section or line", "Đi đến trang, phần hoặc dòng"),
    k("cmd+b", "Bold", "In đậm"),
    k("cmd+i", "Italic", "In nghiêng"),
    k("cmd+u", "Underline", "Gạch chân"),
    k("cmd+shift+period", "Increase the font size", "Tăng cỡ chữ"),
    k("cmd+shift+comma", "Decrease the font size", "Giảm cỡ chữ"),
    k("cmd+]", "Increase the font size by 1 point", "Tăng cỡ chữ thêm 1 point"),
    k("cmd+[", "Decrease the font size by 1 point", "Giảm cỡ chữ đi 1 point"),
    k("cmd+d", "Open the Font dialog", "Mở hộp thoại Phông chữ"),
    k("shift+f3", "Change the case of the selected text", "Đổi kiểu chữ hoa, chữ thường của văn bản đang chọn"),
    k("cmd+l", "Align left", "Căn trái"),
    k("cmd+e", "Centre", "Căn giữa"),
    k("cmd+r", "Align right", "Căn phải"),
    k("cmd+j", "Justify", "Căn đều hai bên"),
    k("cmd+1", "Single line spacing", "Giãn dòng đơn"),
    k("cmd+2", "Double line spacing", "Giãn dòng đôi"),
    k("cmd+5", "1.5 line spacing", "Giãn dòng 1,5"),
    k("cmd+shift+n", "Apply the Normal style", "Áp dụng kiểu Normal"),
    k("cmd+alt+1", "Apply the Heading 1 style", "Áp dụng kiểu Heading 1"),
    k("cmd+alt+2", "Apply the Heading 2 style", "Áp dụng kiểu Heading 2"),
    k("cmd+alt+3", "Apply the Heading 3 style", "Áp dụng kiểu Heading 3"),
    k("cmd+shift+l", "Format as a bulleted list", "Định dạng thành danh sách dấu đầu dòng"),
    k("cmd+k", "Insert a hyperlink", "Chèn siêu liên kết"),
    k("cmd+enter", "Insert a page break", "Chèn ngắt trang"),
    k("shift+enter", "Insert a line break", "Chèn ngắt dòng"),
    k("cmd+alt+a", "Insert a comment", "Chèn nhận xét"),
    k("cmd+alt+f", "Insert a footnote", "Chèn chú thích cuối trang"),
    k("cmd+shift+e", "Turn Track Changes on or off", "Bật hoặc tắt Track Changes"),
    k("cmd+ctrl+v", "Open Paste Special", "Mở Paste Special"),
    k("cmd+8", "Show or hide nonprinting characters", "Hiện hoặc ẩn các ký tự không in"),
    k("cmd+alt+l", "Check spelling and grammar", "Kiểm tra chính tả và ngữ pháp"),
    k("cmd+y", "Redo", "Làm lại thao tác vừa hoàn tác"),
    k("cmd+alt+r", "Expand or collapse the ribbon", "Mở rộng hoặc thu gọn ribbon"),
    ask("cmd+w", "Close the document (asks about unsaved changes)", "Đóng tài liệu (có hỏi về thay đổi chưa lưu)"),
];

const MAC_EXCEL: &[Row] = &[
    k("cmd+n", "Create a new workbook", "Tạo sổ làm việc mới"),
    k("cmd+o", "Open a workbook", "Mở sổ làm việc"),
    k("cmd+s", "Save the workbook", "Lưu sổ làm việc"),
    k("cmd+shift+s", "Save the workbook under a new name (Save As)", "Lưu sổ làm việc với tên mới (Save As)"),
    k("f2", "Edit the active cell", "Sửa ô đang chọn"),
    k("alt+enter", "Start a new line in the same cell", "Xuống dòng trong cùng một ô"),
    k("cmd+f", "Find", "Tìm trong trang tính"),
    k("ctrl+h", "Find and replace", "Tìm và thay thế"),
    k("ctrl+g", "Go to a cell or range", "Đi đến một ô hoặc vùng"),
    k("cmd+1", "Open the Format Cells dialog", "Mở hộp thoại Format Cells"),
    k("cmd+t", "Create a table from the selection", "Tạo bảng từ vùng đang chọn"),
    k("cmd+shift+f", "Turn the filter on or off", "Bật hoặc tắt bộ lọc"),
    k("alt+down", "Open the filter menu or drop-down list of the cell", "Mở menu lọc hoặc danh sách thả xuống của ô"),
    k("cmd+shift+t", "Insert the AutoSum formula", "Chèn công thức AutoSum"),
    k("shift+f3", "Insert a function", "Chèn hàm"),
    k("cmd+d", "Fill down", "Điền xuống dưới"),
    k("cmd+r", "Fill right", "Điền sang phải"),
    k("ctrl+e", "Flash Fill", "Tự điền theo mẫu (Flash Fill)"),
    k("ctrl+;", "Insert today's date", "Chèn ngày hôm nay"),
    k("cmd+;", "Insert the current time", "Chèn giờ hiện tại"),
    k("shift+space", "Select the whole row", "Chọn cả hàng"),
    k("cmd+a", "Select all, or the current region", "Chọn tất cả hoặc vùng dữ liệu hiện tại"),
    k("cmd+down", "Move to the bottom edge of the data region", "Đến mép dưới của vùng dữ liệu"),
    k("cmd+right", "Move to the right edge of the data region", "Đến mép phải của vùng dữ liệu"),
    k("ctrl+home", "Move to the beginning of the sheet", "Về đầu trang tính"),
    k("ctrl+end", "Move to the last used cell", "Đến ô cuối cùng có dữ liệu"),
    k("alt+right", "Go to the next sheet", "Chuyển sang trang tính kế tiếp"),
    k("alt+left", "Go to the previous sheet", "Chuyển về trang tính trước"),
    k("shift+f11", "Insert a new sheet", "Chèn trang tính mới"),
    k("ctrl+shift+=", "Open the Insert dialog to insert cells", "Mở hộp thoại Insert để chèn ô"),
    ask("cmd+minus", "Open the Delete dialog to delete cells", "Mở hộp thoại Delete để xóa ô"),
    k("ctrl+9", "Hide the selected rows", "Ẩn các hàng đang chọn"),
    k("ctrl+0", "Hide the selected columns", "Ẩn các cột đang chọn"),
    k("cmd+shift+k", "Group the selected rows or columns", "Nhóm các hàng hoặc cột đang chọn"),
    k("cmd+shift+j", "Ungroup the selected rows or columns", "Bỏ nhóm các hàng hoặc cột đang chọn"),
    k("cmd+k", "Insert a hyperlink", "Chèn siêu liên kết"),
    k("shift+f2", "Insert or edit a note on the cell", "Chèn hoặc sửa ghi chú của ô"),
    k("cmd+shift+x", "Strikethrough", "Gạch ngang chữ"),
    k("ctrl+`", "Show formulas instead of their values, or back", "Hiện công thức thay cho giá trị, hoặc ngược lại"),
    k("cmd+ctrl+v", "Open Paste Special", "Mở Paste Special"),
    k("cmd+y", "Redo", "Làm lại thao tác vừa hoàn tác"),
    k("cmd+alt+r", "Expand or collapse the ribbon", "Mở rộng hoặc thu gọn ribbon"),
    ask("cmd+w", "Close the workbook (asks about unsaved changes)", "Đóng sổ làm việc (có hỏi về thay đổi chưa lưu)"),
];

const MAC_POWERPOINT: &[Row] = &[
    k("cmd+n", "Create a new presentation", "Tạo bài thuyết trình mới"),
    k("cmd+shift+n", "Add a new slide", "Thêm trang chiếu mới"),
    k("cmd+shift+d", "Duplicate the selected slide", "Nhân bản trang chiếu đang chọn"),
    k("ctrl+d", "Duplicate the selected object", "Nhân bản đối tượng đang chọn"),
    k("cmd+o", "Open a presentation", "Mở bài thuyết trình"),
    k("cmd+s", "Save the presentation", "Lưu bài thuyết trình"),
    k("cmd+shift+s", "Save the presentation under a new name (Save As)", "Lưu bài thuyết trình với tên mới (Save As)"),
    k("cmd+shift+enter", "Start the slideshow from the first slide", "Trình chiếu từ trang đầu tiên"),
    k("cmd+enter", "Start the slideshow from the current slide", "Trình chiếu từ trang hiện tại"),
    k("alt+enter", "Start the slideshow in Presenter View", "Trình chiếu ở chế độ Presenter View"),
    k("cmd+1", "Switch to Normal view", "Chuyển sang chế độ xem Normal"),
    k("cmd+2", "Switch to Slide Sorter view", "Chuyển sang chế độ xem Slide Sorter"),
    k("cmd+3", "Switch to Notes Page view", "Chuyển sang chế độ xem Notes Page"),
    k("cmd+4", "Switch to Outline view", "Chuyển sang chế độ xem Outline"),
    k("cmd+up", "Move the selected slide up", "Chuyển trang chiếu đang chọn lên trên"),
    k("cmd+down", "Move the selected slide down", "Chuyển trang chiếu đang chọn xuống dưới"),
    k("cmd+b", "Bold", "In đậm"),
    k("cmd+i", "Italic", "In nghiêng"),
    k("cmd+u", "Underline", "Gạch chân"),
    k("cmd+l", "Align left", "Căn trái"),
    k("cmd+e", "Centre", "Căn giữa"),
    k("cmd+r", "Align right", "Căn phải"),
    k("cmd+j", "Justify", "Căn đều hai bên"),
    k("cmd+shift+period", "Increase the font size", "Tăng cỡ chữ"),
    k("cmd+shift+comma", "Decrease the font size", "Giảm cỡ chữ"),
    k("cmd+t", "Open the Font dialog", "Mở hộp thoại Phông chữ"),
    k("cmd+k", "Insert a hyperlink", "Chèn siêu liên kết"),
    k("cmd+shift+m", "Insert a comment", "Chèn nhận xét"),
    k("cmd+f", "Find", "Tìm trong bài thuyết trình"),
    k("cmd+shift+h", "Find and replace", "Tìm và thay thế"),
    k("cmd+alt+g", "Group the selected objects", "Nhóm các đối tượng đang chọn"),
    k("cmd+alt+shift+g", "Ungroup the selected objects", "Bỏ nhóm các đối tượng đang chọn"),
    k("cmd+shift+f", "Bring the selected object to the front", "Đưa đối tượng đang chọn lên trên cùng"),
    k("cmd+shift+b", "Send the selected object to the back", "Đưa đối tượng đang chọn xuống dưới cùng"),
    k("cmd+alt+shift+f", "Bring the selected object forward one step", "Đưa đối tượng đang chọn lên một lớp"),
    k("cmd+alt+shift+b", "Send the selected object backward one step", "Đưa đối tượng đang chọn xuống một lớp"),
    k("cmd+shift+c", "Copy the formatting", "Sao chép định dạng"),
    k("cmd+shift+v", "Paste the formatting", "Dán định dạng"),
    k("cmd+ctrl+v", "Open Paste Special", "Mở Paste Special"),
    k("cmd+alt+o", "Zoom to fit the slide in the window", "Thu phóng trang chiếu vừa cửa sổ"),
    ask("cmd+w", "Close the presentation (asks about unsaved changes)", "Đóng bản trình chiếu (có hỏi về thay đổi chưa lưu)"),
];

const MAC_OUTLOOK: &[Row] = &[
    k("cmd+n", "Create a new message (or a new item in the current view)", "Soạn thư mới (hoặc tạo mục mới trong chế độ xem hiện tại)"),
    ask("cmd+enter", "Send the message being written", "Gửi thư đang soạn"),
    k("cmd+r", "Reply to the selected message", "Trả lời thư đang chọn"),
    k("cmd+shift+r", "Reply to all recipients of the selected message", "Trả lời tất cả người nhận của thư đang chọn"),
    k("cmd+j", "Forward the selected message", "Chuyển tiếp thư đang chọn"),
    k("cmd+e", "Attach a file to the message", "Đính kèm tệp vào thư"),
    k("cmd+t", "Mark the selected message as read", "Đánh dấu thư đang chọn là đã đọc"),
    k("cmd+shift+t", "Mark the selected message as unread", "Đánh dấu thư đang chọn là chưa đọc"),
    k("cmd+1", "Go to Mail", "Chuyển đến Thư"),
    k("cmd+2", "Go to Calendar", "Chuyển đến Lịch"),
    k("cmd+3", "Go to People", "Chuyển đến Danh bạ"),
    ask("cmd+w", "Close the current window (asks about a message being written)", "Đóng cửa sổ hiện tại (có hỏi về thư đang soạn)"),
];

const MAC_VSCODE: &[Row] = &[
    k("cmd+shift+p", "Open the Command Palette", "Mở Command Palette"),
    k("cmd+p", "Quick Open: go to a file by name", "Quick Open: mở tệp theo tên"),
    k("cmd+shift+f", "Search across files", "Tìm trong tất cả tệp"),
    k("cmd+shift+h", "Replace across files", "Thay thế trong tất cả tệp"),
    k("cmd+b", "Show or hide the side bar", "Hiện hoặc ẩn thanh bên"),
    k("cmd+j", "Show or hide the panel", "Hiện hoặc ẩn bảng điều khiển dưới"),
    k("ctrl+`", "Show or hide the integrated terminal", "Hiện hoặc ẩn terminal tích hợp"),
    k("ctrl+shift+`", "Create a new terminal", "Tạo terminal mới"),
    k("cmd+shift+e", "Show the Explorer", "Hiện Explorer"),
    k("ctrl+shift+g", "Show Source Control", "Hiện Source Control"),
    k("cmd+shift+d", "Show Run and Debug", "Hiện Run and Debug"),
    k("cmd+shift+x", "Show Extensions", "Hiện Extensions"),
    k("cmd+shift+m", "Show the Problems panel", "Hiện bảng Problems"),
    k("cmd+n", "Create a new file", "Tạo tệp mới"),
    k("cmd+o", "Open a file or folder", "Mở tệp hoặc thư mục"),
    k("cmd+s", "Save the file", "Lưu tệp"),
    k("cmd+shift+s", "Save the file under a new name (Save As)", "Lưu tệp với tên mới (Save As)"),
    k("cmd+alt+s", "Save all files", "Lưu tất cả tệp"),
    ask("cmd+w", "Close the editor tab", "Đóng thẻ soạn thảo"),
    k("cmd+shift+t", "Reopen the last closed editor", "Mở lại thẻ soạn thảo vừa đóng"),
    k("cmd+shift+n", "Open a new window", "Mở cửa sổ mới"),
    k("ctrl+tab", "Switch to the next recently used editor", "Chuyển sang thẻ soạn thảo dùng gần đây kế tiếp"),
    k("cmd+\\", "Split the editor", "Chia đôi khung soạn thảo"),
    k("cmd+1", "Focus the first editor group", "Chuyển đến nhóm soạn thảo thứ nhất"),
    k("cmd+2", "Focus the second editor group", "Chuyển đến nhóm soạn thảo thứ hai"),
    k("ctrl+g", "Go to a line by number", "Đi đến dòng theo số"),
    k("cmd+shift+o", "Go to a symbol in the file", "Đi đến một ký hiệu trong tệp"),
    k("cmd+t", "Go to a symbol in the workspace", "Đi đến một ký hiệu trong workspace"),
    k("f12", "Go to definition", "Đi đến định nghĩa"),
    k("alt+f12", "Peek the definition", "Xem nhanh định nghĩa"),
    k("shift+f12", "Show references", "Hiện các tham chiếu"),
    k("f2", "Rename the symbol", "Đổi tên ký hiệu"),
    k("cmd+period", "Show Quick Fix actions", "Hiện các gợi ý sửa nhanh (Quick Fix)"),
    k("shift+alt+f", "Format the document", "Định dạng toàn bộ tệp"),
    k("cmd+/", "Comment or uncomment the line", "Bật hoặc tắt chú thích dòng"),
    k("shift+alt+a", "Comment or uncomment the selected block", "Bật hoặc tắt chú thích khối đang chọn"),
    k("alt+up", "Move the line up", "Chuyển dòng lên trên"),
    k("alt+down", "Move the line down", "Chuyển dòng xuống dưới"),
    k("shift+alt+up", "Copy the line up", "Sao chép dòng lên trên"),
    k("shift+alt+down", "Copy the line down", "Sao chép dòng xuống dưới"),
    ask("cmd+shift+k", "Delete the line", "Xóa dòng"),
    k("cmd+enter", "Insert a line below", "Chèn dòng bên dưới"),
    k("cmd+shift+enter", "Insert a line above", "Chèn dòng bên trên"),
    k("cmd+d", "Add the next match of the selection to the selection", "Thêm kết quả khớp kế tiếp vào vùng chọn"),
    k("cmd+shift+l", "Select all matches of the selection", "Chọn mọi kết quả khớp với vùng chọn"),
    k("cmd+alt+up", "Add a cursor above", "Thêm con trỏ phía trên"),
    k("cmd+alt+down", "Add a cursor below", "Thêm con trỏ phía dưới"),
    k("cmd+l", "Select the current line", "Chọn dòng hiện tại"),
    k("cmd+f", "Find in the file", "Tìm trong tệp"),
    k("cmd+alt+f", "Replace in the file", "Thay thế trong tệp"),
    k("cmd+]", "Indent the line", "Thụt dòng vào"),
    k("cmd+[", "Outdent the line", "Lùi dòng ra"),
    k("cmd+alt+[", "Fold the region", "Thu gọn vùng mã"),
    k("cmd+alt+]", "Unfold the region", "Mở rộng vùng mã"),
    k("alt+z", "Turn word wrap on or off", "Bật hoặc tắt ngắt dòng tự động"),
    k("ctrl+minus", "Go back to the previous location", "Quay lại vị trí trước"),
    k("ctrl+shift+minus", "Go forward to the next location", "Tiến tới vị trí sau"),
    ask("f5", "Start or continue debugging", "Bắt đầu hoặc tiếp tục gỡ lỗi"),
    ask("ctrl+f5", "Run without debugging", "Chạy không gỡ lỗi"),
    ask("shift+f5", "Stop debugging", "Dừng gỡ lỗi"),
    k("f9", "Toggle a breakpoint", "Bật hoặc tắt điểm dừng"),
    k("f10", "Step over", "Chạy qua từng bước (Step Over)"),
    k("cmd+shift+v", "Open the Markdown preview", "Mở bản xem trước Markdown"),
    k("cmd+=", "Zoom in", "Phóng to giao diện"),
    k("cmd+minus", "Zoom out", "Thu nhỏ giao diện"),
];

const MAC_XCODE: &[Row] = &[
    ask("cmd+b", "Build", "Biên dịch (Build)"),
    ask("cmd+r", "Build and run", "Biên dịch và chạy (Run)"),
    ask("cmd+period", "Stop the running app or build", "Dừng ứng dụng đang chạy hoặc quá trình biên dịch"),
    ask("cmd+u", "Run the tests", "Chạy các bài kiểm thử (Test)"),
    ask("cmd+shift+k", "Clean the build folder", "Dọn thư mục biên dịch (Clean Build Folder)"),
    k("cmd+shift+o", "Open Quickly: go to a file or symbol by name", "Open Quickly: mở tệp hoặc ký hiệu theo tên"),
    k("cmd+shift+f", "Find in the project", "Tìm trong dự án"),
    k("cmd+0", "Show or hide the navigator", "Hiện hoặc ẩn khung điều hướng"),
    k("cmd+alt+0", "Show or hide the inspectors", "Hiện hoặc ẩn khung kiểm tra"),
    k("cmd+shift+y", "Show or hide the debug area", "Hiện hoặc ẩn vùng gỡ lỗi"),
    k("cmd+1", "Show the Project navigator", "Hiện Project navigator"),
    k("cmd+shift+j", "Reveal the current file in the Project navigator", "Hiện tệp hiện tại trong Project navigator"),
    k("cmd+/", "Comment or uncomment the selection", "Bật hoặc tắt chú thích vùng chọn"),
    k("ctrl+i", "Re-indent the selection", "Thụt lề lại vùng chọn"),
    k("cmd+ctrl+left", "Go back", "Quay lại"),
    k("cmd+ctrl+right", "Go forward", "Tiến tới"),
    k("cmd+ctrl+e", "Edit all occurrences in scope", "Sửa mọi chỗ xuất hiện trong phạm vi"),
    k("cmd+alt+[", "Move the line up", "Chuyển dòng lên trên"),
    k("cmd+alt+]", "Move the line down", "Chuyển dòng xuống dưới"),
    ask("cmd+w", "Close the current editor tab or window", "Đóng thẻ soạn thảo hoặc cửa sổ hiện tại"),
];

const MAC_SLACK: &[Row] = &[
    k("cmd+k", "Jump to a conversation or start a search", "Chuyển nhanh đến một cuộc trò chuyện hoặc bắt đầu tìm kiếm"),
    k("cmd+n", "Compose a new message", "Soạn tin nhắn mới"),
    k("cmd+g", "Start a search", "Bắt đầu tìm kiếm"),
    k("cmd+f", "Search in the current conversation", "Tìm trong cuộc trò chuyện hiện tại"),
    k("cmd+shift+a", "Open the All unreads view", "Mở mục All unreads (tất cả tin chưa đọc)"),
    k("cmd+shift+t", "Open the Threads view", "Mở mục Threads"),
    k("cmd+shift+m", "Open the Activity view", "Mở mục Activity"),
    k("cmd+shift+k", "Browse direct messages", "Duyệt các tin nhắn trực tiếp"),
    k("cmd+shift+l", "Browse channels", "Duyệt các kênh"),
    k("ctrl+1", "Open the Home view", "Mở mục Home"),
    k("alt+down", "Go to the next channel or DM in the sidebar", "Đến kênh hoặc tin nhắn trực tiếp kế tiếp trong thanh bên"),
    k("alt+up", "Go to the previous channel or DM in the sidebar", "Về kênh hoặc tin nhắn trực tiếp trước trong thanh bên"),
    k("alt+shift+down", "Go to the next unread channel or DM", "Đến kênh hoặc tin nhắn trực tiếp chưa đọc kế tiếp"),
    k("alt+shift+up", "Go to the previous unread channel or DM", "Về kênh hoặc tin nhắn trực tiếp chưa đọc trước"),
    k("cmd+[", "Go back in history", "Quay lại trong lịch sử"),
    k("cmd+]", "Go forward in history", "Tiến tới trong lịch sử"),
    k("cmd+j", "Jump to the most recent unread message", "Nhảy đến tin nhắn chưa đọc gần nhất"),
    k("cmd+shift+i", "Open the conversation details", "Mở chi tiết cuộc trò chuyện"),
    k("cmd+period", "Show or hide the right sidebar", "Hiện hoặc ẩn thanh bên phải"),
    k("cmd+shift+y", "Set your status", "Đặt trạng thái của bạn"),
    k("cmd+o", "Upload a file", "Tải tệp lên"),
    k("cmd+shift+e", "Open the People view", "Mở mục People"),
    k("cmd+shift+s", "Open or close the workspace switcher", "Mở hoặc đóng trình chuyển workspace"),
    ask("cmd+shift+h", "Start, join, leave or end a huddle (a live audio call)", "Bắt đầu, tham gia, rời hoặc kết thúc huddle (cuộc gọi thoại trực tiếp)"),
    ask("cmd+shift+space", "Mute or unmute yourself in a huddle", "Bật hoặc tắt micrô trong huddle"),
    k("shift+enter", "Start a new line without sending", "Xuống dòng mà không gửi"),
    k("cmd+b", "Bold the selected text", "In đậm văn bản đang chọn"),
    k("cmd+i", "Italicise the selected text", "In nghiêng văn bản đang chọn"),
    k("cmd+shift+x", "Strike through the selected text", "Gạch ngang văn bản đang chọn"),
    k("cmd+shift+c", "Format the selected text as code", "Định dạng văn bản đang chọn thành mã"),
    k("cmd+shift+u", "Turn the selected text into a link", "Biến văn bản đang chọn thành liên kết"),
    k("cmd+shift+7", "Format as a numbered list", "Định dạng thành danh sách đánh số"),
    k("cmd+shift+8", "Format as a bulleted list", "Định dạng thành danh sách dấu đầu dòng"),
    k("cmd+shift+9", "Format as a quote", "Định dạng thành trích dẫn"),
];

const MAC_ZOOM: &[Row] = &[
    ask("cmd+shift+a", "Mute or unmute your microphone", "Bật hoặc tắt micrô của bạn"),
    ask("cmd+shift+v", "Start or stop your video", "Bật hoặc tắt camera của bạn"),
    ask("cmd+shift+s", "Start or stop sharing your screen", "Bắt đầu hoặc dừng chia sẻ màn hình"),
    ask("cmd+shift+t", "Pause or resume screen sharing", "Tạm dừng hoặc tiếp tục chia sẻ màn hình"),
    k("cmd+shift+h", "Show or hide the meeting chat", "Hiện hoặc ẩn khung trò chuyện của cuộc họp"),
    k("cmd+u", "Show or hide the participants panel", "Hiện hoặc ẩn danh sách người tham gia"),
    ask("alt+y", "Raise or lower your hand", "Giơ tay hoặc hạ tay"),
    k("cmd+shift+y", "Open the reactions panel", "Mở bảng biểu cảm"),
    k("cmd+i", "Open the invite window", "Mở cửa sổ mời tham gia"),
    k("cmd+shift+i", "Copy the invite link", "Sao chép liên kết mời"),
    k("cmd+shift+w", "Switch between speaker view and gallery view", "Chuyển giữa chế độ xem người nói và chế độ xem lưới"),
    k("cmd+shift+f", "Enter or leave full screen", "Bật hoặc tắt chế độ toàn màn hình"),
    k("cmd+shift+m", "Switch to the minimal window", "Chuyển sang cửa sổ thu gọn"),
    k("cmd+shift+n", "Switch camera", "Đổi camera"),
    ask("cmd+shift+r", "Start or stop recording the meeting to this computer", "Bắt đầu hoặc dừng ghi cuộc họp vào máy tính này"),
    ask("cmd+shift+c", "Start or stop recording the meeting to the cloud", "Bắt đầu hoặc dừng ghi cuộc họp lên đám mây"),
    ask("cmd+shift+p", "Pause or resume the recording", "Tạm dừng hoặc tiếp tục ghi"),
    ask("cmd+ctrl+m", "Mute everyone except the host (host only)", "Tắt micrô của mọi người trừ người chủ trì (chỉ người chủ trì)"),
    ask("cmd+w", "Close the current window (in a meeting: asks to end or leave it)", "Đóng cửa sổ hiện tại (trong cuộc họp: hỏi kết thúc hoặc rời cuộc họp)"),
    ask("cmd+j", "Join a meeting", "Tham gia một cuộc họp"),
    ask("cmd+ctrl+v", "Start a new meeting now", "Bắt đầu ngay một cuộc họp mới"),
    k("cmd+d", "Schedule a meeting", "Lên lịch một cuộc họp"),
    k("cmd+e", "Search in Zoom", "Tìm kiếm trong Zoom"),
    k("cmd+t", "Take a screenshot in chat", "Chụp màn hình trong khung trò chuyện"),
];

const MAC_TEAMS: &[Row] = &[
    k("cmd+e", "Go to the search box", "Chuyển đến ô tìm kiếm"),
    k("cmd+n", "Start a new chat", "Bắt đầu cuộc trò chuyện mới"),
    k("cmd+g", "Go to a specific chat or channel", "Đi đến một cuộc trò chuyện hoặc kênh cụ thể"),
    k("cmd+1", "Open the first app on the app bar (cmd+2 to cmd+9 for the next ones)", "Mở ứng dụng đầu tiên trên thanh ứng dụng (cmd+2 đến cmd+9 cho các ứng dụng sau)"),
    ask("cmd+shift+m", "Mute or unmute your microphone", "Bật hoặc tắt micrô của bạn"),
    ask("cmd+shift+o", "Turn your camera on or off", "Bật hoặc tắt camera của bạn"),
    ask("cmd+shift+e", "Open or close the share content tray", "Mở hoặc đóng khay chia sẻ nội dung"),
    ask("cmd+shift+k", "Raise or lower your hand", "Giơ tay hoặc hạ tay"),
    ask("cmd+shift+h", "End the call or leave the meeting", "Kết thúc cuộc gọi hoặc rời cuộc họp"),
    ask("cmd+shift+v", "Accept an incoming video call", "Nhận cuộc gọi video đến"),
    ask("cmd+shift+d", "Decline an incoming call", "Từ chối cuộc gọi đến"),
    ask("cmd+shift+y", "Admit people waiting in the lobby", "Cho người đang chờ ở sảnh vào cuộc họp"),
    k("cmd+f", "Search the current chat or channel", "Tìm trong cuộc trò chuyện hoặc kênh hiện tại"),
    k("cmd+j", "Jump to the last read or newest message", "Nhảy đến tin nhắn đã đọc cuối cùng hoặc mới nhất"),
    k("cmd+r", "Go to the compose box", "Chuyển đến ô soạn tin nhắn"),
    k("cmd+[", "Go back", "Quay lại"),
    k("cmd+]", "Go forward", "Tiến tới"),
    k("cmd+shift+f", "Open the filter", "Mở bộ lọc"),
    k("cmd+period", "Show the keyboard shortcuts", "Hiện danh sách phím tắt"),
    k("cmd+=", "Zoom in", "Phóng to giao diện"),
    k("cmd+minus", "Zoom out", "Thu nhỏ giao diện"),
];

const MAC_SPOTIFY: &[Row] = &[
    k("space", "Play or pause", "Phát hoặc tạm dừng"),
    k("cmd+k", "Open search", "Mở tìm kiếm"),
    k("cmd+f", "Filter the current list", "Lọc danh sách hiện tại"),
    k("alt+shift+b", "Like or unlike the current song", "Thích hoặc bỏ thích bài hát đang phát"),
    k("alt+shift+h", "Go to Home", "Đi đến Trang chủ"),
    k("alt+shift+j", "Go to what is playing now", "Đi đến bài đang phát"),
    k("alt+shift+s", "Go to Liked Songs", "Đi đến Bài hát đã thích"),
    k("alt+shift+q", "Go to the queue", "Đi đến danh sách chờ phát"),
    k("alt+shift+0", "Go to Your Library", "Đi đến Thư viện"),
    k("alt+shift+1", "Go to your playlists", "Đi đến các playlist của bạn"),
];

const MAC_NOTION: &[Row] = &[
    k("cmd+p", "Open search, or jump to a recently viewed page", "Mở tìm kiếm hoặc chuyển đến trang xem gần đây"),
    k("cmd+n", "Create a new page", "Tạo trang mới"),
    k("cmd+shift+n", "Open a new Notion window", "Mở cửa sổ Notion mới"),
    k("cmd+t", "Open a new tab", "Mở thẻ mới"),
    k("cmd+[", "Go back a page", "Quay lại trang trước"),
    k("cmd+]", "Go forward a page", "Tiến tới trang sau"),
    k("cmd+shift+u", "Go up one level in the page hierarchy", "Lên một cấp trong cây trang"),
    k("cmd+l", "Copy the link to the current page", "Sao chép liên kết đến trang hiện tại"),
    k("cmd+f", "Search inside the page", "Tìm trong trang"),
    k("cmd+shift+l", "Switch between dark and light mode", "Chuyển giữa giao diện tối và sáng"),
    k("cmd+shift+m", "Add a comment", "Thêm bình luận"),
    k("cmd+b", "Bold", "In đậm"),
    k("cmd+i", "Italic", "In nghiêng"),
    k("cmd+u", "Underline", "Gạch chân"),
    k("cmd+shift+s", "Strikethrough", "Gạch ngang chữ"),
    k("cmd+k", "Add a link", "Thêm liên kết"),
    k("cmd+e", "Format as inline code", "Định dạng thành mã trong dòng"),
    k("cmd+alt+0", "Turn the block into plain text", "Chuyển khối thành văn bản thường"),
    k("cmd+alt+1", "Turn the block into a heading 1", "Chuyển khối thành tiêu đề cấp 1"),
    k("cmd+alt+2", "Turn the block into a heading 2", "Chuyển khối thành tiêu đề cấp 2"),
    k("cmd+alt+3", "Turn the block into a heading 3", "Chuyển khối thành tiêu đề cấp 3"),
    k("cmd+alt+4", "Turn the block into a to-do checkbox", "Chuyển khối thành ô việc cần làm"),
    k("cmd+alt+5", "Turn the block into a bulleted list", "Chuyển khối thành danh sách dấu đầu dòng"),
    k("cmd+alt+6", "Turn the block into a numbered list", "Chuyển khối thành danh sách đánh số"),
    k("cmd+alt+7", "Turn the block into a toggle list", "Chuyển khối thành danh sách thu gọn được"),
    k("cmd+alt+8", "Turn the block into a code block", "Chuyển khối thành khối mã"),
    k("cmd+d", "Duplicate the selected blocks", "Nhân bản các khối đang chọn"),
    k("cmd+/", "Open the menu to edit or change the selected blocks", "Mở menu sửa hoặc đổi loại các khối đang chọn"),
    k("cmd+shift+up", "Move the selected block up", "Chuyển khối đang chọn lên trên"),
    k("cmd+shift+down", "Move the selected block down", "Chuyển khối đang chọn xuống dưới"),
    k("cmd+alt+t", "Expand or close all toggles", "Mở hoặc đóng tất cả mục thu gọn"),
];

/// Figma, as a desktop app or in a browser tab. `mac` and `windows` differ
/// only in the modifier.
const MAC_FIGMA: &[Row] = &[
    k("cmd+/", "Open the actions menu to search for any command", "Mở menu thao tác để tìm bất kỳ lệnh nào"),
    k("v", "Figma tool: Move", "Công cụ Figma: Di chuyển (Move)"),
    k("f", "Figma tool: Frame", "Công cụ Figma: Khung (Frame)"),
    k("r", "Figma tool: Rectangle", "Công cụ Figma: Hình chữ nhật (Rectangle)"),
    k("o", "Figma tool: Ellipse", "Công cụ Figma: Hình elip (Ellipse)"),
    k("l", "Figma tool: Line", "Công cụ Figma: Đường thẳng (Line)"),
    k("p", "Figma tool: Pen", "Công cụ Figma: Bút vẽ (Pen)"),
    k("t", "Figma tool: Text", "Công cụ Figma: Văn bản (Text)"),
    k("h", "Figma tool: Hand, to pan the canvas", "Công cụ Figma: Bàn tay (Hand), để kéo khung vẽ"),
    k("c", "Figma tool: Comment", "Công cụ Figma: Bình luận (Comment)"),
    k("shift+1", "Zoom to fit everything on the canvas", "Thu phóng để thấy toàn bộ khung vẽ"),
    k("shift+2", "Zoom to the selection", "Thu phóng vào vùng chọn"),
    k("cmd+g", "Group the selection", "Nhóm vùng chọn"),
    k("cmd+shift+g", "Ungroup the selection", "Bỏ nhóm vùng chọn"),
    k("cmd+alt+g", "Wrap the selection in a frame", "Đặt vùng chọn vào một khung (frame)"),
    k("shift+a", "Add auto layout to the selection", "Thêm auto layout cho vùng chọn"),
    k("cmd+d", "Duplicate the selection", "Nhân bản vùng chọn"),
    k("cmd+\\", "Show or hide the interface", "Hiện hoặc ẩn giao diện"),
];

const MAC_APPS: &[App] = &[
    App { names: &["Finder"], lists: &[MAC_FINDER] },
    App { names: &["Safari"], lists: &[MAC_SAFARI, MAC_BROWSER] },
    App { names: &["Google Chrome"], lists: &[MAC_CHROME, MAC_BROWSER] },
    App { names: &["Microsoft Edge"], lists: &[MAC_EDGE, MAC_BROWSER] },
    App { names: &["Firefox"], lists: &[MAC_FIREFOX, MAC_BROWSER] },
    App { names: &["Arc"], lists: &[MAC_ARC] },
    App { names: &["Mail"], lists: &[MAC_MAIL] },
    App { names: &["Notes"], lists: &[MAC_NOTES] },
    App { names: &["Messages"], lists: &[MAC_MESSAGES] },
    App { names: &["Calendar"], lists: &[MAC_CALENDAR] },
    App { names: &["Preview"], lists: &[MAC_PREVIEW] },
    App { names: &["TextEdit"], lists: &[MAC_TEXTEDIT] },
    App { names: &["Terminal"], lists: &[MAC_TERMINAL] },
    App { names: &["System Settings"], lists: &[MAC_SYSTEM_SETTINGS] },
    App { names: &["Pages"], lists: &[MAC_PAGES, MAC_IWORK] },
    App { names: &["Numbers"], lists: &[MAC_NUMBERS, MAC_IWORK] },
    App { names: &["Keynote"], lists: &[MAC_KEYNOTE, MAC_IWORK] },
    App { names: &["Microsoft Word"], lists: &[MAC_WORD] },
    App { names: &["Microsoft Excel"], lists: &[MAC_EXCEL] },
    App { names: &["Microsoft PowerPoint"], lists: &[MAC_POWERPOINT] },
    App { names: &["Microsoft Outlook"], lists: &[MAC_OUTLOOK] },
    App { names: &["Visual Studio Code"], lists: &[MAC_VSCODE] },
    App { names: &["Xcode"], lists: &[MAC_XCODE] },
    App { names: &["Slack"], lists: &[MAC_SLACK] },
    App { names: &["zoom.us", "Zoom", "Zoom Workplace"], lists: &[MAC_ZOOM] },
    App { names: &["Microsoft Teams"], lists: &[MAC_TEAMS] },
    App { names: &["Spotify"], lists: &[MAC_SPOTIFY] },
    App { names: &["Notion"], lists: &[MAC_NOTION] },
    App { names: &["Figma"], lists: &[MAC_FIGMA] },
];

// ================================================================ Windows

/// What Chrome, Edge and Firefox agree on.
const WIN_BROWSER: &[Row] = &[
    k("ctrl+t", "Open a new tab", "Mở thẻ mới"),
    k("ctrl+w", "Close the current tab", "Đóng thẻ hiện tại"),
    k("ctrl+shift+t", "Reopen the last closed tab", "Mở lại thẻ vừa đóng"),
    k("ctrl+l", "Jump to the address bar", "Chuyển đến thanh địa chỉ"),
    k("ctrl+r", "Reload the page", "Tải lại trang"),
    k("ctrl+shift+r", "Reload the page, ignoring cached content", "Tải lại trang, bỏ qua bộ nhớ đệm"),
    k("alt+left", "Go back one page", "Quay lại trang trước"),
    k("alt+right", "Go forward one page", "Tiến tới trang sau"),
    k("ctrl+tab", "Switch to the next tab", "Chuyển sang thẻ kế tiếp"),
    k("ctrl+shift+tab", "Switch to the previous tab", "Chuyển về thẻ trước"),
    k("ctrl+1", "Switch to the first tab (ctrl+2 to ctrl+8 for the next ones)", "Chuyển sang thẻ đầu tiên (ctrl+2 đến ctrl+8 cho các thẻ sau)"),
    k("ctrl+9", "Switch to the last tab", "Chuyển sang thẻ cuối cùng"),
    k("ctrl+n", "Open a new window", "Mở cửa sổ mới"),
    ask("ctrl+shift+w", "Close the current window with all its tabs", "Đóng cửa sổ hiện tại cùng mọi thẻ trong đó"),
    k("ctrl+f", "Find on the page", "Tìm trong trang"),
    k("ctrl+g", "Find the next match", "Tìm kết quả kế tiếp"),
    k("ctrl+shift+g", "Find the previous match", "Tìm kết quả trước đó"),
    k("ctrl+plus", "Zoom in on the page", "Phóng to trang"),
    k("ctrl+minus", "Zoom out on the page", "Thu nhỏ trang"),
    k("ctrl+0", "Reset the page zoom", "Đặt lại mức thu phóng của trang"),
    k("ctrl+d", "Bookmark the current page", "Đánh dấu trang hiện tại"),
    k("ctrl+h", "Open History", "Mở Lịch sử"),
    k("ctrl+j", "Open Downloads", "Mở Tệp đã tải xuống"),
    k("ctrl+shift+b", "Show or hide the bookmarks bar", "Hiện hoặc ẩn thanh dấu trang"),
    ask("ctrl+shift+delete", "Open the options for deleting browsing data", "Mở tùy chọn xóa dữ liệu duyệt web"),
    k("ctrl+p", "Print the page", "In trang"),
    k("ctrl+s", "Save the page", "Lưu trang"),
    k("ctrl+o", "Open a file from this computer in the browser", "Mở một tệp trên máy tính này trong trình duyệt"),
    k("ctrl+u", "View the page source", "Xem mã nguồn trang"),
    k("f12", "Open the developer tools", "Mở công cụ dành cho nhà phát triển"),
    k("f11", "Enter or leave full screen", "Bật hoặc tắt chế độ toàn màn hình"),
    k("alt+home", "Open the home page in the current tab", "Mở trang chủ trong thẻ hiện tại"),
    k("space", "Scroll down one screen", "Cuộn xuống một màn hình"),
    k("shift+space", "Scroll up one screen", "Cuộn lên một màn hình"),
    k("home", "Go to the top of the page", "Lên đầu trang"),
    k("end", "Go to the bottom of the page", "Xuống cuối trang"),
];

const WIN_CHROME: &[Row] = &[
    k("ctrl+shift+n", "Open a new Incognito window", "Mở cửa sổ ẩn danh mới"),
    k("ctrl+shift+o", "Open the Bookmark Manager", "Mở trình quản lý dấu trang"),
    k("ctrl+shift+d", "Save all open tabs as bookmarks in a new folder", "Lưu mọi thẻ đang mở thành dấu trang trong thư mục mới"),
    k("ctrl+e", "Search the web from the address bar", "Tìm kiếm trên web từ thanh địa chỉ"),
    k("ctrl+shift+j", "Open Developer Tools", "Mở Công cụ cho nhà phát triển"),
    k("shift+escape", "Open Chrome's own Task Manager", "Mở Trình quản lý tác vụ của Chrome"),
    k("ctrl+shift+m", "Switch to another Chrome profile or browse as a guest", "Chuyển sang hồ sơ Chrome khác hoặc duyệt với tư cách khách"),
];

const WIN_EDGE: &[Row] = &[
    k("ctrl+shift+n", "Open a new InPrivate window", "Mở cửa sổ InPrivate mới"),
    k("ctrl+shift+o", "Open Favourites", "Mở mục yêu thích"),
    k("ctrl+shift+k", "Duplicate the current tab", "Nhân bản thẻ hiện tại"),
    k("ctrl+m", "Mute or unmute the current tab", "Tắt hoặc bật tiếng thẻ hiện tại"),
    k("ctrl+e", "Search the web from the address bar", "Tìm kiếm trên web từ thanh địa chỉ"),
    k("ctrl+shift+u", "Start or stop Read Aloud", "Bật hoặc tắt Đọc to"),
    k("f9", "Enter or leave Immersive Reader", "Bật hoặc tắt Trình đọc chân thực"),
    k("ctrl+shift+e", "Open search in the sidebar", "Mở tìm kiếm trong thanh bên"),
    k("ctrl+shift+y", "Open Collections", "Mở Bộ sưu tập"),
    k("ctrl+shift+i", "Open Developer Tools", "Mở Công cụ cho nhà phát triển"),
    k("ctrl+shift+m", "Sign in as another user or browse as a guest", "Đăng nhập bằng người dùng khác hoặc duyệt với tư cách khách"),
];

const WIN_FIREFOX: &[Row] = &[
    k("ctrl+shift+p", "Open a new private window", "Mở cửa sổ riêng tư mới"),
    k("ctrl+shift+n", "Reopen the last closed window", "Mở lại cửa sổ vừa đóng"),
    k("ctrl+k", "Jump to the search bar", "Chuyển đến thanh tìm kiếm"),
    k("ctrl+b", "Show or hide the bookmarks sidebar", "Hiện hoặc ẩn thanh bên dấu trang"),
    k("ctrl+shift+o", "Show all bookmarks in the Library window", "Hiện tất cả dấu trang trong cửa sổ Thư viện"),
    k("ctrl+shift+h", "Show all history in the Library window", "Hiện toàn bộ lịch sử trong cửa sổ Thư viện"),
    k("ctrl+shift+a", "Open Add-ons and themes", "Mở Tiện ích và chủ đề"),
    k("ctrl+shift+i", "Open the developer tools", "Mở công cụ dành cho nhà phát triển"),
    k("ctrl+shift+k", "Open the web console", "Mở bảng điều khiển web"),
    k("ctrl+alt+r", "Turn Reader View on or off", "Bật hoặc tắt Chế độ đọc"),
    k("ctrl+shift+s", "Take a screenshot of the page", "Chụp ảnh trang"),
];

const WIN_EXPLORER: &[Row] = &[
    k("alt+d", "Select the address bar", "Chọn thanh địa chỉ"),
    k("ctrl+e", "Select the search box", "Chọn ô tìm kiếm"),
    k("ctrl+n", "Open a new window", "Mở cửa sổ mới"),
    k("ctrl+t", "Open a new tab (Windows 11)", "Mở thẻ mới (Windows 11)"),
    k("ctrl+w", "Close the current tab, or the window if it is the only tab", "Đóng thẻ hiện tại, hoặc đóng cửa sổ nếu chỉ còn một thẻ"),
    k("ctrl+tab", "Switch to the next tab", "Chuyển sang thẻ kế tiếp"),
    k("ctrl+shift+n", "Create a new folder", "Tạo thư mục mới"),
    k("f2", "Rename the selected item", "Đổi tên mục đang chọn"),
    k("alt+enter", "Show the properties of the selected item", "Hiện thuộc tính của mục đang chọn"),
    k("alt+left", "Go back to the previous folder", "Quay lại thư mục trước"),
    k("alt+right", "Go forward to the next folder", "Tiến tới thư mục sau"),
    k("alt+up", "Go up one level to the parent folder", "Lên một cấp, đến thư mục cha"),
    k("f5", "Refresh the window", "Làm mới cửa sổ"),
    k("alt+p", "Show or hide the preview pane", "Hiện hoặc ẩn khung xem trước"),
    k("ctrl+shift+2", "View as large icons", "Xem dạng biểu tượng lớn"),
    k("ctrl+shift+6", "View as details", "Xem dạng chi tiết"),
    k("ctrl+shift+e", "Expand the folders in the navigation pane", "Mở rộng các thư mục trong khung điều hướng"),
    k("f11", "Enter or leave full screen", "Bật hoặc tắt chế độ toàn màn hình"),
    ask("shift+delete", "Delete the selected item permanently, skipping the Recycle Bin", "Xóa vĩnh viễn mục đang chọn, không qua Recycle Bin (Thùng rác)"),
];

const WIN_NOTEPAD: &[Row] = &[
    k("ctrl+n", "Open a new tab (a new file in older versions)", "Mở thẻ mới (tệp mới ở các phiên bản cũ)"),
    k("ctrl+shift+n", "Open a new window", "Mở cửa sổ mới"),
    k("ctrl+o", "Open a file", "Mở tệp"),
    k("ctrl+s", "Save the file", "Lưu tệp"),
    k("ctrl+shift+s", "Save the file under a new name (Save as)", "Lưu tệp với tên mới (Save as)"),
    ask("ctrl+w", "Close the current tab", "Đóng thẻ hiện tại"),
    k("ctrl+f", "Find", "Tìm trong văn bản"),
    k("f3", "Find the next match", "Tìm kết quả kế tiếp"),
    k("ctrl+h", "Find and replace", "Tìm và thay thế"),
    k("ctrl+g", "Go to a line by number", "Đi đến dòng theo số"),
    k("f5", "Insert the current time and date", "Chèn giờ và ngày hiện tại"),
    k("ctrl+plus", "Zoom in", "Phóng to chữ"),
    k("ctrl+minus", "Zoom out", "Thu nhỏ chữ"),
    k("ctrl+0", "Reset the zoom", "Đặt lại mức thu phóng"),
    k("ctrl+p", "Print", "In văn bản"),
];

const WIN_TERMINAL: &[Row] = &[
    k("ctrl+shift+t", "Open a new tab", "Mở thẻ mới"),
    k("ctrl+shift+1", "Open a new tab with the first profile (ctrl+shift+2 to 9 for the next ones)", "Mở thẻ mới với hồ sơ đầu tiên (ctrl+shift+2 đến 9 cho các hồ sơ sau)"),
    k("ctrl+shift+d", "Duplicate the current tab", "Nhân bản thẻ hiện tại"),
    ask("ctrl+shift+w", "Close the current pane or tab (ends what is running in it)", "Đóng khung hoặc thẻ hiện tại (kết thúc chương trình đang chạy trong đó)"),
    k("ctrl+tab", "Switch to the next tab", "Chuyển sang thẻ kế tiếp"),
    k("ctrl+shift+tab", "Switch to the previous tab", "Chuyển về thẻ trước"),
    k("ctrl+alt+1", "Switch to the first tab (ctrl+alt+2 to 8 for the next ones)", "Chuyển sang thẻ đầu tiên (ctrl+alt+2 đến 8 cho các thẻ sau)"),
    k("ctrl+shift+n", "Open a new window", "Mở cửa sổ mới"),
    k("ctrl+shift+space", "Open the new tab drop-down menu", "Mở menu thả xuống của nút thẻ mới"),
    k("ctrl+shift+p", "Open the command palette", "Mở bảng lệnh (command palette)"),
    k("ctrl+comma", "Open Settings", "Mở Cài đặt"),
    k("ctrl+shift+f", "Find", "Tìm trong cửa sổ"),
    k("ctrl+shift+c", "Copy the selected text", "Sao chép văn bản đang chọn"),
    k("ctrl+shift+v", "Paste", "Dán từ bộ nhớ tạm"),
    ask("ctrl+c", "Copy the selection; with nothing selected, interrupt the running command", "Sao chép vùng chọn; nếu không chọn gì thì ngắt lệnh đang chạy"),
    k("ctrl+shift+a", "Select all the text", "Chọn toàn bộ văn bản"),
    k("ctrl+shift+m", "Turn mark mode on or off", "Bật hoặc tắt chế độ đánh dấu"),
    k("alt+shift+d", "Split the pane, duplicating the current one", "Chia khung, nhân bản khung hiện tại"),
    k("alt+shift+minus", "Split the pane downwards", "Chia khung xuống phía dưới"),
    k("alt+shift+plus", "Split the pane to the right", "Chia khung sang bên phải"),
    k("alt+left", "Move focus to the pane on the left", "Chuyển sang khung bên trái"),
    k("alt+right", "Move focus to the pane on the right", "Chuyển sang khung bên phải"),
    k("alt+up", "Move focus to the pane above", "Chuyển sang khung phía trên"),
    k("alt+down", "Move focus to the pane below", "Chuyển sang khung phía dưới"),
    k("f11", "Enter or leave full screen", "Bật hoặc tắt chế độ toàn màn hình"),
    k("ctrl+plus", "Make the font bigger", "Tăng cỡ chữ"),
    k("ctrl+minus", "Make the font smaller", "Giảm cỡ chữ"),
    k("ctrl+0", "Reset the font size", "Đặt lại cỡ chữ"),
    k("ctrl+shift+up", "Scroll up one line", "Cuộn lên một dòng"),
    k("ctrl+shift+down", "Scroll down one line", "Cuộn xuống một dòng"),
    k("ctrl+shift+pageup", "Scroll up one page", "Cuộn lên một trang"),
    k("ctrl+shift+pagedown", "Scroll down one page", "Cuộn xuống một trang"),
    k("ctrl+shift+home", "Scroll to the top", "Cuộn lên đầu"),
    k("ctrl+shift+end", "Scroll to the bottom", "Cuộn xuống cuối"),
];

const WIN_WORD: &[Row] = &[
    k("ctrl+n", "Create a new document", "Tạo tài liệu mới"),
    k("ctrl+o", "Open a document", "Mở tài liệu"),
    k("ctrl+s", "Save the document", "Lưu tài liệu"),
    k("f12", "Save the document under a new name (Save As)", "Lưu tài liệu với tên mới (Save As)"),
    ask("ctrl+w", "Close the document", "Đóng tài liệu"),
    k("ctrl+p", "Print", "In tài liệu"),
    k("ctrl+f", "Find (opens the Navigation pane)", "Tìm trong tài liệu (mở khung Navigation)"),
    k("ctrl+h", "Find and replace", "Tìm và thay thế"),
    k("ctrl+g", "Go to a page, section or line", "Đi đến trang, phần hoặc dòng"),
    k("alt+q", "Search for a command (Tell me)", "Tìm một lệnh (Tell me)"),
    k("ctrl+b", "Bold", "In đậm"),
    k("ctrl+i", "Italic", "In nghiêng"),
    k("ctrl+u", "Underline", "Gạch chân"),
    k("ctrl+shift+period", "Increase the font size", "Tăng cỡ chữ"),
    k("ctrl+shift+comma", "Decrease the font size", "Giảm cỡ chữ"),
    k("ctrl+]", "Increase the font size by 1 point", "Tăng cỡ chữ thêm 1 point"),
    k("ctrl+[", "Decrease the font size by 1 point", "Giảm cỡ chữ đi 1 point"),
    k("ctrl+d", "Open the Font dialog", "Mở hộp thoại Font"),
    k("shift+f3", "Change the case of the selected text", "Đổi kiểu chữ hoa, chữ thường của văn bản đang chọn"),
    k("ctrl+space", "Remove manual character formatting", "Xóa định dạng ký tự thủ công"),
    k("ctrl+l", "Align left", "Căn trái"),
    k("ctrl+e", "Centre", "Căn giữa"),
    k("ctrl+r", "Align right", "Căn phải"),
    k("ctrl+j", "Justify", "Căn đều hai bên"),
    k("ctrl+1", "Single line spacing", "Giãn dòng đơn"),
    k("ctrl+2", "Double line spacing", "Giãn dòng đôi"),
    k("ctrl+5", "1.5 line spacing", "Giãn dòng 1,5"),
    k("ctrl+m", "Increase the paragraph indent", "Tăng thụt lề đoạn văn"),
    k("ctrl+shift+m", "Decrease the paragraph indent", "Giảm thụt lề đoạn văn"),
    k("ctrl+shift+n", "Apply the Normal style", "Áp dụng kiểu Normal"),
    k("ctrl+alt+1", "Apply the Heading 1 style", "Áp dụng kiểu Heading 1"),
    k("ctrl+alt+2", "Apply the Heading 2 style", "Áp dụng kiểu Heading 2"),
    k("ctrl+alt+3", "Apply the Heading 3 style", "Áp dụng kiểu Heading 3"),
    k("ctrl+shift+l", "Format as a bulleted list", "Định dạng thành danh sách dấu đầu dòng"),
    k("ctrl+k", "Insert a hyperlink", "Chèn siêu liên kết"),
    k("ctrl+enter", "Insert a page break", "Chèn ngắt trang"),
    k("shift+enter", "Insert a line break", "Chèn ngắt dòng"),
    k("ctrl+alt+m", "Insert a comment", "Chèn nhận xét"),
    k("ctrl+alt+f", "Insert a footnote", "Chèn chú thích cuối trang"),
    k("ctrl+alt+d", "Insert an endnote", "Chèn chú thích cuối tài liệu"),
    k("ctrl+shift+e", "Turn Track Changes on or off", "Bật hoặc tắt Track Changes"),
    k("ctrl+alt+v", "Open Paste Special", "Mở Paste Special"),
    k("ctrl+shift+8", "Show or hide formatting marks", "Hiện hoặc ẩn các dấu định dạng"),
    k("f7", "Check spelling and grammar", "Kiểm tra chính tả và ngữ pháp"),
    k("shift+f7", "Open the thesaurus", "Mở từ điển đồng nghĩa"),
    k("ctrl+alt+p", "Switch to Print Layout view", "Chuyển sang chế độ xem Print Layout"),
    k("ctrl+alt+o", "Switch to Outline view", "Chuyển sang chế độ xem Outline"),
    k("ctrl+alt+n", "Switch to Draft view", "Chuyển sang chế độ xem Draft"),
    k("ctrl+f1", "Expand or collapse the ribbon", "Mở rộng hoặc thu gọn ribbon"),
];

const WIN_EXCEL: &[Row] = &[
    k("ctrl+n", "Create a new workbook", "Tạo sổ làm việc mới"),
    k("ctrl+o", "Open a workbook", "Mở sổ làm việc"),
    k("ctrl+s", "Save the workbook", "Lưu sổ làm việc"),
    k("f12", "Save the workbook under a new name (Save As)", "Lưu sổ làm việc với tên mới (Save As)"),
    ask("ctrl+w", "Close the workbook", "Đóng sổ làm việc"),
    k("f2", "Edit the active cell", "Sửa ô đang chọn"),
    k("alt+enter", "Start a new line in the same cell", "Xuống dòng trong cùng một ô"),
    k("ctrl+f", "Find", "Tìm trong trang tính"),
    k("ctrl+h", "Find and replace", "Tìm và thay thế"),
    k("ctrl+g", "Go to a cell or range", "Đi đến một ô hoặc vùng"),
    k("ctrl+1", "Open the Format Cells dialog", "Mở hộp thoại Format Cells"),
    k("ctrl+t", "Create a table from the selection", "Tạo bảng từ vùng đang chọn"),
    k("ctrl+shift+l", "Turn the filter on or off", "Bật hoặc tắt bộ lọc"),
    k("alt+down", "Open the filter menu or drop-down list of the cell", "Mở menu lọc hoặc danh sách thả xuống của ô"),
    k("alt+plus", "Insert the AutoSum formula", "Chèn công thức AutoSum"),
    k("shift+f3", "Insert a function", "Chèn hàm"),
    k("ctrl+d", "Fill down", "Điền xuống dưới"),
    k("ctrl+r", "Fill right", "Điền sang phải"),
    k("ctrl+e", "Flash Fill", "Tự điền theo mẫu (Flash Fill)"),
    k("ctrl+;", "Insert today's date", "Chèn ngày hôm nay"),
    k("ctrl+shift+;", "Insert the current time", "Chèn giờ hiện tại"),
    k("shift+space", "Select the whole row", "Chọn cả hàng"),
    k("ctrl+space", "Select the whole column", "Chọn cả cột"),
    k("ctrl+a", "Select the current region; again for the whole sheet", "Chọn vùng dữ liệu hiện tại; nhấn lần nữa để chọn cả trang tính"),
    k("ctrl+down", "Move to the bottom edge of the data region", "Đến mép dưới của vùng dữ liệu"),
    k("ctrl+right", "Move to the right edge of the data region", "Đến mép phải của vùng dữ liệu"),
    k("ctrl+home", "Move to the beginning of the sheet", "Về đầu trang tính"),
    k("ctrl+end", "Move to the last used cell", "Đến ô cuối cùng có dữ liệu"),
    k("ctrl+shift+end", "Extend the selection to the last used cell", "Mở rộng vùng chọn đến ô cuối cùng có dữ liệu"),
    k("ctrl+pagedown", "Go to the next sheet", "Chuyển sang trang tính kế tiếp"),
    k("ctrl+pageup", "Go to the previous sheet", "Chuyển về trang tính trước"),
    k("shift+f11", "Insert a new sheet", "Chèn trang tính mới"),
    k("ctrl+shift+plus", "Open the Insert dialog to insert cells", "Mở hộp thoại Insert để chèn ô"),
    ask("ctrl+minus", "Open the Delete dialog to delete cells", "Mở hộp thoại Delete để xóa ô"),
    k("ctrl+9", "Hide the selected rows", "Ẩn các hàng đang chọn"),
    k("ctrl+0", "Hide the selected columns", "Ẩn các cột đang chọn"),
    k("ctrl+b", "Bold", "In đậm"),
    k("ctrl+i", "Italic", "In nghiêng"),
    k("ctrl+u", "Underline", "Gạch chân"),
    k("ctrl+5", "Strikethrough", "Gạch ngang chữ"),
    k("ctrl+shift+1", "Apply the Number format", "Áp dụng định dạng Number"),
    k("ctrl+shift+3", "Apply the Date format", "Áp dụng định dạng Date"),
    k("ctrl+shift+4", "Apply the Currency format", "Áp dụng định dạng Currency"),
    k("ctrl+shift+5", "Apply the Percentage format", "Áp dụng định dạng Percentage"),
    k("ctrl+shift+7", "Add an outline border to the selected cells", "Thêm viền bao quanh các ô đang chọn"),
    k("ctrl+k", "Insert a hyperlink", "Chèn siêu liên kết"),
    k("shift+f2", "Insert or edit a note on the cell", "Chèn hoặc sửa ghi chú của ô"),
    k("f4", "Cycle between absolute and relative references in a formula", "Chuyển giữa tham chiếu tuyệt đối và tương đối trong công thức"),
    k("f9", "Recalculate all open workbooks", "Tính lại tất cả sổ làm việc đang mở"),
    k("ctrl+`", "Show formulas instead of their values, or back", "Hiện công thức thay cho giá trị, hoặc ngược lại"),
    k("ctrl+alt+v", "Open Paste Special", "Mở Paste Special"),
    k("alt+f1", "Create a chart of the selected data on this sheet", "Tạo biểu đồ từ dữ liệu đang chọn ngay trên trang tính này"),
    k("f11", "Create a chart of the selected data on a new sheet", "Tạo biểu đồ từ dữ liệu đang chọn trên trang tính mới"),
    k("f7", "Check spelling", "Kiểm tra chính tả"),
    k("ctrl+f1", "Expand or collapse the ribbon", "Mở rộng hoặc thu gọn ribbon"),
];

const WIN_POWERPOINT: &[Row] = &[
    k("ctrl+n", "Create a new presentation", "Tạo bài thuyết trình mới"),
    k("ctrl+m", "Add a new slide", "Thêm trang chiếu mới"),
    k("ctrl+shift+d", "Duplicate the selected slide", "Nhân bản trang chiếu đang chọn"),
    k("ctrl+d", "Duplicate the selected object", "Nhân bản đối tượng đang chọn"),
    k("ctrl+o", "Open a presentation", "Mở bài thuyết trình"),
    k("ctrl+s", "Save the presentation", "Lưu bài thuyết trình"),
    k("f12", "Save the presentation under a new name (Save As)", "Lưu bài thuyết trình với tên mới (Save As)"),
    k("f5", "Start the slideshow from the first slide", "Trình chiếu từ trang đầu tiên"),
    k("shift+f5", "Start the slideshow from the current slide", "Trình chiếu từ trang hiện tại"),
    k("alt+f5", "Start the slideshow in Presenter View", "Trình chiếu ở chế độ Presenter View"),
    k("ctrl+up", "Move the selected slide up", "Chuyển trang chiếu đang chọn lên trên"),
    k("ctrl+down", "Move the selected slide down", "Chuyển trang chiếu đang chọn xuống dưới"),
    k("ctrl+b", "Bold", "In đậm"),
    k("ctrl+i", "Italic", "In nghiêng"),
    k("ctrl+u", "Underline", "Gạch chân"),
    k("ctrl+l", "Align left", "Căn trái"),
    k("ctrl+e", "Centre", "Căn giữa"),
    k("ctrl+r", "Align right", "Căn phải"),
    k("ctrl+j", "Justify", "Căn đều hai bên"),
    k("ctrl+shift+period", "Increase the font size", "Tăng cỡ chữ"),
    k("ctrl+shift+comma", "Decrease the font size", "Giảm cỡ chữ"),
    k("ctrl+t", "Open the Font dialog", "Mở hộp thoại Font"),
    k("ctrl+k", "Insert a hyperlink", "Chèn siêu liên kết"),
    k("ctrl+alt+m", "Insert a comment", "Chèn nhận xét"),
    k("ctrl+f", "Find", "Tìm trong bài thuyết trình"),
    k("ctrl+h", "Find and replace", "Tìm và thay thế"),
    k("ctrl+g", "Group the selected objects", "Nhóm các đối tượng đang chọn"),
    k("ctrl+shift+g", "Ungroup the selected objects", "Bỏ nhóm các đối tượng đang chọn"),
    k("ctrl+shift+]", "Bring the selected object forward one step", "Đưa đối tượng đang chọn lên một lớp"),
    k("ctrl+shift+[", "Send the selected object backward one step", "Đưa đối tượng đang chọn xuống một lớp"),
    k("ctrl+shift+c", "Copy the formatting", "Sao chép định dạng"),
    k("ctrl+shift+v", "Paste the formatting", "Dán định dạng"),
    k("ctrl+alt+v", "Open Paste Special", "Mở Paste Special"),
    k("alt+shift+left", "Promote the paragraph one level", "Nâng đoạn văn lên một cấp"),
    k("alt+shift+right", "Demote the paragraph one level", "Hạ đoạn văn xuống một cấp"),
    k("shift+f9", "Show or hide the grid", "Hiện hoặc ẩn lưới"),
    k("alt+f9", "Show or hide the guides", "Hiện hoặc ẩn đường gióng"),
    k("f7", "Check spelling", "Kiểm tra chính tả"),
    ask("ctrl+w", "Close the presentation", "Đóng bản trình chiếu"),
];

const WIN_OUTLOOK: &[Row] = &[
    k("ctrl+n", "Create a new item: a message in Mail, an event in Calendar", "Tạo mục mới: thư trong Mail, sự kiện trong Calendar"),
    ask("ctrl+enter", "Send the message being written", "Gửi thư đang soạn"),
    ask("alt+s", "Send the message being written (classic Outlook)", "Gửi thư đang soạn (Outlook cổ điển)"),
    k("ctrl+r", "Reply to the selected message", "Trả lời thư đang chọn"),
    k("ctrl+shift+r", "Reply to all recipients of the selected message", "Trả lời tất cả người nhận của thư đang chọn"),
    k("ctrl+f", "Forward the selected message", "Chuyển tiếp thư đang chọn"),
    k("ctrl+q", "Mark the selected message as read", "Đánh dấu thư đang chọn là đã đọc"),
    k("ctrl+u", "Mark the selected message as unread", "Đánh dấu thư đang chọn là chưa đọc"),
    k("ctrl+1", "Go to Mail", "Chuyển đến Mail"),
    k("ctrl+2", "Go to Calendar", "Chuyển đến Calendar"),
    k("ctrl+y", "Go to a folder", "Đi đến một thư mục"),
    k("ctrl+e", "Go to the search box (classic Outlook)", "Chuyển đến ô tìm kiếm (Outlook cổ điển)"),
    k("ctrl+shift+m", "Create a new message from any view (classic Outlook)", "Soạn thư mới từ bất kỳ chế độ xem nào (Outlook cổ điển)"),
    k("ctrl+shift+a", "Create a new appointment (classic Outlook)", "Tạo cuộc hẹn mới (Outlook cổ điển)"),
    k("ctrl+shift+q", "Create a new meeting request (classic Outlook)", "Tạo yêu cầu họp mới (Outlook cổ điển)"),
    k("ctrl+shift+c", "Create a new contact (classic Outlook)", "Tạo liên hệ mới (Outlook cổ điển)"),
    k("ctrl+shift+k", "Create a new task (classic Outlook)", "Tạo công việc mới (Outlook cổ điển)"),
    ask("ctrl+shift+v", "Move the selected item to a folder (classic Outlook)", "Chuyển mục đang chọn vào một thư mục (Outlook cổ điển)"),
    k("ctrl+shift+b", "Open the Address Book (classic Outlook)", "Mở Sổ địa chỉ (Outlook cổ điển)"),
    ask("f9", "Send and receive all mail (classic Outlook)", "Gửi và nhận tất cả thư (Outlook cổ điển)"),
];

const WIN_VSCODE: &[Row] = &[
    k("ctrl+shift+p", "Open the Command Palette", "Mở Command Palette"),
    k("ctrl+p", "Quick Open: go to a file by name", "Quick Open: mở tệp theo tên"),
    k("ctrl+shift+f", "Search across files", "Tìm trong tất cả tệp"),
    k("ctrl+shift+h", "Replace across files", "Thay thế trong tất cả tệp"),
    k("ctrl+b", "Show or hide the side bar", "Hiện hoặc ẩn thanh bên"),
    k("ctrl+j", "Show or hide the panel", "Hiện hoặc ẩn bảng điều khiển dưới"),
    k("ctrl+`", "Show or hide the integrated terminal", "Hiện hoặc ẩn terminal tích hợp"),
    k("ctrl+shift+`", "Create a new terminal", "Tạo terminal mới"),
    k("ctrl+shift+e", "Show the Explorer", "Hiện Explorer"),
    k("ctrl+shift+g", "Show Source Control", "Hiện Source Control"),
    k("ctrl+shift+d", "Show Run and Debug", "Hiện Run and Debug"),
    k("ctrl+shift+x", "Show Extensions", "Hiện Extensions"),
    k("ctrl+shift+m", "Show the Problems panel", "Hiện bảng Problems"),
    k("ctrl+comma", "Open Settings", "Mở Cài đặt"),
    k("ctrl+n", "Create a new file", "Tạo tệp mới"),
    k("ctrl+o", "Open a file", "Mở tệp"),
    k("ctrl+s", "Save the file", "Lưu tệp"),
    k("ctrl+shift+s", "Save the file under a new name (Save As)", "Lưu tệp với tên mới (Save As)"),
    ask("ctrl+f4", "Close the editor tab", "Đóng thẻ soạn thảo"),
    k("ctrl+shift+t", "Reopen the last closed editor", "Mở lại thẻ soạn thảo vừa đóng"),
    k("ctrl+shift+n", "Open a new window", "Mở cửa sổ mới"),
    k("ctrl+tab", "Switch to the next recently used editor", "Chuyển sang thẻ soạn thảo dùng gần đây kế tiếp"),
    k("ctrl+pagedown", "Switch to the next editor tab", "Chuyển sang thẻ soạn thảo kế tiếp"),
    k("ctrl+pageup", "Switch to the previous editor tab", "Chuyển về thẻ soạn thảo trước"),
    k("ctrl+\\", "Split the editor", "Chia đôi khung soạn thảo"),
    k("ctrl+1", "Focus the first editor group", "Chuyển đến nhóm soạn thảo thứ nhất"),
    k("ctrl+2", "Focus the second editor group", "Chuyển đến nhóm soạn thảo thứ hai"),
    k("ctrl+g", "Go to a line by number", "Đi đến dòng theo số"),
    k("ctrl+shift+o", "Go to a symbol in the file", "Đi đến một ký hiệu trong tệp"),
    k("ctrl+t", "Go to a symbol in the workspace", "Đi đến một ký hiệu trong workspace"),
    k("f12", "Go to definition", "Đi đến định nghĩa"),
    k("alt+f12", "Peek the definition", "Xem nhanh định nghĩa"),
    k("shift+f12", "Show references", "Hiện các tham chiếu"),
    k("f2", "Rename the symbol", "Đổi tên ký hiệu"),
    k("ctrl+period", "Show Quick Fix actions", "Hiện các gợi ý sửa nhanh (Quick Fix)"),
    k("ctrl+space", "Trigger suggestions", "Gọi danh sách gợi ý"),
    k("shift+alt+f", "Format the document", "Định dạng toàn bộ tệp"),
    k("ctrl+/", "Comment or uncomment the line", "Bật hoặc tắt chú thích dòng"),
    k("shift+alt+a", "Comment or uncomment the selected block", "Bật hoặc tắt chú thích khối đang chọn"),
    k("alt+up", "Move the line up", "Chuyển dòng lên trên"),
    k("alt+down", "Move the line down", "Chuyển dòng xuống dưới"),
    k("shift+alt+up", "Copy the line up", "Sao chép dòng lên trên"),
    k("shift+alt+down", "Copy the line down", "Sao chép dòng xuống dưới"),
    ask("ctrl+shift+k", "Delete the line", "Xóa dòng"),
    k("ctrl+enter", "Insert a line below", "Chèn dòng bên dưới"),
    k("ctrl+shift+enter", "Insert a line above", "Chèn dòng bên trên"),
    k("ctrl+d", "Add the next match of the selection to the selection", "Thêm kết quả khớp kế tiếp vào vùng chọn"),
    k("ctrl+shift+l", "Select all matches of the selection", "Chọn mọi kết quả khớp với vùng chọn"),
    k("ctrl+alt+up", "Add a cursor above", "Thêm con trỏ phía trên"),
    k("ctrl+alt+down", "Add a cursor below", "Thêm con trỏ phía dưới"),
    k("ctrl+l", "Select the current line", "Chọn dòng hiện tại"),
    k("ctrl+f", "Find in the file", "Tìm trong tệp"),
    k("ctrl+h", "Replace in the file", "Thay thế trong tệp"),
    k("ctrl+]", "Indent the line", "Thụt dòng vào"),
    k("ctrl+[", "Outdent the line", "Lùi dòng ra"),
    k("ctrl+shift+[", "Fold the region", "Thu gọn vùng mã"),
    k("ctrl+shift+]", "Unfold the region", "Mở rộng vùng mã"),
    k("alt+z", "Turn word wrap on or off", "Bật hoặc tắt ngắt dòng tự động"),
    k("alt+left", "Go back to the previous location", "Quay lại vị trí trước"),
    k("alt+right", "Go forward to the next location", "Tiến tới vị trí sau"),
    ask("f5", "Start or continue debugging", "Bắt đầu hoặc tiếp tục gỡ lỗi"),
    ask("ctrl+f5", "Run without debugging", "Chạy không gỡ lỗi"),
    ask("shift+f5", "Stop debugging", "Dừng gỡ lỗi"),
    k("f9", "Toggle a breakpoint", "Bật hoặc tắt điểm dừng"),
    k("f10", "Step over", "Chạy qua từng bước (Step Over)"),
    k("f11", "Step into", "Chạy vào trong hàm (Step Into)"),
    k("shift+f11", "Step out", "Chạy ra khỏi hàm (Step Out)"),
    k("ctrl+shift+v", "Open the Markdown preview", "Mở bản xem trước Markdown"),
    k("ctrl+plus", "Zoom in", "Phóng to giao diện"),
    k("ctrl+minus", "Zoom out", "Thu nhỏ giao diện"),
    ask("ctrl+w", "Close the editor tab", "Đóng thẻ soạn thảo"),
];

const WIN_SLACK: &[Row] = &[
    k("ctrl+k", "Jump to a conversation or start a search", "Chuyển nhanh đến một cuộc trò chuyện hoặc bắt đầu tìm kiếm"),
    k("ctrl+n", "Compose a new message", "Soạn tin nhắn mới"),
    k("ctrl+g", "Start a search", "Bắt đầu tìm kiếm"),
    k("ctrl+f", "Search in the current conversation", "Tìm trong cuộc trò chuyện hiện tại"),
    k("ctrl+shift+a", "Open the All unreads view", "Mở mục All unreads (tất cả tin chưa đọc)"),
    k("ctrl+shift+t", "Open the Threads view", "Mở mục Threads"),
    k("ctrl+shift+m", "Open the Activity view", "Mở mục Activity"),
    k("ctrl+shift+l", "Browse channels", "Duyệt các kênh"),
    k("alt+down", "Go to the next channel or DM in the sidebar", "Đến kênh hoặc tin nhắn trực tiếp kế tiếp trong thanh bên"),
    k("alt+up", "Go to the previous channel or DM in the sidebar", "Về kênh hoặc tin nhắn trực tiếp trước trong thanh bên"),
    k("alt+shift+down", "Go to the next unread channel or DM", "Đến kênh hoặc tin nhắn trực tiếp chưa đọc kế tiếp"),
    k("alt+shift+up", "Go to the previous unread channel or DM", "Về kênh hoặc tin nhắn trực tiếp chưa đọc trước"),
    k("alt+left", "Go back in history", "Quay lại trong lịch sử"),
    k("alt+right", "Go forward in history", "Tiến tới trong lịch sử"),
    k("ctrl+j", "Jump to the most recent unread message", "Nhảy đến tin nhắn chưa đọc gần nhất"),
    k("ctrl+shift+i", "Open the conversation details", "Mở chi tiết cuộc trò chuyện"),
    k("ctrl+period", "Show or hide the right sidebar", "Hiện hoặc ẩn thanh bên phải"),
    k("ctrl+shift+y", "Set your status", "Đặt trạng thái của bạn"),
    k("ctrl+o", "Upload a file", "Tải tệp lên"),
    k("ctrl+shift+e", "Open the People view", "Mở mục People"),
    k("ctrl+shift+s", "Open or close the workspace switcher", "Mở hoặc đóng trình chuyển workspace"),
    k("ctrl+comma", "Open Preferences", "Mở Preferences (tùy chọn)"),
    ask("ctrl+shift+h", "Start, join, leave or end a huddle (a live audio call)", "Bắt đầu, tham gia, rời hoặc kết thúc huddle (cuộc gọi thoại trực tiếp)"),
    ask("ctrl+shift+space", "Mute or unmute yourself in a huddle", "Bật hoặc tắt micrô trong huddle"),
    k("shift+enter", "Start a new line without sending", "Xuống dòng mà không gửi"),
    k("ctrl+b", "Bold the selected text", "In đậm văn bản đang chọn"),
    k("ctrl+i", "Italicise the selected text", "In nghiêng văn bản đang chọn"),
    k("ctrl+shift+x", "Strike through the selected text", "Gạch ngang văn bản đang chọn"),
    k("ctrl+shift+c", "Format the selected text as code", "Định dạng văn bản đang chọn thành mã"),
    k("ctrl+shift+u", "Turn the selected text into a link", "Biến văn bản đang chọn thành liên kết"),
    k("ctrl+shift+7", "Format as a numbered list", "Định dạng thành danh sách đánh số"),
    k("ctrl+shift+8", "Format as a bulleted list", "Định dạng thành danh sách dấu đầu dòng"),
    k("ctrl+shift+9", "Format as a quote", "Định dạng thành trích dẫn"),
    k("f11", "Enter or leave full screen", "Bật hoặc tắt chế độ toàn màn hình"),
];

const WIN_ZOOM: &[Row] = &[
    ask("alt+a", "Mute or unmute your microphone", "Bật hoặc tắt micrô của bạn"),
    ask("alt+v", "Start or stop your video", "Bật hoặc tắt camera của bạn"),
    ask("alt+s", "Open the share screen window, or stop sharing", "Mở cửa sổ chia sẻ màn hình, hoặc dừng chia sẻ"),
    ask("alt+t", "Pause or resume screen sharing", "Tạm dừng hoặc tiếp tục chia sẻ màn hình"),
    k("alt+h", "Show or hide the meeting chat", "Hiện hoặc ẩn khung trò chuyện của cuộc họp"),
    k("alt+u", "Show or hide the participants panel", "Hiện hoặc ẩn danh sách người tham gia"),
    ask("alt+y", "Raise or lower your hand", "Giơ tay hoặc hạ tay"),
    k("ctrl+shift+y", "Open the reactions panel", "Mở bảng biểu cảm"),
    k("alt+i", "Open the invite window", "Mở cửa sổ mời tham gia"),
    k("alt+shift+i", "Copy the invite link", "Sao chép liên kết mời"),
    k("alt+f1", "Switch to speaker view", "Chuyển sang chế độ xem người nói"),
    k("alt+f2", "Switch to gallery view", "Chuyển sang chế độ xem lưới"),
    k("alt+f", "Enter or leave full screen", "Bật hoặc tắt chế độ toàn màn hình"),
    k("alt+n", "Switch camera", "Đổi camera"),
    ask("alt+r", "Start or stop recording the meeting to this computer", "Bắt đầu hoặc dừng ghi cuộc họp vào máy tính này"),
    ask("alt+c", "Start or stop recording the meeting to the cloud", "Bắt đầu hoặc dừng ghi cuộc họp lên đám mây"),
    ask("alt+p", "Pause or resume the recording", "Tạm dừng hoặc tiếp tục ghi"),
    ask("alt+m", "Mute or unmute everyone except the host (host only)", "Tắt hoặc bật micrô của mọi người trừ người chủ trì (chỉ người chủ trì)"),
    ask("alt+q", "Show the prompt to end or leave the meeting", "Hiện hộp thoại kết thúc hoặc rời cuộc họp"),
    k("ctrl+f", "Search in Zoom", "Tìm kiếm trong Zoom"),
    k("alt+shift+t", "Take a screenshot in chat", "Chụp màn hình trong khung trò chuyện"),
];

const WIN_TEAMS: &[Row] = &[
    k("ctrl+e", "Go to the search box", "Chuyển đến ô tìm kiếm"),
    k("ctrl+n", "Start a new chat", "Bắt đầu cuộc trò chuyện mới"),
    k("ctrl+g", "Go to a specific chat or channel", "Đi đến một cuộc trò chuyện hoặc kênh cụ thể"),
    k("ctrl+1", "Open the first app on the app bar (ctrl+2 to ctrl+9 for the next ones)", "Mở ứng dụng đầu tiên trên thanh ứng dụng (ctrl+2 đến ctrl+9 cho các ứng dụng sau)"),
    ask("ctrl+shift+m", "Mute or unmute your microphone", "Bật hoặc tắt micrô của bạn"),
    ask("ctrl+shift+o", "Turn your camera on or off", "Bật hoặc tắt camera của bạn"),
    ask("ctrl+shift+e", "Open or close the share content tray", "Mở hoặc đóng khay chia sẻ nội dung"),
    ask("ctrl+shift+k", "Raise or lower your hand", "Giơ tay hoặc hạ tay"),
    ask("ctrl+shift+h", "End the call or leave the meeting", "Kết thúc cuộc gọi hoặc rời cuộc họp"),
    ask("ctrl+shift+a", "Accept an incoming video call", "Nhận cuộc gọi video đến"),
    ask("ctrl+shift+s", "Accept an incoming audio call", "Nhận cuộc gọi thoại đến"),
    ask("ctrl+shift+d", "Decline an incoming call", "Từ chối cuộc gọi đến"),
    ask("ctrl+shift+y", "Admit people waiting in the lobby", "Cho người đang chờ ở sảnh vào cuộc họp"),
    k("ctrl+f", "Search the current chat or channel", "Tìm trong cuộc trò chuyện hoặc kênh hiện tại"),
    k("ctrl+j", "Jump to the last read or newest message", "Nhảy đến tin nhắn đã đọc cuối cùng hoặc mới nhất"),
    k("ctrl+r", "Go to the compose box", "Chuyển đến ô soạn tin nhắn"),
    k("ctrl+l", "Move focus to the chat and channel list", "Chuyển đến danh sách cuộc trò chuyện và kênh"),
    k("ctrl+m", "Move focus to the message pane", "Chuyển đến khung tin nhắn"),
    k("alt+shift+r", "Reply to the last message", "Trả lời tin nhắn gần nhất"),
    k("alt+left", "Go back", "Quay lại"),
    k("alt+right", "Go forward", "Tiến tới"),
    k("ctrl+shift+f", "Open the filter", "Mở bộ lọc"),
    k("ctrl+comma", "Open Settings", "Mở Cài đặt"),
    k("ctrl+period", "Show the keyboard shortcuts", "Hiện danh sách phím tắt"),
    k("ctrl+plus", "Zoom in", "Phóng to giao diện"),
    k("ctrl+minus", "Zoom out", "Thu nhỏ giao diện"),
    k("ctrl+0", "Reset the zoom", "Đặt lại mức thu phóng"),
];

const WIN_SPOTIFY: &[Row] = &[
    k("space", "Play or pause", "Phát hoặc tạm dừng"),
    k("ctrl+k", "Open search", "Mở tìm kiếm"),
    k("ctrl+l", "Go to Search", "Đi đến mục Tìm kiếm"),
    k("ctrl+f", "Filter the current list", "Lọc danh sách hiện tại"),
    k("ctrl+s", "Turn shuffle on or off", "Bật hoặc tắt phát ngẫu nhiên"),
    k("ctrl+r", "Change the repeat mode", "Đổi chế độ lặp lại"),
    k("alt+shift+b", "Like or unlike the current song", "Thích hoặc bỏ thích bài hát đang phát"),
    k("alt+shift+h", "Go to Home", "Đi đến Trang chủ"),
    k("alt+shift+j", "Go to what is playing now", "Đi đến bài đang phát"),
    k("alt+shift+s", "Go to Liked Songs", "Đi đến Bài hát đã thích"),
    k("alt+shift+q", "Go to the queue", "Đi đến danh sách chờ phát"),
    k("alt+shift+0", "Go to Your Library", "Đi đến Thư viện"),
    k("alt+shift+1", "Go to your playlists", "Đi đến các playlist của bạn"),
    k("ctrl+comma", "Open Preferences", "Mở Preferences (tùy chọn)"),
];

const WIN_TELEGRAM: &[Row] = &[
    k("alt+down", "Go to the next chat", "Chuyển sang cuộc trò chuyện kế tiếp"),
    k("alt+up", "Go to the previous chat", "Chuyển về cuộc trò chuyện trước"),
    k("ctrl+f", "Search", "Tìm kiếm trong Telegram"),
    k("ctrl+0", "Open Saved Messages", "Mở Saved Messages (tin nhắn đã lưu)"),
];

const WIN_NOTION: &[Row] = &[
    k("ctrl+p", "Open search, or jump to a recently viewed page", "Mở tìm kiếm hoặc chuyển đến trang xem gần đây"),
    k("ctrl+n", "Create a new page", "Tạo trang mới"),
    k("ctrl+shift+n", "Open a new Notion window", "Mở cửa sổ Notion mới"),
    k("ctrl+t", "Open a new tab", "Mở thẻ mới"),
    k("ctrl+[", "Go back a page", "Quay lại trang trước"),
    k("ctrl+]", "Go forward a page", "Tiến tới trang sau"),
    k("ctrl+shift+u", "Go up one level in the page hierarchy", "Lên một cấp trong cây trang"),
    k("ctrl+l", "Copy the link to the current page", "Sao chép liên kết đến trang hiện tại"),
    k("ctrl+f", "Search inside the page", "Tìm trong trang"),
    k("ctrl+shift+l", "Switch between dark and light mode", "Chuyển giữa giao diện tối và sáng"),
    k("ctrl+shift+m", "Add a comment", "Thêm bình luận"),
    k("ctrl+b", "Bold", "In đậm"),
    k("ctrl+i", "Italic", "In nghiêng"),
    k("ctrl+u", "Underline", "Gạch chân"),
    k("ctrl+shift+s", "Strikethrough", "Gạch ngang chữ"),
    k("ctrl+k", "Add a link", "Thêm liên kết"),
    k("ctrl+e", "Format as inline code", "Định dạng thành mã trong dòng"),
    k("ctrl+shift+0", "Turn the block into plain text", "Chuyển khối thành văn bản thường"),
    k("ctrl+shift+1", "Turn the block into a heading 1", "Chuyển khối thành tiêu đề cấp 1"),
    k("ctrl+shift+2", "Turn the block into a heading 2", "Chuyển khối thành tiêu đề cấp 2"),
    k("ctrl+shift+3", "Turn the block into a heading 3", "Chuyển khối thành tiêu đề cấp 3"),
    k("ctrl+shift+4", "Turn the block into a to-do checkbox", "Chuyển khối thành ô việc cần làm"),
    k("ctrl+shift+5", "Turn the block into a bulleted list", "Chuyển khối thành danh sách dấu đầu dòng"),
    k("ctrl+shift+6", "Turn the block into a numbered list", "Chuyển khối thành danh sách đánh số"),
    k("ctrl+shift+7", "Turn the block into a toggle list", "Chuyển khối thành danh sách thu gọn được"),
    k("ctrl+shift+8", "Turn the block into a code block", "Chuyển khối thành khối mã"),
    k("ctrl+d", "Duplicate the selected blocks", "Nhân bản các khối đang chọn"),
    k("ctrl+/", "Open the menu to edit or change the selected blocks", "Mở menu sửa hoặc đổi loại các khối đang chọn"),
    k("ctrl+shift+up", "Move the selected block up", "Chuyển khối đang chọn lên trên"),
    k("ctrl+shift+down", "Move the selected block down", "Chuyển khối đang chọn xuống dưới"),
    k("ctrl+alt+t", "Expand or close all toggles", "Mở hoặc đóng tất cả mục thu gọn"),
];

const WIN_FIGMA: &[Row] = &[
    k("ctrl+/", "Open the actions menu to search for any command", "Mở menu thao tác để tìm bất kỳ lệnh nào"),
    k("v", "Figma tool: Move", "Công cụ Figma: Di chuyển (Move)"),
    k("f", "Figma tool: Frame", "Công cụ Figma: Khung (Frame)"),
    k("r", "Figma tool: Rectangle", "Công cụ Figma: Hình chữ nhật (Rectangle)"),
    k("o", "Figma tool: Ellipse", "Công cụ Figma: Hình elip (Ellipse)"),
    k("l", "Figma tool: Line", "Công cụ Figma: Đường thẳng (Line)"),
    k("p", "Figma tool: Pen", "Công cụ Figma: Bút vẽ (Pen)"),
    k("t", "Figma tool: Text", "Công cụ Figma: Văn bản (Text)"),
    k("h", "Figma tool: Hand, to pan the canvas", "Công cụ Figma: Bàn tay (Hand), để kéo khung vẽ"),
    k("c", "Figma tool: Comment", "Công cụ Figma: Bình luận (Comment)"),
    k("shift+1", "Zoom to fit everything on the canvas", "Thu phóng để thấy toàn bộ khung vẽ"),
    k("shift+2", "Zoom to the selection", "Thu phóng vào vùng chọn"),
    k("ctrl+g", "Group the selection", "Nhóm vùng chọn"),
    k("ctrl+shift+g", "Ungroup the selection", "Bỏ nhóm vùng chọn"),
    k("ctrl+alt+g", "Wrap the selection in a frame", "Đặt vùng chọn vào một khung (frame)"),
    k("shift+a", "Add auto layout to the selection", "Thêm auto layout cho vùng chọn"),
    k("ctrl+d", "Duplicate the selection", "Nhân bản vùng chọn"),
    k("ctrl+\\", "Show or hide the interface", "Hiện hoặc ẩn giao diện"),
];

const WINDOWS_APPS: &[App] = &[
    App { names: &["File Explorer"], lists: &[WIN_EXPLORER] },
    App { names: &["Google Chrome"], lists: &[WIN_CHROME, WIN_BROWSER] },
    App { names: &["Microsoft Edge"], lists: &[WIN_EDGE, WIN_BROWSER] },
    App { names: &["Firefox"], lists: &[WIN_FIREFOX, WIN_BROWSER] },
    App { names: &["Notepad"], lists: &[WIN_NOTEPAD] },
    App { names: &["Windows Terminal"], lists: &[WIN_TERMINAL] },
    App { names: &["Microsoft Word"], lists: &[WIN_WORD] },
    App { names: &["Microsoft Excel"], lists: &[WIN_EXCEL] },
    App { names: &["Microsoft PowerPoint"], lists: &[WIN_POWERPOINT] },
    App { names: &["Microsoft Outlook"], lists: &[WIN_OUTLOOK] },
    App { names: &["Visual Studio Code"], lists: &[WIN_VSCODE] },
    App { names: &["Slack"], lists: &[WIN_SLACK] },
    App { names: &["Zoom", "Zoom Workplace"], lists: &[WIN_ZOOM] },
    App { names: &["Microsoft Teams"], lists: &[WIN_TEAMS] },
    App { names: &["Spotify"], lists: &[WIN_SPOTIFY] },
    App { names: &["Telegram"], lists: &[WIN_TELEGRAM] },
    App { names: &["Notion"], lists: &[WIN_NOTION] },
    App { names: &["Figma"], lists: &[WIN_FIGMA] },
];

// ============================================================== web apps
//
// Every action starts with the product's name (Figma, which shares its
// desktop list, names itself in its tools): the title of a browser window
// is only a hint, and the model must be able to see which site a shortcut
// belongs to. Shortcuts that are a sequence of keys ("g then i")
// cannot be pressed as one combination and are left out.

const MAC_GMAIL: &[Row] = &[
    ask("cmd+enter", "Gmail: Send the message being written", "Gmail: Gửi thư đang soạn"),
    k("cmd+shift+c", "Gmail: Add Cc recipients", "Gmail: Thêm người nhận Cc"),
    k("cmd+shift+b", "Gmail: Add Bcc recipients", "Gmail: Thêm người nhận Bcc"),
    k("cmd+k", "Gmail: Insert a link", "Gmail: Chèn liên kết"),
    k("cmd+shift+7", "Gmail: Numbered list", "Gmail: Danh sách đánh số"),
    k("cmd+shift+8", "Gmail: Bulleted list", "Gmail: Danh sách dấu đầu dòng"),
    k("cmd+shift+9", "Gmail: Quote", "Gmail: Trích dẫn"),
    k("cmd+\\", "Gmail: Remove formatting", "Gmail: Xóa định dạng"),
    k("c", "Gmail: Compose [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Soạn thư [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
    k("slash", "Gmail: Search mail [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Tìm thư [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
    k("r", "Gmail: Reply [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Trả lời [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
    k("a", "Gmail: Reply all [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Trả lời tất cả [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
    k("f", "Gmail: Forward [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Chuyển tiếp [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
    ask("e", "Gmail: Archive the conversation [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Lưu trữ cuộc trò chuyện [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
    k("j", "Gmail: Older conversation [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Cuộc trò chuyện cũ hơn [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
    k("k", "Gmail: Newer conversation [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Cuộc trò chuyện mới hơn [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
    k("u", "Gmail: Back to the conversation list [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Quay lại danh sách thư [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
    k("x", "Gmail: Select the conversation [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Chọn cuộc trò chuyện [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
    k("s", "Gmail: Star or unstar [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Gắn hoặc bỏ dấu sao [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
    k("z", "Gmail: Undo the last action [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Hoàn tác thao tác vừa rồi [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
    k("shift+i", "Gmail: Mark as read [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Đánh dấu đã đọc [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
    k("shift+u", "Gmail: Mark as unread [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Đánh dấu chưa đọc [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
];

const WIN_GMAIL: &[Row] = &[
    ask("ctrl+enter", "Gmail: Send the message being written", "Gmail: Gửi thư đang soạn"),
    k("ctrl+shift+c", "Gmail: Add Cc recipients", "Gmail: Thêm người nhận Cc"),
    k("ctrl+shift+b", "Gmail: Add Bcc recipients", "Gmail: Thêm người nhận Bcc"),
    k("ctrl+k", "Gmail: Insert a link", "Gmail: Chèn liên kết"),
    k("ctrl+shift+7", "Gmail: Numbered list", "Gmail: Danh sách đánh số"),
    k("ctrl+shift+8", "Gmail: Bulleted list", "Gmail: Danh sách dấu đầu dòng"),
    k("ctrl+shift+9", "Gmail: Quote", "Gmail: Trích dẫn"),
    k("ctrl+\\", "Gmail: Remove formatting", "Gmail: Xóa định dạng"),
    k("c", "Gmail: Compose [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Soạn thư [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
    k("slash", "Gmail: Search mail [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Tìm thư [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
    k("r", "Gmail: Reply [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Trả lời [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
    k("a", "Gmail: Reply all [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Trả lời tất cả [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
    k("f", "Gmail: Forward [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Chuyển tiếp [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
    ask("e", "Gmail: Archive the conversation [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Lưu trữ cuộc trò chuyện [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
    k("j", "Gmail: Older conversation [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Cuộc trò chuyện cũ hơn [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
    k("k", "Gmail: Newer conversation [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Cuộc trò chuyện mới hơn [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
    k("u", "Gmail: Back to the conversation list [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Quay lại danh sách thư [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
    k("x", "Gmail: Select the conversation [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Chọn cuộc trò chuyện [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
    k("s", "Gmail: Star or unstar [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Gắn hoặc bỏ dấu sao [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
    k("z", "Gmail: Undo the last action [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Hoàn tác thao tác vừa rồi [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
    k("shift+i", "Gmail: Mark as read [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Đánh dấu đã đọc [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
    k("shift+u", "Gmail: Mark as unread [only with keyboard shortcuts turned on in Gmail settings]", "Gmail: Đánh dấu chưa đọc [chỉ khi đã bật phím tắt trong cài đặt Gmail]"),
];

const MAC_GOOGLE_DOCS: &[Row] = &[
    k("alt+/", "Google Docs: Search the menus for any command", "Google Docs: Tìm một lệnh bất kỳ trong các menu"),
    k("cmd+/", "Google Docs: Show the keyboard shortcuts", "Google Docs: Hiện danh sách phím tắt"),
    k("cmd+shift+v", "Google Docs: Paste without formatting", "Google Docs: Dán không kèm định dạng"),
    k("cmd+k", "Google Docs: Insert or edit a link", "Google Docs: Chèn hoặc sửa liên kết"),
    k("cmd+f", "Google Docs: Find in the document", "Google Docs: Tìm trong tài liệu"),
    k("cmd+shift+h", "Google Docs: Find and replace", "Google Docs: Tìm và thay thế"),
    k("cmd+b", "Google Docs: Bold", "Google Docs: In đậm"),
    k("cmd+i", "Google Docs: Italic", "Google Docs: In nghiêng"),
    k("cmd+u", "Google Docs: Underline", "Google Docs: Gạch chân"),
    k("cmd+shift+x", "Google Docs: Strikethrough", "Google Docs: Gạch ngang chữ"),
    k("cmd+shift+period", "Google Docs: Increase the font size", "Google Docs: Tăng cỡ chữ"),
    k("cmd+shift+comma", "Google Docs: Decrease the font size", "Google Docs: Giảm cỡ chữ"),
    k("cmd+\\", "Google Docs: Clear the text formatting", "Google Docs: Xóa định dạng văn bản"),
    k("cmd+alt+c", "Google Docs: Copy the text formatting", "Google Docs: Sao chép định dạng văn bản"),
    k("cmd+alt+v", "Google Docs: Paste the text formatting", "Google Docs: Dán định dạng văn bản"),
    k("cmd+alt+0", "Google Docs: Apply the Normal text style", "Google Docs: Áp dụng kiểu Văn bản thường"),
    k("cmd+alt+1", "Google Docs: Apply the Heading 1 style (2 to 6 for the other levels)", "Google Docs: Áp dụng kiểu Tiêu đề 1 (2 đến 6 cho các cấp khác)"),
    k("cmd+shift+l", "Google Docs: Align left", "Google Docs: Căn trái"),
    k("cmd+shift+e", "Google Docs: Align centre", "Google Docs: Căn giữa"),
    k("cmd+shift+r", "Google Docs: Align right", "Google Docs: Căn phải"),
    k("cmd+shift+j", "Google Docs: Justify", "Google Docs: Căn đều hai bên"),
    k("cmd+shift+7", "Google Docs: Numbered list", "Google Docs: Danh sách đánh số"),
    k("cmd+shift+8", "Google Docs: Bulleted list", "Google Docs: Danh sách dấu đầu dòng"),
    k("cmd+shift+9", "Google Docs: Checklist", "Google Docs: Danh sách kiểm"),
    k("cmd+]", "Google Docs: Increase the paragraph indent", "Google Docs: Tăng thụt lề đoạn văn"),
    k("cmd+[", "Google Docs: Decrease the paragraph indent", "Google Docs: Giảm thụt lề đoạn văn"),
    k("cmd+enter", "Google Docs: Insert a page break", "Google Docs: Chèn ngắt trang"),
    k("cmd+alt+m", "Google Docs: Insert a comment", "Google Docs: Chèn nhận xét"),
    k("cmd+alt+f", "Google Docs: Insert a footnote", "Google Docs: Chèn chú thích cuối trang"),
    k("cmd+shift+c", "Google Docs: Show the word count", "Google Docs: Hiện số từ"),
    k("cmd+alt+shift+h", "Google Docs: Open the version history", "Google Docs: Mở lịch sử phiên bản"),
    k("cmd+alt+shift+z", "Google Docs: Switch to Editing mode", "Google Docs: Chuyển sang chế độ Chỉnh sửa"),
    k("cmd+alt+shift+x", "Google Docs: Switch to Suggesting mode", "Google Docs: Chuyển sang chế độ Đề xuất"),
    k("cmd+alt+shift+c", "Google Docs: Switch to Viewing mode", "Google Docs: Chuyển sang chế độ Xem"),
    k("ctrl+shift+f", "Google Docs: Hide or show the menus", "Google Docs: Ẩn hoặc hiện các menu"),
    k("cmd+shift+z", "Google Docs: Redo", "Google Docs: Làm lại"),
];

const WIN_GOOGLE_DOCS: &[Row] = &[
    k("alt+/", "Google Docs: Search the menus for any command", "Google Docs: Tìm một lệnh bất kỳ trong các menu"),
    k("ctrl+/", "Google Docs: Show the keyboard shortcuts", "Google Docs: Hiện danh sách phím tắt"),
    k("ctrl+shift+v", "Google Docs: Paste without formatting", "Google Docs: Dán không kèm định dạng"),
    k("ctrl+k", "Google Docs: Insert or edit a link", "Google Docs: Chèn hoặc sửa liên kết"),
    k("ctrl+f", "Google Docs: Find in the document", "Google Docs: Tìm trong tài liệu"),
    k("ctrl+h", "Google Docs: Find and replace", "Google Docs: Tìm và thay thế"),
    k("ctrl+b", "Google Docs: Bold", "Google Docs: In đậm"),
    k("ctrl+i", "Google Docs: Italic", "Google Docs: In nghiêng"),
    k("ctrl+u", "Google Docs: Underline", "Google Docs: Gạch chân"),
    k("alt+shift+5", "Google Docs: Strikethrough", "Google Docs: Gạch ngang chữ"),
    k("ctrl+shift+period", "Google Docs: Increase the font size", "Google Docs: Tăng cỡ chữ"),
    k("ctrl+shift+comma", "Google Docs: Decrease the font size", "Google Docs: Giảm cỡ chữ"),
    k("ctrl+\\", "Google Docs: Clear the text formatting", "Google Docs: Xóa định dạng văn bản"),
    k("ctrl+alt+c", "Google Docs: Copy the text formatting", "Google Docs: Sao chép định dạng văn bản"),
    k("ctrl+alt+v", "Google Docs: Paste the text formatting", "Google Docs: Dán định dạng văn bản"),
    k("ctrl+alt+0", "Google Docs: Apply the Normal text style", "Google Docs: Áp dụng kiểu Văn bản thường"),
    k("ctrl+alt+1", "Google Docs: Apply the Heading 1 style (2 to 6 for the other levels)", "Google Docs: Áp dụng kiểu Tiêu đề 1 (2 đến 6 cho các cấp khác)"),
    k("ctrl+shift+l", "Google Docs: Align left", "Google Docs: Căn trái"),
    k("ctrl+shift+e", "Google Docs: Align centre", "Google Docs: Căn giữa"),
    k("ctrl+shift+r", "Google Docs: Align right", "Google Docs: Căn phải"),
    k("ctrl+shift+j", "Google Docs: Justify", "Google Docs: Căn đều hai bên"),
    k("ctrl+shift+7", "Google Docs: Numbered list", "Google Docs: Danh sách đánh số"),
    k("ctrl+shift+8", "Google Docs: Bulleted list", "Google Docs: Danh sách dấu đầu dòng"),
    k("ctrl+shift+9", "Google Docs: Checklist", "Google Docs: Danh sách kiểm"),
    k("ctrl+]", "Google Docs: Increase the paragraph indent", "Google Docs: Tăng thụt lề đoạn văn"),
    k("ctrl+[", "Google Docs: Decrease the paragraph indent", "Google Docs: Giảm thụt lề đoạn văn"),
    k("ctrl+enter", "Google Docs: Insert a page break", "Google Docs: Chèn ngắt trang"),
    k("ctrl+alt+m", "Google Docs: Insert a comment", "Google Docs: Chèn nhận xét"),
    k("ctrl+alt+f", "Google Docs: Insert a footnote", "Google Docs: Chèn chú thích cuối trang"),
    k("ctrl+shift+c", "Google Docs: Show the word count", "Google Docs: Hiện số từ"),
    k("ctrl+alt+shift+h", "Google Docs: Open the version history", "Google Docs: Mở lịch sử phiên bản"),
    k("ctrl+alt+shift+z", "Google Docs: Switch to Editing mode", "Google Docs: Chuyển sang chế độ Chỉnh sửa"),
    k("ctrl+alt+shift+x", "Google Docs: Switch to Suggesting mode", "Google Docs: Chuyển sang chế độ Đề xuất"),
    k("ctrl+alt+shift+c", "Google Docs: Switch to Viewing mode", "Google Docs: Chuyển sang chế độ Xem"),
    k("ctrl+shift+f", "Google Docs: Hide or show the menus", "Google Docs: Ẩn hoặc hiện các menu"),
    k("ctrl+shift+z", "Google Docs: Redo", "Google Docs: Làm lại"),
];

const MAC_GOOGLE_SHEETS: &[Row] = &[
    k("alt+/", "Google Sheets: Search the menus for any command", "Google Sheets: Tìm một lệnh bất kỳ trong các menu"),
    k("cmd+/", "Google Sheets: Show the keyboard shortcuts", "Google Sheets: Hiện danh sách phím tắt"),
    k("cmd+shift+v", "Google Sheets: Paste values only", "Google Sheets: Chỉ dán giá trị"),
    k("cmd+f", "Google Sheets: Find", "Google Sheets: Tìm trong trang tính"),
    k("cmd+shift+h", "Google Sheets: Find and replace", "Google Sheets: Tìm và thay thế"),
    k("shift+space", "Google Sheets: Select the row", "Google Sheets: Chọn hàng"),
    k("cmd+enter", "Google Sheets: Fill the selected range with the entry", "Google Sheets: Điền nội dung vào cả vùng đang chọn"),
    k("cmd+d", "Google Sheets: Fill down", "Google Sheets: Điền xuống dưới"),
    k("cmd+r", "Google Sheets: Fill right", "Google Sheets: Điền sang phải"),
    k("cmd+b", "Google Sheets: Bold", "Google Sheets: In đậm"),
    k("cmd+i", "Google Sheets: Italic", "Google Sheets: In nghiêng"),
    k("cmd+u", "Google Sheets: Underline", "Google Sheets: Gạch chân"),
    k("cmd+shift+x", "Google Sheets: Strikethrough", "Google Sheets: Gạch ngang chữ"),
    k("cmd+shift+e", "Google Sheets: Align centre", "Google Sheets: Căn giữa"),
    k("cmd+shift+l", "Google Sheets: Align left", "Google Sheets: Căn trái"),
    k("cmd+shift+r", "Google Sheets: Align right", "Google Sheets: Căn phải"),
    k("cmd+\\", "Google Sheets: Clear the formatting", "Google Sheets: Xóa định dạng"),
    k("cmd+k", "Google Sheets: Insert a link", "Google Sheets: Chèn liên kết"),
    k("cmd+;", "Google Sheets: Insert today's date", "Google Sheets: Chèn ngày hôm nay"),
    k("cmd+shift+;", "Google Sheets: Insert the current time", "Google Sheets: Chèn giờ hiện tại"),
    k("ctrl+shift+1", "Google Sheets: Format as a decimal number", "Google Sheets: Định dạng số thập phân"),
    k("ctrl+shift+3", "Google Sheets: Format as a date", "Google Sheets: Định dạng ngày"),
    k("ctrl+shift+4", "Google Sheets: Format as currency", "Google Sheets: Định dạng tiền tệ"),
    k("ctrl+shift+5", "Google Sheets: Format as a percentage", "Google Sheets: Định dạng phần trăm"),
    k("shift+f2", "Google Sheets: Insert or edit a note", "Google Sheets: Chèn hoặc sửa ghi chú"),
    k("cmd+alt+m", "Google Sheets: Insert or edit a comment", "Google Sheets: Chèn hoặc sửa nhận xét"),
    k("cmd+alt+=", "Google Sheets: Insert rows or columns (with whole rows or columns selected)", "Google Sheets: Chèn hàng hoặc cột (khi đang chọn cả hàng hoặc cả cột)"),
    ask("cmd+alt+minus", "Google Sheets: Delete the selected rows or columns", "Google Sheets: Xóa các hàng hoặc cột đang chọn"),
    k("cmd+alt+9", "Google Sheets: Hide the selected rows", "Google Sheets: Ẩn các hàng đang chọn"),
    k("cmd+shift+9", "Google Sheets: Unhide rows", "Google Sheets: Hiện lại các hàng bị ẩn"),
    k("cmd+alt+0", "Google Sheets: Hide the selected columns", "Google Sheets: Ẩn các cột đang chọn"),
    k("cmd+shift+0", "Google Sheets: Unhide columns", "Google Sheets: Hiện lại các cột bị ẩn"),
    k("alt+shift+k", "Google Sheets: Show the list of sheets", "Google Sheets: Hiện danh sách trang tính"),
    k("cmd+backspace", "Google Sheets: Scroll to the active cell", "Google Sheets: Cuộn đến ô đang chọn"),
    k("ctrl+`", "Google Sheets: Show all formulas", "Google Sheets: Hiện tất cả công thức"),
    k("cmd+alt+shift+h", "Google Sheets: Open the version history", "Google Sheets: Mở lịch sử phiên bản"),
];

const WIN_GOOGLE_SHEETS: &[Row] = &[
    k("alt+/", "Google Sheets: Search the menus for any command", "Google Sheets: Tìm một lệnh bất kỳ trong các menu"),
    k("ctrl+/", "Google Sheets: Show the keyboard shortcuts", "Google Sheets: Hiện danh sách phím tắt"),
    k("ctrl+shift+v", "Google Sheets: Paste values only", "Google Sheets: Chỉ dán giá trị"),
    k("ctrl+f", "Google Sheets: Find", "Google Sheets: Tìm trong trang tính"),
    k("ctrl+h", "Google Sheets: Find and replace", "Google Sheets: Tìm và thay thế"),
    k("ctrl+space", "Google Sheets: Select the column", "Google Sheets: Chọn cột"),
    k("shift+space", "Google Sheets: Select the row", "Google Sheets: Chọn hàng"),
    k("ctrl+enter", "Google Sheets: Fill the selected range with the entry", "Google Sheets: Điền nội dung vào cả vùng đang chọn"),
    k("ctrl+d", "Google Sheets: Fill down", "Google Sheets: Điền xuống dưới"),
    k("ctrl+r", "Google Sheets: Fill right", "Google Sheets: Điền sang phải"),
    k("ctrl+b", "Google Sheets: Bold", "Google Sheets: In đậm"),
    k("ctrl+i", "Google Sheets: Italic", "Google Sheets: In nghiêng"),
    k("ctrl+u", "Google Sheets: Underline", "Google Sheets: Gạch chân"),
    k("alt+shift+5", "Google Sheets: Strikethrough", "Google Sheets: Gạch ngang chữ"),
    k("ctrl+shift+e", "Google Sheets: Align centre", "Google Sheets: Căn giữa"),
    k("ctrl+shift+l", "Google Sheets: Align left", "Google Sheets: Căn trái"),
    k("ctrl+shift+r", "Google Sheets: Align right", "Google Sheets: Căn phải"),
    k("ctrl+\\", "Google Sheets: Clear the formatting", "Google Sheets: Xóa định dạng"),
    k("ctrl+k", "Google Sheets: Insert a link", "Google Sheets: Chèn liên kết"),
    k("ctrl+;", "Google Sheets: Insert today's date", "Google Sheets: Chèn ngày hôm nay"),
    k("ctrl+shift+;", "Google Sheets: Insert the current time", "Google Sheets: Chèn giờ hiện tại"),
    k("ctrl+shift+1", "Google Sheets: Format as a decimal number", "Google Sheets: Định dạng số thập phân"),
    k("ctrl+shift+3", "Google Sheets: Format as a date", "Google Sheets: Định dạng ngày"),
    k("ctrl+shift+4", "Google Sheets: Format as currency", "Google Sheets: Định dạng tiền tệ"),
    k("ctrl+shift+5", "Google Sheets: Format as a percentage", "Google Sheets: Định dạng phần trăm"),
    k("shift+f2", "Google Sheets: Insert or edit a note", "Google Sheets: Chèn hoặc sửa ghi chú"),
    k("ctrl+alt+m", "Google Sheets: Insert or edit a comment", "Google Sheets: Chèn hoặc sửa nhận xét"),
    k("ctrl+alt+plus", "Google Sheets: Insert rows or columns (with whole rows or columns selected)", "Google Sheets: Chèn hàng hoặc cột (khi đang chọn cả hàng hoặc cả cột)"),
    ask("ctrl+alt+minus", "Google Sheets: Delete the selected rows or columns", "Google Sheets: Xóa các hàng hoặc cột đang chọn"),
    k("ctrl+alt+9", "Google Sheets: Hide the selected rows", "Google Sheets: Ẩn các hàng đang chọn"),
    k("ctrl+shift+9", "Google Sheets: Unhide rows", "Google Sheets: Hiện lại các hàng bị ẩn"),
    k("ctrl+alt+0", "Google Sheets: Hide the selected columns", "Google Sheets: Ẩn các cột đang chọn"),
    k("ctrl+shift+0", "Google Sheets: Unhide columns", "Google Sheets: Hiện lại các cột bị ẩn"),
    k("shift+f11", "Google Sheets: Insert a new sheet", "Google Sheets: Chèn trang tính mới"),
    k("alt+down", "Google Sheets: Go to the next sheet", "Google Sheets: Chuyển sang trang tính kế tiếp"),
    k("alt+up", "Google Sheets: Go to the previous sheet", "Google Sheets: Chuyển về trang tính trước"),
    k("alt+shift+k", "Google Sheets: Show the list of sheets", "Google Sheets: Hiện danh sách trang tính"),
    k("ctrl+home", "Google Sheets: Move to the beginning of the sheet", "Google Sheets: Về đầu trang tính"),
    k("ctrl+end", "Google Sheets: Move to the end of the sheet", "Google Sheets: Đến cuối trang tính"),
    k("ctrl+backspace", "Google Sheets: Scroll to the active cell", "Google Sheets: Cuộn đến ô đang chọn"),
    k("ctrl+`", "Google Sheets: Show all formulas", "Google Sheets: Hiện tất cả công thức"),
    k("f4", "Google Sheets: Cycle between absolute and relative references in a formula", "Google Sheets: Chuyển giữa tham chiếu tuyệt đối và tương đối trong công thức"),
    k("ctrl+alt+shift+h", "Google Sheets: Open the version history", "Google Sheets: Mở lịch sử phiên bản"),
];

const MAC_GOOGLE_SLIDES: &[Row] = &[
    k("alt+/", "Google Slides: Search the menus for any command", "Google Slides: Tìm một lệnh bất kỳ trong các menu"),
    k("cmd+/", "Google Slides: Show the keyboard shortcuts", "Google Slides: Hiện danh sách phím tắt"),
    k("ctrl+m", "Google Slides: Add a new slide", "Google Slides: Thêm trang trình bày mới"),
    k("cmd+d", "Google Slides: Duplicate the selected slide or object", "Google Slides: Nhân bản trang trình bày hoặc đối tượng đang chọn"),
    k("cmd+enter", "Google Slides: Start presenting from the current slide", "Google Slides: Trình chiếu từ trang hiện tại"),
    k("cmd+shift+enter", "Google Slides: Start presenting from the first slide", "Google Slides: Trình chiếu từ trang đầu tiên"),
    k("cmd+up", "Google Slides: Move the selected slide up, or bring the object forward", "Google Slides: Chuyển trang đang chọn lên, hoặc đưa đối tượng lên một lớp"),
    k("cmd+down", "Google Slides: Move the selected slide down, or send the object backward", "Google Slides: Chuyển trang đang chọn xuống, hoặc đưa đối tượng xuống một lớp"),
    k("cmd+k", "Google Slides: Insert or edit a link", "Google Slides: Chèn hoặc sửa liên kết"),
    k("cmd+f", "Google Slides: Find", "Google Slides: Tìm trong bản trình bày"),
    k("cmd+shift+h", "Google Slides: Find and replace", "Google Slides: Tìm và thay thế"),
    k("cmd+b", "Google Slides: Bold", "Google Slides: In đậm"),
    k("cmd+i", "Google Slides: Italic", "Google Slides: In nghiêng"),
    k("cmd+u", "Google Slides: Underline", "Google Slides: Gạch chân"),
    k("cmd+shift+x", "Google Slides: Strikethrough", "Google Slides: Gạch ngang chữ"),
    k("cmd+shift+period", "Google Slides: Increase the font size", "Google Slides: Tăng cỡ chữ"),
    k("cmd+shift+comma", "Google Slides: Decrease the font size", "Google Slides: Giảm cỡ chữ"),
    k("cmd+\\", "Google Slides: Clear the formatting", "Google Slides: Xóa định dạng"),
    k("cmd+shift+l", "Google Slides: Align left", "Google Slides: Căn trái"),
    k("cmd+shift+e", "Google Slides: Align centre", "Google Slides: Căn giữa"),
    k("cmd+shift+r", "Google Slides: Align right", "Google Slides: Căn phải"),
    k("cmd+shift+7", "Google Slides: Numbered list", "Google Slides: Danh sách đánh số"),
    k("cmd+shift+8", "Google Slides: Bulleted list", "Google Slides: Danh sách dấu đầu dòng"),
    k("cmd+alt+c", "Google Slides: Copy the formatting", "Google Slides: Sao chép định dạng"),
    k("cmd+alt+v", "Google Slides: Paste the formatting", "Google Slides: Dán định dạng"),
    k("cmd+alt+g", "Google Slides: Group the selected objects", "Google Slides: Nhóm các đối tượng đang chọn"),
    k("cmd+alt+shift+g", "Google Slides: Ungroup the selected objects", "Google Slides: Bỏ nhóm các đối tượng đang chọn"),
    k("cmd+alt+m", "Google Slides: Insert a comment", "Google Slides: Chèn nhận xét"),
    k("cmd+alt+shift+s", "Google Slides: Open the speaker notes panel", "Google Slides: Mở khung ghi chú của người thuyết trình"),
    k("cmd+alt+shift+h", "Google Slides: Open the version history", "Google Slides: Mở lịch sử phiên bản"),
];

const WIN_GOOGLE_SLIDES: &[Row] = &[
    k("alt+/", "Google Slides: Search the menus for any command", "Google Slides: Tìm một lệnh bất kỳ trong các menu"),
    k("ctrl+/", "Google Slides: Show the keyboard shortcuts", "Google Slides: Hiện danh sách phím tắt"),
    k("ctrl+m", "Google Slides: Add a new slide", "Google Slides: Thêm trang trình bày mới"),
    k("ctrl+d", "Google Slides: Duplicate the selected slide or object", "Google Slides: Nhân bản trang trình bày hoặc đối tượng đang chọn"),
    k("ctrl+f5", "Google Slides: Start presenting", "Google Slides: Bắt đầu trình chiếu"),
    k("ctrl+up", "Google Slides: Move the selected slide up, or bring the object forward", "Google Slides: Chuyển trang đang chọn lên, hoặc đưa đối tượng lên một lớp"),
    k("ctrl+down", "Google Slides: Move the selected slide down, or send the object backward", "Google Slides: Chuyển trang đang chọn xuống, hoặc đưa đối tượng xuống một lớp"),
    k("ctrl+k", "Google Slides: Insert or edit a link", "Google Slides: Chèn hoặc sửa liên kết"),
    k("ctrl+f", "Google Slides: Find", "Google Slides: Tìm trong bản trình bày"),
    k("ctrl+h", "Google Slides: Find and replace", "Google Slides: Tìm và thay thế"),
    k("ctrl+b", "Google Slides: Bold", "Google Slides: In đậm"),
    k("ctrl+i", "Google Slides: Italic", "Google Slides: In nghiêng"),
    k("ctrl+u", "Google Slides: Underline", "Google Slides: Gạch chân"),
    k("alt+shift+5", "Google Slides: Strikethrough", "Google Slides: Gạch ngang chữ"),
    k("ctrl+shift+period", "Google Slides: Increase the font size", "Google Slides: Tăng cỡ chữ"),
    k("ctrl+shift+comma", "Google Slides: Decrease the font size", "Google Slides: Giảm cỡ chữ"),
    k("ctrl+\\", "Google Slides: Clear the formatting", "Google Slides: Xóa định dạng"),
    k("ctrl+shift+l", "Google Slides: Align left", "Google Slides: Căn trái"),
    k("ctrl+shift+e", "Google Slides: Align centre", "Google Slides: Căn giữa"),
    k("ctrl+shift+r", "Google Slides: Align right", "Google Slides: Căn phải"),
    k("ctrl+shift+7", "Google Slides: Numbered list", "Google Slides: Danh sách đánh số"),
    k("ctrl+shift+8", "Google Slides: Bulleted list", "Google Slides: Danh sách dấu đầu dòng"),
    k("ctrl+alt+c", "Google Slides: Copy the formatting", "Google Slides: Sao chép định dạng"),
    k("ctrl+alt+v", "Google Slides: Paste the formatting", "Google Slides: Dán định dạng"),
    k("ctrl+alt+g", "Google Slides: Group the selected objects", "Google Slides: Nhóm các đối tượng đang chọn"),
    k("ctrl+alt+shift+g", "Google Slides: Ungroup the selected objects", "Google Slides: Bỏ nhóm các đối tượng đang chọn"),
    k("ctrl+alt+m", "Google Slides: Insert a comment", "Google Slides: Chèn nhận xét"),
    k("ctrl+alt+shift+s", "Google Slides: Open the speaker notes panel", "Google Slides: Mở khung ghi chú của người thuyết trình"),
    k("ctrl+alt+shift+h", "Google Slides: Open the version history", "Google Slides: Mở lịch sử phiên bản"),
];

/// The same keys on both platforms. They are single keys, so they only work
/// while the page (not a text box) has focus; elsewhere they type a letter.
const YOUTUBE: &[Row] = &[
    k("k", "YouTube: Play or pause the video [not while typing in a text box]", "YouTube: Phát hoặc tạm dừng video [không dùng khi đang gõ trong ô nhập]"),
    k("j", "YouTube: Go back 10 seconds [not while typing in a text box]", "YouTube: Tua lùi 10 giây [không dùng khi đang gõ trong ô nhập]"),
    k("l", "YouTube: Go forward 10 seconds [not while typing in a text box]", "YouTube: Tua tới 10 giây [không dùng khi đang gõ trong ô nhập]"),
    k("m", "YouTube: Mute or unmute the video [not while typing in a text box]", "YouTube: Tắt hoặc bật tiếng video [không dùng khi đang gõ trong ô nhập]"),
    k("f", "YouTube: Enter or leave full screen [not while typing in a text box]", "YouTube: Bật hoặc tắt toàn màn hình [không dùng khi đang gõ trong ô nhập]"),
    k("c", "YouTube: Turn captions on or off [not while typing in a text box]", "YouTube: Bật hoặc tắt phụ đề [không dùng khi đang gõ trong ô nhập]"),
    k("i", "YouTube: Open the miniplayer [not while typing in a text box]", "YouTube: Mở trình phát thu nhỏ [không dùng khi đang gõ trong ô nhập]"),
    k("slash", "YouTube: Go to the search box", "YouTube: Chuyển đến ô tìm kiếm"),
    k("shift+n", "YouTube: Next video [not while typing in a text box]", "YouTube: Video kế tiếp [không dùng khi đang gõ trong ô nhập]"),
    k("shift+p", "YouTube: Previous video, in a playlist [not while typing in a text box]", "YouTube: Video trước, trong danh sách phát [không dùng khi đang gõ trong ô nhập]"),
    k("0", "YouTube: Go to the start of the video [not while typing in a text box]", "YouTube: Về đầu video [không dùng khi đang gõ trong ô nhập]"),
    k("5", "YouTube: Go to the middle of the video (1 to 9 jump to 10% to 90%) [not while typing in a text box]", "YouTube: Đến giữa video (1 đến 9 nhảy đến 10% đến 90%) [không dùng khi đang gõ trong ô nhập]"),
    k("shift+period", "YouTube: Speed up playback [not while typing in a text box]", "YouTube: Tăng tốc độ phát [không dùng khi đang gõ trong ô nhập]"),
    k("shift+comma", "YouTube: Slow down playback [not while typing in a text box]", "YouTube: Giảm tốc độ phát [không dùng khi đang gõ trong ô nhập]"),
];

/// The same keys on both platforms. They work only after "Enable keyboard
/// shortcuts" is turned on in Google Calendar's settings.
const GOOGLE_CALENDAR: &[Row] = &[
    k("c", "Google Calendar: Create an event [only with keyboard shortcuts turned on in its settings]", "Google Calendar: Tạo sự kiện [chỉ khi đã bật phím tắt trong cài đặt]"),
    k("t", "Google Calendar: Go to today [only with keyboard shortcuts turned on in its settings]", "Google Calendar: Đi đến hôm nay [chỉ khi đã bật phím tắt trong cài đặt]"),
    k("j", "Google Calendar: Next period [only with keyboard shortcuts turned on in its settings]", "Google Calendar: Khoảng thời gian kế tiếp [chỉ khi đã bật phím tắt trong cài đặt]"),
    k("k", "Google Calendar: Previous period [only with keyboard shortcuts turned on in its settings]", "Google Calendar: Khoảng thời gian trước [chỉ khi đã bật phím tắt trong cài đặt]"),
    k("d", "Google Calendar: Day view [only with keyboard shortcuts turned on in its settings]", "Google Calendar: Xem theo ngày [chỉ khi đã bật phím tắt trong cài đặt]"),
    k("w", "Google Calendar: Week view [only with keyboard shortcuts turned on in its settings]", "Google Calendar: Xem theo tuần [chỉ khi đã bật phím tắt trong cài đặt]"),
    k("m", "Google Calendar: Month view [only with keyboard shortcuts turned on in its settings]", "Google Calendar: Xem theo tháng [chỉ khi đã bật phím tắt trong cài đặt]"),
    k("g", "Google Calendar: Go to a specific date [only with keyboard shortcuts turned on in its settings]", "Google Calendar: Đi đến một ngày cụ thể [chỉ khi đã bật phím tắt trong cài đặt]"),
    k("slash", "Google Calendar: Go to the search box [only with keyboard shortcuts turned on in its settings]", "Google Calendar: Chuyển đến ô tìm kiếm [chỉ khi đã bật phím tắt trong cài đặt]"),
    k("e", "Google Calendar: See the details of the selected event [only with keyboard shortcuts turned on in its settings]", "Google Calendar: Xem chi tiết sự kiện đang chọn [chỉ khi đã bật phím tắt trong cài đặt]"),
    k("r", "Google Calendar: Refresh [only with keyboard shortcuts turned on in its settings]", "Google Calendar: Làm mới lịch [chỉ khi đã bật phím tắt trong cài đặt]"),
];

const MAC_GITHUB: &[Row] = &[
    k("slash", "GitHub: Focus the search bar [not while typing in a text box]", "GitHub: Chuyển đến thanh tìm kiếm [không dùng khi đang gõ trong ô nhập]"),
    k("t", "GitHub: Open the file finder, in a repository [not while typing in a text box]", "GitHub: Mở trình tìm tệp, trong một kho mã [không dùng khi đang gõ trong ô nhập]"),
    k("w", "GitHub: Switch branch or tag, in a repository [not while typing in a text box]", "GitHub: Chuyển nhánh hoặc thẻ, trong một kho mã [không dùng khi đang gõ trong ô nhập]"),
    k("l", "GitHub: Jump to a line, in a file [not while typing in a text box]", "GitHub: Nhảy đến một dòng, trong một tệp [không dùng khi đang gõ trong ô nhập]"),
    k("b", "GitHub: Open the blame view, in a file [not while typing in a text box]", "GitHub: Mở chế độ xem blame, trong một tệp [không dùng khi đang gõ trong ô nhập]"),
    k("y", "GitHub: Turn the address into a permanent link, in a file [not while typing in a text box]", "GitHub: Đổi địa chỉ thành liên kết cố định, trong một tệp [không dùng khi đang gõ trong ô nhập]"),
    k("e", "GitHub: Edit the file being viewed [not while typing in a text box]", "GitHub: Sửa tệp đang xem [không dùng khi đang gõ trong ô nhập]"),
    k("period", "GitHub: Open the repository or pull request in the github.dev editor [not while typing in a text box]", "GitHub: Mở kho mã hoặc pull request trong trình soạn thảo github.dev [không dùng khi đang gõ trong ô nhập]"),
    k("c", "GitHub: Create an issue, in an issue list [not while typing in a text box]", "GitHub: Tạo issue, trong danh sách issue [không dùng khi đang gõ trong ô nhập]"),
    ask("cmd+enter", "GitHub: Submit the comment being written", "GitHub: Gửi bình luận đang soạn"),
    k("cmd+shift+p", "GitHub: Switch between the Write and Preview tabs of a comment", "GitHub: Chuyển giữa thẻ Write và Preview của bình luận"),
    k("cmd+b", "GitHub: Bold, in a comment", "GitHub: In đậm, trong bình luận"),
    k("cmd+i", "GitHub: Italic, in a comment", "GitHub: In nghiêng, trong bình luận"),
    k("cmd+e", "GitHub: Inline code, in a comment", "GitHub: Mã trong dòng, trong bình luận"),
    k("cmd+k", "GitHub: Insert a link, in a comment", "GitHub: Chèn liên kết, trong bình luận"),
];

const WIN_GITHUB: &[Row] = &[
    k("slash", "GitHub: Focus the search bar [not while typing in a text box]", "GitHub: Chuyển đến thanh tìm kiếm [không dùng khi đang gõ trong ô nhập]"),
    k("t", "GitHub: Open the file finder, in a repository [not while typing in a text box]", "GitHub: Mở trình tìm tệp, trong một kho mã [không dùng khi đang gõ trong ô nhập]"),
    k("w", "GitHub: Switch branch or tag, in a repository [not while typing in a text box]", "GitHub: Chuyển nhánh hoặc thẻ, trong một kho mã [không dùng khi đang gõ trong ô nhập]"),
    k("l", "GitHub: Jump to a line, in a file [not while typing in a text box]", "GitHub: Nhảy đến một dòng, trong một tệp [không dùng khi đang gõ trong ô nhập]"),
    k("b", "GitHub: Open the blame view, in a file [not while typing in a text box]", "GitHub: Mở chế độ xem blame, trong một tệp [không dùng khi đang gõ trong ô nhập]"),
    k("y", "GitHub: Turn the address into a permanent link, in a file [not while typing in a text box]", "GitHub: Đổi địa chỉ thành liên kết cố định, trong một tệp [không dùng khi đang gõ trong ô nhập]"),
    k("e", "GitHub: Edit the file being viewed [not while typing in a text box]", "GitHub: Sửa tệp đang xem [không dùng khi đang gõ trong ô nhập]"),
    k("period", "GitHub: Open the repository or pull request in the github.dev editor [not while typing in a text box]", "GitHub: Mở kho mã hoặc pull request trong trình soạn thảo github.dev [không dùng khi đang gõ trong ô nhập]"),
    k("c", "GitHub: Create an issue, in an issue list [not while typing in a text box]", "GitHub: Tạo issue, trong danh sách issue [không dùng khi đang gõ trong ô nhập]"),
    ask("ctrl+enter", "GitHub: Submit the comment being written", "GitHub: Gửi bình luận đang soạn"),
    k("ctrl+shift+p", "GitHub: Switch between the Write and Preview tabs of a comment", "GitHub: Chuyển giữa thẻ Write và Preview của bình luận"),
    k("ctrl+b", "GitHub: Bold, in a comment", "GitHub: In đậm, trong bình luận"),
    k("ctrl+i", "GitHub: Italic, in a comment", "GitHub: In nghiêng, trong bình luận"),
    k("ctrl+e", "GitHub: Inline code, in a comment", "GitHub: Mã trong dòng, trong bình luận"),
    k("ctrl+k", "GitHub: Insert a link, in a comment", "GitHub: Chèn liên kết, trong bình luận"),
];

/// Product names as they appear in window titles, in English and (where
/// Google translates the name) in Vietnamese.
const WEB_APPS: &[WebApp] = &[
    WebApp { titles: &["Gmail"], leads: false, mac: MAC_GMAIL, windows: WIN_GMAIL },
    WebApp { titles: &["Google Docs", "Google Tài liệu"], leads: false, mac: MAC_GOOGLE_DOCS, windows: WIN_GOOGLE_DOCS },
    WebApp { titles: &["Google Sheets", "Google Trang tính"], leads: false, mac: MAC_GOOGLE_SHEETS, windows: WIN_GOOGLE_SHEETS },
    WebApp { titles: &["Google Slides", "Google Trang trình bày"], leads: false, mac: MAC_GOOGLE_SLIDES, windows: WIN_GOOGLE_SLIDES },
    WebApp { titles: &["YouTube"], leads: false, mac: YOUTUBE, windows: YOUTUBE },
    WebApp { titles: &["Google Calendar", "Lịch Google"], leads: true, mac: GOOGLE_CALENDAR, windows: GOOGLE_CALENDAR },
    WebApp { titles: &["GitHub"], leads: false, mac: MAC_GITHUB, windows: WIN_GITHUB },
    WebApp { titles: &["Figma"], leads: false, mac: MAC_FIGMA, windows: WIN_FIGMA },
];

#[cfg(test)]
mod tests {
    use onthefly_types::{AppShortcut, KnownShortcut, ShortcutSource};

    use super::*;
    use crate::shortcuts::{CATALOG_UNFILTERED_MAX, MAX_ACTION_CHARS, MAX_RESULTS, merge};

    /// `(keys, English, Vietnamese)`.
    type Text = (&'static str, &'static str, &'static str);

    fn row(e: &Entry) -> Text {
        (e.keys, e.en, e.vi)
    }

    /// Every list in the file, with a name for failure messages.
    fn all_lists() -> Vec<(String, Vec<Text>)> {
        let mut out = Vec::new();
        for (platform, apps) in [("macOS", MAC_APPS), ("Windows", WINDOWS_APPS)] {
            for app in apps {
                let rows = app.lists.iter().flat_map(|l| l.iter().map(row)).collect();
                out.push((format!("{platform}/{}", app.names[0]), rows));
            }
        }
        for web in WEB_APPS {
            out.push((format!("web/{}/mac", web.titles[0]), web.mac.iter().map(row).collect()));
            out.push((format!("web/{}/windows", web.titles[0]), web.windows.iter().map(row).collect()));
        }
        out
    }

    #[test]
    fn every_entry_is_well_formed() {
        let lists = all_lists();
        assert!(lists.len() > 50);
        for (name, rows) in &lists {
            assert!(!rows.is_empty(), "{name} is empty");
            for (keys, en, vi) in rows {
                assert!(keys::parse_combo(keys).is_ok(), "{name}: {keys} does not parse");
                assert_eq!(*keys, keys.to_lowercase().trim(), "{name}: {keys} is not tidy");
                assert!(keys.chars().count() <= 40, "{name}: {keys}");
                for text in [en, vi] {
                    assert!(!text.trim().is_empty(), "{name}: {keys} has no action text");
                    assert_eq!(*text, text.trim(), "{name}: {keys}");
                    assert!(!text.chars().any(char::is_control), "{name}: {keys}: {text:?}");
                    assert!(text.chars().count() <= MAX_ACTION_CHARS, "{name}: {keys} is too long: {text}");
                    assert!(!text.contains('⏎'), "{name}: {keys}");
                }
                assert!(en.is_ascii(), "{name}: {keys}: English text has non-ASCII characters: {en}");
                assert_ne!(en, vi, "{name}: {keys} is not translated");
            }
        }
    }

    #[test]
    fn no_app_lists_the_same_keys_twice() {
        for (name, rows) in all_lists() {
            let mut seen: Vec<Chord> = Vec::new();
            for (keys, _, _) in rows {
                let c = chord(keys).unwrap();
                assert!(!seen.contains(&c), "{name}: {keys} listed twice");
                seen.push(c);
            }
        }
    }

    #[test]
    fn keys_are_written_for_their_platform() {
        for (name, rows) in all_lists() {
            for (keys, _, _) in rows {
                let (mask, key) = chord(keys).unwrap();
                if name.starts_with("Windows/") || name.ends_with("/windows") {
                    // No Windows-key chords in app lists, and the four
                    // punctuation keys with fixed codes are written by name.
                    assert_eq!(mask & 1, 0, "{name}: {keys} uses the Windows key");
                    assert!(!keys.ends_with("+=") && !keys.ends_with("+-"), "{name}: {keys}");
                }
                // A bare Delete or Backspace is never offered as a shortcut.
                assert!(!(mask == 0 && matches!(key, Key::Delete | Key::Backspace)), "{name}: {keys}");
            }
        }
    }

    #[test]
    fn apps_are_found_by_the_names_backends_report() {
        let has = |platform, app: &str| !entries(platform, app, "").is_empty();
        for app in [
            "Finder", "Safari", "Google Chrome", "Microsoft Edge", "Firefox", "Arc", "Mail", "Notes", "Messages",
            "Calendar", "Preview", "TextEdit", "Terminal", "System Settings", "Pages", "Numbers", "Keynote",
            "Microsoft Word", "Microsoft Excel", "Microsoft PowerPoint", "Microsoft Outlook", "Code",
            "Visual Studio Code", "Xcode", "Slack", "zoom.us", "Microsoft Teams", "Spotify", "Notion", "Figma",
        ] {
            assert!(has(Platform::MacOs, app), "macOS: {app}");
        }
        for app in [
            "explorer", "chrome", "msedge", "firefox", "notepad", "WindowsTerminal", "WINWORD", "EXCEL", "POWERPNT",
            "OUTLOOK", "olk", "Code", "slack", "Zoom", "ms-teams", "Spotify", "Telegram", "Notion", "Figma",
        ] {
            assert!(has(Platform::Windows, app), "Windows: {app}");
        }
        for app in ["", "Some Unknown App", "Sticky Notes", "Chromium", "OnTheFly"] {
            assert!(!has(Platform::MacOs, app) && !has(Platform::Windows, app), "{app:?}");
        }
        assert!(!has(Platform::Other, "Google Chrome"));
        // macOS apps are not offered on Windows and the other way round.
        assert!(!has(Platform::Windows, "Finder") && !has(Platform::MacOs, "explorer"));
    }

    #[test]
    fn web_apps_are_recognised_by_a_whole_part_of_the_title() {
        let first = |platform, app: &str, title: &str| entries(platform, app, title).first().map(|e| e.en);
        let table: &[(&str, &str, Option<&str>)] = &[
            ("chrome", "Inbox (3) - someone@example.com - Gmail - Google Chrome", Some("Gmail: ")),
            ("msedge", "Budget 2026 - Google Sheets - Personal - Microsoft Edge", Some("Google Sheets: ")),
            ("firefox", "Kế hoạch - Google Tài liệu \u{2014} Mozilla Firefox", Some("Google Docs: ")),
            ("chrome", "Báo cáo - Google Trang trình bày - Google Chrome", Some("Google Slides: ")),
            ("chrome", "(2) Some video - YouTube - Google Chrome", Some("YouTube: ")),
            ("chrome", "Google Calendar - Week of 20 December 2026 - Google Chrome", Some("Google Calendar: ")),
            ("chrome", "Issues \u{b7} owner/repo \u{b7} GitHub - Google Chrome", Some("GitHub: ")),
            ("chrome", "Landing page \u{2013} Figma - Google Chrome", Some("Open the actions menu")),
            // Not the product itself: only a mention of it.
            ("chrome", "gmail - Google Search - Google Chrome", None),
            ("chrome", "Some song - YouTube Music - Google Chrome", None),
            ("chrome", "How to use Google Docs offline - Google Chrome", None),
            ("chrome", "Meeting notes - Google Calendar - Google Search - Google Chrome", None),
            ("chrome", "", None),
            // A page that is nothing but the product.
            ("msedge", "YouTube - Microsoft\u{200b} Edge", Some("YouTube: ")),
        ];
        for (app, title, want) in table {
            let got = first(Platform::Windows, app, title).unwrap();
            match want {
                Some(prefix) => assert!(got.starts_with(prefix), "{title:?}: got {got:?}"),
                None => assert!(!got.contains(": "), "{title:?}: got {got:?}"),
            }
        }
        // Only in a browser: a document with that name in another app is not Gmail.
        assert!(entries(Platform::Windows, "WINWORD", "Notes - Gmail").iter().all(|e| !e.en.starts_with("Gmail")));
        assert!(entries(Platform::Windows, "Some Unknown App", "Inbox - Gmail").is_empty());
        // Safari reports the page title alone.
        assert!(first(Platform::MacOs, "Safari", "Inbox - Gmail").unwrap().starts_with("Gmail: "));

        // The page's keys win over the browser's: one entry per combination.
        let docs = entries(Platform::Windows, "chrome", "Plan - Google Docs - Google Chrome");
        let ctrl_h: Vec<&str> = docs.iter().filter(|e| e.keys == "ctrl+h").map(|e| e.en).collect();
        assert_eq!(ctrl_h, vec!["Google Docs: Find and replace"]);
        assert!(docs.iter().any(|e| e.keys == "ctrl+t"), "the browser's own shortcuts follow");
    }

    fn live(keys: &str, action: &str) -> AppShortcut {
        AppShortcut { keys: keys.into(), action: action.into() }
    }

    fn of(list: &[KnownShortcut], source: ShortcutSource) -> Vec<(&str, &str)> {
        list.iter().filter(|k| k.source == source).map(|k| (k.keys.as_str(), k.action.as_str())).collect()
    }

    #[test]
    fn merge_offers_the_catalogue_between_the_app_and_the_system() {
        // Chrome on Windows has no menus to read: the catalogue is all there is.
        let (list, _) = merge("chrome", "", vec![], &[], Platform::Windows, Lang::En, Some("incognito"));
        assert_eq!(of(&list, ShortcutSource::Catalog), vec![("ctrl+shift+n", "Open a new Incognito window")]);
        assert_eq!(list.len(), 1);

        // Order: the app's menus, then the catalogue, then the system.
        let menus = vec![live("ctrl+shift+n", "File > New Incognito window"), live("ctrl+t", "File > New tab")];
        let (list, truncated) = merge("chrome", "", menus.clone(), &[], Platform::Windows, Lang::En, None);
        assert!(truncated, "Chrome's list and the system's do not fit in one answer");
        assert_eq!(list.len(), MAX_RESULTS);
        let rank = |s: &ShortcutSource| match s {
            ShortcutSource::User => 0,
            ShortcutSource::App => 1,
            ShortcutSource::Catalog => 2,
            ShortcutSource::System => 3,
        };
        let order: Vec<u8> = list.iter().map(|k| rank(&k.source)).collect();
        let mut sorted = order.clone();
        sorted.sort_unstable();
        assert_eq!(order, sorted);
        // Without a query the catalogue leaves room for the system's shortcuts.
        assert_eq!(of(&list, ShortcutSource::Catalog).len(), CATALOG_UNFILTERED_MAX);
        assert!(of(&list, ShortcutSource::System).contains(&("alt+tab", "Switch to the next window")));

        // What the menus list is the truth: the catalogue does not repeat
        // those keys, however the menus spell them.
        let (list, _) = merge("chrome", "", menus, &[], Platform::Windows, Lang::En, Some("incognito"));
        assert_eq!(of(&list, ShortcutSource::App), vec![("ctrl+shift+n", "File > New Incognito window")]);
        assert!(of(&list, ShortcutSource::Catalog).is_empty());
        let odd = vec![live("shift+control+n", "Something this build of Chrome does instead")];
        let (list, _) = merge("chrome", "", odd, &[], Platform::Windows, Lang::En, Some("incognito"));
        assert!(list.is_empty(), "the catalogue's claim about those keys is not offered");

        // An unknown app gets nothing from the catalogue.
        let (list, _) = merge("Some Unknown App", "", vec![], &[], Platform::Windows, Lang::En, None);
        assert!(of(&list, ShortcutSource::Catalog).is_empty());
        assert!(!of(&list, ShortcutSource::System).is_empty());
    }

    #[test]
    fn the_system_table_does_not_repeat_keys_the_catalogue_explains() {
        // In Finder cmd+w closes a window like anywhere else, but cmd+up is
        // "enclosing folder", not "start of the document".
        let (list, _) = merge("Finder", "", vec![], &[], Platform::MacOs, Lang::En, Some("document"));
        assert!(!list.iter().any(|k| k.keys == "cmd+up"), "{list:?}");
        let (list, _) = merge("Finder", "", vec![], &[], Platform::MacOs, Lang::En, Some("folder contains"));
        assert_eq!(of(&list, ShortcutSource::Catalog).len(), 1);
        // In an app the catalogue does not know, the system's meaning stands.
        let (list, _) = merge("Some Unknown App", "", vec![], &[], Platform::MacOs, Lang::En, Some("start document"));
        assert_eq!(of(&list, ShortcutSource::System).len(), 1);
    }

    #[test]
    fn queries_search_every_source_in_both_languages() {
        let menus = vec![live("cmd+alt+i", "View > Developer > Developer Tools")];
        let custom = [onthefly_types::CustomShortcut {
            app: "Google Chrome".into(),
            keys: "ctrl+alt+d".into(),
            action: "My developer macro".into(),
        }];
        let (list, _) = merge("Google Chrome", "", menus, &custom, Platform::MacOs, Lang::En, Some("DEVELOPER"));
        assert_eq!(of(&list, ShortcutSource::User).len(), 1);
        assert_eq!(of(&list, ShortcutSource::App).len(), 1);
        assert!(of(&list, ShortcutSource::Catalog).is_empty(), "cmd+alt+i is already there from the menus");

        // Vietnamese, typed without diacritics and in any case.
        let (list, _) = merge("chrome", "", vec![], &[], Platform::Windows, Lang::Vi, Some("CUA SO AN DANH"));
        assert_eq!(of(&list, ShortcutSource::Catalog), vec![("ctrl+shift+n", "Mở cửa sổ ẩn danh mới")]);
        let (list, _) = merge("chrome", "", vec![], &[], Platform::Windows, Lang::Vi, Some("thẻ đóng"));
        assert!(of(&list, ShortcutSource::Catalog).contains(&("ctrl+w", "Đóng thẻ hiện tại")));
        // One query across the catalogue and the system table.
        let (list, _) = merge("explorer", "", vec![], &[], Platform::Windows, Lang::Vi, Some("thu muc"));
        assert!(of(&list, ShortcutSource::Catalog).contains(&("ctrl+shift+n", "Tạo thư mục mới")));
        let (list, _) = merge("explorer", "", vec![], &[], Platform::Windows, Lang::Vi, Some("cua so"));
        assert!(!of(&list, ShortcutSource::Catalog).is_empty() && !of(&list, ShortcutSource::System).is_empty());
        // English words do not find Vietnamese entries and the other way round.
        let (list, _) = merge("chrome", "", vec![], &[], Platform::Windows, Lang::Vi, Some("incognito"));
        assert!(list.is_empty());

        // A web app is searched by its name, in a browser window that shows it.
        let title = "Inbox - someone@example.com - Gmail - Google Chrome";
        let (list, truncated) = merge("chrome", title, vec![], &[], Platform::Windows, Lang::Vi, Some("gmail gui"));
        assert_eq!(of(&list, ShortcutSource::Catalog), vec![("ctrl+enter", "Gmail: Gửi thư đang soạn")]);
        assert!(!truncated);
        let (list, _) = merge("chrome", "Somewhere else", vec![], &[], Platform::Windows, Lang::Vi, Some("gmail"));
        assert!(list.is_empty());
    }

    #[test]
    fn a_long_catalogue_shows_the_page_first_and_still_leaves_room() {
        let title = "Plan - Google Docs - Google Chrome";
        let (list, truncated) = merge("chrome", title, vec![], &[], Platform::Windows, Lang::En, None);
        assert!(truncated);
        assert_eq!(list.len(), MAX_RESULTS);
        let catalogue = of(&list, ShortcutSource::Catalog);
        assert_eq!(catalogue.len(), CATALOG_UNFILTERED_MAX);
        assert!(catalogue[0].1.starts_with("Google Docs: "), "the page comes before the browser");
        assert_eq!(of(&list, ShortcutSource::System).len(), MAX_RESULTS - CATALOG_UNFILTERED_MAX);
        // With a query nothing is held back for other sources.
        let (list, truncated) = merge("chrome", title, vec![], &[], Platform::Windows, Lang::En, Some("google docs"));
        assert_eq!(list.len(), WIN_GOOGLE_DOCS.len());
        assert!(list.len() > CATALOG_UNFILTERED_MAX && !truncated);
    }

    #[test]
    fn risky_entries_say_what_they_do() {
        // Every entry the risk rules would stop for approval reads as what it is.
        for (name, rows) in all_lists() {
            let platform = if name.starts_with("Windows/") || name.ends_with("/windows") {
                Platform::Windows
            } else {
                Platform::MacOs
            };
            for (keys, en, _) in rows {
                let Some(kind) = risk::chord_risk(keys, platform) else { continue };
                let lower = en.to_lowercase();
                let plain = match kind {
                    risk::ChordKind::Delete => ["delet", "trash", "clear", "scroll to the active cell"].iter().any(|w| lower.contains(w)),
                    // cmd/ctrl+enter: sends in mail and chat, but is a plain
                    // editing key in the apps listed here.
                    risk::ChordKind::Send => ["send", "submit", "insert a", "slideshow", "present", "fill"].iter().any(|w| lower.contains(w)),
                    _ => false,
                };
                assert!(plain, "{name}: {keys} is a risky chord ({kind:?}) described as {en:?}");
            }
        }
    }
    // ------------------------------------------------ entries that ask first

    use crate::text::Reason;
    use onthefly_types::{Action, ConfirmMode};

    /// What the risk rules say about `action` with `held` down, in `app`
    /// with this window title, built the way the guard builds it.
    fn verdict(
        platform: Platform,
        app: &str,
        title: Option<&str>,
        action: &Action,
        held: &risk::Held,
    ) -> Option<risk::Risk> {
        let chords = risk::chords(action, held);
        let read = title.filter(|_| needs_title(platform, app, &chords));
        let listed = consequence(platform, app, read, &chords);
        risk::assess(&risk::Context {
            action,
            model_risky: false,
            mode: ConfirmMode::RiskyOnly,
            platform,
            app,
            targets: &[],
            focused: None,
            held,
            listed: listed.as_ref(),
            takes_money: None,
        })
    }

    /// The entry the user is asked about, if the listed-shortcut rule fired.
    fn asked_about(risk: Option<risk::Risk>) -> Option<(Entry, Scope)> {
        match risk {
            Some(risk::Risk { rule: risk::Rule::ListedShortcut, reason: Reason::Shortcut(entry, scope, _) }) => {
                Some((entry, scope))
            }
            _ => None,
        }
    }

    fn press(keys: &str) -> Action {
        Action::Key { combo: keys.into() }
    }

    /// The same chord pressed the long way: every way of holding the
    /// modifiers first and then giving the key on its own.
    fn held_ways(keys: &str) -> Vec<(risk::Held, Action)> {
        let combo = keys::parse_combo(keys).unwrap();
        let name = keys.rsplit('+').next().unwrap().to_string();
        let held = risk::Held { modifiers: combo.modifiers.clone(), keys: vec![], button: false };
        let mut ways = vec![
            (held.clone(), Action::Key { combo: name.clone() }),
            (held.clone(), Action::KeyDown { key: name }),
            // Naming a held modifier again changes nothing.
            (held, press(keys)),
        ];
        // The other way round: the key is down, the last modifier follows.
        if let Some((last, rest)) = combo.modifiers.split_last() {
            let name = match last {
                keys::Modifier::Cmd => "cmd",
                keys::Modifier::Ctrl => "ctrl",
                keys::Modifier::Alt => "alt",
                keys::Modifier::Shift => "shift",
            };
            let held = risk::Held { modifiers: rest.to_vec(), keys: vec![combo.key], button: false };
            ways.push((held, Action::KeyDown { key: name.into() }));
        }
        ways
    }

    const UNRELATED_APP: &str = "Calculator";

    #[test]
    fn every_marked_entry_asks_in_its_app_and_nowhere_else() {
        let free = risk::Held::default();
        let (mut marked_seen, mut plain_seen) = (0, 0);
        for (platform, apps) in [(Platform::MacOs, MAC_APPS), (Platform::Windows, WINDOWS_APPS)] {
            assert!(!apps.iter().any(|a| a.names.iter().any(|n| risk::same_app(n, UNRELATED_APP))));
            for app in apps {
                for name in app.names {
                    for entry in entries(platform, name, "") {
                        let what = format!("{platform:?}/{name}: {} ({})", entry.keys, entry.en);
                        let here = asked_about(verdict(platform, name, None, &press(entry.keys), &free));
                        let elsewhere = asked_about(verdict(platform, UNRELATED_APP, None, &press(entry.keys), &free));
                        assert_eq!(elsewhere, None, "{what} in an unrelated app");
                        if entry.asks {
                            marked_seen += 1;
                            assert_eq!(here, Some((entry, Scope::App)), "{what}");
                            // Asking is a risky verdict whatever the mode.
                            for (held, action) in held_ways(entry.keys) {
                                let got = asked_about(verdict(platform, name, None, &action, &held));
                                assert_eq!(got, Some((entry, Scope::App)), "{what} as {action:?} holding {held:?}");
                                let got = asked_about(verdict(platform, UNRELATED_APP, None, &action, &held));
                                assert_eq!(got, None, "{what} as {action:?} holding {held:?} in an unrelated app");
                            }
                            // One more modifier held is another chord.
                            let extra = keys::Modifier::Ctrl;
                            let combo = keys::parse_combo(entry.keys).unwrap();
                            if !combo.modifiers.contains(&extra) {
                                let held = risk::Held { modifiers: vec![extra], keys: vec![], button: false };
                                let other = chord(&format!("ctrl+{}", entry.keys)).unwrap();
                                let also_marked = consequence(platform, name, None, &[other]).is_some();
                                let got = asked_about(verdict(platform, name, None, &press(entry.keys), &held));
                                assert_eq!(got.is_some(), also_marked, "{what} holding ctrl as well");
                            }
                        } else {
                            plain_seen += 1;
                            assert_eq!(here, None, "{what} is not marked");
                        }
                    }
                }
            }
        }
        assert!(marked_seen > 100 && plain_seen > 1000, "{marked_seen} marked, {plain_seen} plain");
    }

    #[test]
    fn marked_system_shortcuts_ask_in_any_app() {
        for platform in [Platform::MacOs, Platform::Windows] {
            let marked: Vec<_> = crate::text::system_shortcuts(platform).iter().filter(|s| s.asks).collect();
            assert!(!marked.is_empty());
            for s in marked {
                for app in [UNRELATED_APP, "Safari", "Notepad", ""] {
                    let got = asked_about(verdict(platform, app, None, &press(s.keys), &risk::Held::default()));
                    assert_eq!(got, Some((s.entry(), Scope::App)), "{platform:?} {} in {app:?}", s.keys);
                }
            }
        }
    }

    /// A window title a browser would show for this site.
    fn title_of(web: &WebApp) -> String {
        if web.leads { format!("{} - Week of 3 March - Google Chrome", web.titles[0]) } else { format!("Inbox (3) - {} - Google Chrome", web.titles[0]) }
    }

    #[test]
    fn a_marked_site_entry_asks_on_that_site_only() {
        let free = risk::Held::default();
        let other_site = Some("Example Domain - Google Chrome");
        let mut seen = 0;
        for (platform, browsers) in [(Platform::MacOs, ["Google Chrome", "Safari"]), (Platform::Windows, ["chrome", "msedge"])] {
            for web in WEB_APPS {
                let title = title_of(web);
                for entry in web.list(platform).iter().filter(|e| e.asks) {
                    seen += 1;
                    let c = [chord(entry.keys).unwrap()];
                    for browser in browsers {
                        let what = format!("{platform:?}/{browser}: {} ({})", entry.keys, entry.en);
                        assert!(needs_title(platform, browser, &c), "{what}");
                        let on_site = asked_about(verdict(platform, browser, Some(&title), &press(entry.keys), &free));
                        assert_eq!(on_site, Some((*entry, Scope::Site)), "{what} on {title:?}");
                        for (held, action) in held_ways(entry.keys) {
                            let got = asked_about(verdict(platform, browser, Some(&title), &action, &held));
                            assert_eq!(got, Some((*entry, Scope::Site)), "{what} as {action:?} holding {held:?}");
                        }
                        // The same keys on another site: this rule is silent.
                        let off_site = verdict(platform, browser, other_site, &press(entry.keys), &free);
                        assert_eq!(asked_about(off_site.clone()), None, "{what} on another site");
                        // Whatever asked before this rule existed still asks.
                        let before = risk::chord_risk(entry.keys, platform).is_some();
                        assert_eq!(off_site.is_some(), before, "{what} on another site");
                        // A title that could not be read: asks, one way or the other.
                        let unknown = verdict(platform, browser, Some(""), &press(entry.keys), &free);
                        assert!(unknown.is_some(), "{what} with no title");
                        if !before {
                            assert_eq!(asked_about(unknown).map(|(_, scope)| scope), Some(Scope::UnknownSite), "{what}");
                        }
                    }
                    // Outside a browser the title is not even read.
                    assert!(!needs_title(platform, "Notes", &c));
                    let got = asked_about(verdict(platform, "Notes", Some(&title), &press(entry.keys), &free));
                    assert_eq!(got, None, "{} in an app that is not a browser", entry.keys);
                }
            }
            // A chord no site marks never costs a title read.
            for keys in ["cmd+b", "ctrl+b", "c", "j", "enter", "cmd+w", "ctrl+w", "cmd+c", "ctrl+v"] {
                assert!(!needs_title(platform, browsers[0], &[chord(keys).unwrap()]), "{keys}");
            }
            assert!(!needs_title(platform, browsers[0], &[]));
        }
        assert!(seen >= 8, "{seen}");
        // The chords that cost a title read, in full.
        for (platform, want) in [
            (Platform::MacOs, vec!["cmd+enter", "e", "cmd+alt+minus"]),
            (Platform::Windows, vec!["ctrl+enter", "e", "ctrl+alt+minus"]),
        ] {
            let mut got: Vec<&str> = Vec::new();
            for e in WEB_APPS.iter().flat_map(|w| w.list(platform)).filter(|e| e.asks) {
                if !got.contains(&e.keys) {
                    got.push(e.keys);
                }
            }
            assert_eq!(got, want, "{platform:?}");
        }
    }

    #[test]
    fn a_site_entry_names_its_site() {
        // The reason shown for a site entry takes the site's name from the
        // start of the entry's own text.
        for web in WEB_APPS {
            for e in web.mac.iter().chain(web.windows).filter(|e| e.asks) {
                for text in [e.en, e.vi] {
                    let (site, what) = text.split_once(": ").unwrap_or_else(|| panic!("{text:?} names no site"));
                    assert!(web.titles.iter().any(|t| fold(t) == fold(site)), "{text:?}");
                    assert!(!what.is_empty());
                }
            }
        }
    }

    /// Words that say an entry has consequences. An entry (or system
    /// shortcut) whose English text has one must be marked, be stopped by
    /// the chord rules already, or be named in [`MARK_EXCEPTIONS`].
    const MARK_WORDS: &[&str] = &[
        "send", "submit", "post ", "publish", "delete", "trash", "erase", "archive", "junk", "spam", "end call",
        "end the call", "end or leave", "leave", "hang up", "decline", "accept", "admit", "join", "huddle", "record",
        "share", "sharing", "mute all", "mute everyone", "unmute everyone", "microphone", "camera", "quit", "exit",
        "log out", "sign out", "close all", "eject", "stop", "interrupt", "kill", "terminate", "clean", "crop",
        "rotate", "empty", "discard", "revert", "unsubscribe", "raise", "run", "debugging",
    ];

    /// Entries with one of those words that are left unmarked on purpose.
    /// Each is the full English text; say why.
    const MARK_EXCEPTIONS: &[&str] = &[
        // Stacking order of objects on a slide or canvas, not sending anything.
        "Send the selected object to the back",
        "Send the selected object backward one step",
        "Google Slides: Move the selected slide down, or send the object backward",
        // Says that it does not send.
        "Start a new line without sending",
        // Stops a page loading or the browser reading aloud: nothing is lost.
        "Stop loading the page",
        "Start or stop Read Aloud",
        // Full screen and reading views.
        "Enter or leave full screen",
        "Enter or leave Immersive Reader",
        "YouTube: Enter or leave full screen [not while typing in a text box]",
        // Opens the system tools without capturing or recording anything.
        "Open the screenshot and screen recording tools",
        // Picks which camera an already running video uses.
        "Switch camera",
        // Opens a panel or a view; runs nothing.
        "Show Run and Debug",
        // Folds or unfolds toggle blocks on the page: a view change.
        "Expand or close all toggles",
        // Ordinary text editing, like Backspace itself.
        "In text: delete the word before the cursor",
    ];

    /// Every row that is shown as-is to the model: catalogue lists and the
    /// system tables, with the platform it is for and whether it is marked.
    fn rows_with_marks() -> Vec<(String, Platform, Entry)> {
        let mut out = Vec::new();
        for (platform, label, apps) in [(Platform::MacOs, "macOS", MAC_APPS), (Platform::Windows, "Windows", WINDOWS_APPS)] {
            for app in apps {
                for e in app.lists.iter().flat_map(|l| l.iter()) {
                    out.push((format!("{label}/{}", app.names[0]), platform, *e));
                }
            }
            for web in WEB_APPS {
                for e in web.list(platform) {
                    out.push((format!("web/{}/{label}", web.titles[0]), platform, *e));
                }
            }
            for s in crate::text::system_shortcuts(platform) {
                out.push((format!("{label}/system"), platform, s.entry()));
            }
        }
        out
    }

    #[test]
    fn an_entry_that_sounds_consequential_is_marked() {
        let hit = |en: &str| {
            let lower = en.to_lowercase();
            MARK_WORDS.iter().any(|w| lower.contains(w))
        };
        let rows = rows_with_marks();
        let mut left_out = Vec::new();
        for (list, platform, e) in &rows {
            if !hit(e.en) || e.asks || MARK_EXCEPTIONS.contains(&e.en) {
                continue;
            }
            // Already stopped everywhere by the chord rules (quit, lock,
            // delete, send), with a reason of their own.
            if list.ends_with("/system") && risk::chord_risk(e.keys, *platform).is_some() {
                continue;
            }
            left_out.push(format!("{list}: {} — {}", e.keys, e.en));
        }
        assert!(left_out.is_empty(), "unmarked, and not an exception:\n{}", left_out.join("\n"));
        // The exception list holds nothing stale and nothing that is marked.
        for exception in MARK_EXCEPTIONS {
            assert!(hit(exception), "{exception:?} has no such word: remove it from the exceptions");
            let found: Vec<_> = rows.iter().filter(|(_, _, e)| e.en == *exception).collect();
            assert!(!found.is_empty(), "{exception:?} is not an entry any more");
            assert!(found.iter().all(|(_, _, e)| !e.asks), "{exception:?} is marked: remove it from the exceptions");
        }
    }

    #[test]
    fn closing_one_tab_asks_where_work_or_a_session_can_be_lost() {
        let free = risk::Held::default();
        let asks = |platform, app: &str, keys: &str| asked_about(verdict(platform, app, None, &press(keys), &free)).is_some();
        for app in ["Terminal", "TextEdit", "Pages", "Numbers", "Keynote", "Microsoft Word", "Microsoft Excel", "Microsoft PowerPoint", "Code", "Xcode", "Preview", "zoom.us", "Mail"] {
            assert!(asks(Platform::MacOs, app, "cmd+w"), "{app}");
        }
        for app in ["Safari", "Google Chrome", "Microsoft Edge", "Firefox", "Arc", "Finder", UNRELATED_APP] {
            assert!(!asks(Platform::MacOs, app, "cmd+w"), "{app}");
        }
        for app in ["WINWORD", "EXCEL", "POWERPNT", "Code", "Notepad"] {
            assert!(asks(Platform::Windows, app, "ctrl+w"), "{app}");
        }
        assert!(asks(Platform::Windows, "WindowsTerminal", "ctrl+shift+w"));
        for app in ["chrome", "msedge", "firefox", "explorer", UNRELATED_APP] {
            assert!(!asks(Platform::Windows, app, "ctrl+w"), "{app}");
        }
        // Closing a whole browser window with its tabs does ask.
        for app in ["Safari", "Google Chrome", "Microsoft Edge", "Firefox"] {
            assert!(asks(Platform::MacOs, app, "cmd+shift+w"), "{app}");
        }
        for app in ["chrome", "msedge", "firefox"] {
            assert!(asks(Platform::Windows, app, "ctrl+shift+w"), "{app}");
        }
    }

    #[test]
    fn the_shortcut_list_flags_what_will_ask() {
        let flagged = |platform, app: &str, title: &str, query: &str| -> Vec<(String, bool)> {
            let (list, _) = merge(app, title, Vec::new(), &[], platform, Lang::En, Some(query));
            list.into_iter().map(|s| (s.keys, s.approval)).collect()
        };
        // A marked entry, an unmarked one, and a chord the older rules stop.
        assert!(flagged(Platform::MacOs, "Mail", "", "send the message").contains(&("cmd+shift+d".into(), true)));
        assert!(flagged(Platform::MacOs, "Mail", "", "reply to the selected").contains(&("cmd+r".into(), false)));
        assert!(flagged(Platform::MacOs, "Mail", "", "quit").contains(&("cmd+q".into(), true)));
        assert!(flagged(Platform::Windows, "chrome", "Inbox - Gmail - Google Chrome", "archive").contains(&("e".into(), true)));
        // What the app's own menus or the user list is flagged by its keys.
        let menu = vec![AppShortcut { keys: "cmd+shift+d".into(), action: "Message > Send".into() }];
        let (list, _) = merge("Mail", "", menu, &[], Platform::MacOs, Lang::En, Some("send"));
        assert_eq!(list[0].source, ShortcutSource::App);
        assert!(list[0].approval);
        // Every flag agrees with what pressing the keys would do.
        for (platform, app) in [(Platform::MacOs, "zoom.us"), (Platform::Windows, "WindowsTerminal"), (Platform::MacOs, "Finder")] {
            for query in ["a", "e", "o"] {
                let (list, _) = merge(app, "", Vec::new(), &[], platform, Lang::En, Some(query));
                for s in list {
                    // (A terminal also asks about every other key; the flag
                    // is about what the keys themselves do.)
                    let rule = verdict(platform, app, None, &press(&s.keys), &risk::Held::default()).map(|r| r.rule);
                    let asks = matches!(rule, Some(risk::Rule::ListedShortcut | risk::Rule::RiskyChord));
                    assert_eq!(s.approval, asks, "{app}: {} ({})", s.keys, s.action);
                }
            }
        }
    }

}
