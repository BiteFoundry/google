//! Keyboard (with Korean 2-beolsik IME normalization) and full `bitefoundry-tui-mouse`
//! interaction dispatcher.

mod mouse;

pub use mouse::handle_mouse_event;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Position;

use crate::hitmap::{ButtonId, ScrollId};
use crate::ime::{is_actionable_key, normalize_ime_key, printable_text_char};
use crate::state::{FocusPane, OverlayState, PaletteCommand, TuiState};

/// Outcome returned by keyboard/mouse handlers instructing the event loop on side effects.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActionOutcome {
    /// Whether the UI needs a redraw.
    pub dirty: bool,
    /// When `Some(enabled)`, toggle host terminal mouse capture (`?1003h` / `?1003l`).
    pub toggle_mouse_capture: Option<bool>,
    /// Extracted plain text from a completed buffer drag selection (copied via `arboard` + OSC 52).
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

    // Global `Ctrl+C` exits immediately.
    if norm_for_global.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(
            norm_for_global.code,
            KeyCode::Char('c') | KeyCode::Char('C')
        )
    {
        state.should_quit = true;
        return ActionOutcome {
            dirty: true,
            ..ActionOutcome::default()
        };
    }

    // Cancel active drag selection on any key press.
    state.drag_selection.clear();

    // Dispatch to open overlay first.
    if state.overlay.is_open() {
        return handle_overlay_key(state, raw_key);
    }

    // Command-mode keys get Korean 2-beolsik IME normalization!
    let key = normalize_ime_key(raw_key);
    state.toast = None;

    // `Ctrl+T` Theme Picker works from onboarding AND main workspace.
    if key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Char('t') | KeyCode::Char('T'))
    {
        state.open_theme_picker();
        return dirty();
    }

    // `Ctrl+K` Command Palette
    if key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Char('k') | KeyCode::Char('K'))
        && !state.onboarding
    {
        state.open_command_palette();
        return dirty();
    }

    // `Ctrl+F` Search
    if key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Char('f') | KeyCode::Char('F'))
        && !state.onboarding
    {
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

    match key.code {
        KeyCode::Char('q') | KeyCode::Char('Q') => {
            state.should_quit = true;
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
            dirty()
        }
        KeyCode::BackTab => {
            state.focus = state
                .focus
                .prev(state.show_comments, state.metrics.narrow_mode);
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
        KeyCode::PageDown => {
            move_focused(state, 10);
            dirty()
        }
        KeyCode::PageUp => {
            move_focused(state, -10);
            dirty()
        }
        KeyCode::Home | KeyCode::Char('g') => {
            scroll_focused_edge(state, true);
            dirty()
        }
        KeyCode::End | KeyCode::Char('G') => {
            scroll_focused_edge(state, false);
            dirty()
        }
        KeyCode::Enter => {
            activate_focused(state);
            dirty()
        }
        _ => ActionOutcome::default(),
    }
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
    let mut exec_cmd: Option<PaletteCommand> = None;
    let mut search_refresh: Option<String> = None;

    match &mut overlay {
        OverlayState::None => {
            keep = false;
        }
        OverlayState::ThemePicker(picker) => {
            let is_ctrl_t = key.modifiers.contains(KeyModifiers::CONTROL)
                && matches!(key.code, KeyCode::Char('t') | KeyCode::Char('T'));
            if is_ctrl_t || key.code == KeyCode::Esc {
                if picker.filter_active && key.code == KeyCode::Esc && !picker.query.is_empty() {
                    if let Some(entry) = picker.clear_filter() {
                        preview_theme = Some(entry.id.clone());
                    }
                } else {
                    if let Some(orig) = picker.original_id().map(ToOwned::to_owned) {
                        preview_theme = Some(orig);
                    }
                    keep = false;
                }
            } else if picker.filter_active {
                match key.code {
                    KeyCode::Enter => {
                        if let Some(entry) = picker.confirm() {
                            confirm_theme = Some(entry.id.clone());
                        }
                        keep = false;
                    }
                    KeyCode::Backspace => {
                        if let Some(entry) = picker.pop_filter_char() {
                            preview_theme = Some(entry.id.clone());
                        }
                    }
                    KeyCode::Up => {
                        if let Some(entry) = picker.move_up() {
                            preview_theme = Some(entry.id.clone());
                        }
                    }
                    KeyCode::Down => {
                        if let Some(entry) = picker.move_down() {
                            preview_theme = Some(entry.id.clone());
                        }
                    }
                    _ => {
                        if let Some(c) = printable_text_char(key) {
                            if let Some(entry) = picker.push_filter_char(c) {
                                preview_theme = Some(entry.id.clone());
                            }
                        }
                    }
                }
            } else {
                match key.code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        if let Some(entry) = picker.move_up() {
                            preview_theme = Some(entry.id.clone());
                        }
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if let Some(entry) = picker.move_down() {
                            preview_theme = Some(entry.id.clone());
                        }
                    }
                    KeyCode::PageUp => {
                        if let Some(entry) = picker.page_up(5) {
                            preview_theme = Some(entry.id.clone());
                        }
                    }
                    KeyCode::PageDown => {
                        if let Some(entry) = picker.page_down(5) {
                            preview_theme = Some(entry.id.clone());
                        }
                    }
                    KeyCode::Char('/') => {
                        picker.filter_active = true;
                    }
                    KeyCode::Enter => {
                        if let Some(entry) = picker.confirm() {
                            confirm_theme = Some(entry.id.clone());
                        }
                        keep = false;
                    }
                    _ => {}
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
            let cmds = TuiState::filtered_commands(query);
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
                        exec_cmd = Some(cmd.id);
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
    if let Some(cmd) = exec_cmd {
        return execute_palette_command(state, cmd);
    }
    dirty()
}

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

pub(crate) fn execute_palette_command(state: &mut TuiState, cmd: PaletteCommand) -> ActionOutcome {
    match cmd {
        PaletteCommand::Refresh => {
            trigger_refresh(state);
            dirty()
        }
        PaletteCommand::ToggleComments => {
            toggle_comments(state);
            dirty()
        }
        PaletteCommand::OpenThemePicker => {
            state.open_theme_picker();
            dirty()
        }
        PaletteCommand::OpenSearch => {
            state.open_search();
            dirty()
        }
        PaletteCommand::NextTab => {
            cycle_tab(state, 1);
            dirty()
        }
        PaletteCommand::ToggleMouseCapture => toggle_mouse_capture(state),
        PaletteCommand::ResetPaneWidths => {
            state.left_width_override = None;
            state.right_width_override = None;
            state.toast = Some("Reset pane widths".to_string());
            dirty()
        }
        PaletteCommand::OpenInBrowser => {
            trigger_open_in_browser(state);
            dirty()
        }
        PaletteCommand::OpenHelp => {
            state.open_help();
            dirty()
        }
        PaletteCommand::Quit => {
            state.should_quit = true;
            dirty()
        }
    }
}

fn trigger_refresh(state: &mut TuiState) {
    state.pending_refresh = true;
    state.toast = Some("Refreshing…".to_string());
}

fn trigger_open_in_browser(state: &mut TuiState) {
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

fn toggle_comments(state: &mut TuiState) {
    state.show_comments = !state.show_comments;
    if state.show_comments && state.metrics.narrow_mode {
        state.focus = FocusPane::Comments;
    } else if !state.show_comments && state.focus == FocusPane::Comments {
        state.focus = FocusPane::Reader;
    }
}

fn cycle_tab(state: &mut TuiState, delta: isize) {
    let tab_count = state.active_doc.as_ref().map_or(0, |d| d.tabs.len());
    if tab_count <= 1 {
        return;
    }
    let cur = state.active_tab_idx as isize;
    let next = (cur + delta).rem_euclid(tab_count as isize) as usize;
    state.select_tab(next);
}

fn move_focused(state: &mut TuiState, delta: isize) {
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

fn scroll_focused_edge(state: &mut TuiState, top: bool) {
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

fn activate_focused(state: &mut TuiState) {
    match state.focus {
        FocusPane::Docs => state.select_doc(state.active_doc_idx),
        FocusPane::Outline => state.jump_to_section(state.active_section_idx),
        FocusPane::Reader | FocusPane::Comments => {}
    }
}

pub(crate) fn scroll_at_position(state: &mut TuiState, pos: Position, delta: isize) {
    if state.metrics.comments_area.contains(pos) {
        adjust_scroll(state, ScrollId::Comments, delta);
    } else if state.metrics.left_area.contains(pos) {
        adjust_scroll(state, ScrollId::Docs, delta);
    } else {
        adjust_scroll(state, ScrollId::Reader, delta);
    }
}

pub(crate) fn adjust_scroll(state: &mut TuiState, id: ScrollId, delta: isize) {
    let cur = match id {
        ScrollId::Docs => state.docs_scroll,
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

pub(crate) fn dirty() -> ActionOutcome {
    ActionOutcome {
        dirty: true,
        ..ActionOutcome::default()
    }
}
