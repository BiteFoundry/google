//! Shared SQLite WAL + 4-reader pool + FTS5 (`trigram` → `unicode61`) local cache storage
//! backed by [`bitefoundry_sqlite`], with automatic CJK / short-query `LIKE` fallback.

use std::path::Path;

use bitefoundry_sqlite::{
    build_contextual_snippet, build_fts5_query, ensure_fts5_table, escape_like, run_migrations,
    should_use_like_fallback, user_version, ReadConnGuard, SqlitePool,
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

use crate::error::{GoogleError, Result};

pub use bitefoundry_sqlite::{contains_cjk, FtsTokenizer};

/// Current centralized SQLite schema version (`PRAGMA user_version`).
pub const SCHEMA_VERSION: i64 = 2;

const MIGRATION_V1_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS drive_files (
    file_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    mime_type TEXT NOT NULL,
    parent_id TEXT,
    modified_time TEXT,
    web_view_link TEXT,
    owners_json TEXT NOT NULL DEFAULT '[]',
    starred INTEGER NOT NULL DEFAULT 0,
    trashed INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS doc_snapshots (
    doc_id TEXT NOT NULL,
    tab_id TEXT NOT NULL DEFAULT '',
    title TEXT NOT NULL,
    revision_id TEXT NOT NULL,
    markdown TEXT NOT NULL,
    sections_json TEXT NOT NULL,
    comments_json TEXT NOT NULL DEFAULT '[]',
    char_count INTEGER NOT NULL,
    synced_at INTEGER NOT NULL,
    PRIMARY KEY (doc_id, tab_id)
);

CREATE TABLE IF NOT EXISTS sheet_tabs (
    spreadsheet_id TEXT NOT NULL,
    gid INTEGER NOT NULL,
    title TEXT NOT NULL,
    row_count INTEGER NOT NULL DEFAULT 0,
    col_count INTEGER NOT NULL DEFAULT 0,
    synced_at INTEGER NOT NULL,
    PRIMARY KEY (spreadsheet_id, gid)
);
"#;

/// v2: stable `drive_fts` rowid per `(resource_id, resource_kind)` so replacements delete by rowid;
/// existing FTS rows keep their rowids.
const MIGRATION_V2_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS drive_fts_rowid (
    resource_id TEXT NOT NULL,
    resource_kind TEXT NOT NULL,
    fts_rowid INTEGER PRIMARY KEY,
    UNIQUE(resource_id, resource_kind)
);
INSERT OR IGNORE INTO drive_fts_rowid (resource_id, resource_kind, fts_rowid)
SELECT resource_id, resource_kind, rowid FROM drive_fts;
"#;

const DRIVE_FTS_COLUMNS: &[&str] = &[
    "resource_id UNINDEXED",
    "resource_kind UNINDEXED",
    "title",
    "body",
];

/// Row in the shared `drive_files` cache table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedDriveFile {
    pub file_id: String,
    pub name: String,
    pub mime_type: String,
    pub parent_id: Option<String>,
    pub modified_time: Option<String>,
    pub web_view_link: Option<String>,
    pub owners_json: String,
    pub starred: bool,
    pub trashed: bool,
    pub updated_at: i64,
}

/// Row in the shared `doc_snapshots` cache table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedDocSnapshot {
    pub doc_id: String,
    pub tab_id: String,
    pub title: String,
    pub revision_id: String,
    pub markdown: String,
    pub sections_json: String,
    pub comments_json: String,
    pub char_count: i64,
    pub synced_at: i64,
}

/// Row in the shared `sheet_tabs` cache table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedSheetTab {
    pub spreadsheet_id: String,
    pub gid: i64,
    pub title: String,
    pub row_count: i64,
    pub col_count: i64,
    pub synced_at: i64,
}

/// Search match returned by [`GoogleStorage::search_fts`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub resource_id: String,
    pub resource_kind: String,
    pub title: String,
    pub snippet: String,
    /// `true` when the result came from the automatic CJK / short-query `LIKE` fallback.
    pub used_fallback_like: bool,
}

/// Local SQLite cache for `gdocs`, `gsheets`, and `gdrive`, backed by
/// [`bitefoundry_sqlite::SqlitePool`].
#[derive(Debug, Clone)]
pub struct GoogleStorage {
    pool: SqlitePool,
    fts_tokenizer: FtsTokenizer,
}

impl GoogleStorage {
    /// Opens or creates a SQLite cache database at `path` and applies migrations.
    pub fn open(path: &Path) -> Result<Self> {
        let open = || Self::init_pool(SqlitePool::open(path)?);
        match open() {
            Err(err) if bitefoundry_sqlite::is_corruption_error(&err) && path.exists() => {
                match bitefoundry_sqlite::quarantine_corrupt_db(path) {
                    Ok(backup) => {
                        eprintln!("Quarantined corrupt SQLite cache at {backup:?}; reopening.");
                        open()
                    }
                    Err(_) => Err(err),
                }
            }
            result => result,
        }
        .map_err(Self::open_error)
    }

    /// Opens an isolated in-memory SQLite database (useful for tests and `--demo` mode).
    pub fn open_in_memory() -> Result<Self> {
        SqlitePool::open_in_memory()
            .and_then(Self::init_pool)
            .map_err(Self::open_error)
    }

    fn open_error(err: anyhow::Error) -> GoogleError {
        err.downcast::<GoogleError>()
            .unwrap_or_else(|err| GoogleError::Config(format!("{err:#}")))
    }

    fn init_pool(pool: SqlitePool) -> anyhow::Result<Self> {
        let fts_tokenizer = {
            let mut conn = pool.write_conn();
            let tokenizer = ensure_fts5_table(&conn, "drive_fts", DRIVE_FTS_COLUMNS, None, None)
                .map_err(GoogleError::from)?;
            run_migrations(
                &mut conn,
                &[
                    (1, |tx| Ok(tx.execute_batch(MIGRATION_V1_SQL)?)),
                    (2, |tx| Ok(tx.execute_batch(MIGRATION_V2_SQL)?)),
                ],
            )?;
            tokenizer
        };
        Ok(Self {
            pool,
            fts_tokenizer,
        })
    }

    fn read_conn(&self) -> Result<ReadConnGuard<'_>> {
        self.pool
            .read_conn()
            .map_err(|err| GoogleError::Config(err.to_string()))
    }

    /// Returns the underlying [`SqlitePool`].
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Returns the active [`FtsTokenizer`] configured on `drive_fts`.
    pub fn fts_tokenizer(&self) -> FtsTokenizer {
        self.fts_tokenizer
    }

    /// Runs `PRAGMA optimize` and `PRAGMA shrink_memory` across the pool.
    pub fn shrink_memory(&self) -> Result<()> {
        self.pool
            .shrink_memory()
            .map_err(|err| GoogleError::Config(err.to_string()))
    }

    /// Returns the database's current `PRAGMA user_version`.
    pub fn schema_version(&self) -> Result<i64> {
        let conn = self.read_conn()?;
        Ok(user_version(&conn)?)
    }

    /// Returns the active SQLite `PRAGMA journal_mode` string.
    pub fn journal_mode(&self) -> Result<String> {
        let conn = self.read_conn()?;
        Ok(conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?)
    }

    /// Inserts or updates a row in `drive_files`.
    pub fn upsert_drive_file(&self, file: &CachedDriveFile) -> Result<()> {
        upsert_drive_file_row(&self.pool.write_conn(), file)?;
        Ok(())
    }

    /// Upserts `drive_files` rows in one `BEGIN IMMEDIATE` transaction and indexes each title
    /// in `drive_fts` as a `document` while no snapshot of it is cached yet.
    pub fn upsert_drive_files_batch(&mut self, files: &[CachedDriveFile]) -> Result<()> {
        let mut conn = self.pool.write_conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for file in files {
            upsert_drive_file_row(&tx, file)?;
            let has_snapshot: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM doc_snapshots WHERE doc_id = ?1 AND tab_id = ?2)",
                params![file.file_id, ""],
                |r| r.get(0),
            )?;
            if !has_snapshot {
                replace_fts_row(&tx, &file.file_id, "document", &file.name, "")?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Fetches a cached `drive_files` entry by `file_id`.
    pub fn get_drive_file(&self, file_id: &str) -> Result<Option<CachedDriveFile>> {
        let conn = self.read_conn()?;
        let row = conn
            .query_row(
                "SELECT file_id, name, mime_type, parent_id, modified_time,
                        web_view_link, owners_json, starred, trashed, updated_at
                 FROM drive_files WHERE file_id = ?1",
                params![file_id],
                |r| {
                    Ok(CachedDriveFile {
                        file_id: r.get(0)?,
                        name: r.get(1)?,
                        mime_type: r.get(2)?,
                        parent_id: r.get(3)?,
                        modified_time: r.get(4)?,
                        web_view_link: r.get(5)?,
                        owners_json: r.get(6)?,
                        starred: r.get::<_, i64>(7)? != 0,
                        trashed: r.get::<_, i64>(8)? != 0,
                        updated_at: r.get(9)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    /// Lists cached `drive_files`, optionally filtered by `mime_type`, ordered by `updated_at` desc.
    pub fn list_drive_files(
        &self,
        mime_type: Option<&str>,
        include_trashed: bool,
        limit: usize,
    ) -> Result<Vec<CachedDriveFile>> {
        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT file_id, name, mime_type, parent_id, modified_time,
                    web_view_link, owners_json, starred, trashed, updated_at
             FROM drive_files
             WHERE (?1 IS NULL OR mime_type = ?1)
               AND (?2 = 1 OR trashed = 0)
             ORDER BY COALESCE(modified_time, '') DESC, updated_at DESC
             LIMIT ?3",
        )?;
        let rows = stmt.query_map(
            params![mime_type, i64::from(include_trashed), limit_i64],
            |r| {
                Ok(CachedDriveFile {
                    file_id: r.get(0)?,
                    name: r.get(1)?,
                    mime_type: r.get(2)?,
                    parent_id: r.get(3)?,
                    modified_time: r.get(4)?,
                    web_view_link: r.get(5)?,
                    owners_json: r.get(6)?,
                    starred: r.get::<_, i64>(7)? != 0,
                    trashed: r.get::<_, i64>(8)? != 0,
                    updated_at: r.get(9)?,
                })
            },
        )?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    /// Upserts a `doc_snapshots` entry and refreshes its `drive_fts` index atomically.
    pub fn upsert_doc_snapshot(&mut self, snap: &CachedDocSnapshot) -> Result<()> {
        let mut conn = self.pool.write_conn();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO doc_snapshots (
                doc_id, tab_id, title, revision_id, markdown,
                sections_json, comments_json, char_count, synced_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(doc_id, tab_id) DO UPDATE SET
                title = excluded.title,
                revision_id = excluded.revision_id,
                markdown = excluded.markdown,
                sections_json = excluded.sections_json,
                comments_json = excluded.comments_json,
                char_count = excluded.char_count,
                synced_at = excluded.synced_at",
            params![
                snap.doc_id,
                snap.tab_id,
                snap.title,
                snap.revision_id,
                snap.markdown,
                snap.sections_json,
                snap.comments_json,
                snap.char_count,
                snap.synced_at,
            ],
        )?;

        let resource_id = if snap.tab_id.is_empty() {
            snap.doc_id.clone()
        } else {
            format!("{}#{}", snap.doc_id, snap.tab_id)
        };
        replace_fts_row(&tx, &resource_id, "document", &snap.title, &snap.markdown)?;
        tx.commit()?;
        Ok(())
    }

    /// Fetches a cached `doc_snapshots` entry by `(doc_id, tab_id)`.
    pub fn get_doc_snapshot(
        &self,
        doc_id: &str,
        tab_id: &str,
    ) -> Result<Option<CachedDocSnapshot>> {
        let conn = self.read_conn()?;
        let row = conn
            .query_row(
                "SELECT doc_id, tab_id, title, revision_id, markdown,
                        sections_json, comments_json, char_count, synced_at
                 FROM doc_snapshots
                 WHERE doc_id = ?1 AND tab_id = ?2",
                params![doc_id, tab_id],
                |r| {
                    Ok(CachedDocSnapshot {
                        doc_id: r.get(0)?,
                        tab_id: r.get(1)?,
                        title: r.get(2)?,
                        revision_id: r.get(3)?,
                        markdown: r.get(4)?,
                        sections_json: r.get(5)?,
                        comments_json: r.get(6)?,
                        char_count: r.get(7)?,
                        synced_at: r.get(8)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    /// Counts cached `doc_snapshots` rows.
    pub fn count_doc_snapshots(&self) -> Result<usize> {
        let conn = self.read_conn()?;
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM doc_snapshots", [], |r| r.get(0))?;
        Ok(usize::try_from(count).unwrap_or_default())
    }

    /// Counts cached `drive_files` rows (trashed files only when `include_trashed`).
    pub fn count_drive_files(&self, include_trashed: bool) -> Result<usize> {
        let conn = self.read_conn()?;
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM drive_files WHERE (?1 = 1 OR trashed = 0)",
            params![i64::from(include_trashed)],
            |r| r.get(0),
        )?;
        Ok(usize::try_from(count).unwrap_or_default())
    }

    /// Lists cached `doc_snapshots` ordered by `synced_at` descending.
    pub fn list_doc_snapshots(&self, limit: usize) -> Result<Vec<CachedDocSnapshot>> {
        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT doc_id, tab_id, title, revision_id, markdown,
                    sections_json, comments_json, char_count, synced_at
             FROM doc_snapshots
             ORDER BY synced_at DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit_i64], |r| {
            Ok(CachedDocSnapshot {
                doc_id: r.get(0)?,
                tab_id: r.get(1)?,
                title: r.get(2)?,
                revision_id: r.get(3)?,
                markdown: r.get(4)?,
                sections_json: r.get(5)?,
                comments_json: r.get(6)?,
                char_count: r.get(7)?,
                synced_at: r.get(8)?,
            })
        })?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    /// Upserts a row in `sheet_tabs`.
    pub fn upsert_sheet_tab(&self, tab: &CachedSheetTab) -> Result<()> {
        let conn = self.pool.write_conn();
        conn.execute(
            "INSERT INTO sheet_tabs (
                spreadsheet_id, gid, title, row_count, col_count, synced_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(spreadsheet_id, gid) DO UPDATE SET
                title = excluded.title,
                row_count = excluded.row_count,
                col_count = excluded.col_count,
                synced_at = excluded.synced_at",
            params![
                tab.spreadsheet_id,
                tab.gid,
                tab.title,
                tab.row_count,
                tab.col_count,
                tab.synced_at,
            ],
        )?;
        Ok(())
    }

    /// Lists all cached tabs for a spreadsheet ordered by `gid`.
    pub fn list_sheet_tabs(&self, spreadsheet_id: &str) -> Result<Vec<CachedSheetTab>> {
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT spreadsheet_id, gid, title, row_count, col_count, synced_at
             FROM sheet_tabs
             WHERE spreadsheet_id = ?1
             ORDER BY gid ASC",
        )?;
        let rows = stmt.query_map(params![spreadsheet_id], |r| {
            Ok(CachedSheetTab {
                spreadsheet_id: r.get(0)?,
                gid: r.get(1)?,
                title: r.get(2)?,
                row_count: r.get(3)?,
                col_count: r.get(4)?,
                synced_at: r.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    /// Inserts or replaces an arbitrary entry in `drive_fts`.
    pub fn upsert_fts_entry(
        &mut self,
        resource_id: &str,
        resource_kind: &str,
        title: &str,
        body: &str,
    ) -> Result<()> {
        let mut conn = self.pool.write_conn();
        let tx = conn.transaction()?;
        replace_fts_row(&tx, resource_id, resource_kind, title, body)?;
        tx.commit()?;
        Ok(())
    }

    /// Removes an entry from `drive_fts`.
    pub fn delete_fts_entry(&self, resource_id: &str, resource_kind: &str) -> Result<()> {
        let conn = self.pool.write_conn();
        conn.execute(
            "DELETE FROM drive_fts WHERE rowid = (SELECT fts_rowid FROM drive_fts_rowid
             WHERE resource_id = ?1 AND resource_kind = ?2)",
            params![resource_id, resource_kind],
        )?;
        Ok(())
    }

    /// Searches `drive_fts` with automatic `LIKE ... ESCAPE '\'` fallback for short queries,
    /// `LIKE`-special wildcard characters, or CJK queries returning zero FTS5 hits.
    pub fn search_fts(
        &self,
        query: &str,
        kind_filter: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        let trimmed = query.trim();
        if trimmed.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }

        if should_use_like_fallback(trimmed, self.fts_tokenizer) || has_like_special_chars(trimmed)
        {
            return self.search_like_fallback(trimmed, kind_filter, limit);
        }

        let fts_hits = self.search_fts5_only(trimmed, kind_filter, limit)?;
        if !fts_hits.is_empty() {
            return Ok(fts_hits);
        }

        if contains_cjk(trimmed) {
            return self.search_like_fallback(trimmed, kind_filter, limit);
        }

        Ok(Vec::new())
    }

    fn search_fts5_only(
        &self,
        query: &str,
        kind_filter: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        let Some(fts_query) = build_fts5_query(query) else {
            return Ok(Vec::new());
        };
        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT resource_id, resource_kind, title,
                    snippet(drive_fts, 3, '[', ']', '...', 18)
             FROM drive_fts
             WHERE drive_fts MATCH ?1
               AND (?2 IS NULL OR resource_kind = ?2)
             ORDER BY bm25(drive_fts) ASC
             LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![fts_query, kind_filter, limit_i64], |r| {
            Ok(SearchHit {
                resource_id: r.get(0)?,
                resource_kind: r.get(1)?,
                title: r.get(2)?,
                snippet: r.get(3)?,
                used_fallback_like: false,
            })
        })?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }

    fn search_like_fallback(
        &self,
        query: &str,
        kind_filter: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        let escaped = escape_like(query);
        let pattern = format!("%{escaped}%");
        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare(
            "SELECT resource_id, resource_kind, title, body
             FROM drive_fts
             WHERE (title LIKE ?1 ESCAPE '\\' OR body LIKE ?1 ESCAPE '\\')
               AND (?2 IS NULL OR resource_kind = ?2)
             LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![pattern, kind_filter, limit_i64], |r| {
            let body: String = r.get(3)?;
            Ok(SearchHit {
                resource_id: r.get(0)?,
                resource_kind: r.get(1)?,
                title: r.get(2)?,
                snippet: build_contextual_snippet(&body, query, 120),
                used_fallback_like: true,
            })
        })?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        Ok(out)
    }
}

fn upsert_drive_file_row(conn: &Connection, file: &CachedDriveFile) -> rusqlite::Result<usize> {
    conn.execute(
        "INSERT INTO drive_files (
            file_id, name, mime_type, parent_id, modified_time,
            web_view_link, owners_json, starred, trashed, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(file_id) DO UPDATE SET
            name = excluded.name,
            mime_type = excluded.mime_type,
            parent_id = excluded.parent_id,
            modified_time = excluded.modified_time,
            web_view_link = excluded.web_view_link,
            owners_json = excluded.owners_json,
            starred = excluded.starred,
            trashed = excluded.trashed,
            updated_at = excluded.updated_at",
        params![
            file.file_id,
            file.name,
            file.mime_type,
            file.parent_id,
            file.modified_time,
            file.web_view_link,
            file.owners_json,
            i64::from(file.starred),
            i64::from(file.trashed),
            file.updated_at,
        ],
    )
}

/// Replaces the `drive_fts` row of `(resource_id, resource_kind)` by its stable rowid.
fn replace_fts_row(
    conn: &Connection,
    resource_id: &str,
    resource_kind: &str,
    title: &str,
    body: &str,
) -> rusqlite::Result<()> {
    let rowid: i64 = conn.query_row(
        "INSERT INTO drive_fts_rowid (resource_id, resource_kind) VALUES (?1, ?2)
         ON CONFLICT(resource_id, resource_kind) DO UPDATE SET resource_kind = excluded.resource_kind
         RETURNING fts_rowid",
        params![resource_id, resource_kind],
        |r| r.get(0),
    )?;
    conn.execute("DELETE FROM drive_fts WHERE rowid = ?1", params![rowid])?;
    conn.execute(
        "INSERT INTO drive_fts (rowid, resource_id, resource_kind, title, body)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![rowid, resource_id, resource_kind, title, body],
    )?;
    Ok(())
}

fn has_like_special_chars(s: &str) -> bool {
    s.contains('%') || s.contains('_') || s.contains('\\')
}
