//! Wave S2 UX Craft integration & matrix test suite for `gdocs-tui`:
//! - S2.1 Single-key pane zoom (`z` / `Z`, `Esc`, Korean `ㅋ`)
//! - S2.2 List-focus preview scroll (`J`/`K`, `Ctrl+D`/`Ctrl+U`, Korean 2-beolsik IME)
//! - S2.3 Destructive `Shift+Y` confirm modal (`Enter`/`y` rejected, `Shift+Y`/`Shift+ㅛ` accepted)
//! - S2.4 Single-source-of-truth `ActionRegistry` + `which-key` leader popups (`g`, `y`) & expiry
//! - S2.5 External `$EDITOR` request gating (`e`) + non-interactive `-p` ANSI print mode
//! - S2.6 `--no-nerd-fonts` (`ASCII_ICONS`) + 4-tier color (`TrueColor`/`Ansi256`/`Ansi16`/`NoColor`) matrix

use std::time::{Duration, Instant};

use gdocs_core::{DemoWorkspace, ParseOptions, DEMO_DOC_SPEC_ID};
use gdocs_tui::{
    build_edit_confirm, handle_key_event, render, render_doc_ansi_string, resolve_print_color_tier,
    ConfirmFriction, EditorialPalette, FocusPane, GdocsActionId, HitTarget, IconSet, LeaderState,
    TerminalColorTier, TuiState, ASCII_ICONS, GDOCS_ACTIONS, UNICODE_ICONS, WHICH_KEY_TIMEOUT,
};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use unicode_width::UnicodeWidthStr;

fn draw_to_buffer(state: &mut TuiState, width: u16, height: u16) -> Buffer {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal.draw(|f| render(f, state)).expect("render frame");
    terminal.backend().buffer().clone()
}

fn buffer_to_text(buf: &Buffer) -> String {
    let area = buf.area;
    let mut out = String::new();
    for y in area.y..area.bottom() {
        let mut x = area.x;
        let mut line = String::new();
        while x < area.right() {
            let sym = buf[(x, y)].symbol();
            let w = UnicodeWidthStr::width(sym);
            if sym.is_empty() {
                line.push(' ');
                x += 1;
            } else {
                line.push_str(sym);
                x += u16::try_from(w).unwrap_or(1).max(1);
            }
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

#[test]
fn no_nerd_fonts_renders_ascii_workspace_chrome_and_preserves_document_text() {
    let mut state = TuiState::new_demo("editorial-light", None);
    state.icons = IconSet::resolve_with_env(true, None, None);
    state.show_comments = true;
    let buf = draw_to_buffer(&mut state, 120, 44);
    let rows = buffer_to_text(&buf);
    let lines: Vec<_> = rows.lines().collect();
    for row in [0, 42, 43] {
        assert!(lines[row].is_ascii(), "row {row}: {}", lines[row]);
    }
    assert!(lines[0].contains("[D] gdocs"), "row 0: {}", lines[0]);
    assert!(lines[0].contains("[r Refresh]"), "row 0: {}", lines[0]);
    assert_eq!(buf[(state.metrics.reader_area.x - 1, 1)].symbol(), "|");
    assert_eq!(buf[(state.metrics.comments_area.x - 1, 1)].symbol(), "|");
    for (x, y, width) in [
        (
            state.metrics.left_area.x,
            state.metrics.left_area.y,
            state.metrics.left_area.width,
        ),
        (
            state.metrics.outline_area.x,
            state.metrics.outline_area.y,
            state.metrics.outline_area.width,
        ),
        (
            state.metrics.comments_area.x,
            state.metrics.comments_area.y,
            state.metrics.comments_area.width,
        ),
    ] {
        assert!((x..x + width).all(|x| buf[(x, y)].symbol().is_ascii()));
        assert_eq!(buf[(x + width - 1, y)].symbol(), "-");
    }
    assert!(rows.contains("이모지 🚀 및 한글"));
}

#[test]
fn help_fits_60x20_inside_the_frame_and_shows_the_full_tab_label() {
    for icons in [ASCII_ICONS, UNICODE_ICONS] {
        let mut state = TuiState::new_demo("editorial-light", None);
        state.icons = icons;
        let base = draw_to_buffer(&mut state, 60, 20);
        handle_key_event(&mut state, key(KeyCode::Char('?'), KeyModifiers::NONE));
        let buf = draw_to_buffer(&mut state, 60, 20);
        let Some(HitTarget::OverlayBody(modal)) = state.hitmap.hit(30, 9) else {
            panic!("Help modal missing");
        };
        assert!(modal.bottom() <= 18);
        assert_eq!(state.hitmap.hit(30, 19), Some(HitTarget::OverlayBackdrop));
        for x in 0..60 {
            assert_eq!(
                buf[(x, 18)].symbol(),
                base[(x, 18)].symbol(),
                "backdrop row preserved beneath help modal at column {x}"
            );
        }
        let text = buffer_to_text(&buf);
        assert!(
            text.lines()
                .any(|line| line.contains("Tab")
                    && line.contains("Cycle focus between visible panes")),
            "{text}"
        );
        if icons.is_ascii() {
            assert!(
                modal.positions().all(|pos| buf[pos].symbol().is_ascii()),
                "{text}"
            );
        }
    }
}

#[test]
fn s2_1_pane_zoom_toggles_with_z_korean_and_esc() {
    let mut state = TuiState::new_demo("editorial-light", None);
    let _ = draw_to_buffer(&mut state, 120, 30);
    let unzoomed_reader_w = state.metrics.reader_area.width;
    assert!(state.metrics.left_width > 0);
    assert_eq!(state.zoomed_pane, None);

    // `z` zooms focused Reader pane to full inner width and shows ZOOM badge + [z Unzoom] hint.
    handle_key_event(&mut state, key(KeyCode::Char('z'), KeyModifiers::NONE));
    assert_eq!(state.zoomed_pane, Some(FocusPane::Reader));
    let zoomed_buf = draw_to_buffer(&mut state, 120, 30);
    let zoomed_txt = buffer_to_text(&zoomed_buf);
    assert_eq!(state.metrics.left_width, 0);
    assert!(state.metrics.reader_area.width > unzoomed_reader_w + 15);
    assert!(zoomed_txt.contains("ZOOM"), "zoomed:\n{zoomed_txt}");
    assert!(zoomed_txt.contains("Unzoom"), "zoomed:\n{zoomed_txt}");

    // `Esc` unzooms cleanly.
    handle_key_event(&mut state, key(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(state.zoomed_pane, None);
    let _ = draw_to_buffer(&mut state, 120, 30);
    assert!(state.metrics.left_width > 0);

    // Korean 2-beolsik `ㅋ` -> `z` zooms, and `Shift+ㅋ` -> `Z` unzooms!
    state.focus = FocusPane::Docs;
    handle_key_event(&mut state, key(KeyCode::Char('ㅋ'), KeyModifiers::NONE));
    assert_eq!(state.zoomed_pane, Some(FocusPane::Docs));
    let docs_zoomed = buffer_to_text(&draw_to_buffer(&mut state, 120, 30));
    assert!(docs_zoomed.contains("Documents (4)"));

    handle_key_event(&mut state, key(KeyCode::Char('ㅋ'), KeyModifiers::SHIFT));
    assert_eq!(state.zoomed_pane, None);

    // Outline and Comments zoom render cleanly without panics.
    for pane in [FocusPane::Outline, FocusPane::Comments] {
        state.focus = pane;
        state.show_comments = true;
        handle_key_event(&mut state, key(KeyCode::Char('z'), KeyModifiers::NONE));
        assert_eq!(state.zoomed_pane, Some(pane));
        let txt = buffer_to_text(&draw_to_buffer(&mut state, 120, 24));
        assert!(txt.contains("ZOOM"));
        handle_key_event(&mut state, key(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(state.zoomed_pane, None);
    }
}

#[test]
fn s2_2_list_focus_preview_scroll_and_korean_ime() {
    // Use compact height so the demo doc overflows and can scroll smoothly.
    let mut state = TuiState::new_demo("editorial-light", None);
    let _ = draw_to_buffer(&mut state, 120, 16);
    assert!(state.metrics.reader_content_len > state.metrics.reader_viewport_rows);

    for pane in [FocusPane::Docs, FocusPane::Outline] {
        state.focus = pane;
        state.reader_scroll = 0;

        // `Shift+J` scrolls reader preview down by 3 without leaving `pane`.
        handle_key_event(&mut state, key(KeyCode::Char('J'), KeyModifiers::SHIFT));
        assert_eq!(state.focus, pane);
        assert_eq!(state.reader_scroll, 3);

        // `Shift+K` scrolls reader preview back up by 3.
        handle_key_event(&mut state, key(KeyCode::Char('K'), KeyModifiers::SHIFT));
        assert_eq!(state.focus, pane);
        assert_eq!(state.reader_scroll, 0);

        // Korean `Shift+ㅓ` -> `J`, `Shift+ㅏ` -> `K`.
        handle_key_event(&mut state, key(KeyCode::Char('ㅓ'), KeyModifiers::SHIFT));
        assert_eq!(state.focus, pane);
        assert_eq!(state.reader_scroll, 3);
        handle_key_event(&mut state, key(KeyCode::Char('ㅏ'), KeyModifiers::SHIFT));
        assert_eq!(state.reader_scroll, 0);

        // `Ctrl+D` / `Ctrl+U` half-page preview scroll (plus Korean `Ctrl+ㅇ` / `Ctrl+ㅕ`).
        let half = (state.metrics.reader_viewport_rows / 2).max(1);
        handle_key_event(&mut state, key(KeyCode::Char('d'), KeyModifiers::CONTROL));
        assert_eq!(state.focus, pane);
        assert_eq!(state.reader_scroll, half);
        handle_key_event(&mut state, key(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(state.reader_scroll, 0);

        handle_key_event(&mut state, key(KeyCode::Char('ㅇ'), KeyModifiers::CONTROL));
        assert_eq!(state.reader_scroll, half);
        handle_key_event(&mut state, key(KeyCode::Char('ㅕ'), KeyModifiers::CONTROL));
        assert_eq!(state.reader_scroll, 0);
    }

    // `Ctrl+D` / `Ctrl+U` also work when focused directly on Reader.
    state.focus = FocusPane::Reader;
    state.reader_scroll = 0;
    handle_key_event(&mut state, key(KeyCode::Char('d'), KeyModifiers::CONTROL));
    assert!(state.reader_scroll > 0);
    handle_key_event(&mut state, key(KeyCode::Char('u'), KeyModifiers::CONTROL));
    assert_eq!(state.reader_scroll, 0);
}

#[test]
fn s2_3_and_s2_5_editor_handoff_gating_and_destructive_uppercase_y_confirm() {
    let mut state = TuiState::new_demo("editorial-light", None);
    let _ = draw_to_buffer(&mut state, 120, 30);

    // Demo mode is read-only: pressing `e` or Korean `ㄷ` shows clear toast, never launches editor.
    handle_key_event(&mut state, key(KeyCode::Char('e'), KeyModifiers::NONE));
    assert!(!state.pending_external_edit);
    assert!(state
        .toast
        .as_deref()
        .is_some_and(|t| t.contains("Read-only mode")));

    state.toast = None;
    handle_key_event(&mut state, key(KeyCode::Char('ㄷ'), KeyModifiers::NONE));
    assert!(!state.pending_external_edit);
    assert!(state
        .toast
        .as_deref()
        .is_some_and(|t| t.contains("Read-only mode")));

    // Writable live state queues external editor launch on `e`.
    state.demo_mode = false;
    state.read_only = false;
    state.account_label = "work".to_string();
    handle_key_event(&mut state, key(KeyCode::Char('e'), KeyModifiers::NONE));
    assert!(state.pending_external_edit);
    state.pending_external_edit = false;

    // Populate destructive confirm modal from simulated `$EDITOR` diff.
    let doc = state.active_doc.clone().expect("active doc");
    let updated = format!("{}\n## Added in $EDITOR\nNew line\n", doc.markdown);
    let confirm = build_edit_confirm(&doc, updated.clone());
    assert_eq!(
        confirm.spec.friction,
        ConfirmFriction::DestructiveUppercaseY
    );
    assert!(confirm.edit.added_lines >= 2);
    state.pending_confirm = Some(confirm);

    // Confirm modal renders blast-radius metadata and `Shift+Y Confirm` pill.
    let modal_txt = buffer_to_text(&draw_to_buffer(&mut state, 120, 30));
    assert!(
        modal_txt.contains("Push Markdown Edit to Google Docs"),
        "modal:\n{modal_txt}"
    );
    assert!(modal_txt.contains(&doc.doc_id), "modal:\n{modal_txt}");
    assert!(modal_txt.contains(&doc.revision_id), "modal:\n{modal_txt}");
    assert!(modal_txt.contains("Shift+Y Confirm"), "modal:\n{modal_txt}");

    // Muscle-memory `Enter`, lowercase `y`, and unshifted Korean `ㅛ` MUST be ignored!
    for rejected in [
        key(KeyCode::Enter, KeyModifiers::NONE),
        key(KeyCode::Char('y'), KeyModifiers::NONE),
        key(KeyCode::Char('ㅛ'), KeyModifiers::NONE),
    ] {
        let out = handle_key_event(&mut state, rejected);
        assert!(!out.dirty);
        assert!(state.pending_confirm.is_some());
        assert!(state.pending_push_edit.is_none());
    }

    // `Ctrl+C` cancels modal WITHOUT quitting the app.
    handle_key_event(&mut state, key(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(state.pending_confirm.is_none());
    assert!(state.pending_push_edit.is_none());
    assert!(!state.should_quit);

    // Re-open confirm modal: `Shift+Y` confirms and queues `pending_push_edit`.
    state.pending_confirm = Some(build_edit_confirm(&doc, updated.clone()));
    handle_key_event(&mut state, key(KeyCode::Char('Y'), KeyModifiers::SHIFT));
    assert!(state.pending_confirm.is_none());
    let queued = state.pending_push_edit.take().expect("confirmed push edit");
    assert_eq!(queued.doc_id, doc.doc_id);
    assert_eq!(queued.updated_markdown, updated);

    // Korean `Shift+ㅛ` -> `'Y'` also confirms cleanly!
    state.pending_confirm = Some(build_edit_confirm(&doc, updated));
    handle_key_event(&mut state, key(KeyCode::Char('ㅛ'), KeyModifiers::SHIFT));
    assert!(state.pending_confirm.is_none());
    assert!(state.pending_push_edit.is_some());
}

#[test]
fn s2_4_action_registry_which_key_leader_chords_popup_and_expiry() {
    // Verify SSOT registry surfaces hints, palette items, help groups, and leader chords.
    assert!(!GDOCS_ACTIONS.hint_items(FocusPane::Reader).is_empty());
    assert!(!GDOCS_ACTIONS.help_groups().is_empty());
    assert!(GDOCS_ACTIONS
        .palette_items(FocusPane::Reader, "zoom")
        .iter()
        .any(|a| a.id == GdocsActionId::ToggleZoom));
    assert_eq!(
        GDOCS_ACTIONS.resolve_leader_chord('g', 'd', FocusPane::Reader),
        Some(GdocsActionId::GoDocs)
    );
    assert_eq!(
        GDOCS_ACTIONS.resolve_leader_chord('y', 'l', FocusPane::Reader),
        Some(GdocsActionId::YankUrl)
    );

    let mut state = TuiState::new_demo("editorial-light", None);
    let _ = draw_to_buffer(&mut state, 120, 20);

    // `g` opens `which-key` Go popup card.
    handle_key_event(&mut state, key(KeyCode::Char('g'), KeyModifiers::NONE));
    assert_eq!(state.leader.map(|l| l.leader), Some('g'));
    let go_popup = buffer_to_text(&draw_to_buffer(&mut state, 120, 20));
    assert!(go_popup.contains("g · Go"), "popup:\n{go_popup}");
    assert!(go_popup.contains("Go to Documents"), "popup:\n{go_popup}");
    assert!(go_popup.contains("Esc Cancel"), "popup:\n{go_popup}");

    // `d` completes `gd` -> focuses Documents and closes leader popup.
    handle_key_event(&mut state, key(KeyCode::Char('d'), KeyModifiers::NONE));
    assert!(state.leader.is_none());
    assert_eq!(state.focus, FocusPane::Docs);

    // `go` -> Outline, `gr` -> Reader, `gc` -> opens & focuses Comments.
    handle_key_event(&mut state, key(KeyCode::Char('g'), KeyModifiers::NONE));
    handle_key_event(&mut state, key(KeyCode::Char('o'), KeyModifiers::NONE));
    assert_eq!(state.focus, FocusPane::Outline);

    handle_key_event(&mut state, key(KeyCode::Char('g'), KeyModifiers::NONE));
    handle_key_event(&mut state, key(KeyCode::Char('r'), KeyModifiers::NONE));
    assert_eq!(state.focus, FocusPane::Reader);

    assert!(!state.show_comments);
    handle_key_event(&mut state, key(KeyCode::Char('g'), KeyModifiers::NONE));
    handle_key_event(&mut state, key(KeyCode::Char('c'), KeyModifiers::NONE));
    assert!(state.show_comments);
    assert_eq!(state.focus, FocusPane::Comments);

    // `G` jumps directly to bottom, `gg` jumps back to top.
    state.focus = FocusPane::Reader;
    handle_key_event(&mut state, key(KeyCode::Char('G'), KeyModifiers::SHIFT));
    assert!(state.reader_scroll > 0);
    handle_key_event(&mut state, key(KeyCode::Char('g'), KeyModifiers::NONE));
    handle_key_event(&mut state, key(KeyCode::Char('g'), KeyModifiers::NONE));
    assert_eq!(state.reader_scroll, 0);

    // `y` Yank leader popup + `yl` (URL), `ym` (Markdown), `yi` (Doc ID).
    handle_key_event(&mut state, key(KeyCode::Char('y'), KeyModifiers::NONE));
    let yank_popup = buffer_to_text(&draw_to_buffer(&mut state, 120, 20));
    assert!(yank_popup.contains("y · Yank"), "popup:\n{yank_popup}");
    let url_out = handle_key_event(&mut state, key(KeyCode::Char('l'), KeyModifiers::NONE));
    assert!(url_out
        .copied_text
        .as_deref()
        .is_some_and(|u| u.starts_with("https://docs.google.com/")));
    assert!(state.pending_osc52.is_some());

    handle_key_event(&mut state, key(KeyCode::Char('y'), KeyModifiers::NONE));
    let md_out = handle_key_event(&mut state, key(KeyCode::Char('m'), KeyModifiers::NONE));
    assert!(md_out
        .copied_text
        .as_deref()
        .is_some_and(|m| m.contains("BiteFoundry")));

    // Korean IME `ㅛ` + `ㅑ` -> `yi` copies Doc ID!
    handle_key_event(&mut state, key(KeyCode::Char('ㅛ'), KeyModifiers::NONE));
    let id_out = handle_key_event(&mut state, key(KeyCode::Char('ㅑ'), KeyModifiers::NONE));
    assert_eq!(id_out.copied_text.as_deref(), Some(DEMO_DOC_SPEC_ID));

    // Korean IME `ㅎ` -> `g` leader, `Esc` cancels cleanly.
    handle_key_event(&mut state, key(KeyCode::Char('ㅎ'), KeyModifiers::NONE));
    assert_eq!(state.leader.map(|l| l.leader), Some('g'));
    handle_key_event(&mut state, key(KeyCode::Esc, KeyModifiers::NONE));
    assert!(state.leader.is_none());

    // Leader auto-expiry via `WHICH_KEY_TIMEOUT` (zero polling).
    let start = Instant::now();
    state.leader = Some(LeaderState::new('g', start));
    assert!(!state.expire_leader(start + Duration::from_secs(1)));
    assert!(state.leader.is_some());
    assert!(state.expire_leader(start + WHICH_KEY_TIMEOUT));
    assert!(state.leader.is_none());
}

#[test]
fn s2_5_non_interactive_ansi_print_mode_honors_truecolor_and_no_color() {
    let ws = DemoWorkspace::default_workspace();
    let doc = ws
        .get_doc(
            DEMO_DOC_SPEC_ID,
            &ParseOptions {
                full: true,
                ..ParseOptions::default()
            },
        )
        .expect("demo spec doc");

    let no_color = render_doc_ansi_string(
        &doc,
        88,
        Some("editorial-light"),
        TerminalColorTier::NoColor,
        ASCII_ICONS,
    );
    assert!(
        !no_color.as_bytes().contains(&0x1b),
        "NoColor print output MUST contain zero ESC bytes"
    );
    assert!(no_color.contains("[D] "));
    assert!(no_color.contains(&doc.title));
    assert!(no_color.contains("Overview & Architecture"));

    let truecolor = render_doc_ansi_string(
        &doc,
        88,
        Some("editorial-light"),
        TerminalColorTier::TrueColor,
        UNICODE_ICONS,
    );
    assert!(
        truecolor.contains("\x1b["),
        "TrueColor print output should contain ANSI SGR sequences"
    );
    assert!(truecolor.contains("\x1b[0m"));
    assert!(truecolor.contains(&doc.title));

    // `NO_COLOR=1` and non-TTY stdout both force `TerminalColorTier::NoColor`.
    assert_eq!(
        resolve_print_color_tier(true, Some("1"), TerminalColorTier::TrueColor),
        TerminalColorTier::NoColor
    );
    assert_eq!(
        resolve_print_color_tier(false, None, TerminalColorTier::TrueColor),
        TerminalColorTier::NoColor
    );
    assert_eq!(
        resolve_print_color_tier(true, None, TerminalColorTier::Ansi256),
        TerminalColorTier::Ansi256
    );
}

#[test]
fn s2_6_four_tier_color_and_ascii_icon_matrix_renders_cleanly() {
    let catalog = EditorialPalette::builtin_catalog();
    let tiers = [
        TerminalColorTier::TrueColor,
        TerminalColorTier::Ansi256,
        TerminalColorTier::Ansi16,
        TerminalColorTier::NoColor,
    ];
    let icon_sets = [UNICODE_ICONS, ASCII_ICONS];

    assert_eq!(IconSet::resolve_with_env(true, None, None), ASCII_ICONS);
    assert_eq!(
        IconSet::resolve_with_env(false, Some("1"), None),
        ASCII_ICONS
    );
    assert_eq!(
        IconSet::resolve_with_env(false, None, Some("dumb")),
        ASCII_ICONS
    );

    for tier in tiers {
        for icons in icon_sets {
            let mut state = TuiState::new_demo("editorial-light", None);
            let tokens = catalog
                .get("editorial-light")
                .expect("editorial-light")
                .tokens
                .clone();
            state.palette = EditorialPalette::from_tokens_for_tier("editorial-light", tokens, tier);
            state.icons = icons;
            state.show_comments = true;

            // Default 3-pane workspace render (tall enough to show checklist & all comments)
            let txt = buffer_to_text(&draw_to_buffer(&mut state, 120, 44));
            if icons.is_ascii() {
                assert!(txt.contains("[D] gdocs"), "ascii frame:\n{txt}");
                assert!(txt.contains("* Demo"), "ascii frame:\n{txt}");
                assert!(txt.contains("-> Open [o]"), "ascii frame:\n{txt}");
                assert!(txt.contains("[x] "), "ascii frame:\n{txt}");
                assert!(txt.contains("[ ] "), "ascii frame:\n{txt}");
                assert!(txt.contains("@ open"), "ascii frame:\n{txt}");
                assert!(txt.contains("+ resolved"), "ascii frame:\n{txt}");
            } else {
                assert!(txt.contains("▤ gdocs"));
            }

            // Zoomed + which-key + confirm modal renders cleanly in every tier/icon combo
            state.zoomed_pane = Some(FocusPane::Reader);
            state.leader = Some(LeaderState::new('g', Instant::now()));
            let zoom_txt = buffer_to_text(&draw_to_buffer(&mut state, 120, 30));
            assert!(zoom_txt.contains("ZOOM"));
            assert!(zoom_txt.contains(if icons.is_ascii() {
                "g | Go"
            } else {
                "g · Go"
            }));

            state.leader = None;
            let doc = state.active_doc.clone().expect("active doc");
            state.pending_confirm =
                Some(build_edit_confirm(&doc, format!("{}\n+edit", doc.markdown)));
            let conf_txt = buffer_to_text(&draw_to_buffer(&mut state, 120, 30));
            let expected_confirm = if state.palette.tokens().supports_tonal_surfaces() {
                "Shift+Y Confirm"
            } else {
                "[Shift+Y] Confirm"
            };
            assert!(
                conf_txt.contains(expected_confirm),
                "expected {expected_confirm:?} for tier={tier:?} ascii={}:\n{conf_txt}",
                icons.is_ascii()
            );

            // Onboarding also renders cleanly in every tier/icon combo
            let mut ob = TuiState::new_onboarding("editorial-dark", None);
            let dark_tokens = catalog
                .get("editorial-dark")
                .expect("editorial-dark")
                .tokens
                .clone();
            ob.palette =
                EditorialPalette::from_tokens_for_tier("editorial-dark", dark_tokens, tier);
            ob.icons = icons;
            let ob_txt = buffer_to_text(&draw_to_buffer(&mut ob, 100, 28));
            assert!(ob_txt.contains("Launch Interactive Demo"));
        }
    }
}
