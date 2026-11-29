//! Zero-login public Google Docs Markdown export reader (`/document/d/{id}/export?format=md`).

use google_core::{GoogleError, GoogleResourceKind, Result};
use percent_encoding::percent_decode_str;
use reqwest::header::{CONTENT_DISPOSITION, CONTENT_TYPE, USER_AGENT};
use url::Url;

use crate::models::{doc_web_view_link, DocDetail, DocLink, DocSection, DocTabSummary};
use crate::parser::{
    find_unique_section_index, truncate_markdown_boundary, utf16_len, ParseOptions,
    DEFAULT_COMPACT_CHARS,
};

/// Default Google Docs web origin used for zero-login public Markdown exports.
pub const DEFAULT_DOCS_WEB_BASE_URL: &str = "https://docs.google.com";
/// Default Google Drive web origin used for zero-login shared text/Markdown file downloads.
pub const DEFAULT_DRIVE_WEB_BASE_URL: &str = "https://drive.google.com";

const PUBLIC_USER_AGENT: &str = "bitefoundry-gdocs/0.1";
const MAX_PUBLIC_DOWNLOAD_BYTES: usize = 10 * 1024 * 1024;
const PRIVATE_DOC_HINT: &str = "This Google Doc or Drive file is private. Share it as 'Anyone with the link can view' for zero-login reading, or sign in with `gdocs login --oauth-file <client_secret.json>`.";

#[derive(Debug, Clone)]
pub(crate) struct FetchedPublicDoc {
    pub(crate) title: String,
    pub(crate) raw_markdown: String,
    pub(crate) web_view_link: Option<String>,
}

/// Fetches a publicly shared Google Doc via `/document/d/{doc_id}/export?format=md`
/// and parses it into a [`DocDetail`].
pub async fn fetch_public_doc(
    client: &reqwest::Client,
    web_base_url: &str,
    doc_id: &str,
    opts: &ParseOptions,
) -> Result<DocDetail> {
    let fetched = fetch_public_doc_raw(client, web_base_url, doc_id, opts.tab.as_deref()).await?;
    parse_exported_markdown(
        doc_id,
        opts.tab.as_deref(),
        &fetched.title,
        &fetched.raw_markdown,
        opts,
    )
}

pub(crate) async fn fetch_public_resource_raw(
    client: &reqwest::Client,
    docs_web_base_url: &str,
    doc_id: &str,
    kind: GoogleResourceKind,
    tab: Option<&str>,
) -> Result<FetchedPublicDoc> {
    let drive_base = if docs_web_base_url.trim_end_matches('/') == DEFAULT_DOCS_WEB_BASE_URL {
        DEFAULT_DRIVE_WEB_BASE_URL
    } else {
        docs_web_base_url
    };

    if kind == GoogleResourceKind::File {
        match fetch_public_drive_file_raw(client, drive_base, doc_id).await {
            Ok(doc) => Ok(doc),
            Err(GoogleError::ApiError { status: 400, .. }) => {
                fetch_public_doc_raw(client, docs_web_base_url, doc_id, tab).await
            }
            Err(err) => Err(err),
        }
    } else {
        match fetch_public_doc_raw(client, docs_web_base_url, doc_id, tab).await {
            Ok(doc) => Ok(doc),
            Err(GoogleError::ApiError { status: 400, .. }) => {
                fetch_public_drive_file_raw(client, drive_base, doc_id).await
            }
            Err(err) => Err(err),
        }
    }
}

pub(crate) async fn fetch_public_doc_raw(
    client: &reqwest::Client,
    web_base_url: &str,
    doc_id: &str,
    tab: Option<&str>,
) -> Result<FetchedPublicDoc> {
    let base = web_base_url.trim_end_matches('/');
    let mut url = Url::parse(&format!("{base}/document/d/{doc_id}/export")).map_err(|err| {
        GoogleError::InvalidInput(format!(
            "invalid public export URL base '{web_base_url}': {err}"
        ))
    })?;
    url.query_pairs_mut().append_pair("format", "md");
    if let Some(tab_id) = tab.map(str::trim).filter(|t| !t.is_empty()) {
        url.query_pairs_mut().append_pair("tab", tab_id);
    }

    let resp = client
        .get(url)
        .header(USER_AGENT, PUBLIC_USER_AGENT)
        .send()
        .await?;
    let status = resp.status();
    let status_u16 = status.as_u16();
    let final_host = resp.url().host_str().unwrap_or("").to_ascii_lowercase();
    let content_type = header_str(resp.headers(), CONTENT_TYPE).to_ascii_lowercase();
    let disposition = header_str(resp.headers(), CONTENT_DISPOSITION);

    if status_u16 == 404 {
        return Err(GoogleError::NotFound {
            resource: doc_id.to_string(),
            message: "Public Google Doc not found. Check the URL or sharing permissions.".into(),
        });
    }
    if status_u16 == 400 {
        return Err(GoogleError::ApiError {
            status: 400,
            code: Some("NOT_A_NATIVE_DOC".into()),
            message:
                "Public Google Docs export returned HTTP 400 (file may be a non-Docs Drive file)."
                    .into(),
        });
    }
    if status_u16 == 401
        || status_u16 == 403
        || final_host.contains("accounts.google.com")
        || content_type.starts_with("text/html")
    {
        return Err(GoogleError::AuthRequired {
            account: "public".into(),
            hint: PRIVATE_DOC_HINT.into(),
        });
    }
    if !status.is_success() {
        let excerpt = resp.text().await.unwrap_or_default();
        let message = if excerpt.trim().is_empty() {
            format!("Public Google Docs export failed with HTTP {status_u16}")
        } else {
            excerpt.chars().take(240).collect()
        };
        return Err(GoogleError::ApiError {
            status: status_u16,
            code: Some("PUBLIC_EXPORT_ERROR".into()),
            message,
        });
    }

    let raw_markdown = resp.text().await?;
    let title = extract_title_from_content_disposition(&disposition).unwrap_or_default();
    Ok(FetchedPublicDoc {
        title,
        raw_markdown,
        web_view_link: None,
    })
}

pub(crate) async fn fetch_public_drive_file_raw(
    client: &reqwest::Client,
    drive_web_base_url: &str,
    file_id: &str,
) -> Result<FetchedPublicDoc> {
    let base = drive_web_base_url.trim_end_matches('/');
    let mut url = Url::parse(&format!("{base}/uc")).map_err(|err| {
        GoogleError::InvalidInput(format!(
            "invalid public Drive base URL '{drive_web_base_url}': {err}"
        ))
    })?;
    url.query_pairs_mut()
        .append_pair("export", "download")
        .append_pair("id", file_id);

    let resp = client
        .get(url)
        .header(USER_AGENT, PUBLIC_USER_AGENT)
        .send()
        .await?;
    let status = resp.status();
    let status_u16 = status.as_u16();
    let final_host = resp.url().host_str().unwrap_or("").to_ascii_lowercase();
    let content_type = header_str(resp.headers(), CONTENT_TYPE).to_ascii_lowercase();
    let disposition = header_str(resp.headers(), CONTENT_DISPOSITION);

    if status_u16 == 404 {
        return Err(GoogleError::NotFound {
            resource: file_id.to_string(),
            message: "Public Google Drive file not found. Check the URL or sharing permissions."
                .into(),
        });
    }
    if status_u16 == 401
        || status_u16 == 403
        || final_host.contains("accounts.google.com")
        || content_type.starts_with("text/html")
    {
        return Err(GoogleError::AuthRequired {
            account: "public".into(),
            hint: PRIVATE_DOC_HINT.into(),
        });
    }
    if !status.is_success() {
        return Err(GoogleError::ApiError {
            status: status_u16,
            code: Some("PUBLIC_DRIVE_DOWNLOAD_ERROR".into()),
            message: format!("Public Google Drive download failed with HTTP {status_u16}"),
        });
    }

    let bytes = resp.bytes().await?;
    if bytes.len() > MAX_PUBLIC_DOWNLOAD_BYTES {
        return Err(GoogleError::InvalidInput(format!(
            "Public Google Drive file exceeds the 10 MiB text preview limit ({} bytes).",
            bytes.len()
        )));
    }

    let title = extract_title_from_content_disposition(&disposition).unwrap_or_default();
    if bytes.contains(&0) {
        let label = if title.is_empty() { file_id } else { &title };
        let ct = if content_type.is_empty() {
            "binary"
        } else {
            &content_type
        };
        return Err(GoogleError::InvalidInput(format!(
            "Public Drive file '{label}' appears to be binary ({ct}) and cannot be displayed as text/Markdown in gdocs."
        )));
    }
    let raw_markdown = String::from_utf8(bytes.to_vec()).map_err(|_| {
        let label = if title.is_empty() { file_id } else { &title };
        GoogleError::InvalidInput(format!(
            "Public Drive file '{label}' is not valid UTF-8 text and cannot be displayed in gdocs."
        ))
    })?;

    Ok(FetchedPublicDoc {
        title,
        raw_markdown,
        web_view_link: Some(format!("https://drive.google.com/file/d/{file_id}/view")),
    })
}

fn header_str(headers: &reqwest::header::HeaderMap, name: reqwest::header::HeaderName) -> String {
    headers
        .get(name)
        .map(|v| String::from_utf8_lossy(v.as_bytes()).trim().to_string())
        .unwrap_or_default()
}

/// Parses exported Google Docs Markdown into a [`DocDetail`] with ATX heading sections,
/// inline hyperlinks, optional `--section` filtering, and compact truncation.
pub fn parse_exported_markdown(
    doc_id: &str,
    tab: Option<&str>,
    title: &str,
    raw_md: &str,
    opts: &ParseOptions,
) -> Result<DocDetail> {
    let raw_stripped = raw_md.strip_prefix('\u{feff}').unwrap_or(raw_md);
    let normalized = raw_stripped.replace("\r\n", "\n").replace('\r', "\n");
    let (sections, section_markdowns, links) = scan_markdown(&normalized);

    let full_markdown = if let Some(query) = opts
        .section
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        section_markdowns[find_unique_section_index(&sections, query)?].clone()
    } else {
        normalized.trim_end().to_string()
    };

    let total_chars = full_markdown.chars().count();
    let max_chars = if opts.max_chars == 0 {
        DEFAULT_COMPACT_CHARS
    } else {
        opts.max_chars
    };
    let (markdown, omitted_chars, compact_hint) = if !opts.full && total_chars > max_chars {
        let truncated = truncate_markdown_boundary(&full_markdown, max_chars);
        let omitted = total_chars.saturating_sub(truncated.chars().count());
        (
            truncated,
            omitted,
            Some("Pass --full or --section <heading> to read full content".into()),
        )
    } else {
        (full_markdown, 0, None)
    };

    let effective_title = if !title.trim().is_empty() {
        title.trim().to_string()
    } else if let Some(h1) = sections.iter().find(|s| s.level == 1) {
        h1.heading.clone()
    } else {
        doc_id.to_string()
    };
    let tab_id = tab.map(str::trim).unwrap_or("").to_string();
    let tab_title = if tab_id.is_empty() {
        effective_title.clone()
    } else {
        tab_id.clone()
    };
    let web_view_link = doc_web_view_link(doc_id, (!tab_id.is_empty()).then_some(tab_id.as_str()));

    Ok(DocDetail {
        doc_id: doc_id.to_string(),
        tab_id: tab_id.clone(),
        tab_title: tab_title.clone(),
        title: effective_title,
        revision_id: "public-export".into(),
        tabs: vec![DocTabSummary {
            tab_id,
            title: tab_title,
            index: 0,
            level: 0,
            parent_tab_id: None,
        }],
        sections,
        markdown,
        links,
        char_count: total_chars,
        omitted_chars,
        compact_hint,
        web_view_link,
    })
}

fn extract_title_from_content_disposition(header: &str) -> Option<String> {
    let (mut ext_name, mut plain_name) = (None, None);
    for part in header.split(';') {
        let Some((raw_key, raw_val)) = part.trim().split_once('=') else {
            continue;
        };
        let key = raw_key.trim().to_ascii_lowercase();
        let val = raw_val.trim();
        if key == "filename*" {
            let unq = val.trim_matches('"');
            let enc = unq
                .split_once('\'')
                .and_then(|(_, r)| r.split_once('\'').map(|(_, v)| v))
                .unwrap_or(unq);
            ext_name =
                clean_filename_title(&percent_decode_str(enc).decode_utf8_lossy()).or(ext_name);
        } else if key == "filename" {
            plain_name =
                clean_filename_title(&val.trim_matches('"').replace("\\\"", "\"")).or(plain_name);
        }
    }
    ext_name.or(plain_name)
}

fn clean_filename_title(raw: &str) -> Option<String> {
    let composed = compose_hangul_nfd(raw.trim());
    let lower = composed.to_ascii_lowercase();
    let strip_len = if lower.ends_with(".markdown") {
        ".markdown".len()
    } else if lower.ends_with(".md") {
        ".md".len()
    } else {
        0
    };
    let title = composed[..composed.len() - strip_len].trim();
    (!title.is_empty()).then(|| title.to_string())
}

/// Composes macOS-style Hangul NFD Jamo (`U+1100..U+11C2`) into NFC precomposed syllables
/// (`U+AC00..U+D7A3`) per Unicode §3.12 so Korean filenames render cleanly in Windows/TUI grids.
fn compose_hangul_nfd(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        let cp = chars[i] as u32;
        if (0x1100..=0x1112).contains(&cp) && i + 1 < chars.len() {
            let v_cp = chars[i + 1] as u32;
            if (0x1161..=0x1175).contains(&v_cp) {
                let mut syl = 0xAC00 + ((cp - 0x1100) * 21 + (v_cp - 0x1161)) * 28;
                i += 2;
                if i < chars.len() {
                    let t_cp = chars[i] as u32;
                    if (0x11A8..=0x11C2).contains(&t_cp) {
                        syl += t_cp - 0x11A7;
                        i += 1;
                    }
                }
                if let Some(ch) = char::from_u32(syl) {
                    out.push(ch);
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn scan_markdown(md: &str) -> (Vec<DocSection>, Vec<String>, Vec<DocLink>) {
    let mut raw: Vec<(u8, String, usize, usize, usize)> = Vec::new();
    let mut links = Vec::new();
    let mut fence = None;
    let (mut byte_pos, mut u16_pos) = (0usize, 0usize);

    for chunk in md.split_inclusive('\n') {
        let line = chunk.strip_suffix('\n').unwrap_or(chunk);
        let next_u16 = u16_pos + utf16_len(chunk);
        if !update_fence_state(line, &mut fence) && fence.is_none() {
            if let Some((level, heading)) = parse_atx_heading(line) {
                raw.push((level, heading, byte_pos, u16_pos, next_u16));
            }
            extract_inline_links(line, &mut links);
        }
        byte_pos += chunk.len();
        u16_pos = next_u16;
    }

    if raw.is_empty() {
        scan_plain_banner_sections(md, &mut raw);
    }

    let mut sections = Vec::with_capacity(raw.len());
    let mut section_mds = Vec::with_capacity(raw.len());
    for (idx, (level, heading, b_start, u_start, body_u16)) in raw.iter().enumerate() {
        let next = raw[idx + 1..].iter().find(|n| n.0 <= *level);
        let end_byte = next.map_or(md.len(), |n| n.2);
        let end_utf16 = next.map_or(u16_pos, |n| n.3).max(*body_u16);
        let slice = md
            .get(*b_start..end_byte)
            .unwrap_or("")
            .trim_end()
            .to_string();
        sections.push(DocSection {
            index: idx,
            level: *level,
            heading: heading.clone(),
            start_utf16: *u_start,
            end_utf16,
            body_start_utf16: *body_u16,
            char_count: slice.chars().count(),
        });
        section_mds.push(slice);
    }
    (sections, section_mds, links)
}

/// Detects plain-text banner headings wrapped in `======` / `------` horizontal rules
/// when a document has no Markdown `#` ATX headings (common in shared Drive `.txt` files).
fn scan_plain_banner_sections(md: &str, out: &mut Vec<(u8, String, usize, usize, usize)>) {
    let chunks: Vec<(&str, usize, usize, usize)> = {
        let mut v = Vec::new();
        let (mut bp, mut up) = (0usize, 0usize);
        for chunk in md.split_inclusive('\n') {
            let line = chunk.strip_suffix('\n').unwrap_or(chunk);
            let next_u16 = up + utf16_len(chunk);
            v.push((line, bp, up, next_u16));
            bp += chunk.len();
            up = next_u16;
        }
        v
    };
    let is_banner_rule = |s: &str| {
        let t = s.trim();
        t.len() >= 6 && (t.bytes().all(|b| b == b'=') || t.bytes().all(|b| b == b'-'))
    };
    let mut i = 0;
    while i + 2 < chunks.len() {
        let (l0, bp0, up0, _) = chunks[i];
        let (l1, _, _, _) = chunks[i + 1];
        let (l2, _, _, next_u16_2) = chunks[i + 2];
        let title = l1.trim();
        if is_banner_rule(l0) && is_banner_rule(l2) && !title.is_empty() && !is_banner_rule(title) {
            let level = if l0.trim().starts_with('=') { 1 } else { 2 };
            out.push((level, title.to_string(), bp0, up0, next_u16_2));
            i += 3;
            continue;
        }
        i += 1;
    }
}

fn update_fence_state(line: &str, state: &mut Option<(char, usize)>) -> bool {
    let trimmed = strip_indent(line);
    let Some(first) = trimmed.chars().next().filter(|&c| c == '`' || c == '~') else {
        return false;
    };
    let count = trimmed.chars().take_while(|&c| c == first).count();
    if count < 3 {
        return false;
    }
    let rest = &trimmed[count..];
    match *state {
        None if first == '`' && rest.contains('`') => false,
        None => {
            *state = Some((first, count));
            true
        }
        Some((ch, len)) if first == ch && count >= len && rest.trim().is_empty() => {
            *state = None;
            true
        }
        Some(_) => false,
    }
}

fn parse_atx_heading(line: &str) -> Option<(u8, String)> {
    let trimmed = strip_indent(line);
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let after = &trimmed[hashes..];
    if !after.is_empty() && !after.starts_with([' ', '\t']) {
        return None;
    }
    let mut text = after.trim();
    let stripped = text.trim_end_matches('#');
    if stripped.len() < text.len() && (stripped.is_empty() || stripped.ends_with([' ', '\t'])) {
        text = stripped.trim_end();
    }
    (!text.is_empty()).then(|| (hashes as u8, text.to_string()))
}

fn strip_indent(line: &str) -> &str {
    &line[line.bytes().take(3).take_while(|&b| b == b' ').count()..]
}

fn extract_inline_links(line: &str, out: &mut Vec<DocLink>) {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            if let Some(rel) = line[i..].find(&line[start..i]) {
                i += rel + (i - start);
            }
            continue;
        }
        if bytes[i] == b'!' && bytes.get(i + 1) == Some(&b'[') {
            i += 2;
            continue;
        }
        if bytes[i] == b'[' {
            if let Some((label, url, next_pos)) = parse_link_at(line, i) {
                if url.starts_with("http://") || url.starts_with("https://") {
                    out.push(DocLink { text: label, url });
                }
                i = next_pos;
                continue;
            }
        }
        i += 1;
    }
}

fn parse_link_at(line: &str, start: usize) -> Option<(String, String, usize)> {
    let bytes = line.as_bytes();
    let cb = find_matching_delim(bytes, start, b'[', b']')?;
    if bytes.get(cb + 1) != Some(&b'(') {
        return None;
    }
    let cp = find_matching_delim(bytes, cb + 1, b'(', b')')?;
    let label = line[start + 1..cb].trim();
    let raw_url = line[cb + 2..cp]
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_start_matches('<')
        .trim_end_matches('>');
    (!label.is_empty() && !raw_url.is_empty()).then(|| (label.into(), raw_url.into(), cp + 1))
}

fn find_matching_delim(bytes: &[u8], start: usize, open: u8, close: u8) -> Option<usize> {
    if bytes.get(start) != Some(&open) {
        return None;
    }
    let (mut i, mut depth) = (start + 1, 1usize);
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if i + 1 < bytes.len() => i += 2,
            b if b == open => {
                depth += 1;
                i += 1;
            }
            b if b == close => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}
