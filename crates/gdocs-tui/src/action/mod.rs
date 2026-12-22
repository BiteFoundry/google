//! Keyboard (with Korean 2-beolsik IME normalization) and full `bitefoundry-tui-mouse`
//! interaction dispatcher.

mod dispatch;
mod mouse;

pub use mouse::handle_mouse_event;

use std::time::Instant;

use bitefoundry_theme::ThemePickerOutcome;
use bitefoundry_tui_chrome::{ConfirmOutcome, LeaderState};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::actions_registry::{GdocsActionId, GDOCS_ACTIONS};
use crate::ime::{is_actionable_key, normalize_ime_key, printable_text_char};
use crate::state::{OverlayState, TuiState};

pub(crate) use dispatch::{
    adjust_scroll, execute_action, handle_button_click, open_doc_by_id, scroll_at_position,
    set_scroll,
};

use dispatch::{
    activate_focused, copy_selection, cycle_tab, move_focused, scroll_focused_edge,
    scroll_half_page, scroll_preview, toggle_comments, toggle_mouse_capture, toggle_zoom,
    trigger_external_edit, trigger_open_in_browser, trigger_refresh,
};

/// Outcome returned by keyboard/mouse handlers instructing the event loop on side effects.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActionOutcome {
    /// Whether the UI needs a redraw.
    pub dirty: bool,
    /// When `Some(enabled)`, toggle host terminal mouse capture (`?1003h` / `?1003l`).
    pub toggle_mouse_capture: Option<bool>,
    /// Extracted plain text from a completed buffer drag selection or yank chord
    /// (copied via `arboard` + OSC 52).
    pub copied_text: Option<String>,
}

/// Processes a terminal key event, applying Korean 2-beolsik IME normalization on command mode.
pub fn handle_key_event(state: &mut TuiState, raw_key: KeyEvent) -> ActionOutcome {
    // On Windows (crossterm), every physical keystroke emits both `Press` and `Release`.
    // Ignore `Release` so arrow keys, toggles (`c`, `Alt+M`), and typing never double-fire.
    if !is_actionable_key(raw_key) {
        return ActionOutcome::default();
    }

    // Global `Alt+M` mouse capture toggle (normalized so `Alt+ㅡ` also works under Korean IME!).
    let norm_for_global = normalize_ime_key(raw_key);
    if norm_for_global.modifiers.contains(KeyModifiers::ALT)
        && matches!(
            norm_for_global.code,
            KeyCode::Char('m') | KeyCode::Char('M')
        )
    {
        return toggle_mouse_capture(state);
    }

    // Cancel an in-progress drag on any key press; a committed selection persists for copy.
    if !state.drag_selection.has_selection() {
        state.drag_selection.clear();
    }

    // Highest priority: destructive confirmation modal (`Shift+Y` only; `Ctrl+C`/`Esc`/`n` cancel).
    if state.pending_confirm.is_some() {
        return handle_confirm_key(state, raw_key);
    }

    // Global `Ctrl+C` copies a committed selection, otherwise exits immediately.
    if norm_for_global.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(
            norm_for_global.code,
            KeyCode::Char('c') | KeyCode::Char('C')
        )
    {
        if state.drag_selection.has_selection() {
            return copy_selection(state);
        }
        state.should_quit = true;
        return dirty();
    }

    // Dispatch to open overlay next.
    if state.overlay.is_open() {
        state.leader = None;
        return handle_overlay_key(state, raw_key);
    }

    // Command-mode keys get Korean 2-beolsik IME normalization!
    let key = normalize_ime_key(raw_key);
    state.toast = None;

    // `Ctrl+T` Theme Picker works from onboarding AND main workspace.
    if key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Char('t') | KeyCode::Char('T'))
    {
        state.leader = None;
        state.open_theme_picker();
        return dirty();
    }

    // `Ctrl+K` Command Palette
    if key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Char('k') | KeyCode::Char('K'))
        && !state.onboarding
    {
        state.leader = None;
        state.open_command_palette();
        return dirty();
    }

    // `Ctrl+F` Search
    if key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Char('f') | KeyCode::Char('F'))
        && !state.onboarding
    {
        state.leader = None;
        state.open_search();
        return dirty();
    }

    if state.onboarding {
        return match key.code {
            KeyCode::Char('d') | KeyCode::Char('D') | KeyCode::Enter => {
                state.load_demo_workspace();
                state.toast = Some("Interactive demo loaded".to_string());
                dirty()
            }
            KeyCode::Char('?') => {
                state.open_help();
                dirty()
            }
            KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc => {
                state.should_quit = true;
                dirty()
            }
            _ => ActionOutcome::default(),
        };
    }

    // Pending `which-key` leader chord resolution (`g` Go / `y` Yank).
    let now = Instant::now();
    state.expire_leader(now);
    if let Some(leader) = state.leader.take() {
        return handle_leader_followup(state, leader, key);
    }

    // `Ctrl+D` / `Ctrl+U` half-page reader/preview scroll (including Korean `Ctrl+ㅇ` / `Ctrl+ㅕ`).
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return match key.code {
            KeyCode::Char('d') | KeyCode::Char('D') => {
                scroll_half_page(state, true);
                dirty()
            }
            KeyCode::Char('u') | KeyCode::Char('U') => {
                scroll_half_page(state, false);
                dirty()
            }
            _ => ActionOutcome::default(),
        };
    }

    match key.code {
        KeyCode::Char('q') | KeyCode::Char('Q') => {
            state.should_quit = true;
            dirty()
        }
        KeyCode::Esc => {
            if state.drag_selection.has_selection() {
                state.drag_selection.clear();
                dirty()
            } else if state.zoomed_pane.take().is_some() {
                state.toast = Some("Pane unzoomed".to_string());
                dirty()
            } else {
                ActionOutcome::default()
            }
        }
        KeyCode::Char('z') | KeyCode::Char('Z') => {
            toggle_zoom(state);
            dirty()
        }
        KeyCode::Char('e') | KeyCode::Char('E') => {
            trigger_external_edit(state);
            dirty()
        }
        KeyCode::Char('?') => {
            state.open_help();
            dirty()
        }
        KeyCode::Char('/') => {
            state.open_search();
            dirty()
        }
        KeyCode::Char('c') | KeyCode::Char('C') => {
            toggle_comments(state);
            dirty()
        }
        KeyCode::Char('r') | KeyCode::Char('R') => {
            trigger_refresh(state);
            dirty()
        }
        KeyCode::Char('o') | KeyCode::Char('O') => {
            trigger_open_in_browser(state);
            dirty()
        }
        KeyCode::Char('0') | KeyCode::Char('=') => {
            state.left_width_override = None;
            state.right_width_override = None;
            state.toast = Some("Reset pane widths".to_string());
            dirty()
        }
        KeyCode::Char(']') => {
            cycle_tab(state, 1);
            dirty()
        }
        KeyCode::Char('[') => {
            cycle_tab(state, -1);
            dirty()
        }
        KeyCode::Tab => {
            state.focus = state
                .focus
                .next(state.show_comments, state.metrics.narrow_mode);
            if state.zoomed_pane.is_some() {
                state.zoomed_pane = Some(state.focus);
            }
            dirty()
        }
        KeyCode::BackTab => {
            state.focus = state
                .focus
                .prev(state.show_comments, state.metrics.narrow_mode);
            if state.zoomed_pane.is_some() {
                state.zoomed_pane = Some(state.focus);
            }
            dirty()
        }
        KeyCode::Down | KeyCode::Char('j') => {
            move_focused(state, 1);
            dirty()
        }
        KeyCode::Up | KeyCode::Char('k') => {
            move_focused(state, -1);
            dirty()
        }
        // `Shift+J` / `Shift+K` (and Korean `Shift+ㅓ` / `Shift+ㅏ`) scroll reader preview directly.
        KeyCode::Char('J') => {
            scroll_preview(state, 3);
            dirty()
        }
        KeyCode::Char('K') => {
            scroll_preview(state, -3);
            dirty()
        }
        KeyCode::PageDown => {
            move_focused(state, 10);
            dirty()
        }
        KeyCode::PageUp => {
            move_focused(state, -10);
            dirty()
        }
        KeyCode::Home => {
            scroll_focused_edge(state, true);
            dirty()
        }
        KeyCode::End | KeyCode::Char('G') => {
            scroll_focused_edge(state, false);
            dirty()
        }
        KeyCode::Char('y') if state.drag_selection.has_selection() => copy_selection(state),
        // `g` / `y` start a `which-key` leader chord (Korean `ㅎ` -> `g`, `ㅛ` -> `y`).
        KeyCode::Char(ch @ ('g' | 'y')) if GDOCS_ACTIONS.is_leader(ch, state.focus) => {
            state.leader = Some(LeaderState::new(ch, now));
            dirty()
        }
        KeyCode::Enter => {
            activate_focused(state);
            dirty()
        }
        _ => ActionOutcome::default(),
    }
}

pub(crate) fn confirm_pending_edit(state: &mut TuiState) -> ActionOutcome {
    if let Some(confirm) = state.pending_confirm.take() {
        state.pending_push_edit = Some(confirm.edit);
        state.toast = Some("Pushing edit to Google Docs…".to_string());
    }
    dirty()
}

pub(crate) fn cancel_pending_edit(state: &mut TuiState) -> ActionOutcome {
    state.pending_confirm = None;
    state.toast = Some("Edit cancelled".to_string());
    dirty()
}

fn handle_confirm_key(state: &mut TuiState, raw_key: KeyEvent) -> ActionOutcome {
    if normalize_ime_key(raw_key).code == KeyCode::Char('e') && raw_key.modifiers.is_empty() {
        state.pending_external_edit = true;
        return dirty();
    }
    let outcome = match state.pending_confirm.as_ref() {
        Some(confirm) => confirm.spec.handle_key(raw_key),
        None => return ActionOutcome::default(),
    };
    match outcome {
        ConfirmOutcome::Confirmed => confirm_pending_edit(state),
        ConfirmOutcome::Cancelled => cancel_pending_edit(state),
        ConfirmOutcome::Ignored => ActionOutcome::default(),
    }
}

/// Processes a terminal bracketed-paste event (`Event::Paste`) for active overlays.
pub fn handle_paste_event(state: &mut TuiState, text: &str) -> ActionOutcome {
    if state.pending_confirm.is_some() || text.is_empty() {
        return ActionOutcome::default();
    }

    let mut preview_theme: Option<String> = None;
    let mut search_refresh: Option<String> = None;
    let mut changed = false;

    match &mut state.overlay {
        OverlayState::ThemePicker(picker) => match picker.handle_paste(text) {
            ThemePickerOutcome::PreviewChanged(id) => {
                preview_theme = Some(id);
                changed = true;
            }
            ThemePickerOutcome::FilterChanged => {
                changed = true;
            }
            ThemePickerOutcome::None
            | ThemePickerOutcome::Confirmed(_)
            | ThemePickerOutcome::Cancelled { .. } => {}
        },
        OverlayState::Search { query, .. } => {
            let before = query.len();
            query.extend(text.chars().filter(|c| !c.is_control()));
            if query.len() != before {
                search_refresh = Some(query.clone());
                changed = true;
            }
        }
        OverlayState::CommandPalette { query, selected } => {
            let before = query.len();
            query.extend(text.chars().filter(|c| !c.is_control()));
            if query.len() != before {
                *selected = 0;
                changed = true;
            }
        }
        OverlayState::None | OverlayState::Help { .. } => {}
    }

    if let Some(id) = preview_theme {
        state.apply_theme_preview(&id);
    }
    if let Some(q) = search_refresh {
        let hits = state.run_local_search(&q);
        if let OverlayState::Search {
            hits: slot,
            selected,
            ..
        } = &mut state.overlay
        {
            *slot = hits;
            *selected = 0;
        }
        if !state.demo_mode {
            state.pending_search_query = Some(q);
        }
    }

    if changed {
        dirty()
    } else {
        ActionOutcome::default()
    }
}

fn handle_leader_followup(
    state: &mut TuiState,
    leader: LeaderState,
    key: KeyEvent,
) -> ActionOutcome {
    if key.code == KeyCode::Esc {
        return dirty();
    }
    let has_non_shift = key.modifiers.intersects(
        KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER | KeyModifiers::META,
    );
    if !has_non_shift {
        if let KeyCode::Char(ch) = key.code {
            let chord = ch.to_ascii_lowercase();
            if let Some(action_id) =
                GDOCS_ACTIONS.resolve_leader_chord(leader.leader, chord, state.focus)
            {
                return execute_action(state, action_id);
            }
            state.toast = Some(format!("Unknown chord: {}{}", leader.leader, ch));
            return dirty();
        }
    }
    dirty()
}

fn handle_overlay_key(state: &mut TuiState, raw_key: KeyEvent) -> ActionOutcome {
    let text_active = state.overlay.is_text_input_active();
    let key = if text_active {
        raw_key
    } else {
        normalize_ime_key(raw_key)
    };

    let mut overlay = std::mem::take(&mut state.overlay);
    let mut next_overlay = Some(OverlayState::None);
    let mut keep = true;
    let mut preview_theme: Option<String> = None;
    let mut confirm_theme: Option<String> = None;
    let mut open_doc_id: Option<String> = None;
    let mut exec_action: Option<GdocsActionId> = None;
    let mut search_refresh: Option<String> = None;

    match &mut overlay {
        OverlayState::None => {
            keep = false;
        }
        OverlayState::ThemePicker(picker) => {
            let norm = normalize_ime_key(raw_key);
            let is_ctrl_t = norm.modifiers.contains(KeyModifiers::CONTROL)
                && matches!(norm.code, KeyCode::Char('t') | KeyCode::Char('T'));
            if is_ctrl_t {
                preview_theme = Some(picker.original_theme_id().to_string());
                keep = false;
            } else {
                match picker.handle_key(raw_key) {
                    ThemePickerOutcome::None | ThemePickerOutcome::FilterChanged => {}
                    ThemePickerOutcome::PreviewChanged(id) => preview_theme = Some(id),
                    ThemePickerOutcome::Confirmed(id) => {
                        confirm_theme = Some(id);
                        keep = false;
                    }
                    ThemePickerOutcome::Cancelled { revert_to } => {
                        preview_theme = Some(revert_to);
                        keep = false;
                    }
                }
            }
        }
        OverlayState::Search {
            query,
            hits,
            selected,
        } => match key.code {
            KeyCode::Esc => keep = false,
            KeyCode::Up => *selected = selected.saturating_sub(1),
            KeyCode::Down => {
                if !hits.is_empty() {
                    *selected = (*selected + 1).min(hits.len() - 1);
                }
            }
            KeyCode::Enter => {
                if let Some(hit) = hits.get(*selected) {
                    open_doc_id = Some(hit.doc_id.clone());
                }
                keep = false;
            }
            KeyCode::Backspace => {
                query.pop();
                search_refresh = Some(query.clone());
            }
            _ => {
                if let Some(c) = printable_text_char(key) {
                    query.push(c);
                    search_refresh = Some(query.clone());
                }
            }
        },
        OverlayState::CommandPalette { query, selected } => {
            let cmds = GDOCS_ACTIONS.palette_items(state.focus, query);
            match key.code {
                KeyCode::Esc => keep = false,
                KeyCode::Up => *selected = selected.saturating_sub(1),
                KeyCode::Down => {
                    if !cmds.is_empty() {
                        *selected = (*selected + 1).min(cmds.len() - 1);
                    }
                }
                KeyCode::Enter => {
                    if let Some(cmd) = cmds.get(*selected) {
                        exec_action = Some(cmd.id);
                    }
                    keep = false;
                }
                KeyCode::Backspace => {
                    query.pop();
                    *selected = 0;
                }
                _ => {
                    if let Some(c) = printable_text_char(key) {
                        query.push(c);
                        *selected = 0;
                    }
                }
            }
        }
        OverlayState::Help { scroll } => match key.code {
            KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q') => keep = false,
            KeyCode::Down | KeyCode::Char('j') => *scroll = scroll.saturating_add(1),
            KeyCode::Up | KeyCode::Char('k') => *scroll = scroll.saturating_sub(1),
            _ => {}
        },
    }

    if keep {
        if let Some(q) = search_refresh {
            if let OverlayState::Search { hits, selected, .. } = &mut overlay {
                *hits = state.run_local_search(&q);
                *selected = 0;
            }
            if !state.demo_mode {
                state.pending_search_query = Some(q);
            }
        }
        next_overlay = Some(overlay);
    }

    state.overlay = next_overlay.unwrap_or(OverlayState::None);

    if let Some(id) = preview_theme {
        state.apply_theme_preview(&id);
    }
    if let Some(id) = confirm_theme {
        state.apply_theme_preview(&id);
        state.pending_theme_save = Some(id.clone());
        state.toast = Some(format!("Theme saved: {id}"));
    }
    if let Some(doc_id) = open_doc_id {
        open_doc_by_id(state, &doc_id);
    }
    if let Some(action_id) = exec_action {
        return execute_action(state, action_id);
    }
    dirty()
}

pub(crate) fn dirty() -> ActionOutcome {
    ActionOutcome {
        dirty: true,
        ..ActionOutcome::default()
    }
}
