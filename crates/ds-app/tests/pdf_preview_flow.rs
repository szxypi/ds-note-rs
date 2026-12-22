//! Integration tests for PDF attachment detection, `<embed pdf_ref>` round-trip,
//! encrypted note lock dismissing `PdfViewer`, and real multi-page PDF rasterization.

use ds_app::pdf_render::{is_pdf_attachment, is_pdf_magic, render_pdf_page};
use ds_app::rich_markdown::{markdown_to_rich_doc, rich_doc_to_markdown};
use ds_app::rich_model::{RichBlock, RichDocument};
use ds_app::state::{ActiveModal, AppState};
use ds_types::id::ObjectId;
use ds_types::models::{Attachment, Note, OwnerInfo, PermissionLevel};
use std::collections::BTreeMap;
use tempfile::TempDir;

fn sample_two_page_pdf() -> Vec<u8> {
    let objects: [&[u8]; 6] = [
        b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
        b"2 0 obj\n<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>\nendobj\n",
        b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources << >> /Contents 4 0 R >>\nendobj\n",
        b"4 0 obj\n<< /Length 36 >>\nstream\n0.1 0.5 0.9 rg 20 20 160 60 re f\nendstream\nendobj\n",
        b"5 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << >> /Contents 6 0 R >>\nendobj\n",
        b"6 0 obj\n<< /Length 36 >>\nstream\n0.9 0.2 0.2 rg 20 20 260 360 re f\nendstream\nendobj\n",
    ];
    let mut out = Vec::from(&b"%PDF-1.4\n"[..]);
    let mut offsets = Vec::with_capacity(objects.len());
    for obj in objects {
        offsets.push(out.len());
        out.extend_from_slice(obj);
    }
    let xref_pos = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for off in offsets {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

#[test]
fn pdf_attachment_renders_without_mutating_editor_blocks_and_survives_reopen() {
    let tmp = TempDir::new().expect("temp dir");
    let pdf = sample_two_page_pdf();
    assert!(is_pdf_magic(&pdf));

    let (note_id, file_id) = {
        let mut state = AppState::open_local(tmp.path()).expect("open_local");
        let nid = state.create_new_note(false);
        let before_blocks = state.editor_doc.blocks.clone();
        let att = state
            .attach_file_to_active_note("架构说明.pdf", &pdf)
            .expect("attach pdf");
        assert!(is_pdf_attachment(&att.mime_type, &att.filename));
        assert!(att.ref_id.is_none());
        assert_eq!(state.editor_doc.blocks, before_blocks);
        (nid, att.file_id)
    };

    let mut reopened = AppState::open_local(tmp.path()).expect("reopen");
    reopened.open_note(&note_id);
    let stored_pdf = reopened.blob_store.get_attachment(&file_id).expect("read pdf blob");
    let page = render_pdf_page(&stored_pdf, 0, 800, None).expect("render page 0");
    assert_eq!(page.page_count, 2);
    let decoded = image::load_from_memory(&page.png_bytes).expect("valid PNG");
    assert_eq!((decoded.width(), decoded.height()), page.pixel_size);
}

#[test]
fn inline_pdf_embed_round_trips_through_html_markdown_and_removal() {
    let tmp = TempDir::new().expect("temp dir");
    let mut state = AppState::open_local(tmp.path()).expect("open_local");
    let pdf = sample_two_page_pdf();

    let note_id = ObjectId::from("note_inline_pdf_1");
    let pdf_fid = ObjectId::from("file_inline_pdf_1");
    state.blob_store.put_attachment(&pdf_fid, &pdf).unwrap();

    let mut attachments = BTreeMap::new();
    attachments.insert(
        pdf_fid.as_str().to_owned(),
        Attachment {
            file_id: pdf_fid.clone(),
            remote_file_id: Some(pdf_fid.clone()),
            parent_id: note_id.clone(),
            md5: ds_core::md5::md5_hex(&pdf),
            path: String::new(),
            filename: "manual.pdf".into(),
            size: pdf.len() as u64,
            width: 0,
            height: 0,
            mime_type: "application/pdf".into(),
            ctime: 1,
            ref_id: None,
            pdf_ref: Some("manual_ref".into()),
            url: None,
            progress: 100,
            encrypt: false,
            extra: None,
        },
    );

    let note = Note {
        object_id: note_id.clone(),
        remote_object_id: None,
        parent_id: state.default_notebook_id(),
        title: "Inline PDF".into(),
        brief: String::new(),
        content: r#"<div>Intro</div><div><embed type="application/pdf" pdf_ref="manual_ref" title="manual.pdf" /></div>"#.into(),
        mtime: 1,
        ctime: 1,
        recycle: false,
        encrypt: false,
        archive: false,
        tags: vec![],
        owner: OwnerInfo {
            uid: 1000,
            display_name: "u".into(),
        },
        perm: PermissionLevel::Rw,
        ver: "1".into(),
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
    state.open_note(&note_id);

    assert!(state.editor_doc.blocks.iter().any(|b| matches!(
        b.as_ref(),
        RichBlock::InlinePdf { pdf_ref, filename } if pdf_ref == "manual_ref" && filename == "manual.pdf"
    )));

    let md = rich_doc_to_markdown(&state.editor_doc);
    assert!(md.contains("![manual.pdf](notestation-pdf://manual_ref)"));
    let reparsed: RichDocument = markdown_to_rich_doc(&md);
    assert!(reparsed.blocks.iter().any(|b| matches!(
        b.as_ref(),
        RichBlock::InlinePdf { pdf_ref, filename } if pdf_ref == "manual_ref" && filename == "manual.pdf"
    )));

    assert!(state.remove_attachment_from_active_note(&pdf_fid));
    assert!(!state.editor_doc.blocks.iter().any(|b| matches!(b.as_ref(), RichBlock::InlinePdf { .. })));
}

#[test]
fn locking_encrypted_note_dismisses_active_pdf_viewer_modal() {
    let tmp = TempDir::new().expect("temp dir");
    let mut state = AppState::open_local(tmp.path()).expect("open_local");
    let pdf = sample_two_page_pdf();

    let note_id = state
        .create_encrypted_note("secret-pw")
        .expect("create encrypted note");
    let att = state
        .attach_file_to_active_note("confidential.pdf", &pdf)
        .expect("attach encrypted pdf");
    state.active_modal = Some(ActiveModal::PdfViewer {
        file_id: att.file_id,
        filename: att.filename,
    });

    assert!(state.lock_note(&note_id));
    assert!(state.active_modal.is_none());
}
