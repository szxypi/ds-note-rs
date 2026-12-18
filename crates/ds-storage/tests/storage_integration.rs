//! Integration tests for migrations, WAL SQLite store, CJK FTS5 search,
//! orphan-free permanent delete, and atomic blob store.

#![forbid(unsafe_code)]

use ds_storage::blob_store::FsBlobStore;
use ds_storage::fts5;
use ds_storage::migrations::{CURRENT_SCHEMA_VERSION, current_schema_version, run_migrations};
use ds_storage::sqlite_store::SqliteNoteStore;
use ds_types::{
    Attachment, BlobStore, DateField, Note, NoteSortBy, NoteStore, Notebook, ObjectId, OwnerInfo,
    PermissionLevel, SearchQuery, Shortcut, SmartNotebook, SortDirection, Subtask, Todo,
    TodoPriority, UserSetting,
};
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;

fn sample_note(id: &str, nb_id: &str, title: &str, content: &str, tags: &[&str]) -> Note {
    Note {
        object_id: ObjectId::from(id),
        remote_object_id: None,
        parent_id: ObjectId::from(nb_id),
        title: title.to_owned(),
        brief: "brief".to_owned(),
        content: content.to_owned(),
        thumb: None,
        thumb_path: None,
        thumb_url: None,
        source_url: None,
        latitude: None,
        longitude: None,
        location: None,
        owner: OwnerInfo {
            uid: 42,
            display_name: "alice".to_owned(),
        },
        commit_msg: None,
        acl: None,
        perm: PermissionLevel::Rw,
        ver: "1".to_owned(),
        mtime: 1_700_000_000,
        ctime: 1_700_000_000,
        recycle: false,
        encrypt: false,
        token: None,
        individual_joined: false,
        individual_shared: false,
        archive: false,
        empty: false,
        tags: tags.iter().map(|s| (*s).to_owned()).collect(),
        attachments: BTreeMap::new(),
    }
}

#[test]
fn migrations_are_idempotent_and_enable_wal_and_fk() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("notes.db");
    let store = SqliteNoteStore::open(&db_path).unwrap();
    assert_eq!(
        store.get_meta("schema_version").unwrap().as_deref(),
        Some(CURRENT_SCHEMA_VERSION.to_string().as_str())
    );

    let mut conn = Connection::open(&db_path).unwrap();
    assert_eq!(current_schema_version(&conn).unwrap(), CURRENT_SCHEMA_VERSION);
    assert_eq!(run_migrations(&mut conn).unwrap(), CURRENT_SCHEMA_VERSION);

    let mode: String = conn.pragma_query_value(None, "journal_mode", |r| r.get(0)).unwrap();
    assert_eq!(mode.to_lowercase(), "wal");
    let fk: i64 = conn.pragma_query_value(None, "foreign_keys", |r| r.get(0)).unwrap();
    assert_eq!(fk, 1);

    for table in [
        "meta",
        "notebook",
        "note",
        "file",
        "shortcut",
        "tag",
        "mapper_tag_note",
        "todo",
        "smart_notebook",
        "sync",
        "tls_pins",
        "settings",
        "note_local_version",
        "notes_fts",
        "files_fts",
    ] {
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name=?1)",
                [table],
                |r| r.get(0),
            )
            .unwrap();
        assert!(exists, "missing table {table}");
    }
}

#[test]
fn cjk_and_mixed_fts5_search_and_attachment_indexing() {
    let store = SqliteNoteStore::open_in_memory().unwrap();
    let n1 = sample_note(
        "note_1",
        "nb_1",
        "群晖笔记使用指南",
        "<div class=\"htmlonlyclass\">支持Rust2026与中文全文检索テスト메모</div>",
        &["work/synology"],
    );
    let mut n2 = sample_note(
        "note_2",
        "nb_1",
        "Encrypted Secret",
        "TopSecretPlaintextShouldNotIndex",
        &["private"],
    );
    n2.encrypt = true;
    store.save_note(&n1, false).unwrap();
    store.save_note(&n2, false).unwrap();

    // Single CJK char, bigram, 4-char phrase, kana, hangul, mixed alpha+digit
    for kw in ["笔", "笔记", "群晖笔记", "テスト", "메모", "Rust", "2026", "Rust2026"] {
        let res = store
            .search_notes(&SearchQuery {
                keyword: kw.to_owned(),
                ..SearchQuery::default()
            })
            .unwrap();
        assert_eq!(res.len(), 1, "expected 1 hit for '{kw}', got {}", res.len());
        assert_eq!(res[0].object_id.as_str(), "note_1");
    }

    // HTML tag/class attributes must not pollute FTS5 index
    let html_tag_hits = store
        .search_notes(&SearchQuery {
            keyword: "htmlonlyclass".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();
    assert!(html_tag_hits.is_empty());

    // Encrypted note body is excluded from FTS5 index
    let enc_hits = store
        .search_notes(&SearchQuery {
            keyword: "TopSecretPlaintextShouldNotIndex".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();
    assert!(enc_hits.is_empty());

    // Attachment text search via files_fts
    store
        .index_attachment_text(
            &ObjectId::from("file_1"),
            &ObjectId::from("note_1"),
            "deadbeef",
            "发票报销单 PDF 文本内容",
        )
        .unwrap();
    let att_hits = store
        .search_notes(&SearchQuery {
            keyword: "报销单".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();
    assert_eq!(att_hits.len(), 1);
    assert_eq!(att_hits[0].object_id.as_str(), "note_1");

    // Punctuation-only query never errors
    let punct_hits = store
        .search_notes(&SearchQuery {
            keyword: "\"() OR NOT ***".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();
    assert!(punct_hits.is_empty());
    assert!(!fts5::extract_snippet("群晖笔记本离线客户端", "笔记", 10).is_empty());
}

#[test]
fn orphan_tag_pruning_recycle_restore_and_orphan_free_permanent_delete() {
    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("db.sqlite"))
        .unwrap()
        .with_blob_store(Arc::clone(&blobs));

    let att = Attachment {
        file_id: ObjectId::from("file_a1"),
        remote_file_id: None,
        parent_id: ObjectId::from("note_a"),
        md5: "abc".to_owned(),
        path: blobs.put_attachment(&ObjectId::from("file_a1"), b"att-bytes").unwrap(),
        filename: "doc.pdf".to_owned(),
        size: 9,
        width: 0,
        height: 0,
        mime_type: "application/pdf".to_owned(),
        ctime: 100,
        ref_id: None,
        pdf_ref: None,
        url: None,
        progress: 100,
        encrypt: false,
        extra: None,
    };

    let mut note_a = sample_note("note_a", "nb_1", "Note A", "<p>Body A</p>", &["shared", "only_a"]);
    note_a.attachments.insert("file_a1".to_owned(), att);
    note_a.thumb_path = Some(blobs.put_thumb(&note_a.object_id, b"PNG").unwrap());
    let note_b = sample_note("note_b", "nb_1", "Note B", "<p>Body B</p>", &["shared"]);

    store.save_note(&note_a, false).unwrap();
    store.save_note(&note_b, false).unwrap();
    assert_eq!(store.list_tags().unwrap().len(), 2);

    // Soft delete keeps blobs and restores cleanly
    store.delete_note(&note_a.object_id, false, false).unwrap();
    assert!(blobs.get_note_content(&note_a.object_id).is_ok());
    assert_eq!(store.list_notes(None, true, NoteSortBy::Mtime, SortDirection::Desc).unwrap().len(), 1);
    store.restore_note(&note_a.object_id, false).unwrap();
    assert_eq!(store.list_notes(None, false, NoteSortBy::Mtime, SortDirection::Desc).unwrap().len(), 2);

    // Permanent delete removes SQLite rows, orphan tag 'only_a', content, thumb, and attachment blobs
    store.delete_note(&note_a.object_id, true, false).unwrap();
    assert!(store.get_note(&note_a.object_id).is_err());
    assert!(blobs.get_note_content(&note_a.object_id).is_err());
    assert!(blobs.get_thumb(&note_a.object_id).is_err());
    assert!(blobs.get_attachment(&ObjectId::from("file_a1")).is_err());

    let remaining_tags: Vec<String> = store.list_tags().unwrap().into_iter().map(|t| t.title).collect();
    assert_eq!(remaining_tags, vec!["shared".to_owned()]);
}

#[test]
fn smart_notebook_tags_todos_shortcuts_settings_and_sql_injection_safety() {
    let store = SqliteNoteStore::open_in_memory().unwrap();
    store
        .save_notebook(
            &Notebook {
                object_id: ObjectId::from("nb_1"),
                remote_object_id: None,
                title: "Work".to_owned(),
                owner: OwnerInfo { uid: 1, display_name: "u".to_owned() },
                acl: None,
                ver: "1".to_owned(),
                mtime: 10,
                ctime: 10,
                preset: true,
                stack: Some("Main".to_owned()),
                archive: false,
                perm: PermissionLevel::Rw,
                items: 0,
            },
            false,
        )
        .unwrap();

    let mut n1 = sample_note("n1", "nb_1", "Alpha %_ ' OR 1=1 --", "<p>hello</p>", &["dev/rust", "urgent"]);
    n1.mtime = 500;
    let mut n2 = sample_note("n2", "nb_1", "Beta", "<p>world</p>", &["dev/ui"]);
    n2.mtime = 200;
    store.save_note(&n1, false).unwrap();
    store.save_note(&n2, false).unwrap();

    // Nested tag prefix query
    let subtag_hits = store
        .list_notes_by_tag("dev", true, NoteSortBy::Title, SortDirection::Asc)
        .unwrap();
    assert_eq!(subtag_hits.len(), 2);

    // SQL injection string in title filter is safely parameterized
    let inj_hits = store
        .search_notes(&SearchQuery {
            title: Some("%_ ' OR 1=1".to_owned()),
            date_field: Some(DateField::Mtime),
            date_from: Some(400),
            ..SearchQuery::default()
        })
        .unwrap();
    assert_eq!(inj_hits.len(), 1);
    assert_eq!(inj_hits[0].object_id.as_str(), "n1");

    // Legacy smart notebook JSON evaluation
    store
        .save_smart_notebook(
            &SmartNotebook {
                object_id: ObjectId::from("smart_1"),
                remote_object_id: None,
                title: "Legacy Smart".to_owned(),
                owner: OwnerInfo::default(),
                acl: None,
                mtime: 100,
                ctime: 100,
                link_id: None,
                query: r#"{"tag":["dev/rust@42","urgent@42"],"tag_operator":"and","mtime_start":400}"#.to_owned(),
                category: "smart".to_owned(),
                perm: PermissionLevel::Rw,
            },
            false,
        )
        .unwrap();
    let smart_hits = store.evaluate_smart_notebook(&ObjectId::from("smart_1")).unwrap();
    assert_eq!(smart_hits.len(), 1);
    assert_eq!(smart_hits[0].object_id.as_str(), "n1");

    // Todo + subtasks + shortcut + settings round-trip
    let todo = Todo {
        object_id: ObjectId::from("todo_1"),
        remote_object_id: None,
        title: "Ship storage".to_owned(),
        done: false,
        due_date: Some(2_000_000_000),
        priority: TodoPriority::High,
        reminder_offset: Some(900),
        note_id: Some(ObjectId::from("n1")),
        new_add: true,
        star: true,
        parent_id: None,
        comment: "Priority".to_owned(),
        subtasks: vec![Subtask {
            id: "s1".to_owned(),
            title: "Run clippy".to_owned(),
            done: true,
        }],
    };
    store.save_todo(&todo, true).unwrap();
    assert_eq!(store.list_todos().unwrap(), vec![todo]);

    store
        .save_shortcut(
            &Shortcut {
                ref_object_id: "n1".to_owned(),
                owner: 1,
                owner_name: "u".to_owned(),
                category: "note".to_owned(),
                title: "Pinned".to_owned(),
            },
            false,
        )
        .unwrap();
    assert_eq!(store.list_shortcuts().unwrap().len(), 1);

    let settings = UserSetting {
        dark_mode: true,
        locale: "zh_CN".to_owned(),
        ..UserSetting::default()
    };
    store.save_settings(&settings).unwrap();
    assert_eq!(store.load_settings().unwrap(), settings);
}

#[test]
fn blob_store_rejects_traversal_and_extracts_clean_temp_previews() {
    let tmp = tempfile::tempdir().unwrap();
    let preview_root = tempfile::tempdir().unwrap();
    let blobs = FsBlobStore::with_preview_root(tmp.path(), preview_root.path()).unwrap();

    assert!(blobs.put_note_content(&ObjectId::from("../evil"), b"x").is_err());
    assert!(blobs.put_attachment(&ObjectId::from("a/b"), b"x").is_err());

    let fid = ObjectId::from("file_preview_1");
    blobs.put_attachment(&fid, b"pdf-content").unwrap();
    let extracted = blobs.extract_temp_preview(&fid, "../../report:2026?.pdf").unwrap();
    assert!(extracted.starts_with(preview_root.path()));
    assert_eq!(fs::read(&extracted).unwrap(), b"pdf-content");

    assert_eq!(blobs.cleanup_temp_previews().unwrap(), 1);
    assert!(!extracted.exists());
}

#[test]
fn migration_v5_realigns_fts_rowids_and_prunes_orphan_tags_without_full_scan() {
    let mut conn = Connection::open_in_memory().unwrap();
    run_migrations(&mut conn).unwrap();
    conn.execute_batch(
        "INSERT INTO notebook (object_id, title) VALUES ('nb1', 'NB');
         INSERT INTO note (id, object_id, title, brief, content, parent_id) VALUES (42, 'n1', 'Hello', '', '<p>Hello</p>', 'nb1');
         INSERT INTO note (id, object_id, title, brief, content, parent_id) VALUES (43, 'n2', 'Keep', '', '<p>Keep</p>', 'nb1');
         INSERT INTO notes_fts (ref_object_id, title, content) VALUES ('n1', 'Hello', 'Hello');
         INSERT INTO tag (tag_id, category, title) VALUES ('t_orphan', 'tag', 'orphan'), ('t_used', 'tag', 'used');
         INSERT INTO mapper_tag_note (tag_id, note_object_id) VALUES ('t_orphan', 'n1'), ('t_used', 'n2');
         UPDATE meta SET value = '4' WHERE key = 'schema_version';",
    )
    .unwrap();

    assert_eq!(run_migrations(&mut conn).unwrap(), CURRENT_SCHEMA_VERSION);
    let fts_rowid: i64 = conn
        .query_row(
            "SELECT rowid FROM notes_fts WHERE ref_object_id = 'n1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(fts_rowid, 42);

    conn.execute("DELETE FROM mapper_tag_note WHERE note_object_id = 'n1'", []).unwrap();
    let orphan_exists: bool = conn
        .query_row("SELECT EXISTS(SELECT 1 FROM tag WHERE tag_id = 't_orphan')", [], |r| r.get(0))
        .unwrap();
    let used_exists: bool = conn
        .query_row("SELECT EXISTS(SELECT 1 FROM tag WHERE tag_id = 't_used')", [], |r| r.get(0))
        .unwrap();
    assert!(!orphan_exists);
    assert!(used_exists);

    for obsolete in ["idx_note_remote_id", "idx_notebook_remote_id", "idx_mapper_tag"] {
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name=?1)",
                [obsolete],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!exists, "redundant index {obsolete} should be dropped in V5");
    }
}

#[test]
fn local_note_version_snapshots_record_coalesce_cap_remap_and_delete() {
    let store = SqliteNoteStore::open_in_memory().unwrap();
    store
        .save_notebook(
            &Notebook {
                object_id: ObjectId::from("nb1"),
                remote_object_id: None,
                title: "NB".to_owned(),
                owner: OwnerInfo {
                    uid: 1,
                    display_name: "scott".to_owned(),
                },
                acl: None,
                ver: "1".to_owned(),
                mtime: 100,
                ctime: 100,
                preset: true,
                stack: None,
                archive: false,
                perm: PermissionLevel::Rw,
                items: 0,
            },
            false,
        )
        .unwrap();

    let mut note = sample_note("loc_n1", "nb1", "Initial Title", "<p>v0</p>", &[]);
    note.mtime = 1000;
    note.commit_msg = Some(r#"{"device":"PC Client","listable":true}"#.to_owned());
    store.save_note(&note, false).unwrap();
    assert!(store.list_local_note_versions(&note.object_id, 30).unwrap().is_empty());

    // First revision snapshots v0 with original device attribution.
    note.content = "<p>v1</p>".to_owned();
    note.mtime = 1100;
    store.save_note_revision(&note, Some("1")).unwrap();
    let snaps = store.list_local_note_versions(&note.object_id, 30).unwrap();
    assert_eq!(snaps.len(), 1);
    assert_eq!(snaps[0].title, "Initial Title");
    assert_eq!(snaps[0].content, "<p>v0</p>");
    assert_eq!(snaps[0].device, "PC Client");

    // Rapid second edit (<60s after v1's 1100 baseline) coalesces when existing v1 is within 60s of v0,
    // wait: v1.mtime (1100) - v0.mtime (1000) == 100 >= 60, so v1 is captured; v2 (1120) shares 1100? Let's test 1120 vs 1140:
    note.content = "<p>v2</p>".to_owned();
    note.mtime = 1120;
    store.save_note_revision(&note, Some("1")).unwrap();
    assert_eq!(store.list_local_note_versions(&note.object_id, 30).unwrap().len(), 2);

    // Next save while existing DB row is only 20s newer than latest snapshot (1120 - 1100 = 20 < 60) coalesces.
    note.content = "<p>v3</p>".to_owned();
    note.mtime = 1140;
    store.save_note_revision(&note, Some("1")).unwrap();
    assert_eq!(store.list_local_note_versions(&note.object_id, 30).unwrap().len(), 2);

    // Changing title always records a snapshot regardless of interval.
    note.title = "Renamed Title".to_owned();
    note.mtime = 1145;
    store.save_note_revision(&note, Some("1")).unwrap();
    let snaps = store.list_local_note_versions(&note.object_id, 30).unwrap();
    assert_eq!(snaps.len(), 3);
    assert_eq!(snaps[0].content, "<p>v3</p>");

    // Push past 30 snapshots to verify cap at 30 newest snapshots.
    for i in 0..35 {
        note.content = format!("<p>bulk-{i}</p>");
        note.mtime = 2000 + i * 120;
        store.save_note_revision(&note, Some("1")).unwrap();
    }
    let capped = store.list_local_note_versions(&note.object_id, 50).unwrap();
    assert_eq!(capped.len(), 30);
    assert!(store.get_local_note_version(capped[0].id).unwrap().is_some());

    // Local-to-remote ID remap carries local snapshots along.
    let remote_id = ObjectId::from("1036_REMOTE_1");
    store.remap_local_id(&note.object_id, &remote_id).unwrap();
    assert!(store.list_local_note_versions(&note.object_id, 30).unwrap().is_empty());
    assert_eq!(store.list_local_note_versions(&remote_id, 30).unwrap().len(), 30);

    // Permanent delete removes local snapshots cleanly.
    store.delete_note(&remote_id, true, false).unwrap();
    assert!(store.list_local_note_versions(&remote_id, 30).unwrap().is_empty());
}
