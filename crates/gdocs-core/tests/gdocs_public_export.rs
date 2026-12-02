//! Integration tests for zero-login public shared-link Google Docs Markdown export,
//! SQLite FTS5 caching, private sign-in wall detection, and unauthenticated MCP tools.

use std::collections::HashMap;
use std::sync::Arc;

use axum::{
    extract::{Path, Query},
    http::{header, HeaderMap, StatusCode},
    response::IntoResponse,
    routing::get,
    Router,
};
use gdocs_core::{fetch_public_doc, GdocsMcpHandler, GdocsService, ParseOptions};
use google_core::mcp::{handle_json_line, McpServerConfig};
use google_core::{GoogleError, GoogleStorage};
use serde_json::{json, Value};
use tokio::net::TcpListener;

const PUBLIC_DOC_ID: &str = "1PublicSharedDocId1234567890abcd";
const PRIVATE_HTML_ID: &str = "1PrivateSignInWallDoc1234567890a";
const MISSING_DOC_ID: &str = "1MissingPublicDocId1234567890abc";
const FALLBACK_H1_ID: &str = "1FallbackHeadingDocId1234567890a";
const FALLBACK_ID_ONLY: &str = "1FallbackRawDocId1234567890abcde";
const DRIVE_TEXT_FILE_ID: &str = "12WIa0KTwPPOGr3y8kxsr-mPx3RlEcbRh";
const DRIVE_BINARY_FILE_ID: &str = "1BinaryPdfDriveFileId1234567890a";

const SAMPLE_MD: &str = r#"# 주간 아키텍처 회의록

참고 문서: [BiteFoundry](https://bitefoundry.dev) 및 ![diagram](https://example.com/arch.png).

```bash
# fenced comment must NOT become a heading
echo "[ignored](https://ignored.example)"
```

~~~python
# tilde fenced comment must NOT become a heading
~~~

## Architecture

Local SQLite WAL + FTS5 cache with `[code](https://code.example)` and [Google Docs](https://docs.google.com/document/d/demo/edit "spec").

### Storage Details

Supports 2-char Korean search queries cleanly.

## Action Items

- Ship zero-login shared link reader.
"#;

const TAB2_MD: &str = r#"# Tab Two Notes

Content specific to tab t.2 with [Release Notes](https://github.com/BiteFoundry/google).
"#;

async fn mock_export_handler(
    Path(doc_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    assert_eq!(
        params.get("format").map(String::as_str),
        Some("md"),
        "expected ?format=md query parameter"
    );

    let mut headers = HeaderMap::new();
    match doc_id.as_str() {
        PUBLIC_DOC_ID => {
            headers.insert(
                header::CONTENT_TYPE,
                "text/markdown; charset=utf-8".parse().unwrap(),
            );
            headers.insert(
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"fallback.md\"; filename*=UTF-8''%ED%9A%8C%EC%9D%98%EB%A1%9D.md"
                    .parse()
                    .unwrap(),
            );
            let body = if params.get("tab").map(String::as_str) == Some("t.2") {
                TAB2_MD
            } else {
                SAMPLE_MD
            };
            (StatusCode::OK, headers, body.to_string())
        }
        PRIVATE_HTML_ID => {
            headers.insert(
                header::CONTENT_TYPE,
                "text/html; charset=utf-8".parse().unwrap(),
            );
            (
                StatusCode::OK,
                headers,
                "<!doctype html><html><title>Sign in - Google Accounts</title></html>".to_string(),
            )
        }
        MISSING_DOC_ID => (StatusCode::NOT_FOUND, headers, "Not Found".to_string()),
        FALLBACK_H1_ID => {
            headers.insert(header::CONTENT_TYPE, "text/plain".parse().unwrap());
            (
                StatusCode::OK,
                headers,
                "# Derived From H1\n\nBody text.\n".to_string(),
            )
        }
        FALLBACK_ID_ONLY => {
            headers.insert(header::CONTENT_TYPE, "text/markdown".parse().unwrap());
            (
                StatusCode::OK,
                headers,
                "Just plain body with no headings.\n".to_string(),
            )
        }
        DRIVE_TEXT_FILE_ID => (StatusCode::BAD_REQUEST, headers, "Bad Request".to_string()),
        _ => (StatusCode::FORBIDDEN, headers, "Access denied".to_string()),
    }
}

async fn mock_drive_uc_handler(Query(params): Query<HashMap<String, String>>) -> impl IntoResponse {
    assert_eq!(
        params.get("export").map(String::as_str),
        Some("download"),
        "expected ?export=download query parameter"
    );
    let mut headers = HeaderMap::new();
    match params.get("id").map(String::as_str).unwrap_or("") {
        DRIVE_TEXT_FILE_ID => {
            headers.insert(
                header::CONTENT_TYPE,
                "application/octet-stream".parse().unwrap(),
            );
            // macOS-style Hangul NFD (`신청서`) + NFC (`입력내용`) in raw UTF-8 Content-Disposition
            headers.insert(
                header::CONTENT_DISPOSITION,
                header::HeaderValue::from_bytes(
                    "attachment; filename=\"\u{1109}\u{1175}\u{11AB}\u{110E}\u{1165}\u{11BC}\u{1109}\u{1165}_입력내용_HealthPilot.txt\"".as_bytes(),
                )
                .unwrap(),
            );
            (
                StatusCode::OK,
                headers,
                b"# HealthPilot\n\n\xed\x95\x9c\xea\xb8\x80 \xeb\xb3\xb8\xeb\xac\xb8 \xed\x85\x8c\xec\x8a\xa4\xed\x8a\xb8.\n".to_vec(),
            )
        }
        DRIVE_BINARY_FILE_ID => {
            headers.insert(header::CONTENT_TYPE, "application/pdf".parse().unwrap());
            headers.insert(
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"spec.pdf\"".parse().unwrap(),
            );
            (StatusCode::OK, headers, b"%PDF-1.7\x00binary".to_vec())
        }
        _ => (StatusCode::NOT_FOUND, headers, b"Not Found".to_vec()),
    }
}

async fn spawn_public_mock_server() -> String {
    let app = Router::new()
        .route("/document/d/{id}/export", get(mock_export_handler))
        .route("/uc", get(mock_drive_uc_handler));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn public_export_extracts_korean_title_headings_links_sections_tabs_and_caches_fts() {
    let base = spawn_public_mock_server().await;
    let storage = GoogleStorage::open_in_memory().unwrap();
    let svc = GdocsService::new_public_with_base(storage, reqwest::Client::new(), &base);

    // 1. Full doc fetch extracts Korean UTF-8 Content-Disposition title, ATX headings (ignoring
    //    both ``` and ~~~ fenced code blocks), inline links, and public-export metadata.
    let url = format!("https://docs.google.com/document/d/{PUBLIC_DOC_ID}/edit");
    let detail = svc.get_doc(&url, &ParseOptions::default()).await.unwrap();

    assert_eq!(detail.doc_id, PUBLIC_DOC_ID);
    assert_eq!(detail.title, "회의록");
    assert_eq!(detail.revision_id, "public-export");
    assert_eq!(
        detail.web_view_link,
        format!("https://docs.google.com/document/d/{PUBLIC_DOC_ID}/edit")
    );

    let headings: Vec<(u8, &str)> = detail
        .sections
        .iter()
        .map(|s| (s.level, s.heading.as_str()))
        .collect();
    assert_eq!(
        headings,
        vec![
            (1, "주간 아키텍처 회의록"),
            (2, "Architecture"),
            (3, "Storage Details"),
            (2, "Action Items"),
        ]
    );
    assert!(detail
        .sections
        .iter()
        .all(|s| s.start_utf16 < s.body_start_utf16 && s.body_start_utf16 <= s.end_utf16));
    assert_eq!(detail.links.len(), 2);
    assert_eq!(detail.links[0].text, "BiteFoundry");
    assert_eq!(detail.links[0].url, "https://bitefoundry.dev");
    assert_eq!(detail.links[1].text, "Google Docs");
    assert_eq!(
        detail.links[1].url,
        "https://docs.google.com/document/d/demo/edit"
    );

    // 2. Case-insensitive --section isolation & compact truncation
    let sec = svc
        .get_doc(
            PUBLIC_DOC_ID,
            &ParseOptions {
                section: Some("architecture".to_string()),
                ..ParseOptions::default()
            },
        )
        .await
        .unwrap();
    assert!(sec.markdown.contains("## Architecture"));
    assert!(sec.markdown.contains("### Storage Details"));
    assert!(!sec.markdown.contains("## Action Items"));

    let compact = svc
        .get_doc(
            PUBLIC_DOC_ID,
            &ParseOptions {
                full: false,
                max_chars: 60,
                ..ParseOptions::default()
            },
        )
        .await
        .unwrap();
    assert!(compact.omitted_chars > 0);
    assert!(compact.compact_hint.is_some());

    // 3. ?tab=t.2 forwarded cleanly from shared Google Docs URL
    let tab_url = format!("https://docs.google.com/document/d/{PUBLIC_DOC_ID}/edit?tab=t.2");
    let tab_doc = svc
        .get_doc(&tab_url, &ParseOptions::default())
        .await
        .unwrap();
    assert_eq!(tab_doc.tab_id, "t.2");
    assert!(tab_doc.markdown.contains("Content specific to tab t.2"));

    // 4. Cached in SQLite FTS5 + Korean LIKE search + list_docs + empty comments + read-only guard
    let kr_hits = svc.search_docs("회의", false, 10).await.unwrap();
    assert!(!kr_hits.is_empty());
    assert_eq!(kr_hits[0].doc_id, PUBLIC_DOC_ID);

    let fts_hits = svc.search_docs("SQLite", false, 10).await.unwrap();
    assert!(!fts_hits.is_empty());

    let listed = svc.list_docs(None, false, None, 10).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].doc_id, PUBLIC_DOC_ID);
    assert_eq!(listed[0].title, "회의록");

    let comments = svc.list_comments(PUBLIC_DOC_ID, false).await.unwrap();
    assert!(comments.is_empty());

    let write_err = svc
        .append_doc_markdown(PUBLIC_DOC_ID, None, "## Blocked", None, false)
        .await
        .unwrap_err();
    assert!(matches!(write_err, GoogleError::AuthRequired { .. }));
}

#[tokio::test]
async fn public_export_handles_html_signin_wall_404_and_title_fallbacks() {
    let base = spawn_public_mock_server().await;
    let client = reqwest::Client::new();

    // Private doc returning HTML sign-in wall -> AuthRequired with actionable hint
    let wall_err = fetch_public_doc(&client, &base, PRIVATE_HTML_ID, &ParseOptions::default())
        .await
        .unwrap_err();
    match wall_err {
        GoogleError::AuthRequired { account, hint } => {
            assert_eq!(account, "public");
            assert!(hint.contains("Anyone with the link"));
            assert!(hint.contains("--oauth-file"));
        }
        other => panic!("expected AuthRequired for HTML sign-in wall, got {other:?}"),
    }

    // 404 -> NotFound
    let not_found = fetch_public_doc(&client, &base, MISSING_DOC_ID, &ParseOptions::default())
        .await
        .unwrap_err();
    assert!(matches!(not_found, GoogleError::NotFound { .. }));

    // Title fallback: first # Heading, then doc_id
    let h1_doc = fetch_public_doc(&client, &base, FALLBACK_H1_ID, &ParseOptions::default())
        .await
        .unwrap();
    assert_eq!(h1_doc.title, "Derived From H1");

    let raw_doc = fetch_public_doc(&client, &base, FALLBACK_ID_ONLY, &ParseOptions::default())
        .await
        .unwrap();
    assert_eq!(raw_doc.title, FALLBACK_ID_ONLY);
}

#[tokio::test]
async fn unauthenticated_mcp_reads_public_shared_doc_and_lists_sections() {
    let base = spawn_public_mock_server().await;
    let storage = GoogleStorage::open_in_memory().unwrap();
    let svc = Arc::new(GdocsService::new_public_with_base(
        storage,
        reqwest::Client::new(),
        &base,
    ));
    let handler = GdocsMcpHandler::new(svc);
    let cfg = McpServerConfig::new("gdocs", "0.1.1");

    let shared_url = format!("https://docs.google.com/document/d/{PUBLIC_DOC_ID}/edit");

    let get_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": "get_doc", "arguments": { "doc": shared_url } }
    });
    let get_raw = handle_json_line(&get_req.to_string(), &cfg, &handler)
        .await
        .unwrap();
    let get_json: Value = serde_json::from_str(&get_raw).unwrap();
    assert_eq!(get_json["result"]["isError"], false);
    let get_text = get_json["result"]["content"][0]["text"].as_str().unwrap();
    assert!(get_text.contains("회의록"));
    assert!(get_text.contains("public-export"));

    let sec_req = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": { "name": "list_doc_sections", "arguments": { "doc": PUBLIC_DOC_ID } }
    });
    let sec_raw = handle_json_line(&sec_req.to_string(), &cfg, &handler)
        .await
        .unwrap();
    let sec_json: Value = serde_json::from_str(&sec_raw).unwrap();
    assert_eq!(sec_json["result"]["isError"], false);
    let sec_text = sec_json["result"]["content"][0]["text"].as_str().unwrap();
    assert!(sec_text.contains("Architecture"));
    assert!(sec_text.contains("Action Items"));

    let status_req = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": { "name": "gdocs_status", "arguments": {} }
    });
    let status_raw = handle_json_line(&status_req.to_string(), &cfg, &handler)
        .await
        .unwrap();
    let status_json: Value = serde_json::from_str(&status_raw).unwrap();
    assert_eq!(status_json["result"]["isError"], false);
    let status_text = status_json["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    let status: Value = serde_json::from_str(status_text).unwrap();
    assert_eq!(status["auth_mode"], "public");
}

#[tokio::test]
async fn public_drive_file_url_reads_utf8_text_and_rejects_binary() {
    let base = spawn_public_mock_server().await;
    let storage = GoogleStorage::open_in_memory().unwrap();
    let svc = GdocsService::new_public_with_base(storage, reqwest::Client::new(), &base);

    // 1. Direct `drive.google.com/file/d/<ID>/view?usp=drive_link` with raw UTF-8 Korean filename
    let file_url =
        format!("https://drive.google.com/file/d/{DRIVE_TEXT_FILE_ID}/view?usp=drive_link");
    let detail = svc
        .get_doc(&file_url, &ParseOptions::default())
        .await
        .unwrap();
    assert_eq!(detail.title, "신청서_입력내용_HealthPilot.txt");
    assert!(detail.markdown.contains("한글 본문 테스트"));
    assert_eq!(
        detail.web_view_link,
        format!("https://drive.google.com/file/d/{DRIVE_TEXT_FILE_ID}/view")
    );

    // 2. Raw ID returning HTTP 400 on /document/d/.../export falls back to /uc?export=download
    let fallback = svc
        .get_doc(DRIVE_TEXT_FILE_ID, &ParseOptions::default())
        .await
        .unwrap();
    assert_eq!(fallback.title, "신청서_입력내용_HealthPilot.txt");

    // 3. Binary Drive file returns clear InvalidInput error naming the file
    let bin_url = format!("https://drive.google.com/file/d/{DRIVE_BINARY_FILE_ID}/view");
    let err = svc
        .get_doc(&bin_url, &ParseOptions::default())
        .await
        .unwrap_err();
    match err {
        GoogleError::InvalidInput(msg) => {
            assert!(msg.contains("spec.pdf"));
            assert!(msg.contains("binary"));
        }
        other => panic!("expected InvalidInput for binary file, got {other:?}"),
    }
}
