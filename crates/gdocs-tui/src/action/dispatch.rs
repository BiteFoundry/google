//! Action execution helpers for `GDOCS_ACTIONS`, pane zoom, preview scroll,
//! leader-key chords (`g` Go / `y` Yank), and external `$EDITOR` launch requests.

use bitefoundry_tui_mouse::encode_osc52_auto;
use ratatui::layout::Position;

use crate::action::{dirty, ActionOutcome};
use crate::actions_registry::GdocsActionId;
use crate::hitmap::{ButtonId, ScrollId};
use crate::state::{FocusPane, TuiState};

pub(crate) fn handle_button_click(state: &mut TuiState, btn: ButtonId) -> ActionOutcome {
    match btn {
        ButtonId::Refresh => {
            trigger_refresh(state);
            dirty()
        }
        ButtonId::OpenInBrowser => {
            trigger_open_in_browser(state);
            dirty()
        }
        ButtonId::ToggleComments => {
            toggle_comments(state);
            dirty()
        }
        ButtonId::ToggleZoom => {
            toggle_zoom(state);
            dirty()
        }
        ButtonId::OpenThemePicker => {
            state.open_theme_picker();
            dirty()
        }
        ButtonId::OpenHelp => {
            state.open_help();
            dirty()
        }
        ButtonId::OpenSearch => {
            state.open_search();
            dirty()
        }
        ButtonId::OpenCommandPalette => {
            state.open_command_palette();
            dirty()
        }
        ButtonId::LaunchDemo => {
            state.load_demo_workspace();
            state.toast = Some("Interactive demo loaded".to_string());
            dirty()
        }
        ButtonId::ToggleMouse => toggle_mouse_capture(state),
    }
}

pub(crate) fn execute_action(state: &mut TuiState, action: GdocsActionId) -> ActionOutcome {
    match action {
        GdocsActionId::Search => {
            state.open_search();
            dirty()
        }
        GdocsActionId::CommandPalette => {
            state.open_command_palette();
            dirty()
        }
        GdocsActionId::OpenInBrowser => {
            trigger_open_in_browser(state);
            dirty()
        }
        GdocsActionId::ToggleComments => {
            toggle_comments(state);
            dirty()
        }
        GdocsActionId::Quit => {
            state.should_quit = true;
            dirty()
        }
        GdocsActionId::ToggleZoom => {
            toggle_zoom(state);
            dirty()
        }
        GdocsActionId::EditExternal => {
            trigger_external_edit(state);
            dirty()
        }
        GdocsActionId::Refresh => {
            trigger_refresh(state);
            dirty()
        }
        GdocsActionId::OpenThemePicker => {
            state.open_theme_picker();
            dirty()
        }
        GdocsActionId::OpenHelp => {
            state.open_help();
            dirty()
        }
        GdocsActionId::NextTab => {
            cycle_tab(state, 1);
            dirty()
        }
        GdocsActionId::PrevTab => {
            cycle_tab(state, -1);
            dirty()
        }
        GdocsActionId::CycleFocus => {
            state.focus = state
                .focus
                .next(state.show_comments, state.metrics.narrow_mode);
            if state.zoomed_pane.is_some() {
                state.zoomed_pane = Some(state.focus);
            }
            dirty()
        }
        GdocsActionId::PreviewScrollDown => {
            scroll_preview(state, 3);
            dirty()
        }
        GdocsActionId::PreviewScrollUp => {
            scroll_preview(state, -3);
            dirty()
        }
        GdocsActionId::HalfPageDown => {
            scroll_half_page(state, true);
            dirty()
        }
        GdocsActionId::HalfPageUp => {
            scroll_half_page(state, false);
            dirty()
        }
        GdocsActionId::JumpBottom => {
            scroll_focused_edge(state, false);
            dirty()
        }
        GdocsActionId::ResetPaneWidths => {
            state.left_width_override = None;
            state.right_width_override = None;
            state.toast = Some("Reset pane widths".to_string());
            dirty()
        }
        GdocsActionId::ToggleMouseCapture => toggle_mouse_capture(state),
        GdocsActionId::GoDocs => {
            focus_pane(state, FocusPane::Docs);
            dirty()
        }
        GdocsActionId::GoOutline => {
            focus_pane(state, FocusPane::Outline);
            dirty()
        }
        GdocsActionId::GoReader => {
            focus_pane(state, FocusPane::Reader);
            dirty()
        }
        GdocsActionId::GoComments => {
            if !state.show_comments {
                state.show_comments = true;
            }
            focus_pane(state, FocusPane::Comments);
            dirty()
        }
        GdocsActionId::GoTop => {
            scroll_focused_edge(state, true);
            dirty()
        }
        GdocsActionId::YankUrl => yank_active_doc_url(state),
        GdocsActionId::YankMarkdown => yank_active_doc_markdown(state),
        GdocsActionId::YankDocId => yank_active_doc_id(state),
    }
}

pub(crate) fn focus_pane(state: &mut TuiState, pane: FocusPane) {
    state.focus = pane;
    if state.zoomed_pane.is_some() {
        state.zoomed_pane = Some(pane);
    }
}

pub(crate) fn toggle_zoom(state: &mut TuiState) {
    if state.zoomed_pane.is_some() {
        state.zoomed_pane = None;
        state.toast = Some("Pane unzoomed".to_string());
    } else {
        state.zoomed_pane = Some(state.focus);
        let name = match state.focus {
            FocusPane::Docs => "Documents",
            FocusPane::Outline => "Outline",
            FocusPane::Reader => "Reader",
            FocusPane::Comments => "Comments",
        };
        state.toast = Some(format!("Zoomed {name} (z or Esc to restore)"));
    }
}

pub(crate) fn trigger_external_edit(state: &mut TuiState) {
    if state.active_doc.is_none() {
        state.toast = Some("No active document to edit".to_string());
        return;
    }
    if state.is_edit_read_only() {
        state.toast =
            Some("Read-only mode: sign in and disable --read-only to edit in $EDITOR".to_string());
        return;
    }
    state.pending_external_edit = true;
    state.toast = Some("Opening in $EDITOR…".to_string());
}

pub(crate) fn trigger_refresh(state: &mut TuiState) {
    state.pending_refresh = true;
    state.toast = Some("Refreshing…".to_string());
}

pub(crate) fn trigger_open_in_browser(state: &mut TuiState) {
    if let Some(doc) = state.active_doc.as_ref() {
        let url = doc.web_view_link.trim();
        if !url.is_empty() {
            state.pending_open_url = Some(url.to_string());
            state.toast = Some(format!("Opening {}", doc.title));
        } else {
            state.toast = Some("No browser URL available for this document".to_string());
        }
    } else {
        state.toast = Some("No active document to open".to_string());
    }
}

pub(crate) fn toggle_mouse_capture(state: &mut TuiState) -> ActionOutcome {
    let enabled = state.hover.toggle_capture();
    state.toast = Some(if enabled {
        "Mouse capture ON".to_string()
    } else {
        "Mouse capture OFF (native terminal selection)".to_string()
    });
    ActionOutcome {
        dirty: true,
        toggle_mouse_capture: Some(enabled),
        copied_text: None,
    }
}

pub(crate) fn toggle_comments(state: &mut TuiState) {
    state.show_comments = !state.show_comments;
    if state.show_comments && state.metrics.narrow_mode {
        focus_pane(state, FocusPane::Comments);
    } else if !state.show_comments && state.focus == FocusPane::Comments {
        state.focus = FocusPane::Reader;
        if state.zoomed_pane == Some(FocusPane::Comments) {
            state.zoomed_pane = None;
        }
    }
}

pub(crate) fn cycle_tab(state: &mut TuiState, delta: isize) {
    let tab_count = state.active_doc.as_ref().map_or(0, |d| d.tabs.len());
    if tab_count <= 1 {
        return;
    }
    let cur = state.active_tab_idx as isize;
    let next = (cur + delta).rem_euclid(tab_count as isize) as usize;
    state.select_tab(next);
}

pub(crate) fn scroll_preview(state: &mut TuiState, delta: isize) {
    match state.focus {
        FocusPane::Docs | FocusPane::Outline | FocusPane::Reader => {
            adjust_scroll(state, ScrollId::Reader, delta);
        }
        FocusPane::Comments => {
            adjust_scroll(state, ScrollId::Comments, delta);
        }
    }
}

pub(crate) fn scroll_half_page(state: &mut TuiState, down: bool) {
    let (id, viewport_h) = match state.focus {
        FocusPane::Comments => (ScrollId::Comments, state.metrics.comments_viewport_rows),
        FocusPane::Docs | FocusPane::Outline | FocusPane::Reader => {
            (ScrollId::Reader, state.metrics.reader_viewport_rows)
        }
    };
    let step = (viewport_h / 2).max(1) as isize;
    let delta = if down { step } else { -step };
    adjust_scroll(state, id, delta);
}

pub(crate) fn move_focused(state: &mut TuiState, delta: isize) {
    match state.focus {
        FocusPane::Docs => {
            if state.docs.is_empty() {
                return;
            }
            let next = (state.active_doc_idx as isize + delta)
                .clamp(0, (state.docs.len() - 1) as isize) as usize;
            if next != state.active_doc_idx {
                state.select_doc(next);
            }
        }
        FocusPane::Outline => {
            let count = state.active_doc.as_ref().map_or(0, |d| d.sections.len());
            if count == 0 {
                return;
            }
            let next =
                (state.active_section_idx as isize + delta).clamp(0, (count - 1) as isize) as usize;
            state.jump_to_section(next);
        }
        FocusPane::Reader => adjust_scroll(state, ScrollId::Reader, delta),
        FocusPane::Comments => adjust_scroll(state, ScrollId::Comments, delta),
    }
}

pub(crate) fn scroll_focused_edge(state: &mut TuiState, top: bool) {
    match state.focus {
        FocusPane::Reader => {
            state.reader_scroll = if top { 0 } else { usize::MAX };
            state.clamp_scrolls();
        }
        FocusPane::Comments => {
            state.comments_scroll = if top { 0 } else { usize::MAX };
            state.clamp_scrolls();
        }
        FocusPane::Docs => {
            if !state.docs.is_empty() {
                let idx = if top { 0 } else { state.docs.len() - 1 };
                state.select_doc(idx);
            }
        }
        FocusPane::Outline => {
            let count = state.active_doc.as_ref().map_or(0, |d| d.sections.len());
            if count > 0 {
                state.jump_to_section(if top { 0 } else { count - 1 });
            }
        }
    }
}

pub(crate) fn activate_focused(state: &mut TuiState) {
    match state.focus {
        FocusPane::Docs => state.select_doc(state.active_doc_idx),
        FocusPane::Outline => state.jump_to_section(state.active_section_idx),
        FocusPane::Reader | FocusPane::Comments => {}
    }
}

pub(crate) fn scroll_at_position(state: &mut TuiState, pos: Position, delta: isize) {
    if state.metrics.comments_area.contains(pos) {
        adjust_scroll(state, ScrollId::Comments, delta);
    } else if state.metrics.outline_area.contains(pos) {
        adjust_scroll(state, ScrollId::Outline, delta);
    } else if state.metrics.left_area.contains(pos) {
        adjust_scroll(state, ScrollId::Docs, delta);
    } else {
        adjust_scroll(state, ScrollId::Reader, delta);
    }
}

pub(crate) fn adjust_scroll(state: &mut TuiState, id: ScrollId, delta: isize) {
    let cur = match id {
        ScrollId::Docs => state.docs_scroll,
        ScrollId::Outline => state.outline_scroll,
        ScrollId::Reader => state.reader_scroll,
        ScrollId::Comments => state.comments_scroll,
    };
    let next = if delta < 0 {
        cur.saturating_sub(delta.unsigned_abs())
    } else {
        cur.saturating_add(delta as usize)
    };
    set_scroll(state, id, next);
}

pub(crate) fn set_scroll(state: &mut TuiState, id: ScrollId, offset: usize) {
    match id {
        ScrollId::Docs => state.docs_scroll = offset,
        ScrollId::Outline => state.outline_scroll = offset,
        ScrollId::Reader => state.reader_scroll = offset,
        ScrollId::Comments => state.comments_scroll = offset,
    }
    state.clamp_scrolls();
}

pub(crate) fn open_doc_by_id(state: &mut TuiState, doc_id: &str) {
    if let Some(idx) = state.docs.iter().position(|d| d.doc_id == doc_id) {
        state.select_doc(idx);
    } else if !state.demo_mode {
        state.pending_doc_load = Some((doc_id.to_string(), None));
    }
}

/// Copies the committed reader drag selection (clipboard + OSC 52 + toast), keeping it highlighted.
pub(crate) fn copy_selection(state: &mut TuiState) -> ActionOutcome {
    let Some(text) = state.drag_selection.selected_text() else {
        state.toast = Some("Selection is empty".to_string());
        return dirty();
    };
    let chars = text.chars().count();
    copy_text_outcome(state, text, format!("Copied {chars} chars"))
}

fn copy_text_outcome(state: &mut TuiState, text: String, toast: String) -> ActionOutcome {
    state.pending_osc52 = Some(encode_osc52_auto(&text));
    state.toast = Some(toast);
    ActionOutcome {
        dirty: true,
        toggle_mouse_capture: None,
        copied_text: Some(text),
    }
}

fn yank_active_doc_url(state: &mut TuiState) -> ActionOutcome {
    let Some(url) = state
        .active_doc
        .as_ref()
        .map(|d| d.web_view_link.trim().to_string())
        .filter(|u| !u.is_empty())
    else {
        state.toast = Some("No URL available to copy".to_string());
        return dirty();
    };
    copy_text_outcome(state, url, "Copied document URL".to_string())
}

fn yank_active_doc_markdown(state: &mut TuiState) -> ActionOutcome {
    let Some(md) = state.active_doc.as_ref().map(|d| d.markdown.clone()) else {
        state.toast = Some("No document Markdown to copy".to_string());
        return dirty();
    };
    let chars = md.chars().count();
    copy_text_outcome(state, md, format!("Copied Markdown ({chars} chars)"))
}

fn yank_active_doc_id(state: &mut TuiState) -> ActionOutcome {
    let Some(doc_id) = state.active_doc.as_ref().map(|d| d.doc_id.clone()) else {
        state.toast = Some("No active document ID to copy".to_string());
        return dirty();
    };
    let toast = format!("Copied Doc ID: {doc_id}");
    copy_text_outcome(state, doc_id, toast)
}
