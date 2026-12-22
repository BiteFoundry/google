use super::*;
use axum::{
    extract::Query,
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use google_core::{GoogleEndpoints, GoogleHttpClient, GoogleHttpConfig, StaticTokenProvider};
use serde_json::json;
use std::{collections::HashMap, sync::Arc};
use tokio::net::TcpListener;

const ID: &str = "1BxiMVs0XRA5nFMdKvBdBZjgmUUqptlbs74OgvE2upms";

async fn service(app: Router) -> GdocsService {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let cfg = GoogleHttpConfig {
        endpoints: GoogleEndpoints::single_base(&base),
        max_retries: 0,
        ..Default::default()
    };
    let http = GoogleHttpClient::new(cfg, Arc::new(StaticTokenProvider::new("mock"))).unwrap();
    let meta = AccountMeta {
        account: "test".into(),
        auth_mode: "oauth".into(),
        email: None,
        granted_scopes: vec![],
    };
    GdocsService::new_live(
        GdocsApiClient::new(http),
        GoogleStorage::open_in_memory().unwrap(),
        meta,
        false,
    )
}

#[tokio::test]
async fn comments_include_unresolved_thread_on_second_page() {
    let svc = service(Router::new().route(
        "/drive/v3/files/{id}/comments",
        get(|Query(q): Query<HashMap<String, String>>| async move {
            assert!(q["fields"].contains("nextPageToken"));
            assert_eq!(q["pageSize"], "100");
            if let Some(token) = q.get("pageToken") {
                assert_eq!(token, "p+2&");
                Json(json!({"comments":[{"id":"101","resolved":false}]}))
            } else {
                let comments: Vec<_> = (1..=100)
                    .map(|id| json!({"id":id.to_string(),"resolved":true}))
                    .collect();
                Json(json!({"nextPageToken":"p+2&","comments":comments}))
            }
        }),
    ))
    .await;
    let all = svc.list_comments(ID, false).await.unwrap();
    assert_eq!(all.len(), 101);
    assert_eq!(all[100].id, "101");
    assert_eq!(svc.list_comments(ID, true).await.unwrap(), &all[100..]);
}

#[tokio::test]
async fn comments_reject_token_cycle_without_stacking_query_parameters() {
    let svc = service(Router::new().route(
        "/drive/v3/files/{id}/comments",
        get(|uri: axum::http::Uri| async move {
            let tokens: Vec<_> = url::form_urlencoded::parse(uri.query().unwrap().as_bytes())
                .filter(|(k, _)| k == "pageToken")
                .map(|(_, v)| v)
                .collect();
            assert!(tokens.len() <= 1);
            let next = if tokens.first().is_some_and(|s| s == "A") {
                "B"
            } else {
                "A"
            };
            Json(json!({"nextPageToken":next, "comments":[{"id":"partial"}]}))
        }),
    ))
    .await;
    let err = tokio::time::timeout(Duration::from_secs(5), svc.list_comments(ID, false))
        .await
        .unwrap()
        .unwrap_err();
    assert!(err.to_string().contains("repeated nextPageToken"));
}

async fn create_service(status: StatusCode) -> GdocsService {
    let fail = move || async move { (status, Json(json!({"error":{"message":"refused"}}))) };
    service(
        Router::new()
            .route(
                "/v1/documents",
                post(|| async { Json(json!({"documentId": ID,"revisionId":"r1"})) }),
            )
            .route("/v1/documents/{action}", post(fail))
            .route(
                "/drive/v3/files/{id}",
                get(|| async { Json(json!({"parents":[]})) }).patch(fail),
            ),
    )
    .await
}

fn assert_created(err: GoogleError, stage: &str, status: Option<u16>, code: &str, hint: bool) {
    let message = err.to_string();
    assert_eq!(err.status_code(), status, "{message}");
    assert_eq!(err.error_code(), code);
    assert!(message.contains(&format!("doc_id={ID}")));
    assert!(message.contains(&format!(
        "web_view_link=https://docs.google.com/document/d/{ID}/edit"
    )));
    assert!(message.contains(stage));
    assert_eq!(message.contains("gdocs login --full-drive"), hint);
    assert_eq!(message.contains("folder ID"), hint);
}

#[tokio::test]
async fn append_plan_failure_keeps_created_document() {
    let svc = create_service(StatusCode::FORBIDDEN).await;
    // Public create_doc normalizes whitespace-only Markdown to None before creation.
    let mut plan = plan_create_doc("New", Some("folder"), None).unwrap();
    plan.markdown = Some("  ".into());
    let err = svc.create_from_plan(plan).await.unwrap_err();
    assert_created(
        err,
        "plan_append_markdown",
        Some(400),
        "invalid_argument",
        false,
    );
}

#[tokio::test]
async fn append_denied_keeps_created_document_without_folder_hint() {
    let svc = create_service(StatusCode::FORBIDDEN).await;
    let err = svc
        .create_doc("New", Some("folder"), Some("text"))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("refused"));
    assert_created(
        err,
        "apply_edit_plan",
        Some(403),
        "permission_denied",
        false,
    );
}

#[tokio::test]
async fn move_failure_includes_folder_hint_only_for_403_and_404() {
    for (status, code, hint) in [
        (403, "permission_denied", true),
        (404, "not_found", true),
        (400, "invalid_argument", false),
    ] {
        let svc = create_service(StatusCode::from_u16(status).unwrap()).await;
        let err = svc
            .create_doc("New", Some("folder"), None)
            .await
            .unwrap_err();
        assert_created(err, "move_file_to_parent", Some(status), code, hint);
    }
}

#[tokio::test]
async fn cache_failure_keeps_storage_error_and_created_document() {
    let svc = create_service(StatusCode::FORBIDDEN).await;
    svc.lock_storage()
        .unwrap()
        .pool()
        .write_conn()
        .execute_batch("PRAGMA query_only=ON")
        .unwrap();
    let err = svc.create_doc("New", None, None).await.unwrap_err();
    assert_created(err, "storage.upsert", None, "storage_error", false);
}
