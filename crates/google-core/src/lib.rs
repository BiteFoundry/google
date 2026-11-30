//! Shared Google Workspace foundation for BiteFoundry CLI, TUI, HTTP, and MCP tools.
//!
//! `google-core` sits at the root of the unidirectional workspace DAG:
//! `google-core <- gdocs-core <- gdocs-cli`.
//!
//! ```
//! use google_core::{parse_google_resource, GoogleResourceKind};
//!
//! let res = parse_google_resource(
//!     "https://docs.google.com/document/d/1BxiMVs0XRA5nFMdKvBdBZjgmUUqptlbs74OgvE2upms/edit?tab=t.0",
//! )
//! .expect("valid Google Docs URL");
//! assert_eq!(res.kind, GoogleResourceKind::Document);
//! assert_eq!(res.tab.as_deref(), Some("t.0"));
//! ```

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod auth;
pub mod config;
pub mod error;
pub mod http;
pub mod mcp;
pub mod resolver;
pub mod scopes;
pub mod storage;

pub use auth::{
    KeyringTokenStore, LoopbackListener, MemoryTokenStore, OAuthCallback, OAuthStartParams,
    PkceChallenge, ServiceAccountKey, TokenBackend, TokenSet, TokenStore,
};
pub use config::{
    account_cache_db_path, resolve_config_dir, validate_account_name, AccountProfile, AuthMode,
    GoogleConfig,
};
pub use error::{GoogleError, Result};
pub use http::{
    AccountTokenProvider, BoxFuture, GoogleEndpoints, GoogleHttpClient, GoogleHttpConfig,
    StaticTokenProvider, TokenProvider,
};
pub use mcp::{
    handle_json_line, map_google_error, run_io, run_stdio, tool_catalog, truncate_compact_output,
    truncate_output_chars, Args, McpCallOutput, McpError, McpHandler, McpResult, McpServerConfig,
    McpToolDef, ReadOnlyPolicy, ToolAnnotations, ToolCallOutput,
};
pub use resolver::{parse_google_resource, GoogleResource, GoogleResourceKind};
pub use scopes::{
    ensure_scopes, has_required_scopes, missing_scopes, DOCS_READ_SCOPES, DOCS_WRITE_SCOPES,
    SCOPE_DOCS_READ, SCOPE_DOCS_WRITE, SCOPE_DRIVE_FILE, SCOPE_DRIVE_FULL, SCOPE_DRIVE_READ,
    SCOPE_SHEETS_READ, SCOPE_SHEETS_WRITE, SHEETS_READ_SCOPES, SHEETS_WRITE_SCOPES,
};
pub use storage::{
    CachedDocSnapshot, CachedDriveFile, CachedSheetTab, GoogleStorage, SearchHit, SCHEMA_VERSION,
};
