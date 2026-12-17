//! Integration tests for transactional local-to-remote ID remapping,
//! `save_note_revision`, and hybrid keyring-fallback vault mode.

#![forbid(unsafe_code)]

use ds_storage::sqlite_store::SqliteNoteStore;
use ds_storage::vault::CredentialVault;
use ds_types::{
    Attachment, Note, NoteStore, ObjectId, OwnerInfo, PermissionLevel, SearchQuery, Shortcut,
    Todo, TodoPriority, VaultStore,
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
    assert!(pending_before[0].payload_json.contains("\"check_conflict\":true"));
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
    assert_eq!(store.list_shortcuts().unwrap()[0].ref_object_id, remote_note.as_str());
    assert_eq!(store.list_todos().unwrap()[0].note_id.as_ref(), Some(&remote_note));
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
