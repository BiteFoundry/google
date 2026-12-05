//! UI-agnostic Google Docs engine for `@bitefoundry/gdocs`.
//!
//! `gdocs-core` sits cleanly in the unidirectional workspace DAG:
//! `google-core <- gdocs-core <- {gdocs-tui, gdocs-cli}` with zero UI dependencies.
//!
//! ```
//! use gdocs_core::{DemoWorkspace, ParseOptions, DEMO_DOC_SPEC_ID};
//!
//! let demo = DemoWorkspace::default_workspace();
//! let doc = demo.get_doc(DEMO_DOC_SPEC_ID, &ParseOptions::default()).expect("demo spec doc");
//! assert_eq!(doc.tabs.len(), 2);
//! assert!(doc.title.contains("🚀"));
//! ```

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod api;
pub mod demo;
pub mod edit;
pub mod mcp;
pub mod models;
pub mod parser;
pub mod public_export;
pub mod serve;
pub mod sync;
mod sync_cache;

pub use api::{GdocsApiClient, GOOGLE_DOC_MIME};
pub use demo::{
    DemoWorkspace, DEMO_DOC_MEETING_ID, DEMO_DOC_ROADMAP_ID, DEMO_DOC_RUNBOOK_ID, DEMO_DOC_SPEC_ID,
};
pub use edit::{
    apply_edit_plan, clamp_delete_end, compute_unified_diff, plan_append_markdown, plan_create_doc,
    plan_replace_document, plan_replace_section, plan_replace_text, safe_append_index,
    utf16_code_units, CreateDocPlan, EditPlan,
};
pub use mcp::GdocsMcpHandler;
pub use models::{
    doc_web_view_link, CreateDocResult, DocComment, DocDetail, DocLink, DocReply, DocSearchHit,
    DocSection, DocSummary, DocTabSummary, EditDryRun, EditResult, GdocsStatus,
};
pub use parser::{
    extract_tabs, find_unique_section_index, parse_raw_document, parse_raw_tab, select_tab,
    utf16_len, ExtractedTab, ParseOptions, ParsedTab, PlainTextUtf16Map, DEFAULT_COMPACT_CHARS,
};
pub use public_export::{fetch_public_doc, parse_exported_markdown, DEFAULT_DOCS_WEB_BASE_URL};
pub use serve::{
    build_router, build_router_with, resolve_serve_auth, run_server, ApiError, HealthResponse,
    RouterSecurity, ServeAuth, ServeOptions, DEFAULT_SERVE_BIND, DEFAULT_SERVE_PORT,
};
pub use sync::{AccountMeta, GdocsService};
pub use sync_cache::search_cached_docs;
