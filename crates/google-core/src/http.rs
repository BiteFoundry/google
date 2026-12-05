//! Resilient Google Workspace HTTP client with configurable base URLs, custom CA PEM support,
//! automatic 401 token refresh, 429/5xx exponential backoff (`Retry-After`), and structured
//! Google API error mapping.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use bitefoundry_runtime::tls::{
    apply_extra_ca_to_builder, is_unknown_issuer, load_extra_cas_with, tls_trust_hint,
    ExtraCaConfig,
};
use reqwest::header::{AUTHORIZATION, RETRY_AFTER, USER_AGENT};
use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use time::format_description::well_known::Rfc2822;
use time::OffsetDateTime;

use crate::auth::{
    exchange_adc_token, exchange_service_account_token, load_adc_credentials,
    load_service_account_key, refresh_oauth_token, TokenSet, TokenStore, GOOGLE_TOKEN_URL,
};
use crate::config::{AccountProfile, AuthMode};
use crate::error::{GoogleError, Result};

/// Default Google Docs API v1 base URL.
pub const DEFAULT_DOCS_BASE_URL: &str = "https://docs.googleapis.com";
/// Default Google Drive API v3 base URL.
pub const DEFAULT_DRIVE_BASE_URL: &str = "https://www.googleapis.com";
/// Default Google Sheets API v4 base URL.
pub const DEFAULT_SHEETS_BASE_URL: &str = "https://sheets.googleapis.com";

/// Boxed future alias used by async traits in `google-core`.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Overridable base URLs for Google Workspace APIs (used by local mock/contract tests).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoogleEndpoints {
    /// Base URL for Google Docs API (`https://docs.googleapis.com`).
    pub docs_base_url: String,
    /// Base URL for Google Drive API (`https://www.googleapis.com`).
    pub drive_base_url: String,
    /// Base URL for Google Sheets API (`https://sheets.googleapis.com`).
    pub sheets_base_url: String,
    /// OAuth 2.0 token endpoint (`https://oauth2.googleapis.com/token`).
    pub token_url: String,
}

impl Default for GoogleEndpoints {
    fn default() -> Self {
        Self {
            docs_base_url: DEFAULT_DOCS_BASE_URL.to_string(),
            drive_base_url: DEFAULT_DRIVE_BASE_URL.to_string(),
            sheets_base_url: DEFAULT_SHEETS_BASE_URL.to_string(),
            token_url: GOOGLE_TOKEN_URL.to_string(),
        }
    }
}

impl GoogleEndpoints {
    /// Points all Google API base URLs to a single mock server root (useful in tests).
    pub fn single_base(base_url: impl Into<String>) -> Self {
        let base = base_url.into().trim_end_matches('/').to_string();
        Self {
            docs_base_url: base.clone(),
            drive_base_url: base.clone(),
            sheets_base_url: base.clone(),
            token_url: format!("{base}/token"),
        }
    }
}

/// Configuration for [`GoogleHttpClient`].
#[derive(Debug, Clone)]
pub struct GoogleHttpConfig {
    /// API endpoint base URLs.
    pub endpoints: GoogleEndpoints,
    /// Optional path to a corporate root CA PEM file (single or multi-certificate bundle).
    pub ca_cert_path: Option<PathBuf>,
    /// Optional Google Cloud quota/billing project ID sent via `x-goog-user-project`.
    pub quota_project_id: Option<String>,
    /// Per-request timeout.
    pub timeout: Duration,
    /// Maximum retries for HTTP 429 and transient 5xx responses (default `3`).
    pub max_retries: usize,
    /// Base backoff delay in milliseconds (doubled per attempt; default `250`).
    pub base_backoff_ms: u64,
    /// User-Agent header value.
    pub user_agent: String,
}

impl Default for GoogleHttpConfig {
    fn default() -> Self {
        Self {
            endpoints: GoogleEndpoints::default(),
            ca_cert_path: None,
            quota_project_id: None,
            timeout: Duration::from_secs(30),
            max_retries: 3,
            base_backoff_ms: 250,
            user_agent: format!("bitefoundry-google/{}", env!("CARGO_PKG_VERSION")),
        }
    }
}

/// Supplies current and refreshed OAuth access tokens to [`GoogleHttpClient`].
pub trait TokenProvider: Send + Sync {
    /// Returns a usable [`TokenSet`] (may refresh proactively if near expiry).
    fn current_token(&self) -> BoxFuture<'_, Result<TokenSet>>;
    /// Forces a token refresh (called once automatically on HTTP 401).
    fn refresh_token(&self) -> BoxFuture<'_, Result<TokenSet>>;
}

/// Static token provider for simple tests and offline/mock setups.
#[derive(Debug, Clone)]
pub struct StaticTokenProvider {
    token: TokenSet,
}

impl StaticTokenProvider {
    /// Creates a provider returning a fixed bearer token.
    pub fn new(access_token: impl Into<String>) -> Self {
        Self {
            token: TokenSet {
                access_token: access_token.into(),
                refresh_token: None,
                expires_at_unix: i64::MAX / 2,
                granted_scopes: Vec::new(),
                token_type: "Bearer".to_string(),
            },
        }
    }

    /// Creates a provider from a full [`TokenSet`].
    pub fn from_token_set(token: TokenSet) -> Self {
        Self { token }
    }
}

impl TokenProvider for StaticTokenProvider {
    fn current_token(&self) -> BoxFuture<'_, Result<TokenSet>> {
        Box::pin(async move { Ok(self.token.clone()) })
    }

    fn refresh_token(&self) -> BoxFuture<'_, Result<TokenSet>> {
        Box::pin(async move {
            Err(GoogleError::AuthRequired {
                account: "static".to_string(),
                hint: "static token cannot be refreshed".to_string(),
            })
        })
    }
}

/// Production [`TokenProvider`] backed by an [`AccountProfile`] and [`TokenStore`].
pub struct AccountTokenProvider {
    account: String,
    profile: AccountProfile,
    store: Arc<dyn TokenStore>,
    http: reqwest::Client,
    token_url: String,
    binary_name: String,
}

impl AccountTokenProvider {
    /// Creates a token provider for a configured Google account profile.
    pub fn new(
        account: impl Into<String>,
        profile: AccountProfile,
        store: Arc<dyn TokenStore>,
        http: reqwest::Client,
        token_url: impl Into<String>,
        binary_name: impl Into<String>,
    ) -> Self {
        Self {
            account: account.into(),
            profile,
            store,
            http,
            token_url: token_url.into(),
            binary_name: binary_name.into(),
        }
    }
}

impl TokenProvider for AccountTokenProvider {
    fn current_token(&self) -> BoxFuture<'_, Result<TokenSet>> {
        Box::pin(async move {
            if let Some(tok) = self.store.load(&self.account)? {
                if !tok.is_expired_soon(60) {
                    return Ok(tok);
                }
            }
            self.refresh_token().await
        })
    }

    fn refresh_token(&self) -> BoxFuture<'_, Result<TokenSet>> {
        Box::pin(async move {
            let refreshed = match self.profile.auth_mode {
                AuthMode::OAuth => {
                    let existing = self.store.load(&self.account)?.ok_or_else(|| {
                        GoogleError::AuthRequired {
                            account: self.account.clone(),
                            hint: format!(
                                "Run: {} login --account {}",
                                self.binary_name, self.account
                            ),
                        }
                    })?;
                    let refresh = existing.refresh_token.as_deref().ok_or_else(|| {
                        GoogleError::AuthRequired {
                            account: self.account.clone(),
                            hint: format!(
                                "No refresh token stored; run: {} login --account {}",
                                self.binary_name, self.account
                            ),
                        }
                    })?;
                    let client_id = self.profile.client_id.as_deref().ok_or_else(|| {
                        GoogleError::Config(format!(
                            "account '{}' missing client_id for OAuth refresh",
                            self.account
                        ))
                    })?;
                    refresh_oauth_token(
                        &self.http,
                        &self.token_url,
                        client_id,
                        self.profile.client_secret.as_deref(),
                        refresh,
                        &existing.granted_scopes,
                    )
                    .await?
                }
                AuthMode::Adc => {
                    let adc_path = self.profile.adc_path.as_deref().map(PathBuf::from);
                    let adc = load_adc_credentials(adc_path.as_deref())?;
                    exchange_adc_token(&self.http, &self.token_url, &adc).await?
                }
                AuthMode::ServiceAccount => {
                    let sa_path =
                        self.profile
                            .service_account_path
                            .as_deref()
                            .ok_or_else(|| {
                                GoogleError::Config(format!(
                                    "account '{}' missing service_account_path",
                                    self.account
                                ))
                            })?;
                    let key = load_service_account_key(PathBuf::from(sa_path).as_path())?;
                    let scopes: Vec<&str> = self
                        .profile
                        .granted_scopes
                        .iter()
                        .map(String::as_str)
                        .collect();
                    let token_override =
                        (self.token_url != GOOGLE_TOKEN_URL).then_some(self.token_url.as_str());
                    exchange_service_account_token(&self.http, token_override, &key, &scopes)
                        .await?
                }
            };
            self.store.save(&self.account, &refreshed)?;
            Ok(refreshed)
        })
    }
}

/// Environment variables inspected for extra PEM root CA certificates (file path or inline PEM),
/// alongside shared `SSL_CERT_FILE` and `NODE_EXTRA_CA_CERTS` ambient fallbacks.
pub const EXTRA_CA_ENV_VARS: [&str; 2] = ["GOOGLE_EXTRA_CA_PEM", "GDOCS_EXTRA_CA_PEM"];

/// Returns the default [`ExtraCaConfig`] for Google Workspace HTTP clients.
pub fn extra_ca_config() -> ExtraCaConfig {
    ExtraCaConfig::with_app_env_vars(EXTRA_CA_ENV_VARS)
}

/// Builds a `reqwest::Client` configured with timeout, ambient extra CA trust via
/// [`bitefoundry_runtime::tls`], and an optional explicit custom CA PEM bundle path.
pub fn build_reqwest_client(
    timeout: Duration,
    ca_cert_path: Option<&PathBuf>,
) -> Result<reqwest::Client> {
    let mut builder = apply_extra_ca_to_builder(
        reqwest::Client::builder().timeout(timeout),
        &extra_ca_config(),
    )
    .map_err(|err| GoogleError::Config(format!("failed to load extra CA certificates: {err}")))?;

    if let Some(pem_path) = ca_cert_path {
        let path_str = pem_path.to_string_lossy().into_owned();
        let explicit_cfg = ExtraCaConfig::new("ca_cert_path").with_shared_env_vars([] as [&str; 0]);
        let loaded = load_extra_cas_with(&explicit_cfg, |name| {
            (name == "ca_cert_path").then(|| path_str.clone())
        })
        .map_err(|err| {
            GoogleError::Config(format!(
                "failed to load custom CA certificate {}: {err}",
                pem_path.display()
            ))
        })?;
        builder = loaded.apply_to_builder(builder).map_err(|err| {
            GoogleError::Config(format!(
                "failed to apply custom CA certificate {}: {err}",
                pem_path.display()
            ))
        })?;
    }

    builder.build().map_err(GoogleError::Http)
}

/// Authenticated, retry-aware HTTP client for Google Workspace APIs.
#[derive(Clone)]
pub struct GoogleHttpClient {
    http: reqwest::Client,
    config: GoogleHttpConfig,
    auth: Arc<dyn TokenProvider>,
}

impl GoogleHttpClient {
    /// Creates a new [`GoogleHttpClient`].
    pub fn new(config: GoogleHttpConfig, auth: Arc<dyn TokenProvider>) -> Result<Self> {
        let http = build_reqwest_client(config.timeout, config.ca_cert_path.as_ref())?;
        Ok(Self::with_http(config, auth, http))
    }

    /// Creates a [`GoogleHttpClient`] that reuses `http` (e.g. the token provider's client).
    pub fn with_http(
        config: GoogleHttpConfig,
        auth: Arc<dyn TokenProvider>,
        http: reqwest::Client,
    ) -> Self {
        Self { http, config, auth }
    }

    /// Returns the configured Google API endpoints.
    pub fn endpoints(&self) -> &GoogleEndpoints {
        &self.config.endpoints
    }

    /// Returns the underlying `reqwest::Client`.
    pub fn reqwest_client(&self) -> &reqwest::Client {
        &self.http
    }

    /// Sends an authenticated `GET` request and deserializes the JSON response.
    pub async fn get_json<T: DeserializeOwned>(&self, url: &str) -> Result<T> {
        self.send_json::<serde_json::Value, T>(Method::GET, url, None)
            .await
    }

    /// Sends an authenticated `POST` request with a JSON body and deserializes the response.
    pub async fn post_json<B: Serialize + Sync, T: DeserializeOwned>(
        &self,
        url: &str,
        body: &B,
    ) -> Result<T> {
        self.send_json(Method::POST, url, Some(body)).await
    }

    /// Sends an authenticated `PATCH` request with a JSON body and deserializes the response.
    pub async fn patch_json<B: Serialize + Sync, T: DeserializeOwned>(
        &self,
        url: &str,
        body: &B,
    ) -> Result<T> {
        self.send_json(Method::PATCH, url, Some(body)).await
    }

    /// Sends an authenticated `DELETE` request.
    pub async fn delete(&self, url: &str) -> Result<()> {
        let _ = self.send_raw(Method::DELETE, url, None).await?;
        Ok(())
    }

    /// Sends an authenticated JSON request with automatic 401 refresh and GET/HEAD retries on 429/5xx.
    pub async fn send_json<B: Serialize + Sync, T: DeserializeOwned>(
        &self,
        method: Method,
        url: &str,
        body: Option<&B>,
    ) -> Result<T> {
        let json_body = match body {
            Some(b) => Some(serde_json::to_value(b).map_err(|err| {
                GoogleError::InvalidInput(format!("failed to serialize request body: {err}"))
            })?),
            None => None,
        };
        let text = self.send_raw(method, url, json_body.as_ref()).await?;
        serde_json::from_str(&text).map_err(|err| GoogleError::ApiError {
            status: 200,
            code: Some("INVALID_JSON".to_string()),
            message: format!("failed to deserialize Google API response: {err}"),
        })
    }

    /// Sends an authenticated request and returns the raw response body text.
    pub async fn send_raw(
        &self,
        method: Method,
        url: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<String> {
        let mut token = self.auth.current_token().await?;
        let mut refreshed_on_401 = false;
        let mut refresh_error = None;
        let mut attempt: usize = 0;

        loop {
            let mut req = self
                .http
                .request(method.clone(), url)
                .header(AUTHORIZATION, format!("Bearer {}", token.access_token))
                .header(USER_AGENT, &self.config.user_agent);

            if let Some(proj) = self
                .config
                .quota_project_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                req = req.header("x-goog-user-project", proj);
            }

            if let Some(payload) = body {
                req = req.json(payload);
            }

            let resp = req.send().await.map_err(|err| {
                if is_unknown_issuer(&err) {
                    GoogleError::Config(format!("{}: {err}", tls_trust_hint(EXTRA_CA_ENV_VARS[0])))
                } else {
                    GoogleError::Http(err)
                }
            })?;
            let status = resp.status();

            if status.is_success() {
                return Ok(resp.text().await?);
            }

            if status == StatusCode::UNAUTHORIZED && !refreshed_on_401 {
                refreshed_on_401 = true;
                match self.auth.refresh_token().await {
                    Ok(new_token) => {
                        token = new_token;
                        continue;
                    }
                    Err(err) => refresh_error = Some(err),
                }
            }

            let retry_after = parse_retry_after(resp.headers().get(RETRY_AFTER));
            let text = resp.text().await.unwrap_or_default();

            let is_transient = matches!(status.as_u16(), 429 | 500 | 502 | 503 | 504);
            if matches!(method, Method::GET | Method::HEAD)
                && is_transient
                && attempt < self.config.max_retries
            {
                let delay = retry_after.unwrap_or_else(|| {
                    let shift = u32::try_from(attempt).unwrap_or(10).min(10);
                    Duration::from_millis(self.config.base_backoff_ms.saturating_mul(1u64 << shift))
                });
                attempt += 1;
                tokio::time::sleep(delay).await;
                continue;
            }

            let mut err = map_google_api_error(status, url, &text, retry_after);
            if let (GoogleError::AuthRequired { hint, .. }, Some(cause)) = (&mut err, refresh_error)
            {
                hint.push_str(&format!("; token refresh failed: {cause}"));
            }
            return Err(err);
        }
    }
}

/// Parses an HTTP `Retry-After` header (either integer seconds or RFC 2822 HTTP-date).
pub fn parse_retry_after(header: Option<&reqwest::header::HeaderValue>) -> Option<Duration> {
    let raw = header?.to_str().ok()?.trim();
    if let Ok(secs) = raw.parse::<u64>() {
        return Some(Duration::from_secs(secs));
    }
    if let Ok(target) = OffsetDateTime::parse(raw, &Rfc2822) {
        let delta = target.unix_timestamp() - OffsetDateTime::now_utc().unix_timestamp();
        let secs = u64::try_from(delta.max(0)).unwrap_or(0);
        return Some(Duration::from_secs(secs));
    }
    None
}

#[derive(Debug, Deserialize)]
struct GoogleErrorEnvelope {
    error: GoogleErrorBody,
}

#[derive(Debug, Deserialize)]
struct GoogleErrorBody {
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    errors: Vec<GoogleErrorDetail>,
}

#[derive(Debug, Deserialize)]
struct GoogleErrorDetail {
    #[serde(default)]
    reason: Option<String>,
}

fn map_google_api_error(
    status: StatusCode,
    url: &str,
    body: &str,
    retry_after: Option<Duration>,
) -> GoogleError {
    let parsed = serde_json::from_str::<GoogleErrorEnvelope>(body).ok();
    let code = parsed.as_ref().and_then(|e| e.error.status.clone());
    let reasons: Vec<String> = parsed
        .as_ref()
        .map(|e| {
            e.error
                .errors
                .iter()
                .filter_map(|d| d.reason.clone())
                .collect()
        })
        .unwrap_or_default();
    let message = parsed
        .and_then(|e| e.error.message)
        .filter(|m| !m.trim().is_empty())
        .unwrap_or_else(|| {
            if body.trim().is_empty() {
                status
                    .canonical_reason()
                    .unwrap_or("HTTP error")
                    .to_string()
            } else {
                body.chars().take(400).collect()
            }
        });

    match status.as_u16() {
        401 => GoogleError::AuthRequired {
            account: "active".to_string(),
            hint: format!("Google API returned 401 Unauthorized: {message}"),
        },
        403 if is_scope_error(code.as_deref(), &reasons, &message) => {
            GoogleError::InsufficientScope {
                missing: reasons,
                hint: format!(
                    "Google API rejected request due to insufficient OAuth scopes: {message}"
                ),
            }
        }
        404 => GoogleError::NotFound {
            resource: url.to_string(),
            message,
        },
        409 | 412 => GoogleError::RevisionConflict {
            resource_id: url.to_string(),
            expected_revision: None,
            message,
        },
        400 if code.as_deref() == Some("FAILED_PRECONDITION")
            && message.to_ascii_lowercase().contains("revision") =>
        {
            GoogleError::RevisionConflict {
                resource_id: url.to_string(),
                expected_revision: None,
                message,
            }
        }
        429 => GoogleError::RateLimited {
            retry_after_secs: retry_after.map(|d| d.as_secs()),
            message,
        },
        other => GoogleError::ApiError {
            status: other,
            code,
            message,
        },
    }
}

fn is_scope_error(code: Option<&str>, reasons: &[String], message: &str) -> bool {
    if reasons.iter().any(|r| {
        matches!(
            r.as_str(),
            "insufficientPermissions" | "ACCESS_TOKEN_SCOPE_INSUFFICIENT"
        )
    }) {
        return true;
    }
    if code == Some("PERMISSION_DENIED")
        && message
            .to_ascii_lowercase()
            .contains("insufficient authentication scopes")
    {
        return true;
    }
    false
}
