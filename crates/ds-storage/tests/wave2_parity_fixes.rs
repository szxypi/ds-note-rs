//! Regression tests for Wave 2 storage parity fixes (ST-01..03, ST-06..13)
//! and SQLite WAL performance pragmas.

#![forbid(unsafe_code)]

use ds_storage::blob_store::FsBlobStore;
use ds_storage::sqlite_store::SqliteNoteStore;
use ds_types::{
    Attachment, BlobStore, Note, NoteStore, Notebook, ObjectId, OwnerInfo, PermissionLevel,
    SearchQuery, Shortcut, SmartNotebook, SyncActionKind, Tag, TagId, Todo, TodoPriority,
};
use std::collections::BTreeMap;
use std::sync::Arc;

fn make_note(id: &str, nb_id: &str, title: &str, content: &str) -> Note {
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
            uid: 7,
            display_name: "scott".to_owned(),
        },
        commit_msg: None,
        acl: None,
        perm: PermissionLevel::Rw,
        ver: "1".to_owned(),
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

#[test]
fn delete_and_restore_note_enqueue_sync_when_requested() {
    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("db.sqlite"))
        .unwrap()
        .with_blob_store(Arc::clone(&blobs));

    let note = make_note("note_del_1", "nb_1", "Delete Me", "<p>hi</p>");
    store.save_note(&note, false).unwrap();

    store.delete_note(&note.object_id, false, true).unwrap();
    store.restore_note(&note.object_id, true).unwrap();
    store.delete_note(&note.object_id, true, true).unwrap();

    let queue = store.list_pending_sync().unwrap();
    assert_eq!(queue.len(), 3);
    assert_eq!(queue[0].action, SyncActionKind::DeleteNote);
    assert!(queue[0].payload_json.contains("\"recycle\":true"));
    assert_eq!(queue[1].action, SyncActionKind::RestoreNote);
    assert_eq!(queue[2].action, SyncActionKind::DeleteNote);
    assert!(queue[2].payload_json.contains("\"recycle\":false"));
}

#[test]
fn remap_renames_blobs_updates_paths_and_rewrites_smart_queries() {
    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("db.sqlite"))
        .unwrap()
        .with_blob_store(Arc::clone(&blobs));

    let nb_local = ObjectId::from("nb_local_1");
    let nb_remote = ObjectId::from("1026_NB_1");
    let note_local = ObjectId::from("note_local_1");
    let note_remote = ObjectId::from("1026_NOTE_1");
    let file_local = ObjectId::from("file_local_1");
    let file_remote = ObjectId::from("1026_FILE_1");

    let mut note = make_note(note_local.as_str(), nb_local.as_str(), "Remap Blob", "<p>Body</p>");
    note.thumb_path = Some(blobs.put_thumb(&note_local, b"PNG1").unwrap());
    let att_path = blobs.put_attachment(&file_local, b"ATT1").unwrap();
    note.attachments.insert(
        file_local.as_str().to_owned(),
        Attachment {
            file_id: file_local.clone(),
            remote_file_id: None,
            parent_id: note_local.clone(),
            md5: "m".to_owned(),
            path: att_path,
            filename: "a.bin".to_owned(),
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
        },
    );
    store.save_note(&note, false).unwrap();

    store
        .save_smart_notebook(
            &SmartNotebook {
                object_id: ObjectId::from("sm_local_1"),
                remote_object_id: None,
                title: "Smart".to_owned(),
                owner: OwnerInfo::default(),
                acl: None,
                mtime: 1,
                ctime: 1,
                link_id: None,
                query: r#"{"parent_id":["nb_local_1"],"notebook_id":"nb_local_1"}"#.to_owned(),
                category: "smart".to_owned(),
                perm: PermissionLevel::Rw,
            },
            true,
        )
        .unwrap();

    store.remap_local_id(&nb_local, &nb_remote).unwrap();
    store.remap_local_id(&note_local, &note_remote).unwrap();
    store.remap_local_id(&file_local, &file_remote).unwrap();

    assert_eq!(blobs.get_note_content(&note_remote).unwrap(), b"<p>Body</p>");
    assert_eq!(blobs.get_thumb(&note_remote).unwrap(), b"PNG1");
    assert_eq!(blobs.get_attachment(&file_remote).unwrap(), b"ATT1");
    assert!(blobs.get_note_content(&note_local).is_err());
    assert!(blobs.get_attachment(&file_local).is_err());

    let migrated = store.get_note(&note_remote).unwrap();
    assert_eq!(migrated.thumb_path.as_deref(), Some("blobs/thumbs/1026_NOTE_1.png"));
    assert_eq!(
        migrated.attachments.get("1026_FILE_1").unwrap().path,
        "blobs/attachments/1026_FILE_1.bin"
    );

    let smarts = store.list_smart_notebooks().unwrap();
    assert!(!smarts[0].query.contains("nb_local_1"));
    assert!(smarts[0].query.contains("1026_NB_1"));
    let syncs = store.list_pending_sync().unwrap();
    assert!(!syncs[0].payload_json.contains("nb_local_1"));
    assert!(syncs[0].payload_json.contains("1026_NB_1"));
}

#[test]
fn save_note_prunes_removed_attachments_and_delete_notebook_cleans_children() {
    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("db.sqlite"))
        .unwrap()
        .with_blob_store(Arc::clone(&blobs));

    let nb = Notebook {
        object_id: ObjectId::from("nb_clean"),
        remote_object_id: None,
        title: "Clean NB".to_owned(),
        owner: OwnerInfo::default(),
        acl: None,
        ver: "1".to_owned(),
        mtime: 1,
        ctime: 1,
        preset: false,
        stack: None,
        archive: false,
        perm: PermissionLevel::Rw,
        items: 0,
    };
    store.save_notebook(&nb, false).unwrap();

    let mut note = make_note("note_c1", "nb_clean", "Attach Prune", "<p>x</p>");
    for fid in ["att_keep", "att_drop"] {
        let p = blobs.put_attachment(&ObjectId::from(fid), b"data").unwrap();
        note.attachments.insert(
            fid.to_owned(),
            Attachment {
                file_id: ObjectId::from(fid),
                remote_file_id: None,
                parent_id: note.object_id.clone(),
                md5: "m".to_owned(),
                path: p,
                filename: format!("{fid}.txt"),
                size: 4,
                width: 0,
                height: 0,
                mime_type: "text/plain".to_owned(),
                ctime: 1,
                ref_id: None,
                pdf_ref: None,
                url: None,
                progress: 100,
                encrypt: false,
                extra: None,
            },
        );
    }
    store.save_note(&note, false).unwrap();
    store
        .index_attachment_text(&ObjectId::from("att_drop"), &note.object_id, "m", "DropTokenUnique")
        .unwrap();

    // Remove att_drop and re-save
    note.attachments.remove("att_drop");
    store.save_note(&note, false).unwrap();
    assert!(blobs.get_attachment(&ObjectId::from("att_drop")).is_err());
    assert!(blobs.get_attachment(&ObjectId::from("att_keep")).is_ok());
    assert!(
        store
            .search_notes(&SearchQuery {
                keyword: "DropTokenUnique".to_owned(),
                ..SearchQuery::default()
            })
            .unwrap()
            .is_empty()
    );

    // Delete notebook -> removes child note, remaining attachment, and enqueues DeleteNotebook
    store.delete_notebook(&nb.object_id, true).unwrap();
    assert!(store.get_note(&note.object_id).is_err());
    assert!(blobs.get_note_content(&note.object_id).is_err());
    assert!(blobs.get_attachment(&ObjectId::from("att_keep")).is_err());
    assert_eq!(store.list_pending_sync().unwrap()[0].action, SyncActionKind::DeleteNotebook);
}

#[test]
fn new_trait_methods_tag_shortcut_todo_ver_and_pull_batch_work() {
    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("batch.db"))
        .unwrap()
        .with_blob_store(Arc::clone(&blobs));

    let tag = Tag {
        tag_id: TagId("work@7".to_owned()),
        category: "tag".to_owned(),
        title: "work".to_owned(),
        item_count: 0,
    };
    store.save_tag(&tag).unwrap();
    assert_eq!(store.list_tags().unwrap().len(), 1);
    store.delete_tag("work@7").unwrap();
    assert!(store.list_tags().unwrap().is_empty());

    let n1 = make_note("batch_n1", "nb_b", "Batch 1", "<p>one</p>");
    let n_prune = make_note("batch_prune", "nb_b", "Prune", "<p>gone</p>");
    store.save_note(&n_prune, false).unwrap();

    let sc = Shortcut {
        ref_object_id: "batch_n1".to_owned(),
        owner: 7,
        owner_name: "scott".to_owned(),
        category: "note".to_owned(),
        title: "Batch 1".to_owned(),
    };
    let td = Todo {
        object_id: ObjectId::from("td_b1"),
        remote_object_id: None,
        title: "Todo".to_owned(),
        done: false,
        due_date: None,
        priority: TodoPriority::Low,
        reminder_offset: None,
        note_id: None,
        new_add: false,
        star: false,
        parent_id: None,
        comment: String::new(),
        subtasks: Vec::new(),
    };

    store
        .apply_pull_snapshot_batch(
            &[],
            std::slice::from_ref(&n1),
            &[],
            &[sc],
            &[],
            &[td],
            std::slice::from_ref(&n_prune.object_id),
        )
        .unwrap();

    assert!(store.get_note(&n_prune.object_id).is_err());
    assert!(blobs.get_note_content(&n_prune.object_id).is_err());
    assert_eq!(blobs.get_note_content(&n1.object_id).unwrap(), b"<p>one</p>");

    store.update_note_remote_ver(&n1.object_id, "99").unwrap();
    assert_eq!(store.get_note(&n1.object_id).unwrap().ver, "99");

    <SqliteNoteStore as NoteStore>::delete_shortcut(&store, "batch_n1", "note", true).unwrap();
    <SqliteNoteStore as NoteStore>::delete_todo(&store, &ObjectId::from("td_b1"), true).unwrap();
    assert!(store.list_shortcuts().unwrap().is_empty());
    assert!(store.list_todos().unwrap().is_empty());
    assert_eq!(store.sync_queue_len().unwrap(), 2);
}

#[test]
fn clearing_note_content_removes_stale_html_blob_while_preserving_thumb() {
    let tmp = tempfile::tempdir().unwrap();
    let blobs = Arc::new(FsBlobStore::new(tmp.path()).unwrap());
    let store = SqliteNoteStore::open(tmp.path().join("clear_blob.db"))
        .unwrap()
        .with_blob_store(Arc::clone(&blobs));

    // 1. save_note: populate note content + thumb, then clear content with empty=false
    let mut note = make_note("note_clear_1", "nb_1", "Clear Test", "<p>old body</p>");
    blobs.put_thumb(&note.object_id, b"THUMB1").unwrap();
    store.save_note(&note, false).unwrap();
    assert_eq!(blobs.get_note_content(&note.object_id).unwrap(), b"<p>old body</p>");

    note.content.clear();
    note.empty = false;
    store.save_note(&note, false).unwrap();
    assert!(blobs.get_note_content(&note.object_id).is_err());
    assert_eq!(store.get_note(&note.object_id).unwrap().content, "");
    assert_eq!(blobs.get_thumb(&note.object_id).unwrap(), b"THUMB1");

    // 2. save_note_revision: populate then clear
    note.content = "<p>rev body</p>".to_owned();
    store.save_note_revision(&note, Some("1")).unwrap();
    assert_eq!(blobs.get_note_content(&note.object_id).unwrap(), b"<p>rev body</p>");

    note.content.clear();
    store.save_note_revision(&note, Some("2")).unwrap();
    assert!(blobs.get_note_content(&note.object_id).is_err());
    assert_eq!(store.get_note(&note.object_id).unwrap().content, "");
    assert_eq!(blobs.get_thumb(&note.object_id).unwrap(), b"THUMB1");

    // 3. apply_pull_snapshot_batch: populate then pull hydrated note with empty content
    note.content = "<p>pull body</p>".to_owned();
    store.save_note(&note, false).unwrap();
    assert_eq!(blobs.get_note_content(&note.object_id).unwrap(), b"<p>pull body</p>");

    note.content.clear();
    store
        .apply_pull_snapshot_batch(&[], std::slice::from_ref(&note), &[], &[], &[], &[], &[])
        .unwrap();
    assert!(blobs.get_note_content(&note.object_id).is_err());
    assert_eq!(store.get_note(&note.object_id).unwrap().content, "");
    assert_eq!(blobs.get_thumb(&note.object_id).unwrap(), b"THUMB1");
}
