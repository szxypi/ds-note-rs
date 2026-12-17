//! Integration tests for read-only legacy import, Chromium LevelDB `Paths/`
//! resolution, `-1` todo sentinel filtering, subtask nesting, and `pdf_ref` extraction.

#![forbid(unsafe_code)]

use ds_storage::blob_store::FsBlobStore;
use ds_storage::legacy_import::{LegacySourcePaths, import_legacy_readonly};
use ds_storage::sqlite_store::SqliteNoteStore;
use ds_types::{BlobStore, NoteStore, ObjectId, Subtask, TodoPriority};
use rusqlite::Connection;
use std::fs;
use std::sync::Arc;

fn push_varint(out: &mut Vec<u8>, mut val: u64) {
    loop {
        let byte = (val & 0x7f) as u8;
        val >>= 7;
        if val == 0 {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
}

fn encode_pickle(parent_id: i64, data_path: &str, name: &str) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(&parent_id.to_le_bytes());
    for s in [data_path, name] {
        let bytes = s.as_bytes();
        payload.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        payload.extend_from_slice(bytes);
        while payload.len() % 4 != 0 {
            payload.push(0);
        }
    }
    payload.extend_from_slice(&0_i64.to_le_bytes());
    let mut out = (payload.len() as u32).to_le_bytes().to_vec();
    out.extend_from_slice(&payload);
    out
}

fn encode_block(entries: &[(Vec<u8>, Vec<u8>)]) -> Vec<u8> {
    let mut block = Vec::new();
    for (k, v) in entries {
        push_varint(&mut block, 0);
        push_varint(&mut block, k.len() as u64);
        push_varint(&mut block, v.len() as u64);
        block.extend_from_slice(k);
        block.extend_from_slice(v);
    }
    block.extend_from_slice(&0_u32.to_le_bytes());
    block.extend_from_slice(&1_u32.to_le_bytes());
    block
}

fn snappy_literal_compress(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    push_varint(&mut out, raw.len() as u64);
    if !raw.is_empty() {
        let len_minus_1 = raw.len() - 1;
        if len_minus_1 < 60 {
            out.push((len_minus_1 as u8) << 2);
        } else {
            out.push(61 << 2);
            out.extend_from_slice(&(len_minus_1 as u16).to_le_bytes());
        }
        out.extend_from_slice(raw);
    }
    out
}

fn build_sstable(entries: &[(String, u64, bool, Vec<u8>)]) -> Vec<u8> {
    let mut data_entries = Vec::new();
    for (k, seq, is_val, v) in entries {
        let mut ikey = k.as_bytes().to_vec();
        let trailer = (seq << 8) | u64::from(*is_val);
        ikey.extend_from_slice(&trailer.to_le_bytes());
        data_entries.push((ikey, v.clone()));
    }
    let data_block = snappy_literal_compress(&encode_block(&data_entries));
    let mut file = Vec::new();
    let data_off = file.len() as u64;
    let data_size = data_block.len() as u64;
    file.extend_from_slice(&data_block);
    file.push(1); // snappy
    file.extend_from_slice(&[0_u8; 4]); // crc trailer

    let mut handle = Vec::new();
    push_varint(&mut handle, data_off);
    push_varint(&mut handle, data_size);
    let idx_block = encode_block(&[(b"z".to_vec(), handle)]);
    let idx_off = file.len() as u64;
    let idx_size = idx_block.len() as u64;
    file.extend_from_slice(&idx_block);
    file.push(0); // uncompressed
    file.extend_from_slice(&[0_u8; 4]);

    let mut footer = Vec::new();
    push_varint(&mut footer, 0);
    push_varint(&mut footer, 0);
    push_varint(&mut footer, idx_off);
    push_varint(&mut footer, idx_size);
    footer.resize(40, 0);
    footer.extend_from_slice(&0xdb47_7524_8b80_fb57_u64.to_le_bytes());
    file.extend_from_slice(&footer);
    file
}

fn wrap_log_record(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    out.push(1); // FULL record
    out.extend_from_slice(payload);
    out
}

fn build_write_batch(seq: u64, ops: &[(bool, &str, &[u8])]) -> Vec<u8> {
    let mut batch = Vec::new();
    batch.extend_from_slice(&seq.to_le_bytes());
    batch.extend_from_slice(&(ops.len() as u32).to_le_bytes());
    for (is_val, key, val) in ops {
        batch.push(u8::from(*is_val));
        push_varint(&mut batch, key.len() as u64);
        batch.extend_from_slice(key.as_bytes());
        if *is_val {
            push_varint(&mut batch, val.len() as u64);
            batch.extend_from_slice(val);
        }
    }
    wrap_log_record(&batch)
}

#[test]
fn legacy_import_reads_synthetic_sqlite_and_fs_strictly_readonly() {
    let tmp = tempfile::tempdir().unwrap();
    let legacy_db = tmp.path().join("legacy_notestation.db");
    let legacy_fs = tmp.path().join("legacy_fs");
    fs::create_dir_all(legacy_fs.join("note/note_leg_1")).unwrap();
    fs::create_dir_all(legacy_fs.join("attachment")).unwrap();
    fs::write(legacy_fs.join("note/note_leg_1/content"), "<p>Legacy 群晖内容</p>").unwrap();
    fs::write(legacy_fs.join("note/note_leg_1/thumb.png"), b"PNGDATA").unwrap();
    fs::write(legacy_fs.join("attachment/file_leg_1"), b"ATTBYTES").unwrap();

    {
        let conn = Connection::open(&legacy_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE notebook (object_id TEXT PRIMARY KEY, remote_object_id TEXT, title TEXT NOT NULL, owner INTEGER, owner_name TEXT, acl TEXT, ver TEXT, mtime TIMESTAMP, ctime TIMESTAMP, preset INTEGER, stack TEXT, archive INTEGER, perm TEXT);
             CREATE TABLE note (object_id TEXT PRIMARY KEY, remote_object_id TEXT, source_url TEXT, latitude REAL, longitude REAL, location TEXT, title TEXT NOT NULL, thumb TEXT, thumb_path TEXT, thumb_url TEXT, brief TEXT, owner INTEGER, owner_name TEXT, commit_msg TEXT, acl TEXT, perm TEXT, ver TEXT, mtime TIMESTAMP, ctime TIMESTAMP, recycle INTEGER, encrypt INTEGER, token TEXT, individual_joined INTEGER, individual_shared INTEGER, archive INTEGER, empty INTEGER, parent_id TEXT NOT NULL);
             CREATE TABLE file (file_id TEXT PRIMARY KEY, remote_file_id TEXT, md5 TEXT, path TEXT, filename TEXT NOT NULL, size INTEGER, width INTEGER, height INTEGER, type TEXT, ctime TIMESTAMP, ref TEXT, url TEXT, progress INTEGER, parent_id TEXT NOT NULL, encrypt INTEGER, extra TEXT);
             CREATE TABLE tag (tag_id TEXT PRIMARY KEY, category TEXT, title TEXT NOT NULL);
             CREATE TABLE mapper_tag_note (tag_id TEXT NOT NULL, note_object_id TEXT NOT NULL);
             INSERT INTO notebook (object_id, title, mtime, ctime, preset) VALUES ('nb_leg_1', 'Legacy Notebook', '2025-01-02 03:04:05', 1700000000, 1);
             INSERT INTO note (object_id, title, brief, mtime, ctime, parent_id) VALUES ('note_leg_1', 'Legacy Note', 'brief', '2025-01-02 03:04:05', 1700000000, 'nb_leg_1');
             INSERT INTO file (file_id, md5, filename, size, type, ctime, parent_id) VALUES ('file_leg_1', 'abcd', 'hello.txt', 8, 'text/plain', 1700000000, 'note_leg_1');
             INSERT INTO tag (tag_id, category, title) VALUES ('archive@1', 'tag', 'archive');
             INSERT INTO mapper_tag_note (tag_id, note_object_id) VALUES ('archive@1', 'note_leg_1');",
        ).unwrap();
    }

    let target_dir = tmp.path().join("target");
    let target_blobs = Arc::new(FsBlobStore::new(&target_dir).unwrap());
    let target_store = SqliteNoteStore::open(target_dir.join("notes.db"))
        .unwrap()
        .with_blob_store(Arc::clone(&target_blobs));

    let report = import_legacy_readonly(
        &LegacySourcePaths {
            sqlite_db_path: legacy_db,
            fs_root_dir: Some(legacy_fs),
        },
        &target_store,
        &target_blobs,
    )
    .unwrap();

    assert_eq!(report.notebooks, 1);
    assert_eq!(report.notes, 1);
    assert_eq!(report.attachments, 1);
    assert_eq!(report.blobs_copied, 3);
    assert_eq!(target_store.sync_queue_len().unwrap(), 0);
    assert_eq!(
        target_blobs.get_attachment(&ObjectId::from("file_leg_1")).unwrap(),
        b"ATTBYTES"
    );
}

#[test]
fn legacy_import_reads_chromium_leveldb_paths_filters_sentinels_and_nests_subtasks() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join(".note_data");
    let p_dir = profile.join("File System/000/p");
    let paths_dir = p_dir.join("Paths");
    fs::create_dir_all(p_dir.join("00")).unwrap();
    fs::create_dir_all(&paths_dir).unwrap();

    fs::write(p_dir.join("00/00000004"), "<p>From LevelDB SSTable</p>").unwrap();
    fs::write(p_dir.join("00/00000005"), b"LDBPNG").unwrap();
    fs::write(p_dir.join("00/00000007"), b"LDBATT").unwrap();

    // SSTable 000002.ldb has directories & initial file records (Snappy-compressed)
    let sst = build_sstable(&[
        ("0".into(), 1, true, encode_pickle(0, "", "")),
        ("1".into(), 2, true, encode_pickle(0, "", "note")),
        ("2".into(), 3, true, encode_pickle(1, "", "note_ldb_1")),
        ("3".into(), 4, true, encode_pickle(0, "", "attachment")),
        ("4".into(), 5, true, encode_pickle(2, "00/00000004", "content")),
        ("5".into(), 6, true, encode_pickle(2, "00/00000005", "thumb.png")),
        ("99".into(), 7, true, encode_pickle(3, "00/00000099", "stale")),
    ]);
    fs::write(paths_dir.join("000002.ldb"), sst).unwrap();

    // WAL 000003.log adds attachment node 7 and deletes stale node 99
    let log_bytes = build_write_batch(
        10,
        &[
            (true, "7", &encode_pickle(3, "00/00000007", "file_ldb_1")),
            (false, "99", b""),
        ],
    );
    fs::write(paths_dir.join("000003.log"), log_bytes).unwrap();

    // MANIFEST-000001 registering SSTable 2 and log_number 3
    let mut manifest_rec = Vec::new();
    manifest_rec.push(2);
    push_varint(&mut manifest_rec, 3); // log_number = 3
    manifest_rec.push(7);
    push_varint(&mut manifest_rec, 0);
    push_varint(&mut manifest_rec, 2); // file 2
    push_varint(&mut manifest_rec, 100);
    push_varint(&mut manifest_rec, 1);
    manifest_rec.push(b'0');
    push_varint(&mut manifest_rec, 1);
    manifest_rec.push(b'9');
    fs::write(paths_dir.join("MANIFEST-000001"), wrap_log_record(&manifest_rec)).unwrap();
    fs::write(paths_dir.join("CURRENT"), "MANIFEST-000001\n").unwrap();

    let legacy_db = tmp.path().join("legacy.db");
    {
        let conn = Connection::open(&legacy_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE notebook (object_id TEXT PRIMARY KEY, remote_object_id TEXT, title TEXT NOT NULL, owner INTEGER, owner_name TEXT, acl TEXT, ver TEXT, mtime INTEGER, ctime INTEGER, preset INTEGER, stack TEXT, archive INTEGER, perm TEXT);
             CREATE TABLE note (object_id TEXT PRIMARY KEY, remote_object_id TEXT, source_url TEXT, latitude REAL, longitude REAL, location TEXT, title TEXT NOT NULL, thumb TEXT, thumb_path TEXT, thumb_url TEXT, brief TEXT, owner INTEGER, owner_name TEXT, commit_msg TEXT, acl TEXT, perm TEXT, ver TEXT, mtime INTEGER, ctime INTEGER, recycle INTEGER, encrypt INTEGER, token TEXT, individual_joined INTEGER, individual_shared INTEGER, archive INTEGER, empty INTEGER, parent_id TEXT NOT NULL);
             CREATE TABLE file (file_id TEXT PRIMARY KEY, remote_file_id TEXT, md5 TEXT, path TEXT, filename TEXT NOT NULL, size INTEGER, width INTEGER, height INTEGER, type TEXT, ctime INTEGER, ref TEXT, url TEXT, progress INTEGER, parent_id TEXT NOT NULL, encrypt INTEGER, extra TEXT);
             CREATE TABLE todo (object_id TEXT PRIMARY KEY, remote_object_id TEXT, title TEXT NOT NULL, done INTEGER, due_date INTEGER, priority INTEGER, reminder_offset INTEGER, note_id TEXT, new_add INTEGER, star INTEGER, parent_id TEXT, comment TEXT);
             INSERT INTO notebook (object_id, title) VALUES ('nb_1', 'NB');
             INSERT INTO note (object_id, title, parent_id) VALUES ('note_ldb_1', 'LDB Note', 'nb_1');
             INSERT INTO file (file_id, filename, size, type, parent_id, extra) VALUES ('file_ldb_1', 'doc.pdf', 6, 'application/pdf', 'note_ldb_1', '{\"pdf_ref\":\"pdf_ref_42\"}');
             INSERT INTO todo (object_id, title, done, due_date, priority, reminder_offset, note_id, parent_id) VALUES ('todo_p', 'Parent Task', 0, -1, -1, -1, '', '');
             INSERT INTO todo (object_id, title, done, due_date, priority, reminder_offset, note_id, parent_id) VALUES ('todo_c1', 'Child Subtask', 1, -1, -1, -1, '', 'todo_p');"
        ).unwrap();
    }

    let target_dir = tmp.path().join("out");
    let target_blobs = Arc::new(FsBlobStore::new(&target_dir).unwrap());
    let target_store = SqliteNoteStore::open(target_dir.join("notes.db"))
        .unwrap()
        .with_blob_store(Arc::clone(&target_blobs));

    let report = import_legacy_readonly(
        &LegacySourcePaths {
            sqlite_db_path: legacy_db,
            fs_root_dir: Some(profile),
        },
        &target_store,
        &target_blobs,
    )
    .unwrap();

    assert_eq!(report.notes, 1);
    assert_eq!(report.attachments, 1);
    assert_eq!(report.todos, 1);
    assert_eq!(report.blobs_copied, 3);

    let note = target_store.get_note(&ObjectId::from("note_ldb_1")).unwrap();
    assert_eq!(note.content, "<p>From LevelDB SSTable</p>");
    assert_eq!(target_blobs.get_thumb(&note.object_id).unwrap(), b"LDBPNG");
    assert_eq!(
        target_blobs.get_attachment(&ObjectId::from("file_ldb_1")).unwrap(),
        b"LDBATT"
    );
    assert_eq!(
        note.attachments.get("file_ldb_1").unwrap().pdf_ref.as_deref(),
        Some("pdf_ref_42")
    );

    let todos = target_store.list_todos().unwrap();
    assert_eq!(todos.len(), 1);
    assert_eq!(todos[0].due_date, None);
    assert_eq!(todos[0].priority, TodoPriority::None);
    assert_eq!(todos[0].reminder_offset, None);
    assert_eq!(todos[0].note_id, None);
    assert_eq!(
        todos[0].subtasks,
        vec![Subtask {
            id: "todo_c1".to_owned(),
            title: "Child Subtask".to_owned(),
            done: true,
        }]
    );
}

#[test]
fn legacy_import_rejects_manifest_escape() {
    let tmp = tempfile::tempdir().unwrap();
    let profile = tmp.path().join(".note_data");
    let p_dir = profile.join("File System/000/p");
    let paths_dir = p_dir.join("Paths");
    fs::create_dir_all(p_dir.join("00")).unwrap();
    fs::create_dir_all(&paths_dir).unwrap();
    fs::write(p_dir.join("00/00000004"), "<p>Escaped</p>").unwrap();

    // Put a valid SSTable + external manifest outside Paths/ and point CURRENT to it via absolute path.
    let sst = build_sstable(&[
        ("0".into(), 1, true, encode_pickle(0, "", "")),
        ("1".into(), 2, true, encode_pickle(0, "", "note")),
        ("2".into(), 3, true, encode_pickle(1, "", "n_esc")),
        ("4".into(), 4, true, encode_pickle(2, "00/00000004", "content")),
    ]);
    // Write SSTable 2 ONLY in Paths/, but keep SSTable 2 deleted in an empty internal manifest
    // vs an external manifest that enables SSTable 2.
    fs::write(paths_dir.join("000002.ldb"), sst).unwrap();
    // Place an external manifest outside Paths/ that lists SSTable 2.
    let mut ext_manifest = Vec::new();
    ext_manifest.push(7);
    push_varint(&mut ext_manifest, 0);
    push_varint(&mut ext_manifest, 2);
    push_varint(&mut ext_manifest, 100);
    push_varint(&mut ext_manifest, 1);
    ext_manifest.push(b'0');
    push_varint(&mut ext_manifest, 1);
    ext_manifest.push(b'9');
    let outside_manifest = tmp.path().join("outside_manifest");
    fs::write(&outside_manifest, wrap_log_record(&ext_manifest)).unwrap();
    // Also place an internal SSTable 99 with no records; if CURRENT escaping is blocked,
    // read_manifest_state returns None and falls back to all SSTables, wait — instead write
    // a manifest outside Paths/ that *excludes* SSTable 2 (lists only SSTable 99), so if
    // CURRENT escapes Paths/ to read outside_manifest, SSTable 2 is filtered out and content is missing!
    let mut filter_manifest = Vec::new();
    filter_manifest.push(7);
    push_varint(&mut filter_manifest, 0);
    push_varint(&mut filter_manifest, 99);
    push_varint(&mut filter_manifest, 100);
    push_varint(&mut filter_manifest, 1);
    filter_manifest.push(b'0');
    push_varint(&mut filter_manifest, 1);
    filter_manifest.push(b'9');
    fs::write(&outside_manifest, wrap_log_record(&filter_manifest)).unwrap();
    fs::write(paths_dir.join("CURRENT"), format!("{}\n", outside_manifest.display())).unwrap();

    let legacy_db = tmp.path().join("legacy_todos.db");
    {
        let conn = Connection::open(&legacy_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE notebook (object_id TEXT PRIMARY KEY, remote_object_id TEXT, title TEXT NOT NULL, owner INTEGER, owner_name TEXT, acl TEXT, ver TEXT, mtime INTEGER, ctime INTEGER, preset INTEGER, stack TEXT, archive INTEGER, perm TEXT);
             CREATE TABLE note (object_id TEXT PRIMARY KEY, remote_object_id TEXT, source_url TEXT, latitude REAL, longitude REAL, location TEXT, title TEXT NOT NULL, thumb TEXT, thumb_path TEXT, thumb_url TEXT, brief TEXT, owner INTEGER, owner_name TEXT, commit_msg TEXT, acl TEXT, perm TEXT, ver TEXT, mtime INTEGER, ctime INTEGER, recycle INTEGER, encrypt INTEGER, token TEXT, individual_joined INTEGER, individual_shared INTEGER, archive INTEGER, empty INTEGER, parent_id TEXT NOT NULL);
             CREATE TABLE todo (object_id TEXT PRIMARY KEY, remote_object_id TEXT, title TEXT NOT NULL, done INTEGER, due_date INTEGER, priority INTEGER, reminder_offset INTEGER, note_id TEXT, new_add INTEGER, star INTEGER, parent_id TEXT, comment TEXT);
             INSERT INTO notebook (object_id, title) VALUES ('nb_1', 'NB');
             INSERT INTO note (object_id, title, parent_id) VALUES ('n_esc', 'Esc', 'nb_1');
             INSERT INTO todo (object_id, title, done, parent_id) VALUES ('t_root', 'Root', 0, '');
             INSERT INTO todo (object_id, title, done, parent_id) VALUES ('t_mid', 'Mid', 0, 't_root');
             INSERT INTO todo (object_id, title, done, parent_id) VALUES ('t_leaf', 'Leaf', 1, 't_mid');
             INSERT INTO todo (object_id, title, done, parent_id) VALUES ('cyc_a', 'Cycle A', 0, 'cyc_b');
             INSERT INTO todo (object_id, title, done, parent_id) VALUES ('cyc_b', 'Cycle B', 1, 'cyc_a');"
        ).unwrap();
    }

    let target_dir = tmp.path().join("out");
    let target_blobs = Arc::new(FsBlobStore::new(&target_dir).unwrap());
    let target_store = SqliteNoteStore::open(target_dir.join("notes.db"))
        .unwrap()
        .with_blob_store(Arc::clone(&target_blobs));

    let _report = import_legacy_readonly(
        &LegacySourcePaths {
            sqlite_db_path: legacy_db,
            fs_root_dir: Some(profile),
        },
        &target_store,
        &target_blobs,
    )
    .unwrap();

    // If CURRENT escaping was rejected, read_manifest_state returned None and 000002.ldb was read.
    assert_eq!(
        target_store.get_note(&ObjectId::from("n_esc")).unwrap().content,
        "<p>Escaped</p>",
        "CURRENT must not escape Paths/ via absolute path"
    );
}

#[test]
fn legacy_import_preserves_deep_and_cyclic_todos() {
    let tmp = tempfile::tempdir().unwrap();
    let legacy_db = tmp.path().join("legacy_todos_only.db");
    {
        let conn = Connection::open(&legacy_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE notebook (object_id TEXT PRIMARY KEY, remote_object_id TEXT, title TEXT NOT NULL, owner INTEGER, owner_name TEXT, acl TEXT, ver TEXT, mtime INTEGER, ctime INTEGER, preset INTEGER, stack TEXT, archive INTEGER, perm TEXT);
             CREATE TABLE todo (object_id TEXT PRIMARY KEY, remote_object_id TEXT, title TEXT NOT NULL, done INTEGER, due_date INTEGER, priority INTEGER, reminder_offset INTEGER, note_id TEXT, new_add INTEGER, star INTEGER, parent_id TEXT, comment TEXT);
             INSERT INTO todo (object_id, title, done, parent_id) VALUES ('t_root', 'Root', 0, '');
             INSERT INTO todo (object_id, title, done, parent_id) VALUES ('t_mid', 'Mid', 0, 't_root');
             INSERT INTO todo (object_id, title, done, parent_id) VALUES ('t_leaf', 'Leaf', 1, 't_mid');
             INSERT INTO todo (object_id, title, done, parent_id) VALUES ('cyc_a', 'Cycle A', 0, 'cyc_b');
             INSERT INTO todo (object_id, title, done, parent_id) VALUES ('cyc_b', 'Cycle B', 1, 'cyc_a');"
        ).unwrap();
    }

    let target_dir = tmp.path().join("out");
    let target_blobs = Arc::new(FsBlobStore::new(&target_dir).unwrap());
    let target_store = SqliteNoteStore::open(target_dir.join("notes.db"))
        .unwrap()
        .with_blob_store(Arc::clone(&target_blobs));

    let report = import_legacy_readonly(
        &LegacySourcePaths {
            sqlite_db_path: legacy_db,
            fs_root_dir: None,
        },
        &target_store,
        &target_blobs,
    )
    .unwrap();

    // Neither deep-nested t_leaf nor cyclic cyc_a/cyc_b may be silently dropped.
    assert_eq!(report.todos, 2);
    let todos = target_store.list_todos().unwrap();
    assert_eq!(todos.len(), 2);
    let root = todos.iter().find(|t| t.object_id.as_str() == "t_root").unwrap();
    assert_eq!(root.subtasks.len(), 2);
    assert!(root.subtasks.iter().any(|s| s.id == "t_mid"));
    assert!(root.subtasks.iter().any(|s| s.id == "t_leaf"));
    let cyc_root = todos.iter().find(|t| t.object_id.as_str() == "cyc_a" || t.object_id.as_str() == "cyc_b").unwrap();
    assert_eq!(cyc_root.subtasks.len(), 1);
}
