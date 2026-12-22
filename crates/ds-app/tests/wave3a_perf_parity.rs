//! Integration tests for Wave 3A performance caches, lazy Markdown sync, and HTML/note-list parity.

use ds_app::markdown_edit::{compute_markdown_cursor_pos, compute_markdown_stats};
use ds_app::rich_html_write::is_safe_link_url;
use ds_app::rich_model::{BlockAlign, InlineRun, InlineStyle, RichBlock, RichDocument};
use ds_app::state::{AppState, EditorMode, SidebarNav};
use ds_app::state_nav::load_note_list_for_sqlite;
use ds_types::id::ObjectId;
use ds_types::models::{
    Note, NoteSortBy, Notebook, OwnerInfo, PermissionLevel, Shortcut, SmartNotebook,
    SortDirection,
};
use std::collections::BTreeMap;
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
    assert_eq!(&*state.note_summaries_shared(), &*state.note_summaries);
    assert!(Arc::ptr_eq(&state.note_summaries_shared(), &state.note_summaries));

    let created = state.create_new_note(false);
    assert_eq!(&*state.note_summaries_shared(), &*state.note_summaries);
    assert!(Arc::ptr_eq(&state.note_summaries_shared(), &state.note_summaries));
    assert!(
        state
            .note_summaries_shared()
            .iter()
            .any(|s| s.object_id == created)
    );

    state.sort_by = NoteSortBy::Title;
    state.sort_dir = SortDirection::Asc;
    state.refresh_note_list();
    assert_eq!(&*state.note_summaries_shared(), &*state.note_summaries);
    assert!(Arc::ptr_eq(&state.note_summaries_shared(), &state.note_summaries));

    state.search_query.keyword = "Note".to_owned();
    state.refresh_note_list();
    assert_eq!(&*state.note_summaries_shared(), &*state.note_summaries);
    assert!(Arc::ptr_eq(&state.note_summaries_shared(), &state.note_summaries));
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

#[allow(clippy::too_many_arguments)]
fn seed_sqlite_note(
    state: &AppState,
    id: &str,
    nb_id: &str,
    title: &str,
    body: &str,
    ctime: i64,
    mtime: i64,
    tags: &[&str],
    recycle: bool,
    archive: bool,
    individual_shared: bool,
) {
    let note = Note {
        object_id: ObjectId::from(id),
        remote_object_id: None,
        parent_id: ObjectId::from(nb_id),
        title: title.to_owned(),
        brief: body.to_owned(),
        content: format!("<div>{body}</div>"),
        thumb: None,
        thumb_path: None,
        thumb_url: None,
        source_url: None,
        latitude: None,
        longitude: None,
        location: None,
        owner: OwnerInfo {
            uid: 1,
            display_name: "scott".to_owned(),
        },
        commit_msg: None,
        acl: None,
        perm: PermissionLevel::Rw,
        ver: "1".to_owned(),
        mtime,
        ctime,
        recycle,
        encrypt: false,
        token: None,
        individual_joined: false,
        individual_shared,
        archive,
        empty: false,
        tags: tags.iter().map(|s| (*s).to_owned()).collect(),
        attachments: BTreeMap::new(),
    };
    state.note_store.save_note(&note, false).unwrap();
}

#[test]
fn save_active_note_updates_in_place_without_full_refresh_and_preserves_sort_order() {
    let tmp = tempfile::tempdir().unwrap();
    let mut state = AppState::open_local(tmp.path()).unwrap();
    let nb_id = state.default_notebook_id();

    for (idx, (id, title, ctime, mtime)) in [
        ("n1", "Charlie", 1000, 1000),
        ("n2", "Alpha", 2000, 2000),
        ("n3", "Echo", 3000, 3000),
        ("n4", "Bravo", 4000, 4000),
        ("n5", "Delta", 5000, 5000),
        ("n6", "Foxtrot", 6000, 6000),
    ]
    .into_iter()
    .enumerate()
    {
        seed_sqlite_note(
            &state,
            id,
            nb_id.as_str(),
            title,
            &format!("initial body {idx}"),
            ctime,
            mtime,
            &[],
            false,
            false,
            false,
        );
    }

    for (sort_by, sort_dir, target_id, new_title) in [
        (NoteSortBy::Mtime, SortDirection::Desc, "n1", "Charlie Edited"),
        (NoteSortBy::Mtime, SortDirection::Asc, "n6", "Foxtrot Edited"),
        (NoteSortBy::Title, SortDirection::Asc, "n3", "Aardvark"),
        (NoteSortBy::Title, SortDirection::Desc, "n2", "Zulu"),
        (NoteSortBy::Ctime, SortDirection::Desc, "n4", "Bravo Edited"),
    ] {
        state.sort_by = sort_by;
        state.sort_dir = sort_dir;
        state.refresh_all();
        state.open_note(&ObjectId::from(target_id));
        let rev_before = state.note_list_revision;
        state.set_editor_title(new_title.to_owned());
        state.set_editor_markdown_lazy("updated summary text".to_owned());
        state.save_active_note().unwrap();
        assert_eq!(state.note_list_revision, rev_before.wrapping_add(1));

        let in_place = state.note_summaries.clone();
        let edited_row = in_place
            .iter()
            .find(|n| n.object_id.as_str() == target_id)
            .expect("saved note must remain in list");
        assert_eq!(edited_row.title, new_title);
        assert!(edited_row.brief.contains("updated summary text"));

        state.refresh_note_list();
        assert_eq!(in_place.len(), state.note_summaries.len());
        let mut actual_ids: Vec<_> = in_place.iter().map(|n| &n.object_id).collect();
        let mut expected_ids: Vec<_> = state.note_summaries.iter().map(|n| &n.object_id).collect();
        actual_ids.sort();
        expected_ids.sort();
        assert_eq!(actual_ids, expected_ids, "id set mismatch for ({sort_by:?}, {sort_dir:?})");

        // Compare primary sort-key sequence (SQLite breaks equal-timestamp ties by internal rowid).
        let keys = |items: &[ds_types::models::NoteSummary]| -> Vec<(i64, String)> {
            items
                .iter()
                .map(|n| match sort_by {
                    NoteSortBy::Mtime => (n.mtime, String::new()),
                    NoteSortBy::Ctime => (n.ctime, String::new()),
                    NoteSortBy::Title => (0, n.title.to_lowercase()),
                })
                .collect()
        };
        assert_eq!(
            keys(&in_place),
            keys(&state.note_summaries),
            "sort-key order mismatch for ({sort_by:?}, {sort_dir:?})"
        );
    }

    // With an active search filter, save_active_note falls back to refresh and drops non-matches.
    state.search_query.keyword = "Aardvark".to_owned();
    state.refresh_note_list();
    assert_eq!(state.note_summaries.len(), 1);
    let matching_id = state.note_summaries[0].object_id.clone();
    state.open_note(&matching_id);
    state.set_editor_title("Renamed Away".to_owned());
    state.save_active_note().unwrap();
    assert!(
        state.note_summaries.iter().all(|n| n.object_id != matching_id),
        "renamed note should leave filtered list via fallback refresh"
    );
}

#[test]
fn async_sqlite_note_list_loader_matches_sync_refresh_across_all_navs() {
    let tmp = tempfile::tempdir().unwrap();
    let mut state = AppState::open_local(tmp.path()).unwrap();
    let nb_own = state.default_notebook_id();

    let mk_nb = |id: &str, title: &str, owner: &str, stack: Option<&str>, archive: bool| Notebook {
        object_id: ObjectId::from(id),
        remote_object_id: None,
        title: title.to_owned(),
        owner: OwnerInfo {
            uid: if owner == "scott" { 1 } else { 2 },
            display_name: owner.to_owned(),
        },
        acl: None,
        ver: "1".into(),
        mtime: 100,
        ctime: 100,
        preset: false,
        stack: stack.map(str::to_owned),
        archive,
        perm: PermissionLevel::Rw,
        items: 0,
    };
    state
        .note_store
        .save_notebook(&mk_nb("nb_stack", "Stacked", "scott", Some("WorkStack"), false), false)
        .unwrap();
    state
        .note_store
        .save_notebook(&mk_nb("nb_joined", "Joined", "alice", None, false), false)
        .unwrap();
    state
        .note_store
        .save_notebook(&mk_nb("nb_arch", "Archived", "scott", None, true), false)
        .unwrap();
    state
        .note_store
        .save_smart_notebook(
            &SmartNotebook {
                object_id: ObjectId::from("smart_proj"),
                remote_object_id: None,
                title: "ProjSmart".into(),
                owner: OwnerInfo {
                    uid: 1,
                    display_name: "scott".into(),
                },
                acl: None,
                mtime: 100,
                ctime: 100,
                link_id: None,
                query: r#"{"keyword":"needle"}"#.into(),
                category: "smart".into(),
                perm: PermissionLevel::Rw,
            },
            false,
        )
        .unwrap();

    seed_sqlite_note(&state, "s1", nb_own.as_str(), "Needle One", "needle body", 100, 500, &["proj", "proj/sub"], false, false, false);
    seed_sqlite_note(&state, "s2", "nb_stack", "Stack Note", "stack body", 200, 400, &["proj"], false, false, true);
    seed_sqlite_note(&state, "s3", "nb_joined", "Joined Note", "needle shared", 300, 300, &["other"], false, false, false);
    seed_sqlite_note(&state, "s4", "nb_arch", "Archive Note", "arch body", 400, 200, &["proj"], false, false, false);
    seed_sqlite_note(&state, "s5", nb_own.as_str(), "Trash Note", "needle trash", 500, 100, &["proj"], true, false, false);
    state
        .note_store
        .save_shortcut(
            &Shortcut {
                ref_object_id: "s1".into(),
                owner: 1,
                owner_name: "scott".into(),
                category: "note".into(),
                title: "Needle One".into(),
            },
            false,
        )
        .unwrap();
    state.refresh_all();

    let navs = [
        SidebarNav::AllNotes,
        SidebarNav::RecycleBin,
        SidebarNav::Notebook(nb_own),
        SidebarNav::ArchiveNotebook(ObjectId::from("nb_arch")),
        SidebarNav::Favorites,
        SidebarNav::Stack("WorkStack".into()),
        SidebarNav::JoinedOwner("alice".into()),
        SidebarNav::Tag("proj".into()),
        SidebarNav::SharedNotes,
        SidebarNav::SmartNotebook(ObjectId::from("smart_proj")),
    ];

    for kw in ["", "needle"] {
        state.search_query.keyword = kw.to_owned();
        for nav in &navs {
            state.nav = nav.clone();
            state.refresh_note_list();
            let expected = state.note_summaries.clone();
            let req = state.build_async_note_list_request().expect("sqlite request");
            let loaded = load_note_list_for_sqlite(&req);
            assert_eq!(loaded, *expected, "mismatch for nav={nav:?} kw={kw:?}");
        }
    }
}
