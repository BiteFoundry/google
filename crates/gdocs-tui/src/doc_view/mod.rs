//! Soft editorial Markdown document reader with heading anchor tracking and `LinkHitMap`.

mod header;
mod markdown;

pub use markdown::wrap_plain_text;

use bitefoundry_tui_mouse::{LinkHitMap, ScrollbarGeom};
use gdocs_core::DocDetail;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use crate::chrome::{render_hairline_scrollbar, truncate_width_ascii, IconSet};
use crate::hitmap::{HitTarget, ScrollId};
use crate::palette::EditorialPalette;
use crate::state::TuiState;

use header::render_reader_header;

use markdown::{
    parse_inline_markdown, render_heading_lines, render_table_block, wrap_inline_segments,
    RenderedLine, StyledSegment,
};

/// Rendered editorial document lines plus exact heading line anchors.
#[derive(Debug, Clone)]
pub(crate) struct CompiledDoc {
    lines: Vec<RenderedLine>,
    section_line_map: Vec<(usize, usize)>,
}

/// `(doc_gen, content_w, palette.resolved_id, ascii icons)` a cached [`CompiledDoc`] was built for.
pub(crate) type DocRenderKey = (u64, u16, String, bool);

/// Renders the center editorial Markdown reader pane, populating `state.link_hits`,
/// `state.hitmap`, and `state.metrics.section_line_map`.
pub fn render_doc_view(buf: &mut Buffer, area: Rect, state: &mut TuiState) {
    if area.width < 6 || area.height == 0 {
        return;
    }

    state.metrics.reader_area = area;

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
        state.hitmap.push(area, HitTarget::ReaderBody(area));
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
        state.icons,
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

    // Selection pane = scrollable body only, so logical rows stay stable while scrolling.
    let body = Rect::new(area.x, body_y, area.width, body_h);
    state.hitmap.push(body, HitTarget::ReaderBody(body));

    let ascii = state.icons.is_ascii();
    if state
        .doc_render_cache
        .as_ref()
        .is_some_and(|((g, w, theme, a), _)| {
            (*g, *w, theme.as_str(), *a)
                != (
                    state.doc_gen,
                    content_w,
                    state.palette.resolved_id.as_str(),
                    ascii,
                )
        })
    {
        state.doc_render_cache = None;
    }
    let (_, compiled) = state.doc_render_cache.get_or_insert_with(|| {
        let key = (
            state.doc_gen,
            content_w,
            state.palette.resolved_id.clone(),
            ascii,
        );
        let compiled = compile_doc_lines(doc, usize::from(content_w), &state.palette, state.icons);
        (key, compiled)
    });
    let total_lines = compiled.lines.len();
    let viewport_rows = usize::from(body_h);
    state.metrics.reader_content_len = total_lines;
    state.metrics.reader_viewport_rows = viewport_rows;
    state.metrics.section_line_map = compiled.section_line_map.clone();

    let max_scroll = total_lines.saturating_sub(viewport_rows);
    if state.reader_scroll > max_scroll {
        state.reader_scroll = max_scroll;
    }

    let links = &mut state.link_hits;
    for (row_offset, line) in compiled
        .lines
        .iter()
        .skip(state.reader_scroll)
        .take(viewport_rows)
        .enumerate()
    {
        let y = body_y.saturating_add(row_offset as u16);
        paint_line(buf, content_x, y, content_w, line, links, ascii);
    }

    let track = Rect::new(track_x, body_y, 1, body_h);
    let geom = ScrollbarGeom::new(track, total_lines, viewport_rows, state.reader_scroll);
    render_hairline_scrollbar(
        buf,
        geom,
        &state.palette,
        state.scrollbar_drag.active_id() == Some(ScrollId::Reader),
        ascii,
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
    ascii: bool,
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
            truncate_width_ascii(&seg.text, avail, ascii)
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

/// Compiles a [`DocDetail`]'s Markdown into styled Ratatui [`Line`] slices for non-interactive
/// `-p` / `--print` and `--pager` rendering.
#[must_use]
pub fn compile_doc_to_ratatui_lines(
    doc: &DocDetail,
    max_w: usize,
    palette: &EditorialPalette,
    icons: IconSet,
) -> Vec<Line<'static>> {
    let compiled = compile_doc_lines(doc, max_w, palette, icons);
    compiled
        .lines
        .into_iter()
        .map(|line| {
            let spans: Vec<Span<'static>> = line
                .segments
                .into_iter()
                .map(|seg| Span::styled(seg.text, seg.style))
                .collect();
            Line::from(spans)
        })
        .collect()
}

fn compile_doc_lines(
    doc: &DocDetail,
    max_w: usize,
    palette: &EditorialPalette,
    icons: IconSet,
) -> CompiledDoc {
    let ascii = icons.is_ascii();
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
            let padded = format!("  {}", truncate_width_ascii(raw, code_w, ascii));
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
            render_table_block(&raw_lines[start..i], max_w, palette, ascii, &mut lines);
            lines.push(RenderedLine::empty());
            continue;
        }

        // Plain-text banner section (`======\nTitle\n======` or `------\nTitle\n------`)
        if i + 2 < raw_lines.len()
            && is_banner_rule(trimmed)
            && is_banner_rule(raw_lines[i + 2].trim())
        {
            let banner_title = raw_lines[i + 1].trim();
            if !banner_title.is_empty() && !is_banner_rule(banner_title) {
                let level = if trimmed.starts_with('=') { 1 } else { 2 };
                let line_idx =
                    render_heading_lines(level, banner_title, max_w, palette, ascii, &mut lines);
                if let Some(sec_pos) = doc.sections[next_section_cursor..]
                    .iter()
                    .position(|s| s.heading == banner_title && s.level == level)
                {
                    let exact_idx = next_section_cursor + sec_pos;
                    section_line_map.push((exact_idx, line_idx));
                    next_section_cursor = exact_idx + 1;
                }
                i += 3;
                continue;
            }
        }

        // Standalone horizontal rule (`---`, `===`, `***`) -> clean hairline
        if is_horizontal_rule(trimmed) {
            lines.push(RenderedLine::plain(
                if ascii { "-" } else { "─" }.repeat(max_w.min(48)),
                palette.rule(),
            ));
            i += 1;
            continue;
        }

        if let Some((level, heading_text)) = parse_heading_line(trimmed) {
            let line_idx =
                render_heading_lines(level, heading_text, max_w, palette, ascii, &mut lines);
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

        // Standalone bracketed callout banner (e.g. `[Build with Qwen: ...]` or `[프로젝트명: ...]`)
        if trimmed.starts_with('[')
            && trimmed.ends_with(']')
            && !trimmed.contains("](")
            && trimmed.len() >= 4
        {
            let inner = trimmed[1..trimmed.len() - 1].trim();
            if !inner.is_empty() {
                let inner_w = max_w.saturating_sub(2).max(4);
                for wrapped in wrap_inline_segments(
                    parse_inline_markdown(inner, palette.primary_bold(), palette),
                    inner_w,
                ) {
                    let mut segs = Vec::with_capacity(wrapped.segments.len() + 1);
                    segs.push(StyledSegment {
                        text: if ascii { "| " } else { "┃ " }.to_string(),
                        style: palette.active_bar(),
                        link_url: None,
                    });
                    segs.extend(wrapped.segments);
                    lines.push(RenderedLine { segments: segs });
                }
                i += 1;
                continue;
            }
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
                    text: if ascii { "| " } else { "▎ " }.to_string(),
                    style: palette.quote_bar(),
                    link_url: None,
                });
                segs.extend(wrapped.segments);
                lines.push(RenderedLine { segments: segs });
            }
            i += 1;
            continue;
        }

        if let Some((indent_cols, marker, marker_style, is_numbered, rest)) =
            parse_list_line(raw, palette, icons)
        {
            let prefix_w = indent_cols + UnicodeWidthStr::width(marker.as_str());
            let inner_w = max_w.saturating_sub(prefix_w).max(8);
            let parsed = parse_lead_in_or_inline(rest, palette.body(), palette, is_numbered);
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
                        text: marker.clone(),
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

        // Concise Key: Value metadata lines (e.g. `이름: 김가경`, `GitHub 프로필 URL: https://...`)
        if let Some((key_part, val_part)) = split_key_value_line(trimmed) {
            let mut segs = Vec::new();
            segs.push(StyledSegment {
                text: key_part.to_string(),
                style: palette.sub_accent(),
                link_url: None,
            });
            segs.push(StyledSegment {
                text: ": ".to_string(),
                style: palette.rule(),
                link_url: None,
            });
            segs.extend(parse_inline_markdown(val_part, palette.body(), palette));
            lines.extend(wrap_inline_segments(segs, max_w));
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
            truncate_width_ascii(&format!("{} {hint}", icons.info), max_w, ascii),
            palette.badge_warn(),
        ));
    }

    CompiledDoc {
        lines,
        section_line_map,
    }
}

fn is_banner_rule(trimmed: &str) -> bool {
    trimmed.len() >= 6 && (trimmed.bytes().all(|b| b == b'=') || trimmed.bytes().all(|b| b == b'-'))
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    trimmed.len() >= 3
        && (trimmed.bytes().all(|b| b == b'-')
            || trimmed.bytes().all(|b| b == b'=')
            || trimmed.bytes().all(|b| b == b'*'))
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
    icons: IconSet,
) -> Option<(usize, String, Style, bool, &'a str)> {
    let leading_spaces = raw.bytes().take_while(|&b| b == b' ').count();
    let rest = &raw[leading_spaces..];
    if let Some(body) = rest
        .strip_prefix("- [x] ")
        .or_else(|| rest.strip_prefix("- [X] "))
    {
        return Some((
            leading_spaces,
            format!("{} ", icons.check_on),
            palette.badge_ok(),
            false,
            body,
        ));
    }
    if let Some(body) = rest.strip_prefix("- [ ] ") {
        return Some((
            leading_spaces,
            format!("{} ", icons.check_off),
            palette.muted(),
            false,
            body,
        ));
    }
    if let Some(body) = rest.strip_prefix("- ").or_else(|| rest.strip_prefix("* ")) {
        let (glyph, style) = if leading_spaces >= 2 {
            (
                if icons.is_ascii() { "- " } else { "◦ " },
                palette.sub_accent(),
            )
        } else {
            (if icons.is_ascii() { "* " } else { "• " }, palette.accent())
        };
        return Some((leading_spaces, glyph.to_string(), style, false, body));
    }
    // Numbered items (`1. ...`, `2. ...`)
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=3).contains(&digits) && rest[digits..].starts_with(". ") {
        let body = &rest[digits + 2..];
        if !body.is_empty() {
            let marker = format!("{}. ", &rest[..digits]);
            return Some((leading_spaces, marker, palette.accent(), true, body));
        }
    }
    // Parenthesized sub-items (`(1) ...`, `(2) ...`)
    if let Some(after_open) = rest.strip_prefix('(') {
        let p_digits = after_open.bytes().take_while(u8::is_ascii_digit).count();
        if (1..=2).contains(&p_digits) && after_open[p_digits..].starts_with(") ") {
            let body = &after_open[p_digits + 2..];
            if !body.is_empty() {
                let marker = format!("({}) ", &after_open[..p_digits]);
                return Some((leading_spaces, marker, palette.warm_accent(), false, body));
            }
        }
    }
    None
}

fn split_key_value_line(trimmed: &str) -> Option<(&str, &str)> {
    let (key, val) = trimmed.split_once(": ")?;
    let key = key.trim();
    let val = val.trim();
    if key.is_empty() || val.is_empty() {
        return None;
    }
    if key.contains("http") || key.starts_with('[') || key.starts_with('`') {
        return None;
    }
    let kw = UnicodeWidthStr::width(key);
    if !(2..=28).contains(&kw) {
        return None;
    }
    Some((key, val))
}

fn parse_lead_in_or_inline(
    rest: &str,
    base_style: Style,
    palette: &EditorialPalette,
    is_numbered: bool,
) -> Vec<StyledSegment> {
    if let Some((lead, tail)) = split_key_value_line(rest) {
        let mut segs = Vec::new();
        segs.push(StyledSegment {
            text: lead.to_string(),
            style: palette.primary_bold(),
            link_url: None,
        });
        segs.push(StyledSegment {
            text: ": ".to_string(),
            style: palette.rule(),
            link_url: None,
        });
        segs.extend(parse_inline_markdown(tail, base_style, palette));
        return segs;
    }
    // Concise heading-like numbered item (no sentence-ending period, <= 56 display cols)
    let rw = UnicodeWidthStr::width(rest);
    if is_numbered
        && rw <= 56
        && !rest.ends_with('.')
        && !rest.ends_with("다.")
        && !rest.contains("http://")
        && !rest.contains("https://")
        && !rest.contains("**")
        && !rest.contains('`')
    {
        return vec![StyledSegment {
            text: rest.to_string(),
            style: palette.primary_bold(),
            link_url: None,
        }];
    }
    parse_inline_markdown(rest, base_style, palette)
}
