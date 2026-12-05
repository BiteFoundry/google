use google_core::storage::{
    contains_cjk, CachedDocSnapshot, CachedDriveFile, CachedSheetTab, FtsTokenizer, GoogleStorage,
    SCHEMA_VERSION,
};
use tempfile::tempdir;

#[test]
fn opens_wal_database_and_applies_schema_v1_idempotently() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("accounts").join("default").join("cache.db");

    {
        let storage = GoogleStorage::open(&db_path).unwrap();
        assert_eq!(storage.schema_version().unwrap(), SCHEMA_VERSION);
        assert_eq!(storage.journal_mode().unwrap().to_ascii_lowercase(), "wal");
    }

    // Re-opening must preserve schema version without errors.
    let reopened = GoogleStorage::open(&db_path).unwrap();
    assert_eq!(reopened.schema_version().unwrap(), SCHEMA_VERSION);
}

#[test]
fn quarantines_a_zeroed_database_and_reopens_with_a_fresh_schema() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("cache.db");
    let corrupt_bytes = [0u8; 4096];
    std::fs::write(&db_path, corrupt_bytes).unwrap();

    let storage = GoogleStorage::open(&db_path).unwrap();
    assert_eq!(storage.schema_version().unwrap(), SCHEMA_VERSION);
    assert!(std::fs::read(&db_path)
        .unwrap()
        .starts_with(b"SQLite format 3\0"));
    let backups: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("cache.db.corrupt-")
        })
        .collect();
    assert_eq!(backups.len(), 1);
    assert_eq!(std::fs::read(backups[0].path()).unwrap(), corrupt_bytes);
}

#[test]
fn directory_at_cache_path_reports_an_error_without_quarantining_it() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("cache.db");
    std::fs::create_dir(&db_path).unwrap();

    assert!(GoogleStorage::open(&db_path).is_err());
    assert!(db_path.is_dir());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn fts5_search_and_korean_1_to_3_char_like_fallback() {
    let mut storage = GoogleStorage::open_in_memory().unwrap();
    storage
        .upsert_doc_snapshot(&CachedDocSnapshot {
            doc_id: "doc-kr-1".to_string(),
            tab_id: String::new(),
            title: "2026년 3분기 주간 회의록".to_string(),
            revision_id: "rev-1".to_string(),
            markdown: "# 안건\n신규 일정표 공유 및 프로젝트관리문서 업데이트\nRoadmap alignment"
                .to_string(),
            sections_json: "[]".to_string(),
            comments_json: "[]".to_string(),
            char_count: 65,
            synced_at: 1_700_000_000,
        })
        .unwrap();

    // Standard English FTS5 hit
    let en_hits = storage.search_fts("Roadmap", Some("document"), 10).unwrap();
    assert_eq!(en_hits.len(), 1);
    assert_eq!(en_hits[0].resource_id, "doc-kr-1");
    assert!(!en_hits[0].used_fallback_like);

    // 2-char Korean query ("회의") -> automatic LIKE fallback finds "회의록"
    let kr2 = storage.search_fts("회의", Some("document"), 10).unwrap();
    assert_eq!(kr2.len(), 1);
    assert!(kr2[0].used_fallback_like);

    // 1-char Korean query ("일") -> automatic LIKE fallback finds "일정표"
    let kr1 = storage.search_fts("일", Some("document"), 10).unwrap();
    assert_eq!(kr1.len(), 1);
    assert!(kr1[0].used_fallback_like);

    // 3+ char CJK compound substring ("관리문서" inside "프로젝트관리문서"):
    // matched natively by FTS5 trigram when available (or LIKE fallback on unicode61).
    let kr_compound = storage
        .search_fts("관리문서", Some("document"), 10)
        .unwrap();
    assert_eq!(kr_compound.len(), 1);
    assert_eq!(
        kr_compound[0].used_fallback_like,
        storage.fts_tokenizer() == FtsTokenizer::Unicode61
    );

    // Kind filter isolates documents from spreadsheets
    let filtered_out = storage.search_fts("회의", Some("spreadsheet"), 10).unwrap();
    assert!(filtered_out.is_empty());

    assert!(contains_cjk("회의"));
    assert!(!contains_cjk("Roadmap"));
}

#[test]
fn like_fallback_escapes_percent_underscore_and_backslash_literally() {
    let mut storage = GoogleStorage::open_in_memory().unwrap();
    storage
        .upsert_fts_entry(
            "d1",
            "document",
            "Metrics",
            r"Progress is 100%_done\final today",
        )
        .unwrap();
    storage
        .upsert_fts_entry(
            "d2",
            "document",
            "Noise",
            "Progress is 100XXdoneXfinal today",
        )
        .unwrap();
    storage
        .upsert_fts_entry("d3", "document", "FalsePos", "Progress is 100 done today")
        .unwrap();

    let hits = storage.search_fts("100%_", Some("document"), 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].resource_id, "d1");
    assert!(hits[0].used_fallback_like);

    let wildcard = storage.search_fts("%", None, 10).unwrap();
    assert_eq!(wildcard.len(), 1);
    assert_eq!(wildcard[0].resource_id, "d1");

    let backslash = storage.search_fts(r"e\f", None, 10).unwrap();
    assert_eq!(backslash.len(), 1);
    assert_eq!(backslash[0].resource_id, "d1");
}

#[test]
fn drive_files_multi_tab_doc_snapshots_and_sheet_tabs_crud() {
    let mut storage = GoogleStorage::open_in_memory().unwrap();

    let active_doc = CachedDriveFile {
        file_id: "doc-1".to_string(),
        name: "Q4 Plan".to_string(),
        mime_type: "application/vnd.google-apps.document".to_string(),
        parent_id: Some("folder-1".to_string()),
        modified_time: Some("2026-11-29T00:00:00Z".to_string()),
        web_view_link: Some("https://docs.google.com/document/d/doc-1/edit".to_string()),
        owners_json: r#"["alice@example.com"]"#.to_string(),
        starred: true,
        trashed: false,
        updated_at: 1_700_000_100,
    };
    let trashed_doc = CachedDriveFile {
        file_id: "doc-old".to_string(),
        trashed: true,
        ..active_doc.clone()
    };
    storage.upsert_drive_file(&active_doc).unwrap();
    storage.upsert_drive_file(&trashed_doc).unwrap();

    assert_eq!(storage.get_drive_file("doc-1").unwrap(), Some(active_doc));
    assert_eq!(
        storage
            .list_drive_files(Some("application/vnd.google-apps.document"), false, 10)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(storage.list_drive_files(None, true, 10).unwrap().len(), 2);
    assert_eq!(storage.count_drive_files(false).unwrap(), 1);
    assert_eq!(storage.count_drive_files(true).unwrap(), 2);

    // Multi-tab snapshots share doc_id with distinct tab_ids
    let snap_t0 = CachedDocSnapshot {
        doc_id: "doc-1".to_string(),
        tab_id: "t.0".to_string(),
        title: "Q4 Plan — Overview".to_string(),
        revision_id: "rev-1".to_string(),
        markdown: "# Overview\nGoals".to_string(),
        sections_json: "[]".to_string(),
        comments_json: "[]".to_string(),
        char_count: 16,
        synced_at: 1_700_000_100,
    };
    let snap_t1 = CachedDocSnapshot {
        doc_id: "doc-1".to_string(),
        tab_id: "t.1".to_string(),
        title: "Q4 Plan — Budget".to_string(),
        revision_id: "rev-1".to_string(),
        markdown: "# Budget\nNumbers".to_string(),
        sections_json: "[]".to_string(),
        comments_json: "[]".to_string(),
        char_count: 16,
        synced_at: 1_700_000_200,
    };
    storage.upsert_doc_snapshot(&snap_t0).unwrap();
    storage.upsert_doc_snapshot(&snap_t1).unwrap();
    assert_eq!(
        storage.get_doc_snapshot("doc-1", "t.0").unwrap(),
        Some(snap_t0)
    );
    assert_eq!(
        storage.get_doc_snapshot("doc-1", "t.1").unwrap(),
        Some(snap_t1)
    );
    assert_eq!(storage.list_doc_snapshots(10).unwrap().len(), 2);
    assert_eq!(storage.count_doc_snapshots().unwrap(), 2);

    let tab = CachedSheetTab {
        spreadsheet_id: "sheet-1".to_string(),
        gid: 42,
        title: "Summary".to_string(),
        row_count: 100,
        col_count: 12,
        synced_at: 1_700_000_000,
    };
    storage.upsert_sheet_tab(&tab).unwrap();
    assert_eq!(storage.list_sheet_tabs("sheet-1").unwrap(), vec![tab]);
}

fn snapshot(doc_id: &str, tab_id: &str, title: &str, markdown: &str) -> CachedDocSnapshot {
    CachedDocSnapshot {
        doc_id: doc_id.to_string(),
        tab_id: tab_id.to_string(),
        title: title.to_string(),
        revision_id: "rev-1".to_string(),
        markdown: markdown.to_string(),
        sections_json: "[]".to_string(),
        comments_json: "[]".to_string(),
        char_count: 0,
        synced_at: 1_700_000_000,
    }
}

#[test]
fn v1_database_opens_as_v2_and_search_returns_the_same_rows() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("cache.db");
    let (roadmap_before, korean_before) = {
        let mut storage = GoogleStorage::open(&db_path).unwrap();
        storage
            .upsert_doc_snapshot(&snapshot(
                "doc-a",
                "",
                "Roadmap review",
                "Quarterly roadmap 일정",
            ))
            .unwrap();
        storage
            .upsert_doc_snapshot(&snapshot(
                "doc-a",
                "t.1",
                "Roadmap appendix",
                "roadmap budget",
            ))
            .unwrap();
        storage
            .upsert_fts_entry("sheet-1", "spreadsheet", "Roadmap sheet", "roadmap numbers")
            .unwrap();
        let hits = (
            storage.search_fts("roadmap", None, 10).unwrap(),
            storage.search_fts("일정", None, 10).unwrap(),
        );
        // Dropping the v2 rowid mapping leaves exactly the v1 layout.
        storage
            .pool()
            .write_conn()
            .execute_batch("DROP TABLE drive_fts_rowid; PRAGMA user_version = 1;")
            .unwrap();
        hits
    };
    assert_eq!(roadmap_before.len(), 3);
    assert_eq!(korean_before.len(), 1);

    let mut storage = GoogleStorage::open(&db_path).unwrap();
    assert_eq!(storage.schema_version().unwrap(), 2);
    assert_eq!(
        storage.search_fts("roadmap", None, 10).unwrap(),
        roadmap_before
    );
    assert_eq!(storage.search_fts("일정", None, 10).unwrap(), korean_before);

    // Rows carried over from v1 are replaced and deleted in place, never duplicated.
    storage
        .upsert_fts_entry("sheet-1", "spreadsheet", "Roadmap sheet", "renamed numbers")
        .unwrap();
    storage
        .upsert_doc_snapshot(&snapshot(
            "doc-a",
            "",
            "Roadmap review",
            "Quarterly roadmap v2",
        ))
        .unwrap();
    assert_eq!(storage.search_fts("roadmap", None, 10).unwrap().len(), 3);
    storage.delete_fts_entry("sheet-1", "spreadsheet").unwrap();
    assert_eq!(storage.search_fts("roadmap", None, 10).unwrap().len(), 2);
}

#[test]
fn drive_files_batch_indexes_titles_only_for_docs_without_snapshots() {
    let mut storage = GoogleStorage::open_in_memory().unwrap();
    storage
        .upsert_doc_snapshot(&snapshot("doc-1", "", "Synced plan", "full synced body"))
        .unwrap();
    let file = |file_id: &str, name: &str| CachedDriveFile {
        file_id: file_id.to_string(),
        name: name.to_string(),
        mime_type: "application/vnd.google-apps.document".to_string(),
        parent_id: None,
        modified_time: None,
        web_view_link: None,
        owners_json: "[]".to_string(),
        starred: false,
        trashed: false,
        updated_at: 1_700_000_000,
    };
    let batch = [file("doc-1", "Synced plan"), file("doc-2", "Listed only")];
    storage.upsert_drive_files_batch(&batch).unwrap();
    storage.upsert_drive_files_batch(&batch).unwrap();

    assert_eq!(storage.count_drive_files(false).unwrap(), 2);
    let body_hits = storage.search_fts("synced body", None, 10).unwrap();
    assert_eq!(body_hits.len(), 1);
    assert_eq!(body_hits[0].resource_id, "doc-1");
    let title_hits = storage.search_fts("Listed", None, 10).unwrap();
    assert_eq!(title_hits.len(), 1);
    assert_eq!(title_hits[0].resource_id, "doc-2");
}
