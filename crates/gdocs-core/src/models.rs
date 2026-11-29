//! UI-agnostic domain models for Google Docs reading, editing, caching, HTTP API, and MCP.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Summary of a Google Docs file returned by Drive listing or local cache.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocSummary {
    /// Canonical Google Drive / Docs file identifier.
    pub doc_id: String,
    /// Document title (Drive file name).
    pub title: String,
    /// MIME type (`application/vnd.google-apps.document`).
    pub mime_type: String,
    /// ISO-8601 / RFC 3339 last modified timestamp from Drive, if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_time: Option<String>,
    /// Primary parent folder ID, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    /// Canonical browser URL for opening the document.
    pub web_view_link: String,
    /// Display names or email addresses of document owners.
    #[serde(default)]
    pub owners: Vec<String>,
    /// Whether the document is starred in Google Drive.
    #[serde(default)]
    pub starred: bool,
}

/// Summary of a single tab inside a multi-tab Google Doc.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocTabSummary {
    /// Google Docs `tabProperties.tabId` (empty string for legacy single-body responses).
    pub tab_id: String,
    /// Human-readable tab title.
    pub title: String,
    /// Zero-based flattened tab order.
    pub index: usize,
    /// Nesting depth (`0` for top-level tabs).
    pub level: u8,
    /// Parent tab ID for nested child tabs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_tab_id: Option<String>,
}

/// Heading section with exact UTF-16 offsets inside a Google Doc tab body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocSection {
    /// Zero-based section index within the tab.
    pub index: usize,
    /// Heading level (`1..=6` for `HEADING_1..HEADING_6`).
    pub level: u8,
    /// Plain heading text without Markdown `#` prefix.
    pub heading: String,
    /// Inclusive UTF-16 start index of the heading paragraph.
    pub start_utf16: usize,
    /// Exclusive UTF-16 end index of the entire section (up to next same/higher heading or body end).
    pub end_utf16: usize,
    /// Inclusive UTF-16 start index of the section body (immediately after the heading paragraph).
    pub body_start_utf16: usize,
    /// Character count of the section's rendered Markdown content.
    pub char_count: usize,
}

/// Inline hyperlink extracted from a Google Doc tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocLink {
    /// Anchor text rendered for the link.
    pub text: String,
    /// Destination URL.
    pub url: String,
}

/// Reply attached to a Google Drive document comment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocReply {
    /// Reply identifier.
    pub id: String,
    /// Author display name.
    pub author: String,
    /// Plain-text reply body.
    pub content: String,
    /// RFC 3339 creation timestamp, if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_time: Option<String>,
}

/// Top-level comment thread on a Google Doc (via Drive v3 Comments API).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocComment {
    /// Comment identifier.
    pub id: String,
    /// Author display name.
    pub author: String,
    /// Comment body text.
    pub content: String,
    /// Quoted document excerpt anchored to this comment, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
    /// Whether the comment thread is marked resolved.
    #[serde(default)]
    pub resolved: bool,
    /// RFC 3339 creation timestamp, if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_time: Option<String>,
    /// Replies in chronological order.
    #[serde(default)]
    pub replies: Vec<DocReply>,
}

/// Detailed view of a parsed Google Doc (single selected tab plus tab metadata).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocDetail {
    /// Canonical Google Docs file identifier.
    pub doc_id: String,
    /// Selected tab identifier (`""` for legacy single-body docs).
    pub tab_id: String,
    /// Selected tab title.
    pub tab_title: String,
    /// Document title.
    pub title: String,
    /// Current `revisionId` returned by Google Docs API.
    pub revision_id: String,
    /// All tabs available in this document.
    pub tabs: Vec<DocTabSummary>,
    /// Heading outline with exact UTF-16 spans for the selected tab.
    pub sections: Vec<DocSection>,
    /// Rendered Markdown (possibly truncated in compact mode).
    pub markdown: String,
    /// Hyperlinks extracted from the selected tab.
    pub links: Vec<DocLink>,
    /// Total character count of the full (untruncated) Markdown.
    pub char_count: usize,
    /// Number of characters omitted due to compact truncation (`0` when full).
    pub omitted_chars: usize,
    /// Hint instructing the caller how to retrieve omitted characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compact_hint: Option<String>,
    /// Canonical browser URL (`https://docs.google.com/document/d/<id>/edit`).
    pub web_view_link: String,
}

/// Preview of a planned Google Docs edit computed locally without any remote mutation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EditDryRun {
    /// Target document ID.
    pub doc_id: String,
    /// Target tab ID (`""` for legacy single-body docs).
    pub tab_id: String,
    /// Revision ID that will be enforced via `writeControl.requiredRevisionId`.
    pub prev_revision_id: String,
    /// Number of `batchUpdate` requests that would be sent.
    pub requests_count: usize,
    /// Excerpt of the affected text before the edit.
    pub before_excerpt: String,
    /// Excerpt of the affected text after the edit.
    pub after_excerpt: String,
    /// Line-level unified diff between before and after content.
    pub unified_diff: String,
    /// Exact Google Docs `batchUpdate` request payloads that would be submitted.
    pub batch_requests: Vec<Value>,
}

/// Result returned by document mutation operations (`append`, `replace_section`, `replace_text`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EditResult {
    /// Target document ID.
    pub doc_id: String,
    /// Target tab ID (`""` for legacy single-body docs).
    pub tab_id: String,
    /// Revision ID checked via optimistic locking.
    pub prev_revision_id: String,
    /// New revision ID returned by Google Docs API after applying edits, if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_revision_id: Option<String>,
    /// Number of `batchUpdate` requests planned or submitted.
    pub requests_count: usize,
    /// `true` when changes were applied remotely; `false` for `dry_run`.
    pub applied: bool,
    /// Concise human-readable summary of the operation.
    pub summary: String,
    /// Detailed dry-run preview when `dry_run == true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<EditDryRun>,
}

/// Result returned when creating a new Google Doc.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateDocResult {
    /// Newly created Google Docs ID.
    pub doc_id: String,
    /// Document title.
    pub title: String,
    /// Latest revision ID after creation (and optional initial Markdown write).
    pub revision_id: String,
    /// Canonical browser URL for the new document.
    pub web_view_link: String,
    /// Destination Drive folder ID, if moved into a folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    /// Whether initial Markdown content was written after creation.
    pub applied_markdown: bool,
}

/// Unified search match returned by local SQLite FTS5/LIKE search or remote Drive search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocSearchHit {
    /// Document ID.
    pub doc_id: String,
    /// Optional tab ID when the match came from a cached multi-tab snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_id: Option<String>,
    /// Document title.
    pub title: String,
    /// Contextual match snippet.
    pub snippet: String,
    /// Match provenance: `"local_fts"`, `"local_like"`, `"remote_drive"`, or `"demo"`.
    pub source: String,
    /// Canonical browser URL.
    pub web_view_link: String,
}

/// Runtime status snapshot reported by `gdocs_status`, `whoami`, and `doctor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GdocsStatus {
    /// Active account profile name.
    pub account: String,
    /// Configured authentication mode (`oauth`, `adc`, `service_account`, or `demo`).
    pub auth_mode: String,
    /// Whether usable credentials are currently available.
    pub authenticated: bool,
    /// Whether write operations are disabled for this session/account.
    pub readonly: bool,
    /// Associated account email address, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// OAuth scopes recorded on the active account/token.
    #[serde(default)]
    pub granted_scopes: Vec<String>,
    /// Number of document snapshots cached in SQLite.
    pub cached_docs_count: usize,
    /// Number of Drive files cached in SQLite.
    pub cached_files_count: usize,
    /// Whether running in offline `--demo` mode.
    pub demo_mode: bool,
    /// Crate version (`CARGO_PKG_VERSION`).
    pub version: String,
}

/// Builds the canonical Google Docs web URL for a document ID and optional tab ID.
pub fn doc_web_view_link(doc_id: &str, tab_id: Option<&str>) -> String {
    match tab_id.filter(|t| !t.is_empty()) {
        Some(tab) => format!("https://docs.google.com/document/d/{doc_id}/edit?tab={tab}"),
        None => format!("https://docs.google.com/document/d/{doc_id}/edit"),
    }
}
