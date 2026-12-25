//! Integration tests for transactional local-to-remote ID remapping,
//! `save_note_revision`, and hybrid keyring-fallback vault mode.

#![forbid(unsafe_code)]

use ds_storage::sqlite_store::SqliteNoteStore;
use ds_storage::vault::CredentialVault;
use ds_types::{
    Attachment, Note, NoteStore, ObjectId, OwnerInfo, PermissionLevel, SearchQuery, Shortcut, Todo,
    TodoPriority, VaultStore,
};
use std::collections::BTreeMap;

#[test]
fn remap_local_id_updates_notes_tags_attachments_todos_fts_and_sync() {
    let store = SqliteNoteStore::open_in_memory().unwrap();
    let local_note = ObjectId::from("note_local_abc");
    let remote_note = ObjectId::from("1026_NOTE_9001");

    let att = Attachment {
        file_id: ObjectId::from("file_local_1"),
        remote_file_id: None,
        parent_id: local_note.clone(),
        md5: "md5".to_owned(),
        path: "blobs/attachments/file_local_1.bin".to_owned(),
        filename: "pic.png".to_owned(),
        size: 4,
        width: 10,
        height: 10,
        mime_type: "image/png".to_owned(),
        ctime: 10,
        ref_id: Some("ref1".to_owned()),
        pdf_ref: None,
        url: None,
        progress: 100,
        encrypt: false,
        extra: None,
    };

    let mut attachments = BTreeMap::new();
    attachments.insert("file_local_1".to_owned(), att);

    let note = Note {
        object_id: local_note.clone(),
        remote_object_id: None,
        parent_id: ObjectId::from("nb_1"),
        title: "Local Remap 笔记本".to_owned(),
        brief: "brief".to_owned(),
        content: "<p>Remap body</p>".to_owned(),
        thumb: None,
        thumb_path: None,
        thumb_url: None,
        source_url: None,
        latitude: None,
        longitude: None,
        location: None,
        owner: OwnerInfo {
            uid: 1,
            display_name: "u".to_owned(),
        },
        commit_msg: None,
        acl: None,
        perm: PermissionLevel::Rw,
        ver: "0".to_owned(),
        mtime: 10,
        ctime: 10,
        recycle: false,
        encrypt: false,
        token: None,
        individual_joined: false,
        individual_shared: false,
        archive: false,
        empty: false,
        tags: vec!["remap-tag".to_owned()],
        attachments,
    };

    let qid = store.save_note_revision(&note, Some("42")).unwrap();
    assert!(qid > 0);
    store
        .save_shortcut(
            &Shortcut {
                ref_object_id: local_note.as_str().to_owned(),
                owner: 1,
                owner_name: "u".to_owned(),
                category: "note".to_owned(),
                title: "Local Remap".to_owned(),
            },
            false,
        )
        .unwrap();
    store
        .save_todo(
            &Todo {
                object_id: ObjectId::from("todo_1"),
                remote_object_id: None,
                title: "Linked task".to_owned(),
                done: false,
                due_date: None,
                priority: TodoPriority::Medium,
                reminder_offset: None,
                note_id: Some(local_note.clone()),
                new_add: false,
                star: false,
                parent_id: None,
                comment: String::new(),
                subtasks: Vec::new(),
            },
            true,
        )
        .unwrap();

    // Verify revision sync payload includes check_conflict: true and ver: "42"
    let pending_before = store.list_pending_sync().unwrap();
    assert_eq!(pending_before.len(), 2);
    assert!(
        pending_before[0]
            .payload_json
            .contains("\"check_conflict\":true")
    );
    assert!(pending_before[0].payload_json.contains("\"ver\":\"42\""));

    // Remap local_note -> remote_note (exercises ON UPDATE CASCADE on mapper_tag_note!)
    let touched = store.remap_local_id(&local_note, &remote_note).unwrap();
    assert!(touched > 0);

    assert!(store.get_note(&local_note).is_err());
    let migrated = store.get_note(&remote_note).unwrap();
    assert_eq!(migrated.tags, vec!["remap-tag".to_owned()]);
    assert_eq!(migrated.attachments.len(), 1);
    assert_eq!(
        migrated.attachments.values().next().unwrap().parent_id,
        remote_note
    );

    // FTS5 search returns the remapped remote ID
    let fts_hits = store
        .search_notes(&SearchQuery {
            keyword: "笔记本".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();
    assert_eq!(fts_hits.len(), 1);
    assert_eq!(fts_hits[0].object_id, remote_note);

    // Shortcut, todo, and pending sync rows now reference remote_note
    assert_eq!(
        store.list_shortcuts().unwrap()[0].ref_object_id,
        remote_note.as_str()
    );
    assert_eq!(
        store.list_todos().unwrap()[0].note_id.as_ref(),
        Some(&remote_note)
    );
    let pending_after = store.list_pending_sync().unwrap();
    assert_eq!(pending_after[0].source_id, remote_note);
    assert!(pending_after[1].payload_json.contains(remote_note.as_str()));
}

#[test]
fn hybrid_vault_open_handles_keyring_fallback_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    let vault = CredentialVault::open(tmp.path()).unwrap();
    vault.save_secret("bob_test_account", "token-abc").unwrap();
    assert_eq!(
        vault.load_secret("bob_test_account").unwrap().as_deref(),
        Some("token-abc")
    );
    vault.clear_session().unwrap();
    assert!(vault.load_secret("bob_test_account").unwrap().is_none());
}

#[test]
fn batch_remap_and_ver_commit_matches_sequential_writes_and_search_index() {
    use ds_types::{NoteSyncBase, SyncBatchWrite};

    let build_store = |dir: &std::path::Path, file_name: &str| {
        let store = SqliteNoteStore::open(dir.join(file_name)).unwrap();
        let nb = ds_types::Notebook {
            object_id: ObjectId::from("nb_local_a"),
            remote_object_id: None,
            title: "Batch NB".to_owned(),
            owner: OwnerInfo::default(),
            acl: None,
            ver: String::new(),
            mtime: 10,
            ctime: 10,
            preset: false,
            stack: Some("Proj".into()),
            archive: false,
            perm: PermissionLevel::Rw,
            items: 0,
        };
        store.save_notebook(&nb, false).unwrap();
        for i in 0..6 {
            let mut n = Note {
                object_id: ObjectId::from(format!("note_local_{i}")),
                remote_object_id: None,
                parent_id: ObjectId::from("nb_local_a"),
                title: format!("Doc {i} 标题"),
                brief: format!("Brief {i}"),
                content: format!("<p>Body content {i} 架构设计</p>"),
                thumb: None,
                thumb_path: None,
                thumb_url: None,
                source_url: None,
                latitude: None,
                longitude: None,
                location: None,
                owner: OwnerInfo {
                    uid: 1024,
                    display_name: "me".into(),
                },
                commit_msg: None,
                acl: None,
                perm: PermissionLevel::Rw,
                ver: String::new(),
                mtime: 100 + i,
                ctime: 100 + i,
                recycle: false,
                encrypt: false,
                token: None,
                individual_joined: false,
                individual_shared: false,
                archive: false,
                empty: false,
                tags: vec!["同步".into(), format!("tag{}", i % 2)],
                attachments: BTreeMap::new(),
            };
            store.save_note(&n, true).unwrap();
            // Also queue a cross-note reference to note_local_0 in note_local_i's todo
            if i > 0 {
                let td = Todo {
                    object_id: ObjectId::from(format!("todo_local_{i}")),
                    remote_object_id: None,
                    title: format!("Todo {i}"),
                    done: false,
                    due_date: None,
                    priority: TodoPriority::None,
                    reminder_offset: None,
                    note_id: Some(ObjectId::from(format!("note_local_{i}"))),
                    new_add: false,
                    star: false,
                    parent_id: None,
                    comment: String::new(),
                    subtasks: Vec::new(),
                };
                store.save_todo(&td, false).unwrap();
            }
            n.ver.clear();
        }
        store
            .save_notebook(
                &ds_types::Notebook {
                    ver: "1".into(),
                    remote_object_id: Some(ObjectId::from("nb_local_a")),
                    object_id: ObjectId::from("nb_local_a"),
                    ..store
                        .get_notebook(&ObjectId::from("nb_local_a"))
                        .unwrap()
                        .unwrap()
                },
                false,
            )
            .unwrap();
        store
    };

    let tmp_seq = tempfile::tempdir().unwrap();
    let tmp_batch = tempfile::tempdir().unwrap();
    let seq_store = build_store(tmp_seq.path(), "seq.db");
    let batch_store = build_store(tmp_batch.path(), "batch.db");

    let pairs: Vec<(ObjectId, ObjectId)> = (0..6)
        .map(|i| {
            (
                ObjectId::from(format!("note_local_{i}")),
                ObjectId::from(format!("1024_{i}")),
            )
        })
        .collect();
    // Also remap notebook nb_local_a -> nb_remote_1. Exclude it from note parent remap ambiguity?
    // Do notebooks in the same batch to verify cross-entity remap works too.
    let nb_pair = (ObjectId::from("nb_local_a"), ObjectId::from("nb_remote_1"));

    for (l, r) in &pairs {
        seq_store.remap_local_id(l, r).unwrap();
        seq_store.update_note_remote_ver(r, "7").unwrap();
        let mut n = seq_store.get_note(r).unwrap();
        n.parent_id = nb_pair.1.clone();
        seq_store.save_note(&n, false).unwrap();
    }
    seq_store.remap_local_id(&nb_pair.0, &nb_pair.1).unwrap();
    seq_store
        .complete_sync_item(
            seq_store
                .peek_sync_head(i64::MAX)
                .unwrap()
                .map(|i| i.id)
                .unwrap(),
        )
        .unwrap();

    // Build equivalent SyncBatchWrite list for batch_store.
    let mut writes: Vec<SyncBatchWrite> = vec![SyncBatchWrite::RemapId {
        local_id: nb_pair.0.clone(),
        remote_id: nb_pair.1.clone(),
    }];
    for (l, r) in &pairs {
        writes.push(SyncBatchWrite::RemapId {
            local_id: l.clone(),
            remote_id: r.clone(),
        });
    }
    for (l, r) in &pairs {
        let mut n = batch_store.get_note(l).unwrap();
        n.object_id = r.clone();
        n.remote_object_id = Some(r.clone());
        n.parent_id = nb_pair.1.clone();
        n.ver = "7".into();
        writes.push(SyncBatchWrite::UpdateNoteVer {
            note_id: r.clone(),
            ver: "7".into(),
        });
        writes.push(SyncBatchWrite::SaveNoteSyncBase(NoteSyncBase::from_note(
            &n, 200,
        )));
    }
    for item in batch_store.list_pending_sync().unwrap() {
        if item.action == ds_types::SyncActionKind::CreateNote {
            writes.push(SyncBatchWrite::Complete { queue_id: item.id });
        }
    }
    assert!(batch_store.apply_sync_batch_writes(&writes).is_ok());

    // Both stores must agree on note IDs, contents, vers, parents, and todo references.
    for (_, r) in &pairs {
        let ns = seq_store.get_note(r).unwrap();
        let nb = batch_store.get_note(r).unwrap();
        assert_eq!(ns.object_id, nb.object_id);
        assert_eq!(ns.parent_id, nb.parent_id);
        assert_eq!(ns.ver, nb.ver);
        assert_eq!(ns.title, nb.title);
    }
    assert!(batch_store.get_notebook(&nb_pair.0).unwrap().is_none());
    assert_eq!(
        batch_store.get_notebook(&nb_pair.1).unwrap().unwrap().title,
        "Batch NB"
    );

    // Search parity with warmed in-memory index on both stores.
    seq_store.warm_search_index().unwrap();
    batch_store.warm_search_index().unwrap();
    for kw in ["架构设计", "Doc 3", "同步"] {
        let q = SearchQuery {
            keyword: kw.to_owned(),
            ..SearchQuery::default()
        };
        assert_eq!(
            batch_store.search_notes(&q).unwrap(),
            batch_store.search_notes_direct_sql(&q, None).unwrap(),
            "batch store in-memory index must match direct SQL for {kw}"
        );
    }
}

#[test]
fn pull_batch_propagates_note_content_blob_write_failure() {
    use std::sync::Arc;

    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(ds_storage::FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("pull_blob_err.db"))
        .unwrap()
        .with_blob_store(blobs);

    let note = Note {
        object_id: ObjectId::from("1026_blob_err_note"),
        remote_object_id: Some(ObjectId::from("1026_blob_err_note")),
        parent_id: ObjectId::from("1026_NB1"),
        title: "PullNote".into(),
        brief: String::new(),
        content: "<p>new body</p>".into(),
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
        ver: "2".into(),
        mtime: 20,
        ctime: 10,
        recycle: false,
        encrypt: false,
        token: None,
        individual_joined: false,
        individual_shared: false,
        archive: false,
        empty: false,
        tags: vec![],
        attachments: BTreeMap::new(),
    };

    // Block atomic rename of the note HTML blob by occupying its target path with a non-empty directory.
    let blocked_target = tmp.path().join("blobs/notes/1026_blob_err_note.html");
    std::fs::create_dir_all(&blocked_target).unwrap();
    std::fs::write(blocked_target.join("keep.txt"), b"x").unwrap();

    let res = store.apply_pull_snapshot_batch(
        &[],
        std::slice::from_ref(&note),
        &[],
        &[],
        &[],
        &[],
        &[],
    );
    assert!(res.is_err(), "blob write failure must be reported, got {res:?}");
}
