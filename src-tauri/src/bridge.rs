//! Glue between the core crates and the web UI: the event sink, the
//! confirmation prompt, and settings storage.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use onthefly_types::{ConfirmRequest, Confirmer, EventSink, SessionEvent, SessionState, Settings};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::oneshot;

pub const BAR: &str = "bar";
const LOG_CAPACITY: usize = 300;

// ------------------------------------------------------------------ events

/// Forwards session events to the UI and keeps a bounded history.
pub struct UiSink {
    app: AppHandle,
    log: Mutex<VecDeque<SessionEvent>>,
    /// The closing sentence of a request the model ended with its last steps.
    /// The run is cut short there, and its "cancelled" ending is shown as
    /// the success it was.
    concluded: Mutex<Option<String>>,
}

impl UiSink {
    pub fn new(app: AppHandle) -> Arc<Self> {
        Arc::new(Self { app, log: Mutex::new(VecDeque::with_capacity(LOG_CAPACITY)), concluded: Mutex::new(None) })
    }

    /// The next `RunFinished` is the end of a request that succeeded.
    pub fn conclude(&self, sentence: String) {
        *self.concluded.lock().unwrap() = Some(sentence);
    }

    pub fn history(&self) -> Vec<SessionEvent> {
        self.log.lock().unwrap().iter().cloned().collect()
    }
}

impl EventSink for UiSink {
    fn emit(&self, event: SessionEvent) {
        let event = match event {
            SessionEvent::RunStarted { .. } => {
                *self.concluded.lock().unwrap() = None;
                event
            }
            SessionEvent::RunFinished { run_id, ok, message, cost_usd } => match self.concluded.lock().unwrap().take() {
                Some(sentence) => SessionEvent::RunFinished { run_id, ok: true, message: sentence, cost_usd },
                None => SessionEvent::RunFinished { run_id, ok, message, cost_usd },
            },
            other => other,
        };
        match &event {
            // Pointer positions drive the ghost pointer and are not history.
            SessionEvent::Pointer { display, x, y, pointer } => {
                crate::overlay::point(&self.app, *display, *x, *y, *pointer);
                return;
            }
            SessionEvent::StatusChanged { status } if status.state != SessionState::Running => {
                crate::overlay::hide(&self.app);
            }
            _ => {}
        }
        // The diagnostic log gets the shape of a run, never its content: no
        // prompt, no typed text, no window titles, no action descriptions.
        match &event {
            SessionEvent::RunStarted { .. } => crate::trace!("run: started"),
            SessionEvent::Observed { app, elements, with_screenshot, .. } => {
                crate::trace!("run: looked at \"{app}\" ({elements} elements, screenshot {with_screenshot})")
            }
            SessionEvent::ActionStarted { .. } => crate::trace!("run: action started"),
            SessionEvent::ActionFinished { ok, .. } => crate::trace!("run: action finished, ok {ok}"),
            SessionEvent::StatusChanged { status } => crate::trace!("run: state {:?}", status.state),
            SessionEvent::RunFinished { ok, .. } => crate::trace!("run: finished, ok {ok}"),
            SessionEvent::Error { .. } => crate::trace!("run: error reported"),
            _ => {}
        }
        {
            let mut log = self.log.lock().unwrap();
            if log.len() == LOG_CAPACITY {
                log.pop_front();
            }
            log.push_back(event.clone());
        }
        let _ = self.app.emit("session://event", event);
    }
}

// ----------------------------------------------------------- confirmations

/// Shows a confirmation card in the bar and waits for the user's answer.
///
/// The answer can only arrive through the `confirm_response` command, which
/// only our own webview can call. The safety layer holds its action lock while
/// this is pending, so the model cannot click the card itself.
pub struct UiConfirmer {
    app: AppHandle,
    pending: Mutex<HashMap<String, oneshot::Sender<bool>>>,
}

impl UiConfirmer {
    pub fn new(app: AppHandle) -> Arc<Self> {
        Arc::new(Self { app, pending: Mutex::new(HashMap::new()) })
    }

    /// Called from the `confirm_response` command.
    pub fn answer(&self, id: &str, approved: bool) {
        if let Some(tx) = self.pending.lock().unwrap().remove(id) {
            let _ = tx.send(approved);
        }
    }
}

/// Removes the card if the wait ends for any reason (answered, timed out,
/// or the caller went away).
struct CloseOnDrop<'a> {
    confirmer: &'a UiConfirmer,
    id: String,
}

impl Drop for CloseOnDrop<'_> {
    fn drop(&mut self) {
        self.confirmer.pending.lock().unwrap().remove(&self.id);
        let _ = self.confirmer.app.emit("confirm://closed", self.id.clone());
    }
}

#[async_trait]
impl Confirmer for UiConfirmer {
    async fn confirm(&self, req: ConfirmRequest) -> bool {
        let (tx, rx) = oneshot::channel();
        let id = req.id.clone();
        self.pending.lock().unwrap().insert(id.clone(), tx);
        let _guard = CloseOnDrop { confirmer: self, id };

        // The card lives in the bar, so the bar must be visible.
        let Some(bar) = self.app.get_webview_window(BAR) else {
            return false;
        };
        if bar.show().is_err() {
            return false;
        }
        crate::own::bar_visible(true);
        // The task is in some application right now: that is the one to go
        // back to after the answer, not whichever was in front long ago.
        crate::remember_front(&self.app);
        let _ = bar.set_focus();
        if self.app.emit("confirm://request", req).is_err() {
            return false;
        }
        rx.await.unwrap_or(false)
    }
}

// ---------------------------------------------------------------- settings

pub fn config_dir(app: &AppHandle) -> PathBuf {
    app.path().app_config_dir().unwrap_or_else(|_| std::env::temp_dir().join("onthefly"))
}

pub fn data_dir(app: &AppHandle) -> PathBuf {
    app.path().app_data_dir().unwrap_or_else(|_| std::env::temp_dir().join("onthefly"))
}

pub fn load_settings(app: &AppHandle) -> Settings {
    std::fs::read(config_dir(app).join("settings.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub fn store_settings(app: &AppHandle, settings: &Settings) -> Result<(), String> {
    let dir = config_dir(app);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let tmp = dir.join("settings.json.tmp");
    let bytes = serde_json::to_vec_pretty(settings).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, dir.join("settings.json")).map_err(|e| e.to_string())
}

/// Where the user last dragged the bar, in physical pixels.
pub fn load_bar_position(app: &AppHandle) -> Option<(i32, i32)> {
    let bytes = std::fs::read(config_dir(app).join("bar-position.json")).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn store_bar_position(app: &AppHandle, position: (i32, i32)) {
    let dir = config_dir(app);
    if std::fs::create_dir_all(&dir).is_ok()
        && let Ok(bytes) = serde_json::to_vec(&position)
    {
        let _ = std::fs::write(dir.join("bar-position.json"), bytes);
    }
}

/// The bearer token for the local MCP server: random, created once, and
/// readable only by the current user.
pub fn load_or_create_mcp_token(app: &AppHandle) -> Result<String, String> {
    let dir = config_dir(app);
    let path = dir.join("mcp-token");
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let existing = existing.trim().to_string();
        if existing.len() >= 32 {
            return Ok(existing);
        }
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    write_private(&path, token.as_bytes()).map_err(|e| e.to_string())?;
    Ok(token)
}

#[cfg(unix)]
fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    file.write_all(bytes)
}

#[cfg(not(unix))]
fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    // The per-user config directory on Windows is already private to the user.
    std::fs::write(path, bytes)
}
