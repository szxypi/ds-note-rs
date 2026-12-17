//! Integration and round-trip property tests for `.nsx` archives and Markdown/HTML export.

#![forbid(unsafe_code)]

use ds_core::crypto::{encrypt_note_html, encrypt_openssl_salted_with_salt, is_encrypted_attachment_blob};
use ds_core::export::{
    note_to_markdown, note_to_standalone_html, try_note_to_markdown, try_note_to_standalone_html,
};
use ds_core::md5::md5_hex;
use ds_core::nsx::{NsxExportBundle, SEVEN_Z_MAGIC, export_nsx, import_nsx, sanitize_nsx_id};
use ds_types::{
    Attachment, Note, Notebook, NsxError, ObjectId, OwnerInfo, PermissionLevel, StorageError,
    Subtask, Todo, TodoPriority,
};
use proptest::prelude::*;
use std::collections::BTreeMap;
use std::io::Cursor;

#[test]
fn standalone_html_inlines_images_and_escapes_title() {
    let note = Note {
        object_id: ObjectId::from("n1"),
        remote_object_id: None,
        parent_id: ObjectId::from("nb1"),
        title: "Plan <Q1>".into(),
        brief: String::new(),
        content: r#"<div><img class="syno-notestation-image-object" src="transparent.gif" ref="img1" /></div>"#.into(),
        thumb: None, thumb_path: None, thumb_url: None, source_url: None,
        latitude: None, longitude: None, location: None,
        owner: OwnerInfo::default(), commit_msg: None, acl: None,
        perm: PermissionLevel::Rw, ver: "1".into(), mtime: 1_700_000_000, ctime: 1_700_000_000,
        recycle: false, encrypt: false, token: None, individual_joined: false,
        individual_shared: false, archive: false, empty: false,
        tags: vec!["tagA".into()], attachments: BTreeMap::new(),
    };
    let mut blobs = BTreeMap::new();
    blobs.insert("img1".to_owned(), ("image/png".to_owned(), vec![1, 2, 3]));
    let html = note_to_standalone_html(&note, &blobs);
    assert!(html.contains("Plan &lt;Q1&gt;"));
    assert!(html.contains("data:image/png;base64,AQID"));
}

#[test]
fn markdown_has_yaml_frontmatter_and_encrypted_notes_are_guarded() {
    let locked = Note {
        object_id: ObjectId::from("n_enc"),
        remote_object_id: None,
        parent_id: ObjectId::from("nb1"),
        title: "Secret".into(),
        brief: String::new(),
        content: "U2FsdGVkX1+abc123ciphertext".into(),
        thumb: None, thumb_path: None, thumb_url: None, source_url: None,
        latitude: None, longitude: None, location: None,
        owner: OwnerInfo::default(), commit_msg: None, acl: None,
        perm: PermissionLevel::Rw, ver: "1".into(), mtime: 1_700_000_000, ctime: 1_700_000_000,
        recycle: false, encrypt: true, token: None, individual_joined: false,
        individual_shared: false, archive: false, empty: false,
        tags: vec!["priv".into()], attachments: BTreeMap::new(),
    };
    let md = note_to_markdown(&locked);
    assert!(md.starts_with("---\ntitle: \"Secret\"\n"));
    assert!(md.contains("tags: [\"priv\"]"));
    assert!(!md.contains("U2FsdGVkX1"));
    let html = note_to_standalone_html(&locked, &BTreeMap::new());
    assert!(!html.contains("U2FsdGVkX1"));
    assert!(html.contains("Encrypted note"));
    assert!(try_note_to_markdown(&locked).is_err());
    assert!(try_note_to_standalone_html(&locked, &BTreeMap::new()).is_err());
}

#[test]
fn rejects_7z_magic_and_handles_missing_blobs() {
    let mut bad = SEVEN_Z_MAGIC.to_vec();
    bad.extend_from_slice(&[0u8; 32]);
    let err = import_nsx(Cursor::new(bad)).unwrap_err();
    assert!(matches!(err, NsxError::InvalidArchive(_)));

    let nb_id = ObjectId::from("nb/1");
    let note_id = ObjectId::from("note/1");
    let file_id = ObjectId::from("file_missing");
    let mut attachments = BTreeMap::new();
    attachments.insert(
        "a1".to_owned(),
        Attachment {
            file_id,
            remote_file_id: None,
            parent_id: note_id.clone(),
            md5: String::new(),
            path: String::new(),
            filename: "missing.png".to_owned(),
            size: 10,
            width: 10,
            height: 10,
            mime_type: "image/png".to_owned(),
            ctime: 1,
            ref_id: None,
            pdf_ref: None,
            url: None,
            progress: 0,
            encrypt: false,
            extra: None,
        },
    );
    let bundle = NsxExportBundle {
        notebooks: vec![Notebook {
            object_id: nb_id.clone(), remote_object_id: None, title: "Work".to_owned(),
            owner: OwnerInfo::default(), acl: None, ver: "1".to_owned(), mtime: 100, ctime: 100,
            preset: true, stack: None, archive: false, perm: PermissionLevel::Rw, items: 1,
        }],
        notes: vec![Note {
            object_id: note_id, remote_object_id: None, parent_id: nb_id, title: "Locked".to_owned(),
            brief: String::new(), content: encrypt_note_html("<div>Secret</div>", "pw").unwrap(),
            thumb: None, thumb_path: None, thumb_url: None, source_url: None,
            latitude: None, longitude: None, location: None, owner: OwnerInfo::default(),
            commit_msg: None, acl: None, perm: PermissionLevel::Rw, ver: "1".to_owned(),
            mtime: 100, ctime: 100, recycle: false, encrypt: true, token: None,
            individual_joined: false, individual_shared: false, archive: false, empty: false,
            tags: vec!["tag1".to_owned()], attachments,
        }],
        todos: Vec::new(),
    };

    let mut cursor = Cursor::new(Vec::new());
    let stats = export_nsx(
        &mut cursor,
        &bundle,
        &|_| Err(StorageError::NotFound("gone".into())),
        &mut |_| Some("pw".to_owned()),
    )
    .unwrap();
    assert_eq!(stats.notebooks, 1);
    assert_eq!(stats.notes, 1);
    assert_eq!(stats.skipped_missing_blobs, 1);

    cursor.set_position(0);
    let imported = import_nsx(cursor).unwrap();
    assert_eq!(imported.notebooks.len(), 1);
    assert_eq!(imported.notes[0].content, "<div>Secret</div>");
    assert!(!imported.notes[0].encrypt);
}

#[test]
fn remaps_links_todos_subtasks_and_file_blobs() {
    let nb_id = ObjectId::from("nb_orig");
    let n1_id = ObjectId::from("note_orig_1");
    let n2_id = ObjectId::from("note_orig_2");
    let f1_id = ObjectId::from("file_orig_1");
    let todo_parent_id = ObjectId::from("todo_orig_1");
    let todo_child_id = ObjectId::from("todo_orig_2");

    let mut atts = BTreeMap::new();
    atts.insert(
        "a1".into(),
        Attachment {
            file_id: f1_id,
            remote_file_id: None,
            parent_id: n1_id.clone(),
            md5: md5_hex(b"hello-blob"),
            path: String::new(),
            filename: "pic.png".into(),
            size: 10,
            width: 1,
            height: 1,
            mime_type: "image/png".into(),
            ctime: 1,
            ref_id: Some("r1".into()),
            pdf_ref: None,
            url: None,
            progress: 0,
            encrypt: false,
            extra: None,
        },
    );
    let bundle = NsxExportBundle {
        notebooks: vec![Notebook {
            object_id: nb_id.clone(), remote_object_id: None, title: "NB".into(),
            owner: OwnerInfo::default(), acl: None, ver: "1".into(), mtime: 1, ctime: 1,
            preset: false, stack: None, archive: false, perm: PermissionLevel::Rw, items: 2,
        }],
        notes: vec![
            Note {
                object_id: n1_id.clone(), remote_object_id: None, parent_id: nb_id.clone(),
                title: "N1".into(), brief: String::new(),
                content: r#"<a href="notestation://remote/self/note_orig_2">Link</a>"#.into(),
                thumb: None, thumb_path: None, thumb_url: None, source_url: None,
                latitude: None, longitude: None, location: None, owner: OwnerInfo::default(),
                commit_msg: None, acl: None, perm: PermissionLevel::Rw, ver: "1".into(),
                mtime: 1, ctime: 1, recycle: false, encrypt: false, token: None,
                individual_joined: false, individual_shared: false, archive: false, empty: false,
                tags: vec![], attachments: atts,
            },
            Note {
                object_id: n2_id, remote_object_id: None, parent_id: nb_id,
                title: "N2".into(), brief: String::new(), content: "<div>Target</div>".into(),
                thumb: None, thumb_path: None, thumb_url: None, source_url: None,
                latitude: None, longitude: None, location: None, owner: OwnerInfo::default(),
                commit_msg: None, acl: None, perm: PermissionLevel::Rw, ver: "1".into(),
                mtime: 1, ctime: 1, recycle: false, encrypt: false, token: None,
                individual_joined: false, individual_shared: false, archive: false, empty: false,
                tags: vec![], attachments: BTreeMap::new(),
            },
        ],
        todos: vec![
            Todo {
                object_id: todo_parent_id, remote_object_id: None, title: "Parent".into(),
                done: false, due_date: None, priority: TodoPriority::High, reminder_offset: None,
                note_id: Some(n1_id), new_add: false, star: true, parent_id: None,
                comment: String::new(),
                subtasks: vec![Subtask { id: "s1".into(), title: "Sub 1".into(), done: true }],
            },
            Todo {
                object_id: todo_child_id, remote_object_id: None, title: "Child".into(),
                done: false, due_date: None, priority: TodoPriority::None, reminder_offset: None,
                note_id: None, new_add: false, star: false,
                parent_id: Some("todo_orig_1".into()), comment: String::new(), subtasks: vec![],
            },
        ],
    };

    let mut cur = Cursor::new(Vec::new());
    export_nsx(&mut cur, &bundle, &|_| Ok(b"hello-blob".to_vec()), &mut |_| None).unwrap();
    cur.set_position(0);
    let imp = import_nsx(cur).unwrap();
    let new_n1 = imp.note_id_map.get("note_orig_1").unwrap();
    let new_n2 = imp.note_id_map.get("note_orig_2").unwrap();
    assert!(imp.notes[0].content.contains(&format!("notestation://local/self/{}", new_n2.as_str())));
    let att = imp.notes[0].attachments.get("a1").unwrap();
    assert_eq!(imp.file_blobs.get(&att.file_id).map(Vec::as_slice), Some(b"hello-blob".as_slice()));
    assert_eq!(imp.todos[0].note_id.as_ref(), Some(new_n1));
    assert_eq!(imp.todos[0].subtasks.len(), 1);
    assert_eq!(imp.todos[0].subtasks[0].title, "Sub 1");
    let new_t1 = imp.todo_id_map.get("todo_orig_1").unwrap();
    assert_eq!(imp.todos[1].parent_id.as_deref(), Some(new_t1.as_str()));
}

proptest! {
    #[test]
    fn fuzz_nsx_roundtrip(title in "[a-zA-Z0-9 _-]{1,40}", body in "[a-zA-Z0-9 ]{0,120}", payload in proptest::collection::vec(any::<u8>(), 1..256)) {
        let nb_id = ObjectId::from("nb_test");
        let note_id = ObjectId::from("note_test");
        let file_id = ObjectId::from("file_test");
        let mut attachments = BTreeMap::new();
        attachments.insert("k".to_owned(), Attachment {
            file_id,
            remote_file_id: None,
            parent_id: note_id.clone(),
            md5: md5_hex(&payload),
            path: String::new(),
            filename: "bin.dat".to_owned(),
            size: payload.len() as u64,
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
        });
        let bundle = NsxExportBundle {
            notebooks: vec![Notebook {
                object_id: nb_id.clone(),
                remote_object_id: None,
                title: title.clone(),
                owner: OwnerInfo::default(),
                acl: None,
                ver: "1".to_owned(),
                mtime: 10,
                ctime: 10,
                preset: false,
                stack: None,
                archive: false,
                perm: PermissionLevel::Rw,
                items: 1,
            }],
            notes: vec![Note {
                object_id: note_id,
                remote_object_id: None,
                parent_id: nb_id,
                title: title.clone(),
                brief: String::new(),
                content: format!("<div>{body}</div>"),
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
                ver: "1".to_owned(),
                mtime: 10,
                ctime: 10,
                recycle: false,
                encrypt: false,
                token: None,
                individual_joined: false,
                individual_shared: false,
                archive: false,
                empty: false,
                tags: vec![],
                attachments,
            }],
            todos: vec![],
        };
        let mut buf = Cursor::new(Vec::new());
        export_nsx(&mut buf, &bundle, &|_| Ok(payload.clone()), &mut |_| None).unwrap();
        buf.set_position(0);
        let imported = import_nsx(buf).unwrap();
        prop_assert_eq!(imported.notes.len(), 1);
        prop_assert_eq!(&imported.notes[0].title, &title);
        let blob_name = format!("file_{}", md5_hex(&payload));
        prop_assert_eq!(imported.blobs.get(&blob_name), Some(&payload));
    }
}

#[test]
fn import_nsx_rejects_oversized_zip_bomb_entry() {
    use std::io::Write as _;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    let big_payload = vec![0u8; 129 * 1024 * 1024];
    let digest = md5_hex(&big_payload);
    let note_json = serde_json::json!({
        "category": "note",
        "parent_id": "nb1",
        "title": "Bomb",
        "mtime": 1,
        "ctime": 1,
        "encrypt": false,
        "content": "<div>x</div>",
        "attachment": {
            "a1": {
                "md5": digest,
                "name": "bomb.bin",
                "size": big_payload.len(),
                "type": "application/octet-stream"
            }
        }
    });

    let mut buf = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("config.json", opts).unwrap();
        zip.write_all(br#"{"notebook":[],"note":["n1"],"todo":[]}"#).unwrap();
        zip.start_file("n1", opts).unwrap();
        zip.write_all(note_json.to_string().as_bytes()).unwrap();
        zip.start_file(format!("file_{digest}"), opts).unwrap();
        zip.write_all(&big_payload).unwrap();
        zip.finish().unwrap();
    }
    buf.set_position(0);
    let err = import_nsx(buf).unwrap_err();
    assert!(matches!(err, NsxError::InvalidArchive(_)));
}

#[test]
fn nsx_sanitizes_ids_and_sets_blob_store_attachment_path() {
    use std::io::Write as _;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    let cleaned = sanitize_nsx_id("../a\\b\x00\nc");
    assert!(!cleaned.contains('/'));
    assert!(!cleaned.contains('\\'));
    assert!(!cleaned.contains(".."));
    assert!(!cleaned.contains('\0'));
    assert!(!cleaned.contains('\n'));

    let payload = b"ok-bytes";
    let digest = md5_hex(payload);
    let note_json = serde_json::json!({
        "category": "note",
        "parent_id": "nb1",
        "title": "N",
        "mtime": 1,
        "ctime": 1,
        "encrypt": false,
        "content": "<div>ok</div>",
        "attachment": {
            "a1": {
                "md5": digest,
                "name": "ok.bin",
                "size": payload.len(),
                "type": "application/octet-stream"
            },
            "evil": {
                "md5": "../../evil\\md5",
                "name": "evil.bin",
                "size": payload.len(),
                "type": "application/octet-stream"
            }
        }
    });
    let mut buf = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("config.json", opts).unwrap();
        zip.write_all(br#"{"notebook":[],"note":["n1"],"todo":[]}"#).unwrap();
        zip.start_file("n1", opts).unwrap();
        zip.write_all(note_json.to_string().as_bytes()).unwrap();
        zip.start_file(format!("file_{digest}"), opts).unwrap();
        zip.write_all(payload).unwrap();
        zip.start_file("file_../../evil\\md5", opts).unwrap();
        zip.write_all(payload).unwrap();
        zip.finish().unwrap();
    }
    buf.set_position(0);
    let imp = import_nsx(buf).unwrap();
    let ok_att = imp.notes[0].attachments.get("a1").unwrap();
    assert_eq!(ok_att.path, format!("blobs/attachments/{}.bin", ok_att.file_id));
    for key in imp.blobs.keys() {
        assert!(!key.contains(".."), "unsafe blob key: {key}");
        assert!(!key.contains('/'), "unsafe blob key: {key}");
        assert!(!key.contains('\\'), "unsafe blob key: {key}");
    }
}

#[test]
fn export_nsx_decrypts_encrypted_attachments_alongside_note_body() {
    let note_id = ObjectId::from("note_enc_att");
    let nb_id = ObjectId::from("nb1");
    let file_id = ObjectId::from("file_enc_1");
    let plain_att = b"plain-png-bytes";
    let enc_att_b64 = encrypt_openssl_salted_with_salt(plain_att, "pw", *b"12345678").unwrap();
    let mut atts = BTreeMap::new();
    atts.insert(
        "a1".to_owned(),
        Attachment {
            file_id: file_id.clone(),
            remote_file_id: None,
            parent_id: note_id.clone(),
            md5: md5_hex(plain_att),
            path: format!("blobs/attachments/{file_id}.bin"),
            filename: "secret.png".to_owned(),
            size: plain_att.len() as u64,
            width: 10,
            height: 10,
            mime_type: "image/png".to_owned(),
            ctime: 1,
            ref_id: Some("r1".into()),
            pdf_ref: None,
            url: None,
            progress: 100,
            encrypt: true,
            extra: None,
        },
    );
    let bundle = NsxExportBundle {
        notebooks: vec![Notebook {
            object_id: nb_id.clone(),
            remote_object_id: None,
            title: "NB".into(),
            owner: OwnerInfo::default(),
            acl: None,
            ver: "1".into(),
            mtime: 1,
            ctime: 1,
            preset: false,
            stack: None,
            archive: false,
            perm: PermissionLevel::Rw,
            items: 1,
        }],
        notes: vec![Note {
            object_id: note_id,
            remote_object_id: None,
            parent_id: nb_id,
            title: "Secret".into(),
            brief: String::new(),
            content: encrypt_note_html("<div>Secret</div>", "pw").unwrap(),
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
            mtime: 1,
            ctime: 1,
            recycle: false,
            encrypt: true,
            token: None,
            individual_joined: false,
            individual_shared: false,
            archive: false,
            empty: false,
            tags: vec![],
            attachments: atts,
        }],
        todos: vec![],
    };

    let mut cur = Cursor::new(Vec::new());
    export_nsx(
        &mut cur,
        &bundle,
        &|_| Ok(enc_att_b64.as_bytes().to_vec()),
        &mut |_| Some("pw".to_owned()),
    )
    .unwrap();
    cur.set_position(0);
    let imported = import_nsx(cur).unwrap();
    let imp_att = imported.notes[0].attachments.get("a1").unwrap();
    let exported_bytes = imported.file_blobs.get(&imp_att.file_id).unwrap();
    assert!(!is_encrypted_attachment_blob(exported_bytes));
    assert_eq!(exported_bytes.as_slice(), plain_att);
}

#[test]
fn note_to_markdown_escapes_newlines_and_control_chars_in_yaml_frontmatter() {
    let note = Note {
        object_id: ObjectId::from("n_yaml"),
        remote_object_id: None,
        parent_id: ObjectId::from("nb1"),
        title: "Line1\ninjected: true\r\t\"q\"".into(),
        brief: String::new(),
        content: "<div>Body</div>".into(),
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
        mtime: 1_700_000_000,
        ctime: 1_700_000_000,
        recycle: false,
        encrypt: false,
        token: None,
        individual_joined: false,
        individual_shared: false,
        archive: false,
        empty: false,
        tags: vec!["tag1\ninjected_tag: 1".into()],
        attachments: BTreeMap::new(),
    };
    let md = note_to_markdown(&note);
    let fm_end = md.strip_prefix("---\n").unwrap().find("\n---\n").unwrap();
    let fm = &md.strip_prefix("---\n").unwrap()[..fm_end];
    assert_eq!(fm.lines().count(), 4, "unexpected frontmatter lines:\n{fm}");
    assert!(fm.contains(r#"title: "Line1\ninjected: true\r\t\"q\"""#));
    assert!(fm.contains(r#"tags: ["tag1\ninjected_tag: 1"]"#));
}

#[test]
fn export_hardens_html_csp_svg_mime_and_markdown_escapes() {
    let note = Note {
        object_id: ObjectId::from("n_sec"),
        remote_object_id: None,
        parent_id: ObjectId::from("nb1"),
        title: "Title\nInjected".into(),
        brief: String::new(),
        content: concat!(
            r#"<div><script>alert(1)</script><p>&lt;script&gt;x&lt;/script&gt;</p>"#,
            r#"<img class="syno-notestation-image-object" ref="r_svg" />"#,
            r#"<img class="syno-notestation-image-object" ref="r_enc" />"#,
            r#"<pre><code>```
injected</code></pre></div>"#
        ).into(),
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
        mtime: 1_700_000_000,
        ctime: 1_700_000_000,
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
    let mut blobs = BTreeMap::new();
    blobs.insert("r_svg".to_owned(), ("image/svg+xml".to_owned(), b"<svg></svg>".to_vec()));
    blobs.insert("r_enc".to_owned(), ("image/png".to_owned(), b"Salted__12345678ciphertext".to_vec()));

    let html = note_to_standalone_html(&note, &blobs);
    assert!(html.contains("Content-Security-Policy"));
    assert!(!html.contains("image/svg+xml"));
    assert!(!html.contains("Salted__"));

    let md = note_to_markdown(&note);
    assert!(md.contains("# Title Injected"));
    assert!(md.contains("&lt;script&gt;x&lt;/script&gt;"));
    assert!(md.contains("````\n"));
}

#[test]
fn import_nsx_rejects_zip_reference_amplification_and_sanitizes_html() {
    use std::io::Write as _;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    let chunk = vec![0xAAu8; 4 * 1024 * 1024];
    let digest = md5_hex(&chunk);
    let mut atts = serde_json::Map::new();
    for i in 0..140 {
        atts.insert(
            format!("a{i}"),
            serde_json::json!({
                "md5": digest,
                "name": "../../evil.png",
                "size": 1,
                "type": "image/png"
            }),
        );
    }
    let note_json = serde_json::json!({
        "category": "note",
        "parent_id": "../bad",
        "title": "RefBomb",
        "mtime": 1,
        "ctime": 1,
        "encrypt": false,
        "content": "<div><script>alert(1)</script>Safe</div>",
        "attachment": atts
    });

    let mut buf = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("config.json", opts).unwrap();
        zip.write_all(br#"{"notebook":[],"note":["n1"],"todo":[]}"#).unwrap();
        zip.start_file("n1", opts).unwrap();
        zip.write_all(note_json.to_string().as_bytes()).unwrap();
        zip.start_file(format!("file_{digest}"), opts).unwrap();
        zip.write_all(&chunk).unwrap();
        zip.finish().unwrap();
    }
    buf.set_position(0);
    let err = import_nsx(buf).unwrap_err();
    assert!(matches!(err, NsxError::InvalidArchive(_)));

    let mut buf_ok = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut buf_ok);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("config.json", opts).unwrap();
        zip.write_all(br#"{"notebook":[],"note":["n1"],"todo":[]}"#).unwrap();
        zip.start_file("n1", opts).unwrap();
        zip.write_all(
            serde_json::json!({
                "category": "note",
                "parent_id": "../bad",
                "title": "XSS",
                "mtime": 1,
                "ctime": 1,
                "encrypt": false,
                "content": r#"<div><svg><a href="https://x"><set attributeName="href" to="javascript:alert(1)" /></a></svg>Clean</div>"#,
                "attachment": {}
            })
            .to_string()
            .as_bytes(),
        )
        .unwrap();
        zip.finish().unwrap();
    }
    buf_ok.set_position(0);
    let imp = import_nsx(buf_ok).unwrap();
    assert!(!imp.notes[0].content.contains("<svg"));
    assert!(imp.notes[0].content.contains("Clean"));
    assert!(imp.notes[0].parent_id.is_valid());
}
