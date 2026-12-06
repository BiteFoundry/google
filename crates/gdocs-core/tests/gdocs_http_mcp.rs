//! Contract & security tests for the `:8794` local HTTP server (`serve.rs`), its `POST /mcp`
//! endpoint, and all 11 `gdocs` MCP tools (`mcp.rs`).

use std::net::SocketAddr;
use std::sync::Arc;

use axum::{
    extract::Path,
    routing::{get, post},
    Json, Router,
};
use gdocs_core::{
    build_router, build_router_with, resolve_serve_auth, AccountMeta, GdocsApiClient,
    GdocsMcpHandler, GdocsService, RouterSecurity, ServeAuth, DEMO_DOC_SPEC_ID,
};
use google_core::mcp::{handle_json_line, McpServerConfig};
use google_core::{
    GoogleEndpoints, GoogleHttpClient, GoogleHttpConfig, GoogleStorage, StaticTokenProvider,
};
use reqwest::header::{AUTHORIZATION, HOST, ORIGIN};
use serde_json::{json, Value};
use tokio::net::TcpListener;

const LIVE_DOC_ID: &str = "1BxiMVs0XRA5nFMdKvBdBZjgmUUqptlbs74OgvE2upms";

async fn spawn_gdocs_http(token: Option<&str>, read_only: bool) -> String {
    let svc = Arc::new(GdocsService::new_demo(false).unwrap());
    spawn_router(build_router(svc, token.map(str::to_string), read_only)).await
}

async fn spawn_router(router: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{addr}")
}

#[test]
fn serve_auth_refuses_non_loopback_without_token() {
    let lan: SocketAddr = "0.0.0.0:8794".parse().unwrap();
    assert!(resolve_serve_auth(lan, None, false).is_err());
    assert!(resolve_serve_auth(lan, None, true).is_err());
    assert_eq!(
        resolve_serve_auth(lan, Some("top-secret"), false).unwrap(),
        ServeAuth::Token("top-secret".to_string())
    );

    let loopback: SocketAddr = "127.0.0.1:8794".parse().unwrap();
    assert_eq!(
        resolve_serve_auth(loopback, None, true).unwrap(),
        ServeAuth::Keyless
    );
    assert!(matches!(
        resolve_serve_auth(loopback, None, false).unwrap(),
        ServeAuth::GeneratedToken(_)
    ));
    assert!(resolve_serve_auth(loopback, Some("tok"), true).is_err());
}

#[tokio::test]
async fn http_server_security_guards_and_routes() {
    let base = spawn_gdocs_http(Some("secret-token-123"), false).await;
    let client = reqwest::Client::new();

    // 1. /health requires no auth
    let health = client.get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(health.status(), 200);
    let health_json: Value = health.json().await.unwrap();
    assert_eq!(health_json["ok"], true);
    assert_eq!(health_json["service"], "gdocs");

    // 2. Missing or bad Bearer token -> 401
    let no_auth = client
        .get(format!("{base}/api/v1/docs"))
        .send()
        .await
        .unwrap();
    assert_eq!(no_auth.status(), 401);

    let bad_auth = client
        .get(format!("{base}/api/v1/docs"))
        .header(AUTHORIZATION, "Bearer wrong-token")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_auth.status(), 401);

    // 3. Foreign Origin -> 403 Forbidden
    let bad_origin = client
        .get(format!("{base}/api/v1/docs"))
        .header(AUTHORIZATION, "Bearer secret-token-123")
        .header(ORIGIN, "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_origin.status(), 403);

    // 4. Foreign Host (DNS rebinding) -> 403 Forbidden
    let bad_host = client
        .get(format!("{base}/api/v1/docs"))
        .header(AUTHORIZATION, "Bearer secret-token-123")
        .header(HOST, "evil.example:8794")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_host.status(), 403);

    // 5. Cross-site Sec-Fetch-Site -> 403 Forbidden
    let cross_site = client
        .get(format!("{base}/api/v1/docs"))
        .header(AUTHORIZATION, "Bearer secret-token-123")
        .header("sec-fetch-site", "cross-site")
        .send()
        .await
        .unwrap();
    assert_eq!(cross_site.status(), 403);

    // 6. Valid Bearer on all read endpoints
    let docs_resp = client
        .get(format!("{base}/api/v1/docs"))
        .header(AUTHORIZATION, "Bearer secret-token-123")
        .send()
        .await
        .unwrap();
    assert_eq!(docs_resp.status(), 200);
    let docs_json: Value = docs_resp.json().await.unwrap();
    assert_eq!(docs_json["docs"].as_array().unwrap().len(), 4);

    let doc_resp = client
        .get(format!("{base}/api/v1/docs/{DEMO_DOC_SPEC_ID}?tab=t.1"))
        .header(AUTHORIZATION, "Bearer secret-token-123")
        .send()
        .await
        .unwrap();
    assert_eq!(doc_resp.status(), 200);
    let doc_json: Value = doc_resp.json().await.unwrap();
    assert_eq!(doc_json["tab_id"], "t.1");

    let sections_resp = client
        .get(format!("{base}/api/v1/docs/{DEMO_DOC_SPEC_ID}/sections"))
        .header(AUTHORIZATION, "Bearer secret-token-123")
        .send()
        .await
        .unwrap();
    assert_eq!(sections_resp.status(), 200);
    let sec_json: Value = sections_resp.json().await.unwrap();
    assert!(!sec_json["sections"].as_array().unwrap().is_empty());

    let comments_resp = client
        .get(format!(
            "{base}/api/v1/docs/{DEMO_DOC_SPEC_ID}/comments?unresolved=true"
        ))
        .header(AUTHORIZATION, "Bearer secret-token-123")
        .send()
        .await
        .unwrap();
    assert_eq!(comments_resp.status(), 200);
    let cmt_json: Value = comments_resp.json().await.unwrap();
    assert_eq!(cmt_json["comments"].as_array().unwrap().len(), 2);

    let search_resp = client
        .get(format!("{base}/api/v1/search?q=%ED%9A%8C%EC%9D%98"))
        .header(AUTHORIZATION, "Bearer secret-token-123")
        .send()
        .await
        .unwrap();
    assert_eq!(search_resp.status(), 200);
    let search_json: Value = search_resp.json().await.unwrap();
    assert!(!search_json["hits"].as_array().unwrap().is_empty());

    // 7. POST /append with dry_run succeeds when writable
    let append_dry = client
        .post(format!("{base}/api/v1/docs/{DEMO_DOC_SPEC_ID}/append"))
        .header(AUTHORIZATION, "Bearer secret-token-123")
        .json(&json!({ "markdown": "Dry-run line", "dry_run": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(append_dry.status(), 200);
    let append_json: Value = append_dry.json().await.unwrap();
    assert_eq!(append_json["applied"], false);
    assert!(append_json["dry_run"]["unified_diff"]
        .as_str()
        .unwrap()
        .contains("+Dry-run line"));

    // 8. Unknown route -> 404 Not Found
    let unknown = client
        .get(format!("{base}/api/v1/unknown-endpoint"))
        .header(AUTHORIZATION, "Bearer secret-token-123")
        .send()
        .await
        .unwrap();
    assert_eq!(unknown.status(), 404);
}

#[tokio::test]
async fn http_server_read_only_blocks_append_with_403() {
    let base = spawn_gdocs_http(Some("ro-token"), true).await;
    let client = reqwest::Client::new();

    let blocked = client
        .post(format!("{base}/api/v1/docs/{DEMO_DOC_SPEC_ID}/append"))
        .header(AUTHORIZATION, "Bearer ro-token")
        .json(&json!({ "markdown": "Should fail" }))
        .send()
        .await
        .unwrap();
    assert_eq!(blocked.status(), 403);
}

async fn post_mcp(base: &str, token: Option<&str>, body: Value) -> reqwest::Response {
    let mut request = reqwest::Client::new()
        .post(format!("{base}/mcp"))
        .json(&body);
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    request.send().await.unwrap()
}

fn mcp_tool_call(name: &str, arguments: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    })
}

#[tokio::test]
async fn http_mcp_requires_auth_and_combines_read_only_sources() {
    // (readonly account, serve --read-only, --mcp-allow-write, MCP write tools enabled)
    let matrix = [
        (false, false, false, false),
        (false, false, true, true),
        (false, true, true, false),
        (true, false, true, false),
    ];
    for (account_readonly, read_only, mcp_allow_write, mcp_writes) in matrix {
        let case = format!(
            "account_readonly={account_readonly} read_only={read_only} mcp_allow_write={mcp_allow_write}"
        );
        let svc = Arc::new(GdocsService::new_demo(account_readonly).unwrap());
        let security = RouterSecurity {
            read_only,
            mcp_allow_write,
            ..RouterSecurity::default()
        };
        let base = spawn_router(build_router_with(svc, Some("mcp-token".into()), security)).await;

        let list = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" });
        assert_eq!(
            post_mcp(&base, None, list.clone()).await.status(),
            401,
            "{case}"
        );

        let init: Value = post_mcp(
            &base,
            Some("mcp-token"),
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-06-18",
                    "capabilities": {},
                    "clientInfo": { "name": "test", "version": "0" }
                }
            }),
        )
        .await
        .json()
        .await
        .unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "gdocs", "{case}");

        let tools: Value = post_mcp(&base, Some("mcp-token"), list)
            .await
            .json()
            .await
            .unwrap();
        let names: Vec<&str> = tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"get_doc"), "{case}");
        assert_eq!(
            names.contains(&"replace_doc_markdown"),
            mcp_writes,
            "{case}: {names:?}"
        );

        let args =
            json!({ "doc": DEMO_DOC_SPEC_ID, "markdown": "# Replaced body", "dry_run": true });
        let call: Value = post_mcp(
            &base,
            Some("mcp-token"),
            mcp_tool_call("replace_doc_markdown", args),
        )
        .await
        .json()
        .await
        .unwrap();
        assert_eq!(call["result"]["isError"], !mcp_writes, "{case}: {call}");
        if !mcp_writes {
            // HTTP names its own switch; the stdio `--read-only` flag does not apply here.
            let text = call["result"]["content"][0]["text"].as_str().unwrap();
            assert!(text.contains("read-only"), "{case}: {text}");
            assert!(text.contains("--mcp-allow-write"), "{case}: {text}");
            assert!(!text.contains("--read-only"), "{case}: {text}");
        }

        // REST keeps its own rule: only --read-only or a readonly account answers 403.
        let put = reqwest::Client::new()
            .put(format!("{base}/api/v1/docs/{DEMO_DOC_SPEC_ID}"))
            .bearer_auth("mcp-token")
            .json(&json!({ "markdown": "# Replaced body", "dry_run": true }))
            .send()
            .await
            .unwrap();
        let rest_writable = !read_only && !account_readonly;
        assert_eq!(
            put.status(),
            if rest_writable { 200 } else { 403 },
            "{case}"
        );
        if rest_writable {
            let put: Value = put.json().await.unwrap();
            assert_eq!(put["applied"], false, "{case}");
            assert!(
                put["dry_run"]["unified_diff"]
                    .as_str()
                    .unwrap()
                    .contains("+# Replaced body"),
                "{case}: {put}"
            );
        }
    }
}

#[tokio::test]
async fn http_mcp_applies_max_output_chars() {
    let svc = Arc::new(GdocsService::new_demo(false).unwrap());
    let security = RouterSecurity {
        mcp_max_output_chars: 400,
        ..RouterSecurity::default()
    };
    let base = spawn_router(build_router_with(svc, Some("tok".into()), security)).await;
    let args = json!({ "doc": DEMO_DOC_SPEC_ID, "full": true });
    let call: Value = post_mcp(&base, Some("tok"), mcp_tool_call("get_doc", args))
        .await
        .json()
        .await
        .unwrap();
    let text = call["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.chars().count() <= 400, "{text}");
}

async fn spawn_mock_google_for_mcp() -> Arc<GdocsService> {
    let app = Router::new()
        .route(
            "/v1/documents/{doc_id}",
            get(|Path(_id): Path<String>| async {
                Json(json!({
                    "documentId": LIVE_DOC_ID,
                    "title": "MCP Target Doc",
                    "revisionId": "rev-mcp-1",
                    "body": {
                        "content": [
                            {
                                "startIndex": 1, "endIndex": 9,
                                "paragraph": {
                                    "paragraphStyle": { "namedStyleType": "HEADING_1" },
                                    "elements": [{ "startIndex": 1, "endIndex": 9, "textRun": { "content": "Summary\n" } }]
                                }
                            },
                            {
                                "startIndex": 9, "endIndex": 25,
                                "paragraph": {
                                    "paragraphStyle": { "namedStyleType": "NORMAL_TEXT" },
                                    "elements": [{ "startIndex": 9, "endIndex": 25, "textRun": { "content": "UniqueValue123!\n" } }]
                                }
                            }
                        ]
                    }
                }))
            })
            .post(|| async {
                Json(json!({
                    "documentId": LIVE_DOC_ID,
                    "writeControl": { "requiredRevisionId": "rev-mcp-2" }
                }))
            }),
        )
        .route(
            "/v1/documents",
            post(|Json(body): Json<Value>| async move {
                Json(json!({
                    "documentId": "1CreatedViaMcp1234567890",
                    "title": body["title"].as_str().unwrap_or("Untitled"),
                    "revisionId": "rev-created-1",
                    "body": { "content": [{ "startIndex": 1, "endIndex": 2, "paragraph": { "elements": [{ "startIndex": 1, "endIndex": 2, "textRun": { "content": "\n" } }] } }] }
                }))
            }),
        )
        .route(
            "/drive/v3/files",
            get(|| async {
                Json(json!({
                    "files": [{
                        "id": LIVE_DOC_ID,
                        "name": "MCP Target Doc",
                        "mimeType": "application/vnd.google-apps.document",
                        "modifiedTime": "2026-11-28T10:00:00Z"
                    }]
                }))
            }),
        )
        .route(
            "/drive/v3/files/{doc_id}/comments",
            get(|| async {
                Json(json!({
                    "comments": [{
                        "id": "c-mcp-1",
                        "content": "Review comment",
                        "resolved": false,
                        "author": { "displayName": "Reviewer" }
                    }]
                }))
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cfg = GoogleHttpConfig {
        endpoints: GoogleEndpoints::single_base(format!("http://{addr}")),
        max_retries: 0,
        ..GoogleHttpConfig::default()
    };
    let http = GoogleHttpClient::new(cfg, Arc::new(StaticTokenProvider::new("mcp-tok"))).unwrap();
    let api = GdocsApiClient::new(http);
    let storage = GoogleStorage::open_in_memory().unwrap();
    Arc::new(GdocsService::new_live(
        api,
        storage,
        AccountMeta {
            account: "mcp-user".to_string(),
            auth_mode: "oauth".to_string(),
            email: Some("mcp@example.com".to_string()),
            granted_scopes: vec!["https://www.googleapis.com/auth/documents".to_string()],
        },
        false,
    ))
}

async fn call_mcp(
    cfg: &McpServerConfig,
    handler: &GdocsMcpHandler,
    name: &str,
    args: Value,
) -> Value {
    let req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": name, "arguments": args }
    });
    let resp = handle_json_line(&req.to_string(), cfg, handler)
        .await
        .unwrap();
    serde_json::from_str(&resp).unwrap()
}

#[tokio::test]
async fn mcp_registers_all_11_tools_and_executes_read_and_write() {
    let svc = spawn_mock_google_for_mcp().await;
    let handler = GdocsMcpHandler::new(svc);
    let cfg = McpServerConfig::new("gdocs", "0.1.0");

    // 1. tools/list has exact 11 tools
    let list_raw = handle_json_line(
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
        &cfg,
        &handler,
    )
    .await
    .unwrap();
    let list_json: Value = serde_json::from_str(&list_raw).unwrap();
    let names: Vec<&str> = list_json["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 11);
    for expected in [
        "get_doc",
        "list_doc_sections",
        "list_docs",
        "search_docs",
        "list_doc_comments",
        "gdocs_status",
        "create_doc",
        "append_doc_markdown",
        "replace_doc_section",
        "replace_doc_text",
        "replace_doc_markdown",
    ] {
        assert!(names.contains(&expected), "missing MCP tool {expected}");
    }
    for tool in list_json["result"]["tools"].as_array().unwrap() {
        let destructive = matches!(
            tool["name"].as_str(),
            Some("replace_doc_section" | "replace_doc_markdown")
        );
        assert_eq!(
            tool["annotations"]["destructiveHint"], destructive,
            "{tool}"
        );
    }

    // 2. Execute all 6 read tools
    let get_res = call_mcp(&cfg, &handler, "get_doc", json!({ "doc": LIVE_DOC_ID })).await;
    assert_eq!(get_res["result"]["isError"], false);
    assert!(get_res["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("UniqueValue123!"));

    let sec_res = call_mcp(
        &cfg,
        &handler,
        "list_doc_sections",
        json!({ "doc": LIVE_DOC_ID }),
    )
    .await;
    assert_eq!(sec_res["result"]["isError"], false);
    assert!(sec_res["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Summary"));

    let list_res = call_mcp(&cfg, &handler, "list_docs", json!({ "limit": 5 })).await;
    assert_eq!(list_res["result"]["isError"], false);

    let search_res = call_mcp(
        &cfg,
        &handler,
        "search_docs",
        json!({ "query": "UniqueValue123" }),
    )
    .await;
    assert_eq!(search_res["result"]["isError"], false);
    assert!(search_res["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains(LIVE_DOC_ID));

    let cmt_res = call_mcp(
        &cfg,
        &handler,
        "list_doc_comments",
        json!({ "doc": LIVE_DOC_ID, "unresolved_only": true }),
    )
    .await;
    assert_eq!(cmt_res["result"]["isError"], false);
    assert!(cmt_res["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("c-mcp-1"));

    let status_res = call_mcp(&cfg, &handler, "gdocs_status", json!({})).await;
    assert_eq!(status_res["result"]["isError"], false);
    assert!(status_res["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("mcp-user"));

    // 3. Execute all 5 write tools
    let create_res = call_mcp(
        &cfg,
        &handler,
        "create_doc",
        json!({ "title": "Created Doc", "markdown": "Hello" }),
    )
    .await;
    assert_eq!(create_res["result"]["isError"], false);
    assert!(create_res["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("1CreatedViaMcp1234567890"));

    let append_res = call_mcp(
        &cfg,
        &handler,
        "append_doc_markdown",
        json!({ "doc": LIVE_DOC_ID, "markdown": "More text", "dry_run": true }),
    )
    .await;
    assert_eq!(append_res["result"]["isError"], false);
    assert!(append_res["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("unified_diff"));

    let rep_sec_res = call_mcp(
        &cfg,
        &handler,
        "replace_doc_section",
        json!({ "doc": LIVE_DOC_ID, "heading": "Summary", "markdown": "Updated summary", "prev_revision_id": "rev-mcp-1" }),
    )
    .await;
    assert_eq!(rep_sec_res["result"]["isError"], false);
    assert!(rep_sec_res["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("rev-mcp-2"));

    let rep_txt_res = call_mcp(
        &cfg,
        &handler,
        "replace_doc_text",
        json!({ "doc": LIVE_DOC_ID, "find": "UniqueValue123!", "replace": "UpdatedValue456!" }),
    )
    .await;
    assert_eq!(rep_txt_res["result"]["isError"], false);

    let rep_md_res = call_mcp(
        &cfg,
        &handler,
        "replace_doc_markdown",
        json!({ "doc": LIVE_DOC_ID, "markdown": "# Summary\n\nRewritten", "prev_revision_id": "rev-mcp-1" }),
    )
    .await;
    assert_eq!(rep_md_res["result"]["isError"], false);
    assert!(rep_md_res["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("rev-mcp-2"));

    for response in [
        get_res,
        sec_res,
        list_res,
        search_res,
        cmt_res,
        status_res,
        create_res,
        append_res,
        rep_sec_res,
        rep_txt_res,
        rep_md_res,
    ] {
        let result = &response["result"];
        assert!(result["structuredContent"].is_object());
        let text = result["content"][0]["text"].as_str().unwrap();
        assert_eq!(
            result["structuredContent"],
            serde_json::from_str::<Value>(text).unwrap()
        );
    }
}

#[tokio::test]
async fn mcp_read_only_blocks_all_5_write_tools() {
    let svc = Arc::new(GdocsService::new_demo(false).unwrap());
    let handler = GdocsMcpHandler::new(svc);
    let ro_cfg = McpServerConfig::new("gdocs", "0.1.0").with_read_only(true);

    // Read tool succeeds in --read-only
    let read_res = call_mcp(
        &ro_cfg,
        &handler,
        "get_doc",
        json!({ "doc": DEMO_DOC_SPEC_ID }),
    )
    .await;
    assert_eq!(read_res["result"]["isError"], false);

    // All 5 write tools are blocked with isError: true
    for (tool, args) in [
        ("create_doc", json!({ "title": "Blocked" })),
        (
            "append_doc_markdown",
            json!({ "doc": DEMO_DOC_SPEC_ID, "markdown": "Blocked" }),
        ),
        (
            "replace_doc_section",
            json!({ "doc": DEMO_DOC_SPEC_ID, "heading": "Core Components", "markdown": "Blocked" }),
        ),
        (
            "replace_doc_text",
            json!({ "doc": DEMO_DOC_SPEC_ID, "find": "BiteFoundry", "replace": "Blocked" }),
        ),
        (
            "replace_doc_markdown",
            json!({ "doc": DEMO_DOC_SPEC_ID, "markdown": "Blocked" }),
        ),
    ] {
        let res = call_mcp(&ro_cfg, &handler, tool, args).await;
        assert_eq!(res["result"]["isError"], true, "expected {tool} blocked");
        assert!(res["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("--read-only"));
    }
}

#[test]
fn tool_schemas_reject_unknown_arguments_and_declare_open_world() {
    for tool in gdocs_core::mcp::build_tool_defs() {
        google_core::mcp::validate_schema_additional_properties(&tool.input_schema)
            .unwrap_or_else(|err| panic!("{}: {err}", tool.name));
        assert!(tool.annotations.open_world_hint.is_some(), "{}", tool.name);
    }
}
