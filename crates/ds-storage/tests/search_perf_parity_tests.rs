//! Differential parity tests comparing `NoteSearchIndex` + `search_notes_shared`
//! against direct SQLite FTS5 (`search_notes_direct_sql`) across 40+ queries,
//! incremental mutations, and multi-connection WAL external writes.

#![forbid(unsafe_code)]

use ds_storage::SqliteNoteStore;
use ds_types::{
    Attachment, DateField, Note, NoteStore, Notebook, ObjectId, OwnerInfo, PermissionLevel,
    SearchQuery, UserSetting,
};
use std::collections::BTreeMap;
use std::sync::Arc;
use tempfile::TempDir;

fn make_nb(id: &str, title: &str, owner: &str, uid: i64, stack: Option<&str>, archive: bool) -> Notebook {
    Notebook {
        object_id: ObjectId::from(id),
        remote_object_id: None,
        title: title.to_owned(),
        owner: OwnerInfo {
            uid,
            display_name: owner.to_owned(),
        },
        acl: None,
        ver: "1".to_owned(),
        mtime: 1000,
        ctime: 500,
        preset: false,
        stack: stack.map(ToOwned::to_owned),
        archive,
        perm: PermissionLevel::Rw,
        items: 0,
    }
}

#[allow(clippy::too_many_arguments)]
fn make_note(
    id: &str,
    nb_id: &str,
    owner: &str,
    uid: i64,
    title: &str,
    brief: &str,
    content: &str,
    tags: &[&str],
    mtime: i64,
    ctime: i64,
    recycle: bool,
    encrypt: bool,
    archive: bool,
    attachments: BTreeMap<String, Attachment>,
) -> Note {
    Note {
        object_id: ObjectId::from(id),
        remote_object_id: None,
        parent_id: ObjectId::from(nb_id),
        title: title.to_owned(),
        brief: brief.to_owned(),
        content: content.to_owned(),
        thumb: None,
        thumb_path: None,
        thumb_url: None,
        source_url: None,
        latitude: None,
        longitude: None,
        location: None,
        owner: OwnerInfo {
            uid,
            display_name: owner.to_owned(),
        },
        commit_msg: None,
        acl: None,
        perm: PermissionLevel::Rw,
        ver: "1".to_owned(),
        mtime,
        ctime,
        recycle,
        encrypt,
        token: None,
        individual_joined: false,
        individual_shared: false,
        archive,
        empty: false,
        tags: tags.iter().map(|s| (*s).to_owned()).collect(),
        attachments,
    }
}

fn sample_attachment(file_id: &str, parent_id: &str, name: &str) -> BTreeMap<String, Attachment> {
    let mut map = BTreeMap::new();
    map.insert(
        file_id.to_owned(),
        Attachment {
            file_id: ObjectId::from(file_id),
            remote_file_id: None,
            parent_id: ObjectId::from(parent_id),
            md5: "d41d8cd98f00b204e9800998ecf8427e".to_owned(),
            path: String::new(),
            filename: name.to_owned(),
            size: 128,
            width: 0,
            height: 0,
            mime_type: "text/plain".to_owned(),
            ctime: 100,
            ref_id: None,
            pdf_ref: None,
            url: None,
            progress: 100,
            encrypt: false,
            extra: None,
        },
    );
    map
}

fn assert_query_parity(store: &SqliteNoteStore, q: &SearchQuery, label: &str) {
    let via_index = store.search_notes(q).expect("indexed search");
    let via_sql = store.search_notes_direct_sql(q, None).expect("direct sql search");
    let via_shared = store.search_notes_shared(q).expect("shared search");
    assert_eq!(via_index, via_sql, "search_notes != direct_sql for {label}");
    let shared_cloned: Vec<_> = via_shared.into_iter().map(|a| (*a).clone()).collect();
    assert_eq!(via_index, shared_cloned, "search_notes != search_notes_shared for {label}");
}

fn seed_rich_corpus(store: &SqliteNoteStore) {
    store
        .save_notebook(&make_nb("nb_work", "Work", "scott", 7, Some("Projects"), false), false)
        .unwrap();
    store
        .save_notebook(&make_nb("nb_life", "Life", "scott", 7, Some("Life"), false), false)
        .unwrap();
    store
        .save_notebook(&make_nb("nb_arch", "Archive", "scott", 7, Some("Old"), true), false)
        .unwrap();
    store
        .save_notebook(&make_nb("nb_shared", "Team", "alice", 42, None, false), false)
        .unwrap();

    let notes = vec![
        make_note(
            "n_cjk_1",
            "nb_work",
            "scott",
            7,
            "架构设计方案",
            "微服务 网关 高并发 测 试",
            "<p>微服务</p><p>网关与缓存架构设计方案</p>",
            &["tech/rust/async", "work/q1"],
            2000,
            1000,
            false,
            false,
            false,
            sample_attachment("file_q1", "n_cjk_1", "audit.txt"),
        ),
        make_note(
            "n_cjk_2",
            "nb_work",
            "scott",
            7,
            "深度学习笔记",
            "深度学习 推理加速 模型量化",
            "<p>深度学习</p><p>推理加速</p>",
            &["tech/rust/sync", "work/q2"],
            2000,
            1200,
            false,
            false,
            false,
            BTreeMap::new(),
        ),
        make_note(
            "n_mixed",
            "nb_life",
            "scott",
            7,
            "Rust性能优化指南 2026",
            "Performance tuning hello_world foo_bar_baz",
            "<p>Performance optimization for Rust async pipelines foo_bar_baz.</p>",
            &["tech/rust", "perf"],
            3000,
            1500,
            false,
            false,
            false,
            BTreeMap::new(),
        ),
        make_note(
            "n_unicode",
            "nb_shared",
            "alice",
            42,
            "Café Résumé & Über İ Kelvin",
            "punct --- +++ ___ café résumé",
            "<p>café résumé Über İstanbul Kelvin --- +++</p>",
            &["i18n", "perf"],
            2500,
            1100,
            false,
            false,
            false,
            BTreeMap::new(),
        ),
        make_note(
            "n_arch_nb",
            "nb_arch",
            "scott",
            7,
            "Archived Project Retrospective",
            "Legacy architecture notes",
            "<p>Old 架构设计 and performance notes</p>",
            &["tech", "archive_tag"],
            1800,
            900,
            false,
            false,
            true,
            BTreeMap::new(),
        ),
        make_note(
            "n_arch_flag",
            "nb_work",
            "scott",
            7,
            "Individual Archived Note",
            "Marked archived in active notebook",
            "<p>archived flag check</p>",
            &["work/q1"],
            1700,
            850,
            false,
            false,
            true,
            BTreeMap::new(),
        ),
        make_note(
            "n_trash",
            "nb_work",
            "scott",
            7,
            "Trashed Draft 架构",
            "deleted draft",
            "<p>trashed 微服务 网关 body</p>",
            &["tech/rust"],
            1600,
            800,
            true,
            false,
            false,
            BTreeMap::new(),
        ),
        make_note(
            "n_enc",
            "nb_work",
            "scott",
            7,
            "Encrypted Secret 架构",
            "",
            "U2FsdGVkX19secretciphertextpayload",
            &["secret"],
            3500,
            1900,
            false,
            true,
            false,
            sample_attachment("file_enc", "n_enc", "enc.txt"),
        ),
        make_note(
            "n_orphan_nb",
            "nb_missing",
            "scott",
            7,
            "Orphan Notebook Note",
            "Missing notebook row still searchable",
            "<p>orphan notebook payload 测</p>",
            &["misc"],
            1500,
            700,
            false,
            false,
            false,
            BTreeMap::new(),
        ),
    ];

    for note in &notes {
        store.save_note(note, false).unwrap();
    }
    store
        .index_attachment_text(
            &ObjectId::from("file_q1"),
            &ObjectId::from("n_cjk_1"),
            "d41d8cd98f00b204e9800998ecf8427e",
            "attachment_only_token_xyz 季度财务审计报告",
        )
        .unwrap();
    // Encrypted note attachments must not match attachment text searches
    store
        .index_attachment_text(
            &ObjectId::from("file_enc"),
            &ObjectId::from("n_enc"),
            "d41d8cd98f00b204e9800998ecf8427e",
            "attachment_only_token_xyz",
        )
        .unwrap();
}

#[test]
fn differential_parity_forty_plus_queries() {
    let store = SqliteNoteStore::open_in_memory().unwrap();
    seed_rich_corpus(&store);
    store.warm_search_index().unwrap();

    let cases: Vec<(&str, SearchQuery)> = vec![
        ("empty_default", SearchQuery::default()),
        ("cjk_single_char", SearchQuery { keyword: "测".into(), ..Default::default() }),
        ("cjk_multi_char", SearchQuery { keyword: "架构设计方案".into(), ..Default::default() }),
        ("cjk_common", SearchQuery { keyword: "架构".into(), ..Default::default() }),
        ("cjk_prefix_split", SearchQuery { keyword: "微 网关".into(), ..Default::default() }),
        ("quoted_cjk_phrase", SearchQuery { keyword: "\"快速 引擎\"".into(), ..Default::default() }),
        ("quoted_pure_cjk_across_p", SearchQuery { keyword: "\"深度学习\"".into(), ..Default::default() }),
        ("quoted_pure_cjk_span_p", SearchQuery { keyword: "\"学习 推理\"".into(), ..Default::default() }),
        ("quoted_phrase_hit", SearchQuery { keyword: "\"微服务 网关\"".into(), ..Default::default() }),
        ("mixed_cjk_ascii", SearchQuery { keyword: "Rust 性能".into(), ..Default::default() }),
        ("prefix_star", SearchQuery { keyword: "perfor*".into(), ..Default::default() }),
        ("prefix_rust", SearchQuery { keyword: "rust*".into(), ..Default::default() }),
        ("underscore_token", SearchQuery { keyword: "hello_world".into(), ..Default::default() }),
        ("underscore_multi", SearchQuery { keyword: "foo_bar_baz".into(), ..Default::default() }),
        ("underscore_only", SearchQuery { keyword: "___".into(), ..Default::default() }),
        ("punct_dashes", SearchQuery { keyword: "---".into(), ..Default::default() }),
        ("punct_pluses", SearchQuery { keyword: "+++".into(), ..Default::default() }),
        ("unicode_cafe", SearchQuery { keyword: "café".into(), ..Default::default() }),
        ("unicode_ascii_cafe", SearchQuery { keyword: "cafe".into(), ..Default::default() }),
        ("unicode_uber", SearchQuery { keyword: "Über".into(), ..Default::default() }),
        ("unicode_istanbul_i", SearchQuery { keyword: "İ".into(), ..Default::default() }),
        ("unicode_kelvin", SearchQuery { keyword: "Kelvin".into(), ..Default::default() }),
        ("title_ascii_ci", SearchQuery { title: Some("RUST".into()), ..Default::default() }),
        ("title_cjk", SearchQuery { title: Some("设计".into()), ..Default::default() }),
        ("title_non_ascii_upper_mismatch_like", SearchQuery { title: Some("CAFÉ".into()), ..Default::default() }),
        ("tag_exact_no_sub", SearchQuery { tags: vec!["tech/rust".into()], include_subtags: false, ..Default::default() }),
        ("tag_subtags", SearchQuery { tags: vec!["tech".into()], include_subtags: true, ..Default::default() }),
        ("tags_or", SearchQuery { tags: vec!["work/q1".into(), "perf".into()], intersect_tags: false, ..Default::default() }),
        ("tags_and", SearchQuery { tags: vec!["tech".into(), "perf".into()], intersect_tags: true, include_subtags: true, ..Default::default() }),
        ("tags_and_no_sub", SearchQuery { tags: vec!["tech".into(), "perf".into()], intersect_tags: true, include_subtags: false, ..Default::default() }),
        ("notebook_id", SearchQuery { notebook_id: Some(ObjectId::from("nb_work")), ..Default::default() }),
        ("notebook_orphan_id", SearchQuery { notebook_id: Some(ObjectId::from("nb_missing")), ..Default::default() }),
        ("notebook_ids_multi", SearchQuery { notebook_ids: vec![ObjectId::from("nb_life"), ObjectId::from("nb_shared")], ..Default::default() }),
        ("stack_projects", SearchQuery { stack: Some("Projects".into()), ..Default::default() }),
        ("owner_name", SearchQuery { owner: Some("alice".into()), ..Default::default() }),
        ("owner_uid", SearchQuery { owner: Some("42".into()), ..Default::default() }),
        ("archive_included", SearchQuery { keyword: "架构".into(), include_archive: true, ..Default::default() }),
        ("archive_only", SearchQuery { archive_filter: Some(true), ..Default::default() }),
        ("archive_false_overrides_include", SearchQuery { include_archive: true, archive_filter: Some(false), ..Default::default() }),
        ("recycle_true", SearchQuery { keyword: "架构".into(), recycle: Some(true), ..Default::default() }),
        ("encrypt_only", SearchQuery { encrypt: Some(true), ..Default::default() }),
        ("encrypt_false", SearchQuery { keyword: "架构".into(), encrypt: Some(false), ..Default::default() }),
        ("date_field_ctime", SearchQuery { date_field: Some(DateField::Ctime), date_from: Some(1100), date_to: Some(1600), ..Default::default() }),
        ("mtime_ctime_combined", SearchQuery { mtime_from: Some(1800), mtime_to: Some(3000), ctime_from: Some(900), ctime_to: Some(1300), include_archive: true, ..Default::default() }),
        ("attachment_ascii", SearchQuery { keyword: "attachment_only_token_xyz".into(), ..Default::default() }),
        ("attachment_cjk", SearchQuery { keyword: "季度财务审计报告".into(), ..Default::default() }),
        ("combined_filters", SearchQuery {
            keyword: "性能".into(),
            title: Some("2026".into()),
            tags: vec!["tech".into()],
            include_subtags: true,
            stack: Some("Life".into()),
            mtime_from: Some(2500),
            ..Default::default()
        }),
    ];

    assert!(cases.len() >= 45);
    for (label, q) in &cases {
        assert_query_parity(&store, q, label);
    }

    // Toggle search_attachment = false and re-verify attachment & keyword queries
    let mut s = UserSetting {
        search_attachment: false,
        ..UserSetting::default()
    };
    store.save_settings(&s).unwrap();
    for (label, q) in &cases {
        assert_query_parity(&store, q, &format!("{label}_att_off"));
    }

    // Toggle search_attachment = true back and verify
    s.search_attachment = true;
    store.save_settings(&s).unwrap();
    for (label, q) in cases.iter().filter(|(l, _)| l.starts_with("attachment_")) {
        assert_query_parity(&store, q, &format!("{label}_att_on_again"));
    }
}

#[test]
fn incremental_mutations_preserve_search_parity() {
    let dir = TempDir::new().unwrap();
    let store = SqliteNoteStore::open(dir.path().join("mut.db")).unwrap();
    seed_rich_corpus(&store);
    store.warm_search_index().unwrap();

    let probe_queries = [
        SearchQuery::default(),
        SearchQuery { keyword: "架构".into(), include_archive: true, ..Default::default() },
        SearchQuery { keyword: "修订版本".into(), ..Default::default() },
        SearchQuery { keyword: "attachment_only_token_xyz".into(), ..Default::default() },
        SearchQuery { tags: vec!["tech".into()], include_subtags: true, include_archive: true, ..Default::default() },
        SearchQuery { stack: Some("RenamedStack".into()), ..Default::default() },
        SearchQuery { recycle: Some(true), ..Default::default() },
    ];
    let check_all = |phase: &str| {
        for (idx, q) in probe_queries.iter().enumerate() {
            assert_query_parity(&store, q, &format!("{phase}_q{idx}"));
        }
    };
    check_all("initial");

    // 1. save_note update
    let mut updated = store.get_note(&ObjectId::from("n_mixed")).unwrap();
    updated.title = "Updated Title 修订版本".into();
    updated.content = "<p>全新内容 包含 修订版本 架构</p>".into();
    updated.tags = vec!["work/q3".into()];
    updated.mtime = 4000;
    store.save_note(&updated, false).unwrap();
    check_all("after_save_note");

    // 2. save_note_revision
    updated.ver = "2".into();
    updated.brief = "rev brief".into();
    updated.content = "<p>修订版本正文 二次更新</p>".into();
    updated.mtime = 4100;
    store.save_note_revision(&updated, Some("1")).unwrap();
    check_all("after_revision");

    // 3. soft delete & restore
    store.delete_note(&ObjectId::from("n_cjk_2"), false, false).unwrap();
    check_all("after_soft_delete");
    store.restore_note(&ObjectId::from("n_cjk_2"), false).unwrap();
    check_all("after_restore");

    // 4. save_notebook (stack rename + unarchive)
    let mut nb = store.list_notebooks().unwrap().into_iter().find(|n| n.object_id.as_str() == "nb_arch").unwrap();
    nb.stack = Some("RenamedStack".into());
    nb.archive = false;
    store.save_notebook(&nb, false).unwrap();
    check_all("after_save_notebook");

    // 5. permanent delete removes both note + its files_fts entries
    store.delete_note(&ObjectId::from("n_cjk_1"), true, false).unwrap();
    check_all("after_perm_delete");

    // 6. remap_local_id
    store.remap_local_id(&ObjectId::from("n_mixed"), &ObjectId::from("n_mixed_remote")).unwrap();
    store.remap_local_id(&ObjectId::from("nb_work"), &ObjectId::from("nb_work_remote")).unwrap();
    check_all("after_remap");

    // 7. apply_pull_snapshot_batch
    let mut pulled_nb = make_nb("nb_pulled", "Pulled", "bob", 99, Some("RenamedStack"), false);
    pulled_nb.ver = "5".into();
    let pulled_note = make_note(
        "n_pulled_1",
        "nb_pulled",
        "bob",
        99,
        "Pulled 架构",
        "snapshot batch note",
        "<p>修订版本 pulled content</p>",
        &["tech/pull"],
        4500,
        4400,
        false,
        false,
        false,
        BTreeMap::new(),
    );
    store
        .apply_pull_snapshot_batch(
            &[pulled_nb],
            &[pulled_note],
            &[],
            &[],
            &[],
            &[],
            &[],
        )
        .unwrap();
    check_all("after_pull_snapshot");

    // 8. clear_account_data
    store.clear_account_data().unwrap();
    check_all("after_clear_account_data");
}

#[test]
fn external_wal_writer_invalidates_search_index_via_data_version() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("wal_sync.db");
    let reader = SqliteNoteStore::open(&db_path).unwrap();
    seed_rich_corpus(&reader);
    reader.warm_search_index().unwrap();

    let marker_q = SearchQuery {
        keyword: "wal_external_marker_991".into(),
        ..Default::default()
    };
    assert!(reader.search_notes(&marker_q).unwrap().is_empty());

    let writer = SqliteNoteStore::open(&db_path).unwrap();
    writer
        .save_note(
            &make_note(
                "n_ext_wal",
                "nb_work",
                "scott",
                7,
                "External WAL Note",
                "written from another process connection",
                "<p>payload wal_external_marker_991 架构</p>",
                &["tech/rust"],
                9999,
                9900,
                false,
                false,
                false,
                BTreeMap::new(),
            ),
            false,
        )
        .unwrap();

    assert_query_parity(&reader, &marker_q, "wal_external_marker");
    let hits = reader.search_notes(&marker_q).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].object_id.as_str(), "n_ext_wal");

    let shared_hits: Vec<Arc<_>> = reader.search_notes_shared(&marker_q).unwrap();
    assert_eq!(shared_hits.len(), 1);
    assert_eq!(shared_hits[0].object_id.as_str(), "n_ext_wal");
}
