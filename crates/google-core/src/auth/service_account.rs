//! Google Cloud Service Account JSON loader and RS256 JWT-bearer token exchange.

use std::fs;
use std::path::Path;

use base64::engine::general_purpose::{STANDARD as BASE64_STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use ring::rand::SystemRandom;
use ring::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use serde::Deserialize;
use time::OffsetDateTime;

use crate::auth::{parse_token_response, TokenSet, GOOGLE_TOKEN_URL};
use crate::error::{GoogleError, Result};

/// Parsed Google Cloud Service Account JSON key file.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ServiceAccountKey {
    /// Service account email (`iss` claim).
    pub client_email: String,
    /// PEM-encoded RSA private key (PKCS#8 `PRIVATE KEY` or PKCS#1 `RSA PRIVATE KEY`).
    pub private_key: String,
    /// OAuth 2.0 token URI (defaults to [`GOOGLE_TOKEN_URL`]).
    #[serde(default = "default_token_uri")]
    pub token_uri: String,
    /// Optional key ID (`kid` JWT header).
    #[serde(default)]
    pub private_key_id: Option<String>,
    /// Optional GCP project ID.
    #[serde(default)]
    pub project_id: Option<String>,
    /// Optional credential type field (`service_account`).
    #[serde(rename = "type", default)]
    pub cred_type: Option<String>,
}

fn default_token_uri() -> String {
    GOOGLE_TOKEN_URL.to_string()
}

/// Loads and validates a Google Cloud Service Account JSON key file.
pub fn load_service_account_key(path: &Path) -> Result<ServiceAccountKey> {
    if !path.exists() {
        return Err(GoogleError::Config(format!(
            "service account key file not found: {}",
            path.display()
        )));
    }
    let raw = fs::read_to_string(path)?;
    let key: ServiceAccountKey = serde_json::from_str(&raw).map_err(|err| {
        GoogleError::Config(format!(
            "failed to parse service account JSON {}: {err}",
            path.display()
        ))
    })?;
    if let Some(ref kind) = key.cred_type {
        if kind != "service_account" {
            return Err(GoogleError::Config(format!(
                "expected 'service_account' key type, found '{kind}'"
            )));
        }
    }
    if key.client_email.trim().is_empty() || key.private_key.trim().is_empty() {
        return Err(GoogleError::Config(
            "service account key must contain non-empty client_email and private_key".to_string(),
        ));
    }
    Ok(key)
}

/// Builds a signed RS256 JWT assertion for Google's `jwt-bearer` OAuth 2.0 token exchange.
pub fn build_service_account_jwt(
    key: &ServiceAccountKey,
    scopes: &[&str],
    now_unix: i64,
) -> Result<String> {
    if scopes.is_empty() {
        return Err(GoogleError::InvalidInput(
            "service account JWT requires at least one OAuth scope".to_string(),
        ));
    }

    let (label, der) = decode_pem_block(&key.private_key)?;
    let key_pair = if label == "RSA PRIVATE KEY" {
        RsaKeyPair::from_der(&der)
    } else {
        RsaKeyPair::from_pkcs8(&der)
    }
    .map_err(|err| GoogleError::Config(format!("invalid RSA private key ({label}): {err}")))?;

    let mut header = serde_json::json!({
        "alg": "RS256",
        "typ": "JWT",
    });
    if let Some(ref kid) = key.private_key_id {
        if !kid.is_empty() {
            header["kid"] = serde_json::Value::String(kid.clone());
        }
    }

    let claims = serde_json::json!({
        "iss": key.client_email,
        "scope": scopes.join(" "),
        "aud": key.token_uri,
        "iat": now_unix,
        "exp": now_unix.saturating_add(3600),
    });

    let header_b64 = URL_SAFE_NO_PAD.encode(
        serde_json::to_vec(&header)
            .map_err(|e| GoogleError::Config(format!("failed to encode JWT header: {e}")))?,
    );
    let claims_b64 = URL_SAFE_NO_PAD.encode(
        serde_json::to_vec(&claims)
            .map_err(|e| GoogleError::Config(format!("failed to encode JWT claims: {e}")))?,
    );
    let signing_input = format!("{header_b64}.{claims_b64}");

    let rng = SystemRandom::new();
    let mut signature = vec![0u8; key_pair.public().modulus_len()];
    key_pair
        .sign(
            &RSA_PKCS1_SHA256,
            &rng,
            signing_input.as_bytes(),
            &mut signature,
        )
        .map_err(|_| GoogleError::Config("failed to sign RS256 service account JWT".to_string()))?;

    let sig_b64 = URL_SAFE_NO_PAD.encode(&signature);
    Ok(format!("{signing_input}.{sig_b64}"))
}

/// Exchanges a Service Account key for a short-lived Google OAuth access token via RS256 JWT.
pub async fn exchange_service_account_token(
    http: &reqwest::Client,
    token_url_override: Option<&str>,
    key: &ServiceAccountKey,
    scopes: &[&str],
) -> Result<TokenSet> {
    let now = OffsetDateTime::now_utc().unix_timestamp();
    let assertion = build_service_account_jwt(key, scopes, now)?;
    let target_url = token_url_override.unwrap_or(&key.token_uri);
    let form = [
        ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
        ("assertion", assertion.as_str()),
    ];
    let resp = http.post(target_url).form(&form).send().await?;
    let granted: Vec<String> = scopes.iter().map(|s| (*s).to_string()).collect();
    parse_token_response(resp, None, &granted).await
}

fn decode_pem_block(pem: &str) -> Result<(String, Vec<u8>)> {
    let mut label = None;
    let mut body = String::new();
    let mut in_block = false;

    for raw_line in pem.lines() {
        let line = raw_line.trim();
        if let Some(rest) = line.strip_prefix("-----BEGIN ") {
            if let Some(lbl) = rest.strip_suffix("-----") {
                label = Some(lbl.to_string());
                in_block = true;
                continue;
            }
        }
        if line.starts_with("-----END ") && line.ends_with("-----") {
            break;
        }
        if in_block && !line.is_empty() {
            body.push_str(line);
        }
    }

    let label = label
        .ok_or_else(|| GoogleError::Config("private_key is not a valid PEM block".to_string()))?;
    let der = BASE64_STANDARD
        .decode(body.as_bytes())
        .map_err(|err| GoogleError::Config(format!("invalid base64 in PEM private key: {err}")))?;
    Ok((label, der))
}
