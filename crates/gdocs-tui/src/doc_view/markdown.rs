//! Inline Markdown span parser, GFM pipe table layout, and CJK-aware soft word wrapper.

use ratatui::style::{Modifier, Style};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::chrome::truncate_width;
use crate::palette::EditorialPalette;

#[derive(Debug, Clone)]
pub(crate) struct StyledSegment {
    pub(crate) text: String,
    pub(crate) style: Style,
    pub(crate) link_url: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct RenderedLine {
    pub(crate) segments: Vec<StyledSegment>,
}

impl RenderedLine {
    pub(crate) fn empty() -> Self {
        Self {
            segments: Vec::new(),
        }
    }

    pub(crate) fn plain(text: impl Into<String>, style: Style) -> Self {
        Self {
            segments: vec![StyledSegment {
                text: text.into(),
                style,
                link_url: None,
            }],
        }
    }
}

/// Renders an editorial Markdown heading with Google Docs Native color hierarchy:
/// - H1: Google Docs Blue (`accent`) bold + Docs Blue hairline rule underneath
/// - H2: Google Workspace Teal (`sub_accent`) bold + blank breathing line above
/// - H3–H6: Editorial Indigo (`warm_accent`) bold + blank breathing line above
///
/// Returns the line index in `out` where the heading text itself begins (for Outline jump).
pub(crate) fn render_heading_lines(
    level: u8,
    heading_text: &str,
    max_w: usize,
    palette: &EditorialPalette,
    out: &mut Vec<RenderedLine>,
) -> usize {
    if !out.is_empty() && out.last().is_some_and(|l| !l.segments.is_empty()) {
        out.push(RenderedLine::empty());
    }
    let line_idx = out.len();
    let h_style = match level {
        1 => palette.accent(),
        2 => palette.sub_accent(),
        _ => palette.warm_accent(),
    };
    for wrapped in wrap_plain_text(heading_text, max_w) {
        out.push(RenderedLine::plain(wrapped, h_style));
    }
    if level == 1 {
        let rule_len = UnicodeWidthStr::width(heading_text).clamp(8, max_w);
        out.push(RenderedLine::plain(
            "─".repeat(rule_len),
            palette.brand_rule(),
        ));
    }
    out.push(RenderedLine::empty());
    line_idx
}

pub(crate) fn render_table_block(
    rows: &[&str],
    max_w: usize,
    palette: &EditorialPalette,
    out: &mut Vec<RenderedLine>,
) {
    let mut parsed_rows: Vec<Vec<String>> = Vec::new();
    for row in rows {
        let cells: Vec<String> = row
            .trim()
            .trim_matches('|')
            .split('|')
            .map(|c| c.trim().to_string())
            .collect();
        let is_sep = cells
            .iter()
            .all(|c| !c.is_empty() && c.chars().all(|ch| matches!(ch, '-' | ':' | ' ')));
        if !is_sep && !cells.is_empty() {
            parsed_rows.push(cells);
        }
    }
    if parsed_rows.is_empty() {
        return;
    }

    let col_count = parsed_rows.iter().map(Vec::len).max().unwrap_or(0);
    if col_count == 0 {
        return;
    }
    let mut col_widths = vec![3usize; col_count];
    for row in &parsed_rows {
        for (idx, cell) in row.iter().enumerate() {
            let w = UnicodeWidthStr::width(cell.as_str());
            if w > col_widths[idx] {
                col_widths[idx] = w;
            }
        }
    }

    let sep_overhead = col_count.saturating_sub(1) * 3;
    let avail = max_w.saturating_sub(sep_overhead).max(col_count * 3);
    let total_cols: usize = col_widths.iter().sum();
    if total_cols > avail {
        for w in &mut col_widths {
            *w = ((*w * avail) / total_cols.max(1)).max(3);
        }
    }

    for (r_idx, row) in parsed_rows.iter().enumerate() {
        let cell_style = if r_idx == 0 {
            palette.accent()
        } else {
            palette.body()
        };
        let mut segs = Vec::new();
        for (c_idx, col_w) in col_widths.iter().enumerate() {
            if c_idx > 0 {
                segs.push(StyledSegment {
                    text: " │ ".to_string(),
                    style: palette.rule(),
                    link_url: None,
                });
            }
            let raw_cell = row.get(c_idx).map_or("", String::as_str);
            let fit = truncate_width(raw_cell, *col_w);
            let pad = col_w.saturating_sub(UnicodeWidthStr::width(fit.as_str()));
            segs.push(StyledSegment {
                text: format!("{fit}{}", " ".repeat(pad)),
                style: cell_style,
                link_url: None,
            });
        }
        out.push(RenderedLine { segments: segs });

        if r_idx == 0 {
            let mut rule_str = String::new();
            for (c_idx, col_w) in col_widths.iter().enumerate() {
                if c_idx > 0 {
                    rule_str.push_str("─┼─");
                }
                rule_str.push_str(&"─".repeat(*col_w));
            }
            out.push(RenderedLine::plain(
                truncate_width(&rule_str, max_w),
                palette.rule(),
            ));
        }
    }
}

/// Parses inline Markdown spans (`[label](url)`, `**bold**`, `*italic*`, `` `code` ``, `~~strike~~`).
pub(crate) fn parse_inline_markdown(
    input: &str,
    base_style: Style,
    palette: &EditorialPalette,
) -> Vec<StyledSegment> {
    let mut out = Vec::new();
    let mut rest = input;
    let mut plain_buf = String::new();

    let flush_plain = |buf: &mut String, out: &mut Vec<StyledSegment>| {
        if !buf.is_empty() {
            out.push(StyledSegment {
                text: std::mem::take(buf),
                style: base_style,
                link_url: None,
            });
        }
    };

    while !rest.is_empty() {
        if rest.starts_with('[') {
            if let Some(close_bracket) = rest[1..].find("](") {
                let label = &rest[1..1 + close_bracket];
                let after_mid = &rest[1 + close_bracket + 2..];
                if let Some(close_paren) = after_mid.find(')') {
                    let url = &after_mid[..close_paren];
                    if !label.is_empty() && !url.is_empty() {
                        flush_plain(&mut plain_buf, &mut out);
                        out.push(StyledSegment {
                            text: label.to_string(),
                            style: palette.link(),
                            link_url: Some(url.to_string()),
                        });
                        rest = &after_mid[close_paren + 1..];
                        continue;
                    }
                }
            }
        }

        if rest.starts_with("https://") || rest.starts_with("http://") {
            let url_end = rest
                .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\''))
                .unwrap_or(rest.len());
            let mut candidate = &rest[..url_end];
            while let Some(last) = candidate.chars().last() {
                if matches!(last, '.' | ',' | ';' | ':' | ')' | ']' | '!') {
                    candidate = &candidate[..candidate.len() - last.len_utf8()];
                } else {
                    break;
                }
            }
            if candidate.len() > "http://a".len() {
                flush_plain(&mut plain_buf, &mut out);
                out.push(StyledSegment {
                    text: candidate.to_string(),
                    style: palette.link(),
                    link_url: Some(candidate.to_string()),
                });
                rest = &rest[candidate.len()..];
                continue;
            }
        }

        if let Some(after) = rest.strip_prefix("**") {
            if let Some(end) = after.find("**") {
                if end > 0 {
                    flush_plain(&mut plain_buf, &mut out);
                    out.push(StyledSegment {
                        text: after[..end].to_string(),
                        style: palette.primary_bold(),
                        link_url: None,
                    });
                    rest = &after[end + 2..];
                    continue;
                }
            }
        }

        if let Some(after) = rest.strip_prefix("~~") {
            if let Some(end) = after.find("~~") {
                if end > 0 {
                    flush_plain(&mut plain_buf, &mut out);
                    out.push(StyledSegment {
                        text: after[..end].to_string(),
                        style: palette.muted().add_modifier(Modifier::CROSSED_OUT),
                        link_url: None,
                    });
                    rest = &after[end + 2..];
                    continue;
                }
            }
        }

        if let Some(after) = rest.strip_prefix('`') {
            if let Some(end) = after.find('`') {
                if end > 0 {
                    flush_plain(&mut plain_buf, &mut out);
                    out.push(StyledSegment {
                        text: after[..end].to_string(),
                        style: palette.code_bg(),
                        link_url: None,
                    });
                    rest = &after[end + 1..];
                    continue;
                }
            }
        }

        if rest.starts_with('*') && !rest.starts_with("**") {
            let after = &rest[1..];
            if let Some(end) = after.find('*') {
                if end > 0 {
                    flush_plain(&mut plain_buf, &mut out);
                    out.push(StyledSegment {
                        text: after[..end].to_string(),
                        style: base_style.add_modifier(Modifier::ITALIC),
                        link_url: None,
                    });
                    rest = &after[end + 1..];
                    continue;
                }
            }
        }

        if let Some(ch) = rest.chars().next() {
            plain_buf.push(ch);
            rest = &rest[ch.len_utf8()..];
        } else {
            break;
        }
    }

    flush_plain(&mut plain_buf, &mut out);
    out
}

/// Soft-wraps styled inline segments to `max_w` terminal columns while preserving link metadata.
pub(crate) fn wrap_inline_segments(
    segments: Vec<StyledSegment>,
    max_w: usize,
) -> Vec<RenderedLine> {
    if max_w == 0 {
        return Vec::new();
    }
    let mut lines: Vec<RenderedLine> = Vec::new();
    let mut cur_segs: Vec<StyledSegment> = Vec::new();
    let mut cur_w = 0usize;

    let push_chunk =
        |cur_segs: &mut Vec<StyledSegment>, text: &str, style: Style, link_url: &Option<String>| {
            if text.is_empty() {
                return;
            }
            if let Some(last) = cur_segs.last_mut() {
                if last.style == style && last.link_url == *link_url {
                    last.text.push_str(text);
                    return;
                }
            }
            cur_segs.push(StyledSegment {
                text: text.to_string(),
                style,
                link_url: link_url.clone(),
            });
        };

    for seg in segments {
        for token in split_wrap_tokens(&seg.text) {
            let tw = UnicodeWidthStr::width(token);
            if tw == 0 {
                continue;
            }
            if cur_w > 0 && cur_w + tw > max_w {
                lines.push(RenderedLine {
                    segments: std::mem::take(&mut cur_segs),
                });
                cur_w = 0;
                if token.trim().is_empty() {
                    continue;
                }
            }
            if tw <= max_w {
                push_chunk(&mut cur_segs, token, seg.style, &seg.link_url);
                cur_w += tw;
            } else {
                let mut piece = String::new();
                let mut pw = 0usize;
                for ch in token.chars() {
                    let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
                    if cur_w + pw + cw > max_w && (cur_w > 0 || pw > 0) {
                        push_chunk(&mut cur_segs, &piece, seg.style, &seg.link_url);
                        piece.clear();
                        pw = 0;
                        lines.push(RenderedLine {
                            segments: std::mem::take(&mut cur_segs),
                        });
                        cur_w = 0;
                    }
                    piece.push(ch);
                    pw += cw;
                }
                if !piece.is_empty() {
                    push_chunk(&mut cur_segs, &piece, seg.style, &seg.link_url);
                    cur_w += pw;
                }
            }
        }
    }

    if !cur_segs.is_empty() || lines.is_empty() {
        lines.push(RenderedLine { segments: cur_segs });
    }
    lines
}

fn split_wrap_tokens(s: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut start = 0usize;
    let mut prev_ws: Option<bool> = None;
    for (idx, ch) in s.char_indices() {
        let is_ws = ch.is_whitespace();
        let is_wide = UnicodeWidthChar::width(ch).unwrap_or(0) >= 2;
        if is_wide {
            if idx > start {
                tokens.push(&s[start..idx]);
            }
            let end = idx + ch.len_utf8();
            tokens.push(&s[idx..end]);
            start = end;
            prev_ws = None;
            continue;
        }
        if let Some(pw) = prev_ws {
            if pw != is_ws && idx > start {
                tokens.push(&s[start..idx]);
                start = idx;
            }
        }
        prev_ws = Some(is_ws);
    }
    if start < s.len() {
        tokens.push(&s[start..]);
    }
    tokens
}

/// Plain-text wrapper helper reused by sidebars & headings.
pub fn wrap_plain_text(text: &str, max_w: usize) -> Vec<String> {
    if max_w == 0 {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0usize;
    for token in split_wrap_tokens(text) {
        let tw = UnicodeWidthStr::width(token);
        if cur_w > 0 && cur_w + tw > max_w {
            lines.push(cur.trim_end().to_string());
            cur.clear();
            cur_w = 0;
            if token.trim().is_empty() {
                continue;
            }
        }
        if tw <= max_w {
            cur.push_str(token);
            cur_w += tw;
        } else {
            for ch in token.chars() {
                let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
                if cur_w + cw > max_w && cur_w > 0 {
                    lines.push(std::mem::take(&mut cur));
                    cur_w = 0;
                }
                cur.push(ch);
                cur_w += cw;
            }
        }
    }
    if !cur.is_empty() || lines.is_empty() {
        lines.push(cur.trim_end().to_string());
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editorial_headings_strip_hash_prefixes_and_preserve_hierarchy() {
        let catalog = EditorialPalette::builtin_catalog();
        let palette = EditorialPalette::resolve("editorial-light", &catalog, true, None);
        let mut out = Vec::new();

        let h1_idx = render_heading_lines(1, "Overview & Architecture 🚀", 60, &palette, &mut out);
        assert_eq!(h1_idx, 0);
        assert_eq!(out[0].segments[0].text, "Overview & Architecture 🚀");
        assert_eq!(out[0].segments[0].style, palette.accent());
        assert!(out[1].segments[0].text.chars().all(|c| c == '─'));

        out.push(RenderedLine::plain("Body paragraph", palette.body()));

        let h2_idx = render_heading_lines(2, "Core Components", 60, &palette, &mut out);
        // Blank breathing line inserted above H2 after non-empty body paragraph.
        assert!(out[h2_idx - 1].segments.is_empty());
        assert_eq!(out[h2_idx].segments[0].text, "Core Components");
        assert!(!out[h2_idx].segments[0].text.contains('#'));
        assert_eq!(out[h2_idx].segments[0].style, palette.sub_accent());

        out.push(RenderedLine::plain("Details", palette.body()));

        let h3_idx = render_heading_lines(3, "Safety Invariants", 60, &palette, &mut out);
        assert!(out[h3_idx - 1].segments.is_empty());
        assert_eq!(out[h3_idx].segments[0].text, "Safety Invariants");
        assert!(!out[h3_idx].segments[0].text.contains('#'));
        assert_eq!(out[h3_idx].segments[0].style, palette.warm_accent());
    }
}
