//! Frameless RTT-style Onboarding screen and floating modals (`ThemePicker`, `Search`,
//! `CommandPalette`, `Help`) with `clear_box_area` CJK border protection.

use bitefoundry_theme::draw_theme_picker_layout;
use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

use crate::chrome::{clear_box_area, truncate_width};
use crate::hitmap::{ButtonId, HitTarget};
use crate::state::{OverlayState, TuiState};

/// Renders the calm, frameless onboarding view when launched unauthenticated without `--demo`.
pub fn render_onboarding(frame: &mut Frame, inner: Rect, state: &mut TuiState) {
    if inner.width < 20 || inner.height < 8 {
        return;
    }

    let col_w = inner.width.saturating_sub(6).min(68);
    let x = inner.x + inner.width.saturating_sub(col_w) / 2;
    let content_h: u16 = 18;
    let y = inner.y + inner.height.saturating_sub(content_h) / 2;

    let buf = frame.buffer_mut();
    let p = &state.palette;
    let w = usize::from(col_w);

    let mut row = y;
    let put = |buf: &mut ratatui::buffer::Buffer,
               r: &mut u16,
               text: &str,
               style: ratatui::style::Style| {
        if *r < inner.bottom() {
            buf.set_stringn(x, *r, truncate_width(text, w), w, style);
            *r = r.saturating_add(1);
        }
    };

    put(
        buf,
        &mut row,
        "▤ gdocs — Google Docs in your terminal",
        p.accent(),
    );
    put(buf, &mut row, &"━".repeat(w.min(40)), p.brand_rule());
    row = row.saturating_add(1);

    put(
        buf,
        &mut row,
        "No Google Workspace account is signed in yet. Open any public link",
        p.body(),
    );
    put(
        buf,
        &mut row,
        "with zero login, try the offline demo, or sign in below:",
        p.body(),
    );
    row = row.saturating_add(1);

    // Clickable primary CTA button
    if row < inner.bottom() {
        let btn_label = "[ Launch Interactive Demo (d) ]";
        let bw = u16::try_from(UnicodeWidthStr::width(btn_label))
            .unwrap_or(0)
            .min(col_w);
        let btn_rect = Rect::new(x, row, bw, 1);
        let hovered = state.hover.is_hovered(btn_rect);
        let btn_style = if hovered { p.selected() } else { p.accent() };
        buf.set_stringn(x, row, btn_label, usize::from(bw), btn_style);
        state
            .hitmap
            .push(btn_rect, HitTarget::Button(ButtonId::LaunchDemo));
        row = row.saturating_add(2);
    }

    put(
        buf,
        &mut row,
        "Zero-Login Public Shared Link:",
        p.primary_bold(),
    );
    put(
        buf,
        &mut row,
        "  gdocs \"https://docs.google.com/document/d/<DOC_ID>/edit\"",
        p.body(),
    );
    row = row.saturating_add(1);

    put(
        buf,
        &mut row,
        "Connect your Google account (private docs & editing):",
        p.primary_bold(),
    );
    put(
        buf,
        &mut row,
        "  1. OAuth JSON       gdocs login --oauth-file auto",
        p.body(),
    );
    put(
        buf,
        &mut row,
        "  2. gcloud ADC       gdocs login --adc",
        p.body(),
    );
    put(
        buf,
        &mut row,
        "  3. Service Account  gdocs login --service-account <KEY.json>",
        p.body(),
    );
    row = row.saturating_add(1);
    put(
        buf,
        &mut row,
        "Tip: Press Ctrl+T to compare all 16 themes live, or ? for help.",
        p.muted(),
    );
}

/// Renders whichever floating modal overlay is active, guarding CJK borders via `clear_box_area`
/// and clearing background `hitmap` + `link_hits` so background panes cannot be clicked through.
pub fn render_overlay(frame: &mut Frame, area: Rect, state: &mut TuiState) {
    if !state.overlay.is_open() {
        state.theme_picker_layout = Default::default();
        return;
    }

    // Prevent click-through onto underlying panes or inline links while modal is open.
    state.hitmap.clear();
    state.link_hits.clear();
    state.hitmap.push(area, HitTarget::OverlayBackdrop);

    // Take overlay temporarily to avoid simultaneous mutable borrows of `state`.
    let mut overlay = std::mem::take(&mut state.overlay);
    match &mut overlay {
        OverlayState::None => {}
        OverlayState::ThemePicker(picker) => {
            if area.width >= 12 && area.height >= 6 {
                let modal_w = area.width.saturating_sub(4).clamp(36.min(area.width), 66);
                let modal_h = area.height.saturating_sub(2).clamp(10.min(area.height), 22);
                let modal_x = area.x + area.width.saturating_sub(modal_w) / 2;
                let modal_y = area.y + area.height.saturating_sub(modal_h) / 2;
                let modal_rect = Rect::new(modal_x, modal_y, modal_w, modal_h);
                clear_box_area(frame.buffer_mut(), modal_rect);
            }
            let layout = draw_theme_picker_layout(
                frame,
                area,
                picker,
                state.palette.tokens(),
                state.theme_picker_hover,
            );
            state
                .hitmap
                .push(layout.modal_area, HitTarget::OverlayBody(layout.modal_area));
            state.theme_picker_layout = layout;
        }
        OverlayState::Search {
            query,
            hits,
            selected,
        } => {
            render_search_modal(frame, area, query, hits, *selected, state);
        }
        OverlayState::CommandPalette { query, selected } => {
            render_command_palette_modal(frame, area, query, *selected, state);
        }
        OverlayState::Help { scroll } => {
            render_help_modal(frame, area, *scroll, state);
        }
    }
    state.overlay = overlay;
}

fn centered_modal(area: Rect, max_w: u16, max_h: u16) -> Rect {
    let w = area
        .width
        .saturating_sub(4)
        .clamp(24.min(area.width), max_w);
    let h = area
        .height
        .saturating_sub(2)
        .clamp(8.min(area.height), max_h);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

fn render_search_modal(
    frame: &mut Frame,
    area: Rect,
    query: &str,
    hits: &[gdocs_core::DocSearchHit],
    selected: usize,
    state: &mut TuiState,
) {
    let modal = centered_modal(area, 68, 18);
    clear_box_area(frame.buffer_mut(), modal);
    state.hitmap.push(modal, HitTarget::OverlayBody(modal));

    let p = &state.palette;
    let surface = p.modal_surface();
    let title = format!(" Search Documents ({}) ", hits.len());
    let block = Block::default()
        .title(Span::styled(title, p.primary_bold()))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(p.rule_focused())
        .style(surface);
    let inner = block.inner(modal);
    frame.render_widget(block, modal);
    if inner.width < 6 || inner.height < 3 {
        return;
    }

    let prompt_line = Line::from(vec![
        Span::styled(" / ", p.accent()),
        if query.is_empty() {
            Span::styled("Type to search title or content (한글/FTS5)…", p.muted())
        } else {
            Span::styled(query, p.primary())
        },
        Span::styled("▏", p.accent()),
    ]);
    frame.render_widget(
        Paragraph::new(prompt_line).style(surface),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );

    let list_y = inner.y.saturating_add(1);
    let list_h = usize::from(inner.height.saturating_sub(2));
    let w = usize::from(inner.width);
    let buf = frame.buffer_mut();

    if hits.is_empty() {
        buf.set_stringn(
            inner.x.saturating_add(2),
            list_y,
            "No matching documents.",
            w.saturating_sub(2),
            p.muted(),
        );
    } else {
        for (idx, hit) in hits.iter().enumerate().take(list_h) {
            let y = list_y.saturating_add(idx as u16);
            let row_rect = Rect::new(inner.x, y, inner.width, 1);
            let is_sel = idx == selected;
            let hovered = !is_sel && state.hover.is_hovered(row_rect);
            let style = if is_sel {
                p.selected()
            } else if hovered {
                p.hover()
            } else {
                p.primary()
            };
            let prefix = if is_sel { "▸ " } else { "  " };
            let line_txt = format!("{prefix}{}  [{}]", hit.title, hit.source);
            let fit = truncate_width(&line_txt, w);
            let pad = w.saturating_sub(UnicodeWidthStr::width(fit.as_str()));
            buf.set_stringn(inner.x, y, format!("{fit}{}", " ".repeat(pad)), w, style);
            state.hitmap.push(row_rect, HitTarget::OverlayItem(idx));
        }
    }

    let footer_y = inner.bottom().saturating_sub(1);
    buf.set_stringn(
        inner.x.saturating_add(1),
        footer_y,
        truncate_width("↑/↓ Select · Enter Open · Esc Close", w.saturating_sub(1)),
        w.saturating_sub(1),
        p.muted(),
    );
}

fn render_command_palette_modal(
    frame: &mut Frame,
    area: Rect,
    query: &str,
    selected: usize,
    state: &mut TuiState,
) {
    let commands = TuiState::filtered_commands(query);
    let modal = centered_modal(area, 62, 16);
    clear_box_area(frame.buffer_mut(), modal);
    state.hitmap.push(modal, HitTarget::OverlayBody(modal));

    let p = &state.palette;
    let surface = p.modal_surface();
    let block = Block::default()
        .title(Span::styled(" Command Palette ", p.primary_bold()))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(p.rule_focused())
        .style(surface);
    let inner = block.inner(modal);
    frame.render_widget(block, modal);
    if inner.width < 6 || inner.height < 3 {
        return;
    }

    let prompt = Line::from(vec![
        Span::styled(" > ", p.accent()),
        if query.is_empty() {
            Span::styled("Filter commands…", p.muted())
        } else {
            Span::styled(query, p.primary())
        },
        Span::styled("▏", p.accent()),
    ]);
    frame.render_widget(
        Paragraph::new(prompt).style(surface),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );

    let list_y = inner.y.saturating_add(1);
    let list_h = usize::from(inner.height.saturating_sub(2));
    let w = usize::from(inner.width);
    let buf = frame.buffer_mut();

    for (idx, cmd) in commands.iter().enumerate().take(list_h) {
        let y = list_y.saturating_add(idx as u16);
        let row_rect = Rect::new(inner.x, y, inner.width, 1);
        let is_sel = idx == selected;
        let hovered = !is_sel && state.hover.is_hovered(row_rect);
        let style = if is_sel {
            p.selected()
        } else if hovered {
            p.hover()
        } else {
            p.primary()
        };
        let sc = format!("[{}]", cmd.shortcut);
        let sc_w = UnicodeWidthStr::width(sc.as_str());
        let label_budget = w.saturating_sub(sc_w + 3).max(4);
        let prefix = if is_sel { "▸ " } else { "  " };
        let left = truncate_width(&format!("{prefix}{}", cmd.label), label_budget);
        let pad = w.saturating_sub(UnicodeWidthStr::width(left.as_str()) + sc_w + 1);
        let row_text = format!("{left}{}{sc} ", " ".repeat(pad));
        buf.set_stringn(inner.x, y, &row_text, w, style);
        state.hitmap.push(row_rect, HitTarget::OverlayItem(idx));
    }

    let footer_y = inner.bottom().saturating_sub(1);
    buf.set_stringn(
        inner.x.saturating_add(1),
        footer_y,
        truncate_width("↑/↓ Navigate · Enter Run · Esc Close", w.saturating_sub(1)),
        w.saturating_sub(1),
        p.muted(),
    );
}

fn render_help_modal(frame: &mut Frame, area: Rect, scroll: usize, state: &mut TuiState) {
    let modal = centered_modal(area, 64, 22);
    clear_box_area(frame.buffer_mut(), modal);
    state.hitmap.push(modal, HitTarget::OverlayBody(modal));

    let p = &state.palette;
    let surface = p.modal_surface();
    let block = Block::default()
        .title(Span::styled(
            " gdocs Help — Keyboard & Mouse ",
            p.primary_bold(),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(p.rule_focused())
        .style(surface);
    let inner = block.inner(modal);
    frame.render_widget(block, modal);
    if inner.width < 10 || inner.height < 4 {
        return;
    }

    let rows: &[(&str, &str)] = &[
        ("Navigation", ""),
        ("  j / k · ↑ / ↓", "Scroll active pane or move selection"),
        (
            "  Tab / Shift+Tab",
            "Cycle focus (Docs → Outline → Reader → Comments)",
        ),
        ("  [ / ]", "Switch previous / next document tab"),
        ("  Enter", "Open selected doc or jump to outline section"),
        ("  r", "Refresh documents from Google Drive"),
        ("  c", "Toggle Comments sidebar"),
        ("  /  or  Ctrl+F", "Search documents (FTS5 + Korean/CJK)"),
        ("  Ctrl+K", "Open Command Palette"),
        ("  Ctrl+T", "Open live Theme Picker (16 presets)"),
        ("  o", "Open active document in web browser"),
        ("  0", "Reset dragged pane widths to default"),
        ("  q / Esc", "Close modal or quit gdocs"),
        ("Mouse & IME", ""),
        (
            "  Click",
            "Select doc, outline heading, tab pill, or inline link",
        ),
        ("  Drag Reader", "Select text & copy via Clipboard + OSC 52"),
        (
            "  Drag Divider",
            "Resize panes (double-click divider to reset)",
        ),
        (
            "  Alt+M",
            "Toggle mouse capture for native terminal selection",
        ),
        (
            "  한글 두벌식",
            "Command shortcuts work under Korean IME (ㅂ→q, ㄱ→r, ㅐ→o, ㅊ→c)",
        ),
    ];

    let body_h = usize::from(inner.height.saturating_sub(1));
    let w = usize::from(inner.width);
    let buf = frame.buffer_mut();
    let hover_pos: Option<Position> = state.hover.pos;
    let _ = hover_pos;

    for (idx, (k, desc)) in rows.iter().skip(scroll).take(body_h).enumerate() {
        let y = inner.y.saturating_add(idx as u16);
        if desc.is_empty() {
            buf.set_stringn(
                inner.x.saturating_add(1),
                y,
                k,
                w.saturating_sub(1),
                p.accent(),
            );
        } else {
            let line = format!("{:<18} {}", k, desc);
            buf.set_stringn(inner.x, y, truncate_width(&line, w), w, p.body());
        }
    }

    let footer_y = inner.bottom().saturating_sub(1);
    buf.set_stringn(
        inner.x.saturating_add(1),
        footer_y,
        truncate_width("Esc / ? / Click outside to close", w.saturating_sub(1)),
        w.saturating_sub(1),
        p.muted(),
    );
}
