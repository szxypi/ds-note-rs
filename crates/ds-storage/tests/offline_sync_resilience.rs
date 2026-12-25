//! L3 resilience tests for offline sync queue coalescing, local-only create/delete
//! cancellation, notebook delete cleanup, backoff reset, and pull-race protection.

#![forbid(unsafe_code)]

use ds_storage::blob_store::FsBlobStore;
use ds_storage::sqlite_store::SqliteNoteStore;
use ds_types::{
    Attachment, BlobStore, ConflictInfo, ConflictMarkResult, Note, NoteStore, NoteSyncBase,
    Notebook, ObjectId, OwnerInfo, PermissionLevel, Shortcut, SyncActionKind, SyncConflictRecord,
    SyncQueueItem,
};
use std::collections::BTreeMap;
use std::sync::Arc;

fn make_note(id: &str, nb_id: &str, title: &str, content: &str, ver: &str) -> Note {
    Note {
        object_id: ObjectId::from(id),
        remote_object_id: None,
        parent_id: ObjectId::from(nb_id),
        title: title.to_owned(),
        brief: String::new(),
        content: content.to_owned(),
        thumb: None,
        thumb_path: None,
        thumb_url: None,
        source_url: None,
        latitude: None,
        longitude: None,
        location: None,
        owner: OwnerInfo {
            uid: 1024,
            display_name: "scott".to_owned(),
        },
        commit_msg: None,
        acl: None,
        perm: PermissionLevel::Rw,
        ver: ver.to_owned(),
        mtime: 1000,
        ctime: 500,
        recycle: false,
        encrypt: false,
        token: None,
        individual_joined: false,
        individual_shared: false,
        archive: false,
        empty: false,
        tags: Vec::new(),
        attachments: BTreeMap::new(),
    }
}

fn make_notebook(id: &str, title: &str) -> Notebook {
    Notebook {
        object_id: ObjectId::from(id),
        remote_object_id: None,
        title: title.to_owned(),
        owner: OwnerInfo {
            uid: 1024,
            display_name: "scott".to_owned(),
        },
        acl: None,
        ver: "1".to_owned(),
        mtime: 1000,
        ctime: 500,
        preset: false,
        stack: None,
        archive: false,
        perm: PermissionLevel::Rw,
        items: 0,
    }
}

fn sample_att(note_id: &str, file_id: &str) -> Attachment {
    Attachment {
        file_id: ObjectId::from(file_id),
        remote_file_id: Some(ObjectId::from(file_id)),
        parent_id: ObjectId::from(note_id),
        md5: format!("md5_{file_id}"),
        path: format!("blobs/attachments/{file_id}.bin"),
        filename: format!("{file_id}.txt"),
        size: 10,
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
    }
}

#[test]
fn repeated_offline_saves_coalesce_and_preserve_deleted_attachments_union() {
    let store = SqliteNoteStore::open_in_memory().unwrap();
    let nb = make_notebook("nb_local_c", "Work");
    store.save_notebook(&nb, false).unwrap();

    // 1. Remote note: two sequential offline revisions removing f_1 then f_2 coalesce
    // into a single SetNote preserving the union ["f_1", "f_2"].
    let mut remote_note = make_note("1026_NOTE_1", "nb_local_c", "T1", "<p>v1</p>", "5");
    remote_note.remote_object_id = Some(ObjectId::from("1026_NOTE_1"));
    remote_note
        .attachments
        .insert("f_1".to_owned(), sample_att("1026_NOTE_1", "f_1"));
    remote_note
        .attachments
        .insert("f_2".to_owned(), sample_att("1026_NOTE_1", "f_2"));
    store.save_note(&remote_note, false).unwrap();

    // Simulate failed attempt / backoff before second offline edit arrives
    remote_note.attachments.remove("f_1");
    remote_note.title = "T1 edit 1".to_owned();
    let qid = store.save_note_revision(&remote_note, Some("5")).unwrap();
    store
        .mark_sync_retry(qid, 9_999_999, "offline")
        .unwrap();

    remote_note.attachments.remove("f_2");
    remote_note.title = "T1 edit 2".to_owned();
    store.save_note_revision(&remote_note, Some("5")).unwrap();

    let queue = store.list_pending_sync().unwrap();
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].action, SyncActionKind::SetNote);
    assert_eq!(queue[0].retry_count, 0);
    assert_eq!(queue[0].next_retry_at, 0);
    let payload: serde_json::Value = serde_json::from_str(&queue[0].payload_json).unwrap();
    let dels: Vec<&str> = payload["deleted_attachments"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(dels.len(), 2);
    assert!(dels.contains(&"f_1"));
    assert!(dels.contains(&"f_2"));

    // 2. Local note: CreateNote followed by save_note_revision collapses into CreateNote
    // while keeping latest content and deleted_attachments union.
    let local_id = ObjectId::from("note_local_coalesce");
    let mut local_note = make_note(local_id.as_str(), "nb_local_c", "Draft", "<p>d1</p>", "");
    local_note
        .attachments
        .insert("f_local".to_owned(), sample_att(local_id.as_str(), "f_local"));
    store.save_note(&local_note, true).unwrap();

    local_note.attachments.remove("f_local");
    local_note.ver = "2".to_owned();
    store.save_note_revision(&local_note, None).unwrap();

    let queue2 = store.list_pending_sync().unwrap();
    let local_items: Vec<_> = queue2
        .iter()
        .filter(|i| i.source_id == local_id)
        .collect();
    assert_eq!(local_items.len(), 1);
    assert_eq!(local_items[0].action, SyncActionKind::CreateNoteWithFile);
    let p2: serde_json::Value = serde_json::from_str(&local_items[0].payload_json).unwrap();
    assert_eq!(p2["deleted_attachments"], serde_json::json!(["f_local"]));
}

#[test]
fn local_create_then_permanent_delete_cancels_both_queue_items() {
    let store = SqliteNoteStore::open_in_memory().unwrap();
    store
        .save_notebook(&make_notebook("nb_base", "Base"), false)
        .unwrap();

    // Created offline and permanently deleted offline -> net zero RPCs needed.
    let local = make_note("note_offline_1", "nb_base", "Ephemeral", "<p>x</p>", "");
    store.save_note(&local, true).unwrap();
    store.save_note_revision(&local, None).unwrap();
    assert_eq!(store.sync_queue_len().unwrap(), 1);
    store.delete_note(&local.object_id, true, true).unwrap();
    assert_eq!(store.sync_queue_len().unwrap(), 0);
    assert!(store.list_pending_sync().unwrap().is_empty());

    // Already-synced remote note (no CreateNote pending) permanently deleted -> DeleteNote remains queued.
    let mut synced = make_note("1026_NOTE_REMOTE", "nb_base", "Synced", "<p>y</p>", "3");
    synced.remote_object_id = Some(ObjectId::from("1026_NOTE_REMOTE"));
    store.save_note(&synced, false).unwrap();
    store.delete_note(&synced.object_id, true, true).unwrap();

    let queue = store.list_pending_sync().unwrap();
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].action, SyncActionKind::DeleteNote);
    assert_eq!(queue[0].source_id, ObjectId::from("1026_NOTE_REMOTE"));
}

#[test]
fn deleting_local_notebook_cleans_local_child_sync_rows_and_queues_remote_note_delete() {
    let store = SqliteNoteStore::open_in_memory().unwrap();
    let nb_id = ObjectId::from("nb_offline_del");
    store
        .save_notebook(&make_notebook(nb_id.as_str(), "Temp NB"), true)
        .unwrap();

    let local_child = make_note("note_child_local", nb_id.as_str(), "Local Child", "<p>1</p>", "");
    store.save_note(&local_child, true).unwrap();

    let mut remote_child = make_note(
        "1026_NOTE_MOVED",
        nb_id.as_str(),
        "Remote Child",
        "<p>2</p>",
        "7",
    );
    remote_child.remote_object_id = Some(ObjectId::from("1026_NOTE_MOVED"));
    store.save_note(&remote_child, false).unwrap();

    store.delete_notebook(&nb_id, true).unwrap();

    let queue = store.list_pending_sync().unwrap();
    assert!(
        !queue
            .iter()
            .any(|i| i.source_id == nb_id || i.source_id == ObjectId::from("note_child_local")),
        "local notebook and local-only child note must be cancelled cleanly: {queue:?}"
    );
    assert!(
        queue.iter().any(|i| {
            i.action == SyncActionKind::DeleteNote
                && i.source_id == ObjectId::from("1026_NOTE_MOVED")
        }),
        "synced remote note inside deleted local notebook must still enqueue DeleteNote: {queue:?}"
    );
}

#[test]
fn reset_sync_backoff_clears_retry_counts_and_timers() {
    let store = SqliteNoteStore::open_in_memory().unwrap();
    let q1 = store
        .enqueue_sync(&SyncQueueItem {
            id: 0,
            action: SyncActionKind::CreateTodo,
            source_id: ObjectId::from("todo_a"),
            payload_json: r#"{"title":"A"}"#.to_owned(),
            ctime: 100,
            retry_count: 0,
            next_retry_at: 0,
            last_error: None,
        })
        .unwrap();
    let q2 = store
        .enqueue_sync(&SyncQueueItem {
            id: 0,
            action: SyncActionKind::CreateTodo,
            source_id: ObjectId::from("todo_b"),
            payload_json: r#"{"title":"B"}"#.to_owned(),
            ctime: 101,
            retry_count: 0,
            next_retry_at: 0,
            last_error: None,
        })
        .unwrap();

    store.mark_sync_retry(q1, 9_999_999_999, "timeout").unwrap();
    store.mark_sync_retry(q2, 9_999_999_999, "timeout").unwrap();
    assert!(store.peek_sync_head(1_000).unwrap().is_none());

    let reset_count = store.reset_sync_backoff().unwrap();
    assert_eq!(reset_count, 2);

    let head = store.peek_sync_head(1_000).unwrap().unwrap();
    assert_eq!(head.retry_count, 0);
    assert_eq!(head.next_retry_at, 0);
    assert_eq!(store.sync_queue_len().unwrap(), 2);
}

#[test]
fn apply_pull_snapshot_batch_guarded_preserves_pending_notes_and_blobs() {
    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("db.sqlite"))
        .unwrap()
        .with_blob_store(Arc::clone(&blobs));

    let nb = make_notebook("1026_NB_1", "Main");
    store.save_notebook(&nb, false).unwrap();

    let mut pending = make_note(
        "1026_NOTE_PENDING",
        "1026_NB_1",
        "Edited Locally",
        "<p>local draft</p>",
        "5",
    );
    pending.remote_object_id = Some(ObjectId::from("1026_NOTE_PENDING"));
    store.save_note_revision(&pending, Some("5")).unwrap();
    blobs
        .put_note_content(&pending.object_id, b"<p>local draft</p>")
        .unwrap();

    let mut stale = make_note(
        "1026_NOTE_STALE",
        "1026_NB_1",
        "Deleted on Server",
        "<p>gone</p>",
        "2",
    );
    stale.remote_object_id = Some(ObjectId::from("1026_NOTE_STALE"));
    store.save_note(&stale, false).unwrap();
    blobs
        .put_note_content(&stale.object_id, b"<p>gone</p>")
        .unwrap();

    let mut updated_existing = make_note(
        "1026_NOTE_UPD",
        "1026_NB_1",
        "Old Server Title",
        "<p>old</p>",
        "1",
    );
    updated_existing.remote_object_id = Some(ObjectId::from("1026_NOTE_UPD"));
    store.save_note(&updated_existing, false).unwrap();

    let mut server_upd = updated_existing.clone();
    server_upd.title = "Fresh Server Title".to_owned();
    server_upd.content = "<p>fresh</p>".to_owned();
    server_upd.ver = "2".to_owned();

    // Server snapshot tries to overwrite n_pending (via fetched_notes) AND prune both n_pending & n_stale.
    let mut server_stale_attempt = pending.clone();
    server_stale_attempt.title = "Stale Server Copy".to_owned();

    store
        .apply_pull_snapshot_batch_guarded(
            &[nb],
            &[server_stale_attempt, server_upd],
            &[],
            &[],
            &[],
            &[],
            &[pending.object_id.clone(), stale.object_id.clone()],
        )
        .unwrap();

    // Pending note and its blob must be preserved untouched.
    let got_pending = store.get_note(&pending.object_id).unwrap();
    assert_eq!(got_pending.title, "Edited Locally");
    assert_eq!(
        blobs.get_note_content(&pending.object_id).unwrap(),
        b"<p>local draft</p>"
    );

    // Non-pending note must be updated, and truly stale note must be pruned.
    let got_upd = store.get_note(&updated_existing.object_id).unwrap();
    assert_eq!(got_upd.title, "Fresh Server Title");
    assert_eq!(got_upd.ver, "2");
    assert!(store.get_note(&stale.object_id).is_err());
}

#[test]
fn stale_ver_save_cannot_rewind_authoritative_db_ver_while_conflict_resolution_can() {
    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("ver_guard.sqlite"))
        .unwrap()
        .with_blob_store(Arc::clone(&blobs));

    let nb = make_notebook("1026_NB_1", "Main");
    store.save_notebook(&nb, false).unwrap();

    let mut note = make_note("1026_NOTE_VER", "1026_NB_1", "V10", "<p>v10</p>", "10");
    note.remote_object_id = Some(ObjectId::from("1026_NOTE_VER"));
    store.save_note(&note, false).unwrap();
    // Generic local writes never create a baseline; only a confirmed server snapshot does.
    assert!(store.get_note_sync_base(&note.object_id).unwrap().is_none());
    store
        .save_note_sync_base(&NoteSyncBase::from_note(&note, 100))
        .unwrap();
    assert_eq!(store.get_note_sync_base(&note.object_id).unwrap().unwrap().ver, "10");

    // Background push advances SQLite & sync base to ver="11".
    store.update_note_remote_ver(&note.object_id, "11").unwrap();
    assert_eq!(store.get_note(&note.object_id).unwrap().ver, "11");
    assert_eq!(store.get_note_sync_base(&note.object_id).unwrap().unwrap().ver, "11");

    // Stale UI save still carries ver="10" and must NOT rewind ver in SQLite or queued payload.
    note.title = "Edited with stale ver".to_owned();
    let meta = store.save_note_revision_meta(&note, Some("10")).unwrap();
    assert_eq!(meta.ver, "11");
    assert_eq!(store.get_note(&note.object_id).unwrap().ver, "11");
    let queued = store.list_pending_sync().unwrap();
    assert_eq!(queued.len(), 1);
    assert!(queued[0].payload_json.contains("\"ver\":\"11\""));

    // Explicit conflict resolution CAN force ver="15" and preserve extra deleted_attachments.
    note.ver = "15".to_owned();
    store
        .save_note_resolving_conflict(&note, true, &["rf_old".to_owned()])
        .unwrap();
    assert_eq!(store.get_note(&note.object_id).unwrap().ver, "15");
    assert_eq!(store.get_note_sync_base(&note.object_id).unwrap().unwrap().ver, "15");
    let queued = store.list_pending_sync().unwrap();
    assert_eq!(queued.len(), 1);
    assert!(queued[0].payload_json.contains("\"ver\":\"15\""));
    assert!(queued[0].payload_json.contains("rf_old"));
}

#[test]
fn save_under_remapped_local_id_redirects_to_remote_note_without_duplicate() {
    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("remap_redirect.sqlite"))
        .unwrap()
        .with_blob_store(Arc::clone(&blobs));

    let nb = make_notebook("1026_NB_1", "Main");
    store.save_notebook(&nb, false).unwrap();

    let local_id = ObjectId::from("note_local_42");
    let remote_id = ObjectId::from("1026_NOTE_42");
    let local_note = make_note(local_id.as_str(), "1026_NB_1", "Draft", "<p>one</p>", "");
    store.save_note(&local_note, true).unwrap();

    // Background push remaps local_id -> remote_id and advances ver="1".
    store.remap_local_id(&local_id, &remote_id).unwrap();
    store.update_note_remote_ver(&remote_id, "1").unwrap();
    assert_eq!(store.resolve_remapped_id(&local_id).unwrap(), Some(remote_id.clone()));

    // UI still holds stale local_id and autosaves edit C2.
    let mut stale_ui_note = local_note.clone();
    stale_ui_note.content = "<p>two</p>".to_owned();
    let meta = store.save_note_revision_meta(&stale_ui_note, None).unwrap();
    assert_eq!(meta.object_id, remote_id);
    assert_eq!(meta.ver, "1");
    assert!(store.get_note(&local_id).is_err());
    assert_eq!(store.get_note(&remote_id).unwrap().content, "<p>two</p>");
    assert_eq!(
        blobs.get_note_content(&remote_id).unwrap(),
        b"<p>two</p>"
    );
    assert_eq!(store.list_notes(None, false, ds_types::NoteSortBy::Mtime, ds_types::SortDirection::Desc).unwrap().len(), 1);
}

#[test]
fn complete_sync_item_checked_preserves_concurrently_coalesced_edit_and_upgrades_create() {
    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("rev_queue.sqlite"))
        .unwrap()
        .with_blob_store(Arc::clone(&blobs));

    let nb = make_notebook("1026_NB_1", "Main");
    store.save_notebook(&nb, false).unwrap();

    let local_id = ObjectId::from("note_local_rev");
    let remote_id = ObjectId::from("1026_NOTE_REV");
    let mut note = make_note(local_id.as_str(), "1026_NB_1", "V1", "<p>1</p>", "");
    store.save_note(&note, true).unwrap();

    let (item, rev1) = store.peek_sync_head_with_revision(1_000).unwrap().unwrap();
    assert_eq!(item.action, SyncActionKind::CreateNote);

    // Concurrent edit coalesces into the same queue row while CreateNote HTTP is in flight.
    note.title = "V2".to_owned();
    store.save_note(&note, true).unwrap();

    // Push completes: remaps local_id -> remote_id and updates ver="1".
    store.remap_local_id(&local_id, &remote_id).unwrap();
    store.update_note_remote_ver(&remote_id, "1").unwrap();

    let completed = store
        .complete_sync_item_checked(item.id, rev1, &["att_old".to_owned()], true)
        .unwrap();
    assert!(!completed, "concurrently revised row must remain pending");

    let (next_item, _rev2) = store.peek_sync_head_with_revision(1_000).unwrap().unwrap();
    assert_eq!(next_item.action, SyncActionKind::SetNote);
    assert_eq!(next_item.source_id, remote_id);
    assert!(next_item.payload_json.contains("\"ver\":\"1\""));
}

#[test]
fn attachment_remote_file_id_preserved_across_stale_note_save() {
    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("att_rfid.sqlite"))
        .unwrap()
        .with_blob_store(Arc::clone(&blobs));

    let nb = make_notebook("1026_NB_1", "Main");
    store.save_notebook(&nb, false).unwrap();

    let mut note = make_note("1026_NOTE_ATT", "1026_NB_1", "WithAtt", "<p>x</p>", "1");
    let att_path = blobs.put_attachment(&ObjectId::from("file_local_1"), b"DATA").unwrap();
    let mut att = ds_types::Attachment {
        file_id: ObjectId::from("file_local_1"),
        remote_file_id: None,
        parent_id: note.object_id.clone(),
        md5: "abc".to_owned(),
        path: att_path,
        filename: "doc.bin".to_owned(),
        size: 4,
        width: 0,
        height: 0,
        mime_type: "application/octet-stream".to_owned(),
        ctime: 1,
        ref_id: None,
        pdf_ref: None,
        url: None,
        progress: 100,
        encrypt: false,
        extra: None,
    };
    note.attachments.insert("file_local_1".to_owned(), att.clone());
    store.save_note(&note, false).unwrap();

    // Background push receives remote_file_id and updates file row.
    att.remote_file_id = Some(ObjectId::from("rf_99"));
    store.save_attachment(&att).unwrap();

    // Stale UI save still carries remote_file_id: None.
    note.title = "Edited".to_owned();
    store.save_note(&note, true).unwrap();

    let loaded = store.get_note(&note.object_id).unwrap();
    assert_eq!(
        loaded.attachments["file_local_1"].remote_file_id.as_ref().map(ObjectId::as_str),
        Some("rf_99")
    );
    let queued = store.list_pending_sync().unwrap();
    assert_eq!(queued[0].action, SyncActionKind::SetNote);
}

#[test]
fn quarantined_conflict_skips_in_peek_survives_reset_backoff_and_guards_pull() {
    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("quarantine.sqlite"))
        .unwrap()
        .with_blob_store(Arc::clone(&blobs));

    let nb = make_notebook("1026_NB_1", "Main");
    store.save_notebook(&nb, false).unwrap();

    let n1 = make_note("1026_N1", "1026_NB_1", "Local N1", "<p>mine</p>", "1");
    let n2 = make_note("1026_N2", "1026_NB_1", "Local N2", "<p>ok</p>", "1");
    store.save_note(&n1, true).unwrap();
    store.save_note(&n2, true).unwrap();

    let (head1, rev1) = store.peek_sync_head_with_revision(1_000).unwrap().unwrap();
    assert_eq!(head1.source_id, n1.object_id);
    let record = ds_types::SyncConflictRecord {
        queue_id: head1.id,
        info: ds_types::ConflictInfo {
            note_id: n1.object_id.clone(),
            local_title: "Local N1".to_owned(),
            server_title: "Server N1".to_owned(),
            local_content: "<p>mine</p>".to_owned(),
            server_content: "<p>theirs</p>".to_owned(),
            local_mtime: 100,
            server_mtime: 200,
            server_ver: "2".to_owned(),
        },
        server_note: None,
        deleted_attachments: vec!["rf_del".to_owned()],
    };
    assert_eq!(
        store.mark_sync_conflict(head1.id, rev1, &record).unwrap(),
        ds_types::ConflictMarkResult::Quarantined
    );
    assert_eq!(store.sync_conflict_count().unwrap(), 1);
    assert_eq!(store.pending_non_conflict_sync_len().unwrap(), 1);

    // reset_sync_backoff must not un-quarantine unresolved conflict rows.
    store.reset_sync_backoff().unwrap();
    let (head2, _) = store.peek_sync_head_with_revision(1_000).unwrap().unwrap();
    assert_eq!(head2.source_id, n2.object_id);

    // Guarded pull must still protect quarantined n1.
    let mut srv_n1 = n1.clone();
    srv_n1.title = "Server N1".to_owned();
    store
        .apply_pull_snapshot_batch_guarded(&[nb], &[srv_n1], &[], &[], &[], &[], &[])
        .unwrap();
    assert_eq!(store.get_note(&n1.object_id).unwrap().title, "Local N1");
}

#[test]
fn sqlite_sync_lease_enforces_mutual_exclusion_and_ttl_expiry() {
    let tmp = tempfile::tempdir().unwrap();
    let store = SqliteNoteStore::open(tmp.path().join("lease.sqlite")).unwrap();

    assert!(store.try_acquire_sync_lease("proc-a", 1_000, 30).unwrap());
    assert!(!store.try_acquire_sync_lease("proc-b", 1_010, 30).unwrap());
    assert!(store.renew_sync_lease("proc-a", 1_020, 30).unwrap());
    assert!(!store.try_acquire_sync_lease("proc-b", 1_040, 30).unwrap());
    assert!(store.try_acquire_sync_lease("proc-b", 1_051, 30).unwrap());
    store.release_sync_lease("proc-a").unwrap();
    assert!(!store.try_acquire_sync_lease("proc-a", 1_052, 30).unwrap());
    store.release_sync_lease("proc-b").unwrap();
    assert!(store.try_acquire_sync_lease("proc-a", 1_053, 30).unwrap());
}

#[test]
fn migration_v8_to_v9_adds_sync_columns_and_tables() {
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    ds_storage::migrations::run_migrations(&mut conn).unwrap();
    conn.execute_batch(
        "DROP TABLE IF EXISTS note_sync_base;
         DROP TABLE IF EXISTS id_remap_log;
         DROP INDEX IF EXISTS idx_sync_status_retry;
         CREATE TABLE sync_v8 (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             action TEXT NOT NULL,
             source TEXT NOT NULL,
             data TEXT NOT NULL,
             ctime INTEGER NOT NULL DEFAULT 0,
             retry_count INTEGER NOT NULL DEFAULT 0,
             next_retry_at INTEGER NOT NULL DEFAULT 0,
             last_error TEXT
         );
         DROP TABLE sync;
         ALTER TABLE sync_v8 RENAME TO sync;
         INSERT INTO sync (action, source, data, ctime, retry_count, next_retry_at)
             VALUES ('set_note', '1026_MIG', '{}', 10, 0, 0);
         UPDATE meta SET value = '8' WHERE key = 'schema_version';
         PRAGMA user_version = 8;",
    )
    .unwrap();
    assert_eq!(ds_storage::migrations::current_schema_version(&conn).unwrap(), 8);
    assert_eq!(
        ds_storage::migrations::run_migrations(&mut conn).unwrap(),
        ds_storage::migrations::CURRENT_SCHEMA_VERSION
    );
    let (rev, status, conflict_json): (i64, String, Option<String>) = conn
        .query_row(
            "SELECT revision, status, conflict_json FROM sync WHERE source = '1026_MIG'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(rev, 1);
    assert_eq!(status, "pending");
    assert!(conflict_json.is_none());
    for tbl in ["note_sync_base", "id_remap_log"] {
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
                [tbl],
                |r| r.get(0),
            )
            .unwrap();
        assert!(exists, "missing table {tbl}");
    }
}

#[test]
fn generic_save_note_never_creates_or_overwrites_confirmed_sync_base() {
    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("base_guard.sqlite"))
        .unwrap()
        .with_blob_store(Arc::clone(&blobs));

    let nb = make_notebook("1026_NB_1", "Main");
    store.save_notebook(&nb, false).unwrap();

    let mut note = make_note("1026_NOTE_BASE", "1026_NB_1", "Server", "<p>server</p>", "7");
    note.remote_object_id = Some(ObjectId::from("1026_NOTE_BASE"));
    store.save_note(&note, false).unwrap();
    assert!(
        store.get_note_sync_base(&note.object_id).unwrap().is_none(),
        "generic save_note(false) must not fabricate a server baseline"
    );

    store
        .save_note_sync_base(&NoteSyncBase::from_note(&note, 100))
        .unwrap();

    // Offline local edit queues a SetNote.
    let mut local = note.clone();
    local.title = "Local".to_owned();
    local.content = "<p>local</p>".to_owned();
    store.save_note_revision(&local, Some("7")).unwrap();

    // A non-enqueuing local rewrite (e.g. rename_tag/org ops) must not poison the baseline with
    // the unpushed edit, otherwise a later 3-way merge silently drops it.
    let mut renamed = local.clone();
    renamed.tags = vec!["renamed".to_owned()];
    store.save_note(&renamed, false).unwrap();

    let base = store.get_note_sync_base(&note.object_id).unwrap().unwrap();
    assert_eq!(base.title, "Server");
    assert_eq!(base.content, "<p>server</p>");
    assert!(base.tags.is_empty());
    assert_eq!(base.ver, "7");

    assert_eq!(store.get_note(&note.object_id).unwrap().title, "Local");
    let queued = store.list_pending_sync().unwrap();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].action, SyncActionKind::SetNote);
    assert!(queued[0].payload_json.contains("Local"));
}

#[test]
fn quarantined_conflict_row_is_not_completed_or_rewritten_by_stale_inflight_push() {
    use ds_types::{ConflictInfo, ConflictMarkResult, SyncConflictRecord};

    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("conflict_guard.sqlite"))
        .unwrap()
        .with_blob_store(Arc::clone(&blobs));

    let nb = make_notebook("1026_NB_1", "Main");
    store.save_notebook(&nb, false).unwrap();

    let mut note = make_note("1026_NOTE_CONF", "1026_NB_1", "Local", "<p>local</p>", "5");
    note.remote_object_id = Some(ObjectId::from("1026_NOTE_CONF"));
    store.save_note(&note, false).unwrap();
    store.save_note(&note, true).unwrap();

    let (item, rev) = store.peek_sync_head_with_revision(1_000).unwrap().unwrap();
    let record = SyncConflictRecord {
        queue_id: item.id,
        info: ConflictInfo {
            note_id: note.object_id.clone(),
            local_title: "Local".to_owned(),
            server_title: "Server".to_owned(),
            local_content: "<p>local</p>".to_owned(),
            server_content: "<p>server</p>".to_owned(),
            local_mtime: 1,
            server_mtime: 2,
            server_ver: "6".to_owned(),
        },
        server_note: None,
        deleted_attachments: Vec::new(),
    };
    assert_eq!(
        store.mark_sync_conflict(item.id, rev, &record).unwrap(),
        ConflictMarkResult::Quarantined
    );

    // A stale in-flight push (another runner before lease handover) tries to complete the row.
    let completed = store
        .complete_sync_item_checked(item.id, rev, &[], false)
        .unwrap();
    assert!(!completed, "quarantined row must never be completed");

    let conflicts = store.list_sync_conflicts().unwrap();
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].queue_id, item.id);
    assert_eq!(store.sync_conflict_count().unwrap(), 1);
    assert_eq!(store.sync_queue_len().unwrap(), 1);
    assert!(store.peek_sync_head_with_revision(1_000).unwrap().is_none());
}

#[test]
fn keep_server_cleared_ver_resets_sync_base_ver_and_next_edit_does_not_resurrect_it() {
    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("clear_ver.sqlite"))
        .unwrap()
        .with_blob_store(Arc::clone(&blobs));

    let nb = make_notebook("1026_NB_1", "Main");
    store.save_notebook(&nb, false).unwrap();

    let mut note = make_note("1026_NOTE_CV", "1026_NB_1", "Server", "<p>server</p>", "9");
    note.remote_object_id = Some(ObjectId::from("1026_NOTE_CV"));
    store.save_note(&note, false).unwrap();
    store
        .save_note_sync_base(&NoteSyncBase::from_note(&note, 100))
        .unwrap();

    let mut local = note.clone();
    local.title = "Local".to_owned();
    store.save_note_revision(&local, Some("9")).unwrap();

    // KeepServer with an attachment diff clears `ver` so the next pull hydrates attachments.
    let mut resolved = note.clone();
    resolved.ver = String::new();
    resolved.title = "Server Title".to_owned();
    resolved.content = "<p>server fresh</p>".to_owned();
    store
        .save_note_resolving_conflict(&resolved, false, &["rf_old".to_owned()])
        .unwrap();

    let base = store.get_note_sync_base(&note.object_id).unwrap().unwrap();
    assert_eq!(base.ver, "", "cleared ver must also clear the baseline ver");
    assert_eq!(base.title, "Server Title");
    assert_eq!(base.content, "<p>server fresh</p>");

    // Next local edit must not resurrect the stale baseline ver "9".
    resolved.title = "Next Edit".to_owned();
    let meta = store.save_note_revision_meta(&resolved, None).unwrap();
    assert_eq!(meta.ver, "");
    let queued = store.list_pending_sync().unwrap();
    assert_eq!(queued.len(), 1);
    assert!(
        queued[0].payload_json.contains("\"ver\":\"\""),
        "expected empty ver in queued payload, got: {}",
        queued[0].payload_json
    );
    assert!(!queued[0].payload_json.contains("\"ver\":\"9\""));

    // Saving a stale UI copy that still carries ver "9" with expected_base_ver Some("9") must
    // also keep both DB ver and queued payload ver cleared.
    let mut stale = resolved.clone();
    stale.ver = "9".to_owned();
    stale.title = "Stale Edit".to_owned();
    let meta2 = store.save_note_revision_meta(&stale, Some("9")).unwrap();
    assert_eq!(meta2.ver, "");
    assert_eq!(store.get_note(&note.object_id).unwrap().ver, "");
    let queued2 = store.list_pending_sync().unwrap();
    assert_eq!(queued2.len(), 1);
    assert!(
        queued2[0].payload_json.contains("\"ver\":\"\""),
        "expected empty ver after stale save, got: {}",
        queued2[0].payload_json
    );
    assert!(!queued2[0].payload_json.contains("\"ver\":\"9\""));
}

#[test]
fn renew_sync_lease_rejects_missing_released_cleared_and_overtaken_owners() {
    let tmp = tempfile::tempdir().unwrap();
    let store = SqliteNoteStore::open(tmp.path().join("lease_edges.sqlite")).unwrap();

    // Never acquired.
    assert!(!store.renew_sync_lease("owner-a", 1_000, 30).unwrap());

    // Original owner may renew its own uncontested expired lease.
    assert!(store.try_acquire_sync_lease("owner-a", 1_000, 30).unwrap());
    assert!(store.renew_sync_lease("owner-a", 1_050, 30).unwrap());

    // Once another owner takes over after expiry, the old owner cannot renew.
    assert!(store.try_acquire_sync_lease("owner-b", 1_100, 30).unwrap());
    assert!(!store.renew_sync_lease("owner-a", 1_110, 30).unwrap());

    // After release, renewing returns Ok(false).
    store.release_sync_lease("owner-b").unwrap();
    assert!(!store.renew_sync_lease("owner-b", 1_115, 30).unwrap());

    // After clear_account_data, renewing returns Ok(false).
    assert!(store.try_acquire_sync_lease("owner-c", 1_200, 30).unwrap());
    store.clear_account_data().unwrap();
    assert!(!store.renew_sync_lease("owner-c", 1_205, 30).unwrap());
}

#[test]
fn complete_sync_item_checked_upgrades_coalesced_entity_creates() {
    use ds_types::{SmartNotebook, Todo, TodoPriority};

    let store = SqliteNoteStore::open_in_memory().unwrap();

    // Notebook: CreateNotebook -> SetNotebook
    let local_nb = ObjectId::from("nb_local_upg");
    let remote_nb = ObjectId::from("1026_NB_UPG");
    let mut nb = make_notebook(local_nb.as_str(), "NB V1");
    store.save_notebook(&nb, true).unwrap();
    let (nb_item, nb_rev) = store.peek_sync_head_with_revision(i64::MAX).unwrap().unwrap();
    assert_eq!(nb_item.action, SyncActionKind::CreateNotebook);
    nb.title = "NB V2".to_owned();
    store.save_notebook(&nb, true).unwrap();
    store.remap_local_id(&local_nb, &remote_nb).unwrap();
    assert!(
        !store
            .complete_sync_item_checked(nb_item.id, nb_rev, &[], true)
            .unwrap()
    );
    let (nb_next, _) = store.peek_sync_head_with_revision(i64::MAX).unwrap().unwrap();
    assert_eq!(nb_next.action, SyncActionKind::SetNotebook);
    assert_eq!(nb_next.source_id, remote_nb);
    store.complete_sync_item(nb_next.id).unwrap();

    // SmartNotebook: CreateSmart -> SetSmart
    let local_sm = ObjectId::from("smart_local_upg");
    let remote_sm = ObjectId::from("1026_SM_UPG");
    let mut sm = SmartNotebook {
        object_id: local_sm.clone(),
        remote_object_id: None,
        title: "Smart V1".to_owned(),
        owner: OwnerInfo {
            uid: 1024,
            display_name: "scott".to_owned(),
        },
        acl: None,
        mtime: 10,
        ctime: 10,
        link_id: None,
        query: "{}".to_owned(),
        category: String::new(),
        perm: PermissionLevel::Rw,
    };
    store.save_smart_notebook(&sm, true).unwrap();
    let (sm_item, sm_rev) = store.peek_sync_head_with_revision(i64::MAX).unwrap().unwrap();
    assert_eq!(sm_item.action, SyncActionKind::CreateSmart);
    sm.title = "Smart V2".to_owned();
    store.save_smart_notebook(&sm, true).unwrap();
    store.remap_local_id(&local_sm, &remote_sm).unwrap();
    assert!(
        !store
            .complete_sync_item_checked(sm_item.id, sm_rev, &[], true)
            .unwrap()
    );
    let (sm_next, _) = store.peek_sync_head_with_revision(i64::MAX).unwrap().unwrap();
    assert_eq!(sm_next.action, SyncActionKind::SetSmart);
    assert_eq!(sm_next.source_id, remote_sm);
    store.complete_sync_item(sm_next.id).unwrap();

    // Todo: CreateTodo -> SetTodo
    let local_td = ObjectId::from("todo_local_upg");
    let remote_td = ObjectId::from("1026_TD_UPG");
    let mut td = Todo {
        object_id: local_td.clone(),
        remote_object_id: None,
        title: "Todo V1".to_owned(),
        done: false,
        due_date: None,
        priority: TodoPriority::None,
        reminder_offset: None,
        note_id: None,
        new_add: false,
        star: false,
        parent_id: None,
        comment: String::new(),
        subtasks: Vec::new(),
    };
    store.save_todo(&td, true).unwrap();
    let (td_item, td_rev) = store.peek_sync_head_with_revision(i64::MAX).unwrap().unwrap();
    assert_eq!(td_item.action, SyncActionKind::CreateTodo);
    td.title = "Todo V2".to_owned();
    store.save_todo(&td, true).unwrap();
    store.remap_local_id(&local_td, &remote_td).unwrap();
    assert!(
        !store
            .complete_sync_item_checked(td_item.id, td_rev, &[], true)
            .unwrap()
    );
    let (td_next, _) = store.peek_sync_head_with_revision(i64::MAX).unwrap().unwrap();
    assert_eq!(td_next.action, SyncActionKind::SetTodo);
    assert_eq!(td_next.source_id, remote_td);
}

#[test]
fn commit_auto_merged_note_handles_orthogonal_conflict_missing_deleted_and_superseded() {
    use ds_types::{ConflictInfo, ConflictMarkResult, Shortcut, SyncConflictRecord};

    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("commit_am.sqlite"))
        .unwrap()
        .with_blob_store(Arc::clone(&blobs));

    let nb = make_notebook("1026_NB_1", "Main");
    store.save_notebook(&nb, false).unwrap();

    // 1. Orthogonal SetShortcut for the same source_id must NOT block auto-merge commit.
    let mut n_orth = make_note("1026_ORTH", "1026_NB_1", "Base", "<p>base</p>", "1");
    n_orth.remote_object_id = Some(n_orth.object_id.clone());
    store.save_note(&n_orth, false).unwrap();
    store
        .save_note_sync_base(&NoteSyncBase::from_note(&n_orth, 100))
        .unwrap();
    store.save_note(&n_orth, true).unwrap();
    let (q_orth, rev_orth) = store.peek_sync_head_with_revision(i64::MAX).unwrap().unwrap();
    store
        .save_shortcut(
            &Shortcut {
                ref_object_id: n_orth.object_id.as_str().to_owned(),
                owner: 1024,
                owner_name: "scott".to_owned(),
                category: "note".to_owned(),
                title: "Base".to_owned(),
            },
            true,
        )
        .unwrap();
    let mut merged_orth = n_orth.clone();
    merged_orth.content = "<p>merged</p>".to_owned();
    merged_orth.ver = "3".to_owned();
    assert!(
        store
            .commit_auto_merged_note(q_orth.id, rev_orth, &merged_orth, &[], 200)
            .unwrap()
    );
    assert_eq!(store.get_note(&n_orth.object_id).unwrap().content, "<p>merged</p>");
    assert_eq!(store.get_note(&n_orth.object_id).unwrap().ver, "3");
    for item in store.list_pending_sync().unwrap() {
        store.complete_sync_item(item.id).unwrap();
    }

    // 2. Quarantined conflict row must reject commit without mutating note/base/conflict.
    let mut n_conf = make_note("1026_CROW", "1026_NB_1", "Local", "<p>local</p>", "5");
    n_conf.remote_object_id = Some(n_conf.object_id.clone());
    store.save_note(&n_conf, false).unwrap();
    store
        .save_note_sync_base(&NoteSyncBase::from_note(&n_conf, 100))
        .unwrap();
    store.save_note(&n_conf, true).unwrap();
    let (q_conf, rev_conf) = store.peek_sync_head_with_revision(i64::MAX).unwrap().unwrap();
    let rec = SyncConflictRecord {
        queue_id: q_conf.id,
        info: ConflictInfo {
            note_id: n_conf.object_id.clone(),
            local_title: "Local".to_owned(),
            server_title: "Server".to_owned(),
            local_content: "<p>local</p>".to_owned(),
            server_content: "<p>server</p>".to_owned(),
            local_mtime: 10,
            server_mtime: 20,
            server_ver: "6".to_owned(),
        },
        server_note: None,
        deleted_attachments: Vec::new(),
    };
    assert_eq!(
        store.mark_sync_conflict(q_conf.id, rev_conf, &rec).unwrap(),
        ConflictMarkResult::Quarantined
    );
    let mut merged_conf = n_conf.clone();
    merged_conf.content = "<p>should-not-write</p>".to_owned();
    merged_conf.ver = "7".to_owned();
    assert!(
        !store
            .commit_auto_merged_note(q_conf.id, rev_conf, &merged_conf, &[], 200)
            .unwrap()
    );
    assert_eq!(store.get_note(&n_conf.object_id).unwrap().content, "<p>local</p>");
    assert_eq!(store.get_note(&n_conf.object_id).unwrap().ver, "5");
    assert_eq!(store.get_note_sync_base(&n_conf.object_id).unwrap().unwrap().ver, "5");
    assert!(store.get_sync_conflict_for_note(&n_conf.object_id).unwrap().is_some());

    // 3. Missing queue_id must return Ok(false) without mutating note/base.
    let mut n_miss = make_note("1026_MISSQ", "1026_NB_1", "Keep", "<p>keep</p>", "8");
    n_miss.remote_object_id = Some(n_miss.object_id.clone());
    store.save_note(&n_miss, false).unwrap();
    store
        .save_note_sync_base(&NoteSyncBase::from_note(&n_miss, 100))
        .unwrap();
    let mut merged_miss = n_miss.clone();
    merged_miss.content = "<p>nope</p>".to_owned();
    merged_miss.ver = "9".to_owned();
    assert!(
        !store
            .commit_auto_merged_note(999_999, 1, &merged_miss, &[], 200)
            .unwrap()
    );
    assert_eq!(store.get_note(&n_miss.object_id).unwrap().content, "<p>keep</p>");
    assert_eq!(store.get_note_sync_base(&n_miss.object_id).unwrap().unwrap().ver, "8");

    // 4. Concurrently deleted note must return Ok(false) and stay deleted.
    let mut n_del = make_note("1026_DELAM", "1026_NB_1", "Gone", "<p>gone</p>", "10");
    n_del.remote_object_id = Some(n_del.object_id.clone());
    store.save_note(&n_del, false).unwrap();
    store.save_note(&n_del, true).unwrap();
    let (q_del, rev_del) = store.peek_sync_head_with_revision(i64::MAX).unwrap().unwrap();
    store.delete_note(&n_del.object_id, true, false).unwrap();
    assert!(
        !store
            .commit_auto_merged_note(q_del.id, rev_del, &n_del, &[], 200)
            .unwrap()
    );
    assert!(store.get_note(&n_del.object_id).is_err());

    // 5. Superseded revision keeps newer local content, pre-merge ver/base/payload ver, and
    //    strips already-sent deleted_attachments from the remaining queued payload.
    let mut n_sup = make_note("1026_SUP", "1026_NB_1", "Base", "<p>base</p>", "20");
    n_sup.remote_object_id = Some(n_sup.object_id.clone());
    store.save_note(&n_sup, false).unwrap();
    store
        .save_note_sync_base(&NoteSyncBase::from_note(&n_sup, 100))
        .unwrap();
    let att1 = Attachment {
        file_id: ObjectId::from("rf_sent"),
        remote_file_id: Some(ObjectId::from("rf_sent")),
        parent_id: n_sup.object_id.clone(),
        md5: String::new(),
        path: String::new(),
        filename: "sent.bin".to_owned(),
        size: 1,
        width: 0,
        height: 0,
        mime_type: "application/octet-stream".to_owned(),
        ctime: 1,
        ref_id: None,
        pdf_ref: None,
        url: None,
        progress: 100,
        encrypt: false,
        extra: None,
    };
    let mut att2 = att1.clone();
    att2.file_id = ObjectId::from("rf_keep");
    att2.remote_file_id = Some(ObjectId::from("rf_keep"));
    att2.filename = "keep.bin".to_owned();
    n_sup.attachments.insert("rf_sent".to_owned(), att1);
    n_sup.attachments.insert("rf_keep".to_owned(), att2);
    store.save_note(&n_sup, false).unwrap();

    // First edit deletes rf_sent; capture queue row/revision.
    n_sup.attachments.remove("rf_sent");
    store.save_note(&n_sup, true).unwrap();
    let (q_sup, rev_sup) = store.peek_sync_head_with_revision(i64::MAX).unwrap().unwrap();
    assert!(q_sup.payload_json.contains("rf_sent"));

    // Concurrent local edit updates content and deletes rf_keep, bumping revision.
    n_sup.content = "<p>newer local</p>".to_owned();
    n_sup.attachments.remove("rf_keep");
    store.save_note(&n_sup, true).unwrap();

    let mut merged_sup = n_sup.clone();
    merged_sup.content = "<p>merged server</p>".to_owned();
    merged_sup.ver = "22".to_owned();
    assert!(
        !store
            .commit_auto_merged_note(
                q_sup.id,
                rev_sup,
                &merged_sup,
                &["rf_sent".to_owned()],
                200,
            )
            .unwrap()
    );
    let kept = store.get_note(&n_sup.object_id).unwrap();
    assert_eq!(kept.content, "<p>newer local</p>");
    assert_eq!(kept.ver, "20");
    let kept_base = store.get_note_sync_base(&n_sup.object_id).unwrap().unwrap();
    assert_eq!(kept_base.ver, "20");
    assert_eq!(kept_base.content, "<p>base</p>");
    let (pending, _) = store.peek_sync_head_with_revision(i64::MAX).unwrap().unwrap();
    assert!(pending.payload_json.contains("\"ver\":\"20\""));
    assert!(!pending.payload_json.contains("rf_sent"));
    assert!(pending.payload_json.contains("rf_keep"));
}

#[test]
fn interleaved_shortcut_does_not_deadlock_conflict_or_resurrect_unpinned_shortcut() {
    let tmp = tempfile::tempdir().unwrap();
    let store = SqliteNoteStore::open(tmp.path().join("interleaved.sqlite")).unwrap();
    let nb = make_notebook("1026_NB_INT", "Main");
    store.save_notebook(&nb, false).unwrap();

    // Case 1: SetNote(conflict) -> SetShortcut -> SetNote must coalesce and clear conflict.
    let mut remote = make_note("1026_N_INT", "1026_NB_INT", "Remote", "<p>v1</p>", "5");
    remote.remote_object_id = Some(ObjectId::from("1026_N_INT"));
    store.save_note(&remote, false).unwrap();
    store
        .save_note_sync_base(&NoteSyncBase::from_note(&remote, 10))
        .unwrap();

    remote.content = "<p>local1</p>".to_owned();
    store.save_note_revision(&remote, Some("5")).unwrap();
    let (item, rev) = store.peek_sync_head_with_revision(i64::MAX).unwrap().unwrap();
    let record = SyncConflictRecord {
        queue_id: item.id,
        info: ConflictInfo {
            note_id: remote.object_id.clone(),
            local_title: remote.title.clone(),
            local_content: remote.content.clone(),
            local_mtime: remote.mtime,
            server_title: "Remote".to_owned(),
            server_content: "<p>srv</p>".to_owned(),
            server_mtime: 20,
            server_ver: "6".to_owned(),
        },
        server_note: None,
        deleted_attachments: Vec::new(),
    };
    assert_eq!(
        store.mark_sync_conflict(item.id, rev, &record).unwrap(),
        ConflictMarkResult::Quarantined
    );

    let sc = Shortcut {
        ref_object_id: "1026_N_INT".to_owned(),
        category: "note".to_owned(),
        title: "Remote".to_owned(),
        owner: 1024,
        owner_name: "scott".to_owned(),
    };
    store.save_shortcut(&sc, true).unwrap();

    remote.content = "<p>local2</p>".to_owned();
    store.save_note_revision(&remote, Some("5")).unwrap();
    assert_eq!(store.sync_conflict_count().unwrap(), 0);
    let next = store.peek_sync_head_with_revision(i64::MAX).unwrap().unwrap();
    assert_eq!(next.0.id, item.id);
    assert_eq!(
        store.get_note(&remote.object_id).unwrap().content,
        "<p>local2</p>"
    );

    // Case 2: CreateNote -> SetShortcut -> DeleteNote(recycle=true) -> DeleteShortcut
    // must remove the queued SetShortcut instead of resurrecting it on sync.
    let local_note = make_note("n_local_sc", "1026_NB_INT", "Local", "<p>x</p>", "");
    store.save_note(&local_note, true).unwrap();
    store
        .save_shortcut(
            &Shortcut {
                ref_object_id: "n_local_sc".to_owned(),
                category: "note".to_owned(),
                title: "Local".to_owned(),
                owner: 1024,
                owner_name: "scott".to_owned(),
            },
            true,
        )
        .unwrap();
    store.delete_note(&local_note.object_id, false, true).unwrap();
    store.delete_shortcut("n_local_sc", true).unwrap();

    let queued = store.list_pending_sync().unwrap();
    assert!(
        !queued
            .iter()
            .any(|q| q.source_id.as_str() == "n_local_sc" && q.action == SyncActionKind::SetShortcut),
        "DeleteShortcut must remove queued SetShortcut for local note, got {queued:?}"
    );
}

#[test]
fn save_note_prefers_fresher_db_ver_over_stale_sync_base_ver() {
    let tmp = tempfile::tempdir().unwrap();
    let store = SqliteNoteStore::open(tmp.path().join("ver_prio.sqlite")).unwrap();
    let nb = make_notebook("1026_NB_VP", "Main");
    store.save_notebook(&nb, false).unwrap();

    let mut note = make_note("1026_N_VP", "1026_NB_VP", "T", "<p>v5</p>", "5");
    note.remote_object_id = Some(ObjectId::from("1026_N_VP"));
    store.save_note(&note, false).unwrap();
    store
        .save_note_sync_base(&NoteSyncBase::from_note(&note, 10))
        .unwrap();

    // Version history restore updates note.ver to "6" while leaving note_sync_base at "5".
    note.ver = "6".to_owned();
    note.content = "<p>restored v6</p>".to_owned();
    store.save_note(&note, false).unwrap();

    // Subsequent edit must keep ver "6", not rewind to stale base ver "5".
    let mut edited = note.clone();
    edited.content = "<p>edit after restore</p>".to_owned();
    let meta = store.save_note_revision_meta(&edited, Some("6")).unwrap();
    assert_eq!(meta.ver, "6");
    let persisted = store.get_note(&note.object_id).unwrap();
    assert_eq!(persisted.ver, "6");
    let (queued, _) = store.peek_sync_head_with_revision(i64::MAX).unwrap().unwrap();
    assert!(queued.payload_json.contains("\"ver\":\"6\""));
}

#[test]
fn partial_pull_commit_protects_pending_rows_and_never_prunes() {
    let tmp = tempfile::tempdir().unwrap();
    let store = SqliteNoteStore::open(tmp.path().join("partial.db")).unwrap();
    store.save_notebook(&make_notebook("1026_NB", "Local"), false).unwrap();
    store.save_notebook(&make_notebook("1026_GONE", "Unlisted"), false).unwrap();
    store
        .save_note(&make_note("1026_kept", "1026_NB", "Kept", "<p>k</p>", "1"), false)
        .unwrap();
    store
        .save_note(&make_note("1026_edit", "1026_NB", "Edit", "<p>mine</p>", "1"), true)
        .unwrap();

    let supported = store
        .apply_pull_notes_partial(
            &[make_notebook("1026_NB", "Remote")],
            &[
                make_note("1026_new", "1026_NB", "New", "<p>n</p>", "1"),
                make_note("1026_edit", "1026_NB", "Edit", "<p>theirs</p>", "2"),
            ],
            &[],
        )
        .unwrap();
    assert!(supported);
    assert!(store.get_note(&ObjectId::from("1026_kept")).is_ok());
    assert!(store.get_notebook(&ObjectId::from("1026_GONE")).unwrap().is_some());
    assert_eq!(
        store.get_notebook(&ObjectId::from("1026_NB")).unwrap().unwrap().title,
        "Remote"
    );
    assert_eq!(store.get_note(&ObjectId::from("1026_edit")).unwrap().content, "<p>mine</p>");
    assert!(store.get_note_sync_base(&ObjectId::from("1026_new")).unwrap().is_some());

    // A queued shortcut change on the same notebook must not hide its pending deletion.
    let shortcut = Shortcut {
        ref_object_id: "1026_NB".to_owned(),
        owner: 1024,
        owner_name: "scott".to_owned(),
        category: "notebook".to_owned(),
        title: "Remote".to_owned(),
    };
    store.save_shortcut(&shortcut, true).unwrap();
    NoteStore::delete_shortcut(&store, "1026_NB", "notebook", true).unwrap();
    store.delete_notebook(&ObjectId::from("1026_NB"), true).unwrap();
    assert!(
        store
            .pending_notebook_deletions()
            .unwrap()
            .contains(&ObjectId::from("1026_NB"))
    );
}
