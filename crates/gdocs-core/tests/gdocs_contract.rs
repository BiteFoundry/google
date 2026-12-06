//! Contract tests for `gdocs-core`: multi-tab parsing, Markdown rendering, UTF-16 safe editing,
//! demo workspace + Korean LIKE search, and local `axum` mock Google Docs/Drive API E2E.

use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use gdocs_core::{
    clamp_delete_end, parse_raw_document, parse_raw_tab, plan_append_markdown,
    plan_replace_section, plan_replace_text, utf16_len, AccountMeta, DemoWorkspace, GdocsApiClient,
    GdocsService, ParseOptions, DEMO_DOC_SPEC_ID,
};
use google_core::{
    GoogleEndpoints, GoogleError, GoogleHttpClient, GoogleHttpConfig, GoogleStorage,
    StaticTokenProvider,
};
use serde_json::{json, Value};
use tokio::net::TcpListener;

const MOCK_DOC_ID: &str = "1BxiMVs0XRA5nFMdKvBdBZjgmUUqptlbs74OgvE2upms";

fn make_bilingual_emoji_doc() -> Value {
    // Exact UTF-16 offsets:
    // para 1 (H1): "설계 개요 🚀\n" -> 1 + 8 + 1 = 10 (설=1,계=1,' '=1,개=1,요=1,' '=1,🚀=2,\n=1 => 9 units: 1..10)
    // para 2:      "🚀 회의록 초안 Alpha\n" -> 🚀(2) ' '(1) 회(1)의(1)록(1) ' '(1) 초(1)안(1) ' '(1) A(1)l(1)p(1)h(1)a(1) \n(1) = 16 units: 10..26
    // para 3 (H2): "Details\n" -> 8 units: 26..34
    // para 4:      "dup token and dup token\n" -> 24 units: 34..58
    // para 5 (H2): "Footer\n" -> 7 units: 58..65
    // para 6:      "끝\n" -> 2 units: 65..67
    json!({
        "documentId": MOCK_DOC_ID,
        "title": "Bilingual Emoji Doc 🚀",
        "revisionId": "rev-100",
        "body": {
            "content": [
                {
                    "startIndex": 1,
                    "endIndex": 10,
                    "paragraph": {
                        "paragraphStyle": { "namedStyleType": "HEADING_1" },
                        "elements": [
                            { "startIndex": 1, "endIndex": 10, "textRun": { "content": "설계 개요 🚀\n" } }
                        ]
                    }
                },
                {
                    "startIndex": 10,
                    "endIndex": 26,
                    "paragraph": {
                        "paragraphStyle": { "namedStyleType": "NORMAL_TEXT" },
                        "elements": [
                            { "startIndex": 10, "endIndex": 26, "textRun": { "content": "🚀 회의록 초안 Alpha\n" } }
                        ]
                    }
                },
                {
                    "startIndex": 26,
                    "endIndex": 34,
                    "paragraph": {
                        "paragraphStyle": { "namedStyleType": "HEADING_2" },
                        "elements": [
                            { "startIndex": 26, "endIndex": 34, "textRun": { "content": "Details\n" } }
                        ]
                    }
                },
                {
                    "startIndex": 34,
                    "endIndex": 58,
                    "paragraph": {
                        "paragraphStyle": { "namedStyleType": "NORMAL_TEXT" },
                        "elements": [
                            { "startIndex": 34, "endIndex": 58, "textRun": { "content": "dup token and dup token\n" } }
                        ]
                    }
                },
                {
                    "startIndex": 58,
                    "endIndex": 65,
                    "paragraph": {
                        "paragraphStyle": { "namedStyleType": "HEADING_2" },
                        "elements": [
                            { "startIndex": 58, "endIndex": 65, "textRun": { "content": "Footer\n" } }
                        ]
                    }
                },
                {
                    "startIndex": 65,
                    "endIndex": 67,
                    "paragraph": {
                        "paragraphStyle": { "namedStyleType": "NORMAL_TEXT" },
                        "elements": [
                            { "startIndex": 65, "endIndex": 67, "textRun": { "content": "끝\n" } }
                        ]
                    }
                }
            ]
        }
    })
}

#[test]
fn parses_multi_tab_and_selects_by_id_or_title() {
    let demo = DemoWorkspace::default_workspace();
    let raw = demo.get_raw_doc(DEMO_DOC_SPEC_ID).unwrap();

    // Default selects first tab
    let tab0 = parse_raw_document(raw, &ParseOptions::default()).unwrap();
    assert_eq!(tab0.tabs.len(), 2);
    assert_eq!(tab0.tab_id, "t.0");
    assert_eq!(tab0.tab_title, "Overview & Architecture");
    assert!(tab0.markdown.contains("# Overview & Architecture 🚀"));
    assert!(tab0.markdown.contains("| Crate | Role | Status |"));
    assert!(tab0
        .markdown
        .contains("- [x] Implement google-core foundation"));
    assert!(tab0
        .markdown
        .contains("- [ ] Ship Wave G2-2 rtt editorial TUI"));
    assert!(tab0
        .links
        .iter()
        .any(|l| l.url == "https://developers.google.com/docs/api"));

    // Select second tab by tabId
    let tab1_by_id = parse_raw_document(
        raw,
        &ParseOptions {
            tab: Some("t.1".to_string()),
            ..ParseOptions::default()
        },
    )
    .unwrap();
    assert_eq!(tab1_by_id.tab_id, "t.1");
    assert!(tab1_by_id.markdown.contains("# 회의록 & 결정사항"));

    // Select second tab by case-insensitive title
    let tab1_by_title = parse_raw_document(
        raw,
        &ParseOptions {
            tab: Some("회의록 & 결정사항".to_string()),
            ..ParseOptions::default()
        },
    )
    .unwrap();
    assert_eq!(tab1_by_title.tab_id, "t.1");

    // Unknown tab returns NotFound with available tab hints
    let err = parse_raw_document(
        raw,
        &ParseOptions {
            tab: Some("missing-tab".to_string()),
            ..ParseOptions::default()
        },
    )
    .unwrap_err();
    assert!(matches!(err, GoogleError::NotFound { .. }));
    assert!(err.to_string().contains("t.0"));
}

#[test]
fn parses_legacy_body_inline_objects_and_rich_text_styles() {
    let raw = json!({
        "documentId": MOCK_DOC_ID,
        "title": "Legacy Rich Doc",
        "revisionId": "rev-legacy",
        "body": {
            "content": [
                {
                    "startIndex": 1,
                    "endIndex": 25,
                    "paragraph": {
                        "paragraphStyle": { "namedStyleType": "NORMAL_TEXT" },
                        "elements": [
                            { "textRun": { "content": "Bold ", "textStyle": { "bold": true } } },
                            { "textRun": { "content": "Italic ", "textStyle": { "italic": true } } },
                            { "textRun": { "content": "Strike", "textStyle": { "strikethrough": true } } },
                            { "inlineObjectElement": { "inlineObjectId": "kix.img42" } },
                            { "textRun": { "content": "\n" } }
                        ]
                    }
                }
            ]
        }
    });

    let detail = parse_raw_document(&raw, &ParseOptions::default()).unwrap();
    assert_eq!(detail.tab_id, "");
    assert_eq!(detail.tabs.len(), 1);
    assert!(detail.markdown.contains("**Bold**"));
    assert!(detail.markdown.contains("*Italic*"));
    assert!(detail.markdown.contains("~~Strike~~"));
    assert!(detail
        .markdown
        .contains("![image](gdocs-inline://kix.img42)"));
}

#[test]
fn compact_truncation_respects_budget_and_full_override() {
    let long_para = format!("{}\n", "가나다라마바사아자차 ".repeat(1_000));
    let raw = json!({
        "documentId": MOCK_DOC_ID,
        "title": "Long Doc",
        "revisionId": "rev-long",
        "body": {
            "content": [
                {
                    "startIndex": 1,
                    "endIndex": 10,
                    "paragraph": {
                        "paragraphStyle": { "namedStyleType": "HEADING_1" },
                        "elements": [{ "textRun": { "content": "Intro\n" } }]
                    }
                },
                {
                    "startIndex": 10,
                    "endIndex": 12000,
                    "paragraph": {
                        "paragraphStyle": { "namedStyleType": "NORMAL_TEXT" },
                        "elements": [{ "textRun": { "content": long_para } }]
                    }
                }
            ]
        }
    });

    let compact = parse_raw_document(&raw, &ParseOptions::default()).unwrap();
    assert!(compact.omitted_chars > 0);
    assert!(compact.markdown.chars().count() <= 8_000);
    assert!(compact.compact_hint.as_deref().unwrap().contains("--full"));

    let full = parse_raw_document(
        &raw,
        &ParseOptions {
            full: true,
            ..ParseOptions::default()
        },
    )
    .unwrap();
    assert_eq!(full.omitted_chars, 0);
    assert!(full.compact_hint.is_none());
    assert!(full.markdown.chars().count() > 8_000);
}

#[test]
fn utf16_len_and_trailing_newline_protection() {
    assert_eq!(utf16_len("회의록"), 3);
    assert_eq!(utf16_len("🚀"), 2);
    assert_eq!(utf16_len("🚀 회의록"), 6);
    assert_eq!(clamp_delete_end(67, 67), 66);
    assert_eq!(clamp_delete_end(70, 67), 66);
    assert_eq!(clamp_delete_end(50, 67), 50);
}

#[test]
fn replace_text_handles_korean_emoji_utf16_and_strict_uniqueness() {
    let raw = make_bilingual_emoji_doc();
    let parsed = parse_raw_tab(&raw, None).unwrap();

    // "회의록" sits right after "🚀 " at para 2 (starts at UTF-16 index 10):
    // 10..12 = 🚀, 12..13 = ' ', 13..16 = 회의록!
    let plan = plan_replace_text(&parsed, "회의록", "결정안 🚀", None).unwrap();
    assert_eq!(plan.prev_revision_id, "rev-100");
    assert_eq!(plan.batch_requests.len(), 2);
    assert_eq!(
        plan.batch_requests[0]["deleteContentRange"]["range"]["startIndex"],
        13
    );
    assert_eq!(
        plan.batch_requests[0]["deleteContentRange"]["range"]["endIndex"],
        16
    );
    assert_eq!(
        plan.batch_requests[1]["insertText"]["location"]["index"],
        13
    );
    assert_eq!(plan.batch_requests[1]["insertText"]["text"], "결정안 🚀");

    let dry = plan.into_dry_run();
    assert!(dry.unified_diff.contains("-🚀 회의록 초안 Alpha"));
    assert!(dry.unified_diff.contains("+🚀 결정안 🚀 초안 Alpha"));

    // 0 matches -> NotFound
    let err_zero = plan_replace_text(&parsed, "nonexistent phrase", "x", None).unwrap_err();
    assert!(matches!(err_zero, GoogleError::NotFound { .. }));

    // 2 matches -> InvalidInput with exact count
    let err_two = plan_replace_text(&parsed, "dup token", "unique", None).unwrap_err();
    assert!(err_two.to_string().contains("Found 2 matches"));
}

#[test]
fn replace_section_enforces_uniqueness_and_protects_final_newline() {
    let raw = make_bilingual_emoji_doc();
    let parsed = parse_raw_tab(&raw, None).unwrap();

    // Footer is the final section (body_start=65, end=67, body_end=67).
    // Trailing newline at 66 MUST be protected: delete range must be 65..66!
    let plan =
        plan_replace_section(&parsed, "footer", "Updated **footer**", Some("rev-custom")).unwrap();
    assert_eq!(plan.prev_revision_id, "rev-custom");
    let body = plan.build_batch_update_body();
    assert_eq!(body["writeControl"]["requiredRevisionId"], "rev-custom");
    assert_eq!(
        plan.batch_requests[0]["deleteContentRange"]["range"]["startIndex"],
        65
    );
    assert_eq!(
        plan.batch_requests[0]["deleteContentRange"]["range"]["endIndex"],
        66
    );
    assert_eq!(
        plan.batch_requests[1]["insertText"]["location"]["index"],
        65
    );
    assert_eq!(
        plan.batch_requests[2]["updateTextStyle"]["textStyle"]["bold"],
        true
    );

    // 0 matches -> NotFound
    let missing = plan_replace_section(&parsed, "No Such Heading", "body", None).unwrap_err();
    assert!(matches!(missing, GoogleError::NotFound { .. }));

    // 2 duplicate headings -> Ambiguous error with candidate list
    let dup_doc = json!({
        "documentId": MOCK_DOC_ID,
        "title": "Dup Headings",
        "revisionId": "rev-dup",
        "body": {
            "content": [
                {
                    "startIndex": 1, "endIndex": 7,
                    "paragraph": {
                        "paragraphStyle": { "namedStyleType": "HEADING_2" },
                        "elements": [{ "startIndex": 1, "endIndex": 7, "textRun": { "content": "Notes\n" } }]
                    }
                },
                {
                    "startIndex": 7, "endIndex": 13,
                    "paragraph": {
                        "paragraphStyle": { "namedStyleType": "HEADING_2" },
                        "elements": [{ "startIndex": 7, "endIndex": 13, "textRun": { "content": "Notes\n" } }]
                    }
                }
            ]
        }
    });
    let dup_parsed = parse_raw_tab(&dup_doc, None).unwrap();
    let ambig = plan_replace_section(&dup_parsed, "notes", "new", None).unwrap_err();
    assert!(ambig.to_string().contains("ambiguous (2 matches)"));
}

#[test]
fn append_markdown_includes_tab_id_and_styles_on_multitab_doc() {
    let demo = DemoWorkspace::default_workspace();
    let raw = demo.get_raw_doc(DEMO_DOC_SPEC_ID).unwrap();
    let parsed = parse_raw_tab(raw, Some("t.1")).unwrap();

    let plan = plan_append_markdown(&parsed, "## 후속 조치\n**중요** 확인 완료 🚀", None).unwrap();
    assert_eq!(plan.tab_id, "t.1");
    assert_eq!(
        plan.batch_requests[0]["insertText"]["location"]["tabId"],
        "t.1"
    );
    let has_heading = plan.batch_requests.iter().any(|req| {
        req["updateParagraphStyle"]["paragraphStyle"]["namedStyleType"] == "HEADING_2"
            && req["updateParagraphStyle"]["range"]["tabId"] == "t.1"
    });
    let has_bold = plan.batch_requests.iter().any(|req| {
        req["updateTextStyle"]["textStyle"]["bold"] == true
            && req["updateTextStyle"]["range"]["tabId"] == "t.1"
    });
    assert!(has_heading);
    assert!(has_bold);
}

#[tokio::test]
async fn demo_service_supports_korean_short_like_search_and_readonly_guards() {
    let svc = GdocsService::new_demo(false).unwrap();
    let docs = svc.list_docs(None, false, None, 10).await.unwrap();
    assert_eq!(docs.len(), 4);

    // 2-char Korean query triggers SQLite LIKE fallback cleanly
    let hits = svc.search_docs("회의", false, 10).await.unwrap();
    assert!(!hits.is_empty());
    assert!(hits.iter().all(|h| h.source == "local_like"));

    // Dry-run works offline on demo docs without remote mutation
    let dry = svc
        .append_doc_markdown(DEMO_DOC_SPEC_ID, Some("t.1"), "추가 메모", None, true)
        .await
        .unwrap();
    assert!(!dry.applied);
    assert!(dry.dry_run.is_some());

    // Live write on demo service returns helpful error
    let live_err = svc
        .append_doc_markdown(DEMO_DOC_SPEC_ID, Some("t.1"), "추가 메모", None, false)
        .await
        .unwrap_err();
    assert!(live_err.to_string().contains("--demo"));
}

#[derive(Clone)]
struct MockGoogleState {
    doc_json: Arc<Mutex<Value>>,
    batch_calls: Arc<AtomicUsize>,
    last_batch_body: Arc<Mutex<Option<Value>>>,
    force_412: Arc<Mutex<bool>>,
    moved_parent: Arc<Mutex<Option<String>>>,
}

async fn spawn_mock_google_api() -> (String, MockGoogleState) {
    let state = MockGoogleState {
        doc_json: Arc::new(Mutex::new(make_bilingual_emoji_doc())),
        batch_calls: Arc::new(AtomicUsize::new(0)),
        last_batch_body: Arc::new(Mutex::new(None)),
        force_412: Arc::new(Mutex::new(false)),
        moved_parent: Arc::new(Mutex::new(None)),
    };

    let app = Router::new()
        .route(
            "/v1/documents/{doc_id}",
            get(
                |State(st): State<MockGoogleState>, Path(doc_id): Path<String>| async move {
                    if doc_id.ends_with(":batchUpdate") {
                        return (StatusCode::BAD_REQUEST, "wrong route").into_response();
                    }
                    let doc = st.doc_json.lock().unwrap().clone();
                    Json(doc).into_response()
                },
            )
            .post(
                |State(st): State<MockGoogleState>,
                 Path(action): Path<String>,
                 Json(body): Json<Value>| async move {
                    assert!(action.ends_with(":batchUpdate"));
                    st.batch_calls.fetch_add(1, Ordering::SeqCst);
                    *st.last_batch_body.lock().unwrap() = Some(body.clone());

                    let should_conflict = *st.force_412.lock().unwrap()
                        || body["writeControl"]["requiredRevisionId"].as_str() == Some("rev-stale");
                    if should_conflict {
                        return (
                            StatusCode::PRECONDITION_FAILED,
                            Json(json!({
                                "error": {
                                    "code": 412,
                                    "status": "FAILED_PRECONDITION",
                                    "message": "The document revision has changed"
                                }
                            })),
                        )
                            .into_response();
                    }

                    Json(json!({
                        "documentId": MOCK_DOC_ID,
                        "writeControl": { "requiredRevisionId": "rev-101" }
                    }))
                    .into_response()
                },
            ),
        )
        .route(
            "/v1/documents",
            post(
                |State(st): State<MockGoogleState>, Json(payload): Json<Value>| async move {
                    let title = payload["title"].as_str().unwrap_or("Untitled").to_string();
                    let created = json!({
                        "documentId": "1NewCreatedDocId1234567890",
                        "title": title,
                        "revisionId": "rev-new-1",
                        "body": {
                            "content": [{
                                "startIndex": 1,
                                "endIndex": 2,
                                "paragraph": {
                                    "paragraphStyle": { "namedStyleType": "NORMAL_TEXT" },
                                    "elements": [{ "startIndex": 1, "endIndex": 2, "textRun": { "content": "\n" } }]
                                }
                            }]
                        }
                    });
                    *st.doc_json.lock().unwrap() = created.clone();
                    Json(created).into_response()
                },
            ),
        )
        .route(
            "/drive/v3/files",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                assert_eq!(q["supportsAllDrives"], "true");
                assert_eq!(q["includeItemsFromAllDrives"], "true");
                // Drive rejects orderBy with a fullText search (400).
                let full_text = q["q"].contains("fullText contains");
                assert_eq!(
                    q.get("orderBy").map(String::as_str),
                    (!full_text).then_some("modifiedTime desc")
                );
                Json(json!({
                    "files": [{
                        "id": MOCK_DOC_ID,
                        "name": "Bilingual Emoji Doc 🚀",
                        "mimeType": "application/vnd.google-apps.document",
                        "modifiedTime": "2026-11-28T10:00:00Z",
                        "parents": ["folder-abc"],
                        "webViewLink": format!("https://docs.google.com/document/d/{MOCK_DOC_ID}/edit"),
                        "owners": [{ "displayName": "Jiwon Park" }],
                        "starred": true
                    }]
                }))
            }),
        )
        .route(
            "/drive/v3/files/{file_id}",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                assert_eq!(q["fields"], "parents");
                assert_eq!(q["supportsAllDrives"], "true");
                Json(json!({ "parents": ["previous-folder"] }))
            }).patch(
                |State(st): State<MockGoogleState>,
                 Path(file_id): Path<String>,
                 Query(q): Query<HashMap<String, String>>| async move {
                    assert_eq!(q["supportsAllDrives"], "true");
                    assert_eq!(q["removeParents"], "previous-folder");
                    *st.moved_parent.lock().unwrap() = q.get("addParents").cloned();
                    Json(json!({
                        "id": file_id,
                        "parents": [q.get("addParents").cloned().unwrap_or_default()]
                    }))
                },
            ),
        )
        .route(
            "/drive/v3/files/{file_id}/comments",
            get(|| async {
                Json(json!({
                    "comments": [
                        {
                            "id": "c-1",
                            "content": "Open issue",
                            "resolved": false,
                            "quotedFileContent": { "value": "회의록" },
                            "author": { "displayName": "Alex" },
                            "createdTime": "2026-11-28T01:00:00Z",
                            "replies": []
                        },
                        {
                            "id": "c-2",
                            "content": "Already done",
                            "resolved": true,
                            "author": { "displayName": "Devon" },
                            "createdTime": "2026-11-27T01:00:00Z",
                            "replies": []
                        }
                    ]
                }))
            })
            .post(|Path(id): Path<String>, Json(body): Json<Value>| async move {
                match id.as_str() {
                    "missing-doc-12345" => return StatusCode::NOT_FOUND.into_response(),
                    "forbidden-doc-12345" => return StatusCode::FORBIDDEN.into_response(),
                    _ => {}
                }
                Json(json!({
                    "id": "c-new",
                    "content": body["content"].as_str().unwrap_or(""),
                    "resolved": false,
                    "quotedFileContent": body.get("quotedFileContent"),
                    "author": { "displayName": "Me" },
                    "createdTime": "2026-11-29T00:00:00Z",
                    "replies": []
                })).into_response()
            }),
        )
        .with_state(state.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), state)
}

fn live_service_for_mock(base_url: &str, readonly: bool) -> GdocsService {
    let cfg = GoogleHttpConfig {
        endpoints: GoogleEndpoints::single_base(base_url),
        max_retries: 0,
        ..GoogleHttpConfig::default()
    };
    let http = GoogleHttpClient::new(cfg, Arc::new(StaticTokenProvider::new("mock-tok"))).unwrap();
    let api = GdocsApiClient::new(http);
    let storage = GoogleStorage::open_in_memory().unwrap();
    let meta = AccountMeta {
        account: "test".to_string(),
        auth_mode: "oauth".to_string(),
        email: Some("test@example.com".to_string()),
        granted_scopes: vec!["https://www.googleapis.com/auth/documents".to_string()],
    };
    GdocsService::new_live(api, storage, meta, readonly)
}

#[tokio::test]
async fn mock_google_api_e2e_read_list_comments_and_edits() {
    let (base_url, state) = spawn_mock_google_api().await;
    let svc = live_service_for_mock(&base_url, false);

    // 1. get_doc with full URL caches snapshot into SQLite FTS
    let url = format!("https://docs.google.com/document/d/{MOCK_DOC_ID}/edit");
    let detail = svc.get_doc(&url, &ParseOptions::default()).await.unwrap();
    assert_eq!(detail.doc_id, MOCK_DOC_ID);
    assert_eq!(detail.revision_id, "rev-100");
    assert_eq!(detail.sections.len(), 3);

    // Local Korean 2-char search finds cached snapshot!
    let hits = svc.search_docs("회의", false, 10).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].doc_id, MOCK_DOC_ID);

    // 2. list_docs & list_comments (unresolved filter) + add_comment
    let listed = svc.list_docs(None, false, None, 10).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].doc_id, MOCK_DOC_ID);
    // fullText search omits orderBy; folder-only / whitespace queries keep it (mock asserts).
    let searched = svc.list_docs(None, false, Some("roadmap"), 10).await;
    assert_eq!(searched.unwrap().len(), 1);
    let blank = svc
        .list_docs(Some("folder-abc"), false, Some("   "), 10)
        .await;
    assert_eq!(blank.unwrap().len(), 1);

    let all_comments = svc.list_comments(MOCK_DOC_ID, false).await.unwrap();
    assert_eq!(all_comments.len(), 2);
    let open_comments = svc.list_comments(MOCK_DOC_ID, true).await.unwrap();
    assert_eq!(open_comments.len(), 1);

    let added = svc
        .add_comment(MOCK_DOC_ID, "Looks great!", Some("Alpha"))
        .await
        .unwrap();
    assert_eq!(added.id, "c-new");
    assert_eq!(added.quote.as_deref(), Some("Alpha"));

    for (id, status) in [("missing-doc-12345", 404), ("forbidden-doc-12345", 403)] {
        let err = svc.add_comment(id, "Review", None).await.unwrap_err();
        assert_eq!(err.status_code(), Some(status));
        assert!(err.to_string().contains("drive.file"));
        assert!(err.to_string().contains("gdocs login --full-drive"));
    }

    // 3. dry_run performs ZERO remote batchUpdate calls
    let dry = svc
        .append_doc_markdown(MOCK_DOC_ID, None, "Appended line", None, true)
        .await
        .unwrap();
    assert!(!dry.applied);
    assert_eq!(state.batch_calls.load(Ordering::SeqCst), 0);

    // 4. Live append executes batchUpdate with writeControl.requiredRevisionId
    let applied = svc
        .append_doc_markdown(MOCK_DOC_ID, None, "## Next\n**Done**", None, false)
        .await
        .unwrap();
    assert!(applied.applied);
    assert_eq!(applied.new_revision_id.as_deref(), Some("rev-101"));
    assert_eq!(state.batch_calls.load(Ordering::SeqCst), 1);
    let last_body = state.last_batch_body.lock().unwrap().clone().unwrap();
    assert_eq!(last_body["writeControl"]["requiredRevisionId"], "rev-100");

    // 5. replace_doc_section live
    let replaced = svc
        .replace_doc_section(MOCK_DOC_ID, None, "Details", "New body", None, false)
        .await
        .unwrap();
    assert!(replaced.applied);
    assert_eq!(state.batch_calls.load(Ordering::SeqCst), 2);

    // 5b. Whole-body replace (MCP, HTTP PUT, CLI --replace-all) keeps native writeControl.
    let whole = svc
        .replace_doc_markdown(MOCK_DOC_ID, None, "# Fresh\nBody", None, false)
        .await
        .unwrap();
    assert!(whole.applied);
    let last_body = state.last_batch_body.lock().unwrap().clone().unwrap();
    assert_eq!(last_body["writeControl"]["requiredRevisionId"], "rev-100");
    let stale = svc
        .replace_doc_markdown(MOCK_DOC_ID, None, "# Fresh", Some("rev-stale"), false)
        .await
        .unwrap_err();
    assert!(matches!(stale, GoogleError::RevisionConflict { .. }));

    // 6. Stale prev_revision_id triggers HTTP 412 -> GoogleError::RevisionConflict
    let conflict = svc
        .replace_doc_text(MOCK_DOC_ID, None, "Alpha", "Beta", Some("rev-stale"), false)
        .await
        .unwrap_err();
    assert!(matches!(conflict, GoogleError::RevisionConflict { .. }));
    assert_eq!(conflict.status_code(), Some(412));

    // 7. create_doc with initial Markdown + parent folder move
    let created = svc
        .create_doc("Release Notes", Some("folder-xyz"), Some("# Notes\nReady"))
        .await
        .unwrap();
    assert_eq!(created.doc_id, "1NewCreatedDocId1234567890");
    assert!(created.applied_markdown);
    assert_eq!(
        state.moved_parent.lock().unwrap().as_deref(),
        Some("folder-xyz")
    );
}
