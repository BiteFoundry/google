//! Local SQLite caching & public-cache query helpers for [`crate::sync::GdocsService`].

use std::collections::HashSet;

use google_core::{CachedDocSnapshot, CachedDriveFile, GoogleStorage, Result};
use time::OffsetDateTime;

use crate::api::GOOGLE_DOC_MIME;
use crate::models::{doc_web_view_link, DocDetail, DocSection, DocSummary};
use crate::parser::ParsedTab;

pub(crate) fn list_cached_public_docs(
    storage: &GoogleStorage,
    query: Option<&str>,
    limit: usize,
) -> Result<Vec<DocSummary>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let snapshots = storage.list_doc_snapshots(limit.saturating_mul(4).max(100))?;
    let needle = query
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(str::to_lowercase);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for snap in snapshots {
        if !seen.insert(snap.doc_id.clone()) {
            continue;
        }
        if let Some(q) = needle.as_deref() {
            if !snap.title.to_lowercase().contains(q) && !snap.markdown.to_lowercase().contains(q) {
                continue;
            }
        }
        let web_view_link = doc_web_view_link(
            &snap.doc_id,
            (!snap.tab_id.is_empty()).then_some(snap.tab_id.as_str()),
        );
        out.push(DocSummary {
            doc_id: snap.doc_id,
            title: snap.title,
            mime_type: GOOGLE_DOC_MIME.to_string(),
            modified_time: None,
            parent_id: None,
            web_view_link,
            owners: Vec::new(),
            starred: false,
        });
        if out.len() >= limit {
            break;
        }
    }
    Ok(out)
}

pub(crate) fn cache_doc_detail(storage: &mut GoogleStorage, detail: &DocDetail) -> Result<()> {
    cache_snapshot(
        storage,
        SnapshotEntry {
            doc_id: &detail.doc_id,
            tab_id: &detail.tab_id,
            title: &detail.title,
            revision_id: &detail.revision_id,
            markdown: &detail.markdown,
            sections: &detail.sections,
            web_view_link: &detail.web_view_link,
        },
    )
}

pub(crate) fn cache_parsed_tab(storage: &mut GoogleStorage, parsed: &ParsedTab) -> Result<()> {
    let link = doc_web_view_link(&parsed.doc_id, None);
    cache_snapshot(
        storage,
        SnapshotEntry {
            doc_id: &parsed.doc_id,
            tab_id: &parsed.summary.tab_id,
            title: &parsed.title,
            revision_id: &parsed.revision_id,
            markdown: &parsed.markdown,
            sections: &parsed.sections,
            web_view_link: &link,
        },
    )
}

struct SnapshotEntry<'a> {
    doc_id: &'a str,
    tab_id: &'a str,
    title: &'a str,
    revision_id: &'a str,
    markdown: &'a str,
    sections: &'a [DocSection],
    web_view_link: &'a str,
}

fn cache_snapshot(storage: &mut GoogleStorage, entry: SnapshotEntry<'_>) -> Result<()> {
    let now = OffsetDateTime::now_utc().unix_timestamp();
    let sections_json = serde_json::to_string(entry.sections).unwrap_or_else(|_| "[]".to_string());
    let char_count = i64::try_from(entry.markdown.chars().count()).unwrap_or(0);

    storage.upsert_doc_snapshot(&CachedDocSnapshot {
        doc_id: entry.doc_id.to_string(),
        tab_id: entry.tab_id.to_string(),
        title: entry.title.to_string(),
        revision_id: entry.revision_id.to_string(),
        markdown: entry.markdown.to_string(),
        sections_json,
        comments_json: "[]".to_string(),
        char_count,
        synced_at: now,
    })?;
    storage.upsert_drive_file(&CachedDriveFile {
        file_id: entry.doc_id.to_string(),
        name: entry.title.to_string(),
        mime_type: GOOGLE_DOC_MIME.to_string(),
        parent_id: None,
        modified_time: None,
        web_view_link: Some(entry.web_view_link.to_string()),
        owners_json: "[]".to_string(),
        starred: false,
        trashed: false,
        updated_at: now,
    })?;
    Ok(())
}

pub(crate) fn cache_doc_summaries(storage: &mut GoogleStorage, docs: &[DocSummary]) -> Result<()> {
    let now = OffsetDateTime::now_utc().unix_timestamp();
    for doc in docs {
        let owners_json = serde_json::to_string(&doc.owners).unwrap_or_else(|_| "[]".to_string());
        storage.upsert_drive_file(&CachedDriveFile {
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
        if storage.get_doc_snapshot(&doc.doc_id, "")?.is_none() {
            storage.upsert_fts_entry(&doc.doc_id, "document", &doc.title, "")?;
        }
    }
    Ok(())
}

pub(crate) fn split_resource_id(resource_id: &str) -> (String, Option<String>) {
    match resource_id.split_once('#') {
        Some((doc, tab)) if !tab.is_empty() => (doc.to_string(), Some(tab.to_string())),
        _ => (resource_id.to_string(), None),
    }
}
