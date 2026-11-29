//! Universal Google Workspace URL, ID, `gid`, and `tab` resolver.

use std::fmt;

use serde::{Deserialize, Serialize};
use url::Url;

use crate::error::{GoogleError, Result};

/// Minimum length of a raw Google file/document identifier.
const MIN_GOOGLE_ID_LEN: usize = 10;
/// Maximum length of a raw Google file/document identifier.
const MAX_GOOGLE_ID_LEN: usize = 128;

/// Kind of Google Workspace resource identified by a URL or raw ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoogleResourceKind {
    /// Google Docs document (`docs.google.com/document/...`).
    Document,
    /// Google Sheets spreadsheet (`docs.google.com/spreadsheets/...`).
    Spreadsheet,
    /// Google Drive folder (`drive.google.com/drive/folders/...`).
    Folder,
    /// Generic Google Drive file (`drive.google.com/file/d/...`).
    File,
    /// Ambiguous ID (raw ID or `/open?id=...`).
    Unknown,
}

impl GoogleResourceKind {
    /// Returns a human-readable display name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Document => "document",
            Self::Spreadsheet => "spreadsheet",
            Self::Folder => "folder",
            Self::File => "file",
            Self::Unknown => "unknown",
        }
    }

    /// Returns a helpful hint directing the user to the matching BiteFoundry CLI.
    pub fn wrong_kind_hint(self) -> &'static str {
        match self {
            Self::Document => "Use gdocs for Google Docs URLs",
            Self::Spreadsheet => "Use gsheets for Google Sheets URLs",
            Self::Folder => "Use gdrive for Google Drive folder URLs",
            Self::File => "Use gdrive for generic Google Drive file URLs",
            Self::Unknown => "Pass a valid Google Docs, Sheets, or Drive URL or resource ID",
        }
    }
}

impl fmt::Display for GoogleResourceKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Parsed Google Workspace resource identifier with optional `gid` (Sheets) and `tab` (Docs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoogleResource {
    /// Detected resource kind (`Unknown` for raw IDs and `/open?id=...`).
    pub kind: GoogleResourceKind,
    /// Canonical Google Drive / Docs / Sheets file identifier.
    pub id: String,
    /// Optional numeric Google Sheets tab identifier (`#gid=...` or `?gid=...`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gid: Option<u64>,
    /// Optional Google Docs tab identifier (`?tab=t.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
}

impl GoogleResource {
    /// Validates that this resource matches `expected`, permitting [`GoogleResourceKind::Unknown`]
    /// (raw IDs and `/open?id=` links) while rejecting mismatched concrete URL kinds with an
    /// actionable [`GoogleError::WrongResourceKind`].
    pub fn expect_kind(&self, expected: GoogleResourceKind) -> Result<&Self> {
        if self.kind == expected || self.kind == GoogleResourceKind::Unknown {
            return Ok(self);
        }
        Err(GoogleError::WrongResourceKind {
            expected: expected.to_string(),
            actual: self.kind.to_string(),
            hint: self.kind.wrong_kind_hint().to_string(),
        })
    }
}

/// Validates a Google Workspace file/document ID (`[A-Za-z0-9_-]{10,128}`).
pub fn is_valid_google_id(candidate: &str) -> bool {
    (MIN_GOOGLE_ID_LEN..=MAX_GOOGLE_ID_LEN).contains(&candidate.len())
        && candidate
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Parses any supported Google Workspace URL or raw ID into a [`GoogleResource`].
///
/// Supported inputs:
/// - `https://docs.google.com/document/d/<ID>/edit?tab=t.0#heading=h.abc`
/// - `https://docs.google.com/document/u/1/d/<ID>/view`
/// - `https://docs.google.com/spreadsheets/d/<ID>/edit#gid=123456`
/// - `https://drive.google.com/drive/folders/<ID>` / `/drive/u/0/folders/<ID>`
/// - `https://drive.google.com/file/d/<ID>/view`
/// - `https://drive.google.com/open?id=<ID>` / `https://docs.google.com/open?id=<ID>`
/// - raw ID (`[A-Za-z0-9_-]{10,128}`)
pub fn parse_google_resource(input: &str) -> Result<GoogleResource> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(GoogleError::InvalidInput(
            "Google resource URL or ID must not be empty".to_string(),
        ));
    }

    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return parse_google_url(trimmed);
    }

    if is_valid_google_id(trimmed) {
        return Ok(GoogleResource {
            kind: GoogleResourceKind::Unknown,
            id: trimmed.to_string(),
            gid: None,
            tab: None,
        });
    }

    Err(GoogleError::InvalidInput(format!(
        "'{trimmed}' is neither a recognized Google Docs/Sheets/Drive URL nor a valid Google ID"
    )))
}

fn parse_google_url(raw: &str) -> Result<GoogleResource> {
    let url = Url::parse(raw).map_err(|err| {
        GoogleError::InvalidInput(format!("failed to parse Google URL '{raw}': {err}"))
    })?;

    let host = url
        .host_str()
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| GoogleError::InvalidInput(format!("URL '{raw}' has no host")))?;

    if host != "docs.google.com" && host != "drive.google.com" {
        return Err(GoogleError::InvalidInput(format!(
            "unsupported host '{host}'; expected docs.google.com or drive.google.com"
        )));
    }

    let segments: Vec<&str> = url
        .path_segments()
        .map(|iter| iter.filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();

    let tab = extract_query_param(&url, "tab").filter(|v| !v.is_empty());
    let gid = extract_gid(&url)?;

    // /open?id=<ID> (both drive.google.com and docs.google.com)
    if segments.as_slice() == ["open"] {
        let id = extract_query_param(&url, "id").ok_or_else(|| {
            GoogleError::InvalidInput(format!("missing 'id' query parameter in '{raw}'"))
        })?;
        return build_resource(GoogleResourceKind::Unknown, &id, gid, tab);
    }

    if host == "docs.google.com" {
        if let Some(id) = extract_d_segment(&segments, "document") {
            return build_resource(GoogleResourceKind::Document, id, gid, tab);
        }
        if let Some(id) = extract_d_segment(&segments, "spreadsheets") {
            return build_resource(GoogleResourceKind::Spreadsheet, id, gid, tab);
        }
    }

    if host == "drive.google.com" {
        if let Some(id) = extract_d_segment(&segments, "file") {
            return build_resource(GoogleResourceKind::File, id, gid, tab);
        }
        if let Some(id) = extract_folder_segment(&segments) {
            return build_resource(GoogleResourceKind::Folder, id, gid, tab);
        }
    }

    Err(GoogleError::InvalidInput(format!(
        "unrecognized Google Workspace URL format: '{raw}'"
    )))
}

fn build_resource(
    kind: GoogleResourceKind,
    id: &str,
    gid: Option<u64>,
    tab: Option<String>,
) -> Result<GoogleResource> {
    if !is_valid_google_id(id) {
        return Err(GoogleError::InvalidInput(format!(
            "extracted Google resource ID '{id}' is invalid"
        )));
    }
    Ok(GoogleResource {
        kind,
        id: id.to_string(),
        gid,
        tab,
    })
}

/// Extracts `<ID>` from paths like:
/// - `["document", "d", "<ID>", ...]`
/// - `["document", "u", "1", "d", "<ID>", ...]`
/// - `["a", "example.com", "document", "d", "<ID>", ...]`
fn extract_d_segment<'a>(segments: &[&'a str], prefix: &str) -> Option<&'a str> {
    let idx = segments.iter().position(|&s| s == prefix)?;
    let rest = &segments[idx + 1..];
    match rest {
        ["d", id, ..] => Some(*id),
        ["u", _user_idx, "d", id, ..] => Some(*id),
        _ => None,
    }
}

/// Extracts `<ID>` from Drive folder paths like:
/// - `["drive", "folders", "<ID>", ...]`
/// - `["drive", "u", "0", "folders", "<ID>", ...]`
/// - `["drive", "my-drive", ...]` (not a folder ID)
fn extract_folder_segment<'a>(segments: &[&'a str]) -> Option<&'a str> {
    let idx = segments.iter().position(|&s| s == "drive")?;
    let rest = &segments[idx + 1..];
    match rest {
        ["folders", id, ..] => Some(*id),
        ["u", _user_idx, "folders", id, ..] => Some(*id),
        _ => None,
    }
}

fn extract_query_param(url: &Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

fn extract_gid(url: &Url) -> Result<Option<u64>> {
    if let Some(raw_gid) = extract_query_param(url, "gid") {
        let parsed = raw_gid.parse::<u64>().map_err(|_| {
            GoogleError::InvalidInput(format!("invalid numeric gid '{raw_gid}' in query string"))
        })?;
        return Ok(Some(parsed));
    }

    if let Some(fragment) = url.fragment() {
        for part in fragment.split('&') {
            if let Some(raw_gid) = part.strip_prefix("gid=") {
                let parsed = raw_gid.parse::<u64>().map_err(|_| {
                    GoogleError::InvalidInput(format!(
                        "invalid numeric gid '{raw_gid}' in URL fragment"
                    ))
                })?;
                return Ok(Some(parsed));
            }
        }
    }

    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_ID: &str = "1BxiMVs0XRA5nFMdKvBdBZjgmUUqptlbs74OgvE2upms";

    #[test]
    fn parses_docs_url_with_tab_and_heading_fragment() {
        let url =
            format!("https://docs.google.com/document/d/{SAMPLE_ID}/edit?tab=t.0#heading=h.abc123");
        let res = parse_google_resource(&url).unwrap();
        assert_eq!(res.kind, GoogleResourceKind::Document);
        assert_eq!(res.id, SAMPLE_ID);
        assert_eq!(res.tab.as_deref(), Some("t.0"));
        assert_eq!(res.gid, None);
    }

    #[test]
    fn parses_docs_multi_account_u_path() {
        let url = format!("https://docs.google.com/document/u/1/d/{SAMPLE_ID}/view");
        let res = parse_google_resource(&url).unwrap();
        assert_eq!(res.kind, GoogleResourceKind::Document);
        assert_eq!(res.id, SAMPLE_ID);
        assert_eq!(res.tab, None);
    }

    #[test]
    fn parses_sheets_url_with_fragment_gid() {
        let url = format!("https://docs.google.com/spreadsheets/d/{SAMPLE_ID}/edit#gid=123456");
        let res = parse_google_resource(&url).unwrap();
        assert_eq!(res.kind, GoogleResourceKind::Spreadsheet);
        assert_eq!(res.id, SAMPLE_ID);
        assert_eq!(res.gid, Some(123456));
    }

    #[test]
    fn parses_sheets_url_with_query_gid_and_u_path() {
        let url = format!("https://docs.google.com/spreadsheets/u/2/d/{SAMPLE_ID}/edit?gid=42");
        let res = parse_google_resource(&url).unwrap();
        assert_eq!(res.kind, GoogleResourceKind::Spreadsheet);
        assert_eq!(res.id, SAMPLE_ID);
        assert_eq!(res.gid, Some(42));
    }

    #[test]
    fn parses_drive_folder_urls() {
        let folder_id = "0BwwA4oUTeiV1TGRPeTVjaWRDY1E";
        let plain = format!("https://drive.google.com/drive/folders/{folder_id}");
        let multi = format!("https://drive.google.com/drive/u/0/folders/{folder_id}?usp=sharing");
        for url in [plain, multi] {
            let res = parse_google_resource(&url).unwrap();
            assert_eq!(res.kind, GoogleResourceKind::Folder);
            assert_eq!(res.id, folder_id);
        }
    }

    #[test]
    fn parses_drive_file_url() {
        let url = format!("https://drive.google.com/file/d/{SAMPLE_ID}/view?usp=drive_link");
        let res = parse_google_resource(&url).unwrap();
        assert_eq!(res.kind, GoogleResourceKind::File);
        assert_eq!(res.id, SAMPLE_ID);
    }

    #[test]
    fn parses_drive_open_query_id() {
        let url = format!("https://drive.google.com/open?id={SAMPLE_ID}");
        let res = parse_google_resource(&url).unwrap();
        assert_eq!(res.kind, GoogleResourceKind::Unknown);
        assert_eq!(res.id, SAMPLE_ID);
        assert!(res.expect_kind(GoogleResourceKind::Document).is_ok());
    }

    #[test]
    fn parses_raw_id_and_accepts_any_expected_kind() {
        let res = parse_google_resource(SAMPLE_ID).unwrap();
        assert_eq!(res.kind, GoogleResourceKind::Unknown);
        assert_eq!(res.id, SAMPLE_ID);
        assert!(res.expect_kind(GoogleResourceKind::Document).is_ok());
        assert!(res.expect_kind(GoogleResourceKind::Spreadsheet).is_ok());
    }

    #[test]
    fn expect_kind_rejects_wrong_product_with_hint() {
        let url = format!("https://docs.google.com/spreadsheets/d/{SAMPLE_ID}/edit#gid=0");
        let res = parse_google_resource(&url).unwrap();
        let err = res.expect_kind(GoogleResourceKind::Document).unwrap_err();
        match err {
            GoogleError::WrongResourceKind {
                expected,
                actual,
                hint,
            } => {
                assert_eq!(expected, "document");
                assert_eq!(actual, "spreadsheet");
                assert_eq!(hint, "Use gsheets for Google Sheets URLs");
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn rejects_invalid_inputs_and_non_google_hosts() {
        for bad in [
            "",
            "   ",
            "short",
            "https://evil.example/document/d/1BxiMVs0XRA5nFMdKvBdBZjgmUUqptlbs74OgvE2upms/edit",
            "https://docs.google.com/document/d/bad/edit",
            "https://docs.google.com/spreadsheets/d/1BxiMVs0XRA5nFMdKvBdBZjgmUUqptlbs74OgvE2upms/edit#gid=notanumber",
            "https://drive.google.com/open",
            "not a valid id!",
        ] {
            assert!(
                parse_google_resource(bad).is_err(),
                "expected error for {bad:?}"
            );
        }
    }
}
