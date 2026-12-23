//! Chromium browsers and Electron apps keep the content of their pages out
//! of the accessibility tree until an assistive client asks for it. Without
//! that, a look at Chrome, VS Code or Slack finds no controls at all.
//!
//! We ask while we are looking and stop asking soon after: Chromium's switch
//! is known to disturb window-tiling tools while it is on, so it is not left
//! on behind the user's back. A switch that was already on (a screen reader,
//! another tool) is never touched.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::ax;

/// Chromium browsers. Takes effect about two seconds after it is set.
const ENHANCED: &str = "AXEnhancedUserInterface";
/// Electron apps. Other apps do not know it and refuse it, which is harmless.
const MANUAL: &str = "AXManualAccessibility";

/// The switches go off this long after the last look or action.
const LINGER: Duration = Duration::from_secs(30);
const CHECK_EVERY: Duration = Duration::from_secs(5);
const MAX_REMEMBERED: usize = 64;

/// What a look found out about the switch, for the diagnostic log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wake {
    /// Nothing to switch on for this kind of app.
    NotNeeded,
    /// Switched on by this look; the content follows shortly.
    New(&'static str),
    /// Switched on by an earlier look.
    Already(&'static str),
    /// Already on before we came: someone else's, left alone.
    Theirs(&'static str),
    /// The app did not accept it.
    Refused(&'static str),
}

impl Wake {
    pub fn label(self) -> String {
        let short = |name: &str| if name == ENHANCED { "enhanced" } else { "manual" };
        match self {
            Wake::NotNeeded => "not needed".into(),
            Wake::New(n) => format!("{} just switched on", short(n)),
            Wake::Already(n) => format!("{} on", short(n)),
            Wake::Theirs(n) => format!("{} on before us", short(n)),
            Wake::Refused(n) => format!("{} refused", short(n)),
        }
    }
}

#[derive(Default)]
struct State {
    /// Applications already dealt with, and what came of it.
    known: Vec<(i32, Wake)>,
    last_use: Option<Instant>,
    watching: bool,
}

static STATE: Mutex<State> = Mutex::new(State { known: Vec::new(), last_use: None, watching: false });

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Which switch an application with this bundle identifier waits for.
pub fn switch_for(bundle_id: &str) -> Option<&'static str> {
    const CHROMIUM: [&str; 10] = [
        "com.google.Chrome",
        "org.chromium.Chromium",
        "com.microsoft.edgemac",
        "com.brave.Browser",
        "com.vivaldi.Vivaldi",
        "com.operasoftware.Opera",
        "company.thebrowser.Browser",
        "company.thebrowser.dia",
        "ai.perplexity.comet",
        "com.openai.atlas",
    ];
    if bundle_id.is_empty() || bundle_id.starts_with("com.apple.") {
        return None;
    }
    // Beta, Dev and Canary builds add a suffix to the same identifier.
    if CHROMIUM.iter().any(|id| bundle_id == *id || bundle_id.strip_prefix(id).is_some_and(|rest| rest.starts_with('.')))
    {
        return Some(ENHANCED);
    }
    Some(MANUAL)
}

/// Make sure the application we are about to look at exposes its pages.
/// One or two short messages the first time an application is met; after
/// that, a lookup.
pub fn ensure(target: &ax::TargetApp) -> Wake {
    let mut st = state();
    st.last_use = Some(Instant::now());
    if let Some((_, wake)) = st.known.iter().find(|(pid, _)| *pid == target.pid) {
        return match *wake {
            Wake::New(name) => Wake::Already(name),
            other => other,
        };
    }
    let wake = match switch_for(&ax::bundle_id_of(target.pid)) {
        None => Wake::NotNeeded,
        Some(name) if ax::flag(&target.element, name) == Some(true) => Wake::Theirs(name),
        Some(name) => {
            // The answer cannot be trusted: Chrome and older Electron builds
            // report a failure and switch on all the same. Chromium's switch
            // is therefore always treated as ours to switch off again.
            let accepted = ax::set_flag(&target.element, name, true);
            if accepted || name == ENHANCED || ax::flag(&target.element, name) == Some(true) {
                Wake::New(name)
            } else {
                Wake::Refused(name)
            }
        }
    };
    if st.known.len() >= MAX_REMEMBERED {
        // Only forget applications we have nothing to switch off for.
        if let Some(i) = st.known.iter().position(|(_, w)| !matches!(w, Wake::New(_))) {
            st.known.remove(i);
        }
    }
    st.known.push((target.pid, wake));
    if matches!(wake, Wake::New(_)) && !st.watching {
        st.watching = true;
        std::thread::spawn(switch_off_when_idle);
    }
    wake
}

/// An action is under way: keep the switches on a little longer.
pub fn touch() {
    let mut st = state();
    if st.watching {
        st.last_use = Some(Instant::now());
    }
}

fn switch_off_when_idle() {
    loop {
        std::thread::sleep(CHECK_EVERY);
        let mut st = state();
        if st.last_use.is_some_and(|t| t.elapsed() < LINGER) {
            continue;
        }
        let ours: Vec<(i32, &'static str)> = st
            .known
            .iter()
            .filter_map(|(pid, wake)| match wake {
                Wake::New(name) => Some((*pid, *name)),
                _ => None,
            })
            .collect();
        // Forget everything: an application met again is asked again.
        st.known.clear();
        st.watching = false;
        drop(st);
        for (pid, name) in ours {
            if let Some(app) = ax::application(pid) {
                ax::set_flag(&app, name, false);
            }
        }
        onthefly_types::diag::note(|| "look: page switches off again after 30 s without a look".to_string());
        return;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chromium_browsers_get_the_enhanced_switch() {
        for id in ["com.google.Chrome", "com.google.Chrome.canary", "com.microsoft.edgemac", "com.brave.Browser.beta"] {
            assert_eq!(switch_for(id), Some(ENHANCED), "{id}");
        }
    }

    #[test]
    fn other_apps_get_the_manual_switch() {
        for id in ["com.microsoft.VSCode", "com.tinyspeck.slackmacgap", "com.hnc.Discord", "com.google.ChromeRemoteDesktop"] {
            assert_eq!(switch_for(id), Some(MANUAL), "{id}");
        }
    }

    #[test]
    fn apples_own_apps_and_unknown_apps_are_left_alone() {
        assert_eq!(switch_for("com.apple.Safari"), None);
        assert_eq!(switch_for("com.apple.finder"), None);
        assert_eq!(switch_for(""), None);
    }

    #[test]
    fn labels_carry_no_application_details() {
        assert_eq!(Wake::New(ENHANCED).label(), "enhanced just switched on");
        assert_eq!(Wake::Already(MANUAL).label(), "manual on");
        assert_eq!(Wake::Theirs(ENHANCED).label(), "enhanced on before us");
        assert_eq!(Wake::Refused(MANUAL).label(), "manual refused");
        assert_eq!(Wake::NotNeeded.label(), "not needed");
    }
}
