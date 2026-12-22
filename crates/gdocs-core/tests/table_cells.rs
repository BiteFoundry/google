use gdocs_core::{parse_raw_tab, plan_replace_text};
use serde_json::json;

#[test]
fn table_cell_ranges_use_utf16_and_protect_cell_boundaries() {
    let doc = json!({"documentId":"doc", "tabs":[{
        "tabProperties":{"tabId":"t.2"},
        "documentTab":{"body":{"content":[{
            "startIndex":7, "endIndex":30,
            "table":{"tableRows":[{"tableCells":[
                {"content":[{"startIndex":10,"paragraph":{"elements":[
                    {"textRun":{"content":"😀한\n"}}
                ]}}]},
                {"content":[{"paragraph":{"elements":[
                    {"startIndex":14,"textRun":{"content":"다"}},
                    {"textRun":{"content":"음\n"}}
                ]}},{"startIndex":17,"paragraph":{"elements":[{"textRun":{"content":"끝\n"}}]}}]},
                {"content":[{"paragraph":{"elements":[{"textRun":{"content":"unknown\n"}}]}}]}
            ]}]}
        }]}}
    }]});
    let tab = parse_raw_tab(&doc, Some("t.2")).unwrap();
    let plan = plan_replace_text(&tab, "한", "글", None).unwrap();
    assert_eq!(
        plan.batch_requests[0]["deleteContentRange"]["range"],
        json!({"startIndex":12,"endIndex":13,"tabId":"t.2"})
    );
    assert_eq!(
        plan.batch_requests[1]["insertText"]["location"],
        json!({"index":12,"tabId":"t.2"})
    );
    assert_eq!(tab.plain_map.find_all_utf16_ranges("다음\n끝"), [(14, 18)]);
    assert_eq!(tab.plain_map.find_all_utf16_ranges("\n"), [(16, 17)]);
    assert!(tab.markdown.contains("unknown"));
    for needle in ["한\n", "한\n다", "한다", "끝\n", "unknown"] {
        assert!(
            plan_replace_text(&tab, needle, "bad", None).is_err(),
            "{needle:?}"
        );
    }
    assert!(tab.plain_map.byte_range_to_utf16(4, 8).is_none());
}

#[test]
fn table_cell_without_newline_cannot_steal_match_from_next_cell() {
    let doc = json!({"body":{"content":[{"table":{"tableRows":[{"tableCells":[
        {"content":[{"startIndex":10,"paragraph":{"elements":[{"textRun":{"content":"a"}}]}}]},
        {"content":[{"startIndex":11,"paragraph":{"elements":[{"textRun":{"content":"aa\n"}}]}}]}
    ]}]}}]}});
    let tab = parse_raw_tab(&doc, None).unwrap();
    assert_eq!(tab.plain_map.find_all_utf16_ranges("aa"), [(11, 13)]);
    assert!(tab.plain_map.byte_range_to_utf16(0, 2).is_none());
    assert!(plan_replace_text(&tab, "aa", "b", None).is_ok());
}
