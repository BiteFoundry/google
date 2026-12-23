//! Focused unit and edge-case tests for `gdocs-core` parser, UTF-16 editor, demo fixtures,
//! and URL/target resolution.

use gdocs_core::{
    clamp_delete_end, compute_unified_diff, doc_web_view_link, extract_tabs,
    find_unique_section_index, parse_raw_document, parse_raw_tab, plan_append_markdown,
    plan_create_doc, plan_replace_section, plan_replace_text, safe_append_index, utf16_code_units,
    DemoWorkspace, DocSection, GdocsService, ParseOptions, DEMO_DOC_MEETING_ID,
    DEMO_DOC_ROADMAP_ID, DEMO_DOC_RUNBOOK_ID, DEMO_DOC_SPEC_ID,
};
use google_core::GoogleError;
use serde_json::json;

#[test]
fn extract_tabs_flattens_nested_child_tabs_in_preorder() {
    let raw = json!({
        "documentId": "doc-nested-12345",
        "title": "Nested Tabs",
        "revisionId": "rev-1",
        "tabs": [
            {
                "tabProperties": { "tabId": "t.0", "title": "Root" },
                "documentTab": { "body": { "content": [] } },
                "childTabs": [
                    {
                        "tabProperties": { "tabId": "t.0.1", "title": "Child A" },
                        "documentTab": { "body": { "content": [] } }
                    },
                    {
                        "tabProperties": { "tabId": "t.0.2", "title": "Child B" },
                        "documentTab": { "body": { "content": [] } }
                    }
                ]
            },
            {
                "tabProperties": { "tabId": "t.1", "title": "Sibling" },
                "documentTab": { "body": { "content": [] } }
            }
        ]
    });

    let tabs = extract_tabs(&raw);
    assert_eq!(tabs.len(), 4);
    assert_eq!(tabs[0].summary.tab_id, "t.0");
    assert_eq!(tabs[0].summary.level, 0);
    assert_eq!(tabs[1].summary.tab_id, "t.0.1");
    assert_eq!(tabs[1].summary.level, 1);
    assert_eq!(tabs[1].summary.parent_tab_id.as_deref(), Some("t.0"));
    assert_eq!(tabs[2].summary.tab_id, "t.0.2");
    assert_eq!(tabs[3].summary.tab_id, "t.1");
    assert_eq!(tabs[3].summary.level, 0);
}

#[test]
fn parse_raw_document_isolates_single_section() {
    let demo = DemoWorkspace::default_workspace();
    let raw = demo.get_raw_doc(DEMO_DOC_SPEC_ID).unwrap();
    let detail = parse_raw_document(
        raw,
        &ParseOptions {
            section: Some("launch checklist".to_string()),
            ..ParseOptions::default()
        },
    )
    .unwrap();
    assert!(detail.markdown.contains("## Launch Checklist"));
    assert!(detail
        .markdown
        .contains("- [x] Implement google-core foundation"));
    assert!(!detail.markdown.contains("## Core Components"));
}

#[test]
fn parse_raw_document_renders_nested_bullets_and_checkbox_glyphs() {
    let raw = json!({
        "documentId": "doc-list-1234567890",
        "title": "Lists",
        "revisionId": "rev-list",
        "lists": {
            "chk": {
                "listProperties": {
                    "nestingLevels": [{ "glyphSymbol": "☑" }]
                }
            }
        },
        "body": {
            "content": [
                {
                    "startIndex": 1, "endIndex": 10,
                    "paragraph": {
                        "bullet": { "listId": "chk", "nestingLevel": 0 },
                        "elements": [{ "textRun": { "content": "Done item\n" } }]
                    }
                }
            ]
        }
    });
    let detail = parse_raw_document(&raw, &ParseOptions::default()).unwrap();
    assert!(detail.markdown.contains("- [x] Done item"));
}

#[test]
fn find_unique_section_index_rejects_empty_and_missing() {
    let sections = vec![DocSection {
        index: 0,
        level: 1,
        heading: "Intro".to_string(),
        start_utf16: 1,
        end_utf16: 20,
        body_start_utf16: 7,
        char_count: 10,
    }];
    assert_eq!(find_unique_section_index(&sections, "  INTRO ").unwrap(), 0);
    assert!(matches!(
        find_unique_section_index(&sections, "").unwrap_err(),
        GoogleError::InvalidInput(_)
    ));
    assert!(matches!(
        find_unique_section_index(&sections, "Missing").unwrap_err(),
        GoogleError::NotFound { .. }
    ));
}

#[test]
fn safe_append_index_and_clamp_delete_end_handle_edge_cases() {
    assert_eq!(safe_append_index(0), 1);
    assert_eq!(safe_append_index(1), 1);
    assert_eq!(safe_append_index(2), 1);
    assert_eq!(safe_append_index(42), 41);

    assert_eq!(clamp_delete_end(10, 1), 0);
    assert_eq!(clamp_delete_end(5, 5), 4);
    assert_eq!(utf16_code_units("a한🚀"), 4);
}

#[test]
fn compute_unified_diff_handles_identical_add_and_replace() {
    let same = compute_unified_diff("a\nb", "a\nb");
    assert_eq!(same, "--- before\n+++ after\n");

    let diff = compute_unified_diff("line1\nold\nline3", "line1\nnew\nline3");
    assert!(diff.contains("-old\n"));
    assert!(diff.contains("+new\n"));
    assert!(diff.contains(" line1\n"));
}

#[test]
fn plan_create_doc_validates_title_and_trims_optionals() {
    assert!(plan_create_doc("   ", None, None).is_err());
    let plan = plan_create_doc("  My Doc  ", Some("  folder-1 "), Some("   ")).unwrap();
    assert_eq!(plan.title, "My Doc");
    assert_eq!(plan.parent_id.as_deref(), Some("folder-1"));
    assert_eq!(plan.markdown, None);
}

#[test]
fn plan_append_and_replace_text_reject_empty_inputs() {
    let demo = DemoWorkspace::default_workspace();
    let raw = demo.get_raw_doc(DEMO_DOC_ROADMAP_ID).unwrap();
    let parsed = parse_raw_tab(raw, None).unwrap();

    assert!(plan_append_markdown(&parsed, "   \n ", None).is_err());
    assert!(plan_replace_text(&parsed, "", "replacement", None).is_err());
}

#[test]
fn replace_empty_trailing_heading_inserts_a_body_before_the_final_newline() {
    let raw = json!({"documentId":"empty-footer", "body":{"content":[{
        "startIndex":1, "endIndex":8, "paragraph":{
            "paragraphStyle":{"namedStyleType":"HEADING_1"},
            "elements":[{"textRun":{"content":"Footer\n"}}]
        }
    }]}});
    let parsed = parse_raw_tab(&raw, None).unwrap();
    let plan = plan_replace_section(&parsed, "Footer", "**Body**", None).unwrap();
    let req = &plan.batch_requests;
    assert_eq!(req[0]["insertText"]["location"]["index"], 7);
    assert_eq!(req[0]["insertText"]["text"], "\nBody");
    assert_eq!(req[1]["updateParagraphStyle"]["range"]["startIndex"], 8);
    assert_eq!(
        req[1]["updateParagraphStyle"]["paragraphStyle"]["namedStyleType"],
        "NORMAL_TEXT"
    );
    assert_eq!(req[2]["updateTextStyle"]["range"]["startIndex"], 8);
    assert_eq!(req[2]["updateTextStyle"]["range"]["endIndex"], 12);
}

#[test]
fn plan_replace_section_preserves_following_heading_newline() {
    let demo = DemoWorkspace::default_workspace();
    let raw = demo.get_raw_doc(DEMO_DOC_ROADMAP_ID).unwrap();
    let parsed = parse_raw_tab(raw, None).unwrap();

    // "Milestones" is followed by "Success Criteria"
    let plan = plan_replace_section(&parsed, "Milestones", "Updated milestone body", None).unwrap();
    let insert_text = plan
        .batch_requests
        .iter()
        .find_map(|r| r["insertText"]["text"].as_str())
        .unwrap();
    assert!(insert_text.ends_with('\n'));
}

#[test]
fn demo_workspace_exposes_all_four_docs_comments_and_search() {
    let demo = DemoWorkspace::default_workspace();
    for id in [
        DEMO_DOC_SPEC_ID,
        DEMO_DOC_ROADMAP_ID,
        DEMO_DOC_RUNBOOK_ID,
        DEMO_DOC_MEETING_ID,
    ] {
        let detail = demo.get_doc(id, &ParseOptions::default()).unwrap();
        assert!(!detail.title.is_empty());
        assert!(!detail.sections.is_empty());
        let comments = demo.list_comments(id, false).unwrap();
        assert!(!comments.is_empty());
    }
    assert!(demo.list_comments("unknown-id", false).is_err());
    assert!(!demo.search("Roadmap", 5).is_empty());
    assert!(demo.search("   ", 5).is_empty());
}

#[test]
fn doc_web_view_link_formats_with_and_without_tab() {
    assert_eq!(
        doc_web_view_link("abc1234567", None),
        "https://docs.google.com/document/d/abc1234567/edit"
    );
    assert_eq!(
        doc_web_view_link("abc1234567", Some("")),
        "https://docs.google.com/document/d/abc1234567/edit"
    );
    assert_eq!(
        doc_web_view_link("abc1234567", Some("t.1")),
        "https://docs.google.com/document/d/abc1234567/edit?tab=t.1"
    );
}

#[test]
fn service_resolve_target_rejects_sheets_url_with_helpful_hint() {
    let svc = GdocsService::new_demo(false).unwrap();
    let err = svc
        .resolve_target(
            "https://docs.google.com/spreadsheets/d/1BxiMVs0XRA5nFMdKvBdBZjgmUUqptlbs74OgvE2upms/edit#gid=0",
        )
        .unwrap_err();
    match err {
        GoogleError::WrongResourceKind {
            expected,
            actual,
            hint,
        } => {
            assert_eq!(expected, "document");
            assert_eq!(actual, "spreadsheet");
            assert!(hint.contains("gsheets"));
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn plain_text_utf16_map_handles_emoji_surrogates_and_korean_slicing() {
    let demo = DemoWorkspace::default_workspace();
    let raw = demo.get_raw_doc(DEMO_DOC_SPEC_ID).unwrap();
    let parsed = parse_raw_tab(raw, Some("t.0")).unwrap();
    let ranges = parsed.plain_map.find_all_utf16_ranges("이모지 🚀 및 한글");
    assert_eq!(ranges.len(), 1);
    let (s, e) = ranges[0];
    assert_eq!(e - s, utf16_code_units("이모지 🚀 및 한글"));
    assert_eq!(parsed.plain_map.slice_utf16(s, e), "이모지 🚀 및 한글");
}

#[test]
fn table_renderer_escapes_pipes_and_joins_multiline_cells() {
    let raw = json!({
        "documentId": "doc-table-1234567890",
        "title": "Table Doc",
        "revisionId": "rev-tbl",
        "body": {
            "content": [{
                "startIndex": 1,
                "endIndex": 40,
                "table": {
                    "tableRows": [
                        {
                            "tableCells": [
                                { "content": [{ "paragraph": { "elements": [{ "textRun": { "content": "Col A | B\n" } }] } }] },
                                { "content": [{ "paragraph": { "elements": [{ "textRun": { "content": "Notes\n" } }] } }] }
                            ]
                        },
                        {
                            "tableCells": [
                                { "content": [{ "paragraph": { "elements": [{ "textRun": { "content": "Val 1\n" } }] } }] },
                                { "content": [
                                    { "paragraph": { "elements": [{ "textRun": { "content": "Line 1\n" } }] } },
                                    { "paragraph": { "elements": [{ "textRun": { "content": "Line 2\n" } }] } }
                                ] }
                            ]
                        }
                    ]
                }
            }]
        }
    });
    let detail = parse_raw_document(&raw, &ParseOptions::default()).unwrap();
    assert!(detail.markdown.contains(r"| Col A \| B | Notes |"));
    assert!(detail.markdown.contains("| Val 1 | Line 1<br>Line 2 |"));
}

#[tokio::test]
async fn readonly_service_blocks_all_live_mutations_but_allows_dry_run() {
    let svc = GdocsService::new_demo(true).unwrap();
    assert!(svc.is_readonly());

    assert!(svc.create_doc("Title", None, None).await.is_err());
    assert!(svc.add_comment(DEMO_DOC_SPEC_ID, "hi", None).await.is_err());
    assert!(svc
        .append_doc_markdown(DEMO_DOC_SPEC_ID, None, "hi", None, false)
        .await
        .is_err());
    assert!(svc
        .replace_doc_section(DEMO_DOC_SPEC_ID, None, "Core Components", "hi", None, false)
        .await
        .is_err());
    assert!(svc
        .replace_doc_text(DEMO_DOC_SPEC_ID, None, "BiteFoundry", "BF", None, false)
        .await
        .is_err());
    assert!(svc
        .replace_doc_markdown(DEMO_DOC_SPEC_ID, None, "# Updated", None, false)
        .await
        .is_err());

    // dry_run still previews cleanly
    let preview = svc
        .append_doc_markdown(DEMO_DOC_SPEC_ID, None, "preview only", None, true)
        .await
        .unwrap();
    assert!(!preview.applied);
    assert!(preview.dry_run.is_some());

    let replace_preview = svc
        .replace_doc_markdown(DEMO_DOC_SPEC_ID, None, "# Updated Title\nBody", None, true)
        .await
        .unwrap();
    assert!(!replace_preview.applied);
    let dry = replace_preview.dry_run.expect("dry run payload");
    assert!(dry.requests_count >= 2);
    assert!(dry.unified_diff.contains("+# Updated Title"));
}

#[test]
fn doc_detail_and_status_roundtrip_serde_json() {
    let svc = GdocsService::new_demo(false).unwrap();
    let status = svc.status().unwrap();
    let encoded = serde_json::to_string(&status).unwrap();
    let decoded: gdocs_core::GdocsStatus = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded, status);
    assert!(decoded.demo_mode);
    assert!(decoded.cached_docs_count >= 4);
}

#[tokio::test]
async fn mcp_get_doc_honors_compact_and_max_chars_parameters() {
    use gdocs_core::GdocsMcpHandler;
    use google_core::mcp::{handle_json_line, McpServerConfig};
    use std::sync::Arc;

    let svc = Arc::new(GdocsService::new_demo(false).unwrap());
    let handler = GdocsMcpHandler::new(svc);
    let cfg = McpServerConfig::new("gdocs", "0.1.0");

    let req = json!({
        "jsonrpc": "2.0",
        "id": 9,
        "method": "tools/call",
        "params": {
            "name": "get_doc",
            "arguments": {
                "doc": DEMO_DOC_SPEC_ID,
                "compact": true,
                "max_chars": 200
            }
        }
    });
    let raw = handle_json_line(&req.to_string(), &cfg, &handler)
        .await
        .unwrap();
    let resp: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(resp["result"]["isError"], false);
    let inner: serde_json::Value =
        serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(inner["omitted_chars"].as_u64().unwrap() > 0);
    assert!(inner["compact_hint"].as_str().unwrap().contains("--full"));
}

#[tokio::test]
async fn section_dry_run_diff_shows_deleted_table_rows() {
    let svc = GdocsService::new_demo(false).unwrap();
    let preview = svc
        .replace_doc_section(
            DEMO_DOC_SPEC_ID,
            None,
            "Core Components",
            "Replaced",
            None,
            true,
        )
        .await
        .unwrap();
    let diff = preview.dry_run.unwrap().unified_diff;
    assert!(diff.contains("-| Crate | Role | Status |"), "{diff}");
    assert!(diff.contains("-| google-core |"), "{diff}");
    assert!(diff.contains("+Replaced"), "{diff}");
    // The heading itself is kept, so it must not show up as deleted.
    assert!(!diff.contains("Core Components"), "{diff}");
}

#[test]
fn mcp_catalog_describes_every_tool_and_parameter() {
    let tools = gdocs_core::mcp::build_tool_defs();
    assert_eq!(tools.len(), 11);
    for tool in &tools {
        assert!(!tool.description.trim().is_empty(), "{}", tool.name);
        let properties = tool.input_schema["properties"].as_object().unwrap();
        for (name, schema) in properties {
            let description = schema["description"].as_str().unwrap_or_default();
            assert!(!description.trim().is_empty(), "{}.{name}", tool.name);
        }
    }
}
