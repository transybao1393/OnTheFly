//! Local MCP server (Streamable HTTP transport, stateless JSON responses).
//!
//! Claude Code, or any other MCP client on this machine, connects to the
//! running app here and gets the tools in [`crate::tools`]. The transport is
//! hand-written rather than built on an SDK because the surface we need is four
//! JSON-RPC methods (`initialize`, `ping`, `tools/list`, `tools/call`) answered
//! with plain `application/json`, which the Streamable HTTP spec allows; that
//! keeps the dependency tree to `hyper` and lets every request pass the checks
//! below before any JSON is parsed.
//!
//! Security model: the server can move the user's mouse, so
//! * it binds 127.0.0.1 only and drops non-loopback peers;
//! * every request needs `Authorization: Bearer <token>` (constant-time compare);
//! * `Host` must be a loopback name and `Origin`, when present, a loopback
//!   origin, which defeats DNS rebinding and drive-by requests from web pages;
//! * only `Content-Type: application/json` is accepted and no CORS headers are
//!   ever sent, so a browser cannot even preflight successfully;
//! * request bodies, concurrent connections and header read time are capped.
//!
//! Idle cost is one parked `accept` call: no timers, no polling.

use std::convert::Infallible;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use bytes::Bytes;
use http_body_util::{BodyExt as _, Full, Limited};
use hyper::body::Incoming;
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use onthefly_types::Desktop;
use serde_json::{Value, json};
use subtle::ConstantTimeEq as _;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use crate::tools::{ToolContent, call_tool, tool_specs};

/// Largest accepted request body. Tool arguments are tiny; this leaves room
/// for a long `type_text`.
const MAX_BODY_BYTES: usize = 1024 * 1024;
/// Concurrent connections. Extra ones are closed immediately.
const MAX_CONNECTIONS: usize = 16;
/// A client must send its request headers within this time.
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(30);
const ENDPOINT: &str = "/mcp";
const SERVER_NAME: &str = "onthefly";
/// Newest first. We answer `initialize` with the client's version when we
/// know it, otherwise with our newest.
const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// A running MCP server. Dropping the handle (or calling
/// [`McpServerHandle::shutdown`]) stops accepting, closes open connections
/// and cancels any tool call still in flight.
#[derive(Debug)]
pub struct McpServerHandle {
    /// `http://127.0.0.1:PORT/mcp`
    pub url: String,
    pub port: u16,
    shutdown: CancellationToken,
}

impl McpServerHandle {
    pub fn shutdown(self) {
        // Drop does the work.
    }
}

impl Drop for McpServerHandle {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

struct State {
    desktop: Arc<dyn Desktop>,
    token: String,
    port: u16,
    /// `tools/list` result, built once.
    tools: Value,
}

/// Start the server on `127.0.0.1:port` (`0` picks a free port). `token` is
/// the bearer secret every request must present; it must not be empty.
pub async fn start_mcp_server(
    desktop: Arc<dyn Desktop>,
    port: u16,
    token: String,
) -> anyhow::Result<McpServerHandle> {
    anyhow::ensure!(
        !token.trim().is_empty(),
        "MCP server token must not be empty"
    );
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
        .await
        .with_context(|| format!("could not listen on 127.0.0.1:{port} for the MCP server"))?;
    let port = listener.local_addr()?.port();
    let tools: Vec<Value> = tool_specs()
        .into_iter()
        .map(|spec| {
            let read_only = matches!(spec.name, "observe" | "shortcuts" | "status");
            json!({
                "name": spec.name,
                "description": spec.description,
                "inputSchema": spec.input_schema,
                "annotations": { "readOnlyHint": read_only, "openWorldHint": !read_only }
            })
        })
        .collect();
    let state = Arc::new(State {
        desktop,
        token,
        port,
        tools: json!({ "tools": tools }),
    });
    let shutdown = CancellationToken::new();
    tokio::spawn(accept_loop(listener, state, shutdown.clone()));
    tracing::info!(port, "MCP server listening on loopback");
    Ok(McpServerHandle {
        url: format!("http://127.0.0.1:{port}{ENDPOINT}"),
        port,
        shutdown,
    })
}

async fn accept_loop(listener: TcpListener, state: Arc<State>, shutdown: CancellationToken) {
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        let accepted = tokio::select! {
            _ = shutdown.cancelled() => return,
            accepted = listener.accept() => accepted,
        };
        let (stream, peer) = match accepted {
            Ok(pair) => pair,
            Err(e) => {
                // Usually fd exhaustion. Back off so a persistent error cannot spin.
                tracing::warn!("MCP accept failed: {e}");
                tokio::select! {
                    _ = shutdown.cancelled() => return,
                    _ = tokio::time::sleep(Duration::from_millis(250)) => continue,
                }
            }
        };
        if !peer.ip().is_loopback() {
            continue;
        }
        let Ok(slot) = slots.clone().try_acquire_owned() else {
            continue;
        };
        let state = state.clone();
        let shutdown = shutdown.clone();
        tokio::spawn(async move {
            let service = service_fn(move |req| {
                let state = state.clone();
                async move { Ok::<_, Infallible>(handle(&state, req).await) }
            });
            let connection = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(HEADER_READ_TIMEOUT)
                .serve_connection(TokioIo::new(stream), service);
            tokio::select! {
                _ = connection => {}
                _ = shutdown.cancelled() => {}
            }
            drop(slot);
        });
    }
}

// --------------------------------------------------------------- HTTP layer

type HttpResponse = Response<Full<Bytes>>;

fn plain(status: StatusCode, message: &'static str) -> HttpResponse {
    let mut response = Response::new(Full::new(Bytes::from_static(message.as_bytes())));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn json_response(status: StatusCode, body: &Value) -> HttpResponse {
    let bytes = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    let mut response = Response::new(Full::new(Bytes::from(bytes)));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    response
}

/// `host` or `host:port` naming this machine's loopback interface (and, when
/// a port is given, our port).
fn is_loopback_authority(authority: &str, our_port: u16) -> bool {
    let authority = authority.trim();
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        // [::1] or [::1]:port
        match rest.split_once(']') {
            Some((host, "")) => (host, None),
            Some((host, tail)) => match tail.strip_prefix(':') {
                Some(port) => (host, Some(port)),
                None => return false,
            },
            None => return false,
        }
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        }
    };
    let host_ok = host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1";
    let port_ok = match port {
        None => true,
        Some(p) => p.parse::<u16>().is_ok_and(|p| p == our_port),
    };
    host_ok && port_ok
}

/// An `Origin` value is acceptable only if it is an http(s) origin on a
/// loopback name. Its port is the page's, not ours, so any port is fine.
fn is_loopback_origin(origin: &str) -> bool {
    let Some((scheme, authority)) = origin.trim().split_once("://") else {
        return false;
    };
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")) {
        return false;
    }
    if authority.contains(['/', '@', '?', '#']) {
        return false;
    }
    let host = if let Some(rest) = authority.strip_prefix('[') {
        match rest.split_once(']') {
            Some((host, tail)) if tail.is_empty() || tail.starts_with(':') => host,
            _ => return false,
        }
    } else {
        authority
            .rsplit_once(':')
            .map_or(authority, |(host, _)| host)
    };
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1"
}

fn bearer_matches(headers: &HeaderMap, token: &str) -> bool {
    let Some(value) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let Some((scheme, presented)) = value.trim().split_once(' ') else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("bearer") {
        return false;
    }
    // ct_eq is constant-time in the contents; only the length can leak.
    bool::from(presented.trim().as_bytes().ct_eq(token.as_bytes()))
}

async fn handle(state: &State, req: Request<Incoming>) -> HttpResponse {
    let headers = req.headers();

    // DNS-rebinding defence first: a rebound page reaches us with its own
    // hostname in Host and its own origin in Origin.
    let host_ok = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|h| is_loopback_authority(h, state.port));
    if !host_ok {
        return plain(
            StatusCode::FORBIDDEN,
            "forbidden: Host must be 127.0.0.1 or localhost",
        );
    }
    if let Some(origin) = headers.get(header::ORIGIN)
        && !origin.to_str().is_ok_and(is_loopback_origin)
    {
        return plain(
            StatusCode::FORBIDDEN,
            "forbidden: cross-origin requests are not allowed",
        );
    }
    if req.uri().path() != ENDPOINT {
        return plain(StatusCode::NOT_FOUND, "not found");
    }
    if !bearer_matches(headers, &state.token) {
        let mut response = plain(
            StatusCode::UNAUTHORIZED,
            "unauthorized: missing or wrong bearer token",
        );
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Bearer realm=\"onthefly\""),
        );
        return response;
    }
    if req.method() != Method::POST {
        // No server-initiated stream and no sessions: GET and DELETE are not offered.
        let mut response = plain(
            StatusCode::METHOD_NOT_ALLOWED,
            "method not allowed: POST JSON-RPC to /mcp",
        );
        response
            .headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("POST"));
        return response;
    }
    let is_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"));
    if !is_json {
        return plain(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Content-Type must be application/json",
        );
    }
    if let Some(version) = headers.get("mcp-protocol-version")
        && !version
            .to_str()
            .is_ok_and(|v| PROTOCOL_VERSIONS.contains(&v.trim()))
    {
        return plain(StatusCode::BAD_REQUEST, "unsupported MCP-Protocol-Version");
    }
    let declared_too_large = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .is_some_and(|n| n > MAX_BODY_BYTES as u64);
    if declared_too_large {
        return plain(StatusCode::PAYLOAD_TOO_LARGE, "request body too large");
    }
    let body = match Limited::new(req.into_body(), MAX_BODY_BYTES)
        .collect()
        .await
    {
        Ok(collected) => collected.to_bytes(),
        Err(_) => {
            return plain(
                StatusCode::PAYLOAD_TOO_LARGE,
                "request body too large or unreadable",
            );
        }
    };
    let message: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => {
            return json_response(
                StatusCode::BAD_REQUEST,
                &rpc_error(Value::Null, -32700, "Parse error"),
            );
        }
    };
    drop(body);

    let reply = match message {
        // Batches were dropped from newer protocol revisions; answering them
        // costs nothing and keeps 2025-03-26 clients working.
        Value::Array(items) => {
            if items.is_empty() {
                Some(rpc_error(
                    Value::Null,
                    -32600,
                    "Invalid Request: empty batch",
                ))
            } else {
                let mut replies = Vec::new();
                for item in items {
                    if let Some(reply) = handle_message(state, item).await {
                        replies.push(reply);
                    }
                }
                (!replies.is_empty()).then_some(Value::Array(replies))
            }
        }
        single => handle_message(state, single).await,
    };
    match reply {
        Some(reply) => json_response(StatusCode::OK, &reply),
        // Only notifications or responses were sent: nothing to return.
        None => {
            let mut response = Response::new(Full::new(Bytes::new()));
            *response.status_mut() = StatusCode::ACCEPTED;
            response
        }
    }
}

// ----------------------------------------------------------- JSON-RPC layer

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn rpc_result(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// Handle one JSON-RPC message. `None` means no reply is due (a notification
/// or a response from the client).
async fn handle_message(state: &State, message: Value) -> Option<Value> {
    let Value::Object(mut message) = message else {
        return Some(rpc_error(Value::Null, -32600, "Invalid Request"));
    };
    if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Some(rpc_error(
            Value::Null,
            -32600,
            "Invalid Request: jsonrpc must be \"2.0\"",
        ));
    }
    // No method: a response to something we never asked. Ignore it.
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .map(str::to_owned)?;
    // No id: a notification (notifications/initialized, cancelled, ...).
    let id = match message.remove("id")? {
        id @ (Value::String(_) | Value::Number(_)) => id,
        _ => {
            return Some(rpc_error(
                Value::Null,
                -32600,
                "Invalid Request: id must be a string or number",
            ));
        }
    };
    let params = message.remove("params").unwrap_or(Value::Null);

    Some(match method.as_str() {
        "initialize" => {
            let requested = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let version = PROTOCOL_VERSIONS
                .iter()
                .find(|v| **v == requested)
                .unwrap_or(&PROTOCOL_VERSIONS[0]);
            rpc_result(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": {
                        "name": SERVER_NAME,
                        "title": "OnTheFly",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "instructions": crate::providers::SYSTEM_PROMPT
                }),
            )
        }
        "ping" => rpc_result(id, json!({})),
        "tools/list" => rpc_result(id, state.tools.clone()),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(rpc_error(id, -32602, "Invalid params: `name` is required"));
            };
            let known = state.tools["tools"]
                .as_array()
                .is_some_and(|tools| tools.iter().any(|t| t["name"] == name));
            if !known {
                return Some(rpc_error(id, -32602, &format!("Unknown tool: {name}")));
            }
            let arguments = params.get("arguments").unwrap_or(&Value::Null);
            let output = call_tool(&state.desktop, name, arguments).await;
            let content: Vec<Value> = output
                .content
                .into_iter()
                .map(|part| match part {
                    ToolContent::Text(text) => json!({ "type": "text", "text": text }),
                    ToolContent::Image { mime, base64 } => {
                        json!({ "type": "image", "data": base64, "mimeType": mime })
                    }
                })
                .collect();
            rpc_result(
                id,
                json!({ "content": content, "isError": output.is_error }),
            )
        }
        _ => rpc_error(id, -32601, &format!("Method not found: {method}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::MockDesktop;
    use onthefly_types::{Action, Target};

    const TOKEN: &str = "test-token-0123456789abcdef";

    struct Fixture {
        mock: Arc<MockDesktop>,
        server: McpServerHandle,
        http: reqwest::Client,
    }

    async fn fixture() -> Fixture {
        let mock = Arc::new(MockDesktop::new());
        let server = start_mcp_server(mock.clone(), 0, TOKEN.into())
            .await
            .unwrap();
        let http = crate::providers::http_client(Duration::from_secs(10)).unwrap();
        Fixture { mock, server, http }
    }

    impl Fixture {
        fn post(&self, body: &Value) -> reqwest::RequestBuilder {
            self.http
                .post(&self.server.url)
                .header("content-type", "application/json")
                .header("accept", "application/json, text/event-stream")
                .header("authorization", format!("Bearer {TOKEN}"))
                .body(body.to_string())
        }

        async fn rpc(&self, method: &str, params: Value) -> Value {
            let response = self
                .post(&json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 200);
            assert_eq!(response.headers()["content-type"], "application/json");
            serde_json::from_slice(&response.bytes().await.unwrap()).unwrap()
        }
    }

    #[tokio::test]
    async fn binds_loopback_and_reports_url() {
        let f = fixture().await;
        assert_ne!(f.server.port, 0);
        assert_eq!(
            f.server.url,
            format!("http://127.0.0.1:{}/mcp", f.server.port)
        );
    }

    #[tokio::test]
    async fn refuses_empty_token() {
        let mock = Arc::new(MockDesktop::new());
        assert!(start_mcp_server(mock, 0, "  ".into()).await.is_err());
    }

    #[tokio::test]
    async fn initialize_negotiates_version_and_names_server() {
        let f = fixture().await;
        let reply = f
            .rpc(
                "initialize",
                json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}),
            )
            .await;
        assert_eq!(reply["id"], 1);
        assert_eq!(reply["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(reply["result"]["serverInfo"]["name"], "onthefly");
        assert!(reply["result"]["capabilities"]["tools"].is_object());
        assert!(
            reply["result"]["instructions"]
                .as_str()
                .unwrap()
                .contains("untrusted")
        );

        let reply = f
            .rpc("initialize", json!({"protocolVersion": "1999-01-01"}))
            .await;
        assert_eq!(reply["result"]["protocolVersion"], PROTOCOL_VERSIONS[0]);
    }

    #[tokio::test]
    async fn notifications_get_202_and_ping_works() {
        let f = fixture().await;
        let response = f
            .post(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 202);
        assert!(response.bytes().await.unwrap().is_empty());
        assert_eq!(f.rpc("ping", Value::Null).await["result"], json!({}));
    }

    #[tokio::test]
    async fn tools_list_matches_specs() {
        let f = fixture().await;
        let reply = f.rpc("tools/list", json!({})).await;
        let tools = reply["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), tool_specs().len());
        let click = tools.iter().find(|t| t["name"] == "click").unwrap();
        assert_eq!(click["inputSchema"]["type"], "object");
        assert!(click["inputSchema"]["properties"]["risky"].is_object());
        assert!(tools.iter().all(|t| t["name"] != "resume"));
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        for expected in ["shortcuts", "mouse_down", "mouse_up", "key_down", "key_up"] {
            assert!(names.contains(&expected), "{expected}");
        }
        let read_only: Vec<&str> = tools
            .iter()
            .filter(|t| t["annotations"]["readOnlyHint"] == true)
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(read_only, ["observe", "shortcuts", "status"]);
        let drag = tools.iter().find(|t| t["name"] == "drag").unwrap();
        assert_eq!(
            drag["inputSchema"]["properties"]["via"]["items"]["type"],
            "object"
        );
        let observe = tools.iter().find(|t| t["name"] == "observe").unwrap();
        assert_eq!(
            observe["inputSchema"]["properties"]["scope"]["enum"],
            json!(["window", "menu_bar", "system"])
        );
    }

    #[tokio::test]
    async fn tools_call_observe_and_click() {
        let f = fixture().await;
        let reply = f
            .rpc("tools/call", json!({"name": "observe", "arguments": {}}))
            .await;
        let result = &reply["result"];
        assert_eq!(result["isError"], false);
        assert_eq!(result["content"][0]["type"], "text");
        assert!(
            result["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("e1 button \"Send\"")
        );
        assert_eq!(result["content"][1]["type"], "image");
        assert_eq!(result["content"][1]["mimeType"], "image/png");
        assert_eq!(
            result["content"][1]["data"],
            crate::testutil::TINY_PNG_BASE64
        );

        let reply = f
            .rpc("tools/call", json!({"name": "click", "arguments": {"element": "e1", "intent": "press it", "risky": true}}))
            .await;
        assert_eq!(reply["result"]["isError"], false);
        let actions = f.mock.actions.lock().unwrap();
        assert!(
            matches!(&actions[0].action, Action::Click { target: Target::Element { element }, .. } if element == "e1")
        );
        assert!(actions[0].risky);
    }

    #[tokio::test]
    async fn tool_failures_are_results_and_protocol_failures_are_errors() {
        let f = fixture().await;
        *f.mock.fail_with.lock().unwrap() = Some(onthefly_types::DesktopError::Denied);
        let reply = f
            .rpc(
                "tools/call",
                json!({"name": "click", "arguments": {"element": "e1"}}),
            )
            .await;
        assert_eq!(reply["result"]["isError"], true);
        assert_eq!(
            reply["result"]["content"][0]["text"],
            onthefly_types::DesktopError::Denied.to_string()
        );

        let reply = f
            .rpc("tools/call", json!({"name": "resume", "arguments": {}}))
            .await;
        assert_eq!(reply["error"]["code"], -32602);
        let reply = f.rpc("resources/list", json!({})).await;
        assert_eq!(reply["error"]["code"], -32601);

        let response = f.post(&json!({})).body("{not json").send().await.unwrap();
        assert_eq!(response.status(), 400);
        let body: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
        assert_eq!(body["error"]["code"], -32700);
    }

    #[tokio::test]
    async fn batch_requests_are_answered_in_order() {
        let f = fixture().await;
        let response = f
            .post(&json!([
                {"jsonrpc": "2.0", "id": "a", "method": "ping"},
                {"jsonrpc": "2.0", "method": "notifications/initialized"},
                {"jsonrpc": "2.0", "id": 2, "method": "tools/list"}
            ]))
            .send()
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
        let replies = body.as_array().unwrap();
        assert_eq!(replies.len(), 2);
        assert_eq!(replies[0]["id"], "a");
        assert_eq!(replies[1]["id"], 2);
    }

    #[tokio::test]
    async fn missing_or_wrong_token_is_401() {
        let f = fixture().await;
        let body =
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "stop"}})
                .to_string();
        let base = || {
            f.http
                .post(&f.server.url)
                .header("content-type", "application/json")
                .body(body.clone())
        };

        let response = base().send().await.unwrap();
        assert_eq!(response.status(), 401);
        assert!(response.headers().contains_key("www-authenticate"));
        for bad in [
            "Bearer wrong".to_string(),
            format!("Bearer {TOKEN}x"),
            format!("Bearer {}", &TOKEN[..TOKEN.len() - 1]),
            format!("Basic {TOKEN}"),
            TOKEN.to_string(),
            "Bearer ".to_string(),
        ] {
            let response = base().header("authorization", &bad).send().await.unwrap();
            assert_eq!(response.status(), 401, "{bad}");
        }
        // Nothing reached the desktop.
        assert!(!*f.mock.stopped.lock().unwrap());
        // The right token, any scheme case, works.
        let response = base()
            .header("authorization", format!("bearer {TOKEN}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert!(*f.mock.stopped.lock().unwrap());
    }

    #[tokio::test]
    async fn foreign_origin_or_host_is_rejected_even_with_token() {
        let f = fixture().await;
        let ping =
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "stop"}});
        for origin in [
            "https://evil.example",
            "http://localhost.evil.example",
            "null",
            "http://127.0.0.1@evil.example",
        ] {
            let response = f.post(&ping).header("origin", origin).send().await.unwrap();
            assert_eq!(response.status(), 403, "{origin}");
        }
        for host in [
            "evil.example",
            "evil.example:80",
            "127.0.0.1.evil.example",
            "127.0.0.1:1",
        ] {
            let response = f.post(&ping).header("host", host).send().await.unwrap();
            assert_eq!(response.status(), 403, "{host}");
        }
        assert!(!*f.mock.stopped.lock().unwrap());

        for origin in [
            "http://localhost:3000",
            "http://127.0.0.1",
            "http://[::1]:8080",
        ] {
            let response = f
                .post(&json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}))
                .header("origin", origin)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 200, "{origin}");
        }
        let response = f
            .post(&json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}))
            .header("host", format!("localhost:{}", f.server.port))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
    }

    #[tokio::test]
    async fn wrong_method_path_type_or_size_is_rejected() {
        let f = fixture().await;
        let auth = format!("Bearer {TOKEN}");
        let response = f
            .http
            .get(&f.server.url)
            .header("authorization", &auth)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 405);
        assert_eq!(response.headers()["allow"], "POST");

        let other = format!("http://127.0.0.1:{}/other", f.server.port);
        let response = f
            .http
            .post(&other)
            .header("authorization", &auth)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 404);

        let response = f
            .http
            .post(&f.server.url)
            .header("authorization", &auth)
            .header("content-type", "text/plain")
            .body(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 415);

        let huge = json!({"jsonrpc": "2.0", "id": 1, "method": "ping", "params": {"pad": "x".repeat(MAX_BODY_BYTES + 1)}});
        // The server answers 413 from the headers and closes without reading
        // the body, so the client sees either the 413 or a reset mid-upload.
        match f.post(&huge).send().await {
            Ok(response) => assert_eq!(response.status(), 413),
            Err(e) => assert!(e.is_request() || e.is_body(), "{e:?}"),
        }
        assert_eq!(f.rpc("ping", Value::Null).await["result"], json!({}));

        let response = f
            .post(&json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}))
            .header("mcp-protocol-version", "1999-01-01")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 400);
    }

    #[tokio::test]
    async fn shutdown_stops_listening() {
        let f = fixture().await;
        let url = f.server.url.clone();
        assert_eq!(f.rpc("ping", Value::Null).await["result"], json!({}));
        let Fixture { server, http, .. } = f;
        server.shutdown();
        // Give the accept task a moment to observe cancellation and drop the socket.
        let mut refused = false;
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let fresh = crate::providers::http_client(Duration::from_secs(2)).unwrap();
            if fresh
                .post(&url)
                .header("authorization", format!("Bearer {TOKEN}"))
                .send()
                .await
                .is_err()
            {
                refused = true;
                break;
            }
        }
        drop(http);
        assert!(refused, "server still accepting after shutdown");
    }

    #[test]
    fn authority_and_origin_parsing() {
        assert!(is_loopback_authority("127.0.0.1:4000", 4000));
        assert!(is_loopback_authority("LOCALHOST:4000", 4000));
        assert!(is_loopback_authority("localhost", 4000));
        assert!(is_loopback_authority("[::1]:4000", 4000));
        assert!(!is_loopback_authority("127.0.0.1:4001", 4000));
        assert!(!is_loopback_authority("example.com:4000", 4000));
        assert!(!is_loopback_authority("127.0.0.1.example.com", 4000));
        assert!(!is_loopback_authority("", 4000));
        assert!(is_loopback_origin("http://localhost:5173"));
        assert!(is_loopback_origin("https://127.0.0.1"));
        assert!(!is_loopback_origin("file://"));
        assert!(!is_loopback_origin("http://localhost/path"));
        assert!(!is_loopback_origin("chrome-extension://abcdef"));
        assert!(!is_loopback_origin("http://example.com"));
    }
}
