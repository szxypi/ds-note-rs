//! Integration tests for image/attachment lifecycle, Markdown round-trip, and SQLite persistence.

use ds_app::rich_markdown::{markdown_to_rich_doc, rich_doc_to_markdown};
use ds_app::rich_model::{BlockAlign, InlineRun, RichBlock, RichDocument};
use ds_app::state::{AppState, EditorMode};
use ds_app::views::editor_fmt_actions::apply_markdown_toolbar_edit;
use ds_app::views::editor_toolbar::EditorToolbarAction;
use ds_app::views::settings::{SettingsAction, apply_settings_action};
use ds_types::models::DefaultEditorMode;
use image::{ImageFormat, Rgba, RgbaImage};
use std::io::Cursor;
use tempfile::TempDir;

fn tiny_png_bytes() -> Vec<u8> {
    let mut img = RgbaImage::new(2, 2);
    img.put_pixel(0, 0, Rgba([255, 0, 0, 255]));
    img.put_pixel(1, 0, Rgba([0, 255, 0, 255]));
    img.put_pixel(0, 1, Rgba([0, 0, 255, 255]));
    img.put_pixel(1, 1, Rgba([255, 255, 255, 255]));
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .expect("encode 2x2 PNG");
    out
}

fn assert_png_attachment_flow(state: &mut AppState, png: &[u8]) -> (String, ds_types::id::ObjectId, String) {
    let note_id = state.create_new_note(false);
    let att = state
        .attach_file_to_active_note("架构示意图.png", png)
        .expect("PNG attachment should succeed");
    assert_eq!(att.mime_type, "image/png");
    assert_eq!(att.width, 2);
    assert_eq!(att.height, 2);
    assert_eq!(att.md5, ds_core::md5::md5_hex(png));
    let ref_id = att.ref_id.clone().expect("PNG must produce ref_id");

    assert_eq!(state.blob_store.get_attachment(&att.file_id).unwrap(), png);
    assert!(state.editor_doc.blocks.iter().any(|b| {
        matches!(b.as_ref(), RichBlock::InlineImage { ref_id: r, alt, .. } if r == &ref_id && alt == "架构示意图.png")
    }));
    assert!(
        state
            .editor_markdown
            .contains(&format!("notestation-img://{ref_id}"))
    );
    assert!(state.cached_image(&ref_id).is_some());
    (note_id.as_str().to_owned(), att.file_id, ref_id)
}

#[test]
fn demo_and_sqlite_png_attachment_round_trip_and_reopen() {
    let png = tiny_png_bytes();

    // 1. MemoryDemoStore flow
    let mut demo = AppState::with_demo_store();
    assert_png_attachment_flow(&mut demo, &png);

    // 2. Real SQLite WAL + FsBlobStore + reopen from disk
    let tmp = TempDir::new().expect("temp dir");
    let (note_id_str, file_id, ref_id) = {
        let mut local = AppState::open_local(tmp.path()).expect("open_local");
        assert_png_attachment_flow(&mut local, &png)
    };

    let mut reopened = AppState::open_local(tmp.path()).expect("reopen local store");
    reopened.open_note(&ds_types::id::ObjectId::from(note_id_str.as_str()));
    let active = reopened.active_note.as_ref().expect("reopened active note");
    assert!(active.attachments.contains_key(file_id.as_str()));
    assert_eq!(reopened.blob_store.get_attachment(&file_id).unwrap(), png);
    assert!(reopened.editor_doc.blocks.iter().any(|b| {
        matches!(b.as_ref(), RichBlock::InlineImage { ref_id: r, .. } if r == &ref_id)
    }));
    assert!(reopened.cached_image(&ref_id).is_some());
}

#[test]
fn non_image_attachments_preserve_blocks_and_survive_reopen() {
    let tmp = TempDir::new().expect("temp dir");
    let pdf_bytes = b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n";
    let txt_bytes = b"plain text attachment\n";

    let (note_id, pdf_id, txt_id) = {
        let mut state = AppState::open_local(tmp.path()).expect("open_local");
        let nid = state.create_new_note(false);
        state.mutate_editor_block(0, |b| {
            *b = RichBlock::Paragraph {
                runs: vec![InlineRun::plain("Body text stays intact")],
                align: BlockAlign::Left,
                indent: 0,
            };
        });
        let _ = state.save_active_note();
        let before_blocks = state.editor_doc.blocks.clone();

        let pdf = state.attach_file_to_active_note("report.pdf", pdf_bytes).unwrap();
        let txt = state.attach_file_to_active_note("notes.txt", txt_bytes).unwrap();
        assert!(pdf.ref_id.is_none());
        assert!(txt.ref_id.is_none());
        assert_eq!(pdf.mime_type, "application/pdf");
        assert_eq!(txt.mime_type, "application/octet-stream");
        assert_eq!(state.editor_doc.blocks, before_blocks);
        assert_eq!(state.blob_store.get_attachment(&pdf.file_id).unwrap(), pdf_bytes);
        assert_eq!(state.blob_store.get_attachment(&txt.file_id).unwrap(), txt_bytes);
        (nid, pdf.file_id, txt.file_id)
    };

    let mut reopened = AppState::open_local(tmp.path()).expect("reopen local store");
    reopened.open_note(&note_id);
    let note = reopened.active_note.as_ref().expect("note present");
    assert_eq!(note.attachments.len(), 2);
    assert!(note.attachments.contains_key(pdf_id.as_str()));
    assert!(note.attachments.contains_key(txt_id.as_str()));
    assert_eq!(reopened.blob_store.get_attachment(&pdf_id).unwrap(), pdf_bytes);
    assert_eq!(reopened.blob_store.get_attachment(&txt_id).unwrap(), txt_bytes);
    assert_eq!(reopened.editor_doc.blocks[0].plain_text(), "Body text stays intact");
}

#[test]
fn markdown_round_trip_preserves_chinese_image_alt_and_attachment_map() {
    let mut state = AppState::with_demo_store();
    state.create_new_note(false);
    let png = tiny_png_bytes();
    let att = state.attach_file_to_active_note("架构示意图.png", &png).unwrap();
    let ref_id = att.ref_id.clone().unwrap();

    let md = rich_doc_to_markdown(&state.editor_doc);
    assert!(md.contains(&format!("![架构示意图.png](notestation-img://{ref_id})")));
    let reparsed: RichDocument = markdown_to_rich_doc(&md);
    assert!(reparsed.blocks.iter().any(|b| {
        matches!(b.as_ref(), RichBlock::InlineImage { ref_id: r, alt, .. } if r == &ref_id && alt == "架构示意图.png")
    }));
    assert!(state.active_note.as_ref().unwrap().attachments.contains_key(att.file_id.as_str()));
}

#[test]
fn remove_attachment_cleans_doc_markdown_and_persists_across_reopen() {
    let tmp = TempDir::new().expect("temp dir");
    let png = tiny_png_bytes();
    let pdf_bytes = b"%PDF-1.4\ntest";

    let (note_id, png_id, pdf_id) = {
        let mut state = AppState::open_local(tmp.path()).expect("open_local");
        let nid = state.create_new_note(false);
        let p = state.attach_file_to_active_note("diagram.png", &png).unwrap();
        let d = state.attach_file_to_active_note("spec.pdf", pdf_bytes).unwrap();
        assert!(state.remove_attachment_from_active_note(&p.file_id));
        assert!(!state.active_note.as_ref().unwrap().attachments.contains_key(p.file_id.as_str()));
        assert!(state.active_note.as_ref().unwrap().attachments.contains_key(d.file_id.as_str()));
        assert!(!state.editor_doc.blocks.iter().any(|b| matches!(b.as_ref(), RichBlock::InlineImage { .. })));
        assert!(!state.editor_markdown.contains("notestation-img://"));
        (nid, p.file_id, d.file_id)
    };

    let mut reopened = AppState::open_local(tmp.path()).expect("reopen local store");
    reopened.open_note(&note_id);
    let note = reopened.active_note.as_ref().expect("reopened note");
    assert!(!note.attachments.contains_key(png_id.as_str()));
    assert!(note.attachments.contains_key(pdf_id.as_str()));
    assert!(!reopened.editor_doc.blocks.iter().any(|b| matches!(b.as_ref(), RichBlock::InlineImage { .. })));
    assert!(reopened.blob_store.get_attachment(&png_id).is_err());
    assert_eq!(reopened.blob_store.get_attachment(&pdf_id).unwrap(), pdf_bytes);
}

#[test]
fn settings_editor_mode_and_markdown_toolbar_actions_work() {
    let mut state = AppState::with_demo_store();
    apply_settings_action(&mut state, SettingsAction::SetDefaultEditorMode(DefaultEditorMode::MarkdownSplit));
    apply_settings_action(&mut state, SettingsAction::ToggleMdFocusMode);
    apply_settings_action(&mut state, SettingsAction::ToggleMdAutoPair);
    assert_eq!(state.editor_mode, EditorMode::MarkdownSplit);
    assert_eq!(state.editor_mode.to_default(), DefaultEditorMode::MarkdownSplit);
    assert!(state.settings.md_focus_mode);
    assert!(!state.settings.md_auto_pair);

    let (code, r1) = apply_markdown_toolbar_edit("hello", 0..5, &EditorToolbarAction::ToggleInlineCode, None).unwrap();
    assert_eq!((code.as_str(), r1), ("`hello`", 1..6));
    let (hl, r2) = apply_markdown_toolbar_edit("hello", 0..5, &EditorToolbarAction::ToggleHighlight, None).unwrap();
    assert_eq!((hl.as_str(), r2), ("==hello==", 2..7));
    let (qt, r3) = apply_markdown_toolbar_edit("a\nb", 0..3, &EditorToolbarAction::ToggleBlockquote, None).unwrap();
    assert_eq!((qt.as_str(), r3), ("> a\n> b", 2..7));
}

#[test]
fn encrypted_note_images_decrypt_salted_and_do_not_poison_saltv2_cache() {
    use ds_types::models::{Attachment, Note, OwnerInfo, PermissionLevel};
    use std::collections::BTreeMap;

    let tmp = TempDir::new().expect("temp dir");
    let mut state = AppState::open_local(tmp.path()).expect("open_local");
    let png = tiny_png_bytes();

    let note_id = ds_types::id::ObjectId::from("enc_note_img_1");
    let salted_fid = ds_types::id::ObjectId::from("file_salted_1");
    let saltv2_fid = ds_types::id::ObjectId::from("file_saltv2_1");
    let html = "<div><img class=\"syno-notestation-image-object\" ref=\"ref_salted\" /><img class=\"syno-notestation-image-object\" ref=\"ref_saltv2\" /></div>";
    let ct_html = ds_core::crypto::encrypt_note_html(html, "pw123").expect("encrypt note");
    let salted_b64 = ds_core::crypto::encrypt_openssl_salted(&png, "pw123").expect("encrypt img");

    state
        .blob_store
        .put_attachment(&salted_fid, salted_b64.as_bytes())
        .unwrap();
    state
        .blob_store
        .put_attachment(&saltv2_fid, b"Saltv2__1234567890123456encrypted")
        .unwrap();

    let mut attachments = BTreeMap::new();
    attachments.insert(
        salted_fid.as_str().to_owned(),
        Attachment {
            file_id: salted_fid.clone(),
            remote_file_id: Some(salted_fid.clone()),
            parent_id: note_id.clone(),
            md5: String::new(),
            path: String::new(),
            filename: "salted.png".into(),
            size: png.len() as u64,
            width: 2,
            height: 2,
            mime_type: "image/png".into(),
            ctime: 1,
            ref_id: Some("ref_salted".into()),
            pdf_ref: None,
            url: None,
            progress: 100,
            encrypt: true,
            extra: None,
        },
    );
    attachments.insert(
        saltv2_fid.as_str().to_owned(),
        Attachment {
            file_id: saltv2_fid.clone(),
            remote_file_id: Some(saltv2_fid.clone()),
            parent_id: note_id.clone(),
            md5: String::new(),
            path: String::new(),
            filename: "saltv2.png".into(),
            size: png.len() as u64,
            width: 2,
            height: 2,
            mime_type: "image/png".into(),
            ctime: 1,
            ref_id: Some("ref_saltv2".into()),
            pdf_ref: None,
            url: None,
            progress: 100,
            encrypt: true,
            extra: None,
        },
    );

    let note = Note {
        object_id: note_id.clone(),
        remote_object_id: Some(note_id.clone()),
        parent_id: state.default_notebook_id(),
        title: "Encrypted Images".into(),
        brief: String::new(),
        content: ct_html,
        mtime: 1,
        ctime: 1,
        recycle: false,
        encrypt: true,
        archive: false,
        tags: vec![],
        owner: OwnerInfo {
            uid: 1036,
            display_name: "scott".into(),
        },
        perm: PermissionLevel::Rw,
        ver: "5".into(),
        source_url: None,
        location: None,
        latitude: None,
        longitude: None,
        commit_msg: None,
        acl: None,
        token: None,
        thumb: None,
        thumb_path: None,
        thumb_url: None,
        individual_joined: false,
        individual_shared: false,
        empty: false,
        attachments,
    };
    state.note_store.save_note(&note, false).unwrap();
    state.unlock_note(&note_id, "pw123").unwrap();

    // 1. Legacy Salted__ attachment decrypts on the fly using unlocked passphrase.
    assert!(state.cached_image("ref_salted").is_some());

    // 2. Saltv2__ returns None without poisoning `image_cache`.
    assert!(state.cached_image("ref_saltv2").is_none());
    assert!(!state.image_cache.contains_key("ref_saltv2"));

    // 3. Once hydrated plaintext replaces Saltv2__ blob, `cached_image` succeeds immediately.
    state.blob_store.put_attachment(&saltv2_fid, &png).unwrap();
    assert!(state.cached_image("ref_saltv2").is_some());
}
