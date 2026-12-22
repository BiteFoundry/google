//! Pending TUI side-effect dispatch (OSC 52, browser open, theme save, `$EDITOR`, async Drive I/O).

use std::io::{self, Write};
use std::path::Path;

use bitefoundry_tui_chrome::{
    edit_text_in_external_editor, run_with_suspended_tui, EventReader, TerminalGuard,
};
use gdocs_core::{GdocsService, ParseOptions};
use google_core::GoogleConfig;

use super::TuiTerminal;
use crate::state::{build_edit_confirm, OverlayState, PendingDocEdit, TuiState};

/// Terminal handles required when suspending the TUI for `$EDITOR`.
pub(super) struct TerminalContext<'a> {
    pub terminal: &'a mut TuiTerminal,
    pub guard: &'a mut TerminalGuard,
    pub event_reader: &'a EventReader,
}

/// Processes pending side effects queued on `state`.
///
/// Returns `true` when the main loop should `continue` immediately to repaint before waiting.
pub(super) async fn dispatch_side_effects(
    state: &mut TuiState,
    service: Option<&GdocsService>,
    config_dir: Option<&Path>,
    term: &mut TerminalContext<'_>,
    dirty: &mut bool,
) -> bool {
    flush_immediate_effects(state, config_dir, dirty);

    if state.pending_external_edit {
        state.pending_external_edit = false;
        handle_external_edit(state, term);
        *dirty = true;
        return true;
    }
    if let Some(edit) = state.pending_push_edit.take() {
        handle_push_edit(state, service, edit).await;
        *dirty = true;
        return true;
    }
    if state.pending_refresh {
        state.pending_refresh = false;
        handle_workspace_refresh(state, service).await;
        *dirty = true;
        return true;
    }
    if let Some((doc_id, tab_id)) = state.pending_doc_load.take() {
        if let Some(svc) = service {
            handle_doc_load(state, svc, doc_id, tab_id).await;
            *dirty = true;
            return true;
        }
    }
    if let Some(query) = state.pending_search_query.take() {
        if let Some(svc) = service {
            handle_search_query(state, svc, &query, dirty).await;
        }
    }
    false
}

fn flush_immediate_effects(state: &mut TuiState, config_dir: Option<&Path>, dirty: &mut bool) {
    if let Some(osc52) = state.pending_osc52.take() {
        let mut stdout = io::stdout();
        let _ = stdout.write_all(osc52.as_bytes());
        let _ = stdout.flush();
    }
    if let Some(url) = state.pending_open_url.take() {
        if !bitefoundry_runtime::is_openable_url(&url) {
            state.toast = Some("Cannot open link: expected an HTTP, HTTPS, or mailto URL".into());
            *dirty = true;
        } else if let Err(err) = open::that(url.trim()) {
            state.toast = Some(format!("Cannot open link: {err}"));
            *dirty = true;
        }
    }
    if let Some(theme_id) = state.pending_theme_save.take() {
        if let Some(dir) = config_dir {
            if let Err(err) = GoogleConfig::load(dir).and_then(|mut cfg| {
                cfg.theme = theme_id;
                cfg.save(dir)
            }) {
                state.toast = Some(format!("Could not save theme: {err}"));
                *dirty = true;
            }
        }
    }
}

fn handle_external_edit(state: &mut TuiState, term: &mut TerminalContext<'_>) {
    if state.is_edit_read_only() {
        state.toast =
            Some("Read-only mode: sign in and disable --read-only to edit in $EDITOR".to_string());
        return;
    }
    let Some(seed) = state
        .pending_confirm
        .as_ref()
        .map(|c| &c.edit.updated_markdown)
        .or_else(|| state.active_doc.as_ref().map(|doc| &doc.markdown))
    else {
        return;
    };
    match run_with_suspended_tui(term.terminal, term.guard, Some(term.event_reader), || {
        edit_text_in_external_editor(seed, "md")
    }) {
        Ok(Some(updated)) => {
            if let Some(mut confirm) = state.pending_confirm.take() {
                confirm.edit.updated_markdown = updated;
                state.pending_confirm = Some(confirm.edit.into_confirm());
            } else if let Some(doc) = &state.active_doc {
                state.pending_confirm = Some(build_edit_confirm(doc, updated));
            }
            state.toast = None;
        }
        Ok(None) => {
            state.toast = Some("No changes in $EDITOR".to_string());
        }
        Err(err) => {
            state.toast = Some(format!("$EDITOR failed: {err}"));
        }
    }
}

async fn handle_push_edit(
    state: &mut TuiState,
    service: Option<&GdocsService>,
    edit: PendingDocEdit,
) {
    let Some(svc) = service else {
        state.pending_confirm = Some(edit.into_confirm());
        state.toast = Some("Cannot push edit: no live Google service connected".to_string());
        return;
    };
    match svc
        .replace_doc_markdown(
            &edit.doc_id,
            edit.tab_id.as_deref(),
            &edit.updated_markdown,
            Some(&edit.prev_revision_id),
            false,
        )
        .await
    {
        Ok(res) => {
            state.pending_doc_load = Some((edit.doc_id, edit.tab_id));
            state.toast = Some(format!("Pushed edit: {}", res.summary));
        }
        Err(err) => {
            state.pending_confirm = Some(edit.into_confirm());
            state.toast = Some(format!("Push failed (e to edit): {err}"));
        }
    }
}

async fn handle_workspace_refresh(state: &mut TuiState, service: Option<&GdocsService>) {
    if state.demo_mode {
        state.load_demo_workspace();
        state.toast = Some(format!("Refreshed {} docs", state.docs.len()));
        return;
    }
    let Some(svc) = service else {
        return;
    };
    let prev_doc_id = state.active_doc.as_ref().map(|d| d.doc_id.clone());
    let prev_tab_id = state.active_doc.as_ref().map(|d| d.tab_id.clone());
    match svc.list_docs(None, false, None, 50).await {
        Ok(docs) => {
            let count = docs.len();
            let next_idx = prev_doc_id
                .as_deref()
                .and_then(|id| docs.iter().position(|d| d.doc_id == id))
                .unwrap_or(0);
            let (active_doc, comments) = if let Some(target) = docs.get(next_idx) {
                let same_doc = prev_doc_id.as_deref() == Some(target.doc_id.as_str());
                let opts = ParseOptions {
                    tab: if same_doc { prev_tab_id } else { None },
                    full: true,
                    ..ParseOptions::default()
                };
                let detail = match svc.get_doc(&target.doc_id, &opts).await {
                    Ok(detail) => detail,
                    Err(err) => {
                        state.toast = Some(format!("Refresh failed: {err}"));
                        return;
                    }
                };
                let cmts = svc
                    .list_comments(&target.doc_id, false)
                    .await
                    .unwrap_or_default();
                (Some(detail), cmts)
            } else {
                (None, Vec::new())
            };
            state.docs = docs;
            state.active_doc_idx = next_idx;
            state.active_tab_idx = active_doc
                .as_ref()
                .and_then(|d| d.tabs.iter().position(|t| t.tab_id == d.tab_id))
                .unwrap_or(0);
            state.active_doc = active_doc;
            state.doc_gen += 1;
            state.comments = comments;
            state.active_section_idx = 0;
            state.outline_scroll = 0;
            state.active_comment_idx = 0;
            state.comments_scroll = 0;
            state.clamp_scrolls();
            state.toast = Some(format!("Refreshed {count} docs"));
            // Bulk cache writes are done; hand idle SQLite page cache back to the OS.
            let _ = svc.shrink_memory();
        }
        Err(err) => {
            state.toast = Some(format!("Sync failed: {err}"));
        }
    }
}

async fn handle_doc_load(
    state: &mut TuiState,
    svc: &GdocsService,
    doc_id: String,
    tab_id: Option<String>,
) {
    let opts = ParseOptions {
        tab: tab_id,
        full: true,
        ..ParseOptions::default()
    };
    match svc.get_doc(&doc_id, &opts).await {
        Ok(detail) => {
            state.active_tab_idx = detail
                .tabs
                .iter()
                .position(|t| t.tab_id == detail.tab_id)
                .unwrap_or(0);
            state.active_doc = Some(detail);
            state.doc_gen += 1;
            state.outline_scroll = 0;
            state.comments = svc.list_comments(&doc_id, false).await.unwrap_or_default();
            state.toast = None;
        }
        Err(err) => {
            state.toast = Some(format!("Load failed: {err}"));
        }
    }
}

async fn handle_search_query(
    state: &mut TuiState,
    svc: &GdocsService,
    query: &str,
    dirty: &mut bool,
) {
    if let Ok(hits) = svc.search_docs(query, false, 20).await {
        if let OverlayState::Search {
            hits: ref mut slot,
            ref mut selected,
            ..
        } = state.overlay
        {
            *slot = hits;
            *selected = 0;
            *dirty = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    #[tokio::test]
    async fn failed_push_restores_confirmation_and_waits_for_user() {
        let mut state = TuiState::new_demo("editorial-light", None);
        state.demo_mode = false;
        state.read_only = false;
        let confirm =
            build_edit_confirm(state.active_doc.as_ref().unwrap(), "recovered draft".into());
        state.pending_confirm = Some(confirm.clone());
        crate::action::confirm_pending_edit(&mut state);
        let edit = state.pending_push_edit.take().unwrap();
        state.active_doc.as_mut().unwrap().revision_id = "other revision".into();
        let service = GdocsService::new_demo(true).unwrap();
        handle_push_edit(&mut state, Some(&service), edit).await;
        assert_eq!(state.pending_confirm.as_ref(), Some(&confirm));
        assert!(!super::super::has_pending_io(&state));
        assert!(state.toast.as_deref().unwrap().contains("--read-only"));
        crate::handle_key_event(
            &mut state,
            KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE),
        );
        assert!(state.pending_external_edit);
        assert_eq!(state.pending_confirm, Some(confirm));
        assert!(state.pending_push_edit.is_none());
    }

    #[test]
    fn large_diff_shows_omission_and_both_line_counts() {
        let mut state = TuiState::new_demo("editorial-light", None);
        let doc = state.active_doc.as_mut().unwrap();
        doc.markdown = "old\n".repeat(3000);
        let updated = "new\n".repeat(3000);
        assert_eq!(
            gdocs_core::compute_unified_diff(&doc.markdown, &updated),
            "@@ large document diff omitted (before: 3000 lines, after: 3000 lines) @@\n"
        );
        let confirm = build_edit_confirm(doc, updated);
        assert_eq!(
            (confirm.edit.added_lines, confirm.edit.removed_lines),
            (0, 0)
        );
        state.pending_confirm = Some(confirm);
        let frame = crate::render_frame_text(&mut state, 120, 30);
        assert!(
            frame.contains("diff omitted (3000 -> 3000 lines)"),
            "{frame}"
        );
    }

    #[test]
    fn rejected_link_triggers_error_repaint() {
        let mut state = TuiState::new_demo("editorial-light", None);
        state.pending_open_url = Some("unsupported:link".into());
        let mut dirty = false;
        flush_immediate_effects(&mut state, None, &mut dirty);
        assert!(dirty);
        assert!(state.toast.unwrap().contains("Cannot open link"));
    }

    #[test]
    fn theme_save_failure_triggers_error_repaint() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let mut state = TuiState::new_demo("editorial-light", None);
        state.pending_theme_save = Some("editorial-dark".into());
        let mut dirty = false;
        flush_immediate_effects(&mut state, Some(file.path()), &mut dirty);
        assert!(dirty);
        assert!(state.toast.unwrap().contains("Could not save theme"));
    }

    #[tokio::test]
    async fn refresh_keeps_active_doc_when_its_tab_disappears() {
        let mut state = TuiState::new_demo("editorial-light", None);
        state.demo_mode = false;
        state.active_doc.as_mut().unwrap().tab_id = "removed-tab".into();
        let previous = state.active_doc.clone();
        let service = GdocsService::new_demo(false).unwrap();
        handle_workspace_refresh(&mut state, Some(&service)).await;
        assert_eq!(state.active_doc, previous);
        assert!(state.toast.unwrap().contains("Refresh failed"));
    }
}
