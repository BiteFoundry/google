//! High-level [`GdocsService`] coordinating [`GdocsApiClient`], offline [`DemoWorkspace`],
//! and local SQLite cache ([`google_core::GoogleStorage`]) with FTS5 + Korean/CJK `LIKE` search.

use std::sync::Mutex;

use google_core::{
    parse_google_resource, CachedDocSnapshot, CachedDriveFile, GoogleError, GoogleResourceKind,
    GoogleStorage, Result,
};
use serde_json::Value;
use time::OffsetDateTime;

use crate::api::{GdocsApiClient, GOOGLE_DOC_MIME};
use crate::demo::DemoWorkspace;
use crate::edit::{
    apply_edit_plan, plan_append_markdown, plan_create_doc, plan_replace_section, plan_replace_text,
};
use crate::models::{
    doc_web_view_link, CreateDocResult, DocComment, DocDetail, DocSearchHit, DocSection,
    DocSummary, EditResult, GdocsStatus,
};
use crate::parser::{parse_raw_document, parse_raw_tab, ParseOptions};

/// Account metadata attached to a live [`GdocsService`].
#[derive(Debug, Clone)]
pub struct AccountMeta {
    /// Active profile name.
    pub account: String,
    /// Auth mode string (`oauth`, `adc`, `service_account`).
    pub auth_mode: String,
    /// Optional email address.
    pub email: Option<String>,
    /// Granted OAuth scopes.
    pub granted_scopes: Vec<String>,
}

enum ServiceBackend {
    Live {
        api: Box<GdocsApiClient>,
        meta: AccountMeta,
    },
    Demo {
        workspace: DemoWorkspace,
    },
}

/// Unified service layer shared across `gdocs-cli`, the `:8794` HTTP server, and the 10 MCP tools.
pub struct GdocsService {
    backend: ServiceBackend,
    storage: Mutex<GoogleStorage>,
    readonly: bool,
}

impl GdocsService {
    /// Creates a live [`GdocsService`] backed by [`GdocsApiClient`] and [`GoogleStorage`].
    pub fn new_live(
        api: GdocsApiClient,
        storage: GoogleStorage,
        meta: AccountMeta,
        readonly: bool,
    ) -> Self {
        Self {
            backend: ServiceBackend::Live {
                api: Box::new(api),
                meta,
            },
            storage: Mutex::new(storage),
            readonly,
        }
    }

    /// Creates an offline [`GdocsService`] backed by [`DemoWorkspace`] and an in-memory SQLite FTS5 cache.
    pub fn new_demo(readonly: bool) -> Result<Self> {
        let workspace = DemoWorkspace::default_workspace();
        let mut storage = GoogleStorage::open_in_memory()?;
        workspace.seed_storage(&mut storage)?;
        Ok(Self {
            backend: ServiceBackend::Demo { workspace },
            storage: Mutex::new(storage),
            readonly,
        })
    }

    /// Returns `true` when write operations are disabled for this service instance.
    pub fn is_readonly(&self) -> bool {
        self.readonly
    }

    /// Returns `true` when operating in offline `--demo` mode.
    pub fn is_demo(&self) -> bool {
        matches!(self.backend, ServiceBackend::Demo { .. })
    }

    /// Resolves a Google Docs URL or raw ID into `(doc_id, optional_tab_from_url)`.
    pub fn resolve_target(&self, input: &str) -> Result<(String, Option<String>)> {
        let trimmed = input.trim();
        if self.is_demo() {
            if let ServiceBackend::Demo { workspace } = &self.backend {
                if workspace.get_raw_doc(trimmed).is_ok() {
                    return Ok((trimmed.to_string(), None));
                }
            }
        }
        let parsed = parse_google_resource(trimmed)?;
        parsed.expect_kind(GoogleResourceKind::Document)?;
        Ok((parsed.id, parsed.tab))
    }

    /// Reads and parses a Google Doc (caching its snapshot & FTS index locally on success).
    pub async fn get_doc(&self, target: &str, opts: &ParseOptions) -> Result<DocDetail> {
        let (doc_id, url_tab) = self.resolve_target(target)?;
        let mut effective_opts = opts.clone();
        if effective_opts.tab.is_none() {
            effective_opts.tab = url_tab;
        }

        let raw = self.fetch_raw_document(&doc_id).await?;
        let full_parsed = parse_raw_tab(&raw, effective_opts.tab.as_deref())?;
        let detail = parse_raw_document(&raw, &effective_opts)?;

        self.cache_parsed_tab(&full_parsed)?;
        Ok(detail)
    }

    /// Lists heading sections with exact UTF-16 spans for a document tab.
    pub async fn list_sections(&self, target: &str, tab: Option<&str>) -> Result<Vec<DocSection>> {
        let (doc_id, url_tab) = self.resolve_target(target)?;
        let selected_tab = tab.or(url_tab.as_deref());
        let raw = self.fetch_raw_document(&doc_id).await?;
        let parsed = parse_raw_tab(&raw, selected_tab)?;
        self.cache_parsed_tab(&parsed)?;
        Ok(parsed.sections)
    }

    /// Lists Google Docs from Drive (or demo workspace) and caches file metadata locally.
    pub async fn list_docs(
        &self,
        folder_id: Option<&str>,
        shared_with_me: bool,
        query: Option<&str>,
        limit: usize,
    ) -> Result<Vec<DocSummary>> {
        let docs = match &self.backend {
            ServiceBackend::Live { api, .. } => {
                api.list_docs(folder_id, shared_with_me, query, limit)
                    .await?
            }
            ServiceBackend::Demo { workspace } => workspace.list_docs(query, limit),
        };
        self.cache_doc_summaries(&docs)?;
        Ok(docs)
    }

    /// Searches documents locally via SQLite FTS5 + Korean/CJK `LIKE` fallback, or remotely via
    /// Google Drive when `remote == true`.
    pub async fn search_docs(
        &self,
        query: &str,
        remote: bool,
        limit: usize,
    ) -> Result<Vec<DocSearchHit>> {
        let trimmed = query.trim();
        if trimmed.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }

        if remote {
            let docs = self.list_docs(None, false, Some(trimmed), limit).await?;
            return Ok(docs
                .into_iter()
                .map(|d| DocSearchHit {
                    doc_id: d.doc_id,
                    tab_id: None,
                    title: d.title,
                    snippet: d
                        .modified_time
                        .map_or_else(String::new, |m| format!("Modified: {m}")),
                    source: if self.is_demo() {
                        "demo".to_string()
                    } else {
                        "remote_drive".to_string()
                    },
                    web_view_link: d.web_view_link,
                })
                .collect());
        }

        let guard = self.lock_storage()?;
        let hits = guard.search_fts(trimmed, Some("document"), limit)?;
        Ok(hits
            .into_iter()
            .map(|h| {
                let (doc_id, tab_id) = split_resource_id(&h.resource_id);
                let web_view_link = doc_web_view_link(&doc_id, tab_id.as_deref());
                DocSearchHit {
                    doc_id,
                    tab_id,
                    title: h.title,
                    snippet: h.snippet,
                    source: if h.used_fallback_like {
                        "local_like".to_string()
                    } else {
                        "local_fts".to_string()
                    },
                    web_view_link,
                }
            })
            .collect())
    }

    /// Lists comments on a Google Doc.
    pub async fn list_comments(
        &self,
        target: &str,
        unresolved_only: bool,
    ) -> Result<Vec<DocComment>> {
        let (doc_id, _) = self.resolve_target(target)?;
        match &self.backend {
            ServiceBackend::Live { api, .. } => api.list_comments(&doc_id, unresolved_only).await,
            ServiceBackend::Demo { workspace } => workspace.list_comments(&doc_id, unresolved_only),
        }
    }

    /// Adds a comment to a Google Doc (blocked in `--read-only` or `--demo` mode).
    pub async fn add_comment(
        &self,
        target: &str,
        body: &str,
        quote: Option<&str>,
    ) -> Result<DocComment> {
        self.ensure_writable("add_comment")?;
        let (doc_id, _) = self.resolve_target(target)?;
        match &self.backend {
            ServiceBackend::Live { api, .. } => api.add_comment(&doc_id, body, quote).await,
            ServiceBackend::Demo { .. } => Err(GoogleError::InvalidInput(
                "cannot add remote comments in offline --demo mode".to_string(),
            )),
        }
    }

    /// Creates a new Google Doc, optionally appending initial Markdown and moving into `parent_id`.
    pub async fn create_doc(
        &self,
        title: &str,
        parent_id: Option<&str>,
        markdown: Option<&str>,
    ) -> Result<CreateDocResult> {
        self.ensure_writable("create_doc")?;
        let plan = plan_create_doc(title, parent_id, markdown)?;
        let api = self.require_live_api("create_doc")?;

        let created = api.create_raw_document(&plan.title).await?;
        let doc_id = created
            .get("documentId")
            .and_then(Value::as_str)
            .ok_or_else(|| GoogleError::ApiError {
                status: 200,
                code: Some("MISSING_DOCUMENT_ID".to_string()),
                message: "Google Docs create response missing documentId".to_string(),
            })?
            .to_string();
        let mut revision_id = created
            .get("revisionId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        let mut applied_markdown = false;
        if let Some(md) = plan.markdown.as_deref() {
            let parsed = parse_raw_tab(&created, None)?;
            let append_plan = plan_append_markdown(&parsed, md, None)?;
            let edit_res = apply_edit_plan(api, &append_plan).await?;
            if let Some(new_rev) = edit_res.new_revision_id {
                revision_id = new_rev;
            }
            applied_markdown = true;
        }

        if let Some(parent) = plan.parent_id.as_deref() {
            let _ = api.move_file_to_parent(&doc_id, parent).await?;
        }

        let web_view_link = doc_web_view_link(&doc_id, None);
        self.cache_doc_summaries(&[DocSummary {
            doc_id: doc_id.clone(),
            title: plan.title.clone(),
            mime_type: GOOGLE_DOC_MIME.to_string(),
            modified_time: None,
            parent_id: plan.parent_id.clone(),
            web_view_link: web_view_link.clone(),
            owners: Vec::new(),
            starred: false,
        }])?;

        Ok(CreateDocResult {
            doc_id,
            title: plan.title,
            revision_id,
            web_view_link,
            parent_id: plan.parent_id,
            applied_markdown,
        })
    }

    /// Appends Markdown to a Google Doc (or previews via `dry_run = true`).
    pub async fn append_doc_markdown(
        &self,
        target: &str,
        tab: Option<&str>,
        markdown: &str,
        prev_revision_id: Option<&str>,
        dry_run: bool,
    ) -> Result<EditResult> {
        if !dry_run {
            self.ensure_writable("append_doc_markdown")?;
        }
        let (doc_id, url_tab) = self.resolve_target(target)?;
        let selected_tab = tab.or(url_tab.as_deref());
        let raw = self.fetch_raw_document(&doc_id).await?;
        let parsed = parse_raw_tab(&raw, selected_tab)?;
        let plan = plan_append_markdown(&parsed, markdown, prev_revision_id)?;

        if dry_run {
            return Ok(plan.into_dry_run_result());
        }
        let api = self.require_live_api("append_doc_markdown")?;
        apply_edit_plan(api, &plan).await
    }

    /// Replaces a uniquely matched heading section in a Google Doc (or previews via `dry_run = true`).
    pub async fn replace_doc_section(
        &self,
        target: &str,
        tab: Option<&str>,
        heading: &str,
        new_markdown: &str,
        prev_revision_id: Option<&str>,
        dry_run: bool,
    ) -> Result<EditResult> {
        if !dry_run {
            self.ensure_writable("replace_doc_section")?;
        }
        let (doc_id, url_tab) = self.resolve_target(target)?;
        let selected_tab = tab.or(url_tab.as_deref());
        let raw = self.fetch_raw_document(&doc_id).await?;
        let parsed = parse_raw_tab(&raw, selected_tab)?;
        let plan = plan_replace_section(&parsed, heading, new_markdown, prev_revision_id)?;

        if dry_run {
            return Ok(plan.into_dry_run_result());
        }
        let api = self.require_live_api("replace_doc_section")?;
        apply_edit_plan(api, &plan).await
    }

    /// Replaces a unique plain-text occurrence in a Google Doc (or previews via `dry_run = true`).
    pub async fn replace_doc_text(
        &self,
        target: &str,
        tab: Option<&str>,
        find: &str,
        replace: &str,
        prev_revision_id: Option<&str>,
        dry_run: bool,
    ) -> Result<EditResult> {
        if !dry_run {
            self.ensure_writable("replace_doc_text")?;
        }
        let (doc_id, url_tab) = self.resolve_target(target)?;
        let selected_tab = tab.or(url_tab.as_deref());
        let raw = self.fetch_raw_document(&doc_id).await?;
        let parsed = parse_raw_tab(&raw, selected_tab)?;
        let plan = plan_replace_text(&parsed, find, replace, prev_revision_id)?;

        if dry_run {
            return Ok(plan.into_dry_run_result());
        }
        let api = self.require_live_api("replace_doc_text")?;
        apply_edit_plan(api, &plan).await
    }

    /// Returns a status snapshot of account state and local SQLite cache counts.
    pub fn status(&self) -> Result<GdocsStatus> {
        let guard = self.lock_storage()?;
        let cached_docs_count = guard.list_doc_snapshots(10_000)?.len();
        let cached_files_count = guard.list_drive_files(None, false, 10_000)?.len();

        match &self.backend {
            ServiceBackend::Live { meta, .. } => Ok(GdocsStatus {
                account: meta.account.clone(),
                auth_mode: meta.auth_mode.clone(),
                authenticated: true,
                readonly: self.readonly,
                email: meta.email.clone(),
                granted_scopes: meta.granted_scopes.clone(),
                cached_docs_count,
                cached_files_count,
                demo_mode: false,
                version: env!("CARGO_PKG_VERSION").to_string(),
            }),
            ServiceBackend::Demo { .. } => Ok(GdocsStatus {
                account: "demo".to_string(),
                auth_mode: "demo".to_string(),
                authenticated: false,
                readonly: true,
                email: Some("demo@bitefoundry.local".to_string()),
                granted_scopes: Vec::new(),
                cached_docs_count,
                cached_files_count,
                demo_mode: true,
                version: env!("CARGO_PKG_VERSION").to_string(),
            }),
        }
    }

    async fn fetch_raw_document(&self, doc_id: &str) -> Result<Value> {
        match &self.backend {
            ServiceBackend::Live { api, .. } => api.fetch_raw_document(doc_id).await,
            ServiceBackend::Demo { workspace } => Ok(workspace.get_raw_doc(doc_id)?.clone()),
        }
    }

    fn ensure_writable(&self, op: &str) -> Result<()> {
        if self.readonly {
            return Err(GoogleError::InsufficientScope {
                missing: vec!["https://www.googleapis.com/auth/documents".to_string()],
                hint: format!("operation '{op}' is blocked because --read-only mode is active"),
            });
        }
        Ok(())
    }

    fn require_live_api(&self, op: &str) -> Result<&GdocsApiClient> {
        match &self.backend {
            ServiceBackend::Live { api, .. } => Ok(api),
            ServiceBackend::Demo { .. } => Err(GoogleError::InvalidInput(format!(
                "operation '{op}' cannot mutate remote Google Docs in offline --demo mode (pass dry_run=true to preview)"
            ))),
        }
    }

    fn cache_parsed_tab(&self, parsed: &crate::parser::ParsedTab) -> Result<()> {
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let sections_json =
            serde_json::to_string(&parsed.sections).unwrap_or_else(|_| "[]".to_string());
        let char_count = i64::try_from(parsed.markdown.chars().count()).unwrap_or(0);

        let mut guard = self.lock_storage()?;
        guard.upsert_doc_snapshot(&CachedDocSnapshot {
            doc_id: parsed.doc_id.clone(),
            tab_id: parsed.summary.tab_id.clone(),
            title: parsed.title.clone(),
            revision_id: parsed.revision_id.clone(),
            markdown: parsed.markdown.clone(),
            sections_json,
            comments_json: "[]".to_string(),
            char_count,
            synced_at: now,
        })?;
        guard.upsert_drive_file(&CachedDriveFile {
            file_id: parsed.doc_id.clone(),
            name: parsed.title.clone(),
            mime_type: GOOGLE_DOC_MIME.to_string(),
            parent_id: None,
            modified_time: None,
            web_view_link: Some(doc_web_view_link(&parsed.doc_id, None)),
            owners_json: "[]".to_string(),
            starred: false,
            trashed: false,
            updated_at: now,
        })?;
        Ok(())
    }

    fn cache_doc_summaries(&self, docs: &[DocSummary]) -> Result<()> {
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let mut guard = self.lock_storage()?;
        for doc in docs {
            let owners_json =
                serde_json::to_string(&doc.owners).unwrap_or_else(|_| "[]".to_string());
            guard.upsert_drive_file(&CachedDriveFile {
                file_id: doc.doc_id.clone(),
                name: doc.title.clone(),
                mime_type: doc.mime_type.clone(),
                parent_id: doc.parent_id.clone(),
                modified_time: doc.modified_time.clone(),
                web_view_link: Some(doc.web_view_link.clone()),
                owners_json,
                starred: doc.starred,
                trashed: false,
                updated_at: now,
            })?;
            // Ensure title is searchable via FTS even before full doc content is downloaded.
            if guard.get_doc_snapshot(&doc.doc_id, "")?.is_none() {
                guard.upsert_fts_entry(&doc.doc_id, "document", &doc.title, "")?;
            }
        }
        Ok(())
    }

    fn lock_storage(&self) -> Result<std::sync::MutexGuard<'_, GoogleStorage>> {
        self.storage
            .lock()
            .map_err(|_| GoogleError::Config("SQLite storage mutex poisoned".to_string()))
    }
}

fn split_resource_id(resource_id: &str) -> (String, Option<String>) {
    match resource_id.split_once('#') {
        Some((doc, tab)) if !tab.is_empty() => (doc.to_string(), Some(tab.to_string())),
        _ => (resource_id.to_string(), None),
    }
}
