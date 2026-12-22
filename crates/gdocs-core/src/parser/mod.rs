//! Google Docs v1 JSON parser: multi-tab flattening, Markdown rendering, exact UTF-16 heading
//! section spans, plain-text UTF-16 offset mapping, and compact truncation.

mod markdown;

use google_core::{GoogleError, Result};
use serde_json::Value;

use crate::models::{doc_web_view_link, DocDetail, DocLink, DocSection, DocTabSummary};
use markdown::{
    compute_sections, join_markdown_blocks, render_paragraph, render_table, RawHeading,
    RenderedBlock,
};

pub(crate) use markdown::truncate_markdown_boundary;

/// Default character budget before compact mode truncates document Markdown.
pub const DEFAULT_COMPACT_CHARS: usize = 8_000;

/// Options controlling how a raw Google Docs JSON payload is parsed into a [`DocDetail`].
#[derive(Debug, Clone)]
pub struct ParseOptions {
    /// Optional tab selector (matches `tabId` first, then case-insensitive tab title).
    pub tab: Option<String>,
    /// Optional heading title to isolate a single section.
    pub section: Option<String>,
    /// When `true`, disables compact truncation.
    pub full: bool,
    /// Maximum characters in compact mode (defaults to [`DEFAULT_COMPACT_CHARS`]).
    pub max_chars: usize,
}

impl Default for ParseOptions {
    fn default() -> Self {
        Self {
            tab: None,
            section: None,
            full: false,
            max_chars: DEFAULT_COMPACT_CHARS,
        }
    }
}

/// Flattened representation of one tab extracted from a Google Docs v1 JSON response.
#[derive(Debug, Clone)]
pub struct ExtractedTab<'a> {
    /// Tab summary metadata.
    pub summary: DocTabSummary,
    /// Raw `body` object (`documentTab.body` or legacy `document.body`).
    pub body: Option<&'a Value>,
    /// Raw `lists` map (`documentTab.lists` or legacy `document.lists`).
    pub lists: Option<&'a Value>,
}

/// Maps every character in a document tab's plain text back to its exact Google Docs UTF-16 span.
#[derive(Debug, Clone, Default)]
pub struct PlainTextUtf16Map {
    /// Concatenated plain text of body and table cell paragraphs.
    pub plain_text: String,
    /// Byte offsets (editable end, next start) around cells and unmapped runs.
    boundaries: Vec<(usize, usize)>,
    /// Per-character mapping `(byte_start, byte_end, utf16_start, utf16_end)` sorted by `byte_start`.
    spans: Vec<(usize, usize, usize, usize)>,
}

impl PlainTextUtf16Map {
    fn boundary(&mut self, protect_newline: bool) {
        let next = self.plain_text.len();
        let end = next - usize::from(protect_newline && self.plain_text.ends_with('\n'));
        if let Some(last) = self.boundaries.last_mut().filter(|b| b.1 == next) {
            last.0 = last.0.min(end);
            return;
        }
        self.boundaries.push((end, next));
    }

    /// Records one character from a Google Docs text run at `utf16_start`.
    pub(crate) fn push_char(&mut self, ch: char, utf16_start: usize) -> usize {
        let byte_start = self.plain_text.len();
        self.plain_text.push(ch);
        let byte_end = self.plain_text.len();
        let u16_len = ch.len_utf16();
        let utf16_end = utf16_start + u16_len;
        self.spans
            .push((byte_start, byte_end, utf16_start, utf16_end));
        utf16_end
    }

    /// Finds every exact match of `needle` in `plain_text` and returns `(utf16_start, utf16_end)` pairs.
    pub fn find_all_utf16_ranges(&self, needle: &str) -> Vec<(usize, usize)> {
        if needle.is_empty() {
            return Vec::new();
        }
        let mut matches = Vec::new();
        let mut start = 0;
        let len = self.plain_text.len();
        for (end, next) in self.boundaries.iter().copied().chain([(len, len)]) {
            for (offset, _) in self.plain_text[start..end].match_indices(needle) {
                let pos = start + offset;
                if let Some(range) = self.byte_range_to_utf16(pos, pos + needle.len()) {
                    matches.push(range);
                }
            }
            start = next;
        }
        matches
    }

    /// Converts a UTF-8 byte range inside `plain_text` into its exact `(utf16_start, utf16_end)` span.
    pub fn byte_range_to_utf16(
        &self,
        byte_start: usize,
        byte_end: usize,
    ) -> Option<(usize, usize)> {
        if byte_start >= byte_end {
            return None;
        }
        let idx = self
            .boundaries
            .partition_point(|&(_, next)| next <= byte_start);
        if self
            .boundaries
            .get(idx)
            .is_some_and(|&(end, _)| byte_end > end)
        {
            return None;
        }
        let start_idx = self
            .spans
            .binary_search_by_key(&byte_start, |entry| entry.0)
            .ok()?;
        let utf16_start = self.spans[start_idx].2;

        let mut cursor = start_idx;
        while cursor < self.spans.len() {
            let (_, end_b, start_u16, end_u16) = self.spans[cursor];
            if cursor > start_idx && start_u16 != self.spans[cursor - 1].3 {
                return None;
            }
            if end_b == byte_end {
                return Some((utf16_start, end_u16));
            }
            if end_b > byte_end {
                return None;
            }
            cursor += 1;
        }
        None
    }

    /// Extracts the plain text covered by a `[utf16_start, utf16_end)` range.
    pub fn slice_utf16(&self, utf16_start: usize, utf16_end: usize) -> String {
        let mut out = String::new();
        for &(b_start, b_end, u_start, u_end) in &self.spans {
            if u_end <= utf16_start {
                continue;
            }
            if u_start >= utf16_end {
                break;
            }
            if let Some(ch_slice) = self.plain_text.get(b_start..b_end) {
                out.push_str(ch_slice);
            }
        }
        out
    }
}

/// Full parsed representation of a single Google Doc tab, including UTF-16 editing metadata.
#[derive(Debug, Clone)]
pub struct ParsedTab {
    /// Selected tab metadata.
    pub summary: DocTabSummary,
    /// All tabs in the parent document.
    pub all_tabs: Vec<DocTabSummary>,
    /// Document identifier.
    pub doc_id: String,
    /// Document title.
    pub title: String,
    /// Document `revisionId`.
    pub revision_id: String,
    /// Exact UTF-16 `endIndex` of the tab body (always >= 1).
    pub body_end_utf16: usize,
    /// Heading outline with exact UTF-16 section spans.
    pub sections: Vec<DocSection>,
    /// Section Markdown snippets aligned 1:1 with `sections`.
    pub section_markdowns: Vec<String>,
    /// Full (untruncated) rendered Markdown of the selected tab.
    pub markdown: String,
    /// Inline hyperlinks extracted from the selected tab.
    pub links: Vec<DocLink>,
    /// Plain-text to UTF-16 offset map for exact `replace_doc_text` edits.
    pub plain_map: PlainTextUtf16Map,
}

/// Computes the exact UTF-16 code unit length of `s` (Hangul = 1, Emoji = 2).
pub fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Extracts all tabs from a Google Docs v1 JSON document (recursively flattening `document.tabs`
/// and falling back to legacy `document.body` when `tabs` is absent or empty).
pub fn extract_tabs(raw_doc: &Value) -> Vec<ExtractedTab<'_>> {
    if let Some(tabs_arr) = raw_doc.get("tabs").and_then(Value::as_array) {
        if !tabs_arr.is_empty() {
            let mut out = Vec::new();
            flatten_tabs(tabs_arr, 0, None, &mut out);
            if !out.is_empty() {
                return out;
            }
        }
    }

    let doc_title = raw_doc
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("Untitled Document")
        .to_string();

    vec![ExtractedTab {
        summary: DocTabSummary {
            tab_id: String::new(),
            title: doc_title,
            index: 0,
            level: 0,
            parent_tab_id: None,
        },
        body: raw_doc.get("body"),
        lists: raw_doc.get("lists"),
    }]
}

fn flatten_tabs<'a>(
    tabs: &'a [Value],
    level: u8,
    parent_tab_id: Option<&str>,
    out: &mut Vec<ExtractedTab<'a>>,
) {
    for tab in tabs {
        let props = tab.get("tabProperties");
        let tab_id = props
            .and_then(|p| p.get("tabId"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let title = props
            .and_then(|p| p.get("title"))
            .and_then(Value::as_str)
            .unwrap_or("Tab")
            .to_string();
        let doc_tab = tab.get("documentTab");
        let index = out.len();
        out.push(ExtractedTab {
            summary: DocTabSummary {
                tab_id: tab_id.clone(),
                title,
                index,
                level,
                parent_tab_id: parent_tab_id.map(str::to_string),
            },
            body: doc_tab.and_then(|d| d.get("body")),
            lists: doc_tab.and_then(|d| d.get("lists")),
        });

        if let Some(children) = tab.get("childTabs").and_then(Value::as_array) {
            let parent_ref = if tab_id.is_empty() {
                None
            } else {
                Some(tab_id.as_str())
            };
            flatten_tabs(children, level.saturating_add(1), parent_ref, out);
        }
    }
}

/// Resolves a tab by exact `tabId` or case-insensitive title (defaulting to the first tab).
pub fn select_tab<'a>(
    tabs: &'a [ExtractedTab<'a>],
    selector: Option<&str>,
) -> Result<&'a ExtractedTab<'a>> {
    let Some(first) = tabs.first() else {
        return Err(GoogleError::NotFound {
            resource: "tab".to_string(),
            message: "document contains no readable tabs".to_string(),
        });
    };

    let Some(query) = selector.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(first);
    };

    if let Some(found) = tabs.iter().find(|t| t.summary.tab_id == query) {
        return Ok(found);
    }

    let lower = query.to_lowercase();
    let title_matches: Vec<&ExtractedTab<'a>> = tabs
        .iter()
        .filter(|t| t.summary.title.trim().to_lowercase() == lower)
        .collect();
    match title_matches.as_slice() {
        [only] => Ok(only),
        [] => {
            let available: Vec<String> = tabs
                .iter()
                .map(|t| format!("{} ({})", t.summary.title, t.summary.tab_id))
                .collect();
            Err(GoogleError::NotFound {
                resource: format!("tab:{query}"),
                message: format!(
                    "tab '{query}' not found; available tabs: {}",
                    available.join(", ")
                ),
            })
        }
        many => {
            let ids: Vec<&str> = many.iter().map(|t| t.summary.tab_id.as_str()).collect();
            Err(GoogleError::InvalidInput(format!(
                "tab title '{query}' is ambiguous; pass an explicit tabId: {}",
                ids.join(", ")
            )))
        }
    }
}

/// Parses a raw Google Docs v1 JSON payload into a [`ParsedTab`] with full UTF-16 metadata.
pub fn parse_raw_tab(raw_doc: &Value, tab_selector: Option<&str>) -> Result<ParsedTab> {
    let doc_id = raw_doc
        .get("documentId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let title = raw_doc
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("Untitled Document")
        .to_string();
    let revision_id = raw_doc
        .get("revisionId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let tabs = extract_tabs(raw_doc);
    let all_tabs: Vec<DocTabSummary> = tabs.iter().map(|t| t.summary.clone()).collect();
    let selected = select_tab(&tabs, tab_selector)?;

    let mut markdown_blocks: Vec<RenderedBlock> = Vec::new();
    let mut links: Vec<DocLink> = Vec::new();
    let mut plain_map = PlainTextUtf16Map::default();
    let mut raw_headings: Vec<RawHeading> = Vec::new();
    let mut body_end_utf16: usize = 1;
    let mut cursor_utf16: usize = 1;

    if let Some(content) = selected
        .body
        .and_then(|b| b.get("content"))
        .and_then(Value::as_array)
    {
        for element in content {
            let el_start = element
                .get("startIndex")
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok())
                .unwrap_or(cursor_utf16);
            let el_end_hint = element
                .get("endIndex")
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok());

            if let Some(paragraph) = element.get("paragraph") {
                let rendered = render_paragraph(
                    paragraph,
                    selected.lists,
                    Some(el_start),
                    &mut links,
                    &mut plain_map,
                );
                let el_end = el_end_hint
                    .or(rendered.end_utf16)
                    .unwrap_or(el_start)
                    .max(el_start);
                body_end_utf16 = body_end_utf16.max(el_end);
                cursor_utf16 = el_end;

                if let Some(level) = rendered.heading_level {
                    let heading_text = rendered.plain_heading.trim().to_string();
                    if !heading_text.is_empty() {
                        raw_headings.push(RawHeading {
                            level,
                            heading: heading_text,
                            start_utf16: el_start,
                            body_start_utf16: el_end,
                            block_index: markdown_blocks.len(),
                        });
                    }
                }

                if !rendered.markdown.is_empty() {
                    markdown_blocks.push(RenderedBlock {
                        markdown: rendered.markdown,
                        is_list_item: rendered.is_list_item,
                    });
                }
            } else if let Some(table) = element.get("table") {
                let table_md = render_table(table, &mut links, &mut plain_map);
                let el_end = el_end_hint.unwrap_or_else(|| {
                    plain_map
                        .spans
                        .last()
                        .map_or(el_start, |s| s.3.max(el_start))
                });
                body_end_utf16 = body_end_utf16.max(el_end);
                cursor_utf16 = el_end;
                if !table_md.is_empty() {
                    markdown_blocks.push(RenderedBlock {
                        markdown: table_md,
                        is_list_item: false,
                    });
                }
            } else if let Some(el_end) = el_end_hint {
                body_end_utf16 = body_end_utf16.max(el_end);
                cursor_utf16 = el_end;
            }
        }
    }

    let markdown = join_markdown_blocks(&markdown_blocks);
    let (sections, section_markdowns) =
        compute_sections(&raw_headings, &markdown_blocks, body_end_utf16);

    Ok(ParsedTab {
        summary: selected.summary.clone(),
        all_tabs,
        doc_id,
        title,
        revision_id,
        body_end_utf16,
        sections,
        section_markdowns,
        markdown,
        links,
        plain_map,
    })
}

/// Parses a raw Google Docs v1 JSON payload into a [`DocDetail`], applying optional section
/// filtering and compact truncation.
pub fn parse_raw_document(raw_doc: &Value, opts: &ParseOptions) -> Result<DocDetail> {
    doc_detail_from_parsed_tab(parse_raw_tab(raw_doc, opts.tab.as_deref())?, opts)
}

/// Builds a [`DocDetail`] from an already-parsed tab, applying optional section filtering and
/// compact truncation.
pub(crate) fn doc_detail_from_parsed_tab(
    parsed: ParsedTab,
    opts: &ParseOptions,
) -> Result<DocDetail> {
    let full_markdown = if let Some(section_query) = opts
        .section
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let idx = find_unique_section_index(&parsed.sections, section_query)?;
        parsed.section_markdowns[idx].clone()
    } else {
        parsed.markdown.clone()
    };

    let total_chars = full_markdown.chars().count();
    let max_chars = if opts.max_chars == 0 {
        DEFAULT_COMPACT_CHARS
    } else {
        opts.max_chars
    };

    let (markdown, omitted_chars, compact_hint) = if !opts.full && total_chars > max_chars {
        let truncated = truncate_markdown_boundary(&full_markdown, max_chars);
        let kept = truncated.chars().count();
        let omitted = total_chars.saturating_sub(kept);
        (
            truncated,
            omitted,
            Some("Pass --full or --section <heading> to read full content".to_string()),
        )
    } else {
        (full_markdown, 0, None)
    };

    let web_view_link = doc_web_view_link(
        &parsed.doc_id,
        (!parsed.summary.tab_id.is_empty()).then_some(parsed.summary.tab_id.as_str()),
    );

    Ok(DocDetail {
        doc_id: parsed.doc_id,
        tab_id: parsed.summary.tab_id,
        tab_title: parsed.summary.title,
        title: parsed.title,
        revision_id: parsed.revision_id,
        tabs: parsed.all_tabs,
        sections: parsed.sections,
        markdown,
        links: parsed.links,
        char_count: total_chars,
        omitted_chars,
        compact_hint,
        web_view_link,
    })
}

/// Finds a unique case-insensitive exact heading match inside `sections`.
pub fn find_unique_section_index(sections: &[DocSection], heading: &str) -> Result<usize> {
    let target = heading.trim().to_lowercase();
    if target.is_empty() {
        return Err(GoogleError::InvalidInput(
            "section heading must not be empty".to_string(),
        ));
    }

    let matches: Vec<&DocSection> = sections
        .iter()
        .filter(|s| s.heading.trim().to_lowercase() == target)
        .collect();

    match matches.as_slice() {
        [] => {
            let candidates: Vec<&str> = sections.iter().map(|s| s.heading.as_str()).collect();
            Err(GoogleError::NotFound {
                resource: format!("section:{heading}"),
                message: if candidates.is_empty() {
                    format!("section '{heading}' not found (document has no headings)")
                } else {
                    format!(
                        "section '{heading}' not found; available sections: {}",
                        candidates.join(", ")
                    )
                },
            })
        }
        [only] => Ok(only.index),
        many => {
            let candidates: Vec<String> = many
                .iter()
                .map(|s| format!("#{} '{}' (H{})", s.index, s.heading, s.level))
                .collect();
            Err(GoogleError::InvalidInput(format!(
                "section heading '{heading}' is ambiguous ({} matches): {}",
                many.len(),
                candidates.join(", ")
            )))
        }
    }
}
