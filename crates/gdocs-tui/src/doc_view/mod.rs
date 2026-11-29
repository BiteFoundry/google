//! Soft editorial Markdown document reader with heading anchor tracking and `LinkHitMap`.

mod markdown;

pub use markdown::wrap_plain_text;

use bitefoundry_tui_mouse::{LinkHitMap, ScrollbarGeom};
use gdocs_core::DocDetail;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use unicode_width::UnicodeWidthStr;

use crate::chrome::{render_hairline_scrollbar, truncate_width};
use crate::hitmap::{ButtonId, HitTarget, ScrollId};
use crate::palette::EditorialPalette;
use crate::state::TuiState;

use markdown::{
    parse_inline_markdown, render_heading_lines, render_table_block, wrap_inline_segments,
    RenderedLine, StyledSegment,
};

/// Rendered editorial document lines plus exact heading line anchors.
struct CompiledDoc {
    lines: Vec<RenderedLine>,
    section_line_map: Vec<(usize, usize)>,
}

/// Renders the center editorial Markdown reader pane, populating `state.link_hits`,
/// `state.hitmap`, and `state.metrics.section_line_map`.
pub fn render_doc_view(buf: &mut Buffer, area: Rect, state: &mut TuiState) {
    if area.width < 6 || area.height == 0 {
        return;
    }

    state.metrics.reader_area = area;
    state.hitmap.push(area, HitTarget::ReaderBody(area));

    // Inset hairline scrollbar 1 col left of any adjacent divider/frame border (`area.right() - 2`),
    // with 1 col breathing space between content and scrollbar so `││` NEVER occurs!
    let pad_x: u16 = if area.width >= 30 { 2 } else { 1 };
    let content_x = area.x.saturating_add(pad_x);
    let track_x = area.right().saturating_sub(2);
    let content_w = track_x.saturating_sub(1).saturating_sub(content_x);
    if content_w < 4 {
        return;
    }

    let Some(doc) = state.active_doc.as_ref() else {
        let msg = "Select a document from the left list to start reading.";
        buf.set_stringn(
            content_x,
            area.y
                .saturating_add(1)
                .min(area.bottom().saturating_sub(1)),
            msg,
            usize::from(content_w),
            state.palette.muted(),
        );
        state.metrics.reader_content_len = 1;
        state.metrics.reader_viewport_rows = usize::from(area.height);
        state.metrics.section_line_map.clear();
        return;
    };

    // Clone only the lightweight header metadata we need before mutating `state.hitmap`.
    let header_rows = render_reader_header(
        buf,
        Rect::new(content_x, area.y, content_w, area.height),
        doc,
        state.active_tab_idx,
        &state.palette,
        state
            .hover
            .capture_enabled
            .then_some(state.hover.pos)
            .flatten(),
        &mut state.hitmap,
    );

    let body_y = area.y.saturating_add(header_rows);
    let body_h = area.height.saturating_sub(header_rows);
    if body_h == 0 {
        state.metrics.reader_content_len = 0;
        state.metrics.reader_viewport_rows = 0;
        state.metrics.section_line_map.clear();
        return;
    }

    let compiled = compile_doc_lines(doc, usize::from(content_w), &state.palette);
    let total_lines = compiled.lines.len();
    let viewport_rows = usize::from(body_h);
    state.metrics.reader_content_len = total_lines;
    state.metrics.reader_viewport_rows = viewport_rows;
    state.metrics.section_line_map = compiled.section_line_map;

    let max_scroll = total_lines.saturating_sub(viewport_rows);
    if state.reader_scroll > max_scroll {
        state.reader_scroll = max_scroll;
    }

    for (row_offset, line) in compiled
        .lines
        .iter()
        .skip(state.reader_scroll)
        .take(viewport_rows)
        .enumerate()
    {
        let y = body_y.saturating_add(row_offset as u16);
        paint_line(buf, content_x, y, content_w, line, &mut state.link_hits);
    }

    let track = Rect::new(track_x, body_y, 1, body_h);
    let geom = ScrollbarGeom::new(track, total_lines, viewport_rows, state.reader_scroll);
    render_hairline_scrollbar(
        buf,
        geom,
        &state.palette,
        state.scrollbar_drag.active_id() == Some(ScrollId::Reader),
    );
    if geom.is_scrollable() {
        state.hitmap.push(
            track,
            HitTarget::Scrollbar {
                id: ScrollId::Reader,
                geom,
            },
        );
    }
}

/// Renders the sticky editorial Reader Header (Document Title + clickable Tab pills + metadata).
///
/// Returns the number of rows consumed by the header (including its bottom subtle hairline).
fn render_reader_header(
    buf: &mut Buffer,
    area: Rect,
    doc: &DocDetail,
    active_tab_idx: usize,
    palette: &EditorialPalette,
    hover_pos: Option<ratatui::layout::Position>,
    hitmap: &mut crate::hitmap::HitMap,
) -> u16 {
    if area.height < 2 || area.width < 8 {
        return 0;
    }

    let max_w = usize::from(area.width);
    let has_multi_tabs = doc.tabs.len() > 1;
    let title_w = UnicodeWidthStr::width(doc.title.as_str());
    let tab_sep = "  ·  ";
    let tab_sep_w = UnicodeWidthStr::width(tab_sep);
    let full_tabs_w: usize = if has_multi_tabs {
        doc.tabs
            .iter()
            .map(|t| UnicodeWidthStr::width(t.title.as_str()))
            .sum::<usize>()
            + tab_sep_w.saturating_mul(doc.tabs.len().saturating_sub(1))
    } else {
        0
    };

    let inline_tabs =
        has_multi_tabs && title_w.saturating_add(3).saturating_add(full_tabs_w) <= max_w;
    let stacked_tabs = has_multi_tabs && !inline_tabs && area.height >= 7;

    // Row 0: Full untruncated Document Title (bold primary) + inline tab pills when wide enough.
    let y0 = area.y;
    let title_budget = if inline_tabs {
        max_w.saturating_sub(full_tabs_w.saturating_add(2)).max(12)
    } else {
        max_w
    };
    let rendered_title = truncate_width(&doc.title, title_budget);
    let rendered_tw = u16::try_from(UnicodeWidthStr::width(rendered_title.as_str())).unwrap_or(0);
    buf.set_stringn(
        area.x,
        y0,
        &rendered_title,
        usize::from(rendered_tw),
        palette.primary_bold(),
    );

    if inline_tabs {
        let tabs_start_x = area.right().saturating_sub(full_tabs_w as u16);
        paint_tab_pills(
            buf,
            tabs_start_x,
            y0,
            area.right().saturating_sub(tabs_start_x),
            doc,
            active_tab_idx,
            tab_sep,
            palette,
            hover_pos,
            hitmap,
        );
    }

    let mut next_y = y0.saturating_add(1);

    // Optional stacked clickable tabs row on narrower multi-pane layouts so title stays untruncated.
    if stacked_tabs && next_y < area.bottom() {
        paint_tab_pills(
            buf,
            area.x,
            next_y,
            area.width,
            doc,
            active_tab_idx,
            tab_sep,
            palette,
            hover_pos,
            hitmap,
        );
        next_y = next_y.saturating_add(1);
    } else if has_multi_tabs && !inline_tabs && !stacked_tabs {
        // Very short viewport fallback: render compact tabs at right of row 0 if space permits.
        let avail = area.width.saturating_sub(rendered_tw.saturating_add(2));
        if avail >= 10 {
            paint_tab_pills(
                buf,
                area.x.saturating_add(rendered_tw).saturating_add(2),
                y0,
                avail,
                doc,
                active_tab_idx,
                " · ",
                palette,
                hover_pos,
                hitmap,
            );
        }
    }

    // Metadata row: `rev ... · N sections · M chars · [o Open]`
    if next_y < area.bottom() {
        let meta_base = format!(
            "rev {} · {} sections · {} chars",
            doc.revision_id,
            doc.sections.len(),
            doc.char_count
        );
        let open_label = "[o Open]";
        let open_w = UnicodeWidthStr::width(open_label);
        let has_link = !doc.web_view_link.trim().is_empty();

        if has_link && max_w >= open_w + 10 {
            let left_budget = max_w.saturating_sub(open_w + 3);
            let left_fit = truncate_width(&meta_base, left_budget);
            let left_w = u16::try_from(UnicodeWidthStr::width(left_fit.as_str())).unwrap_or(0);
            buf.set_stringn(
                area.x,
                next_y,
                &left_fit,
                usize::from(left_w),
                palette.muted(),
            );
            let sep_x = area.x.saturating_add(left_w);
            buf.set_stringn(sep_x, next_y, " · ", 3, palette.muted());
            let btn_x = sep_x.saturating_add(3);
            let btn_w = u16::try_from(open_w).unwrap_or(0);
            let btn_rect = Rect::new(btn_x, next_y, btn_w, 1);
            let hovered = hover_pos.is_some_and(|p| btn_rect.contains(p));
            let btn_style = if hovered {
                palette.hover()
            } else {
                palette.muted()
            };
            buf.set_stringn(btn_x, next_y, open_label, open_w, btn_style);
            hitmap.push(btn_rect, HitTarget::Button(ButtonId::OpenInBrowser));
        } else {
            let fit = truncate_width(&meta_base, max_w);
            buf.set_stringn(area.x, next_y, &fit, max_w, palette.muted());
        }
        next_y = next_y.saturating_add(1);
    }

    // Subtle hairline separator between sticky header and scrollable Markdown body.
    if area.height >= 6 && next_y < area.bottom() {
        buf.set_stringn(area.x, next_y, "─".repeat(max_w), max_w, palette.rule());
        next_y = next_y.saturating_add(1);
    }

    next_y.saturating_sub(area.y)
}

#[allow(clippy::too_many_arguments)]
fn paint_tab_pills(
    buf: &mut Buffer,
    start_x: u16,
    y: u16,
    max_w: u16,
    doc: &DocDetail,
    active_tab_idx: usize,
    sep: &str,
    palette: &EditorialPalette,
    hover_pos: Option<ratatui::layout::Position>,
    hitmap: &mut crate::hitmap::HitMap,
) {
    let limit = start_x.saturating_add(max_w);
    let sep_w = u16::try_from(UnicodeWidthStr::width(sep)).unwrap_or(3);
    let mut cx = start_x;

    for (idx, tab) in doc.tabs.iter().enumerate() {
        if idx > 0 {
            if cx.saturating_add(sep_w) >= limit {
                break;
            }
            buf.set_stringn(cx, y, sep, usize::from(sep_w), palette.rule());
            cx = cx.saturating_add(sep_w);
        }
        let avail = usize::from(limit.saturating_sub(cx));
        if avail < 2 {
            break;
        }
        let label = truncate_width(&tab.title, avail);
        let lw = u16::try_from(UnicodeWidthStr::width(label.as_str())).unwrap_or(0);
        if lw == 0 {
            break;
        }
        let rect = Rect::new(cx, y, lw, 1);
        let hovered = hover_pos.is_some_and(|p| rect.contains(p));
        let style = if idx == active_tab_idx {
            palette.accent()
        } else if hovered {
            palette.hover()
        } else {
            palette.muted()
        };
        buf.set_stringn(cx, y, &label, usize::from(lw), style);
        hitmap.push(rect, HitTarget::TabPill(idx));
        cx = cx.saturating_add(lw);
    }
}

fn paint_line(
    buf: &mut Buffer,
    start_x: u16,
    y: u16,
    max_w: u16,
    line: &RenderedLine,
    link_hits: &mut LinkHitMap,
) {
    let mut cx = start_x;
    let limit = start_x.saturating_add(max_w);
    for seg in &line.segments {
        if cx >= limit {
            break;
        }
        let avail = usize::from(limit.saturating_sub(cx));
        let seg_w = UnicodeWidthStr::width(seg.text.as_str());
        let clipped = if seg_w > avail {
            truncate_width(&seg.text, avail)
        } else {
            seg.text.clone()
        };
        let drawn_w = u16::try_from(UnicodeWidthStr::width(clipped.as_str())).unwrap_or(0);
        if drawn_w == 0 {
            continue;
        }
        buf.set_stringn(cx, y, &clipped, usize::from(drawn_w), seg.style);
        if let Some(url) = seg.link_url.as_deref() {
            link_hits.add_span(cx, y, drawn_w, url);
        }
        cx = cx.saturating_add(drawn_w);
    }
}

fn compile_doc_lines(doc: &DocDetail, max_w: usize, palette: &EditorialPalette) -> CompiledDoc {
    let mut lines: Vec<RenderedLine> = Vec::new();
    let mut section_line_map: Vec<(usize, usize)> = Vec::new();

    let raw_lines: Vec<&str> = doc.markdown.lines().collect();
    let mut i = 0usize;
    let mut in_code_block = false;
    let mut next_section_cursor = 0usize;

    while i < raw_lines.len() {
        let raw = raw_lines[i];
        let trimmed = raw.trim();

        if trimmed.starts_with("```") {
            in_code_block = !in_code_block;
            if !in_code_block {
                lines.push(RenderedLine::empty());
            }
            i += 1;
            continue;
        }

        if in_code_block {
            let code_w = max_w.saturating_sub(2).max(4);
            let padded = format!("  {}", truncate_width(raw, code_w));
            lines.push(RenderedLine::plain(padded, palette.code_bg()));
            i += 1;
            continue;
        }

        if trimmed.is_empty() {
            if lines.last().is_some_and(|l| !l.segments.is_empty()) {
                lines.push(RenderedLine::empty());
            }
            i += 1;
            continue;
        }

        if trimmed.starts_with('|') && trimmed.ends_with('|') && trimmed.matches('|').count() >= 2 {
            let start = i;
            while i < raw_lines.len() {
                let t = raw_lines[i].trim();
                if t.starts_with('|') && t.ends_with('|') {
                    i += 1;
                } else {
                    break;
                }
            }
            render_table_block(&raw_lines[start..i], max_w, palette, &mut lines);
            lines.push(RenderedLine::empty());
            continue;
        }

        if let Some((level, heading_text)) = parse_heading_line(trimmed) {
            let line_idx = render_heading_lines(level, heading_text, max_w, palette, &mut lines);
            if let Some(sec_pos) = doc.sections[next_section_cursor..]
                .iter()
                .position(|s| s.heading == heading_text && s.level == level)
            {
                let exact_idx = next_section_cursor + sec_pos;
                section_line_map.push((exact_idx, line_idx));
                next_section_cursor = exact_idx + 1;
            }
            i += 1;
            continue;
        }

        if let Some(quoted) = trimmed.strip_prefix('>') {
            let body = quoted.trim_start();
            let quote_style = palette.body().add_modifier(Modifier::ITALIC);
            let inner_w = max_w.saturating_sub(2).max(4);
            for wrapped in
                wrap_inline_segments(parse_inline_markdown(body, quote_style, palette), inner_w)
            {
                let mut segs = Vec::with_capacity(wrapped.segments.len() + 1);
                segs.push(StyledSegment {
                    text: "▎ ".to_string(),
                    style: palette.quote_bar(),
                    link_url: None,
                });
                segs.extend(wrapped.segments);
                lines.push(RenderedLine { segments: segs });
            }
            i += 1;
            continue;
        }

        if let Some((indent_cols, marker, marker_style, rest)) = parse_list_line(raw, palette) {
            let prefix_w = indent_cols + UnicodeWidthStr::width(marker);
            let inner_w = max_w.saturating_sub(prefix_w).max(8);
            let parsed = parse_inline_markdown(rest, palette.body(), palette);
            let wrapped = wrap_inline_segments(parsed, inner_w);
            for (w_idx, wl) in wrapped.into_iter().enumerate() {
                let mut segs = Vec::with_capacity(wl.segments.len() + 2);
                if w_idx == 0 {
                    if indent_cols > 0 {
                        segs.push(StyledSegment {
                            text: " ".repeat(indent_cols),
                            style: palette.body(),
                            link_url: None,
                        });
                    }
                    segs.push(StyledSegment {
                        text: marker.to_string(),
                        style: marker_style,
                        link_url: None,
                    });
                } else {
                    segs.push(StyledSegment {
                        text: " ".repeat(prefix_w),
                        style: palette.body(),
                        link_url: None,
                    });
                }
                segs.extend(wl.segments);
                lines.push(RenderedLine { segments: segs });
            }
            i += 1;
            continue;
        }

        let inline = parse_inline_markdown(trimmed, palette.body(), palette);
        lines.extend(wrap_inline_segments(inline, max_w));
        i += 1;
    }

    if let Some(hint) = doc.compact_hint.as_deref() {
        lines.push(RenderedLine::empty());
        lines.push(RenderedLine::plain(
            truncate_width(&format!("ℹ {hint}"), max_w),
            palette.badge_warn(),
        ));
    }

    CompiledDoc {
        lines,
        section_line_map,
    }
}

fn parse_heading_line(trimmed: &str) -> Option<(u8, &str)> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) {
        let rest = trimmed[hashes..].trim();
        if !rest.is_empty() {
            return Some((hashes as u8, rest));
        }
    }
    None
}

fn parse_list_line<'a>(
    raw: &'a str,
    palette: &EditorialPalette,
) -> Option<(usize, &'static str, Style, &'a str)> {
    let leading_spaces = raw.bytes().take_while(|&b| b == b' ').count();
    let rest = &raw[leading_spaces..];
    if let Some(body) = rest
        .strip_prefix("- [x] ")
        .or_else(|| rest.strip_prefix("- [X] "))
    {
        return Some((leading_spaces, "☑ ", palette.badge_ok(), body));
    }
    if let Some(body) = rest.strip_prefix("- [ ] ") {
        return Some((leading_spaces, "☐ ", palette.muted(), body));
    }
    if let Some(body) = rest.strip_prefix("- ").or_else(|| rest.strip_prefix("* ")) {
        let glyph = if leading_spaces >= 2 { "◦ " } else { "• " };
        return Some((leading_spaces, glyph, palette.muted(), body));
    }
    None
}
