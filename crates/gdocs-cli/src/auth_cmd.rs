//! Authentication, profile diagnostics, and [`GdocsService`] construction for `gdocs-cli`
//! (`login`, `whoami`, `doctor`, `accounts`).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};
use clap::Args;
use gdocs_core::{AccountMeta, GdocsApiClient, GdocsService};
use google_core::auth::{
    build_authorization_url, exchange_adc_token, exchange_authorization_code,
    exchange_service_account_token, generate_oauth_state, generate_pkce, load_adc_credentials,
    load_service_account_key, open_browser_if_allowed, GOOGLE_TOKEN_URL, NO_BROWSER_ENV,
};
use google_core::http::build_reqwest_client;
use google_core::{
    account_cache_db_path, resolve_config_dir, AccountProfile, AccountTokenProvider, AuthMode,
    GoogleConfig, GoogleError, GoogleHttpClient, GoogleHttpConfig, GoogleStorage,
    KeyringTokenStore, LoopbackListener, OAuthStartParams, TokenStore,
};
use serde_json::{json, Value};

/// Global CLI context passed to every command handler.
#[derive(Debug, Clone)]
pub struct GlobalContext {
    pub account: Option<String>,
    pub demo: bool,
    pub public: bool,
    pub theme: Option<String>,
    pub json: bool,
    pub read_only: bool,
    pub print: bool,
    pub pager: bool,
    pub no_nerd_fonts: bool,
}

mod accounts;
mod login_args;
pub use accounts::{run_accounts, AccountsCommand};
pub use login_args::LoginArgs;

#[derive(Debug, Args, Default)]
pub struct DoctorArgs {
    /// Perform a live Google Drive API probe against the configured account.
    #[arg(long)]
    pub probe: bool,
}

const ADC_QUOTA_HINT: &str = "gcloud auth application-default set-quota-project <PROJECT_ID>";

fn resolve_effective_quota_project(
    profile: &AccountProfile,
) -> google_core::Result<Option<String>> {
    if let Some(proj) = profile
        .quota_project_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Ok(Some(proj.to_string()));
    }
    if profile.auth_mode != AuthMode::Adc {
        return Ok(None);
    }
    let adc = load_adc_credentials(profile.adc_path.as_deref().map(Path::new))?;
    Ok(adc
        .quota_project_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned))
}

/// Quota project and ADC load error for `whoami` / `doctor`, which report instead of failing.
fn quota_project_report(profile: Option<&AccountProfile>) -> (Option<String>, Option<String>) {
    match profile.map(resolve_effective_quota_project) {
        Some(Ok(project)) => (project, None),
        Some(Err(err)) => (None, Some(err.to_string())),
        None => (None, None),
    }
}

/// Prints a `serde_json::Value` as pretty JSON.
pub fn print_json(value: &Value) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

/// Builds a zero-login read-only [`GdocsService`] backed by Google Docs' public export endpoint
/// and the local `"public"` SQLite cache database.
pub fn build_public_service() -> Result<Arc<GdocsService>> {
    let config_dir = resolve_config_dir()?;
    let db_path = account_cache_db_path(&config_dir, "public")?;
    let storage = GoogleStorage::open(&db_path)?;
    Ok(Arc::new(GdocsService::new_public(storage)?))
}

/// Builds a [`GdocsService`] for `--demo`, `--public`, or the active live account.
pub fn build_service(ctx: &GlobalContext, force_readonly: bool) -> Result<Arc<GdocsService>> {
    build_service_inner(ctx, force_readonly, false)
}

/// Builds a [`GdocsService`], automatically falling back to zero-login public export mode
/// when no account profile is configured (or when `--public` is set).
pub fn build_service_or_public(
    ctx: &GlobalContext,
    force_readonly: bool,
) -> Result<Arc<GdocsService>> {
    build_service_inner(ctx, force_readonly, true)
}

/// Opens the local cache `build_service_or_public` would use, without keyring or HTTP.
pub fn open_cache_storage(ctx: &GlobalContext) -> Result<GoogleStorage> {
    let (config_dir, account) = match resolve_profile(ctx, true)? {
        Some((config_dir, account, _)) => (config_dir, account),
        None => (resolve_config_dir()?, "public".to_string()),
    };
    Ok(GoogleStorage::open(&account_cache_db_path(
        &config_dir,
        &account,
    )?)?)
}

/// Whether `build_service_or_public` would build a read-only service, decided from config alone.
pub fn service_or_public_readonly(ctx: &GlobalContext) -> Result<bool> {
    Ok(ctx.read_only
        || (!ctx.demo && resolve_profile(ctx, true)?.is_none_or(|(_, _, p)| p.readonly)))
}

/// Resolves the live account profile to use; `None` selects the zero-login public mode.
fn resolve_profile(
    ctx: &GlobalContext,
    allow_public_fallback: bool,
) -> Result<Option<(PathBuf, String, AccountProfile)>> {
    if ctx.public {
        return Ok(None);
    }
    let config_dir = resolve_config_dir()?;
    let config = GoogleConfig::load(&config_dir)?;
    let (account_name, profile_opt) = config.resolve_account(ctx.account.as_deref())?;
    match profile_opt {
        Some(profile) => Ok(Some((config_dir, account_name.to_string(), profile.clone()))),
        None if allow_public_fallback && ctx.account.is_none() => Ok(None),
        None => Err(GoogleError::AuthRequired {
            account: account_name.to_string(),
            hint: "Read public links with `gdocs <shared-doc-url>`, sign in with `gdocs login --oauth-file auto` or `gdocs login --adc`, or try `gdocs --demo`.".to_string(),
        }
        .into()),
    }
}

fn build_service_inner(
    ctx: &GlobalContext,
    force_readonly: bool,
    allow_public_fallback: bool,
) -> Result<Arc<GdocsService>> {
    if ctx.demo {
        return Ok(Arc::new(GdocsService::new_demo(
            ctx.read_only || force_readonly,
        )?));
    }
    let Some((config_dir, account_name, profile)) = resolve_profile(ctx, allow_public_fallback)?
    else {
        return build_public_service();
    };
    let account_name = account_name.as_str();

    let ca_cert_path = profile.ca_cert_path.as_deref().map(PathBuf::from);
    let quota_project_id = resolve_effective_quota_project(&profile)?;
    let http_cfg = GoogleHttpConfig {
        ca_cert_path: ca_cert_path.clone(),
        quota_project_id,
        ..GoogleHttpConfig::default()
    };
    let reqwest_client = build_reqwest_client(http_cfg.timeout, ca_cert_path.as_ref())?;
    let store: Arc<dyn TokenStore> = Arc::new(KeyringTokenStore::new(&config_dir));
    let provider = Arc::new(AccountTokenProvider::new(
        account_name,
        profile.clone(),
        store,
        reqwest_client.clone(),
        GOOGLE_TOKEN_URL,
        "gdocs",
    ));
    let google_http = GoogleHttpClient::with_http(http_cfg, provider, reqwest_client);
    let api = GdocsApiClient::new(google_http);

    let db_path = account_cache_db_path(&config_dir, account_name)?;
    let storage = GoogleStorage::open(&db_path)?;
    let readonly = ctx.read_only || force_readonly || profile.readonly;

    let meta = AccountMeta {
        account: account_name.to_string(),
        auth_mode: profile.auth_mode.as_str().to_string(),
        email: profile.email,
        granted_scopes: profile.granted_scopes,
    };
    Ok(Arc::new(GdocsService::new_live(
        api, storage, meta, readonly,
    )))
}

pub async fn run_login(ctx: &GlobalContext, args: LoginArgs) -> Result<()> {
    let config_dir = resolve_config_dir()?;
    let mut config = GoogleConfig::load(&config_dir)?;
    let account = ctx
        .account
        .clone()
        .unwrap_or_else(|| config.active_account.clone());
    google_core::validate_account_name(&account)?;

    let scopes = args.scopes();

    let http = build_reqwest_client(Duration::from_secs(30), args.ca_cert.as_ref())?;
    let store = KeyringTokenStore::new(&config_dir);

    let (auth_mode, token, email, client_id, client_secret, sa_path, adc_path, quota_project_id) =
        if let Some(sa) = args.service_account {
            let key = load_service_account_key(&sa)?;
            let tok = exchange_service_account_token(&http, None, &key, scopes).await?;
            (
                AuthMode::ServiceAccount,
                tok,
                Some(key.client_email),
                None,
                None,
                Some(sa.display().to_string()),
                None,
                None,
            )
        } else if args.adc {
            let adc = load_adc_credentials(args.adc_path.as_deref())?;
            let tok = exchange_adc_token(&http, GOOGLE_TOKEN_URL, &adc).await?;
            let quota_project = adc
                .quota_project_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            (
                AuthMode::Adc,
                tok,
                None,
                None,
                None,
                None,
                args.adc_path.map(|p| p.display().to_string()),
                quota_project,
            )
        } else {
            let (cid, csec) = resolve_oauth_client_credentials(&args)?;
            let pkce = generate_pkce();
            let state = generate_oauth_state();
            let listener = LoopbackListener::bind().await?;
            let redirect_uri = listener.redirect_uri().to_string();
            let auth_url = build_authorization_url(&OAuthStartParams {
                client_id: &cid,
                redirect_uri: &redirect_uri,
                scopes,
                state: &state,
                code_challenge: &pkce.challenge,
                auth_base_url: None,
            })?;

            eprintln!("Open this URL to authorize Google Docs:\n  {auth_url}");
            if !args.no_browser {
                let _ = open_browser_if_allowed(&auth_url, Some(NO_BROWSER_ENV));
            }
            let cb = listener
                .wait_for_callback(&state, Duration::from_secs(180))
                .await?;
            let tok = exchange_authorization_code(
                &http,
                GOOGLE_TOKEN_URL,
                &cid,
                csec.as_deref(),
                &cb.code,
                &pkce.verifier,
                &redirect_uri,
            )
            .await?;
            (
                AuthMode::OAuth,
                tok,
                None,
                Some(cid),
                csec,
                None,
                None,
                None,
            )
        };

    let backend = store.save_with_backend(&account, &token)?;
    let granted_scopes = if token.granted_scopes.is_empty() {
        scopes.iter().map(|s| (*s).to_string()).collect()
    } else {
        token.granted_scopes.clone()
    };

    let profile = AccountProfile {
        auth_mode,
        readonly: args.readonly,
        client_id,
        client_secret,
        service_account_path: sa_path,
        adc_path,
        quota_project_id: quota_project_id.clone(),
        ca_cert_path: args.ca_cert.map(|p| p.display().to_string()),
        email: email.clone(),
        granted_scopes: granted_scopes.clone(),
    };
    register_account(&mut config, &account, profile, !args.no_activate)?;
    config.save(&config_dir)?;

    if ctx.json {
        print_json(&json!({
            "ok": true,
            "account": account,
            "auth_mode": auth_mode.as_str(),
            "readonly": args.readonly,
            "email": email,
            "quota_project_id": quota_project_id,
            "token_backend": format!("{backend:?}"),
            "granted_scopes": granted_scopes,
            "active_account": config.active_account,
        }))?;
    } else {
        let qp_suffix = quota_project_id
            .as_deref()
            .map(|p| format!(", quota_project={p}"))
            .unwrap_or_default();
        println!(
            "Logged in account '{account}' via {} (readonly={}, scopes={}{qp_suffix}).",
            auth_mode.as_str(),
            args.readonly,
            granted_scopes.len()
        );
        if args.no_activate {
            println!(
                "Active account unchanged: '{}' (switch with `gdocs accounts use {account}`).",
                config.active_account
            );
        } else {
            println!("Active account: '{account}'.");
        }
        if auth_mode == AuthMode::Adc && quota_project_id.is_none() {
            eprintln!(
                "Hint: ADC has no quota_project_id. If Google APIs return 403, run:\n  {ADC_QUOTA_HINT}"
            );
        }
    }
    Ok(())
}

pub fn run_whoami(ctx: &GlobalContext) -> Result<()> {
    if ctx.demo {
        let svc = GdocsService::new_demo(ctx.read_only)?;
        let status = svc.status()?;
        if ctx.json {
            return print_json(&json!(status));
        }
        println!("Account: demo (offline --demo mode)");
        println!("Cached docs: {}", status.cached_docs_count);
        return Ok(());
    }
    if ctx.public {
        let svc = build_public_service()?;
        let status = svc.status()?;
        if ctx.json {
            return print_json(&json!(status));
        }
        println!("Account: public (zero-login public shared-link mode)");
        println!("Cached docs: {}", status.cached_docs_count);
        return Ok(());
    }

    let config_dir = resolve_config_dir()?;
    let config = GoogleConfig::load(&config_dir)?;
    let (account, profile_opt) = config.resolve_account(ctx.account.as_deref())?;
    let token = KeyringTokenStore::new(&config_dir).load(account);
    let token_error = token.as_ref().err().map(ToString::to_string);
    let token = token.ok().flatten();

    let (quota_project_id, adc_error) = quota_project_report(profile_opt);
    let payload = json!({
        "account": account,
        "configured": profile_opt.is_some(),
        "auth_mode": profile_opt.map(|p| p.auth_mode.as_str()),
        "readonly": profile_opt.is_some_and(|p| p.readonly),
        "email": profile_opt.and_then(|p| p.email.clone()),
        "quota_project_id": quota_project_id,
        "has_token": token.is_some(),
        "token_expired_soon": token.as_ref().map(|t| t.is_expired_soon(60)),
        "token_error": token_error,
        "adc_error": adc_error,
        "granted_scopes": profile_opt.map(|p| p.granted_scopes.clone()).unwrap_or_default(),
    });

    if ctx.json {
        return print_json(&payload);
    }

    match profile_opt {
        Some(p) => {
            println!("Account: {account}");
            println!("Auth mode: {}", p.auth_mode);
            println!("Readonly: {}", p.readonly);
            if let Some(email) = &p.email {
                println!("Email: {email}");
            }
            if let Some(qp) = &quota_project_id {
                println!("Quota project: {qp}");
            }
            if let Some(err) = &adc_error {
                println!("ADC credentials error: {err}");
            }
            println!(
                "Token stored: {}",
                if token.is_some() { "yes" } else { "no" }
            );
            if let Some(err) = &token_error {
                println!("Token read error: {err}");
            }
            println!("Scopes: {}", p.granted_scopes.len());
        }
        None => {
            println!("Not logged in (active account: '{account}').");
            println!(
                "Read public links with `gdocs <shared-doc-url>`, sign in with `gdocs login --oauth-file auto` or `gdocs login --adc`, or try `gdocs --demo`."
            );
        }
    }
    Ok(())
}

pub async fn run_doctor(ctx: &GlobalContext, args: DoctorArgs) -> Result<()> {
    let config_dir = resolve_config_dir()?;
    let config = GoogleConfig::load(&config_dir)?;
    let (account, profile_opt) = config.resolve_account(ctx.account.as_deref())?;
    let db_path = account_cache_db_path(&config_dir, account)?;
    let token = KeyringTokenStore::new(&config_dir).load(account);
    let token_error = token.as_ref().err().map(ToString::to_string);
    let has_token = matches!(token, Ok(Some(_)));

    let db_status = db_path.exists().then(|| -> Result<(i64, String)> {
        let pool = bitefoundry_sqlite::SqlitePool::open_readonly(&db_path)?;
        let conn = pool.read_conn()?;
        let mode = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
        Ok((bitefoundry_sqlite::user_version(&conn)?, mode))
    });
    let db_error = db_status.as_ref().and_then(|status| status.as_ref().err());
    let db_status = db_status.as_ref().and_then(|status| status.as_ref().ok());
    let db_on_network_fs = bitefoundry_sqlite::is_network_filesystem(&db_path);
    let db_journal_hint = db_on_network_fs
        .then_some("SQLite uses journal_mode=DELETE for safer locking on network filesystems.");

    let auth_mode = profile_opt.map(|p| p.auth_mode);
    let (quota_project_id, adc_error) = quota_project_report(profile_opt);
    let missing_adc_quota_project = auth_mode == Some(AuthMode::Adc) && quota_project_id.is_none();
    let adc_hint = missing_adc_quota_project.then_some(ADC_QUOTA_HINT);

    let probe_result = if args.probe {
        match build_service(ctx, true) {
            Ok(svc) => match svc.list_docs(None, false, None, 1).await {
                Ok(docs) => Some(json!({
                    "ok": true,
                    "sample_docs": docs.len(),
                })),
                Err(err) => Some(json!({
                    "ok": false,
                    "error": err.to_string(),
                })),
            },
            Err(err) => Some(json!({
                "ok": false,
                "error": err.to_string(),
            })),
        }
    } else {
        None
    };

    let report = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "config_dir": config_dir.display().to_string(),
        "active_account": account,
        "account_configured": profile_opt.is_some(),
        "auth_mode": auth_mode.map(AuthMode::as_str),
        "quota_project_id": quota_project_id,
        "adc_quota_project_hint": adc_hint,
        "has_token": has_token,
        "token_error": token_error,
        "adc_error": adc_error,
        "cache_db_path": db_path.display().to_string(),
        "cache_db_exists": db_path.exists(),
        "db_on_network_fs": db_on_network_fs,
        "cache_journal_mode_hint": db_journal_hint,
        "cache_db_error": db_error.map(|err| format!("{err:#}")),
        "cache_schema_version": db_status.map(|(v, _)| *v),
        "cache_journal_mode": db_status.map(|(_, m)| m.as_str()),
        "demo_mode": ctx.demo,
        "probe": probe_result,
    });

    if ctx.json {
        return print_json(&report);
    }

    println!("gdocs doctor v{}", env!("CARGO_PKG_VERSION"));
    println!("  Config dir: {}", config_dir.display());
    println!(
        "  Account: {} (configured={}, token={})",
        account,
        profile_opt.is_some(),
        has_token
    );
    if let Some(err) = &token_error {
        println!("  Token read error: {err}");
    }
    if let Some(mode) = auth_mode {
        println!("  Auth mode: {mode}");
    }
    if let Some(err) = &adc_error {
        println!("  ADC credentials error: {err}");
    }
    if let Some(qp) = quota_project_id.as_deref() {
        println!("  Quota project: {qp} (x-goog-user-project)");
    } else if missing_adc_quota_project {
        println!("  Quota project: (not set)");
        println!(
            "  Hint: ADC requests without a quota project may fail with 403 PERMISSION_DENIED."
        );
        println!("        Run: {ADC_QUOTA_HINT}");
    }
    println!(
        "  Cache DB: {} (exists={})",
        db_path.display(),
        db_path.exists()
    );
    println!("  Cache DB on network filesystem: {db_on_network_fs}");
    if let Some(hint) = db_journal_hint {
        println!("  Hint: {hint}");
    }
    if let Some((ver, mode)) = db_status {
        println!("  SQLite: schema v{ver}, journal_mode={mode}");
    }
    if let Some(err) = db_error {
        println!("  Cache DB error: {err:#}");
    }
    if let Some(probe) = probe_result {
        if probe["ok"].as_bool() == Some(true) {
            let n = probe["sample_docs"].as_u64().unwrap_or(0);
            println!("  API probe: ok (reachable, sample_docs={n})");
        } else {
            let err_msg = probe["error"].as_str().unwrap_or("unknown error");
            println!("  API probe: FAILED — {err_msg}");
            if missing_adc_quota_project {
                println!("  Fix: {ADC_QUOTA_HINT}");
            }
        }
    }
    Ok(())
}

/// Saves `profile` as `account`; `activate` is false for `login --no-activate`.
fn register_account(
    config: &mut GoogleConfig,
    account: &str,
    profile: AccountProfile,
    activate: bool,
) -> Result<()> {
    config.upsert_account(account, profile)?;
    if activate {
        config.active_account = account.to_string();
    }
    Ok(())
}

fn resolve_oauth_client_credentials(args: &LoginArgs) -> Result<(String, Option<String>)> {
    if let Some(raw_spec) = args.oauth_file.as_deref() {
        let spec = raw_spec.trim();
        let path = if spec.eq_ignore_ascii_case("auto") {
            let dl_dir = dirs::download_dir().ok_or_else(|| {
                anyhow::anyhow!(
                    "Could not locate Downloads directory. Pass an explicit path: `gdocs login --oauth-file <client_secret.json>`"
                )
            })?;
            discover_latest_oauth_file_in_dir(&dl_dir)?
        } else if !spec.is_empty() {
            PathBuf::from(spec)
        } else {
            anyhow::bail!("--oauth-file requires a path to client_secret.json or \"auto\"");
        };

        eprintln!("Using OAuth client file: {}", path.display());
        let raw = fs::read_to_string(&path)
            .with_context(|| format!("failed to read OAuth client file {}", path.display()))?;
        let (cid, file_secret) = parse_oauth_client_json(&raw)?;
        let secret = args
            .client_secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or(file_secret);
        return Ok((cid, secret));
    }

    let cid = args
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "Pass `--oauth-file <client_secret.json|auto>`, `--oauth --client-id <ID>`, `--adc`, or `--service-account <PATH>`"
            )
        })?;
    let secret = args
        .client_secret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Ok((cid.to_string(), secret))
}

pub(crate) fn parse_oauth_client_json(raw: &str) -> Result<(String, Option<String>)> {
    let root: Value = serde_json::from_str(raw).context(
        "OAuth client file is not valid JSON (expected Google Cloud Console client_secret_*.json)",
    )?;
    let section = root
        .get("installed")
        .or_else(|| root.get("web"))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "OAuth client JSON must contain an \"installed\" or \"web\" credentials object"
            )
        })?;
    let client_id = section
        .get("client_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("OAuth client JSON is missing a non-empty \"client_id\""))?
        .to_string();
    let client_secret = section
        .get("client_secret")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Ok((client_id, client_secret))
}

pub(crate) fn discover_latest_oauth_file_in_dir(dir: &Path) -> Result<PathBuf> {
    let entries = fs::read_dir(dir)
        .with_context(|| format!("failed to scan {} for client_secret_*.json", dir.display()))?;

    let mut best: Option<(SystemTime, String, PathBuf)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if !lower.starts_with("client_secret_") || !lower.ends_with(".json") {
            continue;
        }
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let replace = match &best {
            None => true,
            Some((best_time, best_name, _)) => (mtime, &lower) > (*best_time, best_name),
        };
        if replace {
            best = Some((mtime, lower, path));
        }
    }

    best.map(|(_, _, path)| path).ok_or_else(|| {
        anyhow::anyhow!(
            "No client_secret_*.json found in {}. Download your Desktop OAuth JSON from Google Cloud Console or pass `--oauth-file <PATH>`.",
            dir.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_google_cloud_installed_and_web_oauth_json() {
        let installed = r#"{
            "installed": {
                "client_id": "123456-abc.apps.googleusercontent.com",
                "project_id": "my-proj",
                "client_secret": "GOCSPX-secret-value",
                "redirect_uris": ["http://localhost"]
            }
        }"#;
        let (cid, csec) = parse_oauth_client_json(installed).unwrap();
        assert_eq!(cid, "123456-abc.apps.googleusercontent.com");
        assert_eq!(csec.as_deref(), Some("GOCSPX-secret-value"));

        let web = r#"{
            "web": {
                "client_id": "999999-web.apps.googleusercontent.com"
            }
        }"#;
        let (web_id, web_sec) = parse_oauth_client_json(web).unwrap();
        assert_eq!(web_id, "999999-web.apps.googleusercontent.com");
        assert_eq!(web_sec, None);

        assert!(parse_oauth_client_json("{}").is_err());
        assert!(parse_oauth_client_json("not-json").is_err());
    }

    #[test]
    fn login_no_activate_keeps_the_active_account() {
        let mut config = GoogleConfig {
            active_account: "work".to_string(),
            ..GoogleConfig::default()
        };
        register_account(&mut config, "home", AccountProfile::default(), false).unwrap();
        assert_eq!(config.active_account, "work");
        assert!(config.accounts.contains_key("home"));

        register_account(&mut config, "home", AccountProfile::default(), true).unwrap();
        assert_eq!(config.active_account, "home");
        assert!(register_account(&mut config, "CON.txt", AccountProfile::default(), true).is_err());
        assert_eq!(config.active_account, "home");
    }

    #[test]
    fn discovers_newest_client_secret_json_in_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let older = tmp.path().join("client_secret_111.json");
        let newer = tmp.path().join("client_secret_222.json");
        let unrelated = tmp.path().join("other.json");

        fs::write(&unrelated, "{}").unwrap();
        fs::write(&older, r#"{"installed":{"client_id":"old"}}"#).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        fs::write(&newer, r#"{"installed":{"client_id":"new"}}"#).unwrap();

        let found = discover_latest_oauth_file_in_dir(tmp.path()).unwrap();
        assert_eq!(found, newer);
    }
}
