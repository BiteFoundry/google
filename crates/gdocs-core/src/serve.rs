//! Local HTTP JSON API server (`gdocs serve`, default `127.0.0.1:8794`) powered by `axum 0.8`
//! with BiteFoundry security guards:
//! - Refuses non-loopback bind without an explicit Bearer token.
//! - Constant-time `Authorization: Bearer <token>` comparison.
//! - Refuses foreign `Host` (DNS rebinding) and foreign `Origin` / `Sec-Fetch-Site: cross-site` with `403`.
//! - Enforces `--read-only` (`403 Forbidden` on write routes).

use std::net::SocketAddr;
use std::sync::Arc;

use axum::{
    extract::{Path, Query, Request, State},
    http::{header, HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use bitefoundry_runtime::util::{constant_time_eq, hex_encode};
use google_core::{GoogleError, Result};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::net::TcpListener;
use tower_http::cors::{AllowOrigin, CorsLayer};
use url::{Host, Url};

use crate::parser::{ParseOptions, DEFAULT_COMPACT_CHARS};
use crate::sync::GdocsService;

/// Default local HTTP port for `gdocs serve`.
pub const DEFAULT_SERVE_PORT: u16 = 8794;
/// Default loopback bind host for `gdocs serve`.
pub const DEFAULT_SERVE_BIND: &str = "127.0.0.1";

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
}

impl Default for RouterSecurity {
    fn default() -> Self {
        Self {
            loopback_bind: true,
            cors_origins: Vec::new(),
            read_only: false,
        }
    }
}

/// Resolved authentication mode chosen once at server startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServeAuth {
    /// Operator supplied `--token <SECRET>`.
    Token(String),
    /// Loopback bind with auto-generated per-session token.
    GeneratedToken(String),
    /// Loopback bind with `--allow-keyless`.
    Keyless,
}

/// Validates bind address and resolves the active [`ServeAuth`] policy.
pub fn resolve_serve_auth(
    addr: SocketAddr,
    token: Option<&str>,
    allow_keyless: bool,
) -> Result<ServeAuth> {
    let clean_token = token.map(str::trim).filter(|t| !t.is_empty());
    if let Some(secret) = clean_token {
        if allow_keyless {
            return Err(GoogleError::InvalidInput(
                "--allow-keyless cannot be combined with --token".to_string(),
            ));
        }
        return Ok(ServeAuth::Token(secret.to_string()));
    }
    if !addr.ip().is_loopback() {
        return Err(GoogleError::InvalidInput(format!(
            "refusing to bind HTTP API on non-loopback address {addr} without --token <SECRET>"
        )));
    }
    if allow_keyless {
        return Ok(ServeAuth::Keyless);
    }
    Ok(ServeAuth::GeneratedToken(generate_session_token()))
}

struct ServerState {
    service: Arc<GdocsService>,
    token: Option<String>,
    security: RouterSecurity,
}

/// JSON error envelope returned by all failing HTTP routes and middleware.
#[derive(Debug)]
struct HttpApiError {
    status: StatusCode,
    message: String,
}

impl HttpApiError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

impl IntoResponse for HttpApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

impl From<GoogleError> for HttpApiError {
    fn from(err: GoogleError) -> Self {
        let status = match err.status_code() {
            Some(400) => StatusCode::BAD_REQUEST,
            Some(401) => StatusCode::UNAUTHORIZED,
            Some(403) => StatusCode::FORBIDDEN,
            Some(404) => StatusCode::NOT_FOUND,
            Some(412) => StatusCode::PRECONDITION_FAILED,
            Some(429) => StatusCode::TOO_MANY_REQUESTS,
            Some(code) => StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            None => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self::new(status, err.to_string())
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
struct AppendBody {
    markdown: String,
    #[serde(default)]
    tab: Option<String>,
    #[serde(default)]
    prev_revision_id: Option<String>,
    #[serde(default)]
    dry_run: bool,
}

/// Builds the `axum::Router` with default loopback security.
pub fn build_router(service: Arc<GdocsService>, token: Option<String>, read_only: bool) -> Router {
    build_router_with(
        service,
        token,
        RouterSecurity {
            loopback_bind: true,
            cors_origins: Vec::new(),
            read_only,
        },
    )
}

/// Builds the `axum::Router` with explicit [`RouterSecurity`] configuration.
pub fn build_router_with(
    service: Arc<GdocsService>,
    token: Option<String>,
    mut security: RouterSecurity,
) -> Router {
    security.cors_origins = security
        .cors_origins
        .iter()
        .filter_map(|o| normalize_origin(o))
        .collect();
    let cors_values: Vec<HeaderValue> = security
        .cors_origins
        .iter()
        .filter_map(|o| HeaderValue::from_str(o).ok())
        .collect();

    let state = Arc::new(ServerState {
        service,
        token: token.filter(|t| !t.trim().is_empty()),
        security,
    });

    let cors = if cors_values.is_empty() {
        CorsLayer::new()
    } else {
        CorsLayer::new()
            .allow_origin(AllowOrigin::list(cors_values))
            .allow_methods([Method::GET, Method::POST, Method::OPTIONS])
            .allow_headers([header::CONTENT_TYPE, header::AUTHORIZATION])
    };

    Router::new()
        .route("/health", get(handle_health))
        .route("/api/v1/docs", get(handle_list_docs))
        .route("/api/v1/docs/{id}", get(handle_get_doc))
        .route("/api/v1/docs/{id}/sections", get(handle_list_sections))
        .route("/api/v1/docs/{id}/comments", get(handle_list_comments))
        .route("/api/v1/docs/{id}/append", post(handle_append_doc))
        .route("/api/v1/search", get(handle_search))
        .fallback(handle_not_found)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            request_guard_middleware,
        ))
        .layer(cors)
        .with_state(state)
}

/// Starts the `gdocs serve` HTTP server and blocks until shutdown.
pub async fn run_server(service: Arc<GdocsService>, opts: ServeOptions) -> Result<()> {
    let addr: SocketAddr = format!("{}:{}", opts.bind, opts.port)
        .parse()
        .map_err(|err| {
            GoogleError::InvalidInput(format!(
                "invalid bind address {}:{}: {err}",
                opts.bind, opts.port
            ))
        })?;
    let auth = resolve_serve_auth(addr, opts.token.as_deref(), opts.allow_keyless)?;
    for origin in &opts.cors_origins {
        if normalize_origin(origin).is_none() {
            return Err(GoogleError::InvalidInput(format!(
                "invalid --cors-origin '{origin}': expected exact http(s)://host[:port]"
            )));
        }
    }

    let token = match &auth {
        ServeAuth::Token(t) | ServeAuth::GeneratedToken(t) => Some(t.clone()),
        ServeAuth::Keyless => None,
    };

    let router = build_router_with(
        service,
        token,
        RouterSecurity {
            loopback_bind: addr.ip().is_loopback(),
            cors_origins: opts.cors_origins,
            read_only: opts.read_only,
        },
    );

    let listener = TcpListener::bind(addr).await?;
    println!("gdocs HTTP API listening on http://{addr}");
    match &auth {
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

    axum::serve(listener, router).await?;
    Ok(())
}

async fn handle_health(State(state): State<Arc<ServerState>>) -> Json<HealthResponse> {
    Json(HealthResponse {
        ok: true,
        service: "gdocs".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        read_only: state.security.read_only || state.service.is_readonly(),
        demo_mode: state.service.is_demo(),
    })
}

async fn handle_list_docs(
    State(state): State<Arc<ServerState>>,
    Query(query): Query<ListDocsQuery>,
) -> std::result::Result<Json<serde_json::Value>, HttpApiError> {
    let limit = query.limit.unwrap_or(20).clamp(1, 100);
    let docs = state
        .service
        .list_docs(
            query.folder.as_deref(),
            query.shared_with_me,
            query.q.as_deref(),
            limit,
        )
        .await?;
    Ok(Json(json!({ "docs": docs })))
}

async fn handle_get_doc(
    State(state): State<Arc<ServerState>>,
    Path(id): Path<String>,
    Query(query): Query<GetDocQuery>,
) -> std::result::Result<Json<serde_json::Value>, HttpApiError> {
    let opts = ParseOptions {
        tab: query.tab,
        section: query.section,
        full: query.full,
        max_chars: query.max_chars.unwrap_or(DEFAULT_COMPACT_CHARS),
    };
    let doc = state.service.get_doc(&id, &opts).await?;
    Ok(Json(json!(doc)))
}

async fn handle_list_sections(
    State(state): State<Arc<ServerState>>,
    Path(id): Path<String>,
    Query(query): Query<SectionsQuery>,
) -> std::result::Result<Json<serde_json::Value>, HttpApiError> {
    let sections = state
        .service
        .list_sections(&id, query.tab.as_deref())
        .await?;
    Ok(Json(json!({ "doc_id": id, "sections": sections })))
}

async fn handle_list_comments(
    State(state): State<Arc<ServerState>>,
    Path(id): Path<String>,
    Query(query): Query<CommentsQuery>,
) -> std::result::Result<Json<serde_json::Value>, HttpApiError> {
    let comments = state.service.list_comments(&id, query.unresolved).await?;
    Ok(Json(json!({ "doc_id": id, "comments": comments })))
}

async fn handle_search(
    State(state): State<Arc<ServerState>>,
    Query(query): Query<SearchQuery>,
) -> std::result::Result<Json<serde_json::Value>, HttpApiError> {
    let limit = query.limit.unwrap_or(20).clamp(1, 100);
    let hits = state
        .service
        .search_docs(&query.q, query.remote, limit)
        .await?;
    Ok(Json(json!({ "query": query.q, "hits": hits })))
}

async fn handle_append_doc(
    State(state): State<Arc<ServerState>>,
    Path(id): Path<String>,
    Json(body): Json<AppendBody>,
) -> std::result::Result<Json<serde_json::Value>, HttpApiError> {
    if state.security.read_only || state.service.is_readonly() {
        return Err(HttpApiError::new(
            StatusCode::FORBIDDEN,
            "write endpoint blocked because server is running in --read-only mode",
        ));
    }
    let res = state
        .service
        .append_doc_markdown(
            &id,
            body.tab.as_deref(),
            &body.markdown,
            body.prev_revision_id.as_deref(),
            body.dry_run,
        )
        .await?;
    Ok(Json(json!(res)))
}

async fn handle_not_found() -> HttpApiError {
    HttpApiError::new(StatusCode::NOT_FOUND, "route not found")
}

async fn request_guard_middleware(
    State(state): State<Arc<ServerState>>,
    request: Request,
    next: Next,
) -> std::result::Result<Response, HttpApiError> {
    let headers = request.headers();
    let host = match headers.get(header::HOST) {
        Some(value) => match value.to_str() {
            Ok(h) => Some(h.to_string()),
            Err(_) => return Err(HttpApiError::new(StatusCode::FORBIDDEN, "host not allowed")),
        },
        None => request.uri().authority().map(|a| a.as_str().to_string()),
    };

    if state.security.loopback_bind {
        if let Some(h) = host.as_deref() {
            if !is_loopback_host_header(h) {
                return Err(HttpApiError::new(StatusCode::FORBIDDEN, "host not allowed"));
            }
        }
    }

    match headers.get(header::ORIGIN) {
        Some(origin) => {
            let allowed = origin.to_str().ok().is_some_and(|raw| {
                origin_allowed(raw, host.as_deref(), &state.security.cors_origins)
            });
            if !allowed {
                return Err(HttpApiError::new(
                    StatusCode::FORBIDDEN,
                    "cross-origin request refused",
                ));
            }
        }
        None => {
            let cross_site = headers
                .get("sec-fetch-site")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("cross-site"));
            if cross_site {
                return Err(HttpApiError::new(
                    StatusCode::FORBIDDEN,
                    "cross-origin request refused",
                ));
            }
        }
    }

    Ok(next.run(request).await)
}

async fn auth_middleware(
    State(state): State<Arc<ServerState>>,
    request: Request,
    next: Next,
) -> std::result::Result<Response, HttpApiError> {
    if request.uri().path() == "/health" || request.method() == Method::OPTIONS {
        return Ok(next.run(request).await);
    }

    let Some(expected) = state.token.as_deref() else {
        return Ok(next.run(request).await);
    };

    let provided = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim);

    let authorized =
        provided.is_some_and(|tok| constant_time_eq(tok.as_bytes(), expected.as_bytes()));
    if !authorized {
        return Err(HttpApiError::new(
            StatusCode::UNAUTHORIZED,
            "missing or invalid Authorization: Bearer <token>",
        ));
    }

    Ok(next.run(request).await)
}

fn generate_session_token() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    hex_encode(bytes)
}

fn normalize_origin(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let parsed = Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return None;
    }
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || !matches!(parsed.path(), "" | "/")
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || trimmed.contains('*')
    {
        return None;
    }
    Some(parsed.origin().ascii_serialization())
}

fn is_loopback_host_header(host: &str) -> bool {
    let host = host.trim();
    if host.is_empty() || host.contains(['/', '@', '?', '#', '\\']) {
        return false;
    }
    let Ok(parsed) = Url::parse(&format!("http://{host}")) else {
        return false;
    };
    match parsed.host() {
        Some(Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

fn origin_allowed(origin: &str, request_host: Option<&str>, cors_origins: &[String]) -> bool {
    let Some(normalized) = normalize_origin(origin) else {
        return false;
    };
    if cors_origins.contains(&normalized) {
        return true;
    }
    request_host
        .and_then(|h| normalize_origin(&format!("http://{h}")))
        .is_some_and(|own| own == normalized)
}
