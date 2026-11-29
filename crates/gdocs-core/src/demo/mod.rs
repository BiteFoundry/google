//! Rich offline demo workspace (`gdocs --demo`) with 4 realistic Google Docs fixtures
//! (bilingual Korean+English with emoji `🚀`, multi-tab document, headings H1-H3, GFM tables,
//! checklists, hyperlinks, and resolved/unresolved comment threads).

mod fixtures;

use std::collections::HashMap;

use google_core::{CachedDocSnapshot, CachedDriveFile, GoogleError, GoogleStorage, Result};
use serde_json::Value;

use crate::api::GOOGLE_DOC_MIME;
use crate::models::{
    doc_web_view_link, DocComment, DocDetail, DocReply, DocSearchHit, DocSection, DocSummary,
};
use crate::parser::{parse_raw_document, parse_raw_tab, ParseOptions};
use fixtures::{
    build_demo_meeting_doc, build_demo_roadmap_doc, build_demo_runbook_doc, build_demo_spec_doc,
};

/// Well-known document ID for the flagship bilingual multi-tab demo spec.
pub const DEMO_DOC_SPEC_ID: &str = "demo-spec-v01-bitefoundry";
/// Well-known document ID for the Q4 Product Roadmap fixture.
pub const DEMO_DOC_ROADMAP_ID: &str = "demo-q4-roadmap-2026";
/// Well-known document ID for the On-Call Runbook fixture.
pub const DEMO_DOC_RUNBOOK_ID: &str = "demo-oncall-runbook";
/// Well-known document ID for the Korean Weekly Engineering Sync notes fixture.
pub const DEMO_DOC_MEETING_ID: &str = "demo-weekly-sync-kr";

/// Offline demo dataset usable by `gdocs --demo`, HTTP/MCP demos, and contract/TUI snapshot tests.
#[derive(Debug, Clone)]
pub struct DemoWorkspace {
    summaries: Vec<DocSummary>,
    raw_docs: HashMap<String, Value>,
    comments: HashMap<String, Vec<DocComment>>,
}

impl Default for DemoWorkspace {
    fn default() -> Self {
        Self::default_workspace()
    }
}

impl DemoWorkspace {
    /// Builds the deterministic 4-document demo workspace.
    pub fn default_workspace() -> Self {
        let summaries = vec![
            DocSummary {
                doc_id: DEMO_DOC_SPEC_ID.to_string(),
                title: "BiteFoundry Google Docs v0.1 설계서 🚀".to_string(),
                mime_type: GOOGLE_DOC_MIME.to_string(),
                modified_time: Some("2026-11-28T09:15:00Z".to_string()),
                parent_id: Some("demo-folder-eng".to_string()),
                web_view_link: doc_web_view_link(DEMO_DOC_SPEC_ID, None),
                owners: vec!["Jiwon Park".to_string(), "Alex Kim".to_string()],
                starred: true,
            },
            DocSummary {
                doc_id: DEMO_DOC_ROADMAP_ID.to_string(),
                title: "2026 Q4 Product Roadmap".to_string(),
                mime_type: GOOGLE_DOC_MIME.to_string(),
                modified_time: Some("2026-11-26T16:40:00Z".to_string()),
                parent_id: Some("demo-folder-product".to_string()),
                web_view_link: doc_web_view_link(DEMO_DOC_ROADMAP_ID, None),
                owners: vec!["Minseo Lee".to_string()],
                starred: true,
            },
            DocSummary {
                doc_id: DEMO_DOC_RUNBOOK_ID.to_string(),
                title: "On-Call Incident Runbook — API Latency".to_string(),
                mime_type: GOOGLE_DOC_MIME.to_string(),
                modified_time: Some("2026-11-24T04:10:00Z".to_string()),
                parent_id: Some("demo-folder-sre".to_string()),
                web_view_link: doc_web_view_link(DEMO_DOC_RUNBOOK_ID, None),
                owners: vec!["Devon Choi".to_string()],
                starred: false,
            },
            DocSummary {
                doc_id: DEMO_DOC_MEETING_ID.to_string(),
                title: "주간 엔지니어링 회의록 (Weekly Sync)".to_string(),
                mime_type: GOOGLE_DOC_MIME.to_string(),
                modified_time: Some("2026-11-21T02:00:00Z".to_string()),
                parent_id: Some("demo-folder-eng".to_string()),
                web_view_link: doc_web_view_link(DEMO_DOC_MEETING_ID, None),
                owners: vec!["Jiwon Park".to_string()],
                starred: false,
            },
        ];

        let mut raw_docs = HashMap::new();
        raw_docs.insert(DEMO_DOC_SPEC_ID.to_string(), build_demo_spec_doc());
        raw_docs.insert(DEMO_DOC_ROADMAP_ID.to_string(), build_demo_roadmap_doc());
        raw_docs.insert(DEMO_DOC_RUNBOOK_ID.to_string(), build_demo_runbook_doc());
        raw_docs.insert(DEMO_DOC_MEETING_ID.to_string(), build_demo_meeting_doc());

        let mut comments = HashMap::new();
        comments.insert(
            DEMO_DOC_SPEC_ID.to_string(),
            vec![
                DocComment {
                    id: "cmt-101".to_string(),
                    author: "Alex Kim".to_string(),
                    content: "UTF-16 surrogate pair 계산 시 이모지(🚀)가 2 units인 점 꼭 테스트에 포함합시다."
                        .to_string(),
                    quote: Some("이모지 🚀 및 한글 UTF-16 안전 편집 엔진".to_string()),
                    resolved: false,
                    created_time: Some("2026-11-27T11:20:00Z".to_string()),
                    replies: vec![DocReply {
                        id: "rep-101-1".to_string(),
                        author: "Jiwon Park".to_string(),
                        content: "네! gdocs_contract.rs에 한글+이모지 경계 테스트 추가 완료했습니다."
                            .to_string(),
                        created_time: Some("2026-11-27T12:05:00Z".to_string()),
                    }],
                },
                DocComment {
                    id: "cmt-102".to_string(),
                    author: "Minseo Lee".to_string(),
                    content: "Please keep compact mode default at 8,000 chars for MCP agents."
                        .to_string(),
                    quote: Some("Compact 모드 기본 8,000자 제한".to_string()),
                    resolved: false,
                    created_time: Some("2026-11-28T03:15:00Z".to_string()),
                    replies: Vec::new(),
                },
                DocComment {
                    id: "cmt-103".to_string(),
                    author: "Devon Choi".to_string(),
                    content: "Confirmed port 8794 does not collide with teams (8788).".to_string(),
                    quote: Some("127.0.0.1:8794".to_string()),
                    resolved: true,
                    created_time: Some("2026-11-26T08:00:00Z".to_string()),
                    replies: Vec::new(),
                },
            ],
        );
        comments.insert(
            DEMO_DOC_ROADMAP_ID.to_string(),
            vec![
                DocComment {
                    id: "cmt-201".to_string(),
                    author: "Jiwon Park".to_string(),
                    content: "Should gsheets share the exact same SQLite cache.db?".to_string(),
                    quote: Some("gsheets v0.1 Launch".to_string()),
                    resolved: false,
                    created_time: Some("2026-11-26T14:00:00Z".to_string()),
                    replies: vec![DocReply {
                        id: "rep-201-1".to_string(),
                        author: "Minseo Lee".to_string(),
                        content: "Yes, google-core storage already has sheet_tabs v1!".to_string(),
                        created_time: Some("2026-11-26T15:10:00Z".to_string()),
                    }],
                },
                DocComment {
                    id: "cmt-202".to_string(),
                    author: "Alex Kim".to_string(),
                    content: "Milestone dates approved.".to_string(),
                    quote: None,
                    resolved: true,
                    created_time: Some("2026-11-25T10:30:00Z".to_string()),
                    replies: Vec::new(),
                },
            ],
        );
        comments.insert(
            DEMO_DOC_RUNBOOK_ID.to_string(),
            vec![DocComment {
                id: "cmt-301".to_string(),
                author: "Devon Choi".to_string(),
                content: "Verify Retry-After header handling during 429 bursts.".to_string(),
                quote: Some("HTTP 429 Quota Burst".to_string()),
                resolved: false,
                created_time: Some("2026-11-24T04:00:00Z".to_string()),
                replies: Vec::new(),
            }],
        );
        comments.insert(
            DEMO_DOC_MEETING_ID.to_string(),
            vec![
                DocComment {
                    id: "cmt-401".to_string(),
                    author: "Alex Kim".to_string(),
                    content: "다음 주 데모에서 --demo 테마 피커 시연 예정입니다.".to_string(),
                    quote: Some("주간 액션 아이템".to_string()),
                    resolved: false,
                    created_time: Some("2026-11-21T02:30:00Z".to_string()),
                    replies: Vec::new(),
                },
                DocComment {
                    id: "cmt-402".to_string(),
                    author: "Jiwon Park".to_string(),
                    content: "회의록 정리 완료.".to_string(),
                    quote: None,
                    resolved: true,
                    created_time: Some("2026-11-21T03:00:00Z".to_string()),
                    replies: Vec::new(),
                },
            ],
        );

        Self {
            summaries,
            raw_docs,
            comments,
        }
    }

    /// Lists demo documents, optionally filtered by a case-insensitive query.
    pub fn list_docs(&self, query: Option<&str>, limit: usize) -> Vec<DocSummary> {
        let needle = query.map(|q| q.trim().to_lowercase());
        self.summaries
            .iter()
            .filter(|doc| match needle.as_deref() {
                None | Some("") => true,
                Some(q) => {
                    if doc.title.to_lowercase().contains(q) {
                        return true;
                    }
                    self.raw_docs
                        .get(&doc.doc_id)
                        .and_then(|raw| parse_raw_tab(raw, None).ok())
                        .is_some_and(|parsed| parsed.markdown.to_lowercase().contains(q))
                }
            })
            .take(limit)
            .cloned()
            .collect()
    }

    /// Returns the raw Google Docs v1 JSON fixture for `doc_id`.
    pub fn get_raw_doc(&self, doc_id: &str) -> Result<&Value> {
        self.raw_docs
            .get(doc_id)
            .ok_or_else(|| GoogleError::NotFound {
                resource: format!("demo-doc:{doc_id}"),
                message: format!(
                    "demo document '{doc_id}' not found; available IDs: {}",
                    self.summaries
                        .iter()
                        .map(|s| s.doc_id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            })
    }

    /// Parses a demo document into [`DocDetail`].
    pub fn get_doc(&self, doc_id: &str, opts: &ParseOptions) -> Result<DocDetail> {
        let raw = self.get_raw_doc(doc_id)?;
        parse_raw_document(raw, opts)
    }

    /// Lists heading sections for a demo document tab.
    pub fn list_sections(&self, doc_id: &str, tab: Option<&str>) -> Result<Vec<DocSection>> {
        let raw = self.get_raw_doc(doc_id)?;
        let parsed = parse_raw_tab(raw, tab)?;
        Ok(parsed.sections)
    }

    /// Lists comments for a demo document.
    pub fn list_comments(&self, doc_id: &str, unresolved_only: bool) -> Result<Vec<DocComment>> {
        if !self.raw_docs.contains_key(doc_id) {
            return Err(GoogleError::NotFound {
                resource: format!("demo-doc:{doc_id}"),
                message: format!("demo document '{doc_id}' not found"),
            });
        }
        Ok(self
            .comments
            .get(doc_id)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|c| !unresolved_only || !c.resolved)
            .collect())
    }

    /// Seeds a [`GoogleStorage`] instance with all demo documents and tabs for FTS5/LIKE search.
    pub fn seed_storage(&self, storage: &mut GoogleStorage) -> Result<()> {
        let now = 1_764_320_000i64;
        for summary in &self.summaries {
            let owners_json =
                serde_json::to_string(&summary.owners).unwrap_or_else(|_| "[]".to_string());
            storage.upsert_drive_file(&CachedDriveFile {
                file_id: summary.doc_id.clone(),
                name: summary.title.clone(),
                mime_type: summary.mime_type.clone(),
                parent_id: summary.parent_id.clone(),
                modified_time: summary.modified_time.clone(),
                web_view_link: Some(summary.web_view_link.clone()),
                owners_json,
                starred: summary.starred,
                trashed: false,
                updated_at: now,
            })?;

            if let Some(raw) = self.raw_docs.get(&summary.doc_id) {
                let first = parse_raw_tab(raw, None)?;
                for tab in &first.all_tabs {
                    let parsed = parse_raw_tab(
                        raw,
                        (!tab.tab_id.is_empty()).then_some(tab.tab_id.as_str()),
                    )?;
                    let sections_json = serde_json::to_string(&parsed.sections)
                        .unwrap_or_else(|_| "[]".to_string());
                    let doc_comments = self
                        .comments
                        .get(&summary.doc_id)
                        .cloned()
                        .unwrap_or_default();
                    let comments_json =
                        serde_json::to_string(&doc_comments).unwrap_or_else(|_| "[]".to_string());
                    let char_count = i64::try_from(parsed.markdown.chars().count()).unwrap_or(0);
                    storage.upsert_doc_snapshot(&CachedDocSnapshot {
                        doc_id: summary.doc_id.clone(),
                        tab_id: parsed.summary.tab_id,
                        title: summary.title.clone(),
                        revision_id: parsed.revision_id,
                        markdown: parsed.markdown,
                        sections_json,
                        comments_json,
                        char_count,
                        synced_at: now,
                    })?;
                }
            }
        }
        Ok(())
    }

    /// Searches demo documents in memory without SQLite.
    pub fn search(&self, query: &str, limit: usize) -> Vec<DocSearchHit> {
        let q = query.trim().to_lowercase();
        if q.is_empty() || limit == 0 {
            return Vec::new();
        }
        let mut hits = Vec::new();
        for doc in &self.summaries {
            let Some(raw) = self.raw_docs.get(&doc.doc_id) else {
                continue;
            };
            let Ok(parsed) = parse_raw_tab(raw, None) else {
                continue;
            };
            if doc.title.to_lowercase().contains(&q) || parsed.markdown.to_lowercase().contains(&q)
            {
                let snippet: String = parsed.markdown.chars().take(120).collect();
                hits.push(DocSearchHit {
                    doc_id: doc.doc_id.clone(),
                    tab_id: (!parsed.summary.tab_id.is_empty()).then_some(parsed.summary.tab_id),
                    title: doc.title.clone(),
                    snippet,
                    source: "demo".to_string(),
                    web_view_link: doc.web_view_link.clone(),
                });
                if hits.len() >= limit {
                    break;
                }
            }
        }
        hits
    }
}
