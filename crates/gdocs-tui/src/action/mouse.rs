//! Full `bitefoundry-tui-mouse` event dispatcher (clicks, drag copy + OSC 52, pane dividers
//! with double-click reset, scrollbar thumb drag, coalesced hover, links, and Theme Picker).

use std::time::Instant;

use bitefoundry_tui_mouse::{encode_osc52, extract_selection_text, ScrollbarAction};
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Position;

use crate::action::{
    adjust_scroll, dirty, execute_action, handle_button_click, open_doc_by_id, scroll_at_position,
    set_scroll, ActionOutcome,
};
use crate::actions_registry::GDOCS_ACTIONS;
use crate::hitmap::{DividerId, HitTarget};
use crate::state::{FocusPane, OverlayState, TuiState};

/// Processes a terminal mouse event with full `bitefoundry-tui-mouse` integration.
pub fn handle_mouse_event(
    state: &mut TuiState,
    mouse: MouseEvent,
    last_buffer: Option<&Buffer>,
    now: Instant,
) -> ActionOutcome {
    let col = mouse.column;
    let row = mouse.row;
    let pos = Position::new(col, row);

    // 1. Active pane divider drag takes precedence over everything.
    if state.divider_drag.is_dragging() {
        return handle_active_divider_drag(state, mouse.kind, col);
    }

    // 2. Active scrollbar thumb drag takes precedence.
    if state.scrollbar_drag.is_dragging() {
        return handle_active_scrollbar_drag(state, mouse.kind, row);
    }

    // 3. Active or pending reader text drag selection.
    if state.drag_selection.is_active() || state.drag_selection.is_pending() {
        match mouse.kind {
            MouseEventKind::Drag(MouseButton::Left) => {
                let activated = state.drag_selection.on_drag(pos);
                return ActionOutcome {
                    dirty: activated || state.drag_selection.is_active(),
                    ..ActionOutcome::default()
                };
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if let Some((pane, anchor, cursor)) = state.drag_selection.on_up(pos) {
                    if let Some(buf) = last_buffer {
                        let text = extract_selection_text(buf, pane, anchor, cursor);
                        if !text.is_empty() {
                            let osc52 = encode_osc52(&text);
                            state.pending_osc52 = Some(osc52);
                            let chars = text.chars().count();
                            state.toast = Some(format!("Copied {chars} chars"));
                            return ActionOutcome {
                                dirty: true,
                                toggle_mouse_capture: None,
                                copied_text: Some(text),
                            };
                        }
                    }
                    return dirty();
                }
                return ActionOutcome::default();
            }
            _ => {}
        }
    }

    // 4. Coalesced pointer hover movement.
    if matches!(mouse.kind, MouseEventKind::Moved) {
        let pos_changed = state.hover.set_coords(col, row);
        if matches!(state.overlay, OverlayState::ThemePicker(_)) {
            let next_hover = state.theme_picker_layout.row_at(col, row);
            if next_hover != state.theme_picker_hover {
                state.theme_picker_hover = next_hover;
                return dirty();
            }
        }
        return ActionOutcome {
            dirty: pos_changed,
            ..ActionOutcome::default()
        };
    }

    // 4.5. Destructive confirmation modal blocks background mouse clicks.
    if state.pending_confirm.is_some() {
        return ActionOutcome::default();
    }

    // 5. Theme Picker modal mouse interactions.
    if matches!(state.overlay, OverlayState::ThemePicker(_)) {
        return handle_theme_picker_mouse(state, mouse.kind, col, row, now);
    }

    // 6. Other overlays (Search, CommandPalette, Help).
    if state.overlay.is_open() {
        return handle_other_overlay_mouse(state, mouse.kind, col, row);
    }

    // 7. Main screen mouse interactions.
    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            state.toast = None;
            let click_kind = state.clicks.record_at(pos, now);

            // Check inline clickable hyperlinks first (inside reader).
            if let Some(url) = state.link_hits.hit(col, row).map(ToOwned::to_owned) {
                state.pending_open_url = Some(url.clone());
                state.toast = Some(format!("Opening {url}"));
                return dirty();
            }

            let Some(target) = state.hitmap.hit(col, row) else {
                return ActionOutcome::default();
            };

            match target {
                HitTarget::PaneDivider(id) => {
                    if click_kind.is_double() {
                        match id {
                            DividerId::Left => state.left_width_override = None,
                            DividerId::Right => state.right_width_override = None,
                        }
                        state.toast = Some("Reset pane width".to_string());
                        return dirty();
                    }
                    let initial_w = match id {
                        DividerId::Left => state.metrics.left_width,
                        DividerId::Right => state.metrics.right_width,
                    };
                    state.divider_drag.start(id, col, initial_w);
                    dirty()
                }
                HitTarget::Scrollbar { id, geom } => {
                    match geom.click_action(row) {
                        ScrollbarAction::ThumbGrab { grab_offset } => {
                            state.scrollbar_drag.start(id, geom, grab_offset);
                        }
                        ScrollbarAction::PageUp => {
                            let step = geom.page_step();
                            adjust_scroll(state, id, -(step as isize));
                        }
                        ScrollbarAction::PageDown => {
                            let step = geom.page_step();
                            adjust_scroll(state, id, step as isize);
                        }
                        ScrollbarAction::JumpTo(offset) => {
                            set_scroll(state, id, offset);
                        }
                    }
                    dirty()
                }
                HitTarget::Button(btn) => handle_button_click(state, btn),
                HitTarget::TabPill(tab_idx) => {
                    state.select_tab(tab_idx);
                    dirty()
                }
                HitTarget::DocRow(idx) => {
                    state.focus = FocusPane::Docs;
                    state.select_doc(idx);
                    dirty()
                }
                HitTarget::SectionRow(idx) => {
                    state.focus = FocusPane::Outline;
                    state.jump_to_section(idx);
                    dirty()
                }
                HitTarget::CommentRow(idx) => {
                    state.focus = FocusPane::Comments;
                    state.active_comment_idx = idx;
                    dirty()
                }
                HitTarget::ReaderBody(rect) => {
                    state.focus = FocusPane::Reader;
                    state.drag_selection.on_down(rect, pos);
                    dirty()
                }
                HitTarget::OverlayBackdrop
                | HitTarget::OverlayBody(_)
                | HitTarget::OverlayItem(_) => ActionOutcome::default(),
            }
        }
        MouseEventKind::ScrollUp => {
            scroll_at_position(state, pos, -3);
            dirty()
        }
        MouseEventKind::ScrollDown => {
            scroll_at_position(state, pos, 3);
            dirty()
        }
        _ => ActionOutcome::default(),
    }
}

fn handle_theme_picker_mouse(
    state: &mut TuiState,
    kind: MouseEventKind,
    col: u16,
    row: u16,
    now: Instant,
) -> ActionOutcome {
    let layout = state.theme_picker_layout.clone();
    match kind {
        MouseEventKind::ScrollUp => {
            let preview_id = if let OverlayState::ThemePicker(picker) = &mut state.overlay {
                picker.move_up().map(|e| e.id.clone())
            } else {
                None
            };
            if let Some(id) = preview_id {
                state.apply_theme_preview(&id);
            }
            dirty()
        }
        MouseEventKind::ScrollDown => {
            let preview_id = if let OverlayState::ThemePicker(picker) = &mut state.overlay {
                picker.move_down().map(|e| e.id.clone())
            } else {
                None
            };
            if let Some(id) = preview_id {
                state.apply_theme_preview(&id);
            }
            dirty()
        }
        MouseEventKind::Down(MouseButton::Left) => {
            let click_kind = state.clicks.record_at(Position::new(col, row), now);
            if !layout.is_in_modal(col, row) {
                let orig = if let OverlayState::ThemePicker(picker) = &state.overlay {
                    picker.original_id().map(ToOwned::to_owned)
                } else {
                    None
                };
                state.overlay = OverlayState::None;
                state.theme_picker_hover = None;
                if let Some(id) = orig {
                    state.apply_theme_preview(&id);
                }
                return dirty();
            }

            if layout.is_in_filter(col, row) {
                if let OverlayState::ThemePicker(picker) = &mut state.overlay {
                    picker.filter_active = true;
                }
                return dirty();
            }

            if let Some(filtered_idx) = layout.row_at(col, row) {
                let mut confirmed: Option<String> = None;
                let mut previewed: Option<String> = None;
                if let OverlayState::ThemePicker(picker) = &mut state.overlay {
                    let already_selected = picker.selected == filtered_idx;
                    if already_selected || click_kind.is_double() {
                        picker.select_filtered(filtered_idx);
                        confirmed = picker.confirm().map(|e| e.id.clone());
                    } else {
                        previewed = picker.select_filtered(filtered_idx).map(|e| e.id.clone());
                    }
                }
                if let Some(id) = confirmed {
                    state.overlay = OverlayState::None;
                    state.theme_picker_hover = None;
                    state.apply_theme_preview(&id);
                    state.pending_theme_save = Some(id.clone());
                    state.toast = Some(format!("Theme saved: {id}"));
                } else if let Some(id) = previewed {
                    state.apply_theme_preview(&id);
                }
                return dirty();
            }
            ActionOutcome::default()
        }
        _ => ActionOutcome::default(),
    }
}

fn handle_other_overlay_mouse(
    state: &mut TuiState,
    kind: MouseEventKind,
    col: u16,
    row: u16,
) -> ActionOutcome {
    match kind {
        MouseEventKind::Down(MouseButton::Left) => match state.hitmap.hit(col, row) {
            Some(HitTarget::OverlayBackdrop) => {
                state.overlay = OverlayState::None;
                dirty()
            }
            Some(HitTarget::OverlayItem(idx)) => {
                let mut open_doc_id = None;
                let mut exec_cmd = None;
                match &state.overlay {
                    OverlayState::Search { hits, .. } => {
                        if let Some(hit) = hits.get(idx) {
                            open_doc_id = Some(hit.doc_id.clone());
                        }
                    }
                    OverlayState::CommandPalette { query, .. } => {
                        let cmds = GDOCS_ACTIONS.palette_items(state.focus, query);
                        if let Some(cmd) = cmds.get(idx) {
                            exec_cmd = Some(cmd.id);
                        }
                    }
                    _ => {}
                }
                state.overlay = OverlayState::None;
                if let Some(doc_id) = open_doc_id {
                    open_doc_by_id(state, &doc_id);
                }
                if let Some(cmd) = exec_cmd {
                    return execute_action(state, cmd);
                }
                dirty()
            }
            _ => ActionOutcome::default(),
        },
        MouseEventKind::ScrollUp => {
            match &mut state.overlay {
                OverlayState::Search { selected, .. }
                | OverlayState::CommandPalette { selected, .. } => {
                    *selected = selected.saturating_sub(1);
                }
                OverlayState::Help { scroll } => *scroll = scroll.saturating_sub(2),
                _ => {}
            }
            dirty()
        }
        MouseEventKind::ScrollDown => {
            match &mut state.overlay {
                OverlayState::Search { hits, selected, .. } if !hits.is_empty() => {
                    *selected = (*selected + 1).min(hits.len() - 1);
                }
                OverlayState::CommandPalette { query, selected } => {
                    let count = GDOCS_ACTIONS.palette_items(state.focus, query).len();
                    if count > 0 {
                        *selected = (*selected + 1).min(count - 1);
                    }
                }
                OverlayState::Help { scroll } => *scroll = scroll.saturating_add(2),
                _ => {}
            }
            dirty()
        }
        _ => ActionOutcome::default(),
    }
}

fn handle_active_divider_drag(
    state: &mut TuiState,
    kind: MouseEventKind,
    col: u16,
) -> ActionOutcome {
    let Some(id) = state.divider_drag.active_id() else {
        return ActionOutcome::default();
    };
    let vw = state.metrics.viewport_width.max(40);
    match kind {
        MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Moved => {
            match id {
                DividerId::Left => {
                    let max_w = vw.saturating_sub(36).max(18);
                    if let Some(next) = state.divider_drag.update(col, 18, max_w) {
                        state.left_width_override = Some(next);
                    }
                }
                DividerId::Right => {
                    let max_w = vw.saturating_sub(38).max(20);
                    if let Some(next) = state.divider_drag.update_reversed(col, 20, max_w) {
                        state.right_width_override = Some(next);
                    }
                }
            }
            dirty()
        }
        MouseEventKind::Up(MouseButton::Left) => {
            if let Some(final_w) = state.divider_drag.end() {
                match id {
                    DividerId::Left => state.left_width_override = Some(final_w),
                    DividerId::Right => state.right_width_override = Some(final_w),
                }
            }
            dirty()
        }
        _ => {
            state.divider_drag.cancel();
            dirty()
        }
    }
}

fn handle_active_scrollbar_drag(
    state: &mut TuiState,
    kind: MouseEventKind,
    row: u16,
) -> ActionOutcome {
    let Some(id) = state.scrollbar_drag.active_id() else {
        return ActionOutcome::default();
    };
    match kind {
        MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Moved => {
            if let Some(offset) = state.scrollbar_drag.update(row) {
                set_scroll(state, id, offset);
            }
            dirty()
        }
        MouseEventKind::Up(MouseButton::Left) => {
            state.scrollbar_drag.end();
            dirty()
        }
        _ => {
            state.scrollbar_drag.cancel();
            dirty()
        }
    }
}
