//! Reusable JSON-RPC 2.0 stdio MCP server framework with `--read-only`, `confirm: true`,
//! and compact-output truncation guards.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};

use crate::error::Result;
use crate::http::BoxFuture;

/// Model Context Protocol version advertised during `initialize`.
pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

/// Default maximum character budget for compact MCP tool output.
pub const DEFAULT_MAX_OUTPUT_CHARS: usize = 32_000;

/// Definition of a single MCP tool exposed by a BiteFoundry Google CLI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpToolDef {
    /// Tool name invoked via `tools/call`.
    pub name: String,
    /// Concise tool description shown to the agent.
    pub description: String,
    /// JSON Schema (`type: "object"`) describing tool parameters.
    pub input_schema: Value,
    /// When `true`, `--read-only` blocks this tool with `isError: true`.
    pub is_write: bool,
    /// When `true`, arguments must include `"confirm": true` or execution is rejected.
    pub requires_confirm: bool,
}

/// Configuration for the shared stdio MCP server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerConfig {
    /// Server name reported in `initialize.serverInfo.name`.
    pub server_name: String,
    /// Server version reported in `initialize.serverInfo.version`.
    pub server_version: String,
    /// When `true`, all tools with `is_write == true` are blocked.
    pub read_only: bool,
    /// Maximum characters permitted in a single tool response before compact truncation.
    pub max_output_chars: usize,
}

impl McpServerConfig {
    /// Creates a new [`McpServerConfig`] with default compact output limits.
    pub fn new(
        server_name: impl Into<String>,
        server_version: impl Into<String>,
        read_only: bool,
    ) -> Self {
        Self {
            server_name: server_name.into(),
            server_version: server_version.into(),
            read_only,
            max_output_chars: DEFAULT_MAX_OUTPUT_CHARS,
        }
    }
}

/// Result returned by [`McpHandler::call_tool`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpCallOutput {
    /// Plain text or JSON string emitted inside `content[0].text`.
    pub text: String,
    /// Whether this result should be flagged with `isError: true`.
    pub is_error: bool,
}

impl McpCallOutput {
    /// Constructs a successful text output.
    pub fn ok_text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: false,
        }
    }

    /// Serializes `value` as compact JSON for a successful tool output.
    pub fn ok_json<T: Serialize>(value: &T) -> Result<Self> {
        let text = serde_json::to_string_pretty(value).map_err(|err| {
            crate::error::GoogleError::InvalidInput(format!(
                "failed to serialize MCP tool output: {err}"
            ))
        })?;
        Ok(Self::ok_text(text))
    }

    /// Constructs an MCP tool error output (`isError: true`).
    pub fn error(message: impl Into<String>) -> Self {
        Self {
            text: message.into(),
            is_error: true,
        }
    }
}

/// Product-specific MCP tool registry and dispatcher (implemented by `gdocs-core`, `gsheets-core`, etc.).
pub trait McpHandler: Send + Sync {
    /// Returns the list of registered tools.
    fn tools(&self) -> Vec<McpToolDef>;
    /// Dispatches a validated `tools/call` invocation.
    fn call_tool<'a>(
        &'a self,
        name: &'a str,
        arguments: Value,
    ) -> BoxFuture<'a, Result<McpCallOutput>>;
}

/// Truncates `text` cleanly on a UTF-8 character boundary when it exceeds `max_chars`.
pub fn truncate_compact_output(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let total_chars = text.chars().count();
    if total_chars <= max_chars {
        return text.to_string();
    }
    let kept: String = text.chars().take(max_chars).collect();
    let omitted = total_chars.saturating_sub(max_chars);
    format!("{kept}\n\n... [truncated {omitted} chars; narrow request or pass --full]")
}

/// Checks whether a destructive tool invocation satisfied the `confirm: true` guard.
pub fn check_confirm_guard(tool: &McpToolDef, arguments: &Value) -> Option<String> {
    if !tool.requires_confirm {
        return None;
    }
    let confirmed = arguments
        .get("confirm")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if confirmed {
        None
    } else {
        Some(format!(
            "Destructive tool '{}' requires explicit confirmation: pass {{\"confirm\": true}}",
            tool.name
        ))
    }
}

#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

/// Processes a single newline-delimited JSON-RPC 2.0 MCP message.
///
/// Returns `None` for notifications (no response should be written) and `Some(json_line)` for
/// requests that require a response.
pub async fn handle_json_line<H: McpHandler>(
    line: &str,
    config: &McpServerConfig,
    handler: &H,
) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }

    let req: JsonRpcRequest = match serde_json::from_str(trimmed) {
        Ok(r) => r,
        Err(err) => {
            return Some(json_rpc_error(
                Value::Null,
                -32700,
                &format!("Parse error: {err}"),
            ));
        }
    };

    // Notifications (no `id` or `notifications/*`) receive no JSON-RPC response.
    let id = req.id?;
    if req.method.starts_with("notifications/") {
        return None;
    }

    let response = match req.method.as_str() {
        "initialize" => json_rpc_result(
            id,
            json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {
                    "tools": { "listChanged": false }
                },
                "serverInfo": {
                    "name": config.server_name,
                    "version": config.server_version
                }
            }),
        ),
        "ping" => json_rpc_result(id, json!({})),
        "tools/list" => {
            let tools: Vec<Value> = handler
                .tools()
                .into_iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "inputSchema": t.input_schema,
                        "annotations": {
                            "readOnlyHint": !t.is_write,
                            "destructiveHint": t.requires_confirm
                        }
                    })
                })
                .collect();
            json_rpc_result(id, json!({ "tools": tools }))
        }
        "tools/call" => handle_tool_call(id, req.params, config, handler).await,
        other => json_rpc_error(id, -32601, &format!("Method not found: {other}")),
    };

    Some(response)
}

async fn handle_tool_call<H: McpHandler>(
    id: Value,
    params: Value,
    config: &McpServerConfig,
    handler: &H,
) -> String {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return json_rpc_error(id, -32602, "tools/call requires string parameter 'name'");
    };
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let tools = handler.tools();
    let Some(tool_def) = tools.iter().find(|t| t.name == name) else {
        return json_rpc_error(id, -32602, &format!("Unknown tool: {name}"));
    };

    if config.read_only && tool_def.is_write {
        return mcp_tool_result(
            id,
            &format!(
                "Write tool '{}' is blocked because the MCP server is running in --read-only mode",
                tool_def.name
            ),
            true,
            config.max_output_chars,
        );
    }

    if let Some(reason) = check_confirm_guard(tool_def, &arguments) {
        return mcp_tool_result(id, &reason, true, config.max_output_chars);
    }

    match handler.call_tool(name, arguments).await {
        Ok(output) => mcp_tool_result(id, &output.text, output.is_error, config.max_output_chars),
        Err(err) => mcp_tool_result(id, &err.to_string(), true, config.max_output_chars),
    }
}

fn mcp_tool_result(id: Value, text: &str, is_error: bool, max_chars: usize) -> String {
    let truncated = truncate_compact_output(text, max_chars);
    json_rpc_result(
        id,
        json!({
            "content": [{ "type": "text", "text": truncated }],
            "isError": is_error
        }),
    )
}

fn json_rpc_result(id: Value, result: Value) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
    .to_string()
}

fn json_rpc_error(id: Value, code: i64, message: &str) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
    .to_string()
}

/// Runs the MCP server over arbitrary async line-delimited reader/writer streams.
pub async fn run_io<H, R, W>(
    config: McpServerConfig,
    handler: H,
    reader: R,
    mut writer: W,
) -> Result<()>
where
    H: McpHandler,
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut lines = reader.lines();
    while let Some(line) = lines.next_line().await? {
        if let Some(resp) = handle_json_line(&line, &config, &handler).await {
            writer.write_all(resp.as_bytes()).await?;
            writer.write_all(b"\n").await?;
            writer.flush().await?;
        }
    }
    Ok(())
}

/// Runs the MCP server on standard input / standard output (`tokio::io::stdin` / `stdout`).
pub async fn run_stdio<H: McpHandler>(config: McpServerConfig, handler: H) -> Result<()> {
    let reader = BufReader::new(tokio::io::stdin());
    let writer = tokio::io::stdout();
    run_io(config, handler, reader, writer).await
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DummyHandler;

    impl McpHandler for DummyHandler {
        fn tools(&self) -> Vec<McpToolDef> {
            vec![
                McpToolDef {
                    name: "get_doc".to_string(),
                    description: "Read a Google Doc".to_string(),
                    input_schema: json!({ "type": "object" }),
                    is_write: false,
                    requires_confirm: false,
                },
                McpToolDef {
                    name: "append_doc".to_string(),
                    description: "Append markdown to a Google Doc".to_string(),
                    input_schema: json!({ "type": "object" }),
                    is_write: true,
                    requires_confirm: false,
                },
                McpToolDef {
                    name: "delete_doc".to_string(),
                    description: "Delete a Google Doc".to_string(),
                    input_schema: json!({
                        "type": "object",
                        "properties": { "confirm": { "type": "boolean" } }
                    }),
                    is_write: true,
                    requires_confirm: true,
                },
            ]
        }

        fn call_tool<'a>(
            &'a self,
            name: &'a str,
            _arguments: Value,
        ) -> BoxFuture<'a, Result<McpCallOutput>> {
            Box::pin(async move { Ok(McpCallOutput::ok_text(format!("called:{name}"))) })
        }
    }

    #[tokio::test]
    async fn initialize_and_tools_list_follow_json_rpc_2_0() {
        let cfg = McpServerConfig::new("gdocs", "0.1.0", false);
        let init = handle_json_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            &cfg,
            &DummyHandler,
        )
        .await
        .unwrap();
        let init_val: Value = serde_json::from_str(&init).unwrap();
        assert_eq!(init_val["result"]["protocolVersion"], MCP_PROTOCOL_VERSION);
        assert_eq!(init_val["result"]["serverInfo"]["name"], "gdocs");

        // Notification produces no output
        let notif = handle_json_line(
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            &cfg,
            &DummyHandler,
        )
        .await;
        assert!(notif.is_none());

        let list = handle_json_line(
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            &cfg,
            &DummyHandler,
        )
        .await
        .unwrap();
        let list_val: Value = serde_json::from_str(&list).unwrap();
        assert_eq!(list_val["result"]["tools"].as_array().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn read_only_blocks_write_tools_with_is_error_true() {
        let cfg = McpServerConfig::new("gdocs", "0.1.0", true);

        let read_resp = handle_json_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_doc","arguments":{}}}"#,
            &cfg,
            &DummyHandler,
        )
        .await
        .unwrap();
        let read_val: Value = serde_json::from_str(&read_resp).unwrap();
        assert_eq!(read_val["result"]["isError"], false);
        assert_eq!(read_val["result"]["content"][0]["text"], "called:get_doc");

        let write_resp = handle_json_line(
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"append_doc","arguments":{}}}"#,
            &cfg,
            &DummyHandler,
        )
        .await
        .unwrap();
        let write_val: Value = serde_json::from_str(&write_resp).unwrap();
        assert_eq!(write_val["result"]["isError"], true);
        assert!(write_val["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("--read-only"));
    }

    #[tokio::test]
    async fn confirm_guard_requires_explicit_true_for_destructive_tools() {
        let cfg = McpServerConfig::new("gdocs", "0.1.0", false);

        let blocked = handle_json_line(
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"delete_doc","arguments":{}}}"#,
            &cfg,
            &DummyHandler,
        )
        .await
        .unwrap();
        let blocked_val: Value = serde_json::from_str(&blocked).unwrap();
        assert_eq!(blocked_val["result"]["isError"], true);
        assert!(blocked_val["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("confirm"));

        let allowed = handle_json_line(
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"delete_doc","arguments":{"confirm":true}}}"#,
            &cfg,
            &DummyHandler,
        )
        .await
        .unwrap();
        let allowed_val: Value = serde_json::from_str(&allowed).unwrap();
        assert_eq!(allowed_val["result"]["isError"], false);
        assert_eq!(
            allowed_val["result"]["content"][0]["text"],
            "called:delete_doc"
        );
    }

    #[test]
    fn truncates_multibyte_output_safely() {
        let text = "가나다라마바사아자차";
        let truncated = truncate_compact_output(text, 4);
        assert!(truncated.starts_with("가나다라"));
        assert!(truncated.contains("truncated 6 chars"));
    }
}
