//! The model-facing half of OnTheFly.
//!
//! * [`tools`]: a small tool set over [`onthefly_types::Desktop`], shared by
//!   the MCP server and the API provider.
//! * [`mcp`]: a loopback-only Streamable-HTTP MCP server hosted inside the app,
//!   so Claude Code (or any MCP client) can drive the running app.
//! * [`providers`]: the ways a run is driven: the user's own Claude Code CLI
//!   attached to our MCP server, a direct Messages API tool-use loop, or the
//!   same loop against any OpenAI-compatible Chat Completions server.
//!
//! This crate only ever touches the desktop through `Arc<dyn Desktop>`, which
//! is already wrapped in the safety layer. Nothing here re-implements or
//! bypasses safety, and nothing here runs while the app is idle: the MCP
//! server is a parked `accept`, and providers only exist for the length of a
//! run.

pub mod mcp;
pub mod providers;
pub mod tools;

#[cfg(test)]
pub(crate) mod testutil;

pub use mcp::{McpServerHandle, start_mcp_server};
pub use providers::{
    AnthropicProvider, ClaudeCodeProvider, DEFAULT_ANTHROPIC_MODEL, DEFAULT_OPENAI_BASE_URL,
    DEFAULT_OPENAI_MODEL, OpenAiProvider, Provider, RunSummary, SYSTEM_PROMPT,
    claude_mcp_add_command, find_claude,
};
pub use tools::{ToolContent, ToolOutput, ToolSpec, call_tool, tool_specs};
