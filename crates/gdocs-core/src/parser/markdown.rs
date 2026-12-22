//! Paragraph, list/checkbox, inline style, GFM table, and section-boundary rendering helpers
//! for the Google Docs JSON parser.

use serde_json::Value;

use crate::models::{DocLink, DocSection};
use crate::parser::PlainTextUtf16Map;

pub(crate) struct RenderedBlock {
    pub(crate) markdown: String,
    pub(crate) is_list_item: bool,
}

pub(crate) struct RawHeading {
    pub(crate) level: u8,
    pub(crate) heading: String,
    pub(crate) start_utf16: usize,
    pub(crate) body_start_utf16: usize,
    pub(crate) block_index: usize,
}

pub(crate) struct RenderedParagraph {
    pub(crate) markdown: String,
    pub(crate) plain_heading: String,
    pub(crate) heading_level: Option<u8>,
    pub(crate) is_list_item: bool,
    pub(crate) end_utf16: Option<usize>,
}

pub(crate) fn render_paragraph(
    paragraph: &Value,
    lists: Option<&Value>,
    para_start_utf16: Option<usize>,
    links: &mut Vec<DocLink>,
    plain_map: &mut PlainTextUtf16Map,
) -> RenderedParagraph {
    let named_style = paragraph
        .get("paragraphStyle")
        .and_then(|s| s.get("namedStyleType"))
        .and_then(Value::as_str)
        .unwrap_or("NORMAL_TEXT");
    let heading_level = named_style_to_heading_level(named_style);

    let bullet_info = paragraph
        .get("bullet")
        .map(|b| inspect_bullet(b, lists, paragraph));

    let mut md_buf = String::new();
    let mut plain_buf = String::new();
    let mut cursor = para_start_utf16;

    if let Some(elements) = paragraph.get("elements").and_then(Value::as_array) {
        for el in elements {
            let run_start = el
                .get("startIndex")
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok())
                .or(cursor);
            let run_end_hint = el
                .get("endIndex")
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok());

            if let Some(text_run) = el.get("textRun") {
                let raw_text = text_run
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Some(start) = run_start.filter(|&s| s > 0) {
                    let end = raw_text
                        .chars()
                        .fold(start, |pos, ch| plain_map.push_char(ch, pos));
                    cursor = run_end_hint.or(Some(end));
                } else {
                    plain_map.boundary(false);
                    cursor = run_end_hint;
                }

                let stripped = raw_text.trim_end_matches('\n');
                plain_buf.push_str(stripped);
                let style = text_run.get("textStyle");
                let suppress_strike = bullet_info.as_ref().is_some_and(|b| b.is_checked_checkbox);
                let formatted = format_text_run(stripped, style, suppress_strike, links);
                md_buf.push_str(&formatted);
            } else if let Some(inline_obj) = el.get("inlineObjectElement") {
                let obj_id = inline_obj
                    .get("inlineObjectId")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                md_buf.push_str(&format!("![image](gdocs-inline://{obj_id})"));
                cursor = run_end_hint.or_else(|| run_start.map(|s| s.saturating_add(1)));
            } else {
                cursor = run_end_hint;
            }
        }
    }

    let trimmed_md = md_buf.trim_end();
    let is_list_item = bullet_info.is_some();

    let markdown = if trimmed_md.is_empty() {
        String::new()
    } else if let Some(level) = heading_level {
        format!("{} {}", "#".repeat(usize::from(level)), trimmed_md.trim())
    } else if named_style == "TITLE" {
        format!("# {}", trimmed_md.trim())
    } else if let Some(bullet) = bullet_info {
        let indent = "  ".repeat(bullet.nesting_level);
        if bullet.is_checkbox {
            let mark = if bullet.is_checked_checkbox { "x" } else { " " };
            format!("{indent}- [{mark}] {}", trimmed_md.trim())
        } else {
            format!("{indent}- {}", trimmed_md.trim())
        }
    } else {
        trimmed_md.to_string()
    };

    RenderedParagraph {
        markdown,
        plain_heading: plain_buf,
        heading_level,
        is_list_item,
        end_utf16: cursor,
    }
}

struct BulletInfo {
    nesting_level: usize,
    is_checkbox: bool,
    is_checked_checkbox: bool,
}

fn inspect_bullet(bullet: &Value, lists: Option<&Value>, paragraph: &Value) -> BulletInfo {
    let nesting_level = bullet
        .get("nestingLevel")
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(0);
    let list_id = bullet.get("listId").and_then(Value::as_str).unwrap_or("");

    let level_props = lists
        .and_then(|l| l.get(list_id))
        .and_then(|entry| entry.get("listProperties"))
        .and_then(|props| props.get("nestingLevels"))
        .and_then(Value::as_array)
        .and_then(|levels| levels.get(nesting_level));

    let glyph_type = level_props
        .and_then(|p| p.get("glyphType"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let glyph_symbol = level_props
        .and_then(|p| p.get("glyphSymbol"))
        .and_then(Value::as_str)
        .unwrap_or("");

    let is_checkbox = glyph_type.eq_ignore_ascii_case("CHECKBOX")
        || matches!(glyph_symbol, "☐" | "☑" | "✓" | "✔");

    let explicit_checked = bullet
        .get("checked")
        .and_then(Value::as_bool)
        .or_else(|| (glyph_symbol == "☑" || glyph_symbol == "✓").then_some(true));

    let is_checked_checkbox = if is_checkbox {
        explicit_checked.unwrap_or_else(|| paragraph_all_text_strikethrough(paragraph))
    } else {
        false
    };

    BulletInfo {
        nesting_level,
        is_checkbox,
        is_checked_checkbox,
    }
}

fn paragraph_all_text_strikethrough(paragraph: &Value) -> bool {
    let Some(elements) = paragraph.get("elements").and_then(Value::as_array) else {
        return false;
    };
    let mut saw_text = false;
    for el in elements {
        let Some(run) = el.get("textRun") else {
            continue;
        };
        let content = run
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if content.is_empty() {
            continue;
        }
        saw_text = true;
        let struck = run
            .get("textStyle")
            .and_then(|s| s.get("strikethrough"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !struck {
            return false;
        }
    }
    saw_text
}

fn named_style_to_heading_level(named_style: &str) -> Option<u8> {
    match named_style {
        "HEADING_1" => Some(1),
        "HEADING_2" => Some(2),
        "HEADING_3" => Some(3),
        "HEADING_4" => Some(4),
        "HEADING_5" => Some(5),
        "HEADING_6" => Some(6),
        _ => None,
    }
}

fn format_text_run(
    text: &str,
    style: Option<&Value>,
    suppress_strikethrough: bool,
    links: &mut Vec<DocLink>,
) -> String {
    if text.is_empty() {
        return String::new();
    }

    let bold = style
        .and_then(|s| s.get("bold"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let italic = style
        .and_then(|s| s.get("italic"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let strikethrough = !suppress_strikethrough
        && style
            .and_then(|s| s.get("strikethrough"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
    let link_url = style
        .and_then(|s| s.get("link"))
        .and_then(|l| l.get("url"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|u| !u.is_empty());

    if !bold && !italic && !strikethrough && link_url.is_none() {
        return text.to_string();
    }

    let trimmed = text.trim();
    if trimmed.is_empty() {
        return text.to_string();
    }

    let leading_len = text.len() - text.trim_start().len();
    let trailing_start = text.trim_end().len();
    let leading = &text[..leading_len];
    let trailing = &text[trailing_start..];
    let mut inner = trimmed.to_string();

    if bold && italic {
        inner = format!("***{inner}***");
    } else if bold {
        inner = format!("**{inner}**");
    } else if italic {
        inner = format!("*{inner}*");
    }
    if strikethrough {
        inner = format!("~~{inner}~~");
    }
    if let Some(url) = link_url {
        links.push(DocLink {
            text: trimmed.to_string(),
            url: url.to_string(),
        });
        inner = format!("[{inner}]({url})");
    }

    format!("{leading}{inner}{trailing}")
}

pub(crate) fn render_table(
    table: &Value,
    links: &mut Vec<DocLink>,
    plain_map: &mut PlainTextUtf16Map,
) -> String {
    let Some(rows) = table.get("tableRows").and_then(Value::as_array) else {
        return String::new();
    };
    let mut rendered_rows: Vec<Vec<String>> = Vec::new();
    let mut max_cols = 0usize;
    plain_map.boundary(false);

    for row in rows {
        let Some(cells) = row.get("tableCells").and_then(Value::as_array) else {
            continue;
        };
        let mut cell_texts = Vec::with_capacity(cells.len());
        for cell in cells {
            let cell_start = plain_map.plain_text.len();
            let mut parts = Vec::new();
            if let Some(content) = cell.get("content").and_then(Value::as_array) {
                for el in content {
                    if let Some(para) = el.get("paragraph") {
                        let start = el
                            .get("startIndex")
                            .and_then(Value::as_u64)
                            .and_then(|v| usize::try_from(v).ok());
                        let rendered = render_paragraph(para, None, start, links, plain_map);
                        let cleaned = rendered.markdown.trim();
                        if !cleaned.is_empty() {
                            parts.push(cleaned.replace('|', "\\|"));
                        }
                    }
                }
            }
            plain_map.boundary(plain_map.plain_text.len() > cell_start);
            cell_texts.push(parts.join("<br>"));
        }
        max_cols = max_cols.max(cell_texts.len());
        rendered_rows.push(cell_texts);
    }

    if rendered_rows.is_empty() || max_cols == 0 {
        return String::new();
    }

    let mut lines = Vec::with_capacity(rendered_rows.len() + 1);
    for (row_idx, mut row) in rendered_rows.into_iter().enumerate() {
        row.resize(max_cols, String::new());
        lines.push(format!("| {} |", row.join(" | ")));
        if row_idx == 0 {
            let sep = vec!["---"; max_cols].join(" | ");
            lines.push(format!("| {sep} |"));
        }
    }
    lines.join("\n")
}

pub(crate) fn join_markdown_blocks(blocks: &[RenderedBlock]) -> String {
    let mut out = String::new();
    for (idx, block) in blocks.iter().enumerate() {
        if idx > 0 {
            let prev_is_list = blocks[idx - 1].is_list_item;
            if prev_is_list && block.is_list_item {
                out.push('\n');
            } else {
                out.push_str("\n\n");
            }
        }
        out.push_str(&block.markdown);
    }
    out
}

pub(crate) fn compute_sections(
    headings: &[RawHeading],
    blocks: &[RenderedBlock],
    body_end_utf16: usize,
) -> (Vec<DocSection>, Vec<String>) {
    let mut sections = Vec::with_capacity(headings.len());
    let mut section_mds = Vec::with_capacity(headings.len());

    for (idx, h) in headings.iter().enumerate() {
        let next_same_or_higher = headings[idx + 1..]
            .iter()
            .find(|next| next.level <= h.level);

        let end_utf16 = next_same_or_higher
            .map_or(body_end_utf16, |next| next.start_utf16)
            .max(h.body_start_utf16);
        let end_block = next_same_or_higher.map_or(blocks.len(), |next| next.block_index);

        let slice = if h.block_index <= end_block && end_block <= blocks.len() {
            join_markdown_blocks(&blocks[h.block_index..end_block])
        } else {
            String::new()
        };
        let char_count = slice.chars().count();

        sections.push(DocSection {
            index: idx,
            level: h.level,
            heading: h.heading.clone(),
            start_utf16: h.start_utf16,
            end_utf16,
            body_start_utf16: h.body_start_utf16,
            char_count,
        });
        section_mds.push(slice);
    }

    (sections, section_mds)
}

pub(crate) fn truncate_markdown_boundary(text: &str, max_chars: usize) -> String {
    let kept: String = text.chars().take(max_chars).collect();
    if let Some(last_nl) = kept.rfind('\n') {
        let tail_chars = kept[last_nl..].chars().count();
        if last_nl > 0 && tail_chars <= 200 {
            return kept[..last_nl].to_string();
        }
    }
    kept
}
