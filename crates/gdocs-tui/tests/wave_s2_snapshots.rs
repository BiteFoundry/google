//! Wave S2 visual regression snapshots (5 frames, pure LF via `.gitattributes`):
//! - `07_zoomed_reader_pane`: Single-key pane zoom (`z`) with `ZOOM` badge & `[z Unzoom]`
//! - `08_which_key_go_leader_popup`: `g` Go leader `which-key` popup card
//! - `09_which_key_yank_leader_popup`: `y` Yank leader `which-key` popup card
//! - `10_destructive_confirm_modal`: `DestructiveUppercaseY` edit confirmation with blast radius
//! - `11_ascii_no_nerd_fonts_mode`: `--no-nerd-fonts` (`ASCII_ICONS`) 3-pane workspace

use gdocs_tui::{
    build_edit_confirm, handle_key_event, render_frame_text, FocusPane, TuiState, ASCII_ICONS,
};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

#[test]
fn snapshot_07_zoomed_reader_pane() {
    let mut state = TuiState::new_demo("editorial-light", None);
    let _ = render_frame_text(&mut state, 120, 30);
    handle_key_event(&mut state, key(KeyCode::Char('z'), KeyModifiers::NONE));
    assert_eq!(state.zoomed_pane, Some(FocusPane::Reader));
    let txt = render_frame_text(&mut state, 120, 30);
    insta::assert_snapshot!("07_zoomed_reader_pane", txt);
}

#[test]
fn snapshot_08_which_key_go_leader_popup() {
    let mut state = TuiState::new_demo("editorial-light", None);
    let _ = render_frame_text(&mut state, 120, 24);
    handle_key_event(&mut state, key(KeyCode::Char('g'), KeyModifiers::NONE));
    assert_eq!(state.leader.map(|l| l.leader), Some('g'));
    let txt = render_frame_text(&mut state, 120, 24);
    insta::assert_snapshot!("08_which_key_go_leader_popup", txt);
}

#[test]
fn snapshot_09_which_key_yank_leader_popup() {
    let mut state = TuiState::new_demo("editorial-light", None);
    let _ = render_frame_text(&mut state, 120, 24);
    handle_key_event(&mut state, key(KeyCode::Char('y'), KeyModifiers::NONE));
    assert_eq!(state.leader.map(|l| l.leader), Some('y'));
    let txt = render_frame_text(&mut state, 120, 24);
    insta::assert_snapshot!("09_which_key_yank_leader_popup", txt);
}

#[test]
fn snapshot_10_destructive_confirm_modal() {
    let mut state = TuiState::new_demo("editorial-light", None);
    state.demo_mode = false;
    state.read_only = false;
    state.account_label = "work".to_string();
    let _ = render_frame_text(&mut state, 120, 30);

    let doc = state.active_doc.clone().expect("active demo doc");
    let updated = format!(
        "{}\n## Rollout Checklist\n- Verify SLSA provenance\n- Confirm UTF-16 lock\n",
        doc.markdown
    );
    state.pending_confirm = Some(build_edit_confirm(&doc, updated));

    let txt = render_frame_text(&mut state, 120, 30);
    insta::assert_snapshot!("10_destructive_confirm_modal", txt);
}

#[test]
fn snapshot_11_ascii_no_nerd_fonts_mode() {
    let mut state = TuiState::new_demo("editorial-light", None);
    state.icons = ASCII_ICONS;
    state.show_comments = true;
    let txt = render_frame_text(&mut state, 120, 36);
    insta::assert_snapshot!("11_ascii_no_nerd_fonts_mode", txt);
}
