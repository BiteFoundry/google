//! Low-level Google Docs API v1 & Drive API v3 client wrapping [`google_core::GoogleHttpClient`].

use std::collections::HashSet;

use google_core::{GoogleEndpoints, GoogleError, GoogleHttpClient, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use url::Url;

use crate::models::{doc_web_view_link, DocComment, DocReply, DocSummary};

/// Google Docs MIME type in Google Drive.
pub const GOOGLE_DOC_MIME: &str = "application/vnd.google-apps.document";

const DRIVE_FILES_FIELDS: &str =
    "files(id,name,mimeType,modifiedTime,parents,webViewLink,owners(displayName,emailAddress),starred)";
const DRIVE_COMMENT_FIELDS: &str =
    "id,content,resolved,quotedFileContent,author(displayName,emailAddress),createdTime,replies(id,content,author(displayName,emailAddress),createdTime)";
const DRIVE_COMMENTS_LIST_FIELDS: &str =
    "nextPageToken,comments(id,content,resolved,quotedFileContent,author(displayName,emailAddress),createdTime,replies(id,content,author(displayName,emailAddress),createdTime))";

/// Typed client for Google Docs v1 and minimal Drive v3 endpoints.
#[derive(Clone)]
pub struct GdocsApiClient {
    http: GoogleHttpClient,
}

impl GdocsApiClient {
    /// Creates a new [`GdocsApiClient`] backed by an authenticated [`GoogleHttpClient`].
    pub fn new(http: GoogleHttpClient) -> Self {
        Self { http }
    }

    /// Returns the underlying [`GoogleHttpClient`].
    pub fn http(&self) -> &GoogleHttpClient {
        &self.http
    }

    /// Returns the configured Google API endpoints.
    pub fn endpoints(&self) -> &GoogleEndpoints {
        self.http.endpoints()
    }

    /// Fetches a raw Google Docs document JSON payload with `includeTabsContent=true`.
    pub async fn fetch_raw_document(&self, doc_id: &str) -> Result<Value> {
        let base = self.http.endpoints().docs_base_url.trim_end_matches('/');
        let mut url = Url::parse(&format!("{base}/v1/documents/{doc_id}")).map_err(|err| {
            GoogleError::InvalidInput(format!("invalid docs URL for '{doc_id}': {err}"))
        })?;
        url.query_pairs_mut()
            .append_pair("includeTabsContent", "true");
        self.http.get_json(url.as_str()).await
    }

    /// Creates a new empty Google Doc with `title` (`POST /v1/documents`).
    pub async fn create_raw_document(&self, title: &str) -> Result<Value> {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return Err(GoogleError::InvalidInput(
                "document title must not be empty".to_string(),
            ));
        }
        let base = self.http.endpoints().docs_base_url.trim_end_matches('/');
        let url = format!("{base}/v1/documents");
        self.http
            .post_json(&url, &json!({ "title": trimmed }))
            .await
    }

    /// Executes `POST /v1/documents/{doc_id}:batchUpdate`.
    pub async fn batch_update(&self, doc_id: &str, body: &Value) -> Result<Value> {
        let base = self.http.endpoints().docs_base_url.trim_end_matches('/');
        let url = format!("{base}/v1/documents/{doc_id}:batchUpdate");
        self.http.post_json(&url, body).await
    }

    /// Moves/adds a Drive file into `parent_id` (`PATCH /drive/v3/files/{doc_id}?addParents=...`).
    pub async fn move_file_to_parent(&self, doc_id: &str, parent_id: &str) -> Result<Value> {
        let base = self.http.endpoints().drive_base_url.trim_end_matches('/');
        let mut url = Url::parse(&format!("{base}/drive/v3/files/{doc_id}")).map_err(|err| {
            GoogleError::InvalidInput(format!("invalid Drive move URL for '{doc_id}': {err}"))
        })?;
        #[derive(Deserialize)]
        struct FileParents {
            #[serde(default)]
            parents: Vec<String>,
        }

        url.query_pairs_mut()
            .append_pair("supportsAllDrives", "true")
            .append_pair("fields", "parents");
        let current: FileParents = self.http.get_json(url.as_str()).await?;
        url.set_query(None);
        if !current.parents.iter().any(|id| id == parent_id) {
            url.query_pairs_mut().append_pair("addParents", parent_id);
        }
        let remove: Vec<_> = current
            .parents
            .into_iter()
            .filter(|id| id != parent_id)
            .collect();
        if !remove.is_empty() {
            url.query_pairs_mut()
                .append_pair("removeParents", &remove.join(","));
        }
        url.query_pairs_mut()
            .append_pair("supportsAllDrives", "true")
            .append_pair("fields", "id,name,parents,webViewLink");
        self.http.patch_json(url.as_str(), &json!({})).await
    }

    /// Lists Google Docs from Drive (`GET /drive/v3/files`), optionally filtered by folder,
    /// `sharedWithMe`, or free-text query.
    pub async fn list_docs(
        &self,
        folder_id: Option<&str>,
        shared_with_me: bool,
        query: Option<&str>,
        limit: usize,
    ) -> Result<Vec<DocSummary>> {
        let page_size = limit.clamp(1, 100);
        let mut clauses = vec![
            format!("mimeType = '{GOOGLE_DOC_MIME}'"),
            "trashed = false".to_string(),
        ];
        if let Some(folder) = folder_id.map(str::trim).filter(|s| !s.is_empty()) {
            clauses.push(format!(
                "'{}' in parents",
                escape_drive_query_literal(folder)
            ));
        }
        if shared_with_me {
            clauses.push("sharedWithMe = true".to_string());
        }
        let query = query.map(str::trim).filter(|s| !s.is_empty());
        if let Some(q) = query {
            let escaped = escape_drive_query_literal(q);
            clauses.push(format!(
                "(name contains '{escaped}' or fullText contains '{escaped}')"
            ));
        }

        let base = self.http.endpoints().drive_base_url.trim_end_matches('/');
        let mut url = Url::parse(&format!("{base}/drive/v3/files"))
            .map_err(|err| GoogleError::InvalidInput(format!("invalid Drive files URL: {err}")))?;
        url.query_pairs_mut()
            .append_pair("supportsAllDrives", "true")
            .append_pair("includeItemsFromAllDrives", "true")
            .append_pair("q", &clauses.join(" and "))
            .append_pair("pageSize", &page_size.to_string())
            .append_pair("fields", DRIVE_FILES_FIELDS);
        // Drive answers 400 when `orderBy` accompanies a `fullText` search.
        if query.is_none() {
            url.query_pairs_mut()
                .append_pair("orderBy", "modifiedTime desc");
        }

        let resp: DriveFileListResponse = self.http.get_json(url.as_str()).await?;
        Ok(resp.files.into_iter().map(Into::into).collect())
    }

    /// Lists comments on a Google Doc (`GET /drive/v3/files/{doc_id}/comments`).
    pub async fn list_comments(
        &self,
        doc_id: &str,
        unresolved_only: bool,
    ) -> Result<Vec<DocComment>> {
        let base = self.http.endpoints().drive_base_url.trim_end_matches('/');
        let mut url =
            Url::parse(&format!("{base}/drive/v3/files/{doc_id}/comments")).map_err(|err| {
                GoogleError::InvalidInput(format!("invalid comments URL for '{doc_id}': {err}"))
            })?;
        url.query_pairs_mut()
            .append_pair("includeDeleted", "false")
            .append_pair("pageSize", "100")
            .append_pair("fields", DRIVE_COMMENTS_LIST_FIELDS);

        let mut comments = Vec::new();
        let mut seen_tokens = HashSet::new();
        let mut page = url.clone();
        loop {
            let resp: DriveCommentsListResponse = self.http.get_json(page.as_str()).await?;
            comments.extend(
                resp.comments
                    .into_iter()
                    .filter(|c| !unresolved_only || !c.resolved)
                    .map(DocComment::from),
            );
            let Some(token) = resp.next_page_token else {
                return Ok(comments);
            };
            page = url.clone();
            page.query_pairs_mut().append_pair("pageToken", &token);
            if !seen_tokens.insert(token) {
                return Err(GoogleError::ApiError {
                    status: 502,
                    code: Some("REPEATED_PAGE_TOKEN".into()),
                    message: "Drive comments returned a repeated nextPageToken".into(),
                });
            }
        }
    }

    /// Adds a comment to a Google Doc (`POST /drive/v3/files/{doc_id}/comments`).
    pub async fn add_comment(
        &self,
        doc_id: &str,
        body: &str,
        quote: Option<&str>,
    ) -> Result<DocComment> {
        let trimmed = body.trim();
        if trimmed.is_empty() {
            return Err(GoogleError::InvalidInput(
                "comment body must not be empty".to_string(),
            ));
        }

        let base = self.http.endpoints().drive_base_url.trim_end_matches('/');
        let mut url =
            Url::parse(&format!("{base}/drive/v3/files/{doc_id}/comments")).map_err(|err| {
                GoogleError::InvalidInput(format!("invalid comments URL for '{doc_id}': {err}"))
            })?;
        url.query_pairs_mut()
            .append_pair("fields", DRIVE_COMMENT_FIELDS);

        let mut payload = json!({ "content": trimmed });
        if let Some(q) = quote.map(str::trim).filter(|s| !s.is_empty()) {
            payload["quotedFileContent"] = json!({ "value": q });
        }

        let created: DriveCommentWire =
            self.http
                .post_json(url.as_str(), &payload)
                .await
                .map_err(|mut err| {
                    let message = match &mut err {
                        GoogleError::InsufficientScope { hint, .. } => hint,
                        GoogleError::NotFound { message, .. }
                        | GoogleError::ApiError {
                            status: 403,
                            message,
                            ..
                        } => message,
                        _ => return err,
                    };
                    message.push_str(concat!(
                        ". Check the document ID and your comment permission. With drive.file, ",
                        "gdocs can comment on files created or opened through the app. For other ",
                        "documents, run gdocs login --full-drive --oauth-file auto."
                    ));
                    err
                })?;
        Ok(created.into())
    }
}

/// Escapes single quotes and backslashes for Google Drive `q` filter string literals.
fn escape_drive_query_literal(raw: &str) -> String {
    raw.replace('\\', "\\\\").replace('\'', "\\'")
}

#[derive(Debug, Deserialize)]
struct DriveFileListResponse {
    #[serde(default)]
    files: Vec<DriveFileWire>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DriveFileWire {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    mime_type: String,
    #[serde(default)]
    modified_time: Option<String>,
    #[serde(default)]
    parents: Vec<String>,
    #[serde(default)]
    web_view_link: Option<String>,
    #[serde(default)]
    owners: Vec<DriveAuthorWire>,
    #[serde(default)]
    starred: bool,
}

impl From<DriveFileWire> for DocSummary {
    fn from(wire: DriveFileWire) -> Self {
        let web_view_link = wire
            .web_view_link
            .filter(|u| !u.trim().is_empty())
            .unwrap_or_else(|| doc_web_view_link(&wire.id, None));
        let owners = wire
            .owners
            .into_iter()
            .filter_map(|o| o.display_name.or(o.email_address))
            .collect();
        let mime_type = if wire.mime_type.is_empty() {
            GOOGLE_DOC_MIME.to_string()
        } else {
            wire.mime_type
        };
        Self {
            doc_id: wire.id,
            title: wire.name,
            mime_type,
            modified_time: wire.modified_time,
            parent_id: wire.parents.into_iter().next(),
            web_view_link,
            owners,
            starred: wire.starred,
        }
    }
}

#[derive(Debug, Deserialize)]
struct DriveCommentsListResponse {
    #[serde(default, rename = "nextPageToken")]
    next_page_token: Option<String>,
    #[serde(default)]
    comments: Vec<DriveCommentWire>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DriveCommentWire {
    id: String,
    #[serde(default)]
    content: String,
    #[serde(default)]
    resolved: bool,
    #[serde(default)]
    quoted_file_content: Option<QuotedFileContentWire>,
    #[serde(default)]
    author: Option<DriveAuthorWire>,
    #[serde(default)]
    created_time: Option<String>,
    #[serde(default)]
    replies: Vec<DriveReplyWire>,
}

#[derive(Debug, Deserialize)]
struct QuotedFileContentWire {
    #[serde(default)]
    value: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DriveAuthorWire {
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    email_address: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DriveReplyWire {
    id: String,
    #[serde(default)]
    content: String,
    #[serde(default)]
    author: Option<DriveAuthorWire>,
    #[serde(default)]
    created_time: Option<String>,
}

impl From<DriveCommentWire> for DocComment {
    fn from(wire: DriveCommentWire) -> Self {
        let author = wire
            .author
            .and_then(|a| a.display_name.or(a.email_address))
            .unwrap_or_else(|| "Unknown".to_string());
        let quote = wire
            .quoted_file_content
            .map(|q| q.value)
            .filter(|v| !v.trim().is_empty());
        let replies = wire
            .replies
            .into_iter()
            .map(|r| DocReply {
                id: r.id,
                author: r
                    .author
                    .and_then(|a| a.display_name.or(a.email_address))
                    .unwrap_or_else(|| "Unknown".to_string()),
                content: r.content,
                created_time: r.created_time,
            })
            .collect();
        Self {
            id: wire.id,
            author,
            content: wire.content,
            quote,
            resolved: wire.resolved,
            created_time: wire.created_time,
            replies,
        }
    }
}
