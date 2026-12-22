//! High-level [`GdocsService`] coordinating [`GdocsApiClient`], offline [`DemoWorkspace`],
//! and local SQLite cache ([`google_core::GoogleStorage`]) with FTS5 + Korean/CJK `LIKE` search.

use std::sync::Mutex;
use std::time::Duration;

#[cfg(test)]
mod tests;

use google_core::http::build_reqwest_client;
use google_core::{parse_google_resource, GoogleError, GoogleResourceKind, GoogleStorage, Result};
use serde_json::Value;

use crate::api::{GdocsApiClient, GOOGLE_DOC_MIME};
use crate::demo::DemoWorkspace;
use crate::edit::{
    apply_edit_plan, plan_append_markdown, plan_create_doc, plan_replace_document,
    plan_replace_section, plan_replace_text,
};
use crate::models::{
    doc_web_view_link, CreateDocResult, DocComment, DocDetail, DocSearchHit, DocSection,
    DocSummary, EditResult, GdocsStatus,
};
use crate::parser::{doc_detail_from_parsed_tab, parse_raw_tab, ParseOptions};
use crate::public_export::{
    fetch_public_resource_raw, parse_exported_markdown, DEFAULT_DOCS_WEB_BASE_URL,
};
use crate::sync_cache::{
    cache_doc_detail, cache_doc_summaries, cache_parsed_tab, list_cached_public_docs,
    search_cached_docs,
};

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
    PublicOnly {
        client: reqwest::Client,
        web_base_url: String,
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

    /// Creates a zero-login read-only [`GdocsService`] backed by Google Docs' public Markdown export,
    /// trusting the same extra corporate CAs as the live client.
    pub fn new_public(storage: GoogleStorage) -> Result<Self> {
        let client = build_reqwest_client(Duration::from_secs(30), None)?;
        Ok(Self::new_public_with_base(
            storage,
            client,
            DEFAULT_DOCS_WEB_BASE_URL,
        ))
    }

    /// Creates a zero-login read-only [`GdocsService`] targeting a custom web base URL (e.g. local mock server).
    pub fn new_public_with_base(
        storage: GoogleStorage,
        client: reqwest::Client,
        web_base_url: impl Into<String>,
    ) -> Self {
        Self {
            backend: ServiceBackend::PublicOnly {
                client,
                web_base_url: web_base_url.into(),
            },
            storage: Mutex::new(storage),
            readonly: true,
        }
    }

    /// Returns `true` when write operations are disabled for this service instance.
    pub fn is_readonly(&self) -> bool {
        self.readonly
    }

    /// Returns `true` when operating in offline `--demo` mode.
    pub fn is_demo(&self) -> bool {
        matches!(self.backend, ServiceBackend::Demo { .. })
    }

    /// Returns `true` when operating in zero-login public shared-link mode.
    pub fn is_public(&self) -> bool {
        matches!(self.backend, ServiceBackend::PublicOnly { .. })
    }

    /// Resolves a Google Docs URL or raw ID into `(doc_id, optional_tab_from_url)`.
    pub fn resolve_target(&self, input: &str) -> Result<(String, Option<String>)> {
        let (id, tab, _) = self.resolve_target_with_kind(input)?;
        Ok((id, tab))
    }

    fn resolve_target_with_kind(
        &self,
        input: &str,
    ) -> Result<(String, Option<String>, GoogleResourceKind)> {
        let trimmed = input.trim();
        if self.is_demo() {
            if let ServiceBackend::Demo { workspace } = &self.backend {
                if workspace.get_raw_doc(trimmed).is_ok() {
                    return Ok((trimmed.to_string(), None, GoogleResourceKind::Document));
                }
            }
        }
        let parsed = parse_google_resource(trimmed)?;
        if self.is_public() && parsed.kind == GoogleResourceKind::File {
            return Ok((parsed.id, parsed.tab, parsed.kind));
        }
        parsed.expect_kind(GoogleResourceKind::Document)?;
        Ok((parsed.id, parsed.tab, parsed.kind))
    }

    /// Reads and parses a Google Doc (caching its snapshot & FTS index locally on success).
    pub async fn get_doc(&self, target: &str, opts: &ParseOptions) -> Result<DocDetail> {
        let (doc_id, url_tab, kind) = self.resolve_target_with_kind(target)?;
        let mut effective_opts = opts.clone();
        if effective_opts.tab.is_none() {
            effective_opts.tab = url_tab;
        }

        if let ServiceBackend::PublicOnly {
            client,
            web_base_url,
        } = &self.backend
        {
            let fetched = fetch_public_resource_raw(
                client,
                web_base_url,
                &doc_id,
                kind,
                effective_opts.tab.as_deref(),
            )
            .await?;
            let full_opts = ParseOptions {
                tab: effective_opts.tab.clone(),
                section: None,
                full: true,
                max_chars: effective_opts.max_chars,
            };
            let mut full_detail = parse_exported_markdown(
                &doc_id,
                effective_opts.tab.as_deref(),
                &fetched.title,
                &fetched.raw_markdown,
                &full_opts,
            )?;
            if let Some(link) = &fetched.web_view_link {
                full_detail.web_view_link = link.clone();
            }
            self.cache_doc_detail(&full_detail)?;
            if effective_opts.full && effective_opts.section.is_none() {
                return Ok(full_detail);
            }
            let mut detail = parse_exported_markdown(
                &doc_id,
                effective_opts.tab.as_deref(),
                &fetched.title,
                &fetched.raw_markdown,
                &effective_opts,
            )?;
            if let Some(link) = fetched.web_view_link {
                detail.web_view_link = link;
            }
            return Ok(detail);
        }

        let raw = self.fetch_raw_document(&doc_id).await?;
        let full_parsed = parse_raw_tab(&raw, effective_opts.tab.as_deref())?;
        self.cache_parsed_tab(&full_parsed)?;
        doc_detail_from_parsed_tab(full_parsed, &effective_opts)
    }

    /// Lists heading sections with exact UTF-16 spans for a document tab.
    pub async fn list_sections(&self, target: &str, tab: Option<&str>) -> Result<Vec<DocSection>> {
        let (doc_id, url_tab) = self.resolve_target(target)?;
        let selected_tab = tab.or(url_tab.as_deref());
        if self.is_public() {
            let detail = self
                .get_doc(
                    target,
                    &ParseOptions {
                        tab: selected_tab.map(str::to_string),
                        full: true,
                        ..ParseOptions::default()
                    },
                )
                .await?;
            return Ok(detail.sections);
        }
        let raw = self.fetch_raw_document(&doc_id).await?;
        let parsed = parse_raw_tab(&raw, selected_tab)?;
        self.cache_parsed_tab(&parsed)?;
        Ok(parsed.sections)
    }

    /// Lists Google Docs from Drive (or demo workspace / local public cache) and caches file metadata locally.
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
            ServiceBackend::PublicOnly { .. } => {
                return self.list_cached_public_docs(query, limit);
            }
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
                    } else if self.is_public() {
                        "public_cache".to_string()
                    } else {
                        "remote_drive".to_string()
                    },
                    web_view_link: d.web_view_link,
                })
                .collect());
        }

        search_cached_docs(&*self.lock_storage()?, trimmed, limit)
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
            ServiceBackend::PublicOnly { .. } => Ok(Vec::new()),
        }
    }

    /// Adds a comment to a Google Doc (blocked in `--read-only`, `--public`, or `--demo` mode).
    pub async fn add_comment(
        &self,
        target: &str,
        body: &str,
        quote: Option<&str>,
    ) -> Result<DocComment> {
        self.ensure_not_public("add_comment")?;
        self.ensure_writable("add_comment")?;
        let (doc_id, _) = self.resolve_target(target)?;
        match &self.backend {
            ServiceBackend::Live { api, .. } => api.add_comment(&doc_id, body, quote).await,
            ServiceBackend::Demo { .. } => Err(GoogleError::InvalidInput(
                "cannot add remote comments in offline --demo mode".to_string(),
            )),
            ServiceBackend::PublicOnly { .. } => Err(self.public_write_error("add_comment")),
        }
    }

    /// Creates a new Google Doc, optionally appending initial Markdown and moving into `parent_id`.
    pub async fn create_doc(
        &self,
        title: &str,
        parent_id: Option<&str>,
        markdown: Option<&str>,
    ) -> Result<CreateDocResult> {
        self.ensure_not_public("create_doc")?;
        self.ensure_writable("create_doc")?;
        let plan = plan_create_doc(title, parent_id, markdown)?;
        self.create_from_plan(plan).await
    }

    async fn create_from_plan(&self, plan: crate::CreateDocPlan) -> Result<CreateDocResult> {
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
        let web_view_link = doc_web_view_link(&doc_id, None);
        let failed = |stage: &str, err: GoogleError| {
            let hint =
                if stage == "move_file_to_parent" && matches!(err.status_code(), Some(403 | 404)) {
                    ". Check the folder ID and permissions. If needed, run gdocs login --full-drive"
                } else {
                    ""
                };
            GoogleError::Context {
                source: Box::new(err),
                context: format!(
                    "created doc_id={doc_id}, web_view_link={web_view_link}, {stage} failed{hint}"
                ),
            }
        };
        let mut revision_id = created
            .get("revisionId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        let mut applied_markdown = false;
        if let Some(md) = plan.markdown.as_deref() {
            let parsed = parse_raw_tab(&created, None).map_err(|e| failed("parse", e))?;
            let append_plan = plan_append_markdown(&parsed, md, None)
                .map_err(|e| failed("plan_append_markdown", e))?;
            let edit_res = apply_edit_plan(api, &append_plan)
                .await
                .map_err(|e| failed("apply_edit_plan", e))?;
            if let Some(new_rev) = edit_res.new_revision_id {
                revision_id = new_rev;
            }
            applied_markdown = true;
        }

        if let Some(parent) = plan.parent_id.as_deref() {
            api.move_file_to_parent(&doc_id, parent)
                .await
                .map_err(|e| failed("move_file_to_parent", e))?;
        }

        self.cache_doc_summaries(&[DocSummary {
            doc_id: doc_id.clone(),
            title: plan.title.clone(),
            mime_type: GOOGLE_DOC_MIME.to_string(),
            modified_time: None,
            parent_id: plan.parent_id.clone(),
            web_view_link: web_view_link.clone(),
            owners: Vec::new(),
            starred: false,
        }])
        .map_err(|e| failed("storage.upsert", e))?;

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
        self.ensure_not_public("append_doc_markdown")?;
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
        self.ensure_not_public("replace_doc_section")?;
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
        self.ensure_not_public("replace_doc_text")?;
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

    /// Replaces the full Markdown body of a Google Doc tab (or previews via `dry_run = true`).
    pub async fn replace_doc_markdown(
        &self,
        target: &str,
        tab: Option<&str>,
        new_markdown: &str,
        prev_revision_id: Option<&str>,
        dry_run: bool,
    ) -> Result<EditResult> {
        self.ensure_not_public("replace_doc_markdown")?;
        if !dry_run {
            self.ensure_writable("replace_doc_markdown")?;
        }
        let (doc_id, url_tab) = self.resolve_target(target)?;
        let selected_tab = tab.or(url_tab.as_deref());
        let raw = self.fetch_raw_document(&doc_id).await?;
        let parsed = parse_raw_tab(&raw, selected_tab)?;
        let plan = plan_replace_document(&parsed, new_markdown, prev_revision_id)?;

        if dry_run {
            return Ok(plan.into_dry_run_result());
        }
        let api = self.require_live_api("replace_doc_markdown")?;
        apply_edit_plan(api, &plan).await
    }

    /// Returns a status snapshot of account state and local SQLite cache counts.
    pub fn status(&self) -> Result<GdocsStatus> {
        let guard = self.lock_storage()?;
        let cached_docs_count = guard.count_doc_snapshots()?;
        let cached_files_count = guard.count_drive_files(false)?;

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
            ServiceBackend::PublicOnly { .. } => Ok(GdocsStatus {
                account: "public".to_string(),
                auth_mode: "public".to_string(),
                authenticated: false,
                readonly: true,
                email: None,
                granted_scopes: Vec::new(),
                cached_docs_count,
                cached_files_count,
                demo_mode: false,
                version: env!("CARGO_PKG_VERSION").to_string(),
            }),
        }
    }

    async fn fetch_raw_document(&self, doc_id: &str) -> Result<Value> {
        match &self.backend {
            ServiceBackend::Live { api, .. } => api.fetch_raw_document(doc_id).await,
            ServiceBackend::Demo { workspace } => Ok(workspace.get_raw_doc(doc_id)?.clone()),
            ServiceBackend::PublicOnly { .. } => Err(self.public_write_error("fetch_raw_document")),
        }
    }

    fn ensure_not_public(&self, op: &str) -> Result<()> {
        if self.is_public() {
            return Err(self.public_write_error(op));
        }
        Ok(())
    }

    fn public_write_error(&self, op: &str) -> GoogleError {
        GoogleError::AuthRequired {
            account: "public".to_string(),
            hint: format!(
                "Public shared-link export is read-only (cannot run '{op}'). Sign in with `gdocs login --oauth-file <client_secret.json>` or `gdocs login --adc`."
            ),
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
            ServiceBackend::PublicOnly { .. } => Err(self.public_write_error(op)),
        }
    }

    fn list_cached_public_docs(
        &self,
        query: Option<&str>,
        limit: usize,
    ) -> Result<Vec<DocSummary>> {
        let guard = self.lock_storage()?;
        list_cached_public_docs(&guard, query, limit)
    }

    fn cache_doc_detail(&self, detail: &DocDetail) -> Result<()> {
        let mut guard = self.lock_storage()?;
        cache_doc_detail(&mut guard, detail)
    }

    fn cache_parsed_tab(&self, parsed: &crate::parser::ParsedTab) -> Result<()> {
        let mut guard = self.lock_storage()?;
        cache_parsed_tab(&mut guard, parsed)
    }

    fn cache_doc_summaries(&self, docs: &[DocSummary]) -> Result<()> {
        let mut guard = self.lock_storage()?;
        cache_doc_summaries(&mut guard, docs)
    }

    /// Releases idle SQLite page-cache memory (`PRAGMA optimize` + `shrink_memory`).
    pub fn shrink_memory(&self) -> Result<()> {
        self.lock_storage()?.shrink_memory()
    }

    fn lock_storage(&self) -> Result<std::sync::MutexGuard<'_, GoogleStorage>> {
        self.storage
            .lock()
            .map_err(|_| GoogleError::Config("SQLite storage mutex poisoned".to_string()))
    }
}
