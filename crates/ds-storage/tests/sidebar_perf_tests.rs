use ds_storage::migrations::{CURRENT_SCHEMA_VERSION, current_schema_version, run_migrations};
use ds_storage::{NoteListScope, SqliteNoteStore};
use ds_types::{
    Attachment, Note, NoteSortBy, NoteStore, Notebook, ObjectId, OwnerInfo, PermissionLevel,
    Shortcut, SmartNotebook, SortDirection, Todo, TodoPriority,
};
use rusqlite::Connection;
use std::collections::BTreeMap;

fn mk_note(id: &str, nb_id: &str, title: &str, recycle: bool, tags: &[&str], atts: usize) -> Note {
    let mut attachments = BTreeMap::new();
    for idx in 0..atts {
        let file_id = format!("{id}_f{idx}");
        attachments.insert(
            file_id.clone(),
            Attachment {
                file_id: ObjectId::from(file_id),
                remote_file_id: None,
                parent_id: ObjectId::from(id),
                md5: format!("md5_{idx}"),
                path: format!("blobs/{id}_{idx}.bin"),
                filename: format!("file_{idx}.bin"),
                size: 16,
                width: 0,
                height: 0,
                mime_type: "application/octet-stream".into(),
                ctime: 100 + i64::try_from(idx).unwrap_or(0),
                ref_id: None,
                pdf_ref: None,
                url: None,
                progress: 100,
                encrypt: false,
                extra: None,
            },
        );
    }
    Note {
        object_id: ObjectId::from(id),
        remote_object_id: None,
        parent_id: ObjectId::from(nb_id),
        title: title.into(),
        brief: "brief".into(),
        content: "<p>body</p>".into(),
        thumb: None,
        thumb_path: None,
        thumb_url: None,
        source_url: None,
        latitude: None,
        longitude: None,
        location: None,
        owner: OwnerInfo::default(),
        commit_msg: None,
        acl: None,
        perm: PermissionLevel::Rw,
        ver: "1".into(),
        mtime: 200,
        ctime: 100,
        recycle,
        encrypt: false,
        token: None,
        individual_joined: false,
        individual_shared: false,
        archive: false,
        empty: false,
        tags: tags.iter().map(|s| (*s).to_owned()).collect(),
        attachments,
    }
}

fn mk_notebook(id: &str, title: &str, stack: Option<&str>) -> Notebook {
    Notebook {
        object_id: ObjectId::from(id),
        remote_object_id: None,
        title: title.into(),
        owner: OwnerInfo::default(),
        acl: None,
        ver: "1".into(),
        mtime: 200,
        ctime: 100,
        preset: false,
        stack: stack.map(str::to_owned),
        archive: false,
        perm: PermissionLevel::Rw,
        items: 0,
    }
}

#[test]
fn migration_v4_creates_indexes_on_fresh_and_v3_dbs() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("fresh.db");
    let _store = SqliteNoteStore::open(&db_path).unwrap();
    let conn = Connection::open(&db_path).unwrap();

    assert_eq!(CURRENT_SCHEMA_VERSION, 11);
    assert_eq!(current_schema_version(&conn).unwrap(), CURRENT_SCHEMA_VERSION);
    let user_ver: u32 = conn.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
    assert_eq!(user_ver, CURRENT_SCHEMA_VERSION);

    for idx in [
        "idx_note_recycle_parent",
        "idx_note_recycle_object",
        "idx_mapper_tag_note_cover",
        "idx_notebook_stack_title",
        "idx_tag_title",
        "idx_note_recycle_mtime",
        "idx_note_parent_recycle_mtime",
        "idx_note_recycle_ctime",
        "idx_note_recycle_title",
        "idx_note_parent_recycle_ctime",
        "idx_note_parent_recycle_title",
        "idx_note_recycle_archive_mtime",
        "idx_shortcut_category_ref",
        "idx_sync_source",
    ] {
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name=?1)",
                [idx],
                |r| r.get(0),
            )
            .unwrap();
        assert!(exists, "missing index {idx} on fresh db");
    }

    let mut legacy = Connection::open_in_memory().unwrap();
    run_migrations(&mut legacy).unwrap();
    legacy
        .execute_batch(
            "DROP INDEX idx_note_recycle_parent;
             DROP INDEX idx_note_recycle_object;
             DROP INDEX idx_mapper_tag_note_cover;
             DROP INDEX idx_notebook_stack_title;
             UPDATE meta SET value = '3' WHERE key = 'schema_version';
             PRAGMA user_version = 3;",
        )
        .unwrap();
    assert_eq!(current_schema_version(&legacy).unwrap(), 3);
    assert_eq!(run_migrations(&mut legacy).unwrap(), CURRENT_SCHEMA_VERSION);
    let upgraded_ver: u32 =
        legacy.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
    assert_eq!(upgraded_ver, CURRENT_SCHEMA_VERSION);
    for idx in [
        "idx_note_recycle_parent",
        "idx_note_recycle_object",
        "idx_mapper_tag_note_cover",
        "idx_notebook_stack_title",
        "idx_note_recycle_ctime",
        "idx_note_recycle_title",
        "idx_note_parent_recycle_ctime",
        "idx_note_recycle_archive_mtime",
        "idx_shortcut_category_ref",
    ] {
        let exists: bool = legacy
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name=?1)",
                [idx],
                |r| r.get(0),
            )
            .unwrap();
        assert!(exists, "missing index {idx} after v3->v4 upgrade");
    }
}

#[test]
fn has_any_notes_tracks_empty_and_populated_state() {
    let store = SqliteNoteStore::open_in_memory().unwrap();
    assert!(!store.has_any_notes().unwrap());

    store.save_notebook(&mk_notebook("nb1", "Inbox", None), false).unwrap();
    assert!(!store.has_any_notes().unwrap());

    store
        .save_note(&mk_note("n1", "nb1", "Trashed", true, &[], 0), false)
        .unwrap();
    assert!(store.has_any_notes().unwrap());
}

#[test]
fn load_sidebar_snapshot_and_counts_match_domain_state() {
    let store = SqliteNoteStore::open_in_memory().unwrap();
    store.save_notebook(&mk_notebook("nb_b", "beta", None), false).unwrap();
    store
        .save_notebook(&mk_notebook("nb_a", "Alpha", Some("work")), false)
        .unwrap();
    store.save_notebook(&mk_notebook("nb_empty", "Empty", None), false).unwrap();

    store
        .save_note(&mk_note("n1", "nb_b", "Active B1", false, &["z_tag", "a_tag"], 2), false)
        .unwrap();
    store
        .save_note(&mk_note("n2", "nb_b", "Active B2", false, &["a_tag"], 0), false)
        .unwrap();
    store
        .save_note(&mk_note("n3", "nb_a", "Trashed A1", true, &["trash_only"], 1), false)
        .unwrap();

    store
        .save_smart_notebook(
            &SmartNotebook {
                object_id: ObjectId::from("sm1"),
                remote_object_id: None,
                title: "Recent".into(),
                owner: OwnerInfo::default(),
                acl: None,
                mtime: 10,
                ctime: 10,
                link_id: None,
                query: "{}".into(),
                category: "custom".into(),
                perm: PermissionLevel::Rw,
            },
            false,
        )
        .unwrap();
    store
        .save_shortcut(
            &Shortcut {
                ref_object_id: "nb_b".into(),
                owner: 1,
                owner_name: "me".into(),
                category: "notebook".into(),
                title: "beta".into(),
            },
            false,
        )
        .unwrap();
    store
        .save_todo(
            &Todo {
                object_id: ObjectId::from("t1"),
                remote_object_id: None,
                title: "Task".into(),
                done: false,
                due_date: Some(100),
                priority: TodoPriority::High,
                reminder_offset: None,
                note_id: Some(ObjectId::from("n1")),
                new_add: false,
                star: true,
                parent_id: None,
                comment: String::new(),
                subtasks: Vec::new(),
            },
            false,
        )
        .unwrap();

    let snap = store.load_sidebar_snapshot().unwrap();
    assert_eq!(snap.active_note_count, 2);
    assert_eq!(snap.trash_note_count, 1);
    assert_eq!(store.count_notes_by_recycle().unwrap(), (2, 1));

    let nb_counts: Vec<(&str, usize)> = snap
        .notebooks
        .iter()
        .map(|n| (n.object_id.as_str(), n.items))
        .collect();
    assert_eq!(nb_counts, vec![("nb_b", 2), ("nb_empty", 0), ("nb_a", 0)]);

    let tag_counts: Vec<(&str, usize)> = snap
        .tags
        .iter()
        .map(|t| (t.title.as_str(), t.item_count))
        .collect();
    assert_eq!(tag_counts, vec![("a_tag", 2), ("trash_only", 0), ("z_tag", 1)]);

    assert_eq!(snap.smart_notebooks.len(), 1);
    assert_eq!(snap.shortcuts.len(), 1);
    assert_eq!(snap.todos.len(), 1);
}

#[test]
fn list_notes_and_list_all_notes_populate_sorted_tags_and_attachment_counts() {
    let store = SqliteNoteStore::open_in_memory().unwrap();
    store.save_notebook(&mk_notebook("nb1", "One", None), false).unwrap();
    store.save_notebook(&mk_notebook("nb2", "Two", None), false).unwrap();

    let mut archived = mk_note("n_arch", "nb2", "Archived", false, &["arch"], 3);
    archived.archive = true;
    store
        .save_note(&mk_note("n1", "nb1", "Alpha", false, &["beta", "alpha"], 2), false)
        .unwrap();
    store
        .save_note(&mk_note("n2", "nb1", "NoTags", false, &[], 0), false)
        .unwrap();
    store
        .save_note(&mk_note("n3", "nb1", "Trashed", true, &["t_trash"], 1), false)
        .unwrap();
    store.save_note(&archived, false).unwrap();

    let nb1_active = store
        .list_notes(
            Some(&ObjectId::from("nb1")),
            false,
            NoteSortBy::Title,
            SortDirection::Asc,
        )
        .unwrap();
    assert_eq!(nb1_active.len(), 2);
    assert_eq!(nb1_active[0].object_id.as_str(), "n1");
    assert_eq!(nb1_active[0].tags, vec!["alpha", "beta"]);
    assert_eq!(nb1_active[0].attachment_count, 2);
    assert_eq!(nb1_active[1].object_id.as_str(), "n2");
    assert!(nb1_active[1].tags.is_empty());
    assert_eq!(nb1_active[1].attachment_count, 0);

    let all_active_no_archive = store
        .list_all_notes(false, false, NoteSortBy::Title, SortDirection::Asc)
        .unwrap();
    assert_eq!(all_active_no_archive.len(), 2);

    let all_active_with_archive = store
        .list_all_notes(true, false, NoteSortBy::Title, SortDirection::Asc)
        .unwrap();
    assert_eq!(all_active_with_archive.len(), 3);
    let arch_summary = all_active_with_archive
        .iter()
        .find(|n| n.object_id.as_str() == "n_arch")
        .unwrap();
    assert_eq!(arch_summary.tags, vec!["arch"]);
    assert_eq!(arch_summary.attachment_count, 3);

    let all_trashed = store
        .list_notes(None, true, NoteSortBy::Title, SortDirection::Asc)
        .unwrap();
    assert_eq!(all_trashed.len(), 1);
    assert_eq!(all_trashed[0].tags, vec!["t_trash"]);
    assert_eq!(all_trashed[0].attachment_count, 1);
}

#[test]
fn sqlite_sync_meta_and_shared_note_ids_match_note_state() {
    let store = SqliteNoteStore::open_in_memory().unwrap();

    let mut n1 = mk_note("n1", "nb1", "Shared", false, &[], 0);
    n1.ver = "v10".into();
    n1.thumb = Some("thumb1.png".into());
    n1.individual_shared = true;

    let mut n2 = mk_note("n2", "nb1", "Joined", false, &[], 0);
    n2.ver = "v20".into();
    n2.individual_joined = true;

    let mut n3 = mk_note("n3", "nb1", "Trashed Shared", true, &[], 0);
    n3.ver = "v30".into();
    n3.thumb = Some("trash_thumb.png".into());
    n3.individual_shared = true;

    let mut n4 = mk_note("n4", "nb1", "Private", false, &[], 0);
    n4.ver = "v40".into();

    for note in [&n1, &n2, &n3, &n4] {
        store.save_note(note, false).unwrap();
    }

    let meta = store.list_note_sync_meta().unwrap();
    assert_eq!(meta.len(), 4);
    assert_eq!(
        meta.get(&ObjectId::from("n1")),
        Some(&(String::from("v10"), Some(String::from("thumb1.png"))))
    );
    assert_eq!(
        meta.get(&ObjectId::from("n2")),
        Some(&(String::from("v20"), None))
    );
    assert_eq!(
        meta.get(&ObjectId::from("n3")),
        Some(&(String::from("v30"), Some(String::from("trash_thumb.png"))))
    );
    assert_eq!(
        meta.get(&ObjectId::from("n4")),
        Some(&(String::from("v40"), None))
    );

    let shared = store.list_shared_note_ids().unwrap();
    assert_eq!(shared.len(), 2);
    assert!(shared.contains(&ObjectId::from("n1")));
    assert!(shared.contains(&ObjectId::from("n2")));
    assert!(!shared.contains(&ObjectId::from("n3")));
    assert!(!shared.contains(&ObjectId::from("n4")));
}

#[test]
fn list_notes_in_scope_matches_legacy_filter_across_all_scopes_sorts_and_attachments() {
    let store = SqliteNoteStore::open_in_memory().unwrap();
    let mk_nb = |id: &str, owner: &str, stack: Option<&str>, archive: bool| Notebook {
        object_id: ObjectId::from(id),
        remote_object_id: None,
        title: id.to_owned(),
        owner: OwnerInfo {
            uid: if owner == "scott" { 1 } else { 2 },
            display_name: owner.to_owned(),
        },
        acl: None,
        ver: "1".into(),
        mtime: 100,
        ctime: 100,
        preset: id == "nb_own",
        stack: stack.map(str::to_owned),
        archive,
        perm: PermissionLevel::Rw,
        items: 0,
    };
    store.save_notebook(&mk_nb("nb_own", "scott", Some("Work"), false), false).unwrap();
    store.save_notebook(&mk_nb("nb_arch", "scott", Some("Old"), true), false).unwrap();
    store.save_notebook(&mk_nb("nb_shared", "alice", Some("Collab"), false), false).unwrap();

    let mut n1 = mk_note("n1", "nb_own", "Beta", false, &["proj", "proj/sub"], 2);
    n1.ctime = 1000;
    n1.mtime = 5000;
    let mut n2 = mk_note("n2", "nb_own", "alpha", false, &["%_tag"], 1);
    n2.ctime = 4000;
    n2.mtime = 2000;
    n2.individual_shared = true;
    let mut n3 = mk_note("n3", "nb_own", "Gamma", false, &["%_tag/child", "proj/sub"], 0);
    n3.ctime = 2000;
    n3.mtime = 4000;
    n3.archive = true;
    let mut n4 = mk_note("n4", "nb_arch", "ArchivedNbNote", false, &["%_tagX"], 3);
    n4.ctime = 3000;
    n4.mtime = 3000;
    let mut n5 = mk_note("n5", "nb_shared", "JoinedNote", false, &["proj"], 1);
    n5.ctime = 5000;
    n5.mtime = 1000;
    let mut n6 = mk_note("n6", "nb_own", "TrashedNote", true, &["proj"], 2);
    n6.ctime = 6000;
    n6.mtime = 6000;
    for note in [&n1, &n2, &n3, &n4, &n5, &n6] {
        store.save_note(note, false).unwrap();
    }
    store
        .save_shortcut(
            &Shortcut {
                ref_object_id: "n2".into(),
                owner: 1,
                owner_name: "scott".into(),
                category: "note".into(),
                title: "alpha".into(),
            },
            false,
        )
        .unwrap();
    store
        .save_shortcut(
            &Shortcut {
                ref_object_id: "n6".into(),
                owner: 1,
                owner_name: "scott".into(),
                category: "note".into(),
                title: "TrashedNote".into(),
            },
            false,
        )
        .unwrap();

    let scopes = [
        NoteListScope::AllActive,
        NoteListScope::AllNonRecycled,
        NoteListScope::RecycleBin,
        NoteListScope::Notebook(ObjectId::from("nb_own")),
        NoteListScope::Favorites,
        NoteListScope::Stack("Work".into()),
        NoteListScope::JoinedOwner("alice".into()),
        NoteListScope::Tag { tag: "%_tag".into(), include_subtags: false },
        NoteListScope::Tag { tag: "%_tag".into(), include_subtags: true },
        NoteListScope::Tag { tag: "proj".into(), include_subtags: true },
        NoteListScope::SharedNotes { owner_name: "scott".into() },
    ];
    let sorts = [
        (NoteSortBy::Mtime, SortDirection::Desc),
        (NoteSortBy::Mtime, SortDirection::Asc),
        (NoteSortBy::Ctime, SortDirection::Desc),
        (NoteSortBy::Ctime, SortDirection::Asc),
        (NoteSortBy::Title, SortDirection::Asc),
        (NoteSortBy::Title, SortDirection::Desc),
    ];

    for (sort_by, dir) in sorts {
        let base_active = store.list_notes(None, false, sort_by, dir).unwrap();
        let base_trash = store.list_notes(None, true, sort_by, dir).unwrap();
        let shared_ids = store.list_shared_note_ids().unwrap();
        for scope in &scopes {
            let actual = store.list_notes_in_scope(scope, sort_by, dir).unwrap();
            let expected: Vec<_> = match scope {
                NoteListScope::AllActive => base_active
                    .iter()
                    .filter(|n| !n.archive && n.parent_id.as_str() != "nb_arch")
                    .cloned()
                    .collect(),
                NoteListScope::AllNonRecycled => base_active.clone(),
                NoteListScope::RecycleBin => base_trash.clone(),
                NoteListScope::Notebook(nb) => base_active
                    .iter()
                    .filter(|n| &n.parent_id == nb)
                    .cloned()
                    .collect(),
                NoteListScope::Favorites => base_active
                    .iter()
                    .filter(|n| n.object_id.as_str() == "n2" || n.object_id.as_str() == "n6")
                    .cloned()
                    .collect(),
                NoteListScope::Stack(st) if st == "Work" => base_active
                    .iter()
                    .filter(|n| n.parent_id.as_str() == "nb_own")
                    .cloned()
                    .collect(),
                NoteListScope::JoinedOwner(owner) if owner == "alice" => base_active
                    .iter()
                    .filter(|n| n.parent_id.as_str() == "nb_shared")
                    .cloned()
                    .collect(),
                NoteListScope::Tag { tag, include_subtags } => {
                    let prefix = format!("{tag}/");
                    base_active
                        .iter()
                        .filter(|n| {
                            n.tags
                                .iter()
                                .any(|t| t == tag || (*include_subtags && t.starts_with(&prefix)))
                        })
                        .cloned()
                        .collect()
                }
                NoteListScope::SharedNotes { .. } => base_active
                    .iter()
                    .filter(|n| {
                        n.parent_id.as_str() == "nb_shared" || shared_ids.contains(&n.object_id)
                    })
                    .cloned()
                    .collect(),
                _ => Vec::new(),
            };
            assert_eq!(actual, expected, "mismatch for scope={scope:?} sort=({sort_by:?},{dir:?})");
        }
    }
}

#[test]
fn list_notes_in_scope_handles_10000_notes_accurately_and_narrow_scopes_stay_fast() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("scale_10k.db");
    let store = SqliteNoteStore::open(&db_path).unwrap();
    drop(store);

    let mut conn = Connection::open(&db_path).unwrap();
    let tx = conn.transaction().unwrap();
    tx.execute(
        "INSERT INTO notebook(object_id, title, owner, owner_name, ver, mtime, ctime, preset, stack, archive, perm)
         VALUES ('nb_main', 'Main', 1, 'scott', '1', 100, 100, 1, 'MainStack', 0, 'rw'),
                ('nb_arch', 'Archived', 1, 'scott', '1', 100, 100, 0, 'Old', 1, 'rw')",
        [],
    )
    .unwrap();
    tx.execute(
        "INSERT INTO tag(tag_id, category, title)
         VALUES ('rare@1', 'tag', 'rare'), ('rare_sub@1', 'tag', 'rare/sub')",
        [],
    )
    .unwrap();
    {
        let mut ins_note = tx
            .prepare(
                "INSERT INTO note(object_id, parent_id, title, brief, content, owner, owner_name, perm, ver, mtime, ctime, recycle, encrypt, archive, empty)
                 VALUES (?1, ?2, ?3, ?4, '', 1, 'scott', 'rw', '1', ?5, ?6, ?7, 0, 0, 1)",
            )
            .unwrap();
        let mut ins_file = tx
            .prepare(
                "INSERT INTO file(file_id, md5, path, filename, size, type, ctime, parent_id)
                 VALUES (?1, 'm', 'p', 'f.bin', 1, 'application/octet-stream', 1, ?2)",
            )
            .unwrap();
        let mut ins_map = tx
            .prepare("INSERT INTO mapper_tag_note(tag_id, note_object_id) VALUES (?1, ?2)")
            .unwrap();
        let mut ins_sc = tx
            .prepare(
                "INSERT INTO shortcut(ref_object_id, owner, owner_name, category, title)
                 VALUES (?1, 1, 'scott', 'note', ?2)",
            )
            .unwrap();

        for i in 0..10_000usize {
            let id = format!("note_{i:05}");
            let (nb_id, recycle) = if i < 9_800 {
                ("nb_main", 0i64)
            } else if i < 9_900 {
                ("nb_main", 1i64)
            } else {
                ("nb_arch", 0i64)
            };
            let title = format!("Note {i:05}");
            let brief = format!("Summary text for note {i}");
            let mtime = 1_700_000_000 + i as i64;
            let ctime = 1_600_000_000 + (10_000 - i) as i64;
            ins_note
                .execute(rusqlite::params![id, nb_id, title, brief, mtime, ctime, recycle])
                .unwrap();

            if i < 9_800 {
                if i % 100 == 0 {
                    ins_file.execute(rusqlite::params![format!("{id}_a1"), id]).unwrap();
                    ins_file.execute(rusqlite::params![format!("{id}_a2"), id]).unwrap();
                } else if i % 50 == 0 {
                    ins_file.execute(rusqlite::params![format!("{id}_a1"), id]).unwrap();
                }
                if i < 8 {
                    ins_map.execute(rusqlite::params!["rare@1", id]).unwrap();
                } else if i < 20 {
                    ins_map.execute(rusqlite::params!["rare_sub@1", id]).unwrap();
                }
                if i < 5 {
                    ins_sc.execute(rusqlite::params![id, title]).unwrap();
                }
            }
        }
    }
    tx.commit().unwrap();
    drop(conn);

    let store = SqliteNoteStore::open(&db_path).unwrap();
    let all_active = store
        .list_notes_in_scope(&NoteListScope::AllActive, NoteSortBy::Mtime, SortDirection::Desc)
        .unwrap();
    assert_eq!(all_active.len(), 9_800);
    assert_eq!(all_active[0].object_id.as_str(), "note_09799");
    assert_eq!(all_active[9_799].object_id.as_str(), "note_00000");

    // Verify attachment counts across the >512 bulk hydration threshold.
    let by_id: std::collections::HashMap<&str, usize> = all_active
        .iter()
        .map(|n| (n.object_id.as_str(), n.attachment_count))
        .collect();
    assert_eq!(by_id.get("note_00000"), Some(&2));
    assert_eq!(by_id.get("note_00050"), Some(&1));
    assert_eq!(by_id.get("note_00001"), Some(&0));

    let list_all = store
        .list_all_notes(false, false, NoteSortBy::Mtime, SortDirection::Desc)
        .unwrap();
    assert_eq!(list_all.len(), 9_900);
    assert_eq!(list_all.last().unwrap().object_id.as_str(), "note_00000");
    assert_eq!(list_all.last().unwrap().attachment_count, 2);

    let list_plain = store
        .list_notes(None, false, NoteSortBy::Ctime, SortDirection::Asc)
        .unwrap();
    assert_eq!(list_plain.len(), 9_900);
    assert_eq!(list_plain[0].object_id.as_str(), "note_09999");

    assert_eq!(
        store
            .list_notes_in_scope(&NoteListScope::RecycleBin, NoteSortBy::Mtime, SortDirection::Desc)
            .unwrap()
            .len(),
        100
    );
    assert_eq!(
        store
            .list_notes_in_scope(&NoteListScope::Favorites, NoteSortBy::Mtime, SortDirection::Desc)
            .unwrap()
            .len(),
        5
    );
    assert_eq!(
        store
            .list_notes_in_scope(
                &NoteListScope::Tag {
                    tag: "rare".into(),
                    include_subtags: false,
                },
                NoteSortBy::Mtime,
                SortDirection::Desc
            )
            .unwrap()
            .len(),
        8
    );
    assert_eq!(
        store
            .list_notes_in_scope(
                &NoteListScope::Tag {
                    tag: "rare".into(),
                    include_subtags: true,
                },
                NoteSortBy::Mtime,
                SortDirection::Desc
            )
            .unwrap()
            .len(),
        20
    );
    assert_eq!(
        store
            .list_notes_in_scope(
                &NoteListScope::Notebook(ObjectId::from("nb_main")),
                NoteSortBy::Title,
                SortDirection::Asc
            )
            .unwrap()
            .len(),
        9_800
    );

    let verify_conn = Connection::open(&db_path).unwrap();
    let fav_plan: Vec<String> = verify_conn
        .prepare(
            "EXPLAIN QUERY PLAN
             SELECT n.object_id FROM shortcut s
             CROSS JOIN note n ON n.object_id = s.ref_object_id
             WHERE s.category = 'note' AND n.recycle = 0
             ORDER BY n.mtime DESC, n.id DESC",
        )
        .unwrap()
        .query_map([], |r| r.get::<_, String>(3))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(
        fav_plan
            .iter()
            .any(|p| p.contains("idx_shortcut_category_ref")),
        "expected Favorites plan to use idx_shortcut_category_ref, got {fav_plan:?}"
    );
    let tag_plan: Vec<String> = verify_conn
        .prepare(
            "EXPLAIN QUERY PLAN
             WITH tagged(oid) AS (
                 SELECT DISTINCT m.note_object_id
                 FROM tag t
                 INNER JOIN mapper_tag_note m ON m.tag_id = t.tag_id
                 WHERE t.title = ?1
             )
             SELECT n.object_id FROM tagged
             CROSS JOIN note n ON n.object_id = tagged.oid
             WHERE n.recycle = 0
             ORDER BY n.mtime DESC, n.id DESC",
        )
        .unwrap()
        .query_map(["rare"], |r| r.get::<_, String>(3))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(
        tag_plan.iter().any(|p| p.contains("idx_tag_title")),
        "expected Tag plan to use idx_tag_title, got {tag_plan:?}"
    );
}
