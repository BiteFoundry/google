use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::header::{AUTHORIZATION, RETRY_AFTER};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use google_core::auth::{MemoryTokenStore, TokenSet, TokenStore};
use google_core::config::{AccountProfile, AuthMode};
use google_core::http::{
    parse_retry_after, AccountTokenProvider, BoxFuture, GoogleEndpoints, GoogleHttpClient,
    GoogleHttpConfig, StaticTokenProvider, TokenProvider,
};
use google_core::{GoogleError, Result, SCOPE_DOCS_READ};
use tokio::net::TcpListener;

struct RefreshingMockProvider {
    refreshes: AtomicUsize,
    fresh_token: String,
}

impl TokenProvider for RefreshingMockProvider {
    fn current_token(&self) -> BoxFuture<'_, Result<TokenSet>> {
        Box::pin(async {
            Ok(TokenSet {
                access_token: "stale-token".to_string(),
                refresh_token: Some("refresh".to_string()),
                expires_at_unix: i64::MAX / 2,
                granted_scopes: Vec::new(),
                token_type: "Bearer".to_string(),
            })
        })
    }

    fn refresh_token(&self) -> BoxFuture<'_, Result<TokenSet>> {
        self.refreshes.fetch_add(1, Ordering::SeqCst);
        let fresh = self.fresh_token.clone();
        Box::pin(async move {
            Ok(TokenSet {
                access_token: fresh,
                refresh_token: Some("refresh".to_string()),
                expires_at_unix: i64::MAX / 2,
                granted_scopes: Vec::new(),
                token_type: "Bearer".to_string(),
            })
        })
    }
}

struct FailingRefreshProvider;

impl TokenProvider for FailingRefreshProvider {
    fn current_token(&self) -> BoxFuture<'_, Result<TokenSet>> {
        Box::pin(async {
            Ok(TokenSet {
                access_token: "stale-token".to_string(),
                refresh_token: Some("refresh".to_string()),
                expires_at_unix: i64::MAX / 2,
                granted_scopes: Vec::new(),
                token_type: "Bearer".to_string(),
            })
        })
    }

    fn refresh_token(&self) -> BoxFuture<'_, Result<TokenSet>> {
        Box::pin(async {
            Err(GoogleError::Config(
                "invalid_grant: Token has been expired or revoked".to_string(),
            ))
        })
    }
}

async fn spawn_mock(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn retries_429_respecting_retry_after_and_succeeds() {
    let hits = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route(
            "/doc",
            get(|State(hits): State<Arc<AtomicUsize>>| async move {
                let count = hits.fetch_add(1, Ordering::SeqCst);
                if count == 0 {
                    let mut headers = HeaderMap::new();
                    headers.insert(RETRY_AFTER, HeaderValue::from_static("0"));
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        headers,
                        Json(serde_json::json!({
                            "error": { "code": 429, "message": "Rate limit exceeded" }
                        })),
                    )
                        .into_response();
                }
                (StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response()
            }),
        )
        .with_state(hits.clone());

    let base = spawn_mock(app).await;
    let client = GoogleHttpClient::new(
        GoogleHttpConfig {
            endpoints: GoogleEndpoints::single_base(&base),
            base_backoff_ms: 5,
            max_retries: 3,
            ..GoogleHttpConfig::default()
        },
        Arc::new(StaticTokenProvider::new("tok")),
    )
    .unwrap();

    let val: serde_json::Value = client.get_json(&format!("{base}/doc")).await.unwrap();
    assert_eq!(val["ok"], true);
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn mutations_send_only_once_on_transient_errors() {
    use axum::{extract::Path, routing::any};
    use serde_json::{json, Value};

    let hits = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route(
            "/{status}",
            any(
                |State(hits): State<Arc<AtomicUsize>>, Path(status): Path<u16>| async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    StatusCode::from_u16(status).unwrap()
                },
            ),
        )
        .with_state(hits.clone());
    let base = spawn_mock(app).await;
    let client = GoogleHttpClient::new(
        GoogleHttpConfig {
            max_retries: 2,
            base_backoff_ms: 0,
            ..Default::default()
        },
        Arc::new(StaticTokenProvider::new("tok")),
    )
    .unwrap();
    for status in [429, 500, 502, 503, 504] {
        let url = format!("{base}/{status}");
        for result in [
            client
                .post_json::<_, Value>(&url, &json!({}))
                .await
                .map(drop),
            client
                .patch_json::<_, Value>(&url, &json!({}))
                .await
                .map(drop),
            client.delete(&url).await,
        ] {
            assert_eq!(result.unwrap_err().status_code(), Some(status));
        }
        assert_eq!(hits.swap(0, Ordering::SeqCst), 3, "status {status}");
    }
}

#[tokio::test]
async fn retries_503_and_returns_rate_limited_when_429_exhausted() {
    let hits_503 = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route(
            "/flaky",
            get(|State(hits): State<Arc<AtomicUsize>>| async move {
                if hits.fetch_add(1, Ordering::SeqCst) < 2 {
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(serde_json::json!({ "error": { "message": "Backend unavailable" } })),
                    )
                        .into_response();
                }
                (
                    StatusCode::OK,
                    Json(serde_json::json!({ "recovered": true })),
                )
                    .into_response()
            }),
        )
        .route(
            "/always429",
            get(|| async {
                let mut headers = HeaderMap::new();
                headers.insert(RETRY_AFTER, HeaderValue::from_static("0"));
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    headers,
                    Json(serde_json::json!({ "error": { "message": "Quota exceeded" } })),
                )
            }),
        )
        .with_state(hits_503.clone());

    let base = spawn_mock(app).await;
    let client = GoogleHttpClient::new(
        GoogleHttpConfig {
            endpoints: GoogleEndpoints::single_base(&base),
            base_backoff_ms: 5,
            max_retries: 2,
            ..GoogleHttpConfig::default()
        },
        Arc::new(StaticTokenProvider::new("tok")),
    )
    .unwrap();

    let recovered: serde_json::Value = client.get_json(&format!("{base}/flaky")).await.unwrap();
    assert_eq!(recovered["recovered"], true);
    assert_eq!(hits_503.load(Ordering::SeqCst), 3);

    let err = client
        .get_json::<serde_json::Value>(&format!("{base}/always429"))
        .await
        .unwrap_err();
    assert!(matches!(err, GoogleError::RateLimited { .. }));
    assert!(err.is_retryable());
}

#[tokio::test]
async fn refreshes_token_once_on_401_and_does_not_loop() {
    let app = Router::new()
        .route(
            "/protected",
            get(|headers: HeaderMap| async move {
                let auth = headers
                    .get(AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if auth == "Bearer fresh-token" {
                    (StatusCode::OK, Json(serde_json::json!({ "user": "alice" }))).into_response()
                } else {
                    (
                        StatusCode::UNAUTHORIZED,
                        Json(serde_json::json!({
                            "error": { "code": 401, "message": "Invalid Credentials" }
                        })),
                    )
                        .into_response()
                }
            }),
        )
        .route(
            "/always401",
            get(|| async {
                (
                    StatusCode::UNAUTHORIZED,
                    Json(serde_json::json!({ "error": { "message": "Revoked" } })),
                )
            }),
        );

    let base = spawn_mock(app).await;
    let provider = Arc::new(RefreshingMockProvider {
        refreshes: AtomicUsize::new(0),
        fresh_token: "fresh-token".to_string(),
    });
    let client = GoogleHttpClient::new(
        GoogleHttpConfig {
            endpoints: GoogleEndpoints::single_base(&base),
            base_backoff_ms: 5,
            ..GoogleHttpConfig::default()
        },
        provider.clone(),
    )
    .unwrap();

    let val: serde_json::Value = client.get_json(&format!("{base}/protected")).await.unwrap();
    assert_eq!(val["user"], "alice");
    assert_eq!(provider.refreshes.load(Ordering::SeqCst), 1);

    // Always-401 endpoint must refresh at most once per request, never infinitely.
    let err = client
        .get_json::<serde_json::Value>(&format!("{base}/always401"))
        .await
        .unwrap_err();
    assert!(matches!(err, GoogleError::AuthRequired { .. }));
    assert_eq!(provider.refreshes.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn failed_401_refresh_reports_its_cause() {
    let app = Router::new().route(
        "/always401",
        get(|| async {
            (
                StatusCode::UNAUTHORIZED,
                Json(serde_json::json!({ "error": { "message": "Invalid Credentials" } })),
            )
        }),
    );
    let base = spawn_mock(app).await;
    let client = GoogleHttpClient::new(
        GoogleHttpConfig {
            endpoints: GoogleEndpoints::single_base(&base),
            base_backoff_ms: 5,
            ..GoogleHttpConfig::default()
        },
        Arc::new(FailingRefreshProvider),
    )
    .unwrap();
    let err = client
        .get_json::<serde_json::Value>(&format!("{base}/always401"))
        .await
        .unwrap_err();
    let GoogleError::AuthRequired { hint, .. } = err else {
        panic!("expected AuthRequired, got {err:?}");
    };
    assert!(hint.contains("Invalid Credentials"), "{hint}");
    assert!(
        hint.contains("token refresh failed: ") && hint.contains("invalid_grant"),
        "{hint}"
    );
}

#[tokio::test]
async fn account_token_provider_refreshes_expired_oauth_token_and_persists() {
    let app = Router::new().route(
        "/token",
        post(|| async {
            Json(serde_json::json!({
                "access_token": "ya29.renewed",
                "expires_in": 3600,
                "token_type": "Bearer",
                "scope": SCOPE_DOCS_READ
            }))
        }),
    );
    let base = spawn_mock(app).await;

    // Unix keeps renewing already-configured legacy names that new logins refuse.
    let accounts: &[&str] = if cfg!(windows) {
        &["work"]
    } else {
        &["work", "con.txt", "work."]
    };
    for &account in accounts {
        let store = Arc::new(MemoryTokenStore::with_token(
            account,
            TokenSet {
                access_token: "ya29.expired".to_string(),
                refresh_token: Some("1//refresh-xyz".to_string()),
                expires_at_unix: 1, // expired long ago
                granted_scopes: vec![SCOPE_DOCS_READ.to_string()],
                token_type: "Bearer".to_string(),
            },
        ));

        let profile = AccountProfile {
            auth_mode: AuthMode::OAuth,
            client_id: Some("cid.apps.googleusercontent.com".to_string()),
            ..AccountProfile::default()
        };
        let provider = AccountTokenProvider::new(
            account,
            profile,
            store.clone(),
            reqwest::Client::new(),
            format!("{base}/token"),
            "gdocs",
        );

        let tok = provider.current_token().await.unwrap();
        assert_eq!(tok.access_token, "ya29.renewed", "{account}");
        assert_eq!(tok.refresh_token.as_deref(), Some("1//refresh-xyz"));

        let persisted = store.load(account).unwrap().unwrap();
        assert_eq!(persisted.access_token, "ya29.renewed", "{account}");
    }
}

#[tokio::test]
async fn maps_google_error_bodies_to_typed_errors() {
    let app = Router::new()
        .route(
            "/scope",
            get(|| async {
                (
                    StatusCode::FORBIDDEN,
                    Json(serde_json::json!({
                        "error": {
                            "code": 403,
                            "status": "PERMISSION_DENIED",
                            "message": "Request had insufficient authentication scopes.",
                            "errors": [{ "reason": "insufficientPermissions" }]
                        }
                    })),
                )
            }),
        )
        .route(
            "/missing",
            get(|| async {
                (
                    StatusCode::NOT_FOUND,
                    Json(serde_json::json!({
                        "error": { "code": 404, "message": "Requested entity was not found." }
                    })),
                )
            }),
        )
        .route(
            "/conflict",
            get(|| async {
                (
                    StatusCode::PRECONDITION_FAILED,
                    Json(serde_json::json!({
                        "error": { "code": 412, "message": "Revision ID does not match" }
                    })),
                )
            }),
        )
        .route(
            "/bad-rev",
            get(|| async {
                (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({
                        "error": {
                            "code": 400,
                            "status": "FAILED_PRECONDITION",
                            "message": "The required revision ID does not match."
                        }
                    })),
                )
            }),
        );

    let base = spawn_mock(app).await;
    let client = GoogleHttpClient::new(
        GoogleHttpConfig {
            endpoints: GoogleEndpoints::single_base(&base),
            max_retries: 0,
            ..GoogleHttpConfig::default()
        },
        Arc::new(StaticTokenProvider::new("tok")),
    )
    .unwrap();

    assert!(matches!(
        client
            .get_json::<serde_json::Value>(&format!("{base}/scope"))
            .await
            .unwrap_err(),
        GoogleError::InsufficientScope { .. }
    ));
    assert!(matches!(
        client
            .get_json::<serde_json::Value>(&format!("{base}/missing"))
            .await
            .unwrap_err(),
        GoogleError::NotFound { .. }
    ));
    assert!(matches!(
        client
            .get_json::<serde_json::Value>(&format!("{base}/conflict"))
            .await
            .unwrap_err(),
        GoogleError::RevisionConflict { .. }
    ));
    assert!(matches!(
        client
            .get_json::<serde_json::Value>(&format!("{base}/bad-rev"))
            .await
            .unwrap_err(),
        GoogleError::RevisionConflict { .. }
    ));
}

#[test]
fn parses_retry_after_seconds_and_http_date() {
    let secs = HeaderValue::from_static("12");
    assert_eq!(
        parse_retry_after(Some(&secs)),
        Some(Duration::from_secs(12))
    );

    let past_date = HeaderValue::from_static("Wed, 21 Oct 2015 07:28:00 GMT");
    assert_eq!(
        parse_retry_after(Some(&past_date)),
        Some(Duration::from_secs(0))
    );

    let invalid = HeaderValue::from_static("not-a-delay");
    assert_eq!(parse_retry_after(Some(&invalid)), None);
}

#[tokio::test]
async fn sends_x_goog_user_project_header_only_when_configured() {
    let app = Router::new().route(
        "/quota-check",
        get(|headers: HeaderMap| async move {
            let header_val = headers
                .get("x-goog-user-project")
                .and_then(|v| v.to_str().ok())
                .map(ToOwned::to_owned);
            Json(serde_json::json!({ "quota_project": header_val }))
        }),
    );
    let base = spawn_mock(app).await;

    // 1. Configured quota_project_id -> header is attached.
    let with_proj = GoogleHttpClient::new(
        GoogleHttpConfig {
            endpoints: GoogleEndpoints::single_base(&base),
            quota_project_id: Some("my-quota-proj-42".to_string()),
            max_retries: 0,
            ..GoogleHttpConfig::default()
        },
        Arc::new(StaticTokenProvider::new("tok")),
    )
    .unwrap();
    let res: serde_json::Value = with_proj
        .get_json(&format!("{base}/quota-check"))
        .await
        .unwrap();
    assert_eq!(res["quota_project"], "my-quota-proj-42");

    // 2. None -> header is omitted.
    let without_proj = GoogleHttpClient::new(
        GoogleHttpConfig {
            endpoints: GoogleEndpoints::single_base(&base),
            quota_project_id: None,
            max_retries: 0,
            ..GoogleHttpConfig::default()
        },
        Arc::new(StaticTokenProvider::new("tok")),
    )
    .unwrap();
    let res_none: serde_json::Value = without_proj
        .get_json(&format!("{base}/quota-check"))
        .await
        .unwrap();
    assert!(res_none["quota_project"].is_null());

    // 3. Blank/whitespace -> header is omitted.
    let blank_proj = GoogleHttpClient::new(
        GoogleHttpConfig {
            endpoints: GoogleEndpoints::single_base(&base),
            quota_project_id: Some("   ".to_string()),
            max_retries: 0,
            ..GoogleHttpConfig::default()
        },
        Arc::new(StaticTokenProvider::new("tok")),
    )
    .unwrap();
    let res_blank: serde_json::Value = blank_proj
        .get_json(&format!("{base}/quota-check"))
        .await
        .unwrap();
    assert!(res_blank["quota_project"].is_null());
}
