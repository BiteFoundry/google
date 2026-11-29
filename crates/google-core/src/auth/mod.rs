//! Google Workspace authentication: OAuth 2.0 PKCE, `gcloud` ADC, Service Account RS256 JWT,
//! and Keyring token storage with `0600` file fallback.

mod service_account;
mod store;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use bitefoundry_runtime::constant_time_eq;
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

use crate::error::{GoogleError, Result};
use crate::scopes::{ensure_scopes, parse_scope_string};

pub use service_account::{
    build_service_account_jwt, exchange_service_account_token, load_service_account_key,
    ServiceAccountKey,
};
pub use store::{KeyringTokenStore, MemoryTokenStore, TokenBackend, TokenStore};

/// Google OAuth 2.0 authorization endpoint.
pub const GOOGLE_AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";

/// Google OAuth 2.0 token endpoint.
pub const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";

/// OS keyring service identifier shared across all BiteFoundry Google CLIs.
pub const KEYRING_SERVICE: &str = "bitefoundry-google";

/// OAuth 2.0 token set persisted per account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenSet {
    /// Bearer access token.
    pub access_token: String,
    /// Optional OAuth refresh token for silent renewal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    /// Unix timestamp (UTC seconds) when `access_token` expires.
    pub expires_at_unix: i64,
    /// Scopes granted to this token.
    #[serde(default)]
    pub granted_scopes: Vec<String>,
    /// Token type (typically `"Bearer"`).
    #[serde(default = "default_token_type")]
    pub token_type: String,
}

fn default_token_type() -> String {
    "Bearer".to_string()
}

impl TokenSet {
    /// Returns `true` if the token is expired or will expire within `skew_secs` seconds.
    pub fn is_expired_soon(&self, skew_secs: i64) -> bool {
        let now = OffsetDateTime::now_utc().unix_timestamp();
        self.is_expired_at(now, skew_secs)
    }

    /// Deterministic expiry check against an explicit Unix timestamp.
    pub fn is_expired_at(&self, now_unix: i64, skew_secs: i64) -> bool {
        self.expires_at_unix <= now_unix.saturating_add(skew_secs)
    }

    /// Checks whether this token covers all `required` scopes.
    pub fn ensure_scopes(&self, required: &[&str], account: &str, binary_name: &str) -> Result<()> {
        ensure_scopes(&self.granted_scopes, required, account, binary_name)
    }
}

/// Generated RFC 7636 PKCE verifier and S256 challenge pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PkceChallenge {
    /// High-entropy code verifier sent during token exchange.
    pub verifier: String,
    /// `BASE64URL-ENCODE(SHA256(ASCII(verifier)))` sent in the authorization URL.
    pub challenge: String,
    /// Always `"S256"`.
    pub method: &'static str,
}

/// Generates an RFC 7636 PKCE verifier (86 URL-safe characters from 64 random bytes).
pub fn generate_pkce_verifier() -> String {
    let mut bytes = [0u8; 64];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Computes the RFC 7636 S256 code challenge for a PKCE verifier.
pub fn pkce_challenge_s256(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

/// Generates a fresh [`PkceChallenge`] pair.
pub fn generate_pkce() -> PkceChallenge {
    let verifier = generate_pkce_verifier();
    let challenge = pkce_challenge_s256(&verifier);
    PkceChallenge {
        verifier,
        challenge,
        method: "S256",
    }
}

/// Generates a random CSRF `state` token for interactive OAuth flows.
pub fn generate_oauth_state() -> String {
    let mut bytes = [0u8; 24];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Parameters for building a Google OAuth 2.0 authorization URL.
#[derive(Debug, Clone)]
pub struct OAuthStartParams<'a> {
    /// BYO OAuth 2.0 client ID.
    pub client_id: &'a str,
    /// Loopback redirect URI (e.g. `http://127.0.0.1:12345/callback`).
    pub redirect_uri: &'a str,
    /// Requested Google OAuth scopes.
    pub scopes: &'a [&'a str],
    /// Anti-CSRF state nonce.
    pub state: &'a str,
    /// S256 PKCE code challenge.
    pub code_challenge: &'a str,
    /// Optional override for the authorization endpoint (defaults to [`GOOGLE_AUTH_URL`]).
    pub auth_base_url: Option<&'a str>,
}

/// Builds a Google OAuth 2.0 PKCE authorization URL with `include_granted_scopes=true`,
/// `access_type=offline`, and `prompt=consent`.
pub fn build_authorization_url(params: &OAuthStartParams<'_>) -> Result<String> {
    if params.client_id.trim().is_empty() {
        return Err(GoogleError::InvalidInput(
            "OAuth client_id must not be empty".to_string(),
        ));
    }
    if params.scopes.is_empty() {
        return Err(GoogleError::InvalidInput(
            "at least one OAuth scope is required".to_string(),
        ));
    }

    let base = params.auth_base_url.unwrap_or(GOOGLE_AUTH_URL);
    let mut url = Url::parse(base).map_err(|err| {
        GoogleError::InvalidInput(format!("invalid OAuth authorization URL '{base}': {err}"))
    })?;

    let scope_joined = params.scopes.join(" ");
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", params.client_id)
        .append_pair("redirect_uri", params.redirect_uri)
        .append_pair("scope", &scope_joined)
        .append_pair("state", params.state)
        .append_pair("code_challenge", params.code_challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("access_type", "offline")
        .append_pair("include_granted_scopes", "true")
        .append_pair("prompt", "consent");

    Ok(url.into())
}

/// Authorization code and verified state received on the loopback callback listener.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthCallback {
    /// One-time OAuth authorization code.
    pub code: String,
    /// Verified CSRF state parameter.
    pub state: String,
}

/// Localhost (`127.0.0.1:0`) HTTP listener for receiving OAuth 2.0 loopback callbacks.
pub struct LoopbackListener {
    listener: TcpListener,
    redirect_uri: String,
}

impl LoopbackListener {
    /// Binds an ephemeral loopback TCP port on `127.0.0.1:0`.
    pub async fn bind() -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        Ok(Self {
            listener,
            redirect_uri: format!("http://127.0.0.1:{port}/callback"),
        })
    }

    /// Returns the bound callback URL (`http://127.0.0.1:<port>/callback`).
    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    /// Waits for a single OAuth callback request, validates `state`, writes an HTML confirmation
    /// page to the browser, and returns the authorization code.
    pub async fn wait_for_callback(
        self,
        expected_state: &str,
        timeout: Duration,
    ) -> Result<OAuthCallback> {
        let (mut stream, _) = tokio::time::timeout(timeout, self.listener.accept())
            .await
            .map_err(|_| {
                GoogleError::Config(
                    "timed out waiting for OAuth browser callback on 127.0.0.1".to_string(),
                )
            })??;

        let mut buf = [0u8; 8192];
        let n = stream.read(&mut buf).await?;
        let req_text = String::from_utf8_lossy(&buf[..n]);
        let first_line = req_text.lines().next().unwrap_or_default();
        let target = first_line.split_whitespace().nth(1).ok_or_else(|| {
            GoogleError::InvalidInput("malformed OAuth HTTP callback".to_string())
        })?;

        let parsed = Url::parse(&format!("http://127.0.0.1{target}")).map_err(|err| {
            GoogleError::InvalidInput(format!("invalid OAuth callback path '{target}': {err}"))
        })?;

        let mut code = None;
        let mut state = None;
        let mut oauth_error = None;
        for (k, v) in parsed.query_pairs() {
            match k.as_ref() {
                "code" => code = Some(v.into_owned()),
                "state" => state = Some(v.into_owned()),
                "error" => oauth_error = Some(v.into_owned()),
                _ => {}
            }
        }

        if let Some(err_code) = oauth_error {
            let _ = send_callback_html(
                &mut stream,
                400,
                "Authentication Cancelled",
                "Google returned an OAuth error. You may close this tab.",
            )
            .await;
            return Err(GoogleError::AuthRequired {
                account: "oauth".to_string(),
                hint: format!("OAuth authorization denied: {err_code}"),
            });
        }

        let got_state = state.ok_or_else(|| {
            GoogleError::InvalidInput("OAuth callback missing 'state' parameter".to_string())
        })?;
        if !constant_time_eq(got_state.as_bytes(), expected_state.as_bytes()) {
            let _ = send_callback_html(
                &mut stream,
                400,
                "State Mismatch",
                "OAuth state check failed. Please retry login.",
            )
            .await;
            return Err(GoogleError::InvalidInput(
                "OAuth callback state mismatch".to_string(),
            ));
        }

        let got_code = code.ok_or_else(|| {
            GoogleError::InvalidInput("OAuth callback missing 'code' parameter".to_string())
        })?;

        let _ = send_callback_html(
            &mut stream,
            200,
            "Authentication Complete",
            "BiteFoundry Google login succeeded. You may close this browser tab.",
        )
        .await;

        Ok(OAuthCallback {
            code: got_code,
            state: got_state,
        })
    }
}

async fn send_callback_html(
    stream: &mut tokio::net::TcpStream,
    status: u16,
    title: &str,
    message: &str,
) -> std::io::Result<()> {
    let reason = if status == 200 { "OK" } else { "Bad Request" };
    let body = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title></head>\
         <body style=\"font-family:system-ui,sans-serif;padding:2rem\">\
         <h2>{title}</h2><p>{message}</p></body></html>"
    );
    let resp = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(resp.as_bytes()).await?;
    stream.flush().await
}

#[derive(Debug, Deserialize)]
struct OAuthTokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default = "default_expires_in")]
    expires_in: i64,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default = "default_token_type")]
    token_type: String,
}

fn default_expires_in() -> i64 {
    3600
}

#[derive(Debug, Deserialize)]
struct OAuthErrorResponse {
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_description: Option<String>,
}

pub(crate) async fn parse_token_response(
    resp: reqwest::Response,
    fallback_refresh_token: Option<String>,
    fallback_scopes: &[String],
) -> Result<TokenSet> {
    let status = resp.status();
    let text = resp.text().await?;
    if !status.is_success() {
        let parsed = serde_json::from_str::<OAuthErrorResponse>(&text).ok();
        let code = parsed.as_ref().and_then(|e| e.error.clone());
        let msg = parsed
            .and_then(|e| e.error_description.or(e.error))
            .unwrap_or(text);
        if status.as_u16() == 400 || status.as_u16() == 401 {
            return Err(GoogleError::AuthRequired {
                account: "token".to_string(),
                hint: format!("OAuth token endpoint rejected request ({code:?}): {msg}"),
            });
        }
        return Err(GoogleError::ApiError {
            status: status.as_u16(),
            code,
            message: msg,
        });
    }

    let body: OAuthTokenResponse = serde_json::from_str(&text).map_err(|err| {
        GoogleError::Config(format!("failed to parse OAuth token response JSON: {err}"))
    })?;

    let now = OffsetDateTime::now_utc().unix_timestamp();
    let granted_scopes = body
        .scope
        .as_deref()
        .map(parse_scope_string)
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| fallback_scopes.to_vec());

    Ok(TokenSet {
        access_token: body.access_token,
        refresh_token: body.refresh_token.or(fallback_refresh_token),
        expires_at_unix: now.saturating_add(body.expires_in),
        granted_scopes,
        token_type: body.token_type,
    })
}

/// Exchanges an OAuth 2.0 authorization code + PKCE verifier for a [`TokenSet`].
pub async fn exchange_authorization_code(
    http: &reqwest::Client,
    token_url: &str,
    client_id: &str,
    client_secret: Option<&str>,
    code: &str,
    code_verifier: &str,
    redirect_uri: &str,
) -> Result<TokenSet> {
    let mut form = vec![
        ("grant_type", "authorization_code"),
        ("client_id", client_id),
        ("code", code),
        ("code_verifier", code_verifier),
        ("redirect_uri", redirect_uri),
    ];
    if let Some(secret) = client_secret.filter(|s| !s.is_empty()) {
        form.push(("client_secret", secret));
    }

    let resp = http.post(token_url).form(&form).send().await?;
    parse_token_response(resp, None, &[]).await
}

/// Refreshes an OAuth 2.0 access token using a stored refresh token.
pub async fn refresh_oauth_token(
    http: &reqwest::Client,
    token_url: &str,
    client_id: &str,
    client_secret: Option<&str>,
    refresh_token: &str,
    existing_scopes: &[String],
) -> Result<TokenSet> {
    let mut form = vec![
        ("grant_type", "refresh_token"),
        ("client_id", client_id),
        ("refresh_token", refresh_token),
    ];
    if let Some(secret) = client_secret.filter(|s| !s.is_empty()) {
        form.push(("client_secret", secret));
    }

    let resp = http.post(token_url).form(&form).send().await?;
    parse_token_response(resp, Some(refresh_token.to_string()), existing_scopes).await
}

/// Parsed `gcloud` Application Default Credentials (`authorized_user`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AdcCredentials {
    /// Credential type (expected `"authorized_user"`).
    #[serde(rename = "type", default)]
    pub cred_type: String,
    /// Google OAuth client ID.
    pub client_id: String,
    /// Google OAuth client secret.
    pub client_secret: String,
    /// Long-lived ADC refresh token.
    pub refresh_token: String,
    /// Optional quota project ID from `gcloud`.
    #[serde(default)]
    pub quota_project_id: Option<String>,
}

/// Resolves the `gcloud` Application Default Credentials file path.
///
/// Order: `GOOGLE_APPLICATION_CREDENTIALS` -> Windows `%APPDATA%\gcloud\application_default_credentials.json`
/// or Unix `~/.config/gcloud/application_default_credentials.json`.
pub fn resolve_adc_path() -> Result<PathBuf> {
    if let Ok(env_path) = std::env::var("GOOGLE_APPLICATION_CREDENTIALS") {
        let trimmed = env_path.trim();
        if !trimmed.is_empty() {
            return Ok(PathBuf::from(trimmed));
        }
    }

    #[cfg(windows)]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            let trimmed = appdata.trim();
            if !trimmed.is_empty() {
                return Ok(PathBuf::from(trimmed)
                    .join("gcloud")
                    .join("application_default_credentials.json"));
            }
        }
    }

    #[cfg(not(windows))]
    {
        if let Ok(home) = std::env::var("HOME") {
            let trimmed = home.trim();
            if !trimmed.is_empty() {
                return Ok(PathBuf::from(trimmed)
                    .join(".config")
                    .join("gcloud")
                    .join("application_default_credentials.json"));
            }
        }
    }

    let base = dirs::config_dir().ok_or_else(|| {
        GoogleError::Config(
            "unable to locate gcloud ADC file; set GOOGLE_APPLICATION_CREDENTIALS".to_string(),
        )
    })?;
    Ok(base
        .join("gcloud")
        .join("application_default_credentials.json"))
}

/// Loads `gcloud` ADC `authorized_user` credentials from an explicit path or [`resolve_adc_path`].
pub fn load_adc_credentials(path: Option<&Path>) -> Result<AdcCredentials> {
    let resolved = match path {
        Some(p) => p.to_path_buf(),
        None => resolve_adc_path()?,
    };
    if !resolved.exists() {
        return Err(GoogleError::AuthRequired {
            account: "adc".to_string(),
            hint: format!(
                "ADC file not found at {}; run `gcloud auth application-default login`",
                resolved.display()
            ),
        });
    }
    let raw = fs::read_to_string(&resolved)?;
    let val: serde_json::Value = serde_json::from_str(&raw).map_err(|err| {
        GoogleError::Config(format!(
            "failed to parse ADC JSON at {}: {err}",
            resolved.display()
        ))
    })?;
    if val.get("type").and_then(serde_json::Value::as_str) == Some("service_account") {
        return Err(GoogleError::Config(format!(
            "{} is a service_account key; pass --service-account instead of --adc",
            resolved.display()
        )));
    }
    let creds: AdcCredentials = serde_json::from_value(val).map_err(|err| {
        GoogleError::Config(format!(
            "invalid authorized_user ADC JSON at {}: {err}",
            resolved.display()
        ))
    })?;
    if creds.cred_type != "authorized_user" {
        return Err(GoogleError::Config(format!(
            "unsupported ADC credential type '{}'; expected 'authorized_user'",
            creds.cred_type
        )));
    }
    Ok(creds)
}

/// Exchanges a `gcloud` ADC refresh token for a fresh access token.
pub async fn exchange_adc_token(
    http: &reqwest::Client,
    token_url: &str,
    adc: &AdcCredentials,
) -> Result<TokenSet> {
    refresh_oauth_token(
        http,
        token_url,
        &adc.client_id,
        Some(&adc.client_secret),
        &adc.refresh_token,
        &[],
    )
    .await
}
