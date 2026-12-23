//! Drive a run against any server that speaks the OpenAI Chat Completions
//! wire format: OpenAI itself, or a compatible server such as Ollama,
//! LM Studio, OpenRouter or vLLM. It is the same in-process tool loop as
//! [`super::AnthropicProvider`], over `POST {base_url}/chat/completions` with
//! `stream: true`, our tools as function definitions and `tool_calls` deltas.
//!
//! The request is kept to the fields every compatible server takes (`model`,
//! `stream`, `messages`, `tools`): no token limit, no sampling settings and no
//! vendor extras, because servers differ in which of those they reject.
//!
//! Chat Completions `tool` messages are text only, so a screenshot returned by
//! a tool is sent in a `user` message placed after all of that turn's tool
//! messages.
//!
//! Resource bounds: one request at a time, the response is parsed chunk by
//! chunk, only the newest [`KEEP_SCREENSHOTS`] screenshots stay in the
//! conversation, and a run ends after [`MAX_TURNS`] model turns. Costs are not
//! estimated: the prices of arbitrary servers are unknown.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use onthefly_types::{Desktop, EventSink, Lang};
use reqwest::header::HeaderValue;
use serde::Serialize;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::{
    CANCELLED, KEEP_SCREENSHOTS, Provider, RunSummary, SCREENSHOT_PLACEHOLDER, SYSTEM_PROMPT,
    emit_started, emit_text, failed, finish, http_client,
};
use crate::tools::{ToolContent, ToolOutput, call_tool, tool_specs};

/// Used when the configured address is empty.
pub const DEFAULT_OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
/// Used when the configured model is empty. OpenAI's flagship model, which
/// takes image input and function calling over Chat Completions (OpenAI model
/// documentation, read 2026-12).
pub const DEFAULT_OPENAI_MODEL: &str = "gpt-6.3-astra";

const OPENAI_HOST: &str = "api.openai.com";
/// Model turns per run. Each turn is one request; a turn may call tools.
const MAX_TURNS: usize = 60;
/// Tool calls taken from one turn; a server sending more is misbehaving.
const MAX_TOOL_CALLS: usize = 32;
/// Retries after the first attempt for rate limits, server errors and network errors.
const MAX_RETRIES: u32 = 3;
const MAX_RETRY_WAIT: Duration = Duration::from_secs(30);
/// No bytes for this long means the connection is dead. Roomier than for a
/// hosted API: a local server may be loading the model before its first byte.
const READ_TIMEOUT: Duration = Duration::from_secs(300);
/// Cap on one SSE line (or a whole non-streamed reply) and on an error body.
const MAX_SSE_LINE_BYTES: usize = 8 * 1024 * 1024;
const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;
/// Characters of a server's own error text shown to the user.
const MAX_ERROR_MESSAGE_CHARS: usize = 400;

/// Pick the text for the user's language.
macro_rules! tr {
    ($lang:expr, $en:expr, $vi:expr, $ja:expr $(,)?) => {
        match $lang {
            Lang::En => $en,
            Lang::Vi => $vi,
            Lang::Ja => $ja,
        }
    };
}

// ---------------------------------------------------------------- provider

pub struct OpenAiProvider {
    api_key: String,
    base_url: String,
    model: String,
    desktop: Arc<dyn Desktop>,
    sink: Arc<dyn EventSink>,
    lang: Lang,
    retry_base: Duration,
}

impl std::fmt::Debug for OpenAiProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the key.
        f.debug_struct("OpenAiProvider")
            .field("model", &self.model)
            .field("base_url", &self.base_url)
            .finish()
    }
}

impl OpenAiProvider {
    /// `api_key` may be empty (local servers need none): no `Authorization`
    /// header is sent then. `base_url` is the address up to and including the
    /// version segment, such as `https://api.openai.com/v1` or
    /// `http://localhost:11434/v1`; a trailing slash is trimmed and empty means
    /// [`DEFAULT_OPENAI_BASE_URL`]. An empty `model` means
    /// [`DEFAULT_OPENAI_MODEL`].
    pub fn new(
        api_key: String,
        base_url: String,
        model: String,
        desktop: Arc<dyn Desktop>,
        sink: Arc<dyn EventSink>,
    ) -> Self {
        let model = match model.trim() {
            "" => DEFAULT_OPENAI_MODEL.to_string(),
            model => model.to_string(),
        };
        Self {
            api_key: api_key.trim().to_string(),
            base_url: normalize_base_url(&base_url),
            model,
            desktop,
            sink,
            lang: Lang::default(),
            retry_base: Duration::from_secs(1),
        }
    }

    /// The language of the messages written for the user (errors and the
    /// like). English unless set.
    pub fn with_lang(mut self, lang: Lang) -> Self {
        self.lang = lang;
        self
    }

    /// The model id requests are sent with.
    pub fn model(&self) -> &str {
        &self.model
    }

    #[cfg(test)]
    fn for_test(mut self) -> Self {
        self.retry_base = Duration::from_millis(5);
        self
    }

    async fn run_inner(
        &self,
        run_id: &str,
        prompt: String,
        cancel: &CancellationToken,
    ) -> RunSummary {
        let lang = self.lang;
        let Some(endpoint) = Endpoint::parse(&self.base_url) else {
            return failed(tr!(
                lang,
                "The server address in OnTheFly settings is not valid. It should look like https://api.openai.com/v1 or http://localhost:11434/v1.",
                "Địa chỉ máy chủ trong cài đặt OnTheFly không hợp lệ. Địa chỉ cần có dạng https://api.openai.com/v1 hoặc http://localhost:11434/v1.",
                "OnTheFly の設定にあるサーバーのアドレスが正しくありません。https://api.openai.com/v1 や http://localhost:11434/v1 のような形式で入力してください。",
            ));
        };
        let authorization = if self.api_key.is_empty() {
            None
        } else {
            match HeaderValue::from_str(&format!("Bearer {}", self.api_key)) {
                Ok(mut value) => {
                    value.set_sensitive(true);
                    Some(value)
                }
                Err(_) => {
                    return failed(tr!(
                        lang,
                        "The API key contains characters that cannot be sent. Paste it again in OnTheFly settings.",
                        "Khóa API có ký tự không gửi được. Hãy dán lại khóa trong cài đặt OnTheFly.",
                        "API キーに送信できない文字が含まれています。OnTheFly の設定で貼り付け直してください。",
                    ));
                }
            }
        };
        let client = match http_client(READ_TIMEOUT) {
            Ok(client) => client,
            Err(e) => {
                return failed(tr!(
                    lang,
                    format!("Could not set up the HTTPS client: {e}"),
                    format!("Không thiết lập được kết nối HTTPS: {e}"),
                    format!("HTTPS クライアントを準備できませんでした: {e}"),
                ));
            }
        };
        let tools: Vec<Value> = tool_specs()
            .into_iter()
            .map(|spec| {
                json!({
                    "type": "function",
                    "function": {
                        "name": spec.name,
                        "description": spec.description,
                        "parameters": spec.input_schema,
                    }
                })
            })
            .collect();
        let mut messages: Vec<Value> = vec![
            json!({ "role": "system", "content": SYSTEM_PROMPT }),
            json!({ "role": "user", "content": prompt }),
        ];
        let mut emitted_text = false;
        let cancelled = || failed(cancelled_message(lang));
        let who = Who {
            label: &endpoint.label,
            model: &self.model,
            local: endpoint.local,
            has_key: authorization.is_some(),
        };

        for turn_no in 0..MAX_TURNS {
            if cancel.is_cancelled() {
                return cancelled();
            }
            trim_screenshots(&mut messages, KEEP_SCREENSHOTS);
            let body = match self.request_body(&tools, &messages) {
                Ok(body) => body,
                Err(e) => {
                    return failed(tr!(
                        lang,
                        format!("Could not build the request: {e}"),
                        format!("Không tạo được yêu cầu: {e}"),
                        format!("リクエストを作成できませんでした: {e}"),
                    ));
                }
            };
            let request = Request {
                client: &client,
                endpoint: &endpoint,
                authorization: authorization.as_ref(),
                turn_no,
            };
            let ctx = TurnContext {
                run_id,
                emitted_text: &mut emitted_text,
                turn_has_text: false,
            };
            let turn = match self.send_with_retry(&request, body, ctx, cancel).await {
                Ok(turn) => turn,
                Err(ApiError::Cancelled) => return cancelled(),
                Err(e) => return failed(e.user_message(lang, &who)),
            };

            let reply = turn.text.trim().to_string();
            match turn.finish_reason.as_deref() {
                // Cut off by a token limit. A tool call may be incomplete, so
                // nothing from this turn is run.
                Some("length") => {
                    return failed(tr!(
                        lang,
                        "The reply was cut off before it finished (the model reached its output limit).",
                        "Câu trả lời bị cắt trước khi xong (mô hình đã chạm giới hạn độ dài đầu ra).",
                        "返答が途中で打ち切られました（モデルの出力上限に達しました）。",
                    ));
                }
                Some("content_filter") => return failed(declined_message(lang)),
                _ => {}
            }
            // Some servers report "stop" on a turn that calls tools, so the
            // calls themselves decide, not the finish reason.
            if turn.calls.is_empty() {
                if reply.is_empty() && !turn.refusal.trim().is_empty() {
                    return failed(declined_message(lang));
                }
                let message = if reply.is_empty() {
                    tr!(lang, "Done.", "Xong.", "完了しました。").to_string()
                } else {
                    reply
                };
                return RunSummary {
                    ok: true,
                    message,
                    cost_usd: None,
                };
            }

            messages.push(assistant_message(&turn));
            let mut images: Vec<Value> = Vec::new();
            // One at a time, in order: these are actions on one desktop.
            for call in turn.calls {
                let output = match call.input {
                    Ok(input) => tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return cancelled(),
                        output = call_tool(&self.desktop, &call.name, &input) => output,
                    },
                    // Give the model its own malformed input back so it can retry.
                    Err(raw) => ToolOutput::error(json!({ "INVALID_JSON": raw }).to_string()),
                };
                messages.push(tool_message(&call.id, &call.name, output, &mut images));
            }
            // Tool messages must directly follow the assistant message, so the
            // screenshots of the whole turn go after the last of them.
            if !images.is_empty() {
                messages.push(json!({ "role": "user", "content": images }));
            }
        }
        failed(tr!(
            lang,
            format!("Stopped after {MAX_TURNS} steps without finishing. Ask again to continue."),
            format!("Đã dừng sau {MAX_TURNS} bước mà chưa xong. Hãy yêu cầu lại để tiếp tục."),
            format!(
                "{MAX_TURNS} ステップ実行しても完了しなかったため停止しました。続けるにはもう一度依頼してください。"
            ),
        ))
    }

    fn request_body(
        &self,
        tools: &[Value],
        messages: &[Value],
    ) -> Result<Bytes, serde_json::Error> {
        #[derive(Serialize)]
        struct Body<'a> {
            model: &'a str,
            stream: bool,
            messages: &'a [Value],
            tools: &'a [Value],
        }
        let body = Body {
            model: &self.model,
            stream: true,
            messages,
            tools,
        };
        serde_json::to_vec(&body).map(Bytes::from)
    }

    /// Send one request, retrying rate limits, server errors and network
    /// errors a bounded number of times with backoff. A failure after output
    /// has started is not retried (the user has already seen part of the reply).
    async fn send_with_retry(
        &self,
        request: &Request<'_>,
        body: Bytes,
        mut ctx: TurnContext<'_>,
        cancel: &CancellationToken,
    ) -> Result<Turn, ApiError> {
        let mut attempt = 0u32;
        loop {
            let error = match self
                .send_once(request, body.clone(), &mut ctx, cancel)
                .await
            {
                Ok(turn) => return Ok(turn),
                Err(e) => e,
            };
            let wait = match &error {
                ApiError::RateLimited {
                    retry_after,
                    quota: false,
                } => Some(retry_after.unwrap_or(self.retry_base * 2u32.pow(attempt))),
                ApiError::Overloaded { .. } | ApiError::Network(_) => {
                    Some(self.retry_base * 2u32.pow(attempt))
                }
                _ => None,
            };
            let Some(wait) = wait.filter(|_| attempt < MAX_RETRIES) else {
                return Err(error);
            };
            attempt += 1;
            tracing::debug!(attempt, ?wait, "retrying chat completions request");
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(ApiError::Cancelled),
                _ = tokio::time::sleep(wait.min(MAX_RETRY_WAIT)) => {}
            }
        }
    }

    async fn send_once(
        &self,
        request: &Request<'_>,
        body: Bytes,
        ctx: &mut TurnContext<'_>,
        cancel: &CancellationToken,
    ) -> Result<Turn, ApiError> {
        let mut http = request
            .client
            .post(&request.endpoint.url)
            .header("content-type", "application/json")
            .header("accept", "text/event-stream, application/json")
            .body(body);
        if let Some(authorization) = request.authorization {
            http = http.header(reqwest::header::AUTHORIZATION, authorization.clone());
        }
        let mut response = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(ApiError::Cancelled),
            response = http.send() => response.map_err(|e| {
                // without_url: keep request URLs out of error text.
                let refused = e.is_connect();
                let detail = e.without_url().to_string();
                // A local server that refuses the connection is not running
                // (or the address is wrong); waiting does not change that.
                if refused && request.endpoint.local {
                    ApiError::Unreachable(detail)
                } else {
                    ApiError::Network(detail)
                }
            })?,
        };

        let status = response.status().as_u16();
        if status != 200 {
            let retry_after = response
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<f64>().ok())
                .filter(|s| s.is_finite() && *s >= 0.0)
                .map(Duration::from_secs_f64);
            let raw = read_capped(&mut response, MAX_ERROR_BODY_BYTES, cancel).await?;
            let parsed: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
            return Err(ApiError::from_response(status, &parsed, retry_after));
        }

        let mut builder = TurnBuilder::default();
        let ended_early = || {
            ApiError::Network(
                tr!(
                    self.lang,
                    "the response ended early",
                    "phản hồi kết thúc giữa chừng",
                    "応答が途中で終わりました",
                )
                .to_string(),
            )
        };

        // A server that ignores `stream: true` answers with one JSON document.
        let is_json = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.to_ascii_lowercase().contains("application/json"));
        if is_json {
            let raw = read_capped(&mut response, MAX_SSE_LINE_BYTES, cancel).await?;
            let Ok(document) = serde_json::from_slice::<Value>(&raw) else {
                return Err(ended_early());
            };
            builder.apply(&document, |text| ctx.show(&self.sink, text))?;
            if !builder.received && builder.finish_reason.is_none() {
                return Err(ended_early());
            }
            return Ok(builder.finish(request.turn_no));
        }

        let mut decoder = SseDecoder::default();
        let mut open = true;
        while open && !builder.done {
            let chunk = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(ApiError::Cancelled),
                chunk = response.chunk() => chunk,
            };
            match chunk {
                Ok(Some(chunk)) => decoder.push(&chunk),
                // Dispatch a last event that was not followed by a blank line.
                Ok(None) => {
                    decoder.push(b"\n\n");
                    open = false;
                }
                Err(e) => {
                    return Err(builder.interrupted(ApiError::Network(e.without_url().to_string())));
                }
            }
            while !builder.done {
                match decoder.next_event() {
                    Ok(Some(SseEvent::Json(event))) => {
                        if let Err(e) = builder.apply(&event, |text| ctx.show(&self.sink, text)) {
                            return Err(builder.interrupted(e));
                        }
                    }
                    Ok(Some(SseEvent::Done)) => builder.done = true,
                    Ok(None) => break,
                    Err(e) => return Err(builder.interrupted(e)),
                }
            }
        }
        // Not every server sends `[DONE]`; a finish reason is as good.
        if builder.finish_reason.is_none() && !(builder.done && builder.received) {
            return Err(builder.interrupted(ended_early()));
        }
        Ok(builder.finish(request.turn_no))
    }
}

#[async_trait]
impl Provider for OpenAiProvider {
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
        let summary = self.run_inner(&run_id, super::with_context(prompt, &context), &cancel).await;
        finish(&self.sink, &run_id, summary)
    }
}

/// What every attempt of one turn's request shares.
struct Request<'a> {
    client: &'a reqwest::Client,
    endpoint: &'a Endpoint,
    authorization: Option<&'a HeaderValue>,
    turn_no: usize,
}

/// Read at most `cap` bytes of a response body.
async fn read_capped(
    response: &mut reqwest::Response,
    cap: usize,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, ApiError> {
    let mut raw: Vec<u8> = Vec::new();
    while raw.len() < cap {
        let chunk = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(ApiError::Cancelled),
            chunk = response.chunk() => chunk,
        };
        match chunk {
            Ok(Some(chunk)) => raw.extend_from_slice(&chunk[..chunk.len().min(cap - raw.len())]),
            _ => break,
        }
    }
    Ok(raw)
}

/// Where streamed text goes, and whether anything has been shown yet (used
/// to put a line break between the text of separate turns).
struct TurnContext<'a> {
    run_id: &'a str,
    emitted_text: &'a mut bool,
    turn_has_text: bool,
}

impl TurnContext<'_> {
    fn show(&mut self, sink: &Arc<dyn EventSink>, text: &str) {
        if text.is_empty() {
            return;
        }
        if !self.turn_has_text && *self.emitted_text {
            emit_text(sink, self.run_id, "\n");
        }
        self.turn_has_text = true;
        *self.emitted_text = true;
        emit_text(sink, self.run_id, text);
    }
}

// ----------------------------------------------------------------- address

/// Trim, drop trailing slashes, and accept a pasted full endpoint
/// (`.../chat/completions`). Empty means the default.
fn normalize_base_url(base_url: &str) -> String {
    let mut url = base_url.trim().trim_end_matches('/');
    if let Some(stripped) = url.strip_suffix("/chat/completions") {
        url = stripped.trim_end_matches('/');
    }
    if url.is_empty() {
        DEFAULT_OPENAI_BASE_URL.to_string()
    } else {
        url.to_string()
    }
}

#[derive(Debug, PartialEq)]
struct Endpoint {
    /// The full `.../chat/completions` URL.
    url: String,
    /// How the server is named to the user: "OpenAI", or host and port. Never
    /// the whole URL, which may carry a path or credentials.
    label: String,
    /// On this machine or the local network, where "is it running?" is the
    /// likely answer to a failed connection.
    local: bool,
}

impl Endpoint {
    fn parse(base_url: &str) -> Option<Self> {
        let parsed = reqwest::Url::parse(base_url).ok()?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return None;
        }
        let host = parsed
            .host_str()
            .filter(|h| !h.is_empty())?
            .to_ascii_lowercase();
        let label = if host == OPENAI_HOST {
            "OpenAI".to_string()
        } else {
            match parsed.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.clone(),
            }
        };
        let ip = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .ok();
        let local = match ip {
            Some(IpAddr::V4(ip)) => {
                ip.is_loopback() || ip.is_private() || ip.is_link_local() || ip.is_unspecified()
            }
            Some(IpAddr::V6(ip)) => ip.is_loopback() || ip.is_unspecified(),
            None => {
                host == "localhost"
                    || host.ends_with(".localhost")
                    || host.ends_with(".local")
                    || !host.contains('.')
            }
        };
        Some(Self {
            url: format!("{base_url}/chat/completions"),
            label,
            local,
        })
    }
}

// ------------------------------------------------------------------ errors

#[derive(Debug, PartialEq)]
enum ApiError {
    Cancelled,
    /// 401.
    Unauthorized,
    /// 404: an unknown model, or an address that is not a Chat Completions API.
    NotFound(String),
    /// 400 (also 413/422): something about the request itself.
    BadRequest {
        message: String,
        /// The conversation no longer fits the model's context window.
        context_overflow: bool,
    },
    /// 402 / 403 and anything else not worth retrying.
    Rejected {
        status: u16,
        message: String,
    },
    /// 429. `quota` means the account is out of credit, which waiting does not fix.
    RateLimited {
        retry_after: Option<Duration>,
        quota: bool,
    },
    /// A 5xx, or an error sent inside the stream (no status then).
    Overloaded {
        status: Option<u16>,
        message: String,
    },
    Network(String),
    /// A local server refused the connection; not retried.
    Unreachable(String),
    /// The stream broke after output had started; not retried.
    Interrupted(String),
}

/// The server's own description of an error. Servers disagree on the shape:
/// `{"error": {"message": ..}}` (OpenAI), `{"error": ".."}` (Ollama),
/// `{"message": ..}` or `{"detail": ..}`.
fn error_text(body: &Value) -> String {
    let error = &body["error"];
    error["message"]
        .as_str()
        .or(error.as_str())
        .or(body["message"].as_str())
        .or(body["detail"].as_str())
        .unwrap_or_default()
        .trim()
        .chars()
        .take(MAX_ERROR_MESSAGE_CHARS)
        .collect()
}

impl ApiError {
    /// Classify by status and the machine-readable `error.code` / `error.type`.
    fn from_response(status: u16, body: &Value, retry_after: Option<Duration>) -> Self {
        let message = error_text(body);
        let error = &body["error"];
        let is = |name: &str| error["code"] == name || error["type"] == name;
        match status {
            401 => ApiError::Unauthorized,
            404 => ApiError::NotFound(message),
            429 => {
                let quota = is("insufficient_quota");
                ApiError::RateLimited {
                    retry_after: retry_after.filter(|_| !quota),
                    quota,
                }
            }
            500..=599 => ApiError::Overloaded {
                status: Some(status),
                message,
            },
            400 | 413 | 422 => ApiError::BadRequest {
                message,
                context_overflow: is("context_length_exceeded"),
            },
            _ => ApiError::Rejected { status, message },
        }
    }

    /// An `error` object inside a 200 stream. Some gateways put the upstream
    /// HTTP status in `code`.
    fn from_stream(error: &Value) -> Self {
        let body = json!({ "error": error });
        match error["code"].as_u64() {
            Some(status @ 400..=599) => Self::from_response(status as u16, &body, None),
            _ => ApiError::Overloaded {
                status: None,
                message: error_text(&body),
            },
        }
    }

    fn user_message(&self, lang: Lang, who: &Who<'_>) -> String {
        let Who { label, model, .. } = *who;
        // ": the server's own words", or nothing when it gave none.
        let detail = |message: &str| match message {
            "" => String::new(),
            message => format!(": {message}"),
        };
        match self {
            ApiError::Cancelled => cancelled_message(lang),
            ApiError::Unauthorized if who.has_key => tr!(
                lang,
                format!("{label} rejected the API key (401). Check the key in OnTheFly settings."),
                format!(
                    "{label} từ chối khóa API (401). Hãy kiểm tra khóa trong cài đặt OnTheFly."
                ),
                format!(
                    "{label} が API キーを拒否しました (401)。OnTheFly の設定でキーを確認してください。"
                ),
            ),
            ApiError::Unauthorized => tr!(
                lang,
                format!("{label} needs an API key (401). Add one in OnTheFly settings."),
                format!("{label} yêu cầu khóa API (401). Hãy thêm khóa trong cài đặt OnTheFly."),
                format!(
                    "{label} には API キーが必要です (401)。OnTheFly の設定でキーを追加してください。"
                ),
            ),
            ApiError::NotFound(message) => {
                let detail = detail(message);
                tr!(
                    lang,
                    format!(
                        "The model \"{model}\" was not found on {label} (404), or the address is not an OpenAI-compatible API. Check the model and the address in OnTheFly settings{detail}"
                    ),
                    format!(
                        "Không tìm thấy mô hình \"{model}\" trên {label} (404), hoặc địa chỉ này không phải API tương thích OpenAI. Hãy kiểm tra mô hình và địa chỉ trong cài đặt OnTheFly{detail}"
                    ),
                    format!(
                        "{label} にモデル「{model}」が見つからないか、アドレスが OpenAI 互換 API ではありません (404)。OnTheFly の設定でモデルとアドレスを確認してください{detail}"
                    ),
                )
            }
            ApiError::BadRequest {
                context_overflow: true,
                ..
            } => tr!(
                lang,
                format!(
                    "The conversation grew too long for the model \"{model}\". Ask again with a smaller task."
                ),
                format!(
                    "Cuộc trò chuyện đã quá dài so với mô hình \"{model}\". Hãy yêu cầu lại với một việc nhỏ hơn."
                ),
                format!(
                    "会話がモデル「{model}」には長くなりすぎました。作業を小さくして、もう一度依頼してください。"
                ),
            ),
            ApiError::BadRequest { message, .. } => {
                let detail = detail(message);
                // There is no standard error code for a model without tool
                // or image support, so the server's wording only picks which
                // hint to add. Its own message is always shown as it came.
                let lower = message.to_lowercase();
                let about_tools = lower.contains("tool") || lower.contains("function");
                let about_images = ["image", "vision", "multimodal", "multi-modal"]
                    .iter()
                    .any(|word| lower.contains(word));
                let hint = match (about_tools, about_images) {
                    (true, false) => tr!(
                        lang,
                        format!(
                            "The model \"{model}\" may not support tool calling, which OnTheFly needs to act. Choose a model that supports tools."
                        ),
                        format!(
                            "Mô hình \"{model}\" có thể không hỗ trợ gọi công cụ (tool calling), thứ OnTheFly cần để thao tác. Hãy chọn mô hình có hỗ trợ công cụ."
                        ),
                        format!(
                            "モデル「{model}」は、OnTheFly の操作に必要なツール呼び出しに対応していない可能性があります。ツールに対応したモデルを選んでください。"
                        ),
                    ),
                    (false, true) => tr!(
                        lang,
                        format!(
                            "The model \"{model}\" may not support image input, which OnTheFly needs to see the screen. Choose a model that supports images (vision)."
                        ),
                        format!(
                            "Mô hình \"{model}\" có thể không hỗ trợ đầu vào hình ảnh, thứ OnTheFly cần để nhìn màn hình. Hãy chọn mô hình có hỗ trợ hình ảnh (vision)."
                        ),
                        format!(
                            "モデル「{model}」は、OnTheFly が画面を見るために必要な画像入力に対応していない可能性があります。画像（ビジョン）に対応したモデルを選んでください。"
                        ),
                    ),
                    _ => tr!(
                        lang,
                        format!(
                            "OnTheFly needs a model that supports both tool calling and image input. If \"{model}\" does not, choose one that does."
                        ),
                        format!(
                            "OnTheFly cần mô hình hỗ trợ cả gọi công cụ (tool calling) lẫn đầu vào hình ảnh. Nếu \"{model}\" không hỗ trợ, hãy chọn mô hình khác."
                        ),
                        format!(
                            "OnTheFly には、ツール呼び出しと画像入力の両方に対応したモデルが必要です。「{model}」が対応していない場合は、別のモデルを選んでください。"
                        ),
                    ),
                };
                tr!(
                    lang,
                    format!("{label} rejected the request (400){detail}\n{hint}"),
                    format!("{label} từ chối yêu cầu (400){detail}\n{hint}"),
                    format!("{label} がリクエストを拒否しました (400){detail}\n{hint}"),
                )
            }
            ApiError::Rejected {
                status: 402,
                message,
            } => {
                let detail = detail(message);
                tr!(
                    lang,
                    format!("{label} reported a billing problem (402){detail}"),
                    format!("{label} báo có vấn đề về thanh toán (402){detail}"),
                    format!("{label} から支払いに関する問題が報告されました (402){detail}"),
                )
            }
            ApiError::Rejected {
                status: 403,
                message,
            } => {
                let detail = detail(message);
                tr!(
                    lang,
                    format!("{label} does not allow this API key to do that (403){detail}"),
                    format!("{label} không cho phép khóa API này thực hiện việc đó (403){detail}"),
                    format!(
                        "{label} では、この API キーでその操作を行うことが許可されていません (403){detail}"
                    ),
                )
            }
            ApiError::Rejected { status, message } => {
                let detail = detail(message);
                tr!(
                    lang,
                    format!("{label} returned an error ({status}){detail}"),
                    format!("{label} trả về lỗi ({status}){detail}"),
                    format!("{label} がエラーを返しました ({status}){detail}"),
                )
            }
            ApiError::RateLimited { quota: true, .. } => tr!(
                lang,
                format!(
                    "The {label} account has run out of quota or credit (429). Check its plan and billing."
                ),
                format!(
                    "Tài khoản {label} đã hết hạn mức hoặc hết tiền (429). Hãy kiểm tra gói dịch vụ và thanh toán của tài khoản."
                ),
                format!(
                    "{label} のアカウントの利用枠またはクレジットがなくなりました (429)。プランと支払い状況を確認してください。"
                ),
            ),
            ApiError::RateLimited { .. } => tr!(
                lang,
                format!(
                    "{label} is rate limiting requests (429) and retries did not get through. Wait a minute and try again."
                ),
                format!(
                    "{label} đang giới hạn tần suất yêu cầu (429) và các lần thử lại đều không qua. Hãy đợi một phút rồi thử lại."
                ),
                format!(
                    "{label} がリクエスト数を制限しており (429)、再試行しても通りませんでした。1 分ほど待ってからもう一度お試しください。"
                ),
            ),
            ApiError::Overloaded { status, message } => {
                let status = status.map(|s| format!(" ({s})")).unwrap_or_default();
                let detail = detail(message);
                tr!(
                    lang,
                    format!(
                        "{label} is overloaded or had a server error{status} and retries did not get through. Try again shortly{detail}"
                    ),
                    format!(
                        "{label} đang quá tải hoặc gặp lỗi máy chủ{status} và các lần thử lại đều không qua. Hãy thử lại sau ít phút{detail}"
                    ),
                    format!(
                        "{label} が混雑しているか、サーバーエラーが発生しており{status}、再試行しても通りませんでした。しばらくしてからもう一度お試しください{detail}"
                    ),
                )
            }
            ApiError::Network(message) | ApiError::Unreachable(message) if who.local => tr!(
                lang,
                format!(
                    "Could not reach the model server at {label}. Check the address in OnTheFly settings and that the server is running. ({message})"
                ),
                format!(
                    "Không kết nối được tới máy chủ mô hình tại {label}. Hãy kiểm tra địa chỉ trong cài đặt OnTheFly và chắc chắn máy chủ đang chạy. ({message})"
                ),
                format!(
                    "{label} のモデルサーバーに接続できませんでした。OnTheFly の設定のアドレスと、サーバーが起動していることを確認してください。({message})"
                ),
            ),
            ApiError::Network(message) | ApiError::Unreachable(message) => tr!(
                lang,
                format!(
                    "Could not reach {label}: {message}. Check the internet connection and the address in OnTheFly settings."
                ),
                format!(
                    "Không kết nối được tới {label}: {message}. Hãy kiểm tra kết nối mạng và địa chỉ trong cài đặt OnTheFly."
                ),
                format!(
                    "{label} に接続できませんでした: {message}。インターネット接続と OnTheFly の設定のアドレスを確認してください。"
                ),
            ),
            ApiError::Interrupted(message) => tr!(
                lang,
                format!("The connection to {label} was interrupted: {message}"),
                format!("Kết nối tới {label} bị gián đoạn: {message}"),
                format!("{label} との接続が中断されました: {message}"),
            ),
        }
    }
}

/// Who an error message is about.
#[derive(Clone, Copy)]
struct Who<'a> {
    label: &'a str,
    model: &'a str,
    local: bool,
    has_key: bool,
}

fn cancelled_message(lang: Lang) -> String {
    tr!(lang, CANCELLED, "Đã hủy.", "キャンセルしました。").to_string()
}

fn declined_message(lang: Lang) -> String {
    tr!(
        lang,
        "The model declined this request.",
        "Mô hình đã từ chối yêu cầu này.",
        "モデルがこのリクエストを拒否しました。",
    )
    .to_string()
}

// ----------------------------------------------------------- SSE decoding

#[derive(Debug, PartialEq)]
enum SseEvent {
    Json(Value),
    /// The `[DONE]` sentinel.
    Done,
}

/// Incremental Server-Sent Events decoder for `data:` payloads. Payloads that
/// are neither JSON nor `[DONE]` are skipped (some gateways send keep-alives).
#[derive(Default)]
struct SseDecoder {
    buffer: Vec<u8>,
    /// Bytes of `buffer` already scanned for a newline.
    scanned: usize,
    data: Vec<u8>,
}

impl SseDecoder {
    fn push(&mut self, chunk: &[u8]) {
        self.buffer.extend_from_slice(chunk);
    }

    fn next_event(&mut self) -> Result<Option<SseEvent>, ApiError> {
        loop {
            let Some(offset) = self.buffer[self.scanned..].iter().position(|b| *b == b'\n') else {
                self.scanned = self.buffer.len();
                if self.buffer.len() > MAX_SSE_LINE_BYTES {
                    return Err(ApiError::Network(
                        "the response contained an oversized line".into(),
                    ));
                }
                return Ok(None);
            };
            let end = self.scanned + offset;
            let mut line = &self.buffer[..end];
            if line.last() == Some(&b'\r') {
                line = &line[..line.len() - 1];
            }
            let mut event = None;
            if line.is_empty() {
                // Blank line: dispatch what has accumulated.
                if !self.data.is_empty() {
                    event = if self.data.trim_ascii() == b"[DONE]" {
                        Some(SseEvent::Done)
                    } else {
                        serde_json::from_slice::<Value>(&self.data)
                            .ok()
                            .map(SseEvent::Json)
                    };
                    self.data.clear();
                }
            } else if let Some(rest) = line.strip_prefix(b"data:") {
                let rest = rest.strip_prefix(b" ").unwrap_or(rest);
                if !self.data.is_empty() {
                    self.data.push(b'\n');
                }
                // The line is capped; so is an event made of many lines.
                if self.data.len() + rest.len() > MAX_SSE_LINE_BYTES {
                    return Err(ApiError::Network(
                        "the response contained an oversized event".into(),
                    ));
                }
                self.data.extend_from_slice(rest);
            }
            // `event:`, `id:`, `retry:` and comment lines are not needed.
            self.buffer.drain(..=end);
            self.scanned = 0;
            if event.is_some() {
                return Ok(event);
            }
        }
    }
}

// ----------------------------------------------------- building one turn

#[derive(Debug, PartialEq)]
struct ToolCall {
    id: String,
    name: String,
    /// Parsed arguments, or the raw text when it was not a JSON object.
    input: Result<Value, String>,
}

/// One completed assistant turn.
#[derive(Debug, Default)]
struct Turn {
    text: String,
    calls: Vec<ToolCall>,
    finish_reason: Option<String>,
    /// OpenAI's separate refusal text, when the model declined.
    refusal: String,
}

#[derive(Default)]
struct PartialCall {
    index: u64,
    id: String,
    name: String,
    arguments: String,
}

/// Rebuilds a turn from `chat.completion.chunk` events (or from one whole
/// `chat.completion` document).
#[derive(Default)]
struct TurnBuilder {
    text: String,
    calls: Vec<PartialCall>,
    finish_reason: Option<String>,
    refusal: String,
    /// `[DONE]` was seen.
    done: bool,
    /// Any text or tool call data has arrived.
    received: bool,
}

impl TurnBuilder {
    fn apply(&mut self, event: &Value, mut show: impl FnMut(&str)) -> Result<(), ApiError> {
        if let Some(error) = event.get("error").filter(|e| !e.is_null()) {
            return Err(ApiError::from_stream(error));
        }
        // One choice is requested; a usage-only chunk has none.
        let Some(choice) = event["choices"].get(0) else {
            return Ok(());
        };
        // Streamed chunks carry `delta`; a whole document carries `message`.
        let delta = match &choice["delta"] {
            delta if delta.is_object() => delta,
            _ => &choice["message"],
        };
        match &delta["content"] {
            Value::String(text) => self.push_text(text, &mut show),
            // Content as a list of parts.
            Value::Array(parts) => {
                for part in parts {
                    if let Some(text) = part["text"].as_str() {
                        self.push_text(text, &mut show);
                    }
                }
            }
            _ => {}
        }
        if let Some(refusal) = delta["refusal"].as_str() {
            self.refusal.push_str(refusal);
        }
        if let Some(calls) = delta["tool_calls"].as_array() {
            for call in calls {
                self.push_call(call);
            }
        }
        if let Some(reason) = choice["finish_reason"].as_str() {
            self.finish_reason = Some(reason.to_string());
        }
        Ok(())
    }

    fn push_text(&mut self, text: &str, show: &mut impl FnMut(&str)) {
        if !text.is_empty() {
            self.received = true;
            self.text.push_str(text);
            show(text);
        }
    }

    /// Merge one `tool_calls` delta into the call it belongs to. Calls are
    /// keyed by `index`; servers that leave it out, or reuse one index for
    /// several calls, are told apart by a new `id` or a repeated `name`.
    fn push_call(&mut self, delta: &Value) {
        let id = delta["id"].as_str().filter(|id| !id.is_empty());
        let function = &delta["function"];
        let name = function["name"].as_str().filter(|name| !name.is_empty());
        let starts_another = |current: &PartialCall| match id {
            Some(id) => !current.id.is_empty() && current.id != id,
            None => name.is_some() && !current.name.is_empty(),
        };
        let index = delta["index"].as_u64();
        let existing = match index {
            Some(index) => self.calls.iter().rposition(|call| call.index == index),
            None => self.calls.len().checked_sub(1),
        }
        .filter(|position| !starts_another(&self.calls[*position]));
        let position = match existing {
            Some(position) => position,
            None => {
                if self.calls.len() >= MAX_TOOL_CALLS {
                    return;
                }
                let next = self.calls.iter().map(|call| call.index + 1).max();
                self.calls.push(PartialCall {
                    index: index.unwrap_or(next.unwrap_or(0)),
                    ..PartialCall::default()
                });
                self.calls.len() - 1
            }
        };
        self.received = true;
        let call = &mut self.calls[position];
        if let Some(id) = id.filter(|_| call.id.is_empty()) {
            call.id = id.to_string();
        }
        // The name arrives whole; some servers repeat it on every delta.
        if let Some(name) = name.filter(|_| call.name.is_empty()) {
            call.name = name.to_string();
        }
        match &function["arguments"] {
            Value::String(part) => call.arguments.push_str(part),
            // Arguments already parsed into an object instead of JSON text.
            arguments @ Value::Object(_) => call.arguments = arguments.to_string(),
            _ => {}
        }
    }

    /// Wrap a mid-stream failure: retryable only if nothing has arrived yet.
    fn interrupted(&self, error: ApiError) -> ApiError {
        if !self.received {
            return error;
        }
        match error {
            ApiError::Network(message) | ApiError::Overloaded { message, .. } => {
                ApiError::Interrupted(message)
            }
            other => other,
        }
    }

    fn finish(mut self, turn_no: usize) -> Turn {
        // Stable: calls that share an index keep their arrival order.
        self.calls.sort_by_key(|call| call.index);
        let calls = self
            .calls
            .into_iter()
            .filter(|call| !(call.name.is_empty() && call.arguments.trim().is_empty()))
            .enumerate()
            .map(|(n, call)| {
                // Strict parse: compatible servers do not all validate arguments.
                let input = if call.arguments.trim().is_empty() {
                    Ok(json!({}))
                } else {
                    serde_json::from_str::<Value>(&call.arguments)
                        .ok()
                        .filter(Value::is_object)
                        .ok_or(call.arguments)
                };
                ToolCall {
                    // A tool message needs an id to answer; make one if the server gave none.
                    id: if call.id.is_empty() {
                        format!("call_{turn_no}_{n}")
                    } else {
                        call.id
                    },
                    name: call.name,
                    input,
                }
            })
            .collect();
        Turn {
            text: self.text,
            calls,
            finish_reason: self.finish_reason,
            refusal: self.refusal,
        }
    }
}

// ------------------------------------------------------- history upkeep

/// The assistant turn as it must be sent back before its tool results.
fn assistant_message(turn: &Turn) -> Value {
    let mut message = Map::new();
    message.insert("role".into(), json!("assistant"));
    message.insert(
        "content".into(),
        if turn.text.is_empty() {
            Value::Null
        } else {
            json!(turn.text)
        },
    );
    if !turn.calls.is_empty() {
        let calls: Vec<Value> = turn
            .calls
            .iter()
            .map(|call| {
                // Arguments that did not parse are replayed as an empty
                // object (servers re-parse them); the model gets its raw
                // text back in the tool result instead.
                let arguments = match &call.input {
                    Ok(input) => input.to_string(),
                    Err(_) => "{}".to_string(),
                };
                json!({
                    "id": call.id,
                    "type": "function",
                    "function": { "name": call.name, "arguments": arguments }
                })
            })
            .collect();
        message.insert("tool_calls".into(), Value::Array(calls));
    }
    Value::Object(message)
}

/// The text of a tool result as a `tool` message. Its images are appended to
/// `images` as content parts for the `user` message that follows the turn's
/// tool messages.
fn tool_message(call_id: &str, name: &str, output: ToolOutput, images: &mut Vec<Value>) -> Value {
    let mut text = String::new();
    let mut attached = 0usize;
    for part in output.content {
        match part {
            ToolContent::Text(part) => {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&part);
            }
            ToolContent::Image { mime, base64 } => {
                attached += 1;
                images.push(json!({
                    "type": "text",
                    "text": format!("[screenshot returned by {name}, tool call {call_id}]")
                }));
                images.push(json!({
                    "type": "image_url",
                    "image_url": { "url": format!("data:{mime};base64,{base64}") }
                }));
            }
        }
    }
    // There is no error flag on a tool message, so say it in the text.
    if output.is_error {
        text.insert_str(0, "ERROR: ");
    }
    if attached > 0 {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str("[the screenshot follows in the next user message]");
    }
    if text.is_empty() {
        text.push_str("(no output)");
    }
    json!({ "role": "tool", "tool_call_id": call_id, "content": text })
}

/// Keep only the newest `keep` images in the conversation, replacing older
/// ones with a short text placeholder. Returns how many were replaced.
/// Screenshots dominate both memory and input tokens, and an old one is
/// rarely worth either.
fn trim_screenshots(messages: &mut [Value], keep: usize) -> usize {
    let mut seen = 0;
    let mut replaced = 0;
    for message in messages.iter_mut().rev() {
        let Some(parts) = message.get_mut("content").and_then(Value::as_array_mut) else {
            continue;
        };
        for part in parts.iter_mut().rev() {
            if part["type"] == "image_url" {
                seen += 1;
                if seen > keep {
                    *part = json!({ "type": "text", "text": SCREENSHOT_PLACEHOLDER });
                    replaced += 1;
                }
            }
        }
    }
    replaced
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{MockDesktop, RecordingSink, TINY_PNG_BASE64};
    use onthefly_types::SessionEvent;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    const LANGS: [Lang; 3] = [Lang::En, Lang::Vi, Lang::Ja];

    // -------------------------------------------------- pure-logic tests

    fn provider(api_key: &str, base_url: &str, model: &str) -> OpenAiProvider {
        OpenAiProvider::new(
            api_key.into(),
            base_url.into(),
            model.into(),
            Arc::new(MockDesktop::new()),
            Arc::new(RecordingSink::default()),
        )
    }

    #[test]
    fn empty_settings_mean_the_defaults_and_debug_hides_the_key() {
        let p = provider("  sk-secret-value ", "  ", " ");
        assert_eq!(p.model(), DEFAULT_OPENAI_MODEL);
        assert_eq!(p.base_url, DEFAULT_OPENAI_BASE_URL);
        assert_eq!(p.api_key, "sk-secret-value");
        assert!(!format!("{p:?}").contains("secret"));
        assert_eq!(provider("", "", " my-model ").model(), "my-model");
    }

    #[test]
    fn base_urls_are_normalized() {
        for (given, expected) in [
            ("http://localhost:11434/v1/", "http://localhost:11434/v1"),
            ("http://localhost:11434/v1///", "http://localhost:11434/v1"),
            (
                " https://openrouter.ai/api/v1 ",
                "https://openrouter.ai/api/v1",
            ),
            (
                "http://localhost:1234/v1/chat/completions/",
                "http://localhost:1234/v1",
            ),
            ("/", DEFAULT_OPENAI_BASE_URL),
        ] {
            assert_eq!(normalize_base_url(given), expected, "{given}");
        }
    }

    #[test]
    fn endpoints_are_labelled_without_the_path_and_local_ones_are_recognised() {
        let e = Endpoint::parse(DEFAULT_OPENAI_BASE_URL).unwrap();
        assert_eq!(
            e,
            Endpoint {
                url: "https://api.openai.com/v1/chat/completions".into(),
                label: "OpenAI".into(),
                local: false,
            }
        );
        let e = Endpoint::parse("http://user:pass@localhost:11434/v1").unwrap();
        assert_eq!(e.label, "localhost:11434");
        assert!(e.local);
        for (url, local) in [
            ("http://127.0.0.1:1234/v1", true),
            ("http://[::1]:8000/v1", true),
            ("http://192.168.1.20:8000/v1", true),
            ("http://10.0.0.5/v1", true),
            ("http://0.0.0.0:8080/v1", true),
            ("http://studio.local:1234/v1", true),
            ("http://gpu-box:8000/v1", true),
            ("https://openrouter.ai/api/v1", false),
            ("http://8.8.8.8/v1", false),
        ] {
            assert_eq!(Endpoint::parse(url).unwrap().local, local, "{url}");
        }
        for bad in [
            "localhost:11434/v1",
            "ftp://example.com/v1",
            "not a url",
            "http://",
        ] {
            assert_eq!(Endpoint::parse(bad), None, "{bad}");
        }
    }

    fn image_turn(id: &str) -> [Value; 3] {
        [
            json!({ "role": "assistant", "content": null, "tool_calls": [
                { "id": id, "type": "function", "function": { "name": "observe", "arguments": "{}" } }
            ]}),
            json!({ "role": "tool", "tool_call_id": id, "content": format!("elements for {id}") }),
            json!({ "role": "user", "content": [
                { "type": "text", "text": format!("[screenshot {id}]") },
                { "type": "image_url", "image_url": { "url": "data:image/png;base64,AAAA" } }
            ]}),
        ]
    }

    fn has_image(message: &Value) -> bool {
        message["content"]
            .as_array()
            .is_some_and(|parts| parts.iter().any(|p| p["type"] == "image_url"))
    }

    #[test]
    fn trimming_keeps_only_the_newest_screenshots() {
        let mut messages = vec![
            json!({ "role": "system", "content": "rules" }),
            json!({ "role": "user", "content": "do the thing" }),
        ];
        for i in 0..5 {
            messages.extend(image_turn(&format!("t{i}")));
        }
        assert_eq!(trim_screenshots(&mut messages, 2), 3);
        let kept: Vec<bool> = messages
            .iter()
            .filter(|m| m["content"].is_array())
            .map(has_image)
            .collect();
        assert_eq!(kept, [false, false, false, true, true]);
        // Replaced in place: the label and the tool text are untouched.
        assert_eq!(messages[3]["content"], "elements for t0");
        assert_eq!(messages[4]["content"][0]["text"], "[screenshot t0]");
        assert_eq!(
            messages[4]["content"][1],
            json!({ "type": "text", "text": SCREENSHOT_PLACEHOLDER })
        );
        // Idempotent, and a new screenshot pushes exactly one more out.
        assert_eq!(trim_screenshots(&mut messages, 2), 0);
        messages.extend(image_turn("t5"));
        assert_eq!(trim_screenshots(&mut messages, 2), 1);
        assert_eq!(
            serde_json::to_string(&messages)
                .unwrap()
                .matches("AAAA")
                .count(),
            2
        );
    }

    #[test]
    fn tool_results_split_into_text_and_a_later_image() {
        let mut images = Vec::new();
        let output = ToolOutput {
            content: vec![
                ToolContent::Text("Notes".into()),
                ToolContent::Image {
                    mime: "image/jpeg".into(),
                    base64: "QUJD".into(),
                },
                ToolContent::Text("3 elements".into()),
            ],
            is_error: false,
        };
        let message = tool_message("call_1", "observe", output, &mut images);
        assert_eq!(
            message,
            json!({ "role": "tool", "tool_call_id": "call_1",
                "content": "Notes\n3 elements\n[the screenshot follows in the next user message]" })
        );
        assert_eq!(images.len(), 2);
        assert!(images[0]["text"].as_str().unwrap().contains("call_1"));
        assert_eq!(
            images[1],
            json!({ "type": "image_url", "image_url": { "url": "data:image/jpeg;base64,QUJD" } })
        );

        let failed = tool_message(
            "call_2",
            "click",
            ToolOutput::error("no such element"),
            &mut images,
        );
        assert_eq!(failed["content"], "ERROR: no such element");
        let empty = ToolOutput {
            content: Vec::new(),
            is_error: false,
        };
        assert_eq!(
            tool_message("c", "wait", empty, &mut images)["content"],
            "(no output)"
        );
        assert_eq!(images.len(), 2);
    }

    #[test]
    fn sse_decoder_handles_arbitrary_chunk_boundaries() {
        let stream = ": keep-alive\r\n\r\nevent: x\r\ndata: {\"n\":1}\r\n\r\ndata: OPENROUTER PROCESSING\n\ndata:{\"text\":\"h\u{e9}llo \u{1F600}\"}\n\ndata: {\"n\":\ndata: 3}\n\ndata: [DONE]\n\n";
        for size in [1, 2, 3, 7, 64, stream.len()] {
            let mut decoder = SseDecoder::default();
            let mut events = Vec::new();
            for chunk in stream.as_bytes().chunks(size) {
                decoder.push(chunk);
                while let Some(event) = decoder.next_event().unwrap() {
                    events.push(event);
                }
            }
            assert_eq!(
                events,
                [
                    SseEvent::Json(json!({"n": 1})),
                    SseEvent::Json(json!({"text": "h\u{e9}llo \u{1F600}"})),
                    SseEvent::Json(json!({"n": 3})),
                    SseEvent::Done,
                ],
                "chunk size {size}"
            );
        }
    }

    fn chunk(delta: Value, finish_reason: Option<&str>) -> Value {
        json!({ "id": "chatcmpl-1", "object": "chat.completion.chunk",
            "choices": [{ "index": 0, "delta": delta, "finish_reason": finish_reason }] })
    }

    fn build(events: &[Value]) -> (Result<Turn, ApiError>, String) {
        let mut builder = TurnBuilder::default();
        let mut shown = String::new();
        for event in events {
            if let Err(e) = builder.apply(event, |text| shown.push_str(text)) {
                return (Err(builder.interrupted(e)), shown);
            }
        }
        (Ok(builder.finish(7)), shown)
    }

    #[test]
    fn turn_builder_accumulates_tool_calls_by_index() {
        let events = [
            chunk(json!({"role": "assistant", "content": ""}), None),
            chunk(json!({"content": "Let me "}), None),
            chunk(json!({"content": "look."}), None),
            // Headers for both calls, then their arguments interleaved and out of order.
            chunk(
                json!({"tool_calls": [{"index": 1, "id": "call_b", "type": "function", "function": {"name": "click", "arguments": ""}}]}),
                None,
            ),
            chunk(
                json!({"tool_calls": [{"index": 0, "id": "call_a", "type": "function", "function": {"name": "observe", "arguments": ""}}]}),
                None,
            ),
            chunk(
                json!({"tool_calls": [{"index": 1, "function": {"arguments": "{\"elem"}}]}),
                None,
            ),
            chunk(
                json!({"tool_calls": [{"index": 0, "function": {"arguments": "{\"screenshot\":"}}]}),
                None,
            ),
            chunk(
                json!({"tool_calls": [
                    {"index": 0, "function": {"arguments": " true}"}},
                    {"index": 1, "function": {"arguments": "ent\":\"e1\"}"}}
                ]}),
                None,
            ),
            chunk(json!({}), Some("tool_calls")),
            // A usage-only chunk, as sent with stream_options.include_usage.
            json!({"choices": [], "usage": {"prompt_tokens": 10, "completion_tokens": 5}}),
        ];
        let (turn, shown) = build(&events);
        let turn = turn.unwrap();
        assert_eq!(shown, "Let me look.");
        assert_eq!(turn.text, "Let me look.");
        assert_eq!(turn.finish_reason.as_deref(), Some("tool_calls"));
        assert_eq!(
            turn.calls,
            [
                ToolCall {
                    id: "call_a".into(),
                    name: "observe".into(),
                    input: Ok(json!({"screenshot": true}))
                },
                ToolCall {
                    id: "call_b".into(),
                    name: "click".into(),
                    input: Ok(json!({"element": "e1"}))
                },
            ]
        );
        assert_eq!(
            assistant_message(&turn),
            json!({ "role": "assistant", "content": "Let me look.", "tool_calls": [
                { "id": "call_a", "type": "function", "function": { "name": "observe", "arguments": "{\"screenshot\":true}" } },
                { "id": "call_b", "type": "function", "function": { "name": "click", "arguments": "{\"element\":\"e1\"}" } }
            ]})
        );
    }

    #[test]
    fn turn_builder_tolerates_servers_that_bend_the_format() {
        // No index, no id, arguments already an object, name on every call.
        let events = [chunk(
            json!({"content": [{"type": "text", "text": "Hi"}], "tool_calls": [
                {"function": {"name": "status", "arguments": {}}},
                {"function": {"name": "wait", "arguments": {"seconds": 1}}}
            ]}),
            Some("stop"),
        )];
        let turn = build(&events).0.unwrap();
        assert_eq!(turn.text, "Hi");
        assert_eq!(
            turn.calls,
            [
                ToolCall {
                    id: "call_7_0".into(),
                    name: "status".into(),
                    input: Ok(json!({}))
                },
                ToolCall {
                    id: "call_7_1".into(),
                    name: "wait".into(),
                    input: Ok(json!({"seconds": 1}))
                },
            ]
        );

        // One index reused for two calls with different ids; the name repeated on each delta.
        let events = [
            chunk(
                json!({"tool_calls": [{"index": 0, "id": "a", "function": {"name": "status", "arguments": "{"}}]}),
                None,
            ),
            chunk(
                json!({"tool_calls": [{"index": 0, "id": "a", "function": {"name": "status", "arguments": "}"}}]}),
                None,
            ),
            chunk(
                json!({"tool_calls": [{"index": 0, "id": "b", "function": {"name": "observe", "arguments": "{}"}}]}),
                None,
            ),
        ];
        let turn = build(&events).0.unwrap();
        let ids: Vec<_> = turn
            .calls
            .iter()
            .map(|c| (c.id.as_str(), c.name.as_str()))
            .collect();
        assert_eq!(ids, [("a", "status"), ("b", "observe")]);
        assert!(turn.calls.iter().all(|c| c.input == Ok(json!({}))));

        // A whole (non-streamed) document.
        let document = json!({"object": "chat.completion", "choices": [{"index": 0, "finish_reason": "stop",
            "message": {"role": "assistant", "content": "All done.", "refusal": null}}]});
        let turn = build(&[document]).0.unwrap();
        assert_eq!((turn.text.as_str(), turn.calls.len()), ("All done.", 0));
    }

    #[test]
    fn malformed_tool_arguments_are_not_runnable_and_calls_are_capped() {
        let events = [
            chunk(
                json!({"tool_calls": [{"index": 0, "id": "a", "function": {"name": "click", "arguments": "{\"element\": \"e1\" oops"}}]}),
                None,
            ),
            chunk(
                json!({"tool_calls": [{"index": 1, "id": "b", "function": {"name": "type_text", "arguments": "[1,2]"}}]}),
                None,
            ),
        ];
        let turn = build(&events).0.unwrap();
        assert_eq!(
            turn.calls[0].input,
            Err("{\"element\": \"e1\" oops".to_string())
        );
        assert_eq!(turn.calls[1].input, Err("[1,2]".to_string()));
        let replayed = assistant_message(&turn);
        assert_eq!(replayed["content"], Value::Null);
        assert_eq!(replayed["tool_calls"][0]["function"]["arguments"], "{}");

        let flood: Vec<Value> = (0..100)
            .map(|i| chunk(json!({"tool_calls": [{"index": i, "id": format!("c{i}"), "function": {"name": "status", "arguments": "{}"}}]}), None))
            .collect();
        assert_eq!(build(&flood).0.unwrap().calls.len(), MAX_TOOL_CALLS);
    }

    #[test]
    fn stream_errors_are_retryable_only_before_output() {
        let error = json!({"error": {"message": "upstream busy", "code": 502}});
        assert_eq!(
            build(std::slice::from_ref(&error)).0.unwrap_err(),
            ApiError::Overloaded {
                status: Some(502),
                message: "upstream busy".into()
            }
        );
        assert_eq!(
            build(&[chunk(json!({"content": "Hi"}), None), error])
                .0
                .unwrap_err(),
            ApiError::Interrupted("upstream busy".into())
        );
        assert_eq!(
            build(&[json!({"error": {"message": "boom", "type": "server_error"}})])
                .0
                .unwrap_err(),
            ApiError::Overloaded {
                status: None,
                message: "boom".into()
            }
        );
    }

    #[test]
    fn errors_are_classified_by_status_and_code() {
        let e = |status, body: Value| {
            ApiError::from_response(status, &body, Some(Duration::from_secs(7)))
        };
        assert_eq!(
            e(
                401,
                json!({"error": {"message": "Incorrect API key provided", "code": "invalid_api_key"}})
            ),
            ApiError::Unauthorized
        );
        assert_eq!(
            e(
                429,
                json!({"error": {"message": "slow down", "type": "rate_limit_exceeded"}})
            ),
            ApiError::RateLimited {
                retry_after: Some(Duration::from_secs(7)),
                quota: false
            }
        );
        assert_eq!(
            e(
                429,
                json!({"error": {"message": "You exceeded your current quota", "type": "insufficient_quota", "code": "insufficient_quota"}})
            ),
            ApiError::RateLimited {
                retry_after: None,
                quota: true
            }
        );
        assert_eq!(
            e(503, Value::Null),
            ApiError::Overloaded {
                status: Some(503),
                message: String::new()
            }
        );
        assert_eq!(
            e(
                400,
                json!({"error": {"message": "too long", "code": "context_length_exceeded"}})
            ),
            ApiError::BadRequest {
                message: "too long".into(),
                context_overflow: true
            }
        );
        // The shapes other servers use for the message.
        assert_eq!(
            e(404, json!({"error": "model 'nope' not found"})),
            ApiError::NotFound("model 'nope' not found".into())
        );
        assert_eq!(
            e(403, json!({"detail": "Forbidden"})),
            ApiError::Rejected {
                status: 403,
                message: "Forbidden".into()
            }
        );
        let long = "x".repeat(5000);
        let ApiError::NotFound(message) = e(404, json!({"message": long})) else {
            panic!("expected NotFound");
        };
        assert_eq!(message.len(), MAX_ERROR_MESSAGE_CHARS);
    }

    #[test]
    fn every_message_exists_in_every_language() {
        let who = |local, has_key| Who {
            label: "localhost:11434",
            model: "llava-next",
            local,
            has_key,
        };
        let bad = |message: &str| ApiError::BadRequest {
            message: message.into(),
            context_overflow: false,
        };
        let errors = [
            ApiError::Cancelled,
            ApiError::Unauthorized,
            ApiError::NotFound("nope".into()),
            bad("does not support tools"),
            bad("image input is not supported"),
            bad("something else"),
            ApiError::BadRequest {
                message: String::new(),
                context_overflow: true,
            },
            ApiError::Rejected {
                status: 402,
                message: "pay".into(),
            },
            ApiError::Rejected {
                status: 403,
                message: "no".into(),
            },
            ApiError::Rejected {
                status: 418,
                message: String::new(),
            },
            ApiError::RateLimited {
                retry_after: None,
                quota: true,
            },
            ApiError::RateLimited {
                retry_after: None,
                quota: false,
            },
            ApiError::Overloaded {
                status: Some(503),
                message: "busy".into(),
            },
            ApiError::Network("timed out".into()),
            ApiError::Unreachable("refused".into()),
            ApiError::Interrupted("reset".into()),
        ];
        for error in &errors {
            for (local, has_key) in [(true, true), (false, false)] {
                let texts: Vec<String> = LANGS
                    .iter()
                    .map(|lang| error.user_message(*lang, &who(local, has_key)))
                    .collect();
                assert!(texts.iter().all(|t| !t.trim().is_empty()), "{error:?}");
                assert!(
                    texts[0] != texts[1] && texts[0] != texts[2] && texts[1] != texts[2],
                    "{error:?}"
                );
            }
        }
        let en = |error: &ApiError, local| error.user_message(Lang::En, &who(local, true));
        assert!(en(&bad("does not support tools"), true).contains("tool calling"));
        assert!(!en(&bad("does not support tools"), true).contains("see the screen"));
        assert!(en(&bad("image input is not supported"), true).contains("image input"));
        assert!(en(&bad("something else"), true).contains("both tool calling and image input"));
        assert!(en(&bad("something else"), true).contains("something else"));
        assert!(en(&ApiError::NotFound(String::new()), true).contains("llava-next"));
        assert!(en(&ApiError::Unreachable("refused".into()), true).contains("server is running"));
        assert!(en(&ApiError::Network("dns".into()), false).contains("internet connection"));
        assert!(
            ApiError::Unauthorized
                .user_message(Lang::En, &who(true, false))
                .contains("needs an API key")
        );
        for lang in LANGS {
            assert!(!cancelled_message(lang).is_empty() && !declined_message(lang).is_empty());
        }
        assert_eq!(cancelled_message(Lang::En), CANCELLED);
    }

    // ------------------------------------- loop tests against a fake API

    struct Scripted {
        status: u16,
        headers: Vec<(&'static str, &'static str)>,
        body: String,
    }

    #[derive(Clone, Debug)]
    struct Seen {
        path: String,
        headers: Vec<(String, String)>,
        body: Value,
    }

    impl Seen {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.as_str())
        }
    }

    struct FakeApi {
        /// `http://127.0.0.1:port`, without the `/v1`.
        origin: String,
        seen: Arc<Mutex<Vec<Seen>>>,
        _stop: tokio_util::sync::DropGuard,
    }

    /// A local stand-in for a Chat Completions server that replays scripted responses.
    async fn fake_api(responses: Vec<Scripted>) -> FakeApi {
        use http_body_util::{BodyExt as _, Full};
        use hyper::service::service_fn;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let queue = Arc::new(Mutex::new(VecDeque::from(responses)));
        let stop = CancellationToken::new();
        let stopped = stop.clone();
        let seen_by_server = seen.clone();
        tokio::spawn(async move {
            loop {
                let (stream, _) = tokio::select! {
                    _ = stopped.cancelled() => return,
                    accepted = listener.accept() => accepted.unwrap(),
                };
                let seen = seen_by_server.clone();
                let queue = queue.clone();
                tokio::spawn(async move {
                    let service = service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                        let seen = seen.clone();
                        let queue = queue.clone();
                        async move {
                            let path = req.uri().path().to_string();
                            let headers = req
                                .headers()
                                .iter()
                                .map(|(n, v)| {
                                    (n.as_str().to_string(), v.to_str().unwrap().to_string())
                                })
                                .collect();
                            let body = req.into_body().collect().await.unwrap().to_bytes();
                            seen.lock().unwrap().push(Seen {
                                path,
                                headers,
                                body: serde_json::from_slice(&body).unwrap(),
                            });
                            let scripted = queue
                                .lock()
                                .unwrap()
                                .pop_front()
                                .expect("unexpected extra request");
                            let mut response = hyper::Response::builder().status(scripted.status);
                            for (name, value) in scripted.headers {
                                response = response.header(name, value);
                            }
                            Ok::<_, std::convert::Infallible>(
                                response
                                    .body(Full::new(Bytes::from(scripted.body)))
                                    .unwrap(),
                            )
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        FakeApi {
            origin,
            seen,
            _stop: stop.drop_guard(),
        }
    }

    fn sse_body(events: &[Value], done: bool) -> Scripted {
        let mut body = events
            .iter()
            .map(|e| format!("data: {e}\n\n"))
            .collect::<String>();
        if done {
            body.push_str("data: [DONE]\n\n");
        }
        Scripted {
            status: 200,
            headers: vec![("content-type", "text/event-stream")],
            body,
        }
    }

    fn sse(events: &[Value]) -> Scripted {
        sse_body(events, true)
    }

    fn error(status: u16, code: &str, message: &str) -> Scripted {
        Scripted {
            status,
            headers: vec![("content-type", "application/json"), ("retry-after", "0")],
            body: json!({"error": {"message": message, "type": code, "param": null, "code": code}})
                .to_string(),
        }
    }

    fn text_turn(text: &str) -> Scripted {
        sse(&[
            chunk(json!({"role": "assistant", "content": ""}), None),
            chunk(json!({"content": text}), None),
            chunk(json!({}), Some("stop")),
        ])
    }

    /// Each call's header first, then every call's arguments in two pieces.
    fn tool_turn(calls: &[(&str, &str, &str)]) -> Scripted {
        let mut events = vec![chunk(json!({"role": "assistant", "content": null}), None)];
        for (index, (id, name, _)) in calls.iter().enumerate() {
            events.push(chunk(
                json!({"tool_calls": [{"index": index, "id": id, "type": "function", "function": {"name": name, "arguments": ""}}]}),
                None,
            ));
        }
        for half in 0..2 {
            for (index, (_, _, arguments)) in calls.iter().enumerate() {
                let (first, second) = arguments.split_at(arguments.len() / 2);
                let part = if half == 0 { first } else { second };
                events.push(chunk(
                    json!({"tool_calls": [{"index": index, "function": {"arguments": part}}]}),
                    None,
                ));
            }
        }
        events.push(chunk(json!({}), Some("tool_calls")));
        sse(&events)
    }

    struct Rig {
        api: FakeApi,
        mock: Arc<MockDesktop>,
        sink: Arc<RecordingSink>,
        provider: OpenAiProvider,
    }

    impl Rig {
        async fn run(&self, prompt: &str) -> RunSummary {
            self.provider
                .run("run-1".into(), prompt.into(), CancellationToken::new())
                .await
        }

        fn provider(&self, api_key: &str, base_url: String, model: &str) -> OpenAiProvider {
            OpenAiProvider::new(
                api_key.into(),
                base_url,
                model.into(),
                self.mock.clone(),
                self.sink.clone(),
            )
            .for_test()
        }
    }

    async fn rig(model: &str, responses: Vec<Scripted>) -> Rig {
        let api = fake_api(responses).await;
        let mock = Arc::new(MockDesktop::new());
        let sink = Arc::new(RecordingSink::default());
        let provider = OpenAiProvider::new(
            "sk-test-key".into(),
            format!("{}/v1", api.origin),
            model.into(),
            mock.clone(),
            sink.clone(),
        )
        .for_test();
        Rig {
            api,
            mock,
            sink,
            provider,
        }
    }

    #[tokio::test]
    async fn full_tool_loop_sends_the_screenshot_as_a_user_message() {
        let r = rig(
            "",
            vec![
                tool_turn(&[
                    ("call_1", "observe", "{}"),
                    (
                        "call_2",
                        "click",
                        r#"{"element":"e1","intent":"Send it","risky":true}"#,
                    ),
                ]),
                text_turn("Sent."),
            ],
        )
        .await;
        let summary = r.run("send the note").await;
        assert!(summary.ok, "{}", summary.message);
        assert_eq!(summary.message, "Sent.");
        assert_eq!(summary.cost_usd, None);

        // The desktop saw both calls, in order, with intent and risk passed on.
        assert_eq!(r.mock.observe_calls.lock().unwrap().len(), 1);
        let actions = r.mock.actions.lock().unwrap();
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].intent.as_deref(), Some("Send it"));
        assert!(actions[0].risky);

        let seen = r.api.seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        let first = &seen[0];
        assert_eq!(first.path, "/v1/chat/completions");
        assert_eq!(first.header("authorization"), Some("Bearer sk-test-key"));
        assert_eq!(first.header("x-api-key"), None);
        assert_eq!(first.header("anthropic-version"), None);
        assert_eq!(first.header("anthropic-beta"), None);
        // Only the fields every compatible server takes.
        let mut keys: Vec<&str> = first
            .body
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, ["messages", "model", "stream", "tools"]);
        assert_eq!(first.body["model"], DEFAULT_OPENAI_MODEL);
        assert_eq!(first.body["stream"], true);
        let tools = first.body["tools"].as_array().unwrap();
        assert_eq!(tools.len(), tool_specs().len());
        for (tool, spec) in tools.iter().zip(tool_specs()) {
            assert_eq!(tool["type"], "function");
            assert_eq!(tool["function"]["name"], spec.name);
            assert_eq!(tool["function"]["description"], spec.description);
            assert_eq!(tool["function"]["parameters"], spec.input_schema);
            assert_eq!(tool.as_object().unwrap().len(), 2);
            assert_eq!(tool["function"].as_object().unwrap().len(), 3);
        }
        assert_eq!(
            first.body["messages"],
            json!([
                {"role": "system", "content": SYSTEM_PROMPT},
                {"role": "user", "content": "send the note"}
            ])
        );

        // Second request: the assistant turn, one tool message per call
        // directly after it, and only then the screenshot as a user message.
        let messages = seen[1].body["messages"].as_array().unwrap();
        let roles: Vec<&str> = messages
            .iter()
            .map(|m| m["role"].as_str().unwrap())
            .collect();
        assert_eq!(
            roles,
            ["system", "user", "assistant", "tool", "tool", "user"]
        );
        assert_eq!(
            messages[2],
            json!({"role": "assistant", "content": null, "tool_calls": [
                {"id": "call_1", "type": "function", "function": {"name": "observe", "arguments": "{}"}},
                {"id": "call_2", "type": "function", "function": {"name": "click",
                    "arguments": "{\"element\":\"e1\",\"intent\":\"Send it\",\"risky\":true}"}}
            ]})
        );
        assert_eq!(messages[3]["tool_call_id"], "call_1");
        let observed = messages[3]["content"].as_str().unwrap();
        assert!(observed.contains("Notes") && observed.contains("next user message"));
        assert!(!observed.contains(TINY_PNG_BASE64));
        assert_eq!(messages[4]["tool_call_id"], "call_2");
        assert!(messages[4]["content"].is_string());
        let parts = messages[5]["content"].as_array().unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0]["type"], "text");
        assert!(parts[0]["text"].as_str().unwrap().contains("call_1"));
        assert_eq!(
            parts[1],
            json!({"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{TINY_PNG_BASE64}")}})
        );
        assert_eq!(seen[0].body["tools"], seen[1].body["tools"]);

        let events = r.sink.events.lock().unwrap();
        assert!(
            matches!(&events[0], SessionEvent::RunStarted { run_id, prompt } if run_id == "run-1" && prompt == "send the note")
        );
        assert!(
            matches!(events.last().unwrap(), SessionEvent::RunFinished { run_id, ok: true, message, cost_usd: None } if run_id == "run-1" && message == "Sent.")
        );
        drop(events);
        assert_eq!(r.sink.text(), "Sent.");
    }

    #[tokio::test]
    async fn two_tool_calls_in_one_turn_run_in_order() {
        let r = rig(
            "local-model",
            vec![
                tool_turn(&[
                    ("call_a", "click", r#"{"x":10,"y":20,"intent":"first"}"#),
                    ("call_b", "click", r#"{"x":30,"y":40,"intent":"second"}"#),
                    ("call_c", "status", ""),
                ]),
                sse(&[
                    chunk(json!({"content": "Working. "}), None),
                    chunk(json!({"content": "Both clicked."}), Some("stop")),
                ]),
            ],
        )
        .await;
        let summary = r.run("click twice").await;
        assert!(summary.ok, "{}", summary.message);
        assert_eq!(summary.message, "Working. Both clicked.");
        let intents: Vec<_> = r
            .mock
            .actions
            .lock()
            .unwrap()
            .iter()
            .map(|a| a.intent.clone().unwrap())
            .collect();
        assert_eq!(intents, ["first", "second"]);
        let seen = r.api.seen.lock().unwrap();
        assert_eq!(seen[0].body["model"], "local-model");
        let messages = seen[1].body["messages"].as_array().unwrap();
        let answered: Vec<_> = messages[3..]
            .iter()
            .map(|m| {
                (
                    m["role"].as_str().unwrap(),
                    m["tool_call_id"].as_str().unwrap(),
                )
            })
            .collect();
        // No screenshot, so no trailing user message.
        assert_eq!(
            answered,
            [("tool", "call_a"), ("tool", "call_b"), ("tool", "call_c")]
        );
    }

    #[tokio::test]
    async fn text_from_separate_turns_is_separated_by_a_line_break() {
        let r = rig(
            "",
            vec![
                sse(&[
                    chunk(json!({"content": "Checking."}), None),
                    chunk(
                        json!({"tool_calls": [{"index": 0, "id": "c1", "function": {"name": "status", "arguments": "{}"}}]}),
                        Some("tool_calls"),
                    ),
                ]),
                text_turn("All good."),
            ],
        )
        .await;
        let summary = r.run("check").await;
        assert_eq!(summary.message, "All good.");
        assert_eq!(r.sink.text(), "Checking.\nAll good.");
        let seen = r.api.seen.lock().unwrap();
        assert_eq!(seen[1].body["messages"][2]["content"], "Checking.");
    }

    #[tokio::test]
    async fn old_screenshots_are_trimmed_from_requests() {
        let mut script: Vec<Scripted> = ["a", "b", "c", "d"]
            .iter()
            .map(|id| tool_turn(&[(id, "observe", "{}")]))
            .collect();
        script.push(text_turn("Done looking."));
        let r = rig("", script).await;
        let summary = r.run("look four times").await;
        assert!(summary.ok, "{}", summary.message);
        let seen = r.api.seen.lock().unwrap();
        let last = seen.last().unwrap().body["messages"].to_string();
        assert_eq!(last.matches(TINY_PNG_BASE64).count(), KEEP_SCREENSHOTS);
        assert_eq!(last.matches(SCREENSHOT_PLACEHOLDER).count(), 2);
        // Never more than that in any request.
        assert!(seen.iter().all(|s| {
            s.body["messages"]
                .to_string()
                .matches(TINY_PNG_BASE64)
                .count()
                <= KEEP_SCREENSHOTS
        }));
    }

    #[tokio::test]
    async fn bad_key_fails_once_with_a_clear_message() {
        let r = rig(
            "",
            vec![error(
                401,
                "invalid_api_key",
                "Incorrect API key provided: sk-test-key",
            )],
        )
        .await;
        let summary = r.run("hi").await;
        assert!(!summary.ok);
        assert!(summary.message.contains("API key") && summary.message.contains("401"));
        assert!(!summary.message.contains("sk-test-key"));
        assert_eq!(summary.cost_usd, None);
        assert_eq!(r.api.seen.lock().unwrap().len(), 1);
        assert!(matches!(
            r.sink.events.lock().unwrap().last().unwrap(),
            SessionEvent::RunFinished { ok: false, .. }
        ));
    }

    #[tokio::test]
    async fn messages_follow_the_chosen_language() {
        for (lang, expected) in [(Lang::Vi, "khóa API"), (Lang::Ja, "API キー")] {
            let r = rig("", vec![error(401, "invalid_api_key", "nope")]).await;
            let provider = r
                .provider("sk-test-key", format!("{}/v1", r.api.origin), "")
                .with_lang(lang);
            let summary = provider
                .run("r".into(), "hi".into(), CancellationToken::new())
                .await;
            assert!(
                !summary.ok && summary.message.contains(expected),
                "{}",
                summary.message
            );
        }
    }

    #[tokio::test]
    async fn rate_limit_and_server_errors_are_retried_then_succeed() {
        let r = rig(
            "",
            vec![
                error(429, "rate_limit_exceeded", "slow down"),
                error(503, "server_error", "busy"),
                text_turn("Hello."),
            ],
        )
        .await;
        let summary = r.run("hi").await;
        assert!(summary.ok, "{}", summary.message);
        assert_eq!(summary.message, "Hello.");
        let seen = r.api.seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[0].body, seen[2].body);
    }

    #[tokio::test]
    async fn retries_are_bounded() {
        let script = (0..=MAX_RETRIES)
            .map(|_| error(429, "rate_limit_exceeded", "slow down"))
            .collect();
        let r = rig("", script).await;
        let summary = r.run("hi").await;
        assert!(!summary.ok);
        assert!(summary.message.contains("rate limiting") && summary.message.contains("429"));
        assert_eq!(r.api.seen.lock().unwrap().len(), MAX_RETRIES as usize + 1);

        let script = (0..=MAX_RETRIES)
            .map(|_| error(500, "server_error", "boom"))
            .collect();
        let r = rig("", script).await;
        let summary = r.run("hi").await;
        assert!(
            !summary.ok && summary.message.contains("500"),
            "{}",
            summary.message
        );
        assert_eq!(r.api.seen.lock().unwrap().len(), MAX_RETRIES as usize + 1);
    }

    #[tokio::test]
    async fn an_exhausted_quota_is_not_retried() {
        let r = rig(
            "",
            vec![error(
                429,
                "insufficient_quota",
                "You exceeded your current quota",
            )],
        )
        .await;
        let summary = r.run("hi").await;
        assert!(
            !summary.ok && summary.message.contains("quota"),
            "{}",
            summary.message
        );
        assert_eq!(r.api.seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn unknown_model_and_unsupported_features_are_explained() {
        let r = rig(
            "gpt-nope",
            vec![error(
                404,
                "model_not_found",
                "The model `gpt-nope` does not exist",
            )],
        )
        .await;
        let summary = r.run("hi").await;
        assert!(!summary.ok);
        assert!(summary.message.contains("\"gpt-nope\"") && summary.message.contains("404"));
        assert!(summary.message.contains("model and the address"));
        assert_eq!(r.api.seen.lock().unwrap().len(), 1);

        // Ollama's shape for a model without tool support.
        let no_tools = Scripted {
            status: 400,
            headers: vec![("content-type", "application/json")],
            body: json!({"error": {"message": "registry.ollama.ai/library/gemma:2b does not support tools", "type": "api_error"}}).to_string(),
        };
        let r = rig("gemma:2b", vec![no_tools]).await;
        let summary = r.run("hi").await;
        assert!(!summary.ok);
        assert!(summary.message.contains("does not support tools"));
        assert!(
            summary
                .message
                .contains("Choose a model that supports tools")
        );
        assert_eq!(r.api.seen.lock().unwrap().len(), 1);

        // No vision: the first screenshot is what gets rejected.
        let r = rig(
            "text-only",
            vec![
                tool_turn(&[("c1", "observe", "{}")]),
                error(
                    400,
                    "invalid_request_error",
                    "This model does not accept image_url content",
                ),
            ],
        )
        .await;
        let summary = r.run("look").await;
        assert!(!summary.ok);
        assert!(
            summary.message.contains("may not support image input"),
            "{}",
            summary.message
        );
        assert_eq!(r.api.seen.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn an_unreachable_local_server_says_to_check_the_address_and_the_server() {
        // Take a free port, then close it so nothing is listening there.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let sink = Arc::new(RecordingSink::default());
        let provider = OpenAiProvider::new(
            String::new(),
            format!("http://{address}/v1"),
            "llama".into(),
            Arc::new(MockDesktop::new()),
            sink.clone(),
        )
        .for_test();
        let summary = provider
            .run("r".into(), "hi".into(), CancellationToken::new())
            .await;
        assert!(!summary.ok);
        assert!(
            summary.message.contains(&address.to_string()),
            "{}",
            summary.message
        );
        assert!(summary.message.contains("Check the address"));
        assert!(summary.message.contains("server is running"));
        assert!(!summary.message.contains("/v1"));
    }

    #[tokio::test]
    async fn an_invalid_address_or_key_never_touches_the_network() {
        let r = rig("", vec![]).await;
        let provider = r.provider("sk-test-key", "localhost:11434/v1".into(), "");
        let summary = provider
            .run("r".into(), "hi".into(), CancellationToken::new())
            .await;
        assert!(
            !summary.ok && summary.message.contains("address"),
            "{}",
            summary.message
        );

        let provider = r.provider("sk-bad\u{7}key", format!("{}/v1", r.api.origin), "");
        let summary = provider
            .run("r".into(), "hi".into(), CancellationToken::new())
            .await;
        assert!(
            !summary.ok && summary.message.contains("API key"),
            "{}",
            summary.message
        );
        assert!(!summary.message.contains("sk-bad"));
        assert!(r.api.seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn invalid_tool_json_goes_back_as_an_error_result() {
        let r = rig(
            "",
            vec![
                tool_turn(&[("call_1", "click", r#"{"element": "e1" oops"#)]),
                text_turn("Sorry."),
            ],
        )
        .await;
        let summary = r.run("click").await;
        assert!(summary.ok, "{}", summary.message);
        assert!(r.mock.actions.lock().unwrap().is_empty());
        let seen = r.api.seen.lock().unwrap();
        let messages = &seen[1].body["messages"];
        assert_eq!(messages[2]["tool_calls"][0]["function"]["arguments"], "{}");
        let result = &messages[3];
        assert_eq!(
            (&result["role"], &result["tool_call_id"]),
            (&json!("tool"), &json!("call_1"))
        );
        let text = result["content"]
            .as_str()
            .unwrap()
            .strip_prefix("ERROR: ")
            .unwrap();
        let text: Value = serde_json::from_str(text).unwrap();
        assert_eq!(text["INVALID_JSON"], r#"{"element": "e1" oops"#);
    }

    #[tokio::test]
    async fn truncation_and_content_filter_end_the_run_without_running_tools() {
        let truncated = sse(&[
            chunk(
                json!({"tool_calls": [{"index": 0, "id": "t", "function": {"name": "type_text", "arguments": "{\"text\": \"half"}}]}),
                None,
            ),
            chunk(json!({}), Some("length")),
        ]);
        let r = rig("", vec![truncated]).await;
        let summary = r.run("x").await;
        assert!(!summary.ok);
        assert!(summary.message.contains("cut off"));
        assert!(r.mock.actions.lock().unwrap().is_empty());
        assert_eq!(r.api.seen.lock().unwrap().len(), 1);

        // Even a complete, valid call is not run when the turn was cut off or filtered.
        for (reason, expected) in [("length", "cut off"), ("content_filter", "declined")] {
            let turn = sse(&[
                chunk(
                    json!({"tool_calls": [{"index": 0, "id": "t", "function": {"name": "click", "arguments": "{\"x\":1,\"y\":2}"}}]}),
                    None,
                ),
                chunk(json!({}), Some(reason)),
            ]);
            let r = rig("", vec![turn]).await;
            let summary = r.run("x").await;
            assert!(
                !summary.ok && summary.message.contains(expected),
                "{}",
                summary.message
            );
            assert!(r.mock.actions.lock().unwrap().is_empty());
            assert_eq!(r.api.seen.lock().unwrap().len(), 1);
        }

        let refusal = sse(&[
            chunk(json!({"refusal": "I can't help with that."}), None),
            chunk(json!({}), Some("stop")),
        ]);
        let r = rig("", vec![refusal]).await;
        let summary = r.run("x").await;
        assert_eq!(
            (summary.ok, summary.message.as_str()),
            (false, "The model declined this request.")
        );
    }

    #[tokio::test]
    async fn lenient_servers_are_tolerated() {
        // No usage, no [DONE], "stop" on a turn that calls a tool, arguments as an object.
        let tool = sse_body(
            &[chunk(
                json!({"role": "assistant", "content": "", "tool_calls": [
                    {"function": {"name": "wait", "arguments": {"seconds": 0}}}
                ]}),
                Some("stop"),
            )],
            false,
        );
        // `stream: true` ignored: one JSON document with content as a string.
        let whole = Scripted {
            status: 200,
            headers: vec![("content-type", "application/json; charset=utf-8")],
            body: json!({"object": "chat.completion", "choices": [{"index": 0, "finish_reason": "stop",
                "message": {"role": "assistant", "content": "Waited."}}]})
            .to_string(),
        };
        let r = rig("", vec![tool, whole]).await;
        let summary = r.run("wait").await;
        assert!(summary.ok, "{}", summary.message);
        assert_eq!(summary.message, "Waited.");
        assert_eq!(r.sink.text(), "Waited.");
        let seen = r.api.seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        let messages = &seen[1].body["messages"];
        assert_eq!(messages[2]["tool_calls"][0]["id"], "call_0_0");
        assert_eq!(
            messages[2]["tool_calls"][0]["function"]["arguments"],
            "{\"seconds\":0}"
        );
        assert_eq!(messages[3]["tool_call_id"], "call_0_0");
    }

    #[tokio::test]
    async fn an_empty_or_broken_stream_is_retried_then_reported() {
        let empty = || Scripted {
            status: 200,
            headers: vec![("content-type", "text/event-stream")],
            body: String::new(),
        };
        let r = rig("", vec![empty(), text_turn("Hello.")]).await;
        let summary = r.run("hi").await;
        assert!(summary.ok, "{}", summary.message);
        assert_eq!(r.api.seen.lock().unwrap().len(), 2);

        // Output had started: reported, not retried.
        let broken = sse_body(&[chunk(json!({"content": "Half a rep"}), None)], false);
        let r = rig("", vec![broken]).await;
        let summary = r.run("hi").await;
        assert!(
            !summary.ok && summary.message.contains("interrupted"),
            "{}",
            summary.message
        );
        assert_eq!(r.api.seen.lock().unwrap().len(), 1);

        let stream_error = sse_body(
            &[
                chunk(json!({"content": "Half"}), None),
                json!({"error": {"message": "upstream reset", "code": 502}}),
            ],
            false,
        );
        let r = rig("", vec![stream_error]).await;
        let summary = r.run("hi").await;
        assert!(
            !summary.ok && summary.message.contains("upstream reset"),
            "{}",
            summary.message
        );
        assert_eq!(r.api.seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_stopped_desktop_is_reported_to_the_model_which_then_ends() {
        let r = rig(
            "",
            vec![
                tool_turn(&[("call_1", "click", r#"{"element":"e1"}"#)]),
                text_turn("I have stopped."),
            ],
        )
        .await;
        r.mock.stop();
        let summary = r.run("click").await;
        assert_eq!(summary.message, "I have stopped.");
        let seen = r.api.seen.lock().unwrap();
        assert_eq!(
            seen[1].body["messages"][3]["content"],
            format!("ERROR: {}", onthefly_types::DesktopError::Stopped)
        );
    }

    #[tokio::test]
    async fn the_turn_cap_ends_a_runaway_loop() {
        let script = (0..MAX_TURNS)
            .map(|_| tool_turn(&[("t", "status", "{}")]))
            .collect();
        let r = rig("", script).await;
        let summary = r.run("loop").await;
        assert!(!summary.ok);
        assert!(summary.message.contains("60 steps"));
        assert_eq!(r.api.seen.lock().unwrap().len(), MAX_TURNS);
    }

    #[tokio::test]
    async fn cancelling_stops_before_the_next_request() {
        let r = rig("", vec![]).await;
        let cancel = CancellationToken::new();
        cancel.cancel();
        let summary = r.provider.run("r".into(), "hi".into(), cancel).await;
        assert_eq!(
            summary,
            RunSummary {
                ok: false,
                message: CANCELLED.into(),
                cost_usd: None
            }
        );
        assert!(r.api.seen.lock().unwrap().is_empty());
        assert!(matches!(
            r.sink.events.lock().unwrap().last().unwrap(),
            SessionEvent::RunFinished { ok: false, .. }
        ));
    }

    #[tokio::test]
    async fn cancelling_during_a_response_ends_the_run_promptly() {
        // A server that sends the headers and the first chunk, then stalls.
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = vec![0u8; 64 * 1024];
            let _ = stream.read(&mut request).await.unwrap();
            let event = format!("data: {}\n\n", chunk(json!({"content": "Thinking"}), None));
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n{:x}\r\n{event}\r\n",
                event.len()
            );
            stream.write_all(head.as_bytes()).await.unwrap();
            stream.flush().await.unwrap();
            // Hold the connection open until the client goes away.
            let _ = stream.read(&mut request).await;
        });
        let sink = Arc::new(RecordingSink::default());
        let provider = OpenAiProvider::new(
            String::new(),
            format!("http://{address}/v1"),
            String::new(),
            Arc::new(MockDesktop::new()),
            sink.clone(),
        )
        .for_test();
        let cancel = CancellationToken::new();
        let run = provider.run("r".into(), "hi".into(), cancel.clone());
        tokio::pin!(run);
        // Wait for the first text to arrive, then cancel mid-stream.
        let waited = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                tokio::select! {
                    _ = &mut run => panic!("the run ended before it was cancelled"),
                    _ = tokio::time::sleep(Duration::from_millis(5)) => {
                        if sink.text() == "Thinking" {
                            break;
                        }
                    }
                }
            }
        })
        .await;
        assert!(waited.is_ok(), "the first chunk never arrived");
        cancel.cancel();
        let summary = tokio::time::timeout(Duration::from_secs(5), run)
            .await
            .unwrap();
        assert_eq!((summary.ok, summary.message.as_str()), (false, CANCELLED));
        server.abort();
    }

    #[tokio::test]
    async fn an_empty_key_sends_no_authorization_header() {
        let r = rig(
            "",
            vec![text_turn("Hi."), error(401, "unauthorized", "missing key")],
        )
        .await;
        let provider = r.provider("  ", format!("{}/v1", r.api.origin), "llama3.2-vision");
        let summary = provider
            .run("r".into(), "hi".into(), CancellationToken::new())
            .await;
        assert!(summary.ok, "{}", summary.message);
        // A server that wants a key anyway: say one is needed, not that it was wrong.
        let summary = provider
            .run("r".into(), "hi".into(), CancellationToken::new())
            .await;
        assert!(
            !summary.ok && summary.message.contains("needs an API key"),
            "{}",
            summary.message
        );
        let seen = r.api.seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert!(seen.iter().all(|s| s.header("authorization").is_none()));
        assert_eq!(seen[0].body["model"], "llama3.2-vision");
    }

    #[tokio::test]
    async fn a_trailing_slash_on_the_base_url_is_trimmed() {
        for suffix in ["/v1/", "/v1//", "/v1/chat/completions", "/custom/api/v1/"] {
            let r = rig("", vec![text_turn("Hi.")]).await;
            let provider = r.provider("k", format!("{}{suffix}", r.api.origin), "");
            let summary = provider
                .run("r".into(), "hi".into(), CancellationToken::new())
                .await;
            assert!(summary.ok, "{suffix}: {}", summary.message);
            let expected = if suffix.starts_with("/custom") {
                "/custom/api/v1/chat/completions"
            } else {
                "/v1/chat/completions"
            };
            assert_eq!(r.api.seen.lock().unwrap()[0].path, expected, "{suffix}");
        }
    }
}
