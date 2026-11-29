//! Authentic Google Docs v1 JSON fixture builders with exact UTF-16 `startIndex`/`endIndex`
//! values for the offline `--demo` workspace.

use serde_json::{json, Value};

use crate::demo::{
    DEMO_DOC_MEETING_ID, DEMO_DOC_ROADMAP_ID, DEMO_DOC_RUNBOOK_ID, DEMO_DOC_SPEC_ID,
};
use crate::parser::utf16_len;

struct BodyBuilder {
    cursor: usize,
    elements: Vec<Value>,
}

impl BodyBuilder {
    fn new() -> Self {
        Self {
            cursor: 1,
            elements: Vec::new(),
        }
    }

    fn heading(&mut self, level: u8, text: &str) {
        let style = format!("HEADING_{level}");
        self.styled_para(&style, vec![run(text, None)], None);
    }

    fn paragraph(&mut self, runs: Vec<Value>) {
        self.styled_para("NORMAL_TEXT", runs, None);
    }

    fn bullet(&mut self, list_id: &str, nesting: u8, runs: Vec<Value>) {
        self.styled_para(
            "NORMAL_TEXT",
            runs,
            Some(json!({ "listId": list_id, "nestingLevel": nesting })),
        );
    }

    fn checkbox(&mut self, list_id: &str, checked: bool, text: &str) {
        let style = if checked {
            Some(json!({ "strikethrough": true }))
        } else {
            None
        };
        self.styled_para(
            "NORMAL_TEXT",
            vec![run(text, style)],
            Some(json!({ "listId": list_id, "nestingLevel": 0, "checked": checked })),
        );
    }

    fn styled_para(&mut self, named_style: &str, runs: Vec<Value>, bullet: Option<Value>) {
        let para_start = self.cursor;
        let mut el_runs = Vec::new();
        for mut r in runs {
            let content = r["textRun"]["content"].as_str().unwrap_or("").to_string();
            let len = utf16_len(&content);
            let s = self.cursor;
            let e = s + len;
            r["startIndex"] = json!(s);
            r["endIndex"] = json!(e);
            self.cursor = e;
            el_runs.push(r);
        }
        let nl_start = self.cursor;
        let nl_end = nl_start + 1;
        el_runs.push(json!({
            "startIndex": nl_start,
            "endIndex": nl_end,
            "textRun": { "content": "\n" }
        }));
        self.cursor = nl_end;

        let mut para = json!({
            "elements": el_runs,
            "paragraphStyle": { "namedStyleType": named_style }
        });
        if let Some(b) = bullet {
            para["bullet"] = b;
        }
        self.elements.push(json!({
            "startIndex": para_start,
            "endIndex": self.cursor,
            "paragraph": para
        }));
    }

    fn table(&mut self, rows: &[&[&str]]) {
        let table_start = self.cursor;
        let mut table_rows = Vec::new();
        for row in rows {
            let mut cells = Vec::new();
            for cell_text in *row {
                let c_start = self.cursor;
                let content = format!("{cell_text}\n");
                let c_end = c_start + utf16_len(&content);
                self.cursor = c_end;
                cells.push(json!({
                    "content": [{
                        "startIndex": c_start,
                        "endIndex": c_end,
                        "paragraph": {
                            "elements": [{
                                "startIndex": c_start,
                                "endIndex": c_end,
                                "textRun": { "content": content }
                            }],
                            "paragraphStyle": { "namedStyleType": "NORMAL_TEXT" }
                        }
                    }]
                }));
            }
            table_rows.push(json!({ "tableCells": cells }));
        }
        self.elements.push(json!({
            "startIndex": table_start,
            "endIndex": self.cursor,
            "table": { "tableRows": table_rows }
        }));
    }

    fn finish(self) -> Value {
        json!({ "content": self.elements })
    }
}

fn run(text: &str, style: Option<Value>) -> Value {
    let mut tr = json!({ "content": text });
    if let Some(s) = style {
        tr["textStyle"] = s;
    }
    json!({ "textRun": tr })
}

fn plain(text: &str) -> Value {
    run(text, None)
}

fn link_run(text: &str, url: &str) -> Value {
    run(text, Some(json!({ "link": { "url": url } })))
}

fn demo_lists() -> Value {
    json!({
        "list-bullets": {
            "listProperties": {
                "nestingLevels": [
                    { "glyphSymbol": "•" },
                    { "glyphSymbol": "◦" }
                ]
            }
        },
        "list-checks": {
            "listProperties": {
                "nestingLevels": [
                    { "glyphType": "CHECKBOX", "glyphSymbol": "☐" }
                ]
            }
        }
    })
}

pub(crate) fn build_demo_spec_doc() -> Value {
    let mut tab0 = BodyBuilder::new();
    tab0.heading(1, "Overview & Architecture 🚀");
    tab0.paragraph(vec![
        run("BiteFoundry ", Some(json!({ "bold": true }))),
        plain("gdocs v0.1 provides a fast terminal reader, "),
        run(
            "이모지 🚀 및 한글 UTF-16 안전 편집 엔진",
            Some(json!({ "italic": true })),
        ),
        plain(", local HTTP API on "),
        run("127.0.0.1:8794", Some(json!({ "bold": true }))),
        plain(", and 10 MCP tools. See "),
        link_run("Google Docs API", "https://developers.google.com/docs/api"),
        plain(" and "),
        link_run(
            "BiteFoundry/google",
            "https://github.com/BiteFoundry/google",
        ),
        plain("."),
    ]);

    tab0.heading(2, "Core Components");
    tab0.table(&[
        &["Crate", "Role", "Status"],
        &[
            "google-core",
            "OAuth PKCE / ADC / SQLite WAL / MCP",
            "Ready",
        ],
        &[
            "gdocs-core",
            "Multi-tab parser, UTF-16 edit, HTTP :8794",
            "Ready",
        ],
        &["gdocs-cli", "Thin binary + --demo TUI", "Ready"],
    ]);

    tab0.heading(3, "Safety Invariants");
    tab0.bullet(
        "list-bullets",
        0,
        vec![plain("UTF-16 code unit indexing (Hangul=1, Emoji=2)")],
    );
    tab0.bullet(
        "list-bullets",
        1,
        vec![plain("Protected trailing newline at body_end - 1")],
    );
    tab0.bullet(
        "list-bullets",
        0,
        vec![plain(
            "Compact 모드 기본 8,000자 제한 & writeControl optimistic lock",
        )],
    );

    tab0.heading(2, "Launch Checklist");
    tab0.checkbox("list-checks", true, "Implement google-core foundation");
    tab0.checkbox("list-checks", true, "Add UTF-16 dry-run unified diff");
    tab0.checkbox("list-checks", false, "Ship Wave G2-2 rtt editorial TUI");

    let mut tab1 = BodyBuilder::new();
    tab1.heading(1, "회의록 & 결정사항");
    tab1.paragraph(vec![plain(
        "2026-11-28 아키텍처 리뷰 회의록입니다. 한글 1~2자 검색(예: '회의', '설계')은 SQLite LIKE 폴백으로 즉시 매칭됩니다.",
    )]);
    tab1.heading(2, "결정된 사항");
    tab1.bullet(
        "list-bullets",
        0,
        vec![plain("로컬 HTTP 기본 포트는 127.0.0.1:8794 고정")],
    );
    tab1.bullet(
        "list-bullets",
        0,
        vec![plain("비-루프백 바인딩은 --token 없이 즉시 거부")],
    );

    json!({
        "documentId": DEMO_DOC_SPEC_ID,
        "title": "BiteFoundry Google Docs v0.1 설계서 🚀",
        "revisionId": "rev-demo-spec-42",
        "tabs": [
            {
                "tabProperties": { "tabId": "t.0", "title": "Overview & Architecture" },
                "documentTab": { "body": tab0.finish(), "lists": demo_lists() }
            },
            {
                "tabProperties": { "tabId": "t.1", "title": "회의록 & 결정사항" },
                "documentTab": { "body": tab1.finish(), "lists": demo_lists() }
            }
        ]
    })
}

pub(crate) fn build_demo_roadmap_doc() -> Value {
    let mut b = BodyBuilder::new();
    b.heading(1, "2026 Q4 Product Roadmap");
    b.paragraph(vec![
        plain("Quarterly milestones across "),
        run("gdocs", Some(json!({ "bold": true }))),
        plain(", gsheets, and gdrive. Tracking board: "),
        link_run(
            "Workspace Tracker",
            "https://github.com/BiteFoundry/google/issues",
        ),
        plain("."),
    ]);
    b.heading(2, "Milestones");
    b.table(&[
        &["Target", "Deliverable", "Owner"],
        &["Nov 2026", "gdocs v0.1 CLI/MCP/TUI", "Jiwon Park"],
        &["Dec 2026", "gsheets v0.1 Launch", "Minseo Lee"],
    ]);
    b.heading(2, "Success Criteria");
    b.checkbox(
        "list-checks",
        true,
        "Zero clippy warnings under -D warnings",
    );
    b.checkbox("list-checks", false, "Publish @bitefoundry/gdocs to npm");

    json!({
        "documentId": DEMO_DOC_ROADMAP_ID,
        "title": "2026 Q4 Product Roadmap",
        "revisionId": "rev-demo-roadmap-12",
        "body": b.finish(),
        "lists": demo_lists()
    })
}

pub(crate) fn build_demo_runbook_doc() -> Value {
    let mut b = BodyBuilder::new();
    b.heading(1, "On-Call Incident Runbook — API Latency");
    b.paragraph(vec![
        plain("Follow these steps when Google API p99 exceeds 1500ms or "),
        run("HTTP 429 Quota Burst", Some(json!({ "bold": true }))),
        plain(" alerts fire."),
    ]);
    b.heading(2, "Immediate Triage");
    b.checkbox("list-checks", true, "Inspect Retry-After headers in logs");
    b.checkbox(
        "list-checks",
        false,
        "Switch agents to --read-only degraded mode",
    );
    b.heading(3, "Escalation Links");
    b.paragraph(vec![
        plain("Status dashboard: "),
        link_run(
            "Google Workspace Status",
            "https://www.google.com/appsstatus/dashboard/",
        ),
    ]);

    json!({
        "documentId": DEMO_DOC_RUNBOOK_ID,
        "title": "On-Call Incident Runbook — API Latency",
        "revisionId": "rev-demo-runbook-7",
        "body": b.finish(),
        "lists": demo_lists()
    })
}

pub(crate) fn build_demo_meeting_doc() -> Value {
    let mut b = BodyBuilder::new();
    b.heading(1, "주간 엔지니어링 회의록 (Weekly Sync)");
    b.paragraph(vec![plain(
        "참석자: 박지원, 김알렉스, 이민서, 최데본. 이번 주 목표는 gdocs v0.1 계약 테스트 30+개 통과입니다.",
    )]);
    b.heading(2, "주간 액션 아이템");
    b.checkbox("list-checks", true, "멀티탭 파서 및 GFM 테이블 변환 구현");
    b.checkbox("list-checks", false, "에디토리얼 TUI 스냅샷 리뷰");
    b.paragraph(vec![
        plain("참고 링크: "),
        link_run(
            "Release Checklist",
            "https://github.com/BiteFoundry/google/releases",
        ),
    ]);

    json!({
        "documentId": DEMO_DOC_MEETING_ID,
        "title": "주간 엔지니어링 회의록 (Weekly Sync)",
        "revisionId": "rev-demo-meeting-19",
        "body": b.finish(),
        "lists": demo_lists()
    })
}
