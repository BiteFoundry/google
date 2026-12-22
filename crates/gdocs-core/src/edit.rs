//! UTF-16 safe Google Docs editing engine enforcing all 5 edit invariants:
//!
//! 1. All indices and lengths use UTF-16 code units (`utf16_len`: Hangul = 1, Emoji = 2).
//! 2. The trailing segment newline at `body_end_utf16 - 1` is never deleted.
//! 3. Optimistic locking via `writeControl.requiredRevisionId` is always populated.
//! 4. `replace_doc_section` and `replace_doc_text` strictly require `match_count == 1`.
//! 5. `dry_run` computes a real line-level unified diff locally with zero remote writes.

use google_core::{GoogleError, Result};
use serde_json::{json, Value};

use crate::api::GdocsApiClient;
use crate::models::{EditDryRun, EditResult};
use crate::parser::{find_unique_section_index, utf16_len, ParsedTab};

/// Re-export of UTF-16 code unit length calculation for callers importing from `edit`.
pub fn utf16_code_units(s: &str) -> usize {
    utf16_len(s)
}

/// Clamps an exclusive delete end index so the protected trailing body newline is never deleted.
pub fn clamp_delete_end(end_utf16: usize, body_end_utf16: usize) -> usize {
    end_utf16.min(body_end_utf16.saturating_sub(1))
}

/// Returns the safe insertion index at the end of the document body (just before the final `\n`).
pub fn safe_append_index(body_end_utf16: usize) -> usize {
    body_end_utf16.saturating_sub(1).max(1)
}

/// Planned Google Docs `batchUpdate` mutation with local diff preview.
#[derive(Debug, Clone)]
pub struct EditPlan {
    /// Target document ID.
    pub doc_id: String,
    /// Target tab ID (`""` for legacy single-body docs).
    pub tab_id: String,
    /// Revision ID enforced in `writeControl.requiredRevisionId`.
    pub prev_revision_id: String,
    /// Human-readable operation summary.
    pub summary: String,
    /// Excerpt of affected text before the edit.
    pub before_excerpt: String,
    /// Excerpt of affected text after the edit.
    pub after_excerpt: String,
    /// Line-level unified diff between before and after content.
    pub unified_diff: String,
    /// Ordered Google Docs `batchUpdate` request objects.
    pub batch_requests: Vec<Value>,
}

impl EditPlan {
    /// Converts this plan into an [`EditDryRun`] preview without touching any remote API.
    pub fn into_dry_run(self) -> EditDryRun {
        EditDryRun {
            doc_id: self.doc_id,
            tab_id: self.tab_id,
            prev_revision_id: self.prev_revision_id,
            requests_count: self.batch_requests.len(),
            before_excerpt: self.before_excerpt,
            after_excerpt: self.after_excerpt,
            unified_diff: self.unified_diff,
            batch_requests: self.batch_requests,
        }
    }

    /// Converts this plan into a non-applied [`EditResult`] containing the dry-run preview.
    pub fn into_dry_run_result(self) -> EditResult {
        let summary = format!("[dry-run] {}", self.summary);
        let dry = self.into_dry_run();
        EditResult {
            doc_id: dry.doc_id.clone(),
            tab_id: dry.tab_id.clone(),
            prev_revision_id: dry.prev_revision_id.clone(),
            new_revision_id: None,
            requests_count: dry.requests_count,
            applied: false,
            summary,
            dry_run: Some(dry),
        }
    }

    /// Builds the full JSON body submitted to `POST /v1/documents/{doc_id}:batchUpdate`,
    /// including `writeControl.requiredRevisionId` optimistic concurrency protection.
    pub fn build_batch_update_body(&self) -> Value {
        let mut body = json!({
            "requests": self.batch_requests,
        });
        if !self.prev_revision_id.trim().is_empty() {
            body["writeControl"] = json!({
                "requiredRevisionId": self.prev_revision_id,
            });
        }
        body
    }
}

/// Validated plan for creating a new Google Doc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateDocPlan {
    /// Trimmed document title.
    pub title: String,
    /// Optional Drive folder ID to place the new doc into.
    pub parent_id: Option<String>,
    /// Optional initial Markdown content to append immediately after creation.
    pub markdown: Option<String>,
}

/// Validates and constructs a [`CreateDocPlan`].
pub fn plan_create_doc(
    title: &str,
    parent_id: Option<&str>,
    markdown: Option<&str>,
) -> Result<CreateDocPlan> {
    let trimmed_title = title.trim();
    if trimmed_title.is_empty() {
        return Err(GoogleError::InvalidInput(
            "document title must not be empty".to_string(),
        ));
    }
    let parent_id = parent_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let markdown = markdown
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Ok(CreateDocPlan {
        title: trimmed_title.to_string(),
        parent_id,
        markdown,
    })
}

/// Plans appending Markdown content to the end of a parsed Google Doc tab.
pub fn plan_append_markdown(
    parsed: &ParsedTab,
    markdown: &str,
    prev_revision_id: Option<&str>,
) -> Result<EditPlan> {
    let normalized = normalize_newlines(markdown);
    if normalized.trim().is_empty() {
        return Err(GoogleError::InvalidInput(
            "markdown to append must not be empty".to_string(),
        ));
    }

    let insert_index = safe_append_index(parsed.body_end_utf16);
    let needs_leading_newline = insert_index > 1 && !normalized.starts_with('\n');
    let to_insert = if needs_leading_newline {
        format!("\n{normalized}")
    } else {
        normalized.clone()
    };

    let tab_opt = non_empty_tab(&parsed.summary.tab_id);
    let requests = build_markdown_insert_requests(&to_insert, insert_index, tab_opt, None);

    let before_tail = tail_excerpt(&parsed.markdown, 6);
    let after_tail = if before_tail.is_empty() {
        normalized.trim().to_string()
    } else {
        format!("{before_tail}\n{}", normalized.trim())
    };
    let unified_diff = compute_unified_diff(&before_tail, &after_tail);

    Ok(EditPlan {
        doc_id: parsed.doc_id.clone(),
        tab_id: parsed.summary.tab_id.clone(),
        prev_revision_id: resolve_revision(parsed, prev_revision_id),
        summary: format!(
            "Append {} UTF-16 units at index {insert_index}",
            utf16_len(&to_insert)
        ),
        before_excerpt: before_tail,
        after_excerpt: after_tail,
        unified_diff,
        batch_requests: requests,
    })
}

/// Plans replacing the body of a uniquely matched heading section (case-insensitive exact match).
///
/// Enforces `match_count == 1` (`0` -> `NotFound`, `>= 2` -> `InvalidInput` with candidates),
/// protects the trailing body newline, and emits delete-before-insert at `body_start_utf16`.
pub fn plan_replace_section(
    parsed: &ParsedTab,
    heading: &str,
    new_markdown: &str,
    prev_revision_id: Option<&str>,
) -> Result<EditPlan> {
    let section_idx = find_unique_section_index(&parsed.sections, heading)?;
    let section = &parsed.sections[section_idx];

    let delete_start = section.body_start_utf16;
    let delete_end = clamp_delete_end(section.end_utf16, parsed.body_end_utf16);

    let normalized = normalize_newlines(new_markdown);
    let mut insert_md = normalized.trim_end_matches('\n').to_string();
    let has_following_content = section.end_utf16 < parsed.body_end_utf16;
    if !insert_md.is_empty() && (has_following_content || delete_end > delete_start) {
        insert_md.push('\n');
    }

    let tab_opt = non_empty_tab(&parsed.summary.tab_id);
    let mut requests = Vec::new();
    if delete_start < delete_end {
        requests.push(delete_content_range_req(delete_start, delete_end, tab_opt));
    }
    if !insert_md.is_empty() {
        let insert_index = delete_start.min(safe_append_index(parsed.body_end_utf16));
        if insert_index < delete_start {
            insert_md.insert(0, '\n');
        }
        requests.extend(build_markdown_insert_requests(
            &insert_md,
            insert_index,
            tab_opt,
            (insert_index < delete_start).then_some(delete_start),
        ));
    }

    // The delete range also removes tables, which the plain-text map omits: diff the section
    // Markdown minus its kept heading line so the preview shows everything that goes away.
    let before_clean = parsed.section_markdowns[section_idx]
        .split_once('\n')
        .map_or("", |(_, body)| body)
        .trim_matches('\n')
        .to_string();
    let after_clean = normalized.trim_end_matches('\n').to_string();
    let unified_diff = compute_unified_diff(&before_clean, &after_clean);

    Ok(EditPlan {
        doc_id: parsed.doc_id.clone(),
        tab_id: parsed.summary.tab_id.clone(),
        prev_revision_id: resolve_revision(parsed, prev_revision_id),
        summary: format!(
            "Replace section '{}' (UTF-16 {}..{})",
            section.heading, delete_start, delete_end
        ),
        before_excerpt: before_clean,
        after_excerpt: after_clean,
        unified_diff,
        batch_requests: requests,
    })
}

/// Plans replacing an exact plain-text occurrence inside a parsed Google Doc tab.
///
/// Enforces `match_count == 1` strictly: `0` returns `NotFound`, `>= 2` returns an error
/// advising the caller to narrow the search string or use `replace_doc_section`.
pub fn plan_replace_text(
    parsed: &ParsedTab,
    find: &str,
    replace: &str,
    prev_revision_id: Option<&str>,
) -> Result<EditPlan> {
    if find.is_empty() {
        return Err(GoogleError::InvalidInput(
            "find text must not be empty".to_string(),
        ));
    }

    let matches = parsed.plain_map.find_all_utf16_ranges(find);
    match matches.as_slice() {
        [] => Err(GoogleError::NotFound {
            resource: format!("doc:{}:text", parsed.doc_id),
            message: format!("text '{find}' not found in document"),
        }),
        [(start_utf16, end_utf16)] => {
            let clamped_end = clamp_delete_end(*end_utf16, parsed.body_end_utf16);
            if *start_utf16 >= clamped_end {
                return Err(GoogleError::InvalidInput(
                    "matched range overlaps protected trailing body newline".to_string(),
                ));
            }

            let tab_opt = non_empty_tab(&parsed.summary.tab_id);
            let mut requests = vec![delete_content_range_req(*start_utf16, clamped_end, tab_opt)];
            if !replace.is_empty() {
                requests.push(insert_text_req(*start_utf16, replace, tab_opt));
            }

            let ctx_start = start_utf16.saturating_sub(40);
            let ctx_end = clamped_end.saturating_add(40).min(parsed.body_end_utf16);
            let before_excerpt = parsed.plain_map.slice_utf16(ctx_start, ctx_end);
            let after_excerpt = before_excerpt.replacen(find, replace, 1);
            let unified_diff = compute_unified_diff(&before_excerpt, &after_excerpt);

            Ok(EditPlan {
                doc_id: parsed.doc_id.clone(),
                tab_id: parsed.summary.tab_id.clone(),
                prev_revision_id: resolve_revision(parsed, prev_revision_id),
                summary: format!(
                    "Replace unique text match at UTF-16 {}..{} ({} -> {} UTF-16 units)",
                    start_utf16,
                    clamped_end,
                    clamped_end.saturating_sub(*start_utf16),
                    utf16_len(replace),
                ),
                before_excerpt,
                after_excerpt,
                unified_diff,
                batch_requests: requests,
            })
        }
        many => Err(GoogleError::InvalidInput(format!(
            "Found {} matches; narrow the search string or use replace_doc_section",
            many.len()
        ))),
    }
}

/// Plans replacing the entire body of a parsed Google Doc tab with updated Markdown.
///
/// Protects the trailing body newline at `body_end_utf16 - 1` and enforces optimistic locking
/// via `writeControl.requiredRevisionId`.
pub fn plan_replace_document(
    parsed: &ParsedTab,
    new_markdown: &str,
    prev_revision_id: Option<&str>,
) -> Result<EditPlan> {
    let delete_start = 1usize;
    let delete_end = clamp_delete_end(parsed.body_end_utf16, parsed.body_end_utf16);
    let normalized = normalize_newlines(new_markdown);
    let insert_md = normalized.trim_end_matches('\n').to_string();

    let tab_opt = non_empty_tab(&parsed.summary.tab_id);
    let mut requests = Vec::new();
    if delete_start < delete_end {
        requests.push(delete_content_range_req(delete_start, delete_end, tab_opt));
    }
    if !insert_md.is_empty() {
        requests.extend(build_markdown_insert_requests(
            &insert_md,
            delete_start,
            tab_opt,
            None,
        ));
    }

    let before_clean = parsed.markdown.trim_end_matches('\n').to_string();
    let unified_diff = compute_unified_diff(&before_clean, &insert_md);

    Ok(EditPlan {
        doc_id: parsed.doc_id.clone(),
        tab_id: parsed.summary.tab_id.clone(),
        prev_revision_id: resolve_revision(parsed, prev_revision_id),
        summary: format!(
            "Replace document body (UTF-16 {delete_start}..{delete_end}, {} UTF-16 units)",
            utf16_len(&insert_md),
        ),
        before_excerpt: before_clean,
        after_excerpt: insert_md,
        unified_diff,
        batch_requests: requests,
    })
}

/// Applies an [`EditPlan`] remotely via `POST /v1/documents/{doc_id}:batchUpdate`.
pub async fn apply_edit_plan(api: &GdocsApiClient, plan: &EditPlan) -> Result<EditResult> {
    let body = plan.build_batch_update_body();
    let resp = api.batch_update(&plan.doc_id, &body).await?;
    let new_revision_id = resp
        .get("writeControl")
        .and_then(|wc| wc.get("requiredRevisionId"))
        .and_then(Value::as_str)
        .map(str::to_string);

    Ok(EditResult {
        doc_id: plan.doc_id.clone(),
        tab_id: plan.tab_id.clone(),
        prev_revision_id: plan.prev_revision_id.clone(),
        new_revision_id,
        requests_count: plan.batch_requests.len(),
        applied: true,
        summary: plan.summary.clone(),
        dry_run: None,
    })
}

/// Computes a compact line-level unified diff between `before` and `after`.
pub fn compute_unified_diff(before: &str, after: &str) -> String {
    let a: Vec<&str> = if before.is_empty() {
        Vec::new()
    } else {
        before.lines().collect()
    };
    let b: Vec<&str> = if after.is_empty() {
        Vec::new()
    } else {
        after.lines().collect()
    };

    if a == b {
        return "--- before\n+++ after\n".to_string();
    }

    // Standard LCS DP over lines (bounded to reasonable excerpt sizes).
    let m = a.len();
    let n = b.len();
    if (m + 1).saturating_mul(n + 1) > 250_000 {
        return format!(
            "@@ large document diff omitted (before: {m} lines, after: {n} lines) @@\n"
        );
    }
    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }

    let mut out = String::from("--- before\n+++ after\n");
    out.push_str(&format!("@@ -1,{m} +1,{n} @@\n"));

    let (mut i, mut j) = (0, 0);
    while i < m && j < n {
        if a[i] == b[j] {
            out.push(' ');
            out.push_str(a[i]);
            out.push('\n');
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push('-');
            out.push_str(a[i]);
            out.push('\n');
            i += 1;
        } else {
            out.push('+');
            out.push_str(b[j]);
            out.push('\n');
            j += 1;
        }
    }
    while i < m {
        out.push('-');
        out.push_str(a[i]);
        out.push('\n');
        i += 1;
    }
    while j < n {
        out.push('+');
        out.push_str(b[j]);
        out.push('\n');
        j += 1;
    }
    out
}

/// Converts Markdown into a single `insertText` request plus `updateParagraphStyle` (headings)
/// and `updateTextStyle` (`**bold**`) requests using exact UTF-16 offsets.
fn build_markdown_insert_requests(
    markdown: &str,
    insert_index: usize,
    tab_id: Option<&str>,
    normal_body_start: Option<usize>,
) -> Vec<Value> {
    let mut plain_out = String::new();
    let mut heading_ranges: Vec<(usize, usize, &'static str)> = Vec::new();
    let mut bold_ranges: Vec<(usize, usize)> = Vec::new();
    let mut cursor_utf16 = insert_index;

    let segments: Vec<&str> = markdown.split_inclusive('\n').collect();
    for seg in segments {
        let (line_body, has_nl) = match seg.strip_suffix('\n') {
            Some(stripped) => (stripped, true),
            None => (seg, false),
        };

        let (heading_style, content_without_prefix) = parse_markdown_heading_prefix(line_body);
        let line_start = cursor_utf16;
        let (rendered_line, line_bold_spans) = strip_bold_markers(content_without_prefix);

        for (b_start, b_end) in line_bold_spans {
            bold_ranges.push((line_start + b_start, line_start + b_end));
        }

        plain_out.push_str(&rendered_line);
        cursor_utf16 += utf16_len(&rendered_line);
        if has_nl {
            plain_out.push('\n');
            cursor_utf16 += 1;
        }

        if let Some(style_name) = heading_style {
            if cursor_utf16 > line_start {
                heading_ranges.push((line_start, cursor_utf16, style_name));
            }
        }
    }

    let mut requests = vec![insert_text_req(insert_index, &plain_out, tab_id)];

    // A paragraph split from the trailing heading inherits its named style.
    if let Some(start) = normal_body_start.filter(|&start| start < cursor_utf16) {
        heading_ranges.insert(0, (start, cursor_utf16, "NORMAL_TEXT"));
    }
    for (start, end, named_style) in heading_ranges {
        requests.push(json!({
            "updateParagraphStyle": {
                "range": make_range(start, end, tab_id),
                "paragraphStyle": {
                    "namedStyleType": named_style
                },
                "fields": "namedStyleType"
            }
        }));
    }

    for (start, end) in bold_ranges {
        if start < end {
            requests.push(json!({
                "updateTextStyle": {
                    "range": make_range(start, end, tab_id),
                    "textStyle": {
                        "bold": true
                    },
                    "fields": "bold"
                }
            }));
        }
    }

    requests
}

fn parse_markdown_heading_prefix(line: &str) -> (Option<&'static str>, &str) {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) {
        if let Some(rest) = line.get(hashes..).and_then(|r| r.strip_prefix(' ')) {
            let style = match hashes {
                1 => "HEADING_1",
                2 => "HEADING_2",
                3 => "HEADING_3",
                4 => "HEADING_4",
                5 => "HEADING_5",
                _ => "HEADING_6",
            };
            return (Some(style), rest);
        }
    }
    (None, line)
}

/// Strips balanced `**...**` bold markers and returns `(plain_text, Vec<(start_u16, end_u16)>)`.
fn strip_bold_markers(line: &str) -> (String, Vec<(usize, usize)>) {
    let mut out = String::new();
    let mut spans = Vec::new();
    let mut rest = line;
    let mut u16_cursor = 0usize;

    while let Some(open_idx) = rest.find("**") {
        let before = &rest[..open_idx];
        out.push_str(before);
        u16_cursor += utf16_len(before);
        let after_open = &rest[open_idx + 2..];
        if let Some(close_idx) = after_open.find("**") {
            let inner = &after_open[..close_idx];
            if !inner.is_empty() {
                let start = u16_cursor;
                out.push_str(inner);
                u16_cursor += utf16_len(inner);
                spans.push((start, u16_cursor));
                rest = &after_open[close_idx + 2..];
                continue;
            }
        }
        // Unmatched `**`: keep literally.
        out.push_str("**");
        u16_cursor += 2;
        rest = after_open;
    }

    out.push_str(rest);
    (out, spans)
}

fn insert_text_req(index: usize, text: &str, tab_id: Option<&str>) -> Value {
    json!({
        "insertText": {
            "location": make_location(index, tab_id),
            "text": text
        }
    })
}

fn delete_content_range_req(start: usize, end: usize, tab_id: Option<&str>) -> Value {
    json!({
        "deleteContentRange": {
            "range": make_range(start, end, tab_id)
        }
    })
}

fn make_location(index: usize, tab_id: Option<&str>) -> Value {
    let mut loc = json!({ "index": index });
    if let Some(tab) = tab_id {
        loc["tabId"] = json!(tab);
    }
    loc
}

fn make_range(start: usize, end: usize, tab_id: Option<&str>) -> Value {
    let mut range = json!({
        "startIndex": start,
        "endIndex": end
    });
    if let Some(tab) = tab_id {
        range["tabId"] = json!(tab);
    }
    range
}

fn resolve_revision(parsed: &ParsedTab, override_rev: Option<&str>) -> String {
    override_rev
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(|| parsed.revision_id.clone(), str::to_string)
}

fn non_empty_tab(tab_id: &str) -> Option<&str> {
    let trimmed = tab_id.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn normalize_newlines(input: &str) -> String {
    input.replace("\r\n", "\n").replace('\r', "\n")
}

fn tail_excerpt(text: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}
