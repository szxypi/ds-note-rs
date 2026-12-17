//! Integration tests for Wave 3A performance caches, lazy Markdown sync, and HTML/note-list parity.

use ds_app::markdown_edit::{compute_markdown_cursor_pos, compute_markdown_stats};
use ds_app::rich_html_write::is_safe_link_url;
use ds_app::rich_model::{BlockAlign, InlineRun, InlineStyle, RichBlock, RichDocument};
use ds_app::state::{AppState, EditorMode};
use ds_types::models::{NoteSortBy, SortDirection};
use std::sync::Arc;

#[test]
fn editor_chrome_cache_invalidates_independently_on_doc_and_md_revisions() {
    let mut state = AppState::with_demo_store();
    let note_id = state.create_new_note(false);
    state.open_note(&note_id);

    let (rich_stats_1, rich_outline_1) = state.cached_rich_chrome();
    let (rich_stats_2, rich_outline_2) = state.cached_rich_chrome();
    assert_eq!(rich_stats_1, rich_stats_2);
    assert!(Arc::ptr_eq(&rich_outline_1, &rich_outline_2));
    assert_eq!(
        state.editor_chrome_cache.cached_rich_revision(),
        Some(state.editor_doc_revision)
    );

    let (md_stats_1, md_outline_1) = state.cached_markdown_chrome(0);
    let (md_stats_2, md_outline_2) = state.cached_markdown_chrome(0);
    assert_eq!(md_stats_1, md_stats_2);
    assert!(Arc::ptr_eq(&md_outline_1, &md_outline_2));
    assert_eq!(
        state.editor_chrome_cache.cached_markdown_revision(),
        Some(state.editor_markdown_revision)
    );

    let prev_doc_rev = state.editor_doc_revision;
    let prev_md_rev = state.editor_markdown_revision;
    state.set_editor_mode(EditorMode::MarkdownEdit);
    state.set_editor_markdown_lazy("# Title One\n\nBody line two".to_owned());

    assert!(state.editor_markdown_ahead);
    assert_eq!(state.editor_doc_revision, prev_doc_rev);
    assert!(state.editor_markdown_revision > prev_md_rev);

    // Rich cache remains valid for unchanged editor_doc_revision.
    let (_, rich_outline_3) = state.cached_rich_chrome();
    assert!(Arc::ptr_eq(&rich_outline_1, &rich_outline_3));

    // Markdown cache updates for new editor_markdown_revision and fast cursor position.
    let (md_stats_3, md_outline_3) = state.cached_markdown_chrome(state.editor_markdown.len());
    assert!(!Arc::ptr_eq(&md_outline_1, &md_outline_3));
    assert_eq!(md_outline_3.len(), 1);
    assert_eq!(md_outline_3[0].title, "Title One");
    assert_eq!((md_stats_3.cursor_line, md_stats_3.cursor_col), (3, 14));
}

#[test]
fn editor_markdown_ahead_flushes_on_save_and_mode_switch() {
    let mut state = AppState::with_demo_store();
    let note_id = state.create_new_note(false);
    state.set_editor_mode(EditorMode::MarkdownEdit);

    state.set_editor_markdown_lazy("# Saved Heading\n\nLazy paragraph body".to_owned());
    assert!(state.editor_markdown_ahead);
    assert!(!state.editor_doc.plain_text().contains("Saved Heading"));

    state.save_active_note().expect("save active note");
    assert!(!state.editor_markdown_ahead);
    assert!(state.editor_doc.plain_text().contains("Saved Heading"));
    let persisted = state.note_store.get_note(&note_id).expect("stored note");
    assert!(persisted.content.contains("Saved Heading"));

    state.set_editor_markdown_lazy("## Mode Switch Heading\n\nSwitched text".to_owned());
    assert!(state.editor_markdown_ahead);
    state.set_editor_mode(EditorMode::RichText);
    assert!(!state.editor_markdown_ahead);
    assert!(state.editor_doc.plain_text().contains("Mode Switch Heading"));

    // Switching to MarkdownPreview / MarkdownSplit also flushes if markdown is ahead.
    state.set_editor_mode(EditorMode::MarkdownEdit);
    state.set_editor_markdown_lazy("### Preview Flush".to_owned());
    assert!(state.editor_markdown_ahead);
    state.set_editor_mode(EditorMode::MarkdownPreview);
    assert!(!state.editor_markdown_ahead);
    assert!(state.editor_doc.plain_text().contains("Preview Flush"));
}

#[test]
fn note_summaries_shared_matches_note_summaries_across_mutations() {
    let mut state = AppState::with_demo_store();
    assert_eq!(&*state.note_summaries_shared(), &state.note_summaries);

    let created = state.create_new_note(false);
    assert_eq!(&*state.note_summaries_shared(), &state.note_summaries);
    assert!(
        state
            .note_summaries_shared()
            .iter()
            .any(|s| s.object_id == created)
    );

    state.sort_by = NoteSortBy::Title;
    state.sort_dir = SortDirection::Asc;
    state.refresh_note_list();
    assert_eq!(&*state.note_summaries_shared(), &state.note_summaries);

    state.search_query.keyword = "Note".to_owned();
    state.refresh_note_list();
    assert_eq!(&*state.note_summaries_shared(), &state.note_summaries);
}

#[test]
fn rich_html_fast_paths_preserve_headings_entities_links_and_newlines() {
    let mut doc = RichDocument::default();
    for lvl in 1..=6u8 {
        doc.push_block(RichBlock::Heading {
            level: lvl,
            runs: vec![InlineRun::plain(format!("Heading {lvl} & <safe>"))],
            align: BlockAlign::Left,
        });
    }
    doc.push_block(RichBlock::Paragraph {
        runs: vec![
            InlineRun::plain("Plain slice without entities\nnext line"),
            InlineRun {
                text: "safe link".to_owned(),
                style: InlineStyle {
                    link: Some("  HTTPS://example.com/a?x=1&y=\"2\"  ".to_owned()),
                    ..Default::default()
                },
            },
            InlineRun {
                text: "bad link".to_owned(),
                style: InlineStyle {
                    link: Some("javascript:alert(1)".to_owned()),
                    ..Default::default()
                },
            },
        ],
        align: BlockAlign::Left,
        indent: 0,
    });

    let html = doc.to_html();
    assert!(html.contains("<h1>Heading 1 &amp; &lt;safe&gt;</h1>"));
    assert!(html.contains("<h6>Heading 6 &amp; &lt;safe&gt;</h6>"));
    assert!(html.contains("<br />"));
    assert!(html.contains("https://example.com/a?x=1&amp;y=&quot;2&quot;") || html.contains("HTTPS://example.com"));
    assert!(!html.contains("javascript:alert(1)"));

    assert!(is_safe_link_url(" \t HTTPS://example.com/中文"));
    assert!(is_safe_link_url("notestation://remote/self/n1"));
    assert!(is_safe_link_url("mailto:user@example.com"));
    assert!(!is_safe_link_url("java\tscript:alert(1)"));
    assert!(!is_safe_link_url("例子https://example.com"));

    let reparsed = RichDocument::from_html(&html);
    assert_eq!(reparsed.blocks.len(), 7);
    assert_eq!(reparsed.blocks[0].plain_text(), "Heading 1 & <safe>");
    assert_eq!(reparsed.blocks[5].plain_text(), "Heading 6 & <safe>");
}

#[test]
fn markdown_cursor_pos_matches_across_ascii_and_cjk() {
    let md = "line one\n你好世界!\nthird";
    assert_eq!(compute_markdown_cursor_pos(md, 0), (1, 1));
    assert_eq!(compute_markdown_cursor_pos(md, 9), (2, 1));
    let pos_after_nihao = 9 + "你好".len();
    assert_eq!(compute_markdown_cursor_pos(md, pos_after_nihao), (2, 3));
    let stats = compute_markdown_stats(md, md.len());
    assert_eq!((stats.cursor_line, stats.cursor_col, stats.lines), (3, 6, 3));
}
