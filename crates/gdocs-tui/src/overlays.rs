//! Frameless RTT-style Onboarding screen and floating modals (`ThemePicker`, `Search`,
//! `CommandPalette`, `Help`) with `clear_box_area` CJK border protection.

use bitefoundry_theme::draw_theme_picker_layout;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::symbols::border::ROUNDED;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

use crate::actions_registry::GDOCS_ACTIONS;
use crate::chrome::{
    centered_modal_rect, clear_box_area, render_help_modal as render_shared_help_modal,
    truncate_width_ascii, HelpModalConfig, ASCII_BORDER_SET,
};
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
    let ascii = state.icons.is_ascii();

    let mut row = y;
    let put = |buf: &mut ratatui::buffer::Buffer,
               r: &mut u16,
               text: &str,
               style: ratatui::style::Style| {
        if *r < inner.bottom() {
            buf.set_stringn(x, *r, truncate_width_ascii(text, w, ascii), w, style);
            *r = r.saturating_add(1);
        }
    };

    let dash = if ascii { "-" } else { "—" };
    let doc = state.icons.doc;
    let title_line = format!("{doc} gdocs {dash} Google Docs in your terminal");
    put(buf, &mut row, &title_line, p.accent());
    let rule = if ascii { "=" } else { "━" }.repeat(w.min(40));
    put(buf, &mut row, &rule, p.brand_rule());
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
    state.hitmap.push(frame.area(), HitTarget::OverlayBackdrop);

    // Take overlay temporarily to avoid simultaneous mutable borrows of `state`.
    let mut overlay = std::mem::take(&mut state.overlay);
    match &mut overlay {
        OverlayState::None => {}
        OverlayState::ThemePicker(picker) => {
            let layout = draw_theme_picker_layout(
                frame,
                area,
                picker,
                state.palette.tokens(),
                state.theme_picker_hover,
            );
            let ascii = state.icons.is_ascii();
            ascii_kit_overlay(frame.buffer_mut(), layout.modal_area, ascii);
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

// The theme, which-key, and confirm widgets use fixed one-cell chrome glyphs.
pub(crate) fn ascii_kit_overlay(buf: &mut Buffer, area: Rect, ascii: bool) {
    if !ascii {
        return;
    }
    for pos in area.positions() {
        let cell = &mut buf[pos];
        let symbol = match cell.symbol() {
            "╭" | "╮" | "╰" | "╯" => "+",
            "─" => "-",
            "│" | "▏" | "·" => "|",
            "▶" => ">",
            "•" | "▪" | "░" | "█" => "#",
            "↑" => "^",
            "↓" => "v",
            "…" => ".",
            _ => continue,
        };
        cell.set_symbol(symbol);
    }
}

fn render_search_modal(
    frame: &mut Frame,
    area: Rect,
    query: &str,
    hits: &[gdocs_core::DocSearchHit],
    selected: usize,
    state: &mut TuiState,
) {
    let modal = centered_modal_rect(area, 68, 18);
    clear_box_area(frame.buffer_mut(), modal);
    state.hitmap.push(modal, HitTarget::OverlayBody(modal));

    let p = &state.palette;
    let ascii = state.icons.is_ascii();
    let surface = p.modal_surface();
    let title = format!(" Search Documents ({}) ", hits.len());
    let block = Block::default()
        .title(Span::styled(title, p.primary_bold()))
        .borders(Borders::ALL)
        .border_set(if ascii { ASCII_BORDER_SET } else { ROUNDED })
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
            Span::styled("Type to search title or content (CJK/FTS5)...", p.muted())
        } else {
            Span::styled(query, p.primary())
        },
        Span::styled(if ascii { "|" } else { "▏" }, p.accent()),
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
            let prefix = if is_sel {
                format!("{} ", state.icons.chevron_right)
            } else {
                "  ".to_string()
            };
            let line_txt = format!("{prefix}{}  [{}]", hit.title, hit.source);
            let fit = truncate_width_ascii(&line_txt, w, ascii);
            let pad = w.saturating_sub(UnicodeWidthStr::width(fit.as_str()));
            buf.set_stringn(inner.x, y, format!("{fit}{}", " ".repeat(pad)), w, style);
            state.hitmap.push(row_rect, HitTarget::OverlayItem(idx));
        }
    }

    let footer_y = inner.bottom().saturating_sub(1);
    let hint = if ascii {
        "^/v Select | Enter Open | Esc Close"
    } else {
        "↑/↓ Select · Enter Open · Esc Close"
    };
    buf.set_stringn(
        inner.x.saturating_add(1),
        footer_y,
        truncate_width_ascii(hint, w.saturating_sub(1), ascii),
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
    let commands = GDOCS_ACTIONS.palette_items(state.focus, query);
    let modal = centered_modal_rect(area, 62, 18);
    clear_box_area(frame.buffer_mut(), modal);
    state.hitmap.push(modal, HitTarget::OverlayBody(modal));

    let p = &state.palette;
    let ascii = state.icons.is_ascii();
    let surface = p.modal_surface();
    let block = Block::default()
        .title(Span::styled(" Command Palette ", p.primary_bold()))
        .borders(Borders::ALL)
        .border_set(if ascii { ASCII_BORDER_SET } else { ROUNDED })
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
            Span::styled("Filter commands...", p.muted())
        } else {
            Span::styled(query, p.primary())
        },
        Span::styled(if ascii { "|" } else { "▏" }, p.accent()),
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
        let sc = format!("[{}]", cmd.keys.join(" "));
        let sc_w = UnicodeWidthStr::width(sc.as_str());
        let label_budget = w.saturating_sub(sc_w + 3).max(4);
        let prefix = if is_sel {
            format!("{} ", state.icons.chevron_right)
        } else {
            "  ".to_string()
        };
        let left = truncate_width_ascii(&format!("{prefix}{}", cmd.label), label_budget, ascii);
        let pad = w.saturating_sub(UnicodeWidthStr::width(left.as_str()) + sc_w + 1);
        let row_text = format!("{left}{}{sc} ", " ".repeat(pad));
        buf.set_stringn(inner.x, y, &row_text, w, style);
        state.hitmap.push(row_rect, HitTarget::OverlayItem(idx));
    }

    let footer_y = inner.bottom().saturating_sub(1);
    let hint = if ascii {
        "^/v Navigate | Enter Run | Esc Close"
    } else {
        "↑/↓ Navigate · Enter Run · Esc Close"
    };
    buf.set_stringn(
        inner.x.saturating_add(1),
        footer_y,
        truncate_width_ascii(hint, w.saturating_sub(1), ascii),
        w.saturating_sub(1),
        p.muted(),
    );
}

fn render_help_modal(frame: &mut Frame, area: Rect, scroll: usize, state: &mut TuiState) {
    let ascii = state.icons.is_ascii();
    let cfg = HelpModalConfig {
        title: "gdocs Help - Keyboard & Mouse",
        scroll,
        two_column: true,
        ascii,
    };
    let modal = render_shared_help_modal(
        frame.buffer_mut(),
        area,
        &GDOCS_ACTIONS,
        &cfg,
        &state.palette.styles,
    );
    if !modal.is_empty() {
        state.hitmap.push(modal, HitTarget::OverlayBody(modal));
    }
}
