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
use crate::hitmap::{HitTarget, ScrollId};
use crate::palette::EditorialPalette;
use crate::state::TuiState;

use markdown::{
    parse_inline_markdown, render_table_block, wrap_inline_segments, RenderedLine, StyledSegment,
};

/// Rendered editorial document lines plus exact heading line anchors.
struct CompiledDoc {
    lines: Vec<RenderedLine>,
    section_line_map: Vec<(usize, usize)>,
}

/// Renders the center editorial Markdown reader pane, populating `state.link_hits`,
/// `state.hitmap`, and `state.metrics.section_line_map`.
pub fn render_doc_view(buf: &mut Buffer, area: Rect, state: &mut TuiState) {
    if area.width < 4 || area.height == 0 {
        return;
    }

    state.metrics.reader_area = area;
    state.hitmap.push(area, HitTarget::ReaderBody(area));

    // Reserve rightmost 1 col for hairline scrollbar, plus generous 2-col side padding.
    let pad_x: u16 = if area.width >= 30 { 2 } else { 1 };
    let content_x = area.x.saturating_add(pad_x);
    let content_w = area
        .width
        .saturating_sub(pad_x.saturating_mul(2))
        .saturating_sub(1);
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

    let compiled = compile_doc_lines(doc, usize::from(content_w), &state.palette);
    let total_lines = compiled.lines.len();
    let viewport_rows = usize::from(area.height);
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
        let y = area.y.saturating_add(row_offset as u16);
        paint_line(buf, content_x, y, content_w, line, &mut state.link_hits);
    }

    let track = Rect::new(area.right().saturating_sub(1), area.y, 1, area.height);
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

    // Quiet metadata header strip at top of document body
    let meta = if doc.tabs.len() > 1 {
        format!(
            "rev {} · {} · {} sections · {} chars",
            doc.revision_id,
            doc.tab_title,
            doc.sections.len(),
            doc.char_count
        )
    } else {
        format!(
            "rev {} · {} sections · {} chars",
            doc.revision_id,
            doc.sections.len(),
            doc.char_count
        )
    };
    lines.push(RenderedLine::plain(
        truncate_width(&meta, max_w),
        palette.muted(),
    ));
    lines.push(RenderedLine::empty());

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
            if lines.len() > 2 && lines.last().is_some_and(|l| !l.segments.is_empty()) {
                lines.push(RenderedLine::empty());
            }
            let line_idx = lines.len();
            if let Some(sec_pos) = doc.sections[next_section_cursor..]
                .iter()
                .position(|s| s.heading == heading_text && s.level == level)
            {
                let exact_idx = next_section_cursor + sec_pos;
                section_line_map.push((exact_idx, line_idx));
                next_section_cursor = exact_idx + 1;
            }
            let h_style = match level {
                1 => palette.primary_bold(),
                2 => palette.accent(),
                _ => palette.primary_bold(),
            };
            let prefix = match level {
                1 => "",
                2 => "## ",
                _ => "### ",
            };
            let full = format!("{prefix}{heading_text}");
            for wrapped in wrap_plain_text(&full, max_w) {
                lines.push(RenderedLine::plain(wrapped, h_style));
            }
            if level == 1 {
                let rule_len = UnicodeWidthStr::width(heading_text).clamp(8, max_w);
                lines.push(RenderedLine::plain("─".repeat(rule_len), palette.rule()));
            }
            lines.push(RenderedLine::empty());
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
