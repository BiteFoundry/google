//! Model Context Protocol (MCP) tool registry and handler exposing all 10 `gdocs` tools
//! (6 read tools + 4 UTF-16 safe write tools) over [`google_core::mcp::McpHandler`].

use std::sync::Arc;

use google_core::mcp::{McpCallOutput, McpHandler, McpToolDef};
use google_core::{BoxFuture, GoogleError, Result};
use serde_json::{json, Value};

use crate::parser::{ParseOptions, DEFAULT_COMPACT_CHARS};
use crate::sync::GdocsService;

/// MCP tool handler for `@bitefoundry/gdocs` exposing all 10 read/write Google Docs tools.
#[derive(Clone)]
pub struct GdocsMcpHandler {
    service: Arc<GdocsService>,
}

impl GdocsMcpHandler {
    /// Creates a new [`GdocsMcpHandler`] backed by `service`.
    pub fn new(service: Arc<GdocsService>) -> Self {
        Self { service }
    }
}

impl McpHandler for GdocsMcpHandler {
    fn tools(&self) -> Vec<McpToolDef> {
        vec![
            // --- Read tools (6) ---
            McpToolDef {
                name: "get_doc".to_string(),
                description: "Read a Google Doc as Markdown with tabs, sections, and links (compact mode defaults to 8,000 chars)."
                    .to_string(),
                input_schema: json!({
                    "type": "object",
                    "required": ["doc"],
                    "properties": {
                        "doc": { "type": "string", "description": "Google Docs URL or raw document ID" },
                        "tab": { "type": "string", "description": "Optional tabId or tab title" },
                        "section": { "type": "string", "description": "Optional exact heading title to isolate" },
                        "compact": { "type": "boolean", "default": true, "description": "Truncate long docs to 8,000 chars (default true)" },
                        "full": { "type": "boolean", "default": false, "description": "Disable compact truncation" },
                        "max_chars": { "type": "integer", "minimum": 200, "description": "Optional custom compact character budget" }
                    }
                }),
                is_write: false,
                requires_confirm: false,
            },
            McpToolDef {
                name: "list_doc_sections".to_string(),
                description: "List heading outline (H1-H6) with exact UTF-16 offsets for a Google Doc tab."
                    .to_string(),
                input_schema: json!({
                    "type": "object",
                    "required": ["doc"],
                    "properties": {
                        "doc": { "type": "string", "description": "Google Docs URL or raw document ID" },
                        "tab": { "type": "string", "description": "Optional tabId or tab title" }
                    }
                }),
                is_write: false,
                requires_confirm: false,
            },
            McpToolDef {
                name: "list_docs".to_string(),
                description: "List recent Google Docs from Drive with optional folder, sharedWithMe, or query filter."
                    .to_string(),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "folder_id": { "type": "string", "description": "Optional Drive folder ID" },
                        "shared_with_me": { "type": "boolean", "default": false },
                        "query": { "type": "string", "description": "Optional name/fullText filter" },
                        "limit": { "type": "integer", "default": 20, "minimum": 1, "maximum": 100 }
                    }
                }),
                is_write: false,
                requires_confirm: false,
            },
            McpToolDef {
                name: "search_docs".to_string(),
                description: "Search cached Google Docs locally via FTS5 + Korean/CJK LIKE fallback, or remotely via Drive."
                    .to_string(),
                input_schema: json!({
                    "type": "object",
                    "required": ["query"],
                    "properties": {
                        "query": { "type": "string", "description": "Search query (supports 1-2 char Korean/CJK)" },
                        "remote": { "type": "boolean", "default": false, "description": "Search Drive remotely instead of local SQLite cache" },
                        "limit": { "type": "integer", "default": 20, "minimum": 1, "maximum": 100 }
                    }
                }),
                is_write: false,
                requires_confirm: false,
            },
            McpToolDef {
                name: "list_doc_comments".to_string(),
                description: "List comment threads (quotes, authors, replies) on a Google Doc."
                    .to_string(),
                input_schema: json!({
                    "type": "object",
                    "required": ["doc"],
                    "properties": {
                        "doc": { "type": "string", "description": "Google Docs URL or raw document ID" },
                        "unresolved_only": { "type": "boolean", "default": false }
                    }
                }),
                is_write: false,
                requires_confirm: false,
            },
            McpToolDef {
                name: "gdocs_status".to_string(),
                description: "Return active account, scopes, readonly state, and local SQLite cache counts."
                    .to_string(),
                input_schema: json!({
                    "type": "object",
                    "properties": {}
                }),
                is_write: false,
                requires_confirm: false,
            },
            // --- Write tools (4) ---
            McpToolDef {
                name: "create_doc".to_string(),
                description: "Create a new Google Doc, optionally writing initial Markdown and placing it into a Drive folder."
                    .to_string(),
                input_schema: json!({
                    "type": "object",
                    "required": ["title"],
                    "properties": {
                        "title": { "type": "string", "description": "Document title" },
                        "parent_id": { "type": "string", "description": "Optional destination Drive folder ID" },
                        "markdown": { "type": "string", "description": "Optional initial Markdown content" }
                    }
                }),
                is_write: true,
                requires_confirm: false,
            },
            McpToolDef {
                name: "append_doc_markdown".to_string(),
                description: "Safely append Markdown to the end of a Google Doc tab with UTF-16 indexing, optimistic revision lock, and optional dry_run diff."
                    .to_string(),
                input_schema: json!({
                    "type": "object",
                    "required": ["doc", "markdown"],
                    "properties": {
                        "doc": { "type": "string", "description": "Google Docs URL or raw document ID" },
                        "markdown": { "type": "string", "description": "Markdown content to append" },
                        "tab": { "type": "string", "description": "Optional tabId or tab title" },
                        "prev_revision_id": { "type": "string", "description": "Optional optimistic lock revisionId" },
                        "dry_run": { "type": "boolean", "default": false, "description": "Preview unified diff and batchUpdate requests without mutating" }
                    }
                }),
                is_write: true,
                requires_confirm: false,
            },
            McpToolDef {
                name: "replace_doc_section".to_string(),
                description: "Replace the body of a uniquely matched heading section (match_count == 1) with UTF-16 safety, optimistic lock, and optional dry_run diff."
                    .to_string(),
                input_schema: json!({
                    "type": "object",
                    "required": ["doc", "heading", "markdown"],
                    "properties": {
                        "doc": { "type": "string", "description": "Google Docs URL or raw document ID" },
                        "heading": { "type": "string", "description": "Exact heading title (case-insensitive, must match exactly once)" },
                        "markdown": { "type": "string", "description": "Replacement section body Markdown" },
                        "tab": { "type": "string", "description": "Optional tabId or tab title" },
                        "prev_revision_id": { "type": "string", "description": "Optional optimistic lock revisionId" },
                        "dry_run": { "type": "boolean", "default": false }
                    }
                }),
                is_write: true,
                requires_confirm: false,
            },
            McpToolDef {
                name: "replace_doc_text".to_string(),
                description: "Replace a single exact plain-text occurrence (match_count == 1 strictly enforced) with UTF-16 safety and optional dry_run diff."
                    .to_string(),
                input_schema: json!({
                    "type": "object",
                    "required": ["doc", "find", "replace"],
                    "properties": {
                        "doc": { "type": "string", "description": "Google Docs URL or raw document ID" },
                        "find": { "type": "string", "description": "Exact plain text to find (must match exactly once)" },
                        "replace": { "type": "string", "description": "Replacement plain text" },
                        "tab": { "type": "string", "description": "Optional tabId or tab title" },
                        "prev_revision_id": { "type": "string", "description": "Optional optimistic lock revisionId" },
                        "dry_run": { "type": "boolean", "default": false }
                    }
                }),
                is_write: true,
                requires_confirm: false,
            },
        ]
    }

    fn call_tool<'a>(
        &'a self,
        name: &'a str,
        arguments: Value,
    ) -> BoxFuture<'a, Result<McpCallOutput>> {
        Box::pin(async move {
            match name {
                "get_doc" => self.tool_get_doc(&arguments).await,
                "list_doc_sections" => self.tool_list_doc_sections(&arguments).await,
                "list_docs" => self.tool_list_docs(&arguments).await,
                "search_docs" => self.tool_search_docs(&arguments).await,
                "list_doc_comments" => self.tool_list_doc_comments(&arguments).await,
                "gdocs_status" => self.tool_status(),
                "create_doc" => self.tool_create_doc(&arguments).await,
                "append_doc_markdown" => self.tool_append_doc_markdown(&arguments).await,
                "replace_doc_section" => self.tool_replace_doc_section(&arguments).await,
                "replace_doc_text" => self.tool_replace_doc_text(&arguments).await,
                other => Err(GoogleError::InvalidInput(format!(
                    "unknown MCP tool: {other}"
                ))),
            }
        })
    }
}

impl GdocsMcpHandler {
    async fn tool_get_doc(&self, args: &Value) -> Result<McpCallOutput> {
        let doc = req_str(args, "doc")?;
        let tab = opt_str(args, "tab").map(str::to_string);
        let section = opt_str(args, "section").map(str::to_string);
        let compact = args.get("compact").and_then(Value::as_bool).unwrap_or(true);
        let full = args.get("full").and_then(Value::as_bool).unwrap_or(false) || !compact;
        let max_chars = args
            .get("max_chars")
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok())
            .unwrap_or(DEFAULT_COMPACT_CHARS);

        let detail = self
            .service
            .get_doc(
                doc,
                &ParseOptions {
                    tab,
                    section,
                    full,
                    max_chars,
                },
            )
            .await?;
        McpCallOutput::ok_json(&detail)
    }

    async fn tool_list_doc_sections(&self, args: &Value) -> Result<McpCallOutput> {
        let doc = req_str(args, "doc")?;
        let tab = opt_str(args, "tab");
        let sections = self.service.list_sections(doc, tab).await?;
        McpCallOutput::ok_json(&json!({ "sections": sections }))
    }

    async fn tool_list_docs(&self, args: &Value) -> Result<McpCallOutput> {
        let folder_id = opt_str(args, "folder_id");
        let shared_with_me = args
            .get("shared_with_me")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let query = opt_str(args, "query");
        let limit = opt_usize(args, "limit", 20).clamp(1, 100);
        let docs = self
            .service
            .list_docs(folder_id, shared_with_me, query, limit)
            .await?;
        McpCallOutput::ok_json(&json!({ "docs": docs }))
    }

    async fn tool_search_docs(&self, args: &Value) -> Result<McpCallOutput> {
        let query = req_str(args, "query")?;
        let remote = args.get("remote").and_then(Value::as_bool).unwrap_or(false);
        let limit = opt_usize(args, "limit", 20).clamp(1, 100);
        let hits = self.service.search_docs(query, remote, limit).await?;
        McpCallOutput::ok_json(&json!({ "query": query, "hits": hits }))
    }

    async fn tool_list_doc_comments(&self, args: &Value) -> Result<McpCallOutput> {
        let doc = req_str(args, "doc")?;
        let unresolved_only = args
            .get("unresolved_only")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let comments = self.service.list_comments(doc, unresolved_only).await?;
        McpCallOutput::ok_json(&json!({ "comments": comments }))
    }

    fn tool_status(&self) -> Result<McpCallOutput> {
        let status = self.service.status()?;
        McpCallOutput::ok_json(&status)
    }

    async fn tool_create_doc(&self, args: &Value) -> Result<McpCallOutput> {
        let title = req_str(args, "title")?;
        let parent_id = opt_str(args, "parent_id");
        let markdown = opt_str(args, "markdown");
        let created = self.service.create_doc(title, parent_id, markdown).await?;
        McpCallOutput::ok_json(&created)
    }

    async fn tool_append_doc_markdown(&self, args: &Value) -> Result<McpCallOutput> {
        let doc = req_str(args, "doc")?;
        let markdown = req_str(args, "markdown")?;
        let tab = opt_str(args, "tab");
        let prev_revision_id = opt_str(args, "prev_revision_id");
        let dry_run = args
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let res = self
            .service
            .append_doc_markdown(doc, tab, markdown, prev_revision_id, dry_run)
            .await?;
        McpCallOutput::ok_json(&res)
    }

    async fn tool_replace_doc_section(&self, args: &Value) -> Result<McpCallOutput> {
        let doc = req_str(args, "doc")?;
        let heading = req_str(args, "heading")?;
        let markdown = req_str(args, "markdown")?;
        let tab = opt_str(args, "tab");
        let prev_revision_id = opt_str(args, "prev_revision_id");
        let dry_run = args
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let res = self
            .service
            .replace_doc_section(doc, tab, heading, markdown, prev_revision_id, dry_run)
            .await?;
        McpCallOutput::ok_json(&res)
    }

    async fn tool_replace_doc_text(&self, args: &Value) -> Result<McpCallOutput> {
        let doc = req_str(args, "doc")?;
        let find = req_str(args, "find")?;
        let replace = args.get("replace").and_then(Value::as_str).ok_or_else(|| {
            GoogleError::InvalidInput("missing required string parameter 'replace'".to_string())
        })?;
        let tab = opt_str(args, "tab");
        let prev_revision_id = opt_str(args, "prev_revision_id");
        let dry_run = args
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let res = self
            .service
            .replace_doc_text(doc, tab, find, replace, prev_revision_id, dry_run)
            .await?;
        McpCallOutput::ok_json(&res)
    }
}

fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            GoogleError::InvalidInput(format!("missing required string parameter '{key}'"))
        })
}

fn opt_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn opt_usize(args: &Value, key: &str, default: usize) -> usize {
    args.get(key)
        .and_then(Value::as_u64)
        .and_then(|v| usize::try_from(v).ok())
        .unwrap_or(default)
}
