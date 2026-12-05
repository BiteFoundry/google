//! Local HTTP JSON API server (`gdocs serve`, default `127.0.0.1:8794`) powered by `axum 0.8`
//! and hardened via [`bitefoundry_serve`]:
//! - Refuses non-loopback bind without an explicit Bearer token.
//! - Constant-time `Authorization: Bearer <token>` comparison.
//! - Refuses foreign `Host` (DNS rebinding) and foreign `Origin` / `Sec-Fetch-Site: cross-site` with `403`.
//! - Enforces `--read-only` (`403 Forbidden` on write routes) and graceful `Ctrl+C` / `SIGTERM` shutdown.
//! - Serves stateless Streamable HTTP MCP on `POST /mcp`; write tools need `--mcp-allow-write` on a
//!   writable server and account.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use bitefoundry_serve::{
    bind_and_serve, default_http_mcp_config, harden_router, mcp_router, validate_bind_and_auth,
    AuthConfig, HardenedServeConfig, RequestGuardConfig, ServeError,
    ServeOptions as BaseServeOptions, DEFAULT_BIND,
};
pub use bitefoundry_serve::{ApiError, ServeAuth};
use google_core::mcp::{McpServerConfig, DEFAULT_MAX_OUTPUT_CHARS};
use google_core::{GoogleError, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::mcp::{GdocsMcpHandler, SERVER_INSTRUCTIONS};
use crate::parser::{ParseOptions, DEFAULT_COMPACT_CHARS};
use crate::sync::GdocsService;

/// Default local HTTP port for `gdocs serve`.
pub const DEFAULT_SERVE_PORT: u16 = 8794;
/// Default loopback bind host for `gdocs serve`.
pub const DEFAULT_SERVE_BIND: &str = DEFAULT_BIND;

/// Startup options for [`run_server`].
#[derive(Debug, Clone)]
pub struct ServeOptions {
    /// Interface IP address to bind (default `"127.0.0.1"`).
    pub bind: String,
    /// TCP port to listen on (default `8794`).
    pub port: u16,
    /// Optional explicit Bearer token (`--token`). Required for non-loopback binds.
    pub token: Option<String>,
    /// Allow loopback bind with no Bearer token (`--allow-keyless`). Never allowed on non-loopback.
    pub allow_keyless: bool,
    /// When `true`, mutating endpoints return `403 Forbidden`.
    pub read_only: bool,
    /// Exact allowed browser `Origin` headers (`scheme://host[:port]`).
    pub cors_origins: Vec<String>,
    /// Expose MCP write tools on `POST /mcp` unless `read_only` or the account is readonly.
    pub mcp_allow_write: bool,
    /// Character budget for one `POST /mcp` tool result.
    pub mcp_max_output_chars: usize,
}

impl Default for ServeOptions {
    fn default() -> Self {
        Self {
            bind: DEFAULT_SERVE_BIND.to_string(),
            port: DEFAULT_SERVE_PORT,
            token: None,
            allow_keyless: false,
            read_only: false,
            cors_origins: Vec::new(),
            mcp_allow_write: false,
            mcp_max_output_chars: DEFAULT_MAX_OUTPUT_CHARS,
        }
    }
}

impl ServeOptions {
    fn to_base_options(&self) -> BaseServeOptions {
        BaseServeOptions {
            bind: self.bind.clone(),
            port: self.port,
            token: self.token.clone(),
            allow_keyless: self.allow_keyless,
            allowed_origins: self.cors_origins.clone(),
            ..BaseServeOptions::default()
        }
    }
}

/// Request-level security settings applied to [`build_router_with`].
#[derive(Debug, Clone)]
pub struct RouterSecurity {
    /// When `true`, non-loopback `Host` headers are refused (`403 Forbidden`).
    pub loopback_bind: bool,
    /// Exact allowed browser `Origin` values.
    pub cors_origins: Vec<String>,
    /// When `true`, write endpoints return `403 Forbidden`.
    pub read_only: bool,
    /// Expose MCP write tools on `POST /mcp` unless `read_only` or the account is readonly.
    pub mcp_allow_write: bool,
    /// Character budget for one `POST /mcp` tool result.
    pub mcp_max_output_chars: usize,
}

impl Default for RouterSecurity {
    fn default() -> Self {
        Self {
            loopback_bind: true,
            cors_origins: Vec::new(),
            read_only: false,
            mcp_allow_write: false,
            mcp_max_output_chars: DEFAULT_MAX_OUTPUT_CHARS,
        }
    }
}

/// Validates bind address and resolves the active [`ServeAuth`] policy.
pub fn resolve_serve_auth(
    addr: SocketAddr,
    token: Option<&str>,
    allow_keyless: bool,
) -> Result<ServeAuth> {
    let opts = BaseServeOptions {
        bind: addr.ip().to_string(),
        port: addr.port(),
        token: token.map(str::to_string),
        allow_keyless,
        ..BaseServeOptions::default()
    };
    let (_, auth) =
        validate_bind_and_auth(&opts).map_err(|err| GoogleError::InvalidInput(err.to_string()))?;
    Ok(auth)
}

struct ServerState {
    service: Arc<GdocsService>,
    read_only: bool,
}

fn google_error_to_api(err: GoogleError) -> ApiError {
    let status = err
        .status_code()
        .and_then(|code| StatusCode::from_u16(code).ok())
        .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let code = err.error_code();
    ApiError::new(status, code, err.to_string())
}

fn map_serve_error(err: ServeError) -> GoogleError {
    match err {
        ServeError::Config(cfg) => GoogleError::InvalidInput(cfg.to_string()),
        ServeError::Bind { source, .. } | ServeError::Serve(source) => GoogleError::Io(source),
    }
}

/// Response returned by `GET /health`.
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct HealthResponse {
    pub ok: bool,
    pub service: String,
    pub version: String,
    pub read_only: bool,
    pub demo_mode: bool,
}

#[derive(Debug, Default, Deserialize)]
struct ListDocsQuery {
    #[serde(default)]
    folder: Option<String>,
    #[serde(default)]
    shared_with_me: bool,
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
struct GetDocQuery {
    #[serde(default)]
    tab: Option<String>,
    #[serde(default)]
    section: Option<String>,
    #[serde(default)]
    full: bool,
    #[serde(default)]
    max_chars: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
struct SectionsQuery {
    #[serde(default)]
    tab: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct CommentsQuery {
    #[serde(default)]
    unresolved: bool,
}

#[derive(Debug, Deserialize)]
struct SearchQuery {
    q: String,
    #[serde(default)]
    remote: bool,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct MarkdownBody {
    markdown: String,
    #[serde(default)]
    tab: Option<String>,
    #[serde(default)]
    prev_revision_id: Option<String>,
    #[serde(default)]
    dry_run: bool,
}

/// `POST /mcp` policy: write tools only with `--mcp-allow-write` on a writable server and account.
fn http_mcp_config(
    service: &GdocsService,
    read_only: bool,
    allow_write: bool,
    max_output_chars: usize,
) -> McpServerConfig {
    default_http_mcp_config("gdocs", env!("CARGO_PKG_VERSION"))
        .with_instructions(SERVER_INSTRUCTIONS)
        .with_read_only(read_only || service.is_readonly() || !allow_write)
        .with_max_output_chars(max_output_chars)
}

fn build_app_router(service: Arc<GdocsService>, read_only: bool, mcp: McpServerConfig) -> Router {
    let mcp = mcp_router(mcp, Arc::new(GdocsMcpHandler::new(Arc::clone(&service))));
    let state = Arc::new(ServerState { service, read_only });
    Router::new()
        .route("/health", get(handle_health))
        .route("/api/v1/docs", get(handle_list_docs))
        .route(
            "/api/v1/docs/{id}",
            get(handle_get_doc).put(handle_replace_doc),
        )
        .route("/api/v1/docs/{id}/sections", get(handle_list_sections))
        .route("/api/v1/docs/{id}/comments", get(handle_list_comments))
        .route("/api/v1/docs/{id}/append", post(handle_append_doc))
        .route("/api/v1/search", get(handle_search))
        .fallback(handle_not_found)
        .with_state(state)
        .merge(mcp)
}

/// Builds the `axum::Router` with default loopback security.
pub fn build_router(service: Arc<GdocsService>, token: Option<String>, read_only: bool) -> Router {
    build_router_with(
        service,
        token,
        RouterSecurity {
            read_only,
            ..RouterSecurity::default()
        },
    )
}

/// Builds the `axum::Router` with explicit [`RouterSecurity`] configuration.
pub fn build_router_with(
    service: Arc<GdocsService>,
    token: Option<String>,
    security: RouterSecurity,
) -> Router {
    let auth = match token.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(secret) => ServeAuth::Token(secret.to_string()),
        None => ServeAuth::Keyless,
    };
    let config = HardenedServeConfig::new(
        RequestGuardConfig::new(
            security.loopback_bind,
            &security.cors_origins,
            StatusCode::FORBIDDEN,
        ),
        AuthConfig::new(auth),
    );
    let mcp = http_mcp_config(
        &service,
        security.read_only,
        security.mcp_allow_write,
        security.mcp_max_output_chars,
    );
    harden_router(build_app_router(service, security.read_only, mcp), &config)
}

/// Starts the `gdocs serve` HTTP server and blocks until graceful shutdown.
pub async fn run_server(service: Arc<GdocsService>, opts: ServeOptions) -> Result<()> {
    let base_opts = opts.to_base_options();
    let mcp = http_mcp_config(
        &service,
        opts.read_only,
        opts.mcp_allow_write,
        opts.mcp_max_output_chars,
    );
    let mcp_mode = match (mcp.read_only, opts.mcp_allow_write) {
        (false, _) => "write tools enabled",
        (true, false) => "read-only; pass --mcp-allow-write for write tools",
        (true, true) => "read-only",
    };
    let router = build_app_router(service, opts.read_only, mcp);
    let bound = bind_and_serve(router, &base_opts)
        .await
        .map_err(map_serve_error)?;
    let addr = bound.local_addr();
    println!("gdocs HTTP API listening on http://{addr}");
    println!("gdocs MCP endpoint: POST http://{addr}/mcp ({mcp_mode})");
    match bound.auth() {
        ServeAuth::GeneratedToken(secret) => {
            eprintln!("gdocs serve: generated session Bearer token:");
            eprintln!("  {secret}");
            eprintln!("  Send as `Authorization: Bearer <token>` on all routes except /health.");
        }
        ServeAuth::Keyless => {
            eprintln!("gdocs serve: running WITHOUT Bearer auth (--allow-keyless) on loopback.");
        }
        ServeAuth::Token(_) => {}
    }

    bound.serve().await.map_err(map_serve_error)
}

async fn handle_health(State(state): State<Arc<ServerState>>) -> Json<HealthResponse> {
    Json(HealthResponse {
        ok: true,
        service: "gdocs".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        read_only: state.read_only || state.service.is_readonly(),
        demo_mode: state.service.is_demo(),
    })
}

async fn handle_list_docs(
    State(state): State<Arc<ServerState>>,
    Query(query): Query<ListDocsQuery>,
) -> std::result::Result<Json<serde_json::Value>, ApiError> {
    let limit = query.limit.unwrap_or(20).clamp(1, 100);
    let docs = state
        .service
        .list_docs(
            query.folder.as_deref(),
            query.shared_with_me,
            query.q.as_deref(),
            limit,
        )
        .await
        .map_err(google_error_to_api)?;
    Ok(Json(json!({ "docs": docs })))
}

async fn handle_get_doc(
    State(state): State<Arc<ServerState>>,
    Path(id): Path<String>,
    Query(query): Query<GetDocQuery>,
) -> std::result::Result<Json<serde_json::Value>, ApiError> {
    let opts = ParseOptions {
        tab: query.tab,
        section: query.section,
        full: query.full,
        max_chars: query.max_chars.unwrap_or(DEFAULT_COMPACT_CHARS),
    };
    let doc = state
        .service
        .get_doc(&id, &opts)
        .await
        .map_err(google_error_to_api)?;
    Ok(Json(json!(doc)))
}

async fn handle_list_sections(
    State(state): State<Arc<ServerState>>,
    Path(id): Path<String>,
    Query(query): Query<SectionsQuery>,
) -> std::result::Result<Json<serde_json::Value>, ApiError> {
    let sections = state
        .service
        .list_sections(&id, query.tab.as_deref())
        .await
        .map_err(google_error_to_api)?;
    Ok(Json(json!({ "doc_id": id, "sections": sections })))
}

async fn handle_list_comments(
    State(state): State<Arc<ServerState>>,
    Path(id): Path<String>,
    Query(query): Query<CommentsQuery>,
) -> std::result::Result<Json<serde_json::Value>, ApiError> {
    let comments = state
        .service
        .list_comments(&id, query.unresolved)
        .await
        .map_err(google_error_to_api)?;
    Ok(Json(json!({ "doc_id": id, "comments": comments })))
}

async fn handle_search(
    State(state): State<Arc<ServerState>>,
    Query(query): Query<SearchQuery>,
) -> std::result::Result<Json<serde_json::Value>, ApiError> {
    let limit = query.limit.unwrap_or(20).clamp(1, 100);
    let hits = state
        .service
        .search_docs(&query.q, query.remote, limit)
        .await
        .map_err(google_error_to_api)?;
    Ok(Json(json!({ "query": query.q, "hits": hits })))
}

async fn handle_append_doc(
    State(state): State<Arc<ServerState>>,
    Path(id): Path<String>,
    Json(body): Json<MarkdownBody>,
) -> std::result::Result<Json<serde_json::Value>, ApiError> {
    ensure_writable(&state)?;
    let res = state
        .service
        .append_doc_markdown(
            &id,
            body.tab.as_deref(),
            &body.markdown,
            body.prev_revision_id.as_deref(),
            body.dry_run,
        )
        .await
        .map_err(google_error_to_api)?;
    Ok(Json(json!(res)))
}

async fn handle_replace_doc(
    State(state): State<Arc<ServerState>>,
    Path(id): Path<String>,
    Json(body): Json<MarkdownBody>,
) -> std::result::Result<Json<serde_json::Value>, ApiError> {
    ensure_writable(&state)?;
    let res = state
        .service
        .replace_doc_markdown(
            &id,
            body.tab.as_deref(),
            &body.markdown,
            body.prev_revision_id.as_deref(),
            body.dry_run,
        )
        .await
        .map_err(google_error_to_api)?;
    Ok(Json(json!(res)))
}

fn ensure_writable(state: &ServerState) -> std::result::Result<(), ApiError> {
    if state.read_only || state.service.is_readonly() {
        return Err(ApiError::forbidden(
            "write endpoint blocked because server is running in --read-only mode",
        ));
    }
    Ok(())
}

async fn handle_not_found() -> ApiError {
    ApiError::not_found("route not found")
}
