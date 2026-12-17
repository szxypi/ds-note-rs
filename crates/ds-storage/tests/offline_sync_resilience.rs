//! L3 resilience tests for offline sync queue coalescing, local-only create/delete
//! cancellation, notebook delete cleanup, backoff reset, and pull-race protection.

#![forbid(unsafe_code)]

use ds_storage::blob_store::FsBlobStore;
use ds_storage::sqlite_store::SqliteNoteStore;
use ds_types::{
    Attachment, BlobStore, Note, NoteStore, Notebook, ObjectId, OwnerInfo, PermissionLevel,
    SyncActionKind, SyncQueueItem,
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
