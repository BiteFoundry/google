//! Pre-raw-mode theme/brightness probing and initial [`TuiState`] bootstrap.

use std::path::Path;

use bitefoundry_theme::{
    discover_app_themes, probe_terminal_brightness, TerminalBrightness, DEFAULT_OSC11_TIMEOUT,
};
use bitefoundry_tui_chrome::IconSet;
use gdocs_core::{DocDetail, DocSummary, GdocsService, ParseOptions, GOOGLE_DOC_MIME};
use google_core::GoogleConfig;

use super::TuiLaunchConfig;
use crate::palette::{EditorialPalette, THEME_EDITORIAL_AUTO};
use crate::state::TuiState;

/// Resolves theme/brightness before entering raw mode and constructs the initial [`TuiState`].
pub(super) async fn bootstrap_tui_state(
    config: TuiLaunchConfig,
    service: Option<&GdocsService>,
    config_dir: Option<&Path>,
) -> TuiState {
    let saved_cfg = config_dir
        .and_then(|d| GoogleConfig::load(d).ok())
        .unwrap_or_default();
    let effective_theme = resolve_effective_theme(config.theme.as_deref(), &saved_cfg);

    // Pre-raw-mode OSC 11 background brightness probe (returns immediately in non-TTY / NO_COLOR).
    let probed_brightness = if effective_theme.eq_ignore_ascii_case(THEME_EDITORIAL_AUTO)
        || effective_theme.eq_ignore_ascii_case("auto")
    {
        probe_terminal_brightness(DEFAULT_OSC11_TIMEOUT)
    } else {
        None
    };

    let mut state = if config.demo {
        bootstrap_demo_state(&effective_theme, probed_brightness, config.initial_doc)
    } else if let Some(svc) = service {
        bootstrap_live_state(
            svc,
            config_dir,
            &saved_cfg,
            config.initial_doc,
            &effective_theme,
            probed_brightness,
        )
        .await
    } else {
        TuiState::new_onboarding(&effective_theme, probed_brightness)
    };

    state.icons = IconSet::resolve(config.no_nerd_fonts);
    state.read_only = config.read_only
        || state.demo_mode
        || state.onboarding
        || service.is_none_or(|s| s.is_readonly() || s.is_public() || s.is_demo());
    state
}

fn resolve_effective_theme(cli_theme: Option<&str>, saved_cfg: &GoogleConfig) -> String {
    let requested = cli_theme
        .unwrap_or(saved_cfg.theme.as_str())
        .trim()
        .to_string();
    if requested.is_empty() {
        THEME_EDITORIAL_AUTO.to_string()
    } else {
        requested
    }
}

fn bootstrap_demo_state(
    effective_theme: &str,
    probed_brightness: Option<TerminalBrightness>,
    initial_doc: Option<DocDetail>,
) -> TuiState {
    let mut demo_state = TuiState::new_demo(effective_theme, probed_brightness);
    if let Some(initial) = initial_doc {
        if let Some(pos) = demo_state
            .docs
            .iter()
            .position(|d| d.doc_id == initial.doc_id)
        {
            demo_state.active_doc_idx = pos;
        }
        demo_state.active_tab_idx = initial
            .tabs
            .iter()
            .position(|t| t.tab_id == initial.tab_id)
            .unwrap_or(0);
        demo_state.active_doc = Some(initial);
        demo_state.doc_gen += 1;
    }
    demo_state
}

async fn bootstrap_live_state(
    svc: &GdocsService,
    config_dir: Option<&Path>,
    saved_cfg: &GoogleConfig,
    initial_doc: Option<DocDetail>,
    effective_theme: &str,
    probed_brightness: Option<TerminalBrightness>,
) -> TuiState {
    let catalog = config_dir
        .map(discover_app_themes)
        .unwrap_or_else(EditorialPalette::builtin_catalog);
    let account_label = svc
        .status()
        .map(|s| s.account)
        .unwrap_or_else(|_| saved_cfg.active_account.clone());
    let (mut docs, initial_toast) = match svc.list_docs(None, false, None, 50).await {
        Ok(docs) => (docs, None),
        Err(err) => (Vec::new(), Some(format!("Sync failed: {err}"))),
    };
    let (active_doc, active_doc_idx, active_tab_idx, comments, doc_toast) =
        load_initial_live_doc(svc, &mut docs, initial_doc).await;

    let mut live = TuiState::new_live(
        account_label,
        docs,
        active_doc,
        comments,
        effective_theme,
        catalog,
        probed_brightness,
    );
    live.active_doc_idx = active_doc_idx;
    live.active_tab_idx = active_tab_idx;
    live.toast = initial_toast.or(doc_toast);
    live
}

async fn load_initial_live_doc(
    svc: &GdocsService,
    docs: &mut Vec<DocSummary>,
    initial_doc: Option<DocDetail>,
) -> (
    Option<DocDetail>,
    usize,
    usize,
    Vec<gdocs_core::DocComment>,
    Option<String>,
) {
    if let Some(initial) = initial_doc {
        let idx = if let Some(pos) = docs.iter().position(|d| d.doc_id == initial.doc_id) {
            pos
        } else {
            docs.insert(
                0,
                DocSummary {
                    doc_id: initial.doc_id.clone(),
                    title: initial.title.clone(),
                    mime_type: GOOGLE_DOC_MIME.to_string(),
                    modified_time: None,
                    parent_id: None,
                    web_view_link: initial.web_view_link.clone(),
                    owners: Vec::new(),
                    starred: false,
                },
            );
            0
        };
        let tab_idx = initial
            .tabs
            .iter()
            .position(|t| t.tab_id == initial.tab_id)
            .unwrap_or(0);
        let cmts = svc
            .list_comments(&initial.doc_id, false)
            .await
            .unwrap_or_default();
        (Some(initial), idx, tab_idx, cmts, None)
    } else if let Some(first) = docs.first() {
        let opts = ParseOptions {
            full: true,
            ..ParseOptions::default()
        };
        match svc.get_doc(&first.doc_id, &opts).await {
            Ok(detail) => {
                let tab_idx = detail
                    .tabs
                    .iter()
                    .position(|t| t.tab_id == detail.tab_id)
                    .unwrap_or(0);
                let cmts = svc
                    .list_comments(&first.doc_id, false)
                    .await
                    .unwrap_or_default();
                (Some(detail), 0, tab_idx, cmts, None)
            }
            Err(err) => (None, 0, 0, Vec::new(), Some(format!("Load failed: {err}"))),
        }
    } else {
        (None, 0, 0, Vec::new(), None)
    }
}
