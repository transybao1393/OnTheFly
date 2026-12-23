//! Drive a run with the user's own Claude Code CLI.
//!
//! We start `claude` in print mode with exactly one MCP server attached (ours)
//! and no built-in tools, so this agent can only drive the desktop through
//! the guarded tools: no shell, no file access. Claude Code uses whatever
//! login the user already has; OnTheFly never sees those credentials.
//!
//! The command line (see [`ClaudeCodeProvider::command_args`]):
//!
//! ```text
//! claude -p --output-format stream-json --verbose --include-partial-messages
//!        --mcp-config <private temp file> --strict-mcp-config
//!        --tools "" --allowedTools mcp__onthefly
//!        --permission-mode dontAsk
//!        --append-system-prompt-file <temp file>
//!        --no-session-persistence --disable-slash-commands
//! ```
//!
//! The user's prompt goes in on stdin and the bearer token lives only in the
//! 0600 config file, so neither appears in the process list.

use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use async_trait::async_trait;
use onthefly_types::EventSink;
use serde_json::{Value, json};
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader,
};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use super::{
    CANCELLED, Provider, RunSummary, SYSTEM_PROMPT, emit_started, emit_text, failed, finish,
};

/// Name the MCP server is registered under; tools appear to Claude Code as
/// `mcp__onthefly__<tool>`.
const MCP_SERVER_NAME: &str = "onthefly";
/// Longest stream-json line we parse. Longer lines are tool results echoing a
/// screenshot back; we never need them, so they are skipped without buffering.
const MAX_LINE_BYTES: usize = 256 * 1024;
/// How much of stderr is kept for error messages.
const STDERR_TAIL_BYTES: usize = 4096;
const NOT_FOUND: &str = "Claude Code was not found on this computer. Install it from https://claude.com/claude-code and sign in, or switch OnTheFly to an Anthropic API key in settings.";

pub struct ClaudeCodeProvider {
    mcp_url: String,
    token: String,
    sink: Arc<dyn EventSink>,
    executable: Option<PathBuf>,
    model: Option<String>,
    extra_args: Vec<String>,
}

impl ClaudeCodeProvider {
    /// `mcp_url` and `token` are those of the running [`crate::mcp`] server.
    pub fn new(
        mcp_url: impl Into<String>,
        token: impl Into<String>,
        sink: Arc<dyn EventSink>,
    ) -> Self {
        Self {
            mcp_url: mcp_url.into(),
            token: token.into(),
            sink,
            executable: None,
            model: None,
            extra_args: Vec::new(),
        }
    }

    /// Use this executable instead of searching with [`find_claude`].
    pub fn with_executable(mut self, path: impl Into<PathBuf>) -> Self {
        self.executable = Some(path.into());
        self
    }

    /// Pass `--model` (an alias such as `sonnet` or a full model id). By
    /// default Claude Code uses whatever model the user has configured.
    ///
    /// The name goes on the command line, so anything that is not a plain
    /// model name (it must start with a letter or digit, and hold only
    /// letters, digits and `. _ : - [ ]`) is ignored, never passed on.
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        let model = model.into();
        let model = model.trim();
        let plain = !model.is_empty()
            && model.len() <= 80
            && model.starts_with(|c: char| c.is_ascii_alphanumeric())
            && model.chars().all(|c| c.is_ascii_alphanumeric() || "._:-[]".contains(c));
        self.model = plain.then(|| model.to_string());
        self
    }

    /// Extra CLI arguments appended after ours.
    pub fn with_extra_args(mut self, args: Vec<String>) -> Self {
        self.extra_args = args;
        self
    }

    /// The arguments after the executable. Contains no secrets and no user
    /// text: only flags and the two temp file paths.
    fn command_args(&self, mcp_config: &Path, system_prompt: &Path) -> Vec<OsString> {
        let mut args: Vec<OsString> = [
            "-p",
            "--output-format",
            "stream-json",
            // Print mode only streams JSON events when verbose.
            "--verbose",
            "--include-partial-messages",
        ]
        .into_iter()
        .map(OsString::from)
        .collect();
        args.push("--mcp-config".into());
        args.push(mcp_config.into());
        // Ignore the user's other MCP servers: this agent drives the desktop only.
        args.push("--strict-mcp-config".into());
        // No built-in tools at all (no Bash, no file tools, no web).
        args.push("--tools".into());
        args.push("".into());
        // Pre-approve every tool of our server, and deny anything that would
        // otherwise prompt: there is no terminal to answer a prompt.
        args.push("--allowedTools".into());
        args.push(format!("mcp__{MCP_SERVER_NAME}").into());
        args.push("--permission-mode".into());
        args.push("dontAsk".into());
        args.push("--append-system-prompt-file".into());
        args.push(system_prompt.into());
        args.push("--no-session-persistence".into());
        args.push("--disable-slash-commands".into());
        if let Some(model) = &self.model {
            args.push("--model".into());
            args.push(model.into());
        }
        args.extend(self.extra_args.iter().map(OsString::from));
        args
    }

    async fn run_inner(
        &self,
        run_id: &str,
        prompt: String,
        cancel: CancellationToken,
    ) -> RunSummary {
        let Some(executable) = self.executable.clone().or_else(find_claude) else {
            return failed(NOT_FOUND);
        };

        // A private scratch directory: the working directory for the CLI (so
        // it picks up no project files) and home of the two files it reads.
        // Removed, with its contents, when `scratch` drops at the end of the run.
        let scratch = match private_dir() {
            Ok(dir) => dir,
            Err(e) => {
                return failed(format!(
                    "Could not create a temporary folder for Claude Code: {e}"
                ));
            }
        };
        let config = json!({
            "mcpServers": {
                MCP_SERVER_NAME: {
                    "type": "http",
                    "url": self.mcp_url,
                    "headers": { "Authorization": format!("Bearer {}", self.token) }
                }
            }
        });
        let config_path = match write_private(
            scratch.path(),
            "mcp-",
            ".json",
            config.to_string().as_bytes(),
        ) {
            Ok(path) => path,
            Err(e) => return failed(format!("Could not write the Claude Code MCP config: {e}")),
        };
        let prompt_path =
            match write_private(scratch.path(), "system-", ".txt", SYSTEM_PROMPT.as_bytes()) {
                Ok(path) => path,
                Err(e) => {
                    return failed(format!(
                        "Could not write the Claude Code system prompt: {e}"
                    ));
                }
            };

        let mut command = Command::new(&executable);
        command
            .args(self.command_args(&config_path, &prompt_path))
            .current_dir(scratch.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // If OnTheFly exits or the run is dropped, the CLI must not live on.
            .kill_on_drop(true)
            // When OnTheFly itself was started from a Claude Code session,
            // do not let the child think it is nested inside that session.
            .env_remove("CLAUDECODE")
            .env_remove("CLAUDE_CODE_ENTRYPOINT")
            .env_remove("CLAUDE_CODE_SSE_PORT");
        if let Some(path) = child_path(&executable) {
            command.env("PATH", path);
        }
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console flash

        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(e) => {
                return failed(format!(
                    "Could not start Claude Code ({}): {e}",
                    executable.display()
                ));
            }
        };

        // Feed the prompt on stdin, then close it.
        if let Some(mut stdin) = child.stdin.take() {
            tokio::spawn(async move {
                let _ = stdin.write_all(prompt.as_bytes()).await;
                let _ = stdin.shutdown().await;
            });
        }
        // Keep only the tail of stderr, and keep draining so the pipe never fills.
        let stderr_task = child.stderr.take().map(|mut stderr| {
            tokio::spawn(async move {
                let mut tail: Vec<u8> = Vec::new();
                let mut chunk = [0u8; 1024];
                while let Ok(n) = stderr.read(&mut chunk).await {
                    if n == 0 {
                        break;
                    }
                    tail.extend_from_slice(&chunk[..n]);
                    if tail.len() > STDERR_TAIL_BYTES * 2 {
                        tail.drain(..tail.len() - STDERR_TAIL_BYTES);
                    }
                }
                let start = tail.len().saturating_sub(STDERR_TAIL_BYTES);
                String::from_utf8_lossy(&tail[start..]).trim().to_string()
            })
        });

        let Some(stdout) = child.stdout.take() else {
            let _ = child.start_kill();
            return failed("Could not read Claude Code's output.");
        };
        let mut reader = BufReader::with_capacity(16 * 1024, stdout);
        let mut parser = StreamParser::default();
        let mut line: Vec<u8> = Vec::with_capacity(4096);
        let mut abort: Option<String> = None;

        loop {
            line.clear();
            let read = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    let _ = child.start_kill();
                    let _ = child.wait().await;
                    return failed(CANCELLED);
                }
                read = read_line_capped(&mut reader, &mut line, MAX_LINE_BYTES) => read,
            };
            match read {
                Ok(LineRead::Eof) | Err(_) => break,
                Ok(LineRead::TooLong) => continue,
                Ok(LineRead::Line) => {}
            }
            let Ok(text) = std::str::from_utf8(&line) else {
                continue;
            };
            for event in parser.feed(text) {
                match event {
                    StreamEvent::Text(chunk) => emit_text(&self.sink, run_id, chunk),
                    StreamEvent::McpUnavailable(status) => {
                        abort = Some(format!(
                            "Claude Code could not connect to OnTheFly's control server (status: {status}). Try again; if it keeps happening, restart OnTheFly."
                        ));
                    }
                }
            }
            if abort.is_some() {
                let _ = child.start_kill();
                break;
            }
        }
        drop(reader);

        let status = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                return failed(CANCELLED);
            }
            status = child.wait() => status,
        };
        let stderr = match stderr_task {
            Some(task) => task.await.unwrap_or_default(),
            None => String::new(),
        };
        if let Some(message) = abort {
            return failed(message);
        }
        if let Some(summary) = parser.into_summary() {
            return summary;
        }
        // No result event: the CLI died early (not signed in, bad flag, crash).
        let code = match status {
            Ok(status) => status
                .code()
                .map_or("a signal".to_string(), |c| format!("exit code {c}")),
            Err(e) => format!("error: {e}"),
        };
        if stderr.is_empty() {
            failed(format!(
                "Claude Code ended without a result ({code}). Run `claude` in a terminal to check that it is signed in."
            ))
        } else {
            failed(format!(
                "Claude Code ended without a result ({code}): {stderr}"
            ))
        }
    }
}

#[async_trait]
impl Provider for ClaudeCodeProvider {
    async fn run(&self, run_id: String, prompt: String, cancel: CancellationToken) -> RunSummary {
        self.run_with_context(run_id, prompt, String::new(), cancel).await
    }

    async fn run_with_context(
        &self,
        run_id: String,
        prompt: String,
        context: String,
        cancel: CancellationToken,
    ) -> RunSummary {
        // The user is shown their own words; the model also gets the note.
        emit_started(&self.sink, &run_id, &prompt);
        let summary = self.run_inner(&run_id, super::with_context(prompt, &context), cancel).await;
        finish(&self.sink, &run_id, summary)
    }
}

// ------------------------------------------------------------ temp files

fn private_dir() -> std::io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("onthefly-run-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder.tempdir()
}

/// Write `contents` to a new file in `dir` that only this user can read
/// (0600 on Unix; on Windows the temp directory is already per-user). The
/// file is deleted with the directory.
fn write_private(
    dir: &Path,
    prefix: &str,
    suffix: &str,
    contents: &[u8],
) -> std::io::Result<PathBuf> {
    let mut file = tempfile::Builder::new()
        .prefix(prefix)
        .suffix(suffix)
        .tempfile_in(dir)?;
    file.write_all(contents)?;
    file.flush()?;
    let (_, path) = file.keep().map_err(|e| e.error)?;
    Ok(path)
}

// ---------------------------------------------------------- stream parser

#[derive(Debug, PartialEq)]
pub(crate) enum StreamEvent {
    /// A chunk of assistant text to show.
    Text(String),
    /// Our MCP server is not usable in this session; carries its status.
    McpUnavailable(String),
}

/// Parser for `claude -p --output-format stream-json` lines.
///
/// With `--include-partial-messages` text arrives twice: as `stream_event`
/// deltas while it is generated, then again inside the completed `assistant`
/// message. We emit the deltas and skip the completed copy; if a message never
/// streamed (older CLI, or partials off) we emit its completed text instead.
#[derive(Default)]
pub(crate) struct StreamParser {
    /// Id of the message whose text we are receiving as deltas.
    streaming_message: Option<String>,
    /// The current message returns the model's short between-tool progress
    /// notes as thinking text (`thinking_display: "updates"`), which are
    /// meant for the user. Under any other display, thinking stays hidden.
    progress_notes: bool,
    /// A thinking block has started and none of its text has been shown yet.
    thinking_open: bool,
    emitted_any_text: bool,
    result: Option<RunSummary>,
}

impl StreamParser {
    pub(crate) fn feed(&mut self, line: &str) -> Vec<StreamEvent> {
        let line = line.trim();
        if !line.starts_with('{') {
            return Vec::new();
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        match value["type"].as_str() {
            Some("system") if value["subtype"] == "init" => {
                // Without our server the CLI would carry on with no tools and
                // "succeed" by saying it cannot help, so treat that as a failure.
                // (Seen for real: `--safe-mode` drops `--mcp-config` servers.)
                let servers = value["mcp_servers"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                match servers.iter().find(|s| s["name"] == MCP_SERVER_NAME) {
                    None => out.push(StreamEvent::McpUnavailable("not loaded".to_string())),
                    Some(server) => {
                        let status = server["status"].as_str().unwrap_or("unknown");
                        // "pending" just means still connecting.
                        if matches!(status, "failed" | "needs-auth" | "disabled") {
                            out.push(StreamEvent::McpUnavailable(status.to_string()));
                        }
                    }
                }
            }
            // Text from a subagent is not the reply; only the main thread counts.
            Some("stream_event") if value["parent_tool_use_id"].is_null() => {
                let event = &value["event"];
                match event["type"].as_str() {
                    Some("message_start") => {
                        self.streaming_message = event["message"]["id"].as_str().map(str::to_owned);
                        self.progress_notes = value["thinking_display"] == "updates";
                    }
                    Some("content_block_start") if event["content_block"]["type"] == "text" => {
                        self.block_break(&mut out);
                        self.text(event["content_block"]["text"].as_str(), &mut out);
                    }
                    Some("content_block_start") if event["content_block"]["type"] == "thinking" => {
                        self.thinking_open = true;
                    }
                    Some("content_block_delta") if event["delta"]["type"] == "text_delta" => {
                        self.text(event["delta"]["text"].as_str(), &mut out);
                    }
                    Some("content_block_delta")
                        if event["delta"]["type"] == "thinking_delta" && self.progress_notes =>
                    {
                        if let Some(note) = event["delta"]["thinking"]
                            .as_str()
                            .filter(|t| !t.is_empty())
                        {
                            if std::mem::take(&mut self.thinking_open) {
                                self.block_break(&mut out);
                            }
                            self.text(Some(note), &mut out);
                        }
                    }
                    _ => {}
                }
            }
            Some("assistant") if value["parent_tool_use_id"].is_null() => {
                let message = &value["message"];
                let already_streamed = self.streaming_message.is_some()
                    && message["id"].as_str() == self.streaming_message.as_deref();
                if !already_streamed && let Some(blocks) = message["content"].as_array() {
                    for block in blocks.iter().filter(|b| b["type"] == "text") {
                        self.block_break(&mut out);
                        self.text(block["text"].as_str(), &mut out);
                    }
                }
            }
            Some("result") => {
                let is_error =
                    value["is_error"].as_bool().unwrap_or(false) || value["subtype"] != "success";
                let mut message = value["result"]
                    .as_str()
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if message.is_empty()
                    && let Some(errors) = value["errors"].as_array()
                {
                    message = errors
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("; ");
                }
                if message.is_empty() {
                    message = match value["subtype"].as_str() {
                        Some("success") => "Done.".to_string(),
                        Some("error_max_turns") => {
                            "Stopped: Claude Code reached its turn limit.".to_string()
                        }
                        Some("error_max_budget_usd") => {
                            "Stopped: Claude Code reached its spending limit.".to_string()
                        }
                        Some(other) => format!("Claude Code ended with an error ({other})."),
                        None => "Claude Code ended with an error.".to_string(),
                    };
                }
                self.result = Some(RunSummary {
                    ok: !is_error,
                    message,
                    cost_usd: value["total_cost_usd"].as_f64(),
                });
            }
            _ => {}
        }
        out
    }

    /// The final `result` event, if one arrived.
    pub(crate) fn into_summary(self) -> Option<RunSummary> {
        self.result
    }

    /// Separate consecutive text blocks (usually either side of a tool call).
    fn block_break(&mut self, out: &mut Vec<StreamEvent>) {
        if self.emitted_any_text {
            out.push(StreamEvent::Text("\n".to_string()));
        }
    }

    fn text(&mut self, text: Option<&str>, out: &mut Vec<StreamEvent>) {
        if let Some(text) = text.filter(|t| !t.is_empty()) {
            self.emitted_any_text = true;
            out.push(StreamEvent::Text(text.to_string()));
        }
    }
}

#[derive(Debug, PartialEq)]
enum LineRead {
    Line,
    /// The line was longer than the cap; it was consumed and discarded.
    TooLong,
    Eof,
}

/// Read one `\n`-terminated line into `out` without ever holding more than
/// `cap` bytes of it.
async fn read_line_capped<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    out: &mut Vec<u8>,
    cap: usize,
) -> std::io::Result<LineRead> {
    let mut too_long = false;
    let mut read_any = false;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(match (read_any, too_long) {
                (false, _) => LineRead::Eof,
                (true, true) => LineRead::TooLong,
                (true, false) => LineRead::Line,
            });
        }
        read_any = true;
        let (take, done) = match available.iter().position(|b| *b == b'\n') {
            Some(i) => (i, true),
            None => (available.len(), false),
        };
        if !too_long && out.len() + take <= cap {
            out.extend_from_slice(&available[..take]);
        } else {
            too_long = true;
            out.clear();
        }
        reader.consume(take + usize::from(done));
        if done {
            return Ok(if too_long {
                LineRead::TooLong
            } else {
                LineRead::Line
            });
        }
    }
}

// ------------------------------------------------------- finding `claude`

/// Locate the Claude Code executable.
///
/// A GUI app started from Finder, the Dock or the Start menu does not inherit
/// the shell's `PATH`, so after `PATH` this checks the places the official
/// installers and the common Node managers put it. `ONTHEFLY_CLAUDE_PATH`
/// overrides everything.
pub fn find_claude() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("ONTHEFLY_CLAUDE_PATH").map(PathBuf::from)
        && explicit.is_file()
    {
        return Some(explicit);
    }
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    dirs.extend(common_install_dirs());
    dirs.into_iter().find_map(|dir| executable_in(&dir))
}

/// File names to try, best first. On Windows the native `.exe` is preferred:
/// killing a `.cmd` shim can leave the Node process behind it running.
fn candidate_names() -> &'static [&'static str] {
    if cfg!(windows) {
        &["claude.exe", "claude.cmd", "claude.bat"]
    } else {
        &["claude"]
    }
}

fn executable_in(dir: &Path) -> Option<PathBuf> {
    if dir.as_os_str().is_empty() {
        return None;
    }
    candidate_names()
        .iter()
        .map(|name| dir.join(name))
        .find(|path| is_executable(path))
}

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn home_dir() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn common_install_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let home = home_dir();
    if let Some(home) = &home {
        // Native installer (macOS, Linux and Windows), then the legacy local install.
        dirs.push(home.join(".local").join("bin"));
        dirs.push(home.join(".claude").join("local"));
        dirs.push(home.join(".claude").join("bin"));
    }
    if cfg!(windows) {
        if let Some(appdata) = std::env::var_os("APPDATA").map(PathBuf::from) {
            dirs.push(appdata.join("npm"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            dirs.push(local.join("Programs").join("claude"));
            dirs.push(local.join("Microsoft").join("WinGet").join("Links"));
            dirs.push(local.join("pnpm"));
        }
        if let Some(home) = &home {
            dirs.push(home.join(".bun").join("bin"));
            dirs.push(home.join(".volta").join("bin"));
            dirs.push(home.join("scoop").join("shims"));
        }
    } else {
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
        if let Some(home) = &home {
            dirs.push(home.join(".npm-global").join("bin"));
            dirs.push(home.join(".bun").join("bin"));
            dirs.push(home.join(".volta").join("bin"));
            dirs.push(home.join(".yarn").join("bin"));
            dirs.push(home.join("Library").join("pnpm"));
            dirs.push(home.join(".local").join("share").join("pnpm"));
            dirs.push(home.join(".asdf").join("shims"));
            // nvm: one bin directory per installed Node; newest first.
            if let Ok(entries) = std::fs::read_dir(home.join(".nvm").join("versions").join("node"))
            {
                let mut versions: Vec<PathBuf> =
                    entries.flatten().map(|e| e.path().join("bin")).collect();
                versions.sort();
                versions.reverse();
                dirs.extend(versions);
            }
        }
    }
    dirs
}

/// `PATH` for the child: the executable's own directory first (an npm-installed
/// `claude` is a script that needs the `node` sitting next to it), then the
/// inherited `PATH`, then the usual Homebrew locations a Finder-launched app
/// lacks. `None` leaves the environment untouched.
fn child_path(executable: &Path) -> Option<OsString> {
    let inherited: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    let mut dirs: Vec<PathBuf> = Vec::with_capacity(inherited.len() + 3);
    let push = |dir: PathBuf, dirs: &mut Vec<PathBuf>| {
        if !dir.as_os_str().is_empty() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    };
    if let Some(parent) = executable.parent() {
        push(parent.to_path_buf(), &mut dirs);
    }
    for dir in inherited {
        push(dir, &mut dirs);
    }
    if cfg!(not(windows)) {
        push(PathBuf::from("/opt/homebrew/bin"), &mut dirs);
        push(PathBuf::from("/usr/local/bin"), &mut dirs);
    }
    std::env::join_paths(dirs).ok()
}

/// The command a user pastes into a terminal to register the running
/// OnTheFly with their own interactive Claude Code (user scope, so it works
/// in every project). `token` must be shell-safe, which the URL-safe tokens
/// OnTheFly generates are. The same line works in zsh, bash, PowerShell and cmd.
pub fn claude_mcp_add_command(url: &str, token: &str) -> String {
    format!(
        "claude mcp add --transport http --scope user {MCP_SERVER_NAME} {url} --header \"Authorization: Bearer {token}\""
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{MockDesktop, RecordingSink};
    use onthefly_types::SessionEvent;

    fn texts(events: Vec<StreamEvent>) -> String {
        events
            .into_iter()
            .map(|e| match e {
                StreamEvent::Text(t) => t,
                other => panic!("unexpected {other:?}"),
            })
            .collect()
    }

    /// A real run of `claude` 2.1.355 with our exact flags against a
    /// MockDesktop-backed server ("Call the observe tool once with
    /// screenshot=false and reply with the frontmost app name."), with ids,
    /// usage and other fields we do not read trimmed away.
    const SAMPLE: &str = include_str!("testdata/claude_stream.jsonl");

    #[test]
    fn parses_a_captured_stream() {
        let mut parser = StreamParser::default();
        let mut text = String::new();
        for line in SAMPLE.lines() {
            text.push_str(&texts(parser.feed(line)));
        }
        assert_eq!(text, "The frontmost app is Notes.");
        let summary = parser.into_summary().unwrap();
        assert!(summary.ok);
        assert_eq!(summary.message, "The frontmost app is Notes.");
        assert_eq!(summary.cost_usd, Some(0.1739352));
    }

    #[test]
    fn falls_back_to_completed_messages_when_nothing_streamed() {
        let mut parser = StreamParser::default();
        let line = r#"{"type":"assistant","message":{"id":"msg_1","content":[{"type":"thinking","thinking":""},{"type":"text","text":"Hello."},{"type":"tool_use","id":"t","name":"mcp__onthefly__observe","input":{}}]},"parent_tool_use_id":null}"#;
        assert_eq!(texts(parser.feed(line)), "Hello.");
        let line = r#"{"type":"assistant","message":{"id":"msg_2","content":[{"type":"text","text":"Done."}]},"parent_tool_use_id":null}"#;
        assert_eq!(texts(parser.feed(line)), "\nDone.");
    }

    #[test]
    fn ignores_subagent_text_noise_and_garbage() {
        let mut parser = StreamParser::default();
        for line in [
            "",
            "not json",
            "{\"type\":",
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"x"}]}}"#,
            r#"{"type":"assistant","message":{"id":"m","content":[{"type":"text","text":"sub"}]},"parent_tool_use_id":"toolu_1"}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"input_json_delta","partial_json":"{"}},"parent_tool_use_id":null}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"hm"}},"parent_tool_use_id":null}"#,
            r#"{"type":"system","subtype":"init","mcp_servers":[{"name":"onthefly","status":"connected"}]}"#,
            r#"{"type":"system","subtype":"init","mcp_servers":[{"name":"onthefly","status":"pending"}]}"#,
            r#"{"type":"rate_limit_event","rate_limit_info":{}}"#,
        ] {
            assert_eq!(parser.feed(line), Vec::new(), "{line}");
        }
        assert!(parser.into_summary().is_none());
    }

    #[test]
    fn progress_notes_are_shown_only_under_updates_display() {
        let start = |display: &str| {
            format!(
                r#"{{"type":"stream_event","event":{{"type":"message_start","message":{{"id":"m"}}}},"parent_tool_use_id":null,"thinking_display":"{display}"}}"#
            )
        };
        let block = r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}},"parent_tool_use_id":null}"#;
        let delta = |t: &str| {
            format!(
                r#"{{"type":"stream_event","event":{{"type":"content_block_delta","index":0,"delta":{{"type":"thinking_delta","thinking":"{t}"}}}},"parent_tool_use_id":null}}"#
            )
        };
        let text = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Hi."}},"parent_tool_use_id":null}"#;

        let mut parser = StreamParser::default();
        let mut shown = String::new();
        for line in [
            text.to_string(),
            start("updates"),
            block.to_string(),
            delta(""),
            delta("Opening "),
            delta("Notes."),
            start("summarized"),
            block.to_string(),
            delta("secret reasoning"),
        ] {
            shown.push_str(&texts(parser.feed(&line)));
        }
        assert_eq!(shown, "Hi.\nOpening Notes.");
    }

    #[test]
    fn reports_error_results_and_mcp_failure() {
        let mut parser = StreamParser::default();
        let events = parser.feed(r#"{"type":"system","subtype":"init","mcp_servers":[{"name":"other","status":"failed"},{"name":"onthefly","status":"failed"}]}"#);
        assert_eq!(events, vec![StreamEvent::McpUnavailable("failed".into())]);
        // What `--safe-mode` produced in a real run: no servers and no tools.
        let events =
            parser.feed(r#"{"type":"system","subtype":"init","tools":[],"mcp_servers":[]}"#);
        assert_eq!(
            events,
            vec![StreamEvent::McpUnavailable("not loaded".into())]
        );

        parser.feed(r#"{"type":"result","subtype":"success","is_error":true,"result":"Invalid API key · Please run /login","total_cost_usd":0}"#);
        let summary = parser.into_summary().unwrap();
        assert!(!summary.ok);
        assert_eq!(summary.message, "Invalid API key · Please run /login");

        let mut parser = StreamParser::default();
        parser.feed(r#"{"type":"result","subtype":"error_during_execution","is_error":true,"errors":["boom","bang"]}"#);
        let summary = parser.into_summary().unwrap();
        assert!(!summary.ok);
        assert_eq!(summary.message, "boom; bang");
        assert_eq!(summary.cost_usd, None);

        let mut parser = StreamParser::default();
        parser.feed(r#"{"type":"result","subtype":"error_max_turns","is_error":false}"#);
        assert!(!parser.into_summary().unwrap().ok);
    }

    #[tokio::test]
    async fn capped_line_reader_skips_oversized_lines() {
        let mut data = Vec::new();
        data.extend_from_slice(b"short\n");
        data.extend_from_slice(&vec![b'x'; 5000]);
        data.extend_from_slice(b"\nafter\nlast-without-newline");
        // A tiny BufReader capacity forces lines to span many fills.
        let mut reader = BufReader::with_capacity(64, &data[..]);
        let mut line = Vec::new();
        let mut seen = Vec::new();
        loop {
            line.clear();
            match read_line_capped(&mut reader, &mut line, 100).await.unwrap() {
                LineRead::Eof => break,
                LineRead::TooLong => {
                    assert!(line.is_empty());
                    seen.push("<too long>".to_string());
                }
                LineRead::Line => seen.push(String::from_utf8(line.clone()).unwrap()),
            }
        }
        assert_eq!(
            seen,
            ["short", "<too long>", "after", "last-without-newline"]
        );
    }

    #[test]
    fn command_line_has_no_secrets_and_restricts_tools() {
        let sink = Arc::new(RecordingSink::default());
        let provider = ClaudeCodeProvider::new("http://127.0.0.1:1/mcp", "s3cret-token", sink)
            .with_model("sonnet");
        let args: Vec<String> = provider
            .command_args(Path::new("/tmp/x/mcp.json"), Path::new("/tmp/x/system.txt"))
            .into_iter()
            .map(|a| a.into_string().unwrap())
            .collect();
        assert!(args.iter().all(|a| !a.contains("s3cret-token")));
        let after = |flag: &str| args[args.iter().position(|a| a == flag).unwrap() + 1].clone();
        assert_eq!(args[0], "-p");
        assert_eq!(after("--output-format"), "stream-json");
        assert_eq!(after("--mcp-config"), "/tmp/x/mcp.json");
        assert_eq!(after("--tools"), "");
        assert_eq!(after("--allowedTools"), "mcp__onthefly");
        assert_eq!(after("--permission-mode"), "dontAsk");
        assert_eq!(after("--append-system-prompt-file"), "/tmp/x/system.txt");
        assert_eq!(after("--model"), "sonnet");
        for flag in [
            "--verbose",
            "--include-partial-messages",
            "--strict-mcp-config",
            "--no-session-persistence",
        ] {
            assert!(args.iter().any(|a| a == flag), "{flag}");
        }
        assert!(!args.iter().any(|a| a.contains("dangerously")));
    }

    #[test]
    fn only_a_plain_model_name_reaches_the_command_line() {
        let sink: Arc<dyn EventSink> = Arc::new(RecordingSink::default());
        let provider = |model: &str| ClaudeCodeProvider::new("http://127.0.0.1:1/mcp", "t", sink.clone()).with_model(model);
        for ok in ["sonnet", " haiku ", "claude-sonnet-5-6", "opus[1m]", "us.anthropic.claude-x:0"] {
            assert_eq!(provider(ok).model.as_deref(), Some(ok.trim()), "{ok}");
        }
        for bad in ["", "  ", "--dangerously-skip-permissions", "-p", "sonnet --tools Bash", "a;b", "a/b", "mô hình"] {
            assert_eq!(provider(bad).model, None, "{bad}");
        }
    }

    #[test]
    fn private_files_are_owner_only_and_removed_with_the_run() {
        let dir = private_dir().unwrap();
        let path = write_private(dir.path(), "mcp-", ".json", b"{\"secret\":true}").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"{\"secret\":true}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                std::fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        let root = dir.path().to_path_buf();
        drop(dir);
        assert!(!path.exists());
        assert!(!root.exists());
    }

    #[test]
    fn mcp_add_command_is_pasteable() {
        assert_eq!(
            claude_mcp_add_command("http://127.0.0.1:47821/mcp", "abc-123_XYZ"),
            "claude mcp add --transport http --scope user onthefly http://127.0.0.1:47821/mcp --header \"Authorization: Bearer abc-123_XYZ\""
        );
    }

    #[test]
    fn finds_an_executable_in_a_directory() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(executable_in(dir.path()), None);
        let name = candidate_names()[0];
        let path = dir.path().join(name);
        std::fs::write(&path, b"#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(executable_in(dir.path()), None, "not executable yet");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(executable_in(dir.path()), Some(path.clone()));
        let joined = child_path(&path).unwrap();
        assert_eq!(std::env::split_paths(&joined).next().unwrap(), dir.path());
    }

    #[tokio::test]
    async fn missing_executable_is_a_clean_failure() {
        let sink = Arc::new(RecordingSink::default());
        let provider = ClaudeCodeProvider::new("http://127.0.0.1:1/mcp", "t", sink.clone())
            .with_executable("/definitely/not/here/claude");
        let summary = provider
            .run("r1".into(), "hi".into(), CancellationToken::new())
            .await;
        assert!(!summary.ok);
        assert!(summary.message.starts_with("Could not start Claude Code"));
        let events = sink.events.lock().unwrap();
        assert!(
            matches!(&events[0], SessionEvent::RunStarted { run_id, prompt } if run_id == "r1" && prompt == "hi")
        );
        assert!(matches!(
            events.last().unwrap(),
            SessionEvent::RunFinished { ok: false, .. }
        ));
    }

    /// A stand-in `claude` script: proves the prompt arrives on stdin, the
    /// config file holds the token, events are streamed, and the temp files
    /// are gone afterwards.
    #[cfg(unix)]
    #[tokio::test]
    async fn runs_a_fake_cli_end_to_end_and_cleans_up() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let record = dir.path().join("record.txt");
        let script = dir.path().join("claude");
        std::fs::write(
            &script,
            format!(
                r#"#!/bin/sh
prompt=$(cat)
cfg=""
while [ $# -gt 0 ]; do
  if [ "$1" = "--mcp-config" ]; then cfg="$2"; fi
  shift
done
{{ echo "cfg=$cfg"; echo "prompt=$prompt"; echo "cwd=$(pwd)"; cat "$cfg"; echo; }} > "{record}"
echo '{{"type":"system","subtype":"init","mcp_servers":[{{"name":"onthefly","status":"connected"}}]}}'
echo '{{"type":"assistant","message":{{"id":"m1","content":[{{"type":"text","text":"Hi there."}}]}},"parent_tool_use_id":null}}'
echo '{{"type":"result","subtype":"success","is_error":false,"result":"Hi there.","total_cost_usd":0.5}}'
"#,
                record = record.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let sink = Arc::new(RecordingSink::default());
        let provider = ClaudeCodeProvider::new("http://127.0.0.1:9/mcp", "tok-en", sink.clone())
            .with_executable(&script);
        let summary = provider
            .run(
                "r2".into(),
                "say \"hi\"\nplease".into(),
                CancellationToken::new(),
            )
            .await;
        assert_eq!(
            summary,
            RunSummary {
                ok: true,
                message: "Hi there.".into(),
                cost_usd: Some(0.5)
            }
        );
        assert_eq!(sink.text(), "Hi there.");

        let record = std::fs::read_to_string(&record).unwrap();
        assert!(record.contains("prompt=say \"hi\"\nplease"));
        assert!(record.contains("\"Authorization\":\"Bearer tok-en\""));
        assert!(record.contains("\"url\":\"http://127.0.0.1:9/mcp\""));
        let cfg = record.lines().next().unwrap().strip_prefix("cfg=").unwrap();
        assert!(
            !Path::new(cfg).exists(),
            "config file must be deleted after the run"
        );
        assert!(!Path::new(cfg).parent().unwrap().exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancellation_kills_the_child() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("pid");
        let script = dir.path().join("claude");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\necho $$ > \"{}\"\nexec sleep 600\n",
                pidfile.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let sink = Arc::new(RecordingSink::default());
        let provider =
            ClaudeCodeProvider::new("http://127.0.0.1:9/mcp", "t", sink).with_executable(&script);
        let cancel = CancellationToken::new();
        let canceller = cancel.clone();
        let pidfile_for_wait = pidfile.clone();
        tokio::spawn(async move {
            for _ in 0..200 {
                if std::fs::read_to_string(&pidfile_for_wait).is_ok_and(|s| !s.trim().is_empty()) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            canceller.cancel();
        });
        let started = std::time::Instant::now();
        let summary = provider.run("r3".into(), "hi".into(), cancel).await;
        assert_eq!(
            summary,
            RunSummary {
                ok: false,
                message: CANCELLED.into(),
                cost_usd: None
            }
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        let pid = std::fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .to_string();
        let alive = std::process::Command::new("kill")
            .args(["-0", &pid])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(!alive, "child {pid} survived cancellation");
    }

    /// Real end-to-end run against the installed Claude Code and a server
    /// backed by `MockDesktop`. Uses the user's login and costs a little, so
    /// it only runs on request:
    /// `cargo test -p onthefly-agent real_claude -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "runs the real Claude Code CLI"]
    async fn real_claude_observes_through_our_mcp_server() {
        let mock = Arc::new(MockDesktop::new());
        let token = "e2e-test-token-5f3a9c1d7b2e4860";
        let server = crate::mcp::start_mcp_server(mock.clone(), 0, token.into())
            .await
            .unwrap();
        let sink = Arc::new(RecordingSink::default());
        let extra: Vec<String> = std::env::var("ONTHEFLY_TEST_CLAUDE_ARGS")
            .map(|s| s.split_whitespace().map(str::to_owned).collect())
            .unwrap_or_default();
        let provider =
            ClaudeCodeProvider::new(server.url.clone(), token, sink.clone()).with_extra_args(extra);
        let started = std::time::Instant::now();
        let summary = provider
            .run(
                "e2e".into(),
                "Call the observe tool once with screenshot=false and reply with the frontmost app name.".into(),
                CancellationToken::new(),
            )
            .await;
        println!("elapsed: {:?}", started.elapsed());
        println!("summary: {summary:?}");
        println!("streamed text: {:?}", sink.text());
        println!("observe calls: {:?}", mock.observe_calls.lock().unwrap());
        println!("actions: {:?}", mock.actions.lock().unwrap());
        assert!(summary.ok, "{}", summary.message);
        assert!(!mock.observe_calls.lock().unwrap().is_empty());
        assert!(summary.message.contains("Notes"));
    }
}
