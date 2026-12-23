//! Drive a run directly against the Anthropic Messages API with the user's
//! own API key: a manual tool-use loop over our tools (not the built-in
//! computer-use tool), streamed over SSE.
//!
//! There is no official Rust SDK, so this is raw HTTP. Request shape, model
//! ids, beta names and prices below follow Anthropic's published API guidance
//! as of 2026-11; the places that depend on it are marked.
//!
//! Resource bounds: one request at a time, the response is parsed chunk by
//! chunk, only the newest [`KEEP_SCREENSHOTS`] screenshots stay in the
//! conversation, and a run ends after [`MAX_TURNS`] model turns.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use onthefly_types::{Desktop, EventSink};
use serde::Serialize;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::{
    CANCELLED, KEEP_SCREENSHOTS, Provider, RunSummary, SCREENSHOT_PLACEHOLDER, SYSTEM_PROMPT,
    emit_started, emit_text, failed, finish, http_client,
};
use crate::tools::{ToolContent, ToolOutput, call_tool, tool_specs};

/// Used when the configured model is empty. Anthropic's recommended default.
pub const DEFAULT_ANTHROPIC_MODEL: &str = "claude-opus-5-5";

const API_BASE: &str = "https://api.anthropic.com";
const API_VERSION: &str = "2026-10-21";
/// Model turns per run. Each turn is one request; a turn may call tools.
const MAX_TURNS: usize = 60;
/// Per-response output cap. Thinking counts towards it, so it is roomy even
/// though replies are short.
const MAX_TOKENS: u32 = 32_000;
/// Retries after the first attempt for rate limits, overload and network errors.
const MAX_RETRIES: u32 = 3;
const MAX_RETRY_WAIT: Duration = Duration::from_secs(30);
/// No bytes for this long on an open stream means the connection is dead.
const READ_TIMEOUT: Duration = Duration::from_secs(180);
/// Cap on one SSE line and on an error body.
const MAX_SSE_LINE_BYTES: usize = 8 * 1024 * 1024;
const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;

// Beta features (names from Anthropic's API guidance, 2026-11).
/// Lets us say what happens to thinking blocks when we edit history.
const BETA_THINKING_BINDING: &str = "thinking-binding-controls-2026-08-01";
/// Returns the model's short between-tool progress notes as text.
const BETA_THINKING_UPDATES: &str = "thinking-display-updates-2026-08-18";
/// Retries a safety-classifier decline on the model Anthropic recommends.
const BETA_SERVER_FALLBACK: &str = "server-side-fallback-2026-07-01";

// ------------------------------------------------------------ model table

/// USD per million tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Price {
    input: f64,
    output: f64,
    cache_read: f64,
}

/// What we know about a model id: prices, and which optional request
/// features it takes. Unknown ids get no extras and no cost estimate.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct ModelProfile {
    price: Option<Price>,
    /// Thinking blocks are bound to the conversation prefix, so editing
    /// history (our screenshot trimming) needs `prefix_mismatch_behavior`.
    preserved_thinking: bool,
    /// Supports `thinking.display: "updates"`.
    progress_updates: bool,
    /// Supports `fallbacks: "default"` for classifier declines.
    server_fallback: bool,
    /// Effort to request explicitly; `None` leaves the model's default.
    effort: Option<&'static str>,
}

/// First-party API list prices in USD per million tokens (input, output),
/// from Anthropic's model table cached 2026-11-03. Cache reads are listed
/// where published and otherwise taken as 0.1x input; cache writes are billed
/// at 1.25x input. Prices change: this only feeds the *approximate* cost
/// shown after a run, and unknown models show none.
const MODELS: &[(&str, f64, f64, Option<f64>)] = &[
    ("claude-fable-5-2", 8.0, 40.0, Some(0.20)),
    ("claude-mythos-5-2", 8.0, 40.0, Some(0.20)),
    ("claude-fable-5-1", 10.0, 50.0, None),
    ("claude-mythos-5-1", 10.0, 50.0, None),
    ("claude-fable-5", 10.0, 50.0, None),
    ("claude-opus-5-5", 4.0, 20.0, Some(0.20)),
    ("claude-opus-5", 5.0, 25.0, None),
    ("claude-opus-4-8", 5.0, 25.0, None),
    ("claude-opus-4-7", 5.0, 25.0, None),
    ("claude-opus-4-6", 5.0, 25.0, None),
    ("claude-sonnet-5-5", 2.0, 10.0, Some(0.10)),
    ("claude-sonnet-5", 2.0, 10.0, None),
    ("claude-sonnet-4-6", 3.0, 15.0, None),
    ("claude-haiku-5-5", 0.10, 0.50, None),
    ("claude-haiku-4-5", 1.0, 5.0, None),
];
const CACHE_WRITE_MULTIPLIER: f64 = 1.25;
const DEFAULT_CACHE_READ_MULTIPLIER: f64 = 0.1;

fn model_profile(model: &str) -> ModelProfile {
    let Some(&(_, input, output, cache_read)) = MODELS.iter().find(|(id, ..)| *id == model) else {
        return ModelProfile::default();
    };
    let is = |ids: &[&str]| ids.contains(&model);
    ModelProfile {
        price: Some(Price {
            input,
            output,
            cache_read: cache_read.unwrap_or(input * DEFAULT_CACHE_READ_MULTIPLIER),
        }),
        preserved_thinking: is(&[
            "claude-fable-5-2",
            "claude-mythos-5-2",
            "claude-fable-5-1",
            "claude-mythos-5-1",
            "claude-opus-5-5",
            "claude-sonnet-5-5",
            "claude-haiku-5-5",
        ]),
        progress_updates: is(&[
            "claude-fable-5-2",
            "claude-mythos-5-2",
            "claude-fable-5-1",
            "claude-mythos-5-1",
            "claude-fable-5",
            "claude-opus-5-5",
            "claude-sonnet-5-5",
        ]),
        server_fallback: is(&[
            "claude-fable-5-2",
            "claude-fable-5-1",
            "claude-opus-5-5",
            "claude-opus-5",
            "claude-sonnet-5-5",
        ]),
        // Recommended starting points for multi-step tool use; set explicitly
        // because the API default differs between these models.
        effort: match model {
            "claude-opus-5-5" | "claude-sonnet-5-5" => Some("medium"),
            "claude-fable-5-2" | "claude-mythos-5-2" => Some("high"),
            _ => None,
        },
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Usage {
    input: u64,
    cache_write: u64,
    cache_read: u64,
    output: u64,
}

impl Usage {
    fn add(&mut self, other: Usage) {
        self.input += other.input;
        self.cache_write += other.cache_write;
        self.cache_read += other.cache_read;
        self.output += other.output;
    }

    fn cost(&self, price: Price) -> f64 {
        (self.input as f64 * price.input
            + self.cache_write as f64 * price.input * CACHE_WRITE_MULTIPLIER
            + self.cache_read as f64 * price.cache_read
            + self.output as f64 * price.output)
            / 1_000_000.0
    }
}

// ---------------------------------------------------------------- provider

pub struct AnthropicProvider {
    api_key: String,
    model: String,
    desktop: Arc<dyn Desktop>,
    sink: Arc<dyn EventSink>,
    base_url: String,
    retry_base: Duration,
}

impl std::fmt::Debug for AnthropicProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the key.
        f.debug_struct("AnthropicProvider")
            .field("model", &self.model)
            .field("base_url", &self.base_url)
            .finish()
    }
}

impl AnthropicProvider {
    /// `model` may be empty, meaning [`DEFAULT_ANTHROPIC_MODEL`].
    pub fn new(
        api_key: impl Into<String>,
        model: impl Into<String>,
        desktop: Arc<dyn Desktop>,
        sink: Arc<dyn EventSink>,
    ) -> Self {
        let model = model.into();
        let model = if model.trim().is_empty() {
            DEFAULT_ANTHROPIC_MODEL.to_string()
        } else {
            model.trim().to_string()
        };
        Self {
            api_key: api_key.into().trim().to_string(),
            model,
            desktop,
            sink,
            base_url: API_BASE.to_string(),
            retry_base: Duration::from_secs(1),
        }
    }

    /// The model id requests are sent with.
    pub fn model(&self) -> &str {
        &self.model
    }

    #[cfg(test)]
    fn for_test(mut self, base_url: String) -> Self {
        self.base_url = base_url;
        self.retry_base = Duration::from_millis(5);
        self
    }

    async fn run_inner(
        &self,
        run_id: &str,
        prompt: String,
        cancel: &CancellationToken,
    ) -> RunSummary {
        if self.api_key.is_empty() {
            return failed("No Anthropic API key is set. Add one in OnTheFly settings.");
        }
        let client = match http_client(READ_TIMEOUT) {
            Ok(client) => client,
            Err(e) => return failed(format!("Could not set up the HTTPS client: {e}")),
        };
        let profile = model_profile(&self.model);
        let tools: Vec<Value> = tool_specs()
            .into_iter()
            .map(|spec| {
                json!({
                    "name": spec.name,
                    "description": spec.description,
                    "input_schema": spec.input_schema,
                    // Stream tool arguments as they are generated. Inputs are
                    // parsed strictly and validated by `call_tool` before use.
                    "eager_input_streaming": true
                })
            })
            .collect();
        let mut messages: Vec<Value> = vec![json!({ "role": "user", "content": prompt })];
        let mut usage = Usage::default();
        // Start with the optional features the model is known to take; a 400
        // drops to the plain request shape for the rest of the run.
        let mut extras =
            profile.preserved_thinking || profile.progress_updates || profile.server_fallback;
        let mut emitted_text = false;

        let summarize = |ok: bool, message: String, usage: &Usage| RunSummary {
            ok,
            message,
            cost_usd: profile
                .price
                .filter(|_| *usage != Usage::default())
                .map(|p| usage.cost(p)),
        };

        for _turn in 0..MAX_TURNS {
            if cancel.is_cancelled() {
                return summarize(false, CANCELLED.into(), &usage);
            }
            trim_screenshots(&mut messages, KEEP_SCREENSHOTS);
            if profile.preserved_thinking && !extras {
                // Without the binding controls, thinking blocks that predate a
                // history edit would be rejected; removing all of them is allowed.
                strip_thinking(&mut messages);
            }

            let turn = loop {
                let body = match self.request_body(&profile, extras, &tools, &messages) {
                    Ok(body) => body,
                    Err(e) => {
                        return summarize(
                            false,
                            format!("Could not build the request: {e}"),
                            &usage,
                        );
                    }
                };
                let ctx = TurnContext {
                    run_id,
                    show_progress: extras && profile.progress_updates,
                    emitted_text: &mut emitted_text,
                };
                match self
                    .send_with_retry(&client, &profile, extras, body, ctx, cancel)
                    .await
                {
                    Ok(turn) => break turn,
                    Err(ApiError::Cancelled) => return summarize(false, CANCELLED.into(), &usage),
                    Err(ApiError::BadRequest(message)) if extras => {
                        tracing::warn!(
                            "Anthropic API rejected the request ({message}); retrying without optional features"
                        );
                        extras = false;
                        if profile.preserved_thinking {
                            strip_thinking(&mut messages);
                        }
                    }
                    Err(e) => return summarize(false, e.user_message(&self.model), &usage),
                }
            };
            usage.add(turn.usage);

            let stop_reason = turn.stop_reason.as_deref().unwrap_or("end_turn");
            let reply = turn.text.trim().to_string();
            let calls: Vec<ToolCall> = match stop_reason {
                "tool_use" => turn.tool_calls(),
                _ => Vec::new(),
            };
            if !turn.content.is_empty() {
                messages.push(json!({ "role": "assistant", "content": turn.content }));
            }

            match stop_reason {
                "tool_use" if !calls.is_empty() => {
                    let mut results: Vec<Value> = Vec::with_capacity(calls.len());
                    // One at a time, in order: these are actions on one desktop.
                    for call in calls {
                        let output = match call.input {
                            Ok(input) => tokio::select! {
                                biased;
                                _ = cancel.cancelled() => return summarize(false, CANCELLED.into(), &usage),
                                output = call_tool(&self.desktop, &call.name, &input) => output,
                            },
                            // Give the model its own malformed input back so it can retry.
                            Err(raw) => {
                                ToolOutput::error(json!({ "INVALID_JSON": raw }).to_string())
                            }
                        };
                        results.push(tool_result_block(&call.id, output));
                    }
                    messages.push(json!({ "role": "user", "content": results }));
                }
                // A paused server-side turn resumes when the conversation is sent back as is.
                "pause_turn" => {}
                "max_tokens" => {
                    let message = if reply.is_empty() {
                        "The reply was cut off before it finished.".to_string()
                    } else {
                        reply
                    };
                    return summarize(false, message, &usage);
                }
                "refusal" => {
                    return summarize(false, "The model declined this request.".into(), &usage);
                }
                // end_turn, stop_sequence, or tool_use with nothing runnable.
                _ => {
                    let message = if reply.is_empty() {
                        "Done.".to_string()
                    } else {
                        reply
                    };
                    return summarize(true, message, &usage);
                }
            }
        }
        summarize(
            false,
            format!("Stopped after {MAX_TURNS} steps without finishing. Ask again to continue."),
            &usage,
        )
    }

    fn request_body(
        &self,
        profile: &ModelProfile,
        extras: bool,
        tools: &[Value],
        messages: &[Value],
    ) -> Result<Bytes, serde_json::Error> {
        #[derive(Serialize)]
        struct Body<'a> {
            model: &'a str,
            max_tokens: u32,
            stream: bool,
            system: &'a str,
            tools: &'a [Value],
            messages: &'a [Value],
            /// Automatic prompt caching: the breakpoint follows the conversation.
            cache_control: Value,
            #[serde(skip_serializing_if = "Option::is_none")]
            thinking: Option<Value>,
            #[serde(skip_serializing_if = "Option::is_none")]
            output_config: Option<Value>,
            #[serde(skip_serializing_if = "Option::is_none")]
            fallbacks: Option<&'static str>,
        }
        let thinking =
            (extras && (profile.preserved_thinking || profile.progress_updates)).then(|| {
                let mut thinking = Map::new();
                thinking.insert("type".into(), json!("adaptive"));
                if profile.progress_updates {
                    thinking.insert("display".into(), json!("updates"));
                }
                if profile.preserved_thinking {
                    // Trimming old screenshots edits history. Ask the API to drop
                    // the thinking blocks that predate an edit instead of failing.
                    thinking.insert(
                        "block_binding".into(),
                        json!({ "prefix_mismatch_behavior": "drop_block" }),
                    );
                }
                Value::Object(thinking)
            });
        let body = Body {
            model: &self.model,
            max_tokens: MAX_TOKENS,
            stream: true,
            system: SYSTEM_PROMPT,
            tools,
            messages,
            cache_control: json!({ "type": "ephemeral" }),
            thinking,
            output_config: profile.effort.map(|effort| json!({ "effort": effort })),
            fallbacks: (extras && profile.server_fallback).then_some("default"),
        };
        serde_json::to_vec(&body).map(Bytes::from)
    }

    fn beta_header(profile: &ModelProfile, extras: bool) -> Option<String> {
        if !extras {
            return None;
        }
        let mut betas = Vec::new();
        if profile.preserved_thinking {
            betas.push(BETA_THINKING_BINDING);
        }
        if profile.progress_updates {
            betas.push(BETA_THINKING_UPDATES);
        }
        if profile.server_fallback {
            betas.push(BETA_SERVER_FALLBACK);
        }
        (!betas.is_empty()).then(|| betas.join(","))
    }

    /// Send one request, retrying rate limits, overload and network errors a
    /// bounded number of times with backoff. A failure after output has
    /// started is not retried (the user has already seen part of the reply).
    async fn send_with_retry(
        &self,
        client: &reqwest::Client,
        profile: &ModelProfile,
        extras: bool,
        body: Bytes,
        mut ctx: TurnContext<'_>,
        cancel: &CancellationToken,
    ) -> Result<Turn, ApiError> {
        let mut attempt = 0u32;
        loop {
            let error = match self
                .send_once(client, profile, extras, body.clone(), &mut ctx, cancel)
                .await
            {
                Ok(turn) => return Ok(turn),
                Err(e) => e,
            };
            let wait = match &error {
                ApiError::RateLimited { retry_after, .. } => {
                    Some(retry_after.unwrap_or(self.retry_base * 2u32.pow(attempt)))
                }
                ApiError::Overloaded(_) | ApiError::Network(_) => {
                    Some(self.retry_base * 2u32.pow(attempt))
                }
                _ => None,
            };
            let Some(wait) = wait.filter(|_| attempt < MAX_RETRIES) else {
                return Err(error);
            };
            attempt += 1;
            tracing::debug!(attempt, ?wait, "retrying Anthropic API request");
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(ApiError::Cancelled),
                _ = tokio::time::sleep(wait.min(MAX_RETRY_WAIT)) => {}
            }
        }
    }

    async fn send_once(
        &self,
        client: &reqwest::Client,
        profile: &ModelProfile,
        extras: bool,
        body: Bytes,
        ctx: &mut TurnContext<'_>,
        cancel: &CancellationToken,
    ) -> Result<Turn, ApiError> {
        let mut request = client
            .post(format!("{}/v1/messages", self.base_url))
            .header("content-type", "application/json")
            .header("accept", "text/event-stream")
            .header("anthropic-version", API_VERSION)
            .header("x-api-key", &self.api_key)
            .body(body);
        if let Some(betas) = Self::beta_header(profile, extras) {
            request = request.header("anthropic-beta", betas);
        }
        let mut response = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(ApiError::Cancelled),
            // without_url: keep request URLs out of error text.
            response = request.send() => response.map_err(|e| ApiError::Network(e.without_url().to_string()))?,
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
            let mut raw: Vec<u8> = Vec::new();
            while raw.len() < MAX_ERROR_BODY_BYTES {
                match response.chunk().await {
                    Ok(Some(chunk)) => raw.extend_from_slice(
                        &chunk[..chunk.len().min(MAX_ERROR_BODY_BYTES - raw.len())],
                    ),
                    _ => break,
                }
            }
            let parsed: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
            return Err(ApiError::from_response(
                status,
                &parsed["error"],
                retry_after,
            ));
        }

        let mut decoder = SseDecoder::default();
        let mut builder = TurnBuilder::default();
        let show_progress = ctx.show_progress;
        loop {
            let chunk = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(ApiError::Cancelled),
                chunk = response.chunk() => chunk,
            };
            let chunk = match chunk {
                Ok(Some(chunk)) => chunk,
                Ok(None) => break,
                Err(e) => {
                    return Err(builder.interrupted(ApiError::Network(e.without_url().to_string())));
                }
            };
            decoder.push(&chunk);
            loop {
                match decoder.next_event() {
                    Ok(Some(event)) => {
                        if let Err(e) =
                            builder.apply(event, |text| ctx.show(&self.sink, text), show_progress)
                        {
                            return Err(builder.interrupted(e));
                        }
                    }
                    Ok(None) => break,
                    Err(e) => return Err(builder.interrupted(e)),
                }
            }
            if builder.finished {
                break;
            }
        }
        if !builder.finished {
            return Err(builder.interrupted(ApiError::Network("the response ended early".into())));
        }
        Ok(builder.finish())
    }
}

#[async_trait]
impl Provider for AnthropicProvider {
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

/// Where streamed text goes, and whether anything has been shown yet (used
/// to put a line break between separate blocks of text).
struct TurnContext<'a> {
    run_id: &'a str,
    show_progress: bool,
    emitted_text: &'a mut bool,
}

impl TurnContext<'_> {
    fn show(&mut self, sink: &Arc<dyn EventSink>, text: Shown<'_>) {
        match text {
            Shown::BlockStart => {
                if *self.emitted_text {
                    emit_text(sink, self.run_id, "\n");
                }
            }
            Shown::Text(text) => {
                if !text.is_empty() {
                    *self.emitted_text = true;
                    emit_text(sink, self.run_id, text);
                }
            }
        }
    }
}

enum Shown<'a> {
    /// A new block of visible text is about to start.
    BlockStart,
    Text(&'a str),
}

// ------------------------------------------------------------------ errors

#[derive(Debug, PartialEq)]
enum ApiError {
    Cancelled,
    /// 401.
    Unauthorized,
    /// 400 (also 413/422): something about the request itself.
    BadRequest(String),
    /// 402 / 403 / 404 and anything else not worth retrying.
    Rejected {
        status: u16,
        message: String,
    },
    /// 429. `spend_limit` is the monthly cap, which waiting does not fix.
    RateLimited {
        retry_after: Option<Duration>,
        spend_limit: bool,
    },
    /// 529, or a 5xx.
    Overloaded(String),
    Network(String),
    /// The stream broke after output had started; not retried.
    Interrupted(String),
}

impl ApiError {
    /// Classify by status and `error.type` / `error.details.error_code`,
    /// never by matching the human-readable message.
    fn from_response(status: u16, error: &Value, retry_after: Option<Duration>) -> Self {
        let message = error["message"]
            .as_str()
            .unwrap_or("no details given")
            .chars()
            .take(400)
            .collect::<String>();
        let kind = error["type"].as_str().unwrap_or_default();
        match (status, kind) {
            (401, _) | (_, "authentication_error") => ApiError::Unauthorized,
            (429, _) | (_, "rate_limit_error") => {
                let spend_limit = error["details"]["error_code"] == "enforced_spend_limit_reached";
                ApiError::RateLimited {
                    retry_after: retry_after.filter(|_| !spend_limit),
                    spend_limit,
                }
            }
            (529, _) | (_, "overloaded_error") | (500..=599, _) => ApiError::Overloaded(message),
            (400 | 413 | 422, _) => ApiError::BadRequest(message),
            _ => ApiError::Rejected { status, message },
        }
    }

    /// An `error` event inside a 200 stream.
    fn from_stream(error: &Value) -> Self {
        match Self::from_response(0, error, None) {
            ApiError::Rejected { message, .. } => ApiError::Overloaded(message),
            other => other,
        }
    }

    fn user_message(&self, model: &str) -> String {
        match self {
            ApiError::Cancelled => CANCELLED.to_string(),
            ApiError::Unauthorized => {
                "Anthropic rejected the API key (401). Check the key in OnTheFly settings.".to_string()
            }
            ApiError::BadRequest(message) => format!("Anthropic rejected the request: {message}"),
            ApiError::Rejected { status: 404, .. } => {
                format!("The model \"{model}\" was not found or is not available to this API key. Check the model in OnTheFly settings.")
            }
            ApiError::Rejected { status: 402, message } => format!("Anthropic reported a billing problem: {message}"),
            ApiError::Rejected { status: 403, message } => {
                format!("This API key is not allowed to do that (403): {message}")
            }
            ApiError::Rejected { status, message } => format!("Anthropic returned an error ({status}): {message}"),
            ApiError::RateLimited { spend_limit: true, .. } => {
                "This Anthropic account has reached its monthly spend limit (429). Raise the limit in the Claude Console or wait until it resets.".to_string()
            }
            ApiError::RateLimited { .. } => {
                "Anthropic is rate limiting this API key (429) and retries did not get through. Wait a minute and try again.".to_string()
            }
            ApiError::Overloaded(_) => {
                "Anthropic's API is overloaded right now (529) and retries did not get through. Try again shortly.".to_string()
            }
            ApiError::Network(message) => format!("Could not reach the Anthropic API: {message}"),
            ApiError::Interrupted(message) => format!("The connection to Anthropic was interrupted: {message}"),
        }
    }
}

// ----------------------------------------------------------- SSE decoding

/// Incremental Server-Sent Events decoder. Returns the JSON of each `data:`
/// payload; event names are ignored because every payload carries a `type`.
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

    fn next_event(&mut self) -> Result<Option<Value>, ApiError> {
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
                    event = serde_json::from_slice::<Value>(&self.data).ok();
                    self.data.clear();
                }
            } else if let Some(rest) = line.strip_prefix(b"data:") {
                let rest = rest.strip_prefix(b" ").unwrap_or(rest);
                if !self.data.is_empty() {
                    self.data.push(b'\n');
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

struct ToolCall {
    id: String,
    name: String,
    /// Parsed arguments, or the raw text when it was not a JSON object.
    input: Result<Value, String>,
}

/// One completed assistant turn.
#[derive(Debug, Default)]
struct Turn {
    /// Content blocks exactly as they must be sent back.
    content: Vec<Value>,
    /// Raw argument text of tool calls whose input did not parse, by block index.
    invalid_inputs: Vec<(usize, String)>,
    stop_reason: Option<String>,
    /// Text of this turn's `text` blocks, joined by newlines.
    text: String,
    usage: Usage,
}

impl Turn {
    fn tool_calls(&self) -> Vec<ToolCall> {
        self.content
            .iter()
            .enumerate()
            .filter(|(_, block)| block["type"] == "tool_use")
            .map(|(index, block)| ToolCall {
                id: block["id"].as_str().unwrap_or_default().to_string(),
                name: block["name"].as_str().unwrap_or_default().to_string(),
                input: match self.invalid_inputs.iter().find(|(i, _)| *i == index) {
                    Some((_, raw)) => Err(raw.clone()),
                    None => Ok(block["input"].clone()),
                },
            })
            .collect()
    }
}

/// Rebuilds content blocks from stream events.
#[derive(Default)]
struct TurnBuilder {
    blocks: Vec<Value>,
    /// Accumulated `input_json_delta` text per block index.
    partial_inputs: Vec<(usize, String)>,
    invalid_inputs: Vec<(usize, String)>,
    stop_reason: Option<String>,
    usage: Usage,
    finished: bool,
}

impl TurnBuilder {
    fn apply(
        &mut self,
        event: Value,
        mut show: impl FnMut(Shown<'_>),
        show_progress: bool,
    ) -> Result<(), ApiError> {
        match event["type"].as_str() {
            Some("message_start") => self.read_usage(&event["message"]["usage"]),
            Some("content_block_start") => {
                let index = event["index"].as_u64().unwrap_or(self.blocks.len() as u64) as usize;
                let block = event["content_block"].clone();
                let visible = match block["type"].as_str() {
                    Some("text") => block["text"].as_str(),
                    Some("thinking") if show_progress => block["thinking"].as_str(),
                    _ => None,
                };
                if block["type"] == "text" {
                    show(Shown::BlockStart);
                }
                if let Some(text) = visible.filter(|t| !t.is_empty()) {
                    if block["type"] == "thinking" {
                        show(Shown::BlockStart);
                    }
                    show(Shown::Text(text));
                }
                if block["type"] == "tool_use" {
                    self.partial_inputs.push((index, String::new()));
                }
                // Indices arrive in order; tolerate a gap rather than panic.
                while self.blocks.len() < index {
                    self.blocks.push(Value::Null);
                }
                if index < self.blocks.len() {
                    self.blocks[index] = block;
                } else {
                    self.blocks.push(block);
                }
            }
            Some("content_block_delta") => {
                let index = event["index"].as_u64().unwrap_or(u64::MAX) as usize;
                let delta = &event["delta"];
                let Some(block) = self.blocks.get_mut(index) else {
                    return Ok(());
                };
                match delta["type"].as_str() {
                    Some("text_delta") => {
                        if let Some(text) = delta["text"].as_str() {
                            append_str(block, "text", text);
                            show(Shown::Text(text));
                        }
                    }
                    Some("thinking_delta") => {
                        if let Some(text) = delta["thinking"].as_str() {
                            // Under display "updates", non-empty thinking text
                            // is a short progress note meant for the user.
                            if show_progress && !text.is_empty() {
                                if block["thinking"].as_str().is_none_or(str::is_empty) {
                                    show(Shown::BlockStart);
                                }
                                show(Shown::Text(text));
                            }
                            append_str(block, "thinking", text);
                        }
                    }
                    Some("signature_delta") => {
                        if let Some(signature) = delta["signature"].as_str() {
                            append_str(block, "signature", signature);
                        }
                    }
                    Some("input_json_delta") => {
                        if let (Some(part), Some((_, buffer))) = (
                            delta["partial_json"].as_str(),
                            self.partial_inputs.iter_mut().find(|(i, _)| *i == index),
                        ) {
                            buffer.push_str(part);
                        }
                    }
                    _ => {}
                }
            }
            Some("content_block_stop") => {
                let index = event["index"].as_u64().unwrap_or(u64::MAX) as usize;
                if let Some(position) = self.partial_inputs.iter().position(|(i, _)| *i == index) {
                    let (_, raw) = self.partial_inputs.swap_remove(position);
                    if let Some(block) = self.blocks.get_mut(index) {
                        // Strict parse: with eager input streaming the API
                        // does not validate arguments for us.
                        let parsed = if raw.trim().is_empty() {
                            Some(json!({}))
                        } else {
                            serde_json::from_str::<Value>(&raw)
                                .ok()
                                .filter(Value::is_object)
                        };
                        match parsed {
                            Some(input) => block["input"] = input,
                            None => {
                                block["input"] = json!({});
                                self.invalid_inputs.push((index, raw));
                            }
                        }
                    }
                }
            }
            Some("message_delta") => {
                if let Some(reason) = event["delta"]["stop_reason"].as_str() {
                    self.stop_reason = Some(reason.to_string());
                }
                self.read_usage(&event["usage"]);
            }
            Some("message_stop") => self.finished = true,
            Some("error") => return Err(ApiError::from_stream(&event["error"])),
            // ping and anything added later
            _ => {}
        }
        Ok(())
    }

    /// Usage fields are cumulative for the request; keep the latest of each.
    fn read_usage(&mut self, usage: &Value) {
        let read = |key: &str, slot: &mut u64| {
            if let Some(n) = usage[key].as_u64() {
                *slot = n;
            }
        };
        read("input_tokens", &mut self.usage.input);
        read("cache_creation_input_tokens", &mut self.usage.cache_write);
        read("cache_read_input_tokens", &mut self.usage.cache_read);
        read("output_tokens", &mut self.usage.output);
    }

    /// Wrap a mid-stream failure: retryable only if nothing has arrived yet.
    fn interrupted(&self, error: ApiError) -> ApiError {
        if self.blocks.is_empty() {
            return error;
        }
        match error {
            ApiError::Network(message) | ApiError::Overloaded(message) => {
                ApiError::Interrupted(message)
            }
            other => other,
        }
    }

    fn finish(mut self) -> Turn {
        // A tool call cut off mid-arguments (max_tokens, refusal) never got
        // its stop event; it is not runnable.
        for (index, raw) in self.partial_inputs.drain(..) {
            if let Some(block) = self.blocks.get_mut(index) {
                block["input"] = json!({});
            }
            self.invalid_inputs.push((index, raw));
        }
        let mut content = Vec::with_capacity(self.blocks.len());
        let mut invalid_inputs = Vec::new();
        // After a mid-output fallback to another model, the thinking and
        // tool_use blocks before the last `fallback` marker must not be sent
        // back; the marker itself stays where it is.
        let boundary = self.blocks.iter().rposition(|b| b["type"] == "fallback");
        for (index, block) in self.blocks.into_iter().enumerate() {
            if block.is_null() {
                continue;
            }
            let before_fallback = boundary.is_some_and(|b| index < b);
            if before_fallback
                && matches!(
                    block["type"].as_str(),
                    Some("thinking" | "redacted_thinking" | "tool_use")
                )
            {
                continue;
            }
            if let Some((_, raw)) = self.invalid_inputs.iter().find(|(i, _)| *i == index) {
                invalid_inputs.push((content.len(), raw.clone()));
            }
            content.push(block);
        }
        let text = content
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str())
            .filter(|t| !t.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        Turn {
            content,
            invalid_inputs,
            stop_reason: self.stop_reason,
            text,
            usage: self.usage,
        }
    }
}

fn append_str(block: &mut Value, key: &str, text: &str) {
    match block.get_mut(key) {
        Some(Value::String(existing)) => existing.push_str(text),
        _ => block[key] = Value::String(text.to_string()),
    }
}

// ------------------------------------------------------- history upkeep

fn tool_result_block(tool_use_id: &str, output: ToolOutput) -> Value {
    let content: Vec<Value> = output
        .content
        .into_iter()
        .map(|part| match part {
            ToolContent::Text(text) => json!({ "type": "text", "text": text }),
            ToolContent::Image { mime, base64 } => {
                json!({ "type": "image", "source": { "type": "base64", "media_type": mime, "data": base64 } })
            }
        })
        .collect();
    json!({ "type": "tool_result", "tool_use_id": tool_use_id, "content": content, "is_error": output.is_error })
}

/// Keep only the newest `keep` images in the conversation, replacing older
/// ones with a short text placeholder. Returns how many were replaced.
/// Screenshots dominate both memory and input tokens, and an old one is
/// rarely worth either.
fn trim_screenshots(messages: &mut [Value], keep: usize) -> usize {
    fn visit(block: &mut Value, seen: &mut usize, keep: usize, replaced: &mut usize) {
        match block["type"].as_str() {
            Some("image") => {
                *seen += 1;
                if *seen > keep {
                    *block = json!({ "type": "text", "text": SCREENSHOT_PLACEHOLDER });
                    *replaced += 1;
                }
            }
            Some("tool_result") => {
                if let Some(inner) = block.get_mut("content").and_then(Value::as_array_mut) {
                    for item in inner.iter_mut().rev() {
                        visit(item, seen, keep, replaced);
                    }
                }
            }
            _ => {}
        }
    }
    let mut seen = 0;
    let mut replaced = 0;
    for message in messages.iter_mut().rev() {
        if let Some(blocks) = message.get_mut("content").and_then(Value::as_array_mut) {
            for block in blocks.iter_mut().rev() {
                visit(block, &mut seen, keep, &mut replaced);
            }
        }
    }
    replaced
}

/// Remove every thinking block from the conversation (text and tool calls
/// stay). Used only when the API will not accept our history edits otherwise.
fn strip_thinking(messages: &mut Vec<Value>) {
    for message in messages.iter_mut().filter(|m| m["role"] == "assistant") {
        if let Some(blocks) = message.get_mut("content").and_then(Value::as_array_mut) {
            blocks
                .retain(|b| !matches!(b["type"].as_str(), Some("thinking" | "redacted_thinking")));
        }
    }
    // An assistant message left with no content is not valid to send.
    messages.retain(|m| {
        m["content"]
            .as_array()
            .is_none_or(|blocks| !blocks.is_empty())
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{MockDesktop, RecordingSink, TINY_PNG_BASE64};
    use onthefly_types::SessionEvent;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    // -------------------------------------------------- pure-logic tests

    fn image_result(id: &str) -> Value {
        json!({ "role": "user", "content": [
            { "type": "tool_result", "tool_use_id": id, "is_error": false, "content": [
                { "type": "text", "text": format!("elements for {id}") },
                { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AAAA" } }
            ]}
        ]})
    }

    fn images(messages: &[Value]) -> Vec<bool> {
        messages
            .iter()
            .filter(|m| m["content"].is_array())
            .flat_map(|m| m["content"].as_array().unwrap().iter())
            .filter(|b| b["type"] == "tool_result")
            .map(|b| {
                b["content"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|c| c["type"] == "image")
            })
            .collect()
    }

    #[test]
    fn trimming_keeps_only_the_newest_screenshots() {
        let mut messages = vec![json!({ "role": "user", "content": "do the thing" })];
        for i in 0..5 {
            messages.push(json!({ "role": "assistant", "content": [{ "type": "tool_use", "id": format!("t{i}"), "name": "observe", "input": {} }] }));
            messages.push(image_result(&format!("t{i}")));
        }
        assert_eq!(trim_screenshots(&mut messages, 2), 3);
        assert_eq!(images(&messages), [false, false, false, true, true]);
        // Replaced in place: the text part and the block count are untouched.
        let oldest = &messages[2]["content"][0]["content"];
        assert_eq!(oldest[0]["text"], "elements for t0");
        assert_eq!(
            oldest[1],
            json!({ "type": "text", "text": SCREENSHOT_PLACEHOLDER })
        );
        // Idempotent, and a new screenshot pushes exactly one more out.
        assert_eq!(trim_screenshots(&mut messages, 2), 0);
        messages.push(image_result("t5"));
        assert_eq!(trim_screenshots(&mut messages, 2), 1);
        assert_eq!(images(&messages), [false, false, false, false, true, true]);
        assert!(
            !serde_json::to_string(&messages[..9])
                .unwrap()
                .contains("AAAA")
        );
    }

    #[test]
    fn trimming_counts_several_images_in_one_message_newest_last() {
        let mut messages = vec![json!({ "role": "user", "content": [
            { "type": "tool_result", "tool_use_id": "a", "content": [{ "type": "image", "source": { "data": "1" } }] },
            { "type": "tool_result", "tool_use_id": "b", "content": [{ "type": "image", "source": { "data": "2" } }] },
            { "type": "tool_result", "tool_use_id": "c", "content": [{ "type": "image", "source": { "data": "3" } }] },
            { "type": "tool_result", "tool_use_id": "d", "content": "plain string content" }
        ]})];
        assert_eq!(trim_screenshots(&mut messages, 2), 1);
        let blocks = messages[0]["content"].as_array().unwrap();
        assert_eq!(blocks[0]["content"][0]["type"], "text");
        assert_eq!(blocks[1]["content"][0]["source"]["data"], "2");
        assert_eq!(blocks[2]["content"][0]["source"]["data"], "3");
    }

    #[test]
    fn strip_thinking_keeps_text_and_tool_calls() {
        let mut messages = vec![
            json!({ "role": "user", "content": "hi" }),
            json!({ "role": "assistant", "content": [
                { "type": "thinking", "thinking": "", "signature": "s" },
                { "type": "text", "text": "ok" },
                { "type": "tool_use", "id": "t", "name": "observe", "input": {} }
            ]}),
            json!({ "role": "assistant", "content": [{ "type": "redacted_thinking", "data": "x" }] }),
        ];
        strip_thinking(&mut messages);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1]["content"].as_array().unwrap().len(), 2);
        assert_eq!(messages[1]["content"][0]["type"], "text");
    }

    #[test]
    fn sse_decoder_handles_arbitrary_chunk_boundaries() {
        let stream = "event: ping\r\ndata: {\"type\":\"ping\"}\r\n\r\n: comment\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"h\u{e9}llo \u{1F600}\"}}\n\ndata: {\"type\":\ndata: \"message_stop\"}\n\n";
        for size in [1, 2, 3, 7, 64, stream.len()] {
            let mut decoder = SseDecoder::default();
            let mut events = Vec::new();
            for chunk in stream.as_bytes().chunks(size) {
                decoder.push(chunk);
                while let Some(event) = decoder.next_event().unwrap() {
                    events.push(event);
                }
            }
            assert_eq!(events.len(), 3, "chunk size {size}");
            assert_eq!(events[0]["type"], "ping");
            assert_eq!(events[1]["delta"]["text"], "h\u{e9}llo \u{1F600}");
            assert_eq!(events[2]["type"], "message_stop");
        }
    }

    fn build(events: &[Value], show_progress: bool) -> (Result<Turn, ApiError>, String) {
        let mut builder = TurnBuilder::default();
        let mut shown = String::new();
        for event in events {
            let result = builder.apply(
                event.clone(),
                |s| match s {
                    Shown::BlockStart => shown.push('|'),
                    Shown::Text(t) => shown.push_str(t),
                },
                show_progress,
            );
            if let Err(e) = result {
                return (Err(builder.interrupted(e)), shown);
            }
        }
        (Ok(builder.finish()), shown)
    }

    fn tool_turn_events() -> Vec<Value> {
        vec![
            json!({"type":"message_start","message":{"id":"msg_1","usage":{"input_tokens":100,"cache_creation_input_tokens":20,"cache_read_input_tokens":3000,"output_tokens":1}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Looking at the screen."}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"SIG=="}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Let me "}}),
            json!({"type":"ping"}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"look."}}),
            json!({"type":"content_block_stop","index":1}),
            json!({"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_1","name":"observe","input":{}}}),
            json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":""}}),
            json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"screen"}}),
            json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"shot\": true}"}}),
            json!({"type":"content_block_stop","index":2}),
            json!({"type":"content_block_start","index":3,"content_block":{"type":"tool_use","id":"toolu_2","name":"status","input":{}}}),
            json!({"type":"content_block_stop","index":3}),
            json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":57}}),
            json!({"type":"message_stop"}),
        ]
    }

    #[test]
    fn turn_builder_reassembles_blocks_for_replay() {
        let (turn, shown) = build(&tool_turn_events(), false);
        let turn = turn.unwrap();
        assert_eq!(shown, "|Let me look.");
        assert_eq!(turn.stop_reason.as_deref(), Some("tool_use"));
        assert_eq!(turn.text, "Let me look.");
        assert_eq!(
            turn.usage,
            Usage {
                input: 100,
                cache_write: 20,
                cache_read: 3000,
                output: 57
            }
        );
        assert_eq!(
            turn.content,
            vec![
                json!({"type":"thinking","thinking":"Looking at the screen.","signature":"SIG=="}),
                json!({"type":"text","text":"Let me look."}),
                json!({"type":"tool_use","id":"toolu_1","name":"observe","input":{"screenshot":true}}),
                json!({"type":"tool_use","id":"toolu_2","name":"status","input":{}}),
            ]
        );
        let calls = turn.tool_calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].input, Ok(json!({"screenshot": true})));
        assert_eq!(calls[1].name, "status");
    }

    #[test]
    fn progress_notes_are_shown_only_when_asked() {
        let (_, shown) = build(&tool_turn_events(), true);
        assert_eq!(shown, "|Looking at the screen.|Let me look.");
    }

    #[test]
    fn malformed_or_truncated_tool_input_is_not_runnable() {
        let events = vec![
            json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"a","name":"click","input":{}}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"element\": \"e1\" oops"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"b","name":"type_text","input":{}}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"[1,2]"}}),
            json!({"type":"content_block_stop","index":1}),
            json!({"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"c","name":"type_text","input":{}}}),
            json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"text\": \"cut of"}}),
            json!({"type":"message_delta","delta":{"stop_reason":"max_tokens"},"usage":{"output_tokens":5}}),
            json!({"type":"message_stop"}),
        ];
        let turn = build(&events, false).0.unwrap();
        let calls = turn.tool_calls();
        assert_eq!(calls[0].input, Err("{\"element\": \"e1\" oops".to_string()));
        assert_eq!(calls[1].input, Err("[1,2]".to_string()));
        assert_eq!(calls[2].input, Err("{\"text\": \"cut of".to_string()));
        assert!(turn.content.iter().all(|b| b["input"] == json!({})));
    }

    #[test]
    fn blocks_before_a_fallback_marker_are_not_replayed() {
        let events = vec![
            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":"A"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":"Partial "}}),
            json!({"type":"content_block_stop","index":1}),
            json!({"type":"content_block_start","index":2,"content_block":{"type":"fallback","from":{"model":"claude-opus-5-5"},"to":{"model":"claude-opus-5"}}}),
            json!({"type":"content_block_stop","index":2}),
            json!({"type":"content_block_start","index":3,"content_block":{"type":"thinking","thinking":"","signature":"B"}}),
            json!({"type":"content_block_stop","index":3}),
            json!({"type":"content_block_start","index":4,"content_block":{"type":"tool_use","id":"t","name":"status","input":{}}}),
            json!({"type":"content_block_delta","index":4,"delta":{"type":"input_json_delta","partial_json":"nope"}}),
            json!({"type":"content_block_stop","index":4}),
            json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}}),
            json!({"type":"message_stop"}),
        ];
        let turn = build(&events, false).0.unwrap();
        let kinds: Vec<_> = turn
            .content
            .iter()
            .map(|b| b["type"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["text", "fallback", "thinking", "tool_use"]);
        assert_eq!(turn.content[2]["signature"], "B");
        // The invalid-input marker follows its block to the new position.
        assert_eq!(turn.tool_calls()[0].input, Err("nope".to_string()));
    }

    #[test]
    fn stream_errors_are_retryable_only_before_output() {
        let overloaded =
            json!({"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}});
        assert_eq!(
            build(std::slice::from_ref(&overloaded), false)
                .0
                .unwrap_err(),
            ApiError::Overloaded("Overloaded".into())
        );
        let started = json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":"Hi"}});
        assert_eq!(
            build(&[started, overloaded], false).0.unwrap_err(),
            ApiError::Interrupted("Overloaded".into())
        );
    }

    #[test]
    fn errors_are_classified_by_status_and_type() {
        let e = |status, body: Value| {
            ApiError::from_response(status, &body, Some(Duration::from_secs(7)))
        };
        assert_eq!(
            e(
                401,
                json!({"type":"authentication_error","message":"invalid x-api-key"})
            ),
            ApiError::Unauthorized
        );
        assert_eq!(
            e(
                429,
                json!({"type":"rate_limit_error","message":"slow down"})
            ),
            ApiError::RateLimited {
                retry_after: Some(Duration::from_secs(7)),
                spend_limit: false
            }
        );
        assert_eq!(
            e(
                429,
                json!({"type":"rate_limit_error","message":"cap","details":{"error_code":"enforced_spend_limit_reached"}})
            ),
            ApiError::RateLimited {
                retry_after: None,
                spend_limit: true
            }
        );
        assert_eq!(
            e(529, json!({"type":"overloaded_error","message":"busy"})),
            ApiError::Overloaded("busy".into())
        );
        assert_eq!(
            e(503, Value::Null),
            ApiError::Overloaded("no details given".into())
        );
        assert_eq!(
            e(400, json!({"type":"invalid_request_error","message":"bad"})),
            ApiError::BadRequest("bad".into())
        );
        assert!(matches!(
            e(
                404,
                json!({"type":"not_found_error","message":"model: nope"})
            ),
            ApiError::Rejected { status: 404, .. }
        ));
        assert!(ApiError::Unauthorized.user_message("m").contains("API key"));
        assert!(
            e(404, Value::Null)
                .user_message("claude-x")
                .contains("claude-x")
        );
    }

    #[test]
    fn profiles_prices_and_default_model() {
        let default = model_profile(DEFAULT_ANTHROPIC_MODEL);
        assert_eq!(
            default.price,
            Some(Price {
                input: 4.0,
                output: 20.0,
                cache_read: 0.20
            })
        );
        assert!(default.preserved_thinking && default.progress_updates && default.server_fallback);
        assert_eq!(default.effort, Some("medium"));
        assert_eq!(
            model_profile("claude-opus-4-8").price.unwrap().cache_read,
            0.5
        );
        assert!(!model_profile("claude-opus-4-8").preserved_thinking);
        assert_eq!(model_profile("something-else"), ModelProfile::default());
        let usage = Usage {
            input: 1_000_000,
            cache_write: 1_000_000,
            cache_read: 1_000_000,
            output: 1_000_000,
        };
        assert!((usage.cost(default.price.unwrap()) - (4.0 + 5.0 + 0.20 + 20.0)).abs() < 1e-9);
    }

    #[test]
    fn empty_model_means_the_default_and_debug_hides_the_key() {
        let desktop: Arc<dyn Desktop> = Arc::new(MockDesktop::new());
        let sink: Arc<dyn EventSink> = Arc::new(RecordingSink::default());
        let provider = AnthropicProvider::new("sk-ant-secret-value", "  ", desktop, sink);
        assert_eq!(provider.model(), "claude-opus-5-5");
        assert!(!format!("{provider:?}").contains("secret"));
    }

    // ------------------------------------- loop tests against a fake API

    struct Scripted {
        status: u16,
        headers: Vec<(&'static str, &'static str)>,
        body: String,
    }

    #[derive(Clone, Debug)]
    struct Seen {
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
        base_url: String,
        seen: Arc<Mutex<Vec<Seen>>>,
        _stop: tokio_util::sync::DropGuard,
    }

    /// A local stand-in for api.anthropic.com that replays scripted responses.
    async fn fake_api(responses: Vec<Scripted>) -> FakeApi {
        use http_body_util::{BodyExt as _, Full};
        use hyper::service::service_fn;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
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
                            assert_eq!(req.uri().path(), "/v1/messages");
                            let headers = req
                                .headers()
                                .iter()
                                .map(|(n, v)| {
                                    (n.as_str().to_string(), v.to_str().unwrap().to_string())
                                })
                                .collect();
                            let body = req.into_body().collect().await.unwrap().to_bytes();
                            seen.lock().unwrap().push(Seen {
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
            base_url,
            seen,
            _stop: stop.drop_guard(),
        }
    }

    fn sse(events: &[Value]) -> Scripted {
        let body = events
            .iter()
            .map(|e| format!("event: {}\ndata: {}\n\n", e["type"].as_str().unwrap(), e))
            .collect::<String>();
        Scripted {
            status: 200,
            headers: vec![("content-type", "text/event-stream")],
            body,
        }
    }

    fn error(status: u16, kind: &str, message: &str) -> Scripted {
        Scripted {
            status,
            headers: vec![("content-type", "application/json"), ("retry-after", "0")],
            body: json!({"type": "error", "error": {"type": kind, "message": message}}).to_string(),
        }
    }

    fn text_turn(text: &str) -> Scripted {
        sse(&[
            json!({"type":"message_start","message":{"id":"msg_t","usage":{"input_tokens":50,"output_tokens":1}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":10}}),
            json!({"type":"message_stop"}),
        ])
    }

    fn tool_turn(calls: &[(&str, &str, &str)]) -> Scripted {
        let mut events = vec![
            json!({"type":"message_start","message":{"id":"msg_u","usage":{"input_tokens":1000,"cache_read_input_tokens":2000,"output_tokens":1}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":"SIG"}}),
            json!({"type":"content_block_stop","index":0}),
        ];
        for (offset, (id, name, input)) in calls.iter().enumerate() {
            let index = offset + 1;
            events.push(json!({"type":"content_block_start","index":index,"content_block":{"type":"tool_use","id":id,"name":name,"input":{}}}));
            events.push(json!({"type":"content_block_delta","index":index,"delta":{"type":"input_json_delta","partial_json":input}}));
            events.push(json!({"type":"content_block_stop","index":index}));
        }
        events.push(json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":100}}));
        events.push(json!({"type":"message_stop"}));
        sse(&events)
    }

    struct Rig {
        api: FakeApi,
        mock: Arc<MockDesktop>,
        sink: Arc<RecordingSink>,
        provider: AnthropicProvider,
    }

    async fn rig(model: &str, responses: Vec<Scripted>) -> Rig {
        let api = fake_api(responses).await;
        let mock = Arc::new(MockDesktop::new());
        let sink = Arc::new(RecordingSink::default());
        let provider = AnthropicProvider::new("sk-ant-test-key", model, mock.clone(), sink.clone())
            .for_test(api.base_url.clone());
        Rig {
            api,
            mock,
            sink,
            provider,
        }
    }

    #[tokio::test]
    async fn full_tool_loop_against_a_fake_api() {
        let r = rig(
            "",
            vec![
                tool_turn(&[
                    ("toolu_1", "observe", "{}"),
                    (
                        "toolu_2",
                        "click",
                        r#"{"element":"e1","intent":"Send it","risky":true}"#,
                    ),
                ]),
                text_turn("Sent."),
            ],
        )
        .await;
        let summary = r
            .provider
            .run(
                "run-1".into(),
                "send the note".into(),
                CancellationToken::new(),
            )
            .await;
        assert!(summary.ok, "{}", summary.message);
        assert_eq!(summary.message, "Sent.");
        // (1000 + 50) in at $4, 2000 cache read at $0.20, 110 out at $20, per million.
        let expected = (1050.0 * 4.0 + 2000.0 * 0.20 + 110.0 * 20.0) / 1e6;
        assert!((summary.cost_usd.unwrap() - expected).abs() < 1e-12);

        // The desktop saw both calls, in order, with intent and risk passed on.
        assert_eq!(r.mock.observe_calls.lock().unwrap().len(), 1);
        let actions = r.mock.actions.lock().unwrap();
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].intent.as_deref(), Some("Send it"));
        assert!(actions[0].risky);

        let seen = r.api.seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        let first = &seen[0];
        assert_eq!(first.header("x-api-key"), Some("sk-ant-test-key"));
        assert_eq!(first.header("anthropic-version"), Some("2026-10-21"));
        assert_eq!(
            first.header("anthropic-beta"),
            Some(
                "thinking-binding-controls-2026-08-01,thinking-display-updates-2026-08-18,server-side-fallback-2026-07-01"
            )
        );
        assert_eq!(first.body["model"], "claude-opus-5-5");
        assert_eq!(first.body["stream"], true);
        assert_eq!(first.body["system"], SYSTEM_PROMPT);
        assert_eq!(first.body["cache_control"], json!({"type": "ephemeral"}));
        assert_eq!(first.body["output_config"], json!({"effort": "medium"}));
        assert_eq!(first.body["fallbacks"], "default");
        assert_eq!(
            first.body["thinking"],
            json!({"type": "adaptive", "display": "updates", "block_binding": {"prefix_mismatch_behavior": "drop_block"}})
        );
        assert!(first.body.get("tool_choice").is_none() && first.body.get("temperature").is_none());
        let tools = first.body["tools"].as_array().unwrap();
        assert_eq!(tools.len(), tool_specs().len());
        assert!(
            tools.iter().all(
                |t| t["eager_input_streaming"] == true && t["input_schema"]["type"] == "object"
            )
        );
        assert_eq!(
            first.body["messages"],
            json!([{"role": "user", "content": "send the note"}])
        );

        // Second request: the assistant turn replayed unchanged (thinking
        // included), then both results in one user message.
        let messages = seen[1].body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[1]["role"], "assistant");
        assert_eq!(
            messages[1]["content"][0],
            json!({"type": "thinking", "thinking": "", "signature": "SIG"})
        );
        assert_eq!(
            messages[1]["content"][2]["input"],
            json!({"element": "e1", "intent": "Send it", "risky": true})
        );
        let results = messages[2]["content"].as_array().unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0]["tool_use_id"], "toolu_1");
        assert_eq!(results[0]["is_error"], false);
        assert_eq!(
            results[0]["content"][1]["source"],
            json!({"type": "base64", "media_type": "image/png", "data": TINY_PNG_BASE64})
        );
        assert_eq!(results[1]["tool_use_id"], "toolu_2");
        assert_eq!(seen[0].body["tools"], seen[1].body["tools"]);

        let events = r.sink.events.lock().unwrap();
        assert!(
            matches!(&events[0], SessionEvent::RunStarted { run_id, prompt } if run_id == "run-1" && prompt == "send the note")
        );
        assert!(
            matches!(events.last().unwrap(), SessionEvent::RunFinished { run_id, ok: true, message, cost_usd: Some(_) } if run_id == "run-1" && message == "Sent.")
        );
        drop(events);
        assert_eq!(r.sink.text(), "Sent.");
    }

    #[tokio::test]
    async fn old_screenshots_are_trimmed_from_requests() {
        let mut script: Vec<Scripted> = (0..4)
            .map(|i| tool_turn(&[(["a", "b", "c", "d"][i], "observe", "{}")]))
            .collect();
        script.push(text_turn("Done looking."));
        let r = rig("", script).await;
        let summary = r
            .provider
            .run(
                "r".into(),
                "look four times".into(),
                CancellationToken::new(),
            )
            .await;
        assert!(summary.ok);
        let seen = r.api.seen.lock().unwrap();
        let last = seen.last().unwrap().body["messages"].to_string();
        assert_eq!(last.matches(TINY_PNG_BASE64).count(), 2);
        assert_eq!(last.matches(SCREENSHOT_PLACEHOLDER).count(), 2);
        // Never more than two in any request.
        assert!(seen.iter().all(|s| {
            s.body["messages"]
                .to_string()
                .matches(TINY_PNG_BASE64)
                .count()
                <= 2
        }));
    }

    #[tokio::test]
    async fn bad_key_fails_once_with_a_clear_message() {
        let r = rig(
            "",
            vec![error(401, "authentication_error", "invalid x-api-key")],
        )
        .await;
        let summary = r
            .provider
            .run("r".into(), "hi".into(), CancellationToken::new())
            .await;
        assert!(!summary.ok);
        assert!(summary.message.contains("API key") && summary.message.contains("401"));
        assert!(!summary.message.contains("sk-ant-test-key"));
        assert_eq!(summary.cost_usd, None);
        assert_eq!(r.api.seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn rate_limit_and_overload_are_retried_then_succeed() {
        let r = rig(
            "",
            vec![
                error(429, "rate_limit_error", "slow down"),
                error(529, "overloaded_error", "busy"),
                text_turn("Hello."),
            ],
        )
        .await;
        let summary = r
            .provider
            .run("r".into(), "hi".into(), CancellationToken::new())
            .await;
        assert!(summary.ok, "{}", summary.message);
        assert_eq!(r.api.seen.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn retries_are_bounded() {
        let script = (0..=MAX_RETRIES)
            .map(|_| error(529, "overloaded_error", "busy"))
            .collect();
        let r = rig("", script).await;
        let summary = r
            .provider
            .run("r".into(), "hi".into(), CancellationToken::new())
            .await;
        assert!(!summary.ok);
        assert!(summary.message.contains("overloaded") && summary.message.contains("529"));
        assert_eq!(r.api.seen.lock().unwrap().len(), MAX_RETRIES as usize + 1);
    }

    #[tokio::test]
    async fn a_400_drops_optional_features_and_thinking_then_continues() {
        let r = rig(
            "",
            vec![
                tool_turn(&[("toolu_1", "status", "")]),
                error(
                    400,
                    "invalid_request_error",
                    "thinking.block_binding: Extra inputs are not permitted",
                ),
                text_turn("All good."),
            ],
        )
        .await;
        let summary = r
            .provider
            .run("r".into(), "check".into(), CancellationToken::new())
            .await;
        assert!(summary.ok, "{}", summary.message);
        let seen = r.api.seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        assert!(seen[1].header("anthropic-beta").is_some());
        let plain = &seen[2];
        assert_eq!(plain.header("anthropic-beta"), None);
        assert!(plain.body.get("thinking").is_none());
        assert!(plain.body.get("fallbacks").is_none());
        // Thinking blocks are gone; the tool call and its result remain.
        let assistant = plain.body["messages"][1]["content"].as_array().unwrap();
        assert_eq!(assistant.len(), 1);
        assert_eq!(assistant[0]["type"], "tool_use");
        assert_eq!(
            plain.body["messages"][2]["content"][0]["tool_use_id"],
            "toolu_1"
        );
    }

    #[tokio::test]
    async fn a_400_on_the_plain_shape_is_reported() {
        let r = rig(
            "some-unknown-model",
            vec![error(400, "invalid_request_error", "max_tokens: too large")],
        )
        .await;
        let summary = r
            .provider
            .run("r".into(), "hi".into(), CancellationToken::new())
            .await;
        assert!(!summary.ok);
        assert_eq!(
            summary.message,
            "Anthropic rejected the request: max_tokens: too large"
        );
        let seen = r.api.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        // Unknown model: no optional features, no cost estimate.
        assert_eq!(seen[0].header("anthropic-beta"), None);
        assert!(
            seen[0].body.get("thinking").is_none() && seen[0].body.get("output_config").is_none()
        );
        assert_eq!(seen[0].body["model"], "some-unknown-model");
    }

    #[tokio::test]
    async fn invalid_tool_json_goes_back_as_an_error_result() {
        let r = rig(
            "",
            vec![
                tool_turn(&[("toolu_1", "click", r#"{"element": "e1" oops"#)]),
                text_turn("Sorry."),
            ],
        )
        .await;
        let summary = r
            .provider
            .run("r".into(), "click".into(), CancellationToken::new())
            .await;
        assert!(summary.ok);
        assert!(r.mock.actions.lock().unwrap().is_empty());
        let seen = r.api.seen.lock().unwrap();
        let result = &seen[1].body["messages"][2]["content"][0];
        assert_eq!(result["is_error"], true);
        let text: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text["INVALID_JSON"], r#"{"element": "e1" oops"#);
    }

    #[tokio::test]
    async fn refusal_and_truncation_end_the_run_without_running_tools() {
        let refusal = sse(&[
            json!({"type":"message_start","message":{"usage":{"input_tokens":5,"output_tokens":0}}}),
            json!({"type":"message_delta","delta":{"stop_reason":"refusal"},"usage":{"output_tokens":0}}),
            json!({"type":"message_stop"}),
        ]);
        let r = rig("", vec![refusal]).await;
        let summary = r
            .provider
            .run("r".into(), "x".into(), CancellationToken::new())
            .await;
        assert_eq!(
            (summary.ok, summary.message.as_str()),
            (false, "The model declined this request.")
        );

        let truncated = sse(&[
            json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"t","name":"type_text","input":{}}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"text\": \"half"}}),
            json!({"type":"message_delta","delta":{"stop_reason":"max_tokens"},"usage":{"output_tokens":9}}),
            json!({"type":"message_stop"}),
        ]);
        let r = rig("", vec![truncated]).await;
        let summary = r
            .provider
            .run("r".into(), "x".into(), CancellationToken::new())
            .await;
        assert!(!summary.ok);
        assert!(summary.message.contains("cut off"));
        assert!(r.mock.actions.lock().unwrap().is_empty());
        assert_eq!(r.api.seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_stopped_desktop_is_reported_to_the_model_which_then_ends() {
        let r = rig(
            "",
            vec![
                tool_turn(&[("toolu_1", "click", r#"{"element":"e1"}"#)]),
                text_turn("I have stopped."),
            ],
        )
        .await;
        r.mock.stop();
        let summary = r
            .provider
            .run("r".into(), "click".into(), CancellationToken::new())
            .await;
        assert_eq!(summary.message, "I have stopped.");
        let seen = r.api.seen.lock().unwrap();
        let result = &seen[1].body["messages"][2]["content"][0];
        assert_eq!(result["is_error"], true);
        assert_eq!(
            result["content"][0]["text"],
            onthefly_types::DesktopError::Stopped.to_string()
        );
    }

    #[tokio::test]
    async fn the_turn_cap_ends_a_runaway_loop() {
        let script = (0..MAX_TURNS)
            .map(|_| tool_turn(&[("t", "status", "{}")]))
            .collect();
        let r = rig("", script).await;
        let summary = r
            .provider
            .run("r".into(), "loop".into(), CancellationToken::new())
            .await;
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
    async fn missing_key_never_touches_the_network() {
        let r = rig("", vec![]).await;
        let provider = AnthropicProvider::new("  ", "", r.mock.clone(), r.sink.clone())
            .for_test(r.api.base_url.clone());
        let summary = provider
            .run("r".into(), "hi".into(), CancellationToken::new())
            .await;
        assert!(!summary.ok && summary.message.contains("No Anthropic API key"));
        assert!(r.api.seen.lock().unwrap().is_empty());
    }
}
