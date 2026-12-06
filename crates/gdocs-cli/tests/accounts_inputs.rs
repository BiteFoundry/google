//! `gdocs accounts`, `edit --replace-all`, `-` stdin inputs, and ADC error reporting
//! through the real binary, with the OS keyring disabled.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use gdocs_core::DEMO_DOC_SPEC_ID;
use google_core::auth::DISABLE_KEYRING_ENV;
use google_core::config::account_token_fallback_path;
use google_core::{
    account_cache_db_path, AccountProfile, AuthMode, GoogleConfig, KeyringTokenStore, TokenSet,
};
use serde_json::Value;

fn gdocs(config_dir: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_gdocs"));
    cmd.env("BITEFOUNDRY_GOOGLE_CONFIG_DIR", config_dir)
        .env(DISABLE_KEYRING_ENV, "1")
        .stdin(Stdio::null());
    cmd
}

fn stdout_json(out: &Output) -> Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|err| {
        panic!(
            "stdout is not JSON ({err}): {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    })
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Hand-written, since `gdocs login` refuses these names: only an older Unix config has them.
/// `work` is the ordinary sibling whose folder Windows would alias with `work.`.
const LEGACY_CONFIG: &str = r#"active_account = "work."

[accounts."con.txt"]
email = "con@example.com"

[accounts."work."]
email = "legacy@example.com"

[accounts.work]
email = "work@example.com"
"#;

fn token(access_token: &str) -> TokenSet {
    TokenSet {
        access_token: access_token.to_string(),
        refresh_token: None,
        expires_at_unix: i64::MAX,
        granted_scopes: Vec::new(),
        token_type: "Bearer".to_string(),
    }
}

/// Writes the legacy config plus the sibling's token and cache sentinel; returns those two paths.
fn write_legacy_fixture(dir: &Path) -> (PathBuf, PathBuf) {
    std::fs::write(dir.join("config.toml"), LEGACY_CONFIG).unwrap();
    KeyringTokenStore::new(dir)
        .save_fallback_only("work", &token("ya29.sibling"))
        .unwrap();
    let cache = account_cache_db_path(dir, "work").unwrap();
    std::fs::write(&cache, b"sibling-cache").unwrap();
    (account_token_fallback_path(dir, "work").unwrap(), cache)
}

fn assert_sibling_intact(sibling_token: &Path, sibling_cache: &Path) {
    let token = std::fs::read_to_string(sibling_token).unwrap();
    assert!(token.contains("ya29.sibling"), "{token}");
    assert_eq!(std::fs::read(sibling_cache).unwrap(), b"sibling-cache");
}

#[cfg(not(windows))]
#[test]
fn unix_legacy_account_names_keep_working_but_stay_closed_to_login() {
    let dir = tempfile::tempdir().unwrap();
    let (sibling_token, sibling_cache) = write_legacy_fixture(dir.path());
    KeyringTokenStore::new(dir.path())
        .save_fallback_only("work.", &token("ya29.legacy"))
        .unwrap();
    let legacy_token = account_token_fallback_path(dir.path(), "work.").unwrap();
    let legacy_cache = account_cache_db_path(dir.path(), "work.").unwrap();
    drop(google_core::GoogleStorage::open(&legacy_cache).unwrap());

    let list = gdocs(dir.path())
        .args(["accounts", "list", "--json"])
        .output()
        .unwrap();
    assert!(list.status.success(), "{}", stderr(&list));
    let listed = stdout_json(&list);
    assert_eq!(listed["active_account"], "work.");
    let names: Vec<&str> = listed["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["con.txt", "work", "work."]);

    let whoami = gdocs(dir.path())
        .args(["whoami", "--json"])
        .output()
        .unwrap();
    assert!(whoami.status.success(), "{}", stderr(&whoami));
    let whoami = stdout_json(&whoami);
    assert_eq!(whoami["account"], "work.");
    assert_eq!(whoami["configured"], true);
    assert_eq!(whoami["email"], "legacy@example.com");
    assert_eq!(whoami["has_token"], true);
    assert_eq!(whoami["token_error"], Value::Null, "{whoami}");

    let doctor = gdocs(dir.path())
        .args(["doctor", "--json"])
        .output()
        .unwrap();
    assert!(doctor.status.success(), "{}", stderr(&doctor));
    let doctor = stdout_json(&doctor);
    assert_eq!(doctor["active_account"], "work.");
    assert_eq!(doctor["account_configured"], true);
    assert_eq!(doctor["has_token"], true);
    assert_eq!(doctor["token_error"], Value::Null, "{doctor}");
    assert_eq!(doctor["cache_db_exists"], true);
    assert_eq!(doctor["cache_db_error"], Value::Null, "{doctor}");

    // New profiles and unconfigured overrides keep the strict cross-platform rule.
    let missing_adc = dir.path().join("missing-adc.json");
    let missing_adc = missing_adc.to_str().unwrap();
    for account in [None, Some("con.txt"), Some("aux")] {
        let mut login = gdocs(dir.path());
        if let Some(account) = account {
            login.args(["--account", account]);
        }
        let login = login
            .args(["login", "--adc", "--adc-path", missing_adc])
            .output()
            .unwrap();
        assert!(!login.status.success(), "login {account:?}");
        assert!(
            stderr(&login).contains("reserved device name"),
            "{}",
            stderr(&login)
        );
    }
    for command in ["whoami", "doctor"] {
        let out = gdocs(dir.path())
            .args(["--account", "aux", command, "--json"])
            .output()
            .unwrap();
        assert!(!out.status.success(), "{command} --account aux");
        assert_eq!(stdout_json(&out)["error"]["code"], "invalid_argument");
    }

    let switched = gdocs(dir.path())
        .args(["accounts", "use", "con.txt"])
        .output()
        .unwrap();
    assert!(switched.status.success(), "{}", stderr(&switched));
    assert_eq!(
        GoogleConfig::load(dir.path()).unwrap().active_account,
        "con.txt"
    );
    let switched = gdocs(dir.path())
        .args(["accounts", "use", "work."])
        .output()
        .unwrap();
    assert!(switched.status.success(), "{}", stderr(&switched));

    let logout = gdocs(dir.path())
        .args(["accounts", "logout", "work.", "--json"])
        .output()
        .unwrap();
    assert!(logout.status.success(), "{}", stderr(&logout));
    assert_eq!(stdout_json(&logout)["active_account"], "default");
    let config = GoogleConfig::load(dir.path()).unwrap();
    assert_eq!(config.active_account, "default");
    let names: Vec<&str> = config.accounts.keys().map(String::as_str).collect();
    assert_eq!(names, ["con.txt", "work"]);
    assert!(
        !legacy_token.exists(),
        "logout must delete the stored token"
    );
    assert!(legacy_cache.exists(), "logout must keep the cache DB");
    assert_sibling_intact(&sibling_token, &sibling_cache);
}

#[cfg(windows)]
#[test]
fn windows_rejects_legacy_account_names_before_touching_files() {
    use google_core::TokenStore;

    let dir = tempfile::tempdir().unwrap();
    let (sibling_token, sibling_cache) = write_legacy_fixture(dir.path());

    assert!(GoogleConfig::load(dir.path()).is_err());
    for args in [
        &["accounts", "list"][..],
        &["accounts", "logout", "work."],
        &["whoami"],
        &["doctor"],
    ] {
        let out = gdocs(dir.path()).args(args).output().unwrap();
        assert!(!out.status.success(), "{args:?}");
        assert!(
            stderr(&out).contains("reserved device name"),
            "{}",
            stderr(&out)
        );
    }
    // `work.` would resolve to the sibling's `work` folder on Windows.
    let store = KeyringTokenStore::with_service("bitefoundry-google-legacy-test", dir.path());
    for legacy in ["con.txt", "work."] {
        assert!(
            account_cache_db_path(dir.path(), legacy).is_err(),
            "{legacy}"
        );
        assert!(store.load(legacy).is_err(), "{legacy}");
        assert!(store.delete(legacy).is_err(), "{legacy}");
        assert!(store
            .save_fallback_only(legacy, &token("ya29.overwrite"))
            .is_err());
    }
    assert_sibling_intact(&sibling_token, &sibling_cache);
}

#[test]
fn accounts_list_use_logout_touch_only_profiles_and_tokens() {
    let dir = tempfile::tempdir().unwrap();
    let pid = std::process::id();
    let (work, home) = (format!("work-{pid}"), format!("home-{pid}"));
    let adc_file = dir.path().join("adc.json");
    std::fs::write(&adc_file, "{}").unwrap();

    let mut config = GoogleConfig {
        active_account: home.clone(),
        ..GoogleConfig::default()
    };
    config.accounts.insert(
        work.clone(),
        AccountProfile {
            email: Some("work@example.com".to_string()),
            client_secret: Some("s3cret-value".to_string()),
            ..AccountProfile::default()
        },
    );
    config.accounts.insert(
        home.clone(),
        AccountProfile {
            auth_mode: AuthMode::Adc,
            adc_path: Some(adc_file.display().to_string()),
            readonly: true,
            ..AccountProfile::default()
        },
    );
    config.save(dir.path()).unwrap();
    let token = TokenSet {
        access_token: "ya29.home".to_string(),
        refresh_token: None,
        expires_at_unix: 0,
        granted_scopes: Vec::new(),
        token_type: "Bearer".to_string(),
    };
    KeyringTokenStore::new(dir.path())
        .save_fallback_only(&home, &token)
        .unwrap();
    let token_file = account_token_fallback_path(dir.path(), &home).unwrap();
    let cache = account_cache_db_path(dir.path(), &home).unwrap();
    std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
    std::fs::write(&cache, b"cache").unwrap();

    let list = gdocs(dir.path())
        .args(["accounts", "list", "--json"])
        .output()
        .unwrap();
    assert!(list.status.success(), "{}", stderr(&list));
    let raw = String::from_utf8_lossy(&list.stdout).into_owned();
    for hidden in ["s3cret-value", "client_secret", "adc.json"] {
        assert!(
            !raw.contains(hidden),
            "accounts list exposed {hidden}: {raw}"
        );
    }
    let listed = stdout_json(&list);
    assert_eq!(listed["active_account"], home.as_str());
    let home_row = listed["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == home.as_str())
        .unwrap()
        .clone();
    assert_eq!(home_row["active"], true);
    assert_eq!(home_row["auth_mode"], "adc");
    assert_eq!(home_row["readonly"], true);

    let switched = gdocs(dir.path())
        .args(["accounts", "use", &work])
        .output()
        .unwrap();
    assert!(switched.status.success(), "{}", stderr(&switched));
    assert_eq!(GoogleConfig::load(dir.path()).unwrap().active_account, work);

    let missing = gdocs(dir.path())
        .args(["accounts", "use", "nobody", "--json"])
        .output()
        .unwrap();
    assert!(!missing.status.success());
    assert_eq!(stdout_json(&missing)["error"]["code"], "not_found");

    // Logging out a non-active account keeps the active pointer.
    let logout = gdocs(dir.path())
        .args(["accounts", "logout", &home, "--json"])
        .output()
        .unwrap();
    assert!(logout.status.success(), "{}", stderr(&logout));
    assert_eq!(stdout_json(&logout)["active_account"], work.as_str());
    let config = GoogleConfig::load(dir.path()).unwrap();
    assert!(!config.accounts.contains_key(&home));
    assert!(!token_file.exists(), "logout must delete the stored token");
    assert!(cache.exists(), "logout must keep the cache DB");
    assert!(adc_file.exists(), "logout must keep external ADC files");

    // Logging out the active account falls back to the unset `default` profile.
    let logout = gdocs(dir.path())
        .args(["accounts", "logout", &work])
        .output()
        .unwrap();
    assert!(logout.status.success(), "{}", stderr(&logout));
    assert!(String::from_utf8_lossy(&logout.stdout).contains("gdocs accounts use"));
    let config = GoogleConfig::load(dir.path()).unwrap();
    assert_eq!(config.active_account, "default");
    assert!(config.accounts.is_empty());
}

#[test]
fn edit_replace_all_rejects_other_modes_and_reads_stdin() {
    let dir = tempfile::tempdir().unwrap();
    for other_mode in [
        &["--section", "Intro"][..],
        &["--find", "a", "--replace", "b"][..],
        &["--replace-file", "new.txt"][..],
    ] {
        let out = gdocs(dir.path())
            .args([
                "--demo",
                "edit",
                DEMO_DOC_SPEC_ID,
                "--replace-all",
                "--markdown",
                "# Body",
            ])
            .args(other_mode)
            .output()
            .unwrap();
        assert!(!out.status.success(), "{other_mode:?}");
        assert!(
            stderr(&out).contains("cannot be used with"),
            "{other_mode:?}: {}",
            stderr(&out)
        );
    }

    let mut child = gdocs(dir.path())
        .args([
            "--demo",
            "edit",
            DEMO_DOC_SPEC_ID,
            "--replace-all",
            "--file",
            "-",
            "--dry-run",
            "--json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all("\u{FEFF}# Whole new body\n".as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let result = stdout_json(&out);
    assert_eq!(result["applied"], false);
    let diff = result["dry_run"]["unified_diff"].as_str().unwrap();
    assert!(diff.contains("+# Whole new body"), "{diff}");
    assert!(!diff.contains('\u{FEFF}'), "{diff}");
}

#[test]
fn edit_refuses_two_stdin_inputs_and_comments_need_a_body() {
    let dir = tempfile::tempdir().unwrap();
    let out = gdocs(dir.path())
        .args([
            "--demo",
            "edit",
            DEMO_DOC_SPEC_ID,
            "--find-file",
            "-",
            "--replace-file",
            "-",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("cannot both read stdin"),
        "{}",
        stderr(&out)
    );

    let out = gdocs(dir.path())
        .args(["--demo", "comments", "add", DEMO_DOC_SPEC_ID])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("comment body is required"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn whoami_and_doctor_report_token_and_adc_errors() {
    let dir = tempfile::tempdir().unwrap();
    let account = format!("adc-broken-{}", std::process::id());
    let mut config = GoogleConfig {
        active_account: account.clone(),
        ..GoogleConfig::default()
    };
    config.accounts.insert(
        account.clone(),
        AccountProfile {
            auth_mode: AuthMode::Adc,
            adc_path: Some(dir.path().join("missing-adc.json").display().to_string()),
            ..AccountProfile::default()
        },
    );
    config.save(dir.path()).unwrap();
    let token_file = account_token_fallback_path(dir.path(), &account).unwrap();
    std::fs::create_dir_all(token_file.parent().unwrap()).unwrap();
    std::fs::write(&token_file, "not a token").unwrap();
    for command in ["whoami", "doctor"] {
        let out = gdocs(dir.path())
            .args([command, "--json"])
            .output()
            .unwrap();
        let report = stdout_json(&out);
        for field in ["adc_error", "token_error"] {
            assert!(
                report[field].as_str().is_some_and(|err| !err.is_empty()),
                "{command} {field}: {report}"
            );
        }
    }
}
