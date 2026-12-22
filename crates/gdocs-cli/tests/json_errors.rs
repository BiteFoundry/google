//! End-to-end binary tests verifying `--json` / `-j` error envelopes on `stdout`
//! and clean human-readable errors on `stderr`.

use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::Value;

fn gdocs_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_gdocs"))
}

#[test]
fn readonly_profile_public_fallback_and_demo_advertise_only_read_tools() {
    for (readonly_profile, demo) in [(false, false), (true, false), (false, true)] {
        let dir = tempfile::tempdir().unwrap();
        if readonly_profile {
            let mut config = google_core::GoogleConfig::default();
            config.accounts.insert(
                config.active_account.clone(),
                google_core::AccountProfile {
                    readonly: true,
                    ..Default::default()
                },
            );
            config.save(dir.path()).unwrap();
        }
        let mut child = gdocs_bin()
            .env("BITEFOUNDRY_GOOGLE_CONFIG_DIR", dir.path())
            .args(demo.then_some("--demo"))
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let request = serde_json::json!({"jsonrpc":"2.0", "id":1, "method":"tools/list"});
        writeln!(child.stdin.take().unwrap(), "{request}").unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        let response: Value = serde_json::from_slice(&output.stdout).unwrap();
        let tools = response["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 6);
        assert!(tools.iter().any(|tool| tool["name"] == "get_doc"));
        assert!(tools
            .iter()
            .all(|tool| tool["annotations"]["readOnlyHint"] == true));
    }
}

#[test]
fn demo_mcp_get_doc_preserves_json_when_output_is_truncated() {
    let mut child = gdocs_bin()
        .args(["--demo", "mcp", "--max-output-chars", "400"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn gdocs mcp");
    let request = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "get_doc",
            "arguments": {"doc": gdocs_core::DEMO_DOC_SPEC_ID, "full": true}
        }
    });
    writeln!(child.stdin.take().expect("stdin"), "{request}").expect("send get_doc");
    let output = child.wait_with_output().expect("gdocs mcp output");
    assert!(output.status.success());
    let response: Value = serde_json::from_slice(&output.stdout).expect("JSON-RPC response");
    let result = &response["result"];
    assert_eq!(result["isError"], false);
    let text = result["content"][0]["text"].as_str().expect("text content");
    assert!(text.chars().count() <= 400);
    let document: Value = serde_json::from_str(text).expect("valid JSON tool content");
    assert!(document["truncated"].is_object(), "{document}");
    assert_eq!(result["structuredContent"], document);
}

#[test]
fn demo_missing_doc_with_json_flag_emits_not_found_envelope_on_stdout() {
    let out = gdocs_bin()
        .args(["--demo", "get", "nonexistent-id-12345", "-j"])
        .output()
        .expect("spawn gdocs");

    assert!(
        !out.status.success(),
        "expected non-zero exit code for missing demo doc"
    );
    let stdout = String::from_utf8(out.stdout).expect("utf-8 stdout");
    let stderr = String::from_utf8(out.stderr).expect("utf-8 stderr");
    assert!(
        stderr.trim().is_empty(),
        "expected empty stderr in --json mode, got: {stderr}"
    );

    let parsed: Value = serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("stdout must be valid JSON ({e}): {stdout}"));
    assert_eq!(parsed["ok"], false);
    assert_eq!(parsed["error"]["code"], "not_found");
    assert_eq!(parsed["error"]["http_status"], 404);
    assert!(parsed["error"]["message"]
        .as_str()
        .is_some_and(|m| m.contains("nonexistent-id-12345")));
}

#[test]
fn unauthenticated_list_with_json_flag_emits_not_authenticated_on_stdout() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let out = gdocs_bin()
        .env("BITEFOUNDRY_GOOGLE_CONFIG_DIR", tmp.path())
        .args(["list", "--json"])
        .output()
        .expect("spawn gdocs");

    assert!(
        !out.status.success(),
        "expected non-zero exit code when unauthenticated"
    );
    let stdout = String::from_utf8(out.stdout).expect("utf-8 stdout");
    let stderr = String::from_utf8(out.stderr).expect("utf-8 stderr");
    assert!(
        stderr.trim().is_empty(),
        "expected empty stderr in --json mode, got: {stderr}"
    );

    let parsed: Value = serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("stdout must be valid JSON ({e}): {stdout}"));
    assert_eq!(parsed["ok"], false);
    assert_eq!(parsed["error"]["code"], "not_authenticated");
    assert_eq!(parsed["error"]["http_status"], 401);
    assert!(parsed["error"]["details"]["hint"].as_str().is_some());
}

#[test]
fn doctor_displays_cache_open_errors_in_json_and_text() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let account = format!("doctor-regression-{}", std::process::id());
    let path = google_core::account_cache_db_path(tmp.path(), &account).unwrap();
    std::fs::create_dir_all(path).unwrap();

    let out = gdocs_bin()
        .env("BITEFOUNDRY_GOOGLE_CONFIG_DIR", tmp.path())
        .args(["--account", &account, "doctor", "--json"])
        .output()
        .expect("spawn gdocs doctor");
    assert!(out.status.success());
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let error = report["cache_db_error"].as_str().unwrap();
    assert!(error.contains("cache.db"));
    assert!(report["db_on_network_fs"].is_boolean());
    assert!(report["cache_schema_version"].is_null());

    let out = gdocs_bin()
        .env("BITEFOUNDRY_GOOGLE_CONFIG_DIR", tmp.path())
        .args(["--account", &account, "doctor"])
        .output()
        .expect("spawn gdocs doctor");
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains(&format!("Cache DB error: {error}")));
    assert!(stdout.contains("Cache DB on network filesystem: "));
}

#[test]
fn doctor_reports_corrupt_cache_without_quarantining_it() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let account = format!("doctor-corrupt-{}", std::process::id());
    let path = google_core::account_cache_db_path(tmp.path(), &account).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, [0u8; 4096]).unwrap();

    let out = gdocs_bin()
        .env("BITEFOUNDRY_GOOGLE_CONFIG_DIR", tmp.path())
        .args(["--account", &account, "doctor", "--json"])
        .output()
        .expect("spawn gdocs doctor");
    assert!(out.status.success());
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let error = report["cache_db_error"].as_str().expect("cache_db_error");
    assert!(error.contains("not a database"), "{error}");
    assert_eq!(std::fs::read(&path).unwrap(), [0u8; 4096]);
    let siblings: Vec<_> = std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        !siblings.iter().any(|name| name.contains(".corrupt-")),
        "{siblings:?}"
    );
}

#[test]
fn tui_startup_propagates_a_configured_accounts_cache_open_error() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut config = google_core::GoogleConfig::default();
    config.accounts.insert(
        config.active_account.clone(),
        google_core::AccountProfile::default(),
    );
    config.save(tmp.path()).unwrap();
    let path = google_core::account_cache_db_path(tmp.path(), &config.active_account).unwrap();
    std::fs::create_dir_all(path).unwrap();

    let out = gdocs_bin()
        .env("BITEFOUNDRY_GOOGLE_CONFIG_DIR", tmp.path())
        .output()
        .expect("spawn gdocs");
    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("SQLite") && stderr.contains("cache.db"),
        "{stderr}"
    );
}

#[test]
fn invalid_cli_args_with_json_flag_emits_invalid_argument_on_stdout() {
    let out = gdocs_bin()
        .args(["docs", "read", "nonexistent-id-12345", "-j"])
        .output()
        .expect("spawn gdocs");

    assert!(
        !out.status.success(),
        "expected non-zero exit code for invalid CLI args"
    );
    let stdout = String::from_utf8(out.stdout).expect("utf-8 stdout");
    let stderr = String::from_utf8(out.stderr).expect("utf-8 stderr");
    assert!(
        stderr.trim().is_empty(),
        "expected empty stderr in --json mode, got: {stderr}"
    );

    let parsed: Value = serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("stdout must be valid JSON ({e}): {stdout}"));
    assert_eq!(parsed["ok"], false);
    assert_eq!(parsed["error"]["code"], "invalid_argument");
    assert!(parsed["error"]["message"]
        .as_str()
        .is_some_and(|m| !m.is_empty()));
}

#[test]
fn missing_doc_without_json_flag_prints_clean_error_on_stderr() {
    let out = gdocs_bin()
        .args(["--demo", "get", "nonexistent-id-12345"])
        .output()
        .expect("spawn gdocs");

    assert!(
        !out.status.success(),
        "expected non-zero exit code for missing demo doc"
    );
    let stdout = String::from_utf8(out.stdout).expect("utf-8 stdout");
    let stderr = String::from_utf8(out.stderr).expect("utf-8 stderr");
    assert!(
        stdout.trim().is_empty(),
        "expected empty stdout without --json, got: {stdout}"
    );
    assert!(
        stderr.starts_with("Error: "),
        "expected clean `Error: ...` on stderr, got: {stderr}"
    );
}

#[test]
fn local_search_answers_from_the_cache_without_auth_or_network() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mut config = google_core::GoogleConfig::default();
    config.accounts.insert(
        config.active_account.clone(),
        google_core::AccountProfile {
            // Building an HTTP client for this profile fails on the missing CA bundle.
            ca_cert_path: Some(tmp.path().join("missing-ca.pem").display().to_string()),
            ..Default::default()
        },
    );
    config.save(tmp.path()).unwrap();
    let db_path = google_core::account_cache_db_path(tmp.path(), &config.active_account).unwrap();
    google_core::GoogleStorage::open(&db_path)
        .unwrap()
        .upsert_fts_entry("doc-offline", "document", "Offline roadmap", "cached body")
        .unwrap();

    let out = gdocs_bin()
        .env("BITEFOUNDRY_GOOGLE_CONFIG_DIR", tmp.path())
        .env("HTTPS_PROXY", "http://127.0.0.1:9")
        .env("HTTP_PROXY", "http://127.0.0.1:9")
        .args(["search", "roadmap", "--json"])
        .output()
        .expect("spawn gdocs search");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["hits"][0]["doc_id"], "doc-offline");
    assert_eq!(body["hits"][0]["source"], "local_fts");
}
