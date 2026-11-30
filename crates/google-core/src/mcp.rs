//! Reusable JSON-RPC 2.0 stdio MCP server framework backed by [`bitefoundry_mcp`].
//!
//! Provides 8 MiB bounded line framing ([`read_line_bounded`]), MCP protocol version negotiation
//! (`2024-11-05`, `2025-03-26`, `2025-06-18`), typed tool definitions & annotations, strict
//! [`Args`] validation, `--read-only` policies, `"confirm": true` safety gates, and UTF-8
//! char-boundary safe output truncation.

pub use bitefoundry_mcp::{
    error_response, error_response_with_data, handle_json_line, negotiate_protocol_version,
    parse_request, read_line_bounded, run_io, run_stdio, success_response, tool_catalog,
    truncate_output_chars, truncate_output_chars as truncate_compact_output,
    validate_schema_additional_properties, Args, BoundedLine, BoxFuture, JsonRpcError,
    JsonRpcRequest, JsonRpcResponse, LazyMcpHandler, McpError, McpHandler, McpResult,
    McpServerConfig, McpToolDef, ReadOnlyPolicy, ToolAnnotations, ToolCallOutput,
    ToolCallOutput as McpCallOutput, DEFAULT_MAX_OUTPUT_CHARS, INTERNAL_ERROR, INVALID_PARAMS,
    INVALID_REQUEST, LATEST_PROTOCOL_VERSION, MAX_RPC_LINE_BYTES, METHOD_NOT_FOUND, PARSE_ERROR,
    SUPPORTED_PROTOCOL_VERSIONS,
};

use crate::error::GoogleError;

/// Default MCP protocol version advertised during `initialize` when the client omits one.
pub const MCP_PROTOCOL_VERSION: &str = LATEST_PROTOCOL_VERSION;

/// Converts a [`GoogleError`] into an [`McpError`] preserving invalid-input classification.
pub fn map_google_error(err: GoogleError) -> McpError {
    match err {
        GoogleError::InvalidInput(msg) => McpError::invalid_params(msg),
        other => McpError::internal(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;

    struct DummyHandler {
        tools: Vec<McpToolDef>,
    }

    impl DummyHandler {
        fn new() -> Self {
            Self {
                tools: vec![
                    McpToolDef::read_only(
                        "get_doc",
                        "Read a Google Doc",
                        json!({ "type": "object" }),
                    ),
                    McpToolDef::write(
                        "append_doc",
                        "Append markdown to a Google Doc",
                        json!({ "type": "object" }),
                    ),
                    McpToolDef::destructive(
                        "delete_doc",
                        "Delete a Google Doc",
                        json!({
                            "type": "object",
                            "properties": { "confirm": { "type": "boolean" } }
                        }),
                    ),
                ],
            }
        }
    }

    impl McpHandler for DummyHandler {
        fn tools(&self) -> &[McpToolDef] {
            &self.tools
        }

        fn call_tool<'a>(
            &'a self,
            name: &'a str,
            _arguments: Value,
        ) -> BoxFuture<'a, McpResult<ToolCallOutput>> {
            Box::pin(async move { Ok(ToolCallOutput::text(format!("called:{name}"))) })
        }
    }

    #[tokio::test]
    async fn initialize_negotiates_version_and_tools_list_follows_json_rpc_2_0() {
        let handler = DummyHandler::new();
        let cfg = McpServerConfig::new("gdocs", "0.2.0");

        let init = handle_json_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#,
            &cfg,
            &handler,
        )
        .await
        .unwrap();
        let init_val: Value = serde_json::from_str(&init).unwrap();
        assert_eq!(init_val["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(init_val["result"]["serverInfo"]["name"], "gdocs");

        let notif = handle_json_line(
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            &cfg,
            &handler,
        )
        .await;
        assert!(notif.is_none());

        let list = handle_json_line(
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            &cfg,
            &handler,
        )
        .await
        .unwrap();
        let list_val: Value = serde_json::from_str(&list).unwrap();
        assert_eq!(list_val["result"]["tools"].as_array().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn read_only_and_confirm_guards_enforce_safety() {
        let handler = DummyHandler::new();
        let ro_cfg = McpServerConfig::new("gdocs", "0.2.0").with_read_only(true);

        let write_resp = handle_json_line(
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"append_doc","arguments":{}}}"#,
            &ro_cfg,
            &handler,
        )
        .await
        .unwrap();
        let write_val: Value = serde_json::from_str(&write_resp).unwrap();
        assert_eq!(write_val["result"]["isError"], true);
        assert!(write_val["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("--read-only"));

        let rw_cfg = McpServerConfig::new("gdocs", "0.2.0");
        let blocked = handle_json_line(
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"delete_doc","arguments":{}}}"#,
            &rw_cfg,
            &handler,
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
            &rw_cfg,
            &handler,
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

    #[tokio::test]
    async fn run_io_rejects_oversized_line_and_recovers_for_next_frame() {
        let handler = DummyHandler::new();
        let cfg = McpServerConfig::new("gdocs", "0.2.0").with_max_line_bytes(128);
        let oversized = format!("{}\n", "x".repeat(256));
        let input = format!("{oversized}{{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"ping\"}}\n");
        let mut out = Vec::new();
        run_io(cfg, handler, input.as_bytes(), &mut out)
            .await
            .unwrap();

        let text = String::from_utf8(out).unwrap();
        let responses: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(responses.len(), 2);
        assert_eq!(responses[0]["error"]["code"], INVALID_REQUEST);
        assert_eq!(responses[1]["id"], 9);
        assert_eq!(responses[1]["result"], json!({}));
    }

    #[test]
    fn truncates_multibyte_output_safely() {
        let text = "가나다라마바사아자차";
        let truncated = truncate_compact_output(text, 4);
        assert!(truncated.starts_with("가나다라"));
        assert!(truncated.contains("truncated 6 chars"));
    }
}
