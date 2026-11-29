use std::collections::HashMap;
use std::fs;
use std::time::Duration;

use google_core::auth::{
    build_authorization_url, build_service_account_jwt, generate_pkce, load_adc_credentials,
    load_service_account_key, pkce_challenge_s256, KeyringTokenStore, LoopbackListener,
    MemoryTokenStore, OAuthStartParams, ServiceAccountKey, TokenSet, TokenStore,
};
use google_core::mcp::{
    run_io, McpCallOutput, McpHandler, McpServerConfig, McpToolDef, MCP_PROTOCOL_VERSION,
};
use google_core::{
    parse_google_resource, BoxFuture, GoogleResourceKind, Result, DOCS_READ_SCOPES,
    SCOPE_DOCS_READ, SCOPE_DRIVE_READ,
};
use serde_json::{json, Value};
use tempfile::tempdir;
use url::Url;

#[test]
fn pkce_s256_matches_rfc7636_test_vector() {
    let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    assert_eq!(
        pkce_challenge_s256(verifier),
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );

    let generated = generate_pkce();
    assert_eq!(generated.method, "S256");
    assert!((43..=128).contains(&generated.verifier.len()));
    assert_eq!(
        generated.challenge,
        pkce_challenge_s256(&generated.verifier)
    );
}

#[test]
fn authorization_url_includes_pkce_and_incremental_scopes() {
    let pkce = generate_pkce();
    let url_str = build_authorization_url(&OAuthStartParams {
        client_id: "test-client.apps.googleusercontent.com",
        redirect_uri: "http://127.0.0.1:43210/callback",
        scopes: DOCS_READ_SCOPES,
        state: "state-xyz",
        code_challenge: &pkce.challenge,
        auth_base_url: None,
    })
    .unwrap();

    let parsed = Url::parse(&url_str).unwrap();
    let params: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
    assert_eq!(
        params.get("response_type").map(String::as_str),
        Some("code")
    );
    assert_eq!(
        params.get("code_challenge_method").map(String::as_str),
        Some("S256")
    );
    assert_eq!(
        params.get("access_type").map(String::as_str),
        Some("offline")
    );
    assert_eq!(
        params.get("include_granted_scopes").map(String::as_str),
        Some("true")
    );
    assert_eq!(params.get("prompt").map(String::as_str), Some("consent"));
    assert_eq!(
        params.get("scope").map(String::as_str),
        Some(format!("{SCOPE_DOCS_READ} {SCOPE_DRIVE_READ}").as_str())
    );
}

#[test]
fn memory_and_fallback_token_store_roundtrip_and_expiry() {
    let store = MemoryTokenStore::new();
    let tok = TokenSet {
        access_token: "ya29.test".to_string(),
        refresh_token: Some("1//refresh".to_string()),
        expires_at_unix: 1_700_000_000,
        granted_scopes: vec![SCOPE_DOCS_READ.to_string()],
        token_type: "Bearer".to_string(),
    };
    store.save("work", &tok).unwrap();
    assert_eq!(store.load("work").unwrap(), Some(tok.clone()));
    assert!(tok.is_expired_at(1_699_999_950, 60));
    assert!(!tok.is_expired_at(1_699_999_900, 60));

    store.delete("work").unwrap();
    assert_eq!(store.load("work").unwrap(), None);
    assert!(store.load("../escape").is_err());

    // File fallback roundtrip with isolated service namespace
    let dir = tempdir().unwrap();
    let fallback_store =
        KeyringTokenStore::with_service("bitefoundry-google-test-unused", dir.path());
    fallback_store.save_fallback_only("ci-acct", &tok).unwrap();
    assert_eq!(fallback_store.load("ci-acct").unwrap(), Some(tok));
    fallback_store.delete("ci-acct").unwrap();
    assert_eq!(fallback_store.load("ci-acct").unwrap(), None);
}

#[test]
fn loads_adc_and_service_account_json_with_validation() {
    let dir = tempdir().unwrap();
    let adc_path = dir.path().join("adc.json");
    fs::write(
        &adc_path,
        r#"{
          "type": "authorized_user",
          "client_id": "adc-client",
          "client_secret": "adc-secret",
          "refresh_token": "1//adc-refresh",
          "quota_project_id": "my-proj"
        }"#,
    )
    .unwrap();

    let adc = load_adc_credentials(Some(&adc_path)).unwrap();
    assert_eq!(adc.client_id, "adc-client");
    assert_eq!(adc.quota_project_id.as_deref(), Some("my-proj"));

    let sa_path = dir.path().join("sa.json");
    fs::write(
        &sa_path,
        r#"{
          "type": "service_account",
          "client_email": "bot@proj.iam.gserviceaccount.com",
          "private_key": "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n",
          "private_key_id": "kid-1"
        }"#,
    )
    .unwrap();

    // ADC loader rejects service account files cleanly
    assert!(load_adc_credentials(Some(&sa_path)).is_err());

    // Service account loader parses cleanly; JWT builder rejects invalid RSA key material
    let sa: ServiceAccountKey = load_service_account_key(&sa_path).unwrap();
    assert_eq!(sa.client_email, "bot@proj.iam.gserviceaccount.com");
    assert!(build_service_account_jwt(&sa, DOCS_READ_SCOPES, 1_700_000_000).is_err());
    assert!(build_service_account_jwt(&sa, &[], 1_700_000_000).is_err());
}

#[tokio::test]
async fn loopback_listener_accepts_valid_callback_and_rejects_state_mismatch() {
    let listener = LoopbackListener::bind().await.unwrap();
    let redirect_uri = listener.redirect_uri().to_string();

    let server = tokio::spawn(async move {
        listener
            .wait_for_callback("expected-state-123", Duration::from_secs(5))
            .await
    });

    let client = reqwest::Client::new();
    let resp = client
        .get(format!(
            "{redirect_uri}?code=auth-code-999&state=expected-state-123"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let cb = server.await.unwrap().unwrap();
    assert_eq!(cb.code, "auth-code-999");
    assert_eq!(cb.state, "expected-state-123");

    // State mismatch must fail
    let listener2 = LoopbackListener::bind().await.unwrap();
    let uri2 = listener2.redirect_uri().to_string();
    let server2 = tokio::spawn(async move {
        listener2
            .wait_for_callback("good-state", Duration::from_secs(5))
            .await
    });
    let resp2 = client
        .get(format!("{uri2}?code=abc&state=wrong-state"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp2.status(), 400);
    assert!(server2.await.unwrap().is_err());
}

#[test]
fn resolver_handles_additional_google_url_variants() {
    let id = "1BxiMVs0XRA5nFMdKvBdBZjgmUUqptlbs74OgvE2upms";

    let docs_open =
        parse_google_resource(&format!("https://docs.google.com/open?id={id}")).unwrap();
    assert_eq!(docs_open.kind, GoogleResourceKind::Unknown);
    assert_eq!(docs_open.id, id);

    let drive_u_file =
        parse_google_resource(&format!("https://drive.google.com/file/u/0/d/{id}/view")).unwrap();
    assert_eq!(drive_u_file.kind, GoogleResourceKind::File);
    assert_eq!(drive_u_file.id, id);

    let domain_doc = parse_google_resource(&format!(
        "https://docs.google.com/a/example.com/document/d/{id}/edit?tab=t.2"
    ))
    .unwrap();
    assert_eq!(domain_doc.kind, GoogleResourceKind::Document);
    assert_eq!(domain_doc.tab.as_deref(), Some("t.2"));
}

struct StreamHandler;

impl McpHandler for StreamHandler {
    fn tools(&self) -> Vec<McpToolDef> {
        vec![
            McpToolDef {
                name: "gdocs_status".to_string(),
                description: "Status".to_string(),
                input_schema: json!({ "type": "object" }),
                is_write: false,
                requires_confirm: false,
            },
            McpToolDef {
                name: "replace_doc_section".to_string(),
                description: "Edit section".to_string(),
                input_schema: json!({ "type": "object" }),
                is_write: true,
                requires_confirm: false,
            },
        ]
    }

    fn call_tool<'a>(
        &'a self,
        name: &'a str,
        _arguments: Value,
    ) -> BoxFuture<'a, Result<McpCallOutput>> {
        Box::pin(async move { McpCallOutput::ok_json(&json!({ "tool": name })) })
    }
}

#[tokio::test]
async fn mcp_run_io_processes_ndjson_session() {
    let input = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"gdocs_status","arguments":{}}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"replace_doc_section","arguments":{}}}"#,
        "\n",
    );
    let mut output = Vec::new();
    let cfg = McpServerConfig::new("gdocs", "0.1.0", true);
    run_io(cfg, StreamHandler, input.as_bytes(), &mut output)
        .await
        .unwrap();

    let text = String::from_utf8(output).unwrap();
    let lines: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["result"]["protocolVersion"], MCP_PROTOCOL_VERSION);
    assert_eq!(lines[1]["result"]["isError"], false);
    assert_eq!(lines[2]["result"]["isError"], true);
}
