//! Regression tests for ST-09..12 (quoted CJK FTS5 phrases, `İ`/`K` snippet
//! safety, `files_fts` gating, and full `SearchQuery` + smart-notebook evaluation).

#![forbid(unsafe_code)]

use ds_storage::fts5;
use ds_storage::sqlite_store::SqliteNoteStore;
use ds_types::{
    Note, NoteStore, Notebook, ObjectId, OwnerInfo, PermissionLevel, SearchQuery, SmartNotebook,
    UserSetting,
};
use rusqlite::Connection;
use std::collections::BTreeMap;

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
        mtime: 200,
        ctime: 100,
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
fn quoted_cjk_fts5_snippet_utf8_and_full_search_filters() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("search.db");
    let store = SqliteNoteStore::open(&db_path).unwrap();

    // Verify SQLite WAL mode persisted on disk
    let conn = Connection::open(&db_path).unwrap();
    let mode: String = conn.pragma_query_value(None, "journal_mode", |r| r.get(0)).unwrap();
    assert_eq!(mode.to_lowercase(), "wal");

    store
        .save_notebook(
            &Notebook {
                object_id: ObjectId::from("nb_s1"),
                remote_object_id: None,
                title: "S1".to_owned(),
                owner: OwnerInfo::default(),
                acl: None,
                ver: "1".to_owned(),
                mtime: 1,
                ctime: 1,
                preset: false,
                stack: Some("WorkStack".to_owned()),
                archive: false,
                perm: PermissionLevel::Rw,
                items: 0,
            },
            false,
        )
        .unwrap();

    let hit = make_note("n_hit", "nb_s1", "群晖笔记本", "<p>正文内容</p>");
    let mut decoy = make_note("n_decoy", "nb_s1", "笔记本群晖", "<p>群晖 其它 笔记</p>");
    decoy.archive = true;
    decoy.encrypt = true;
    decoy.mtime = 300;
    decoy.ctime = 50;
    store.save_note(&hit, false).unwrap();
    store.save_note(&decoy, false).unwrap();

    // ST-09: quoted CJK phrase
    let phrase_hits = store
        .search_notes(&SearchQuery {
            keyword: "\"群晖笔记\"".to_owned(),
            include_archive: true,
            ..SearchQuery::default()
        })
        .unwrap();
    assert_eq!(phrase_hits.len(), 1);
    assert_eq!(phrase_hits[0].object_id.as_str(), "n_hit");

    // ST-10: İ and K snippet extraction never panics
    let snippet = fts5::extract_snippet("İİİ prefix KKK target_word suffix trailing", "target_word", 16);
    assert!(snippet.contains("target_word"));
    let _ = fts5::extract_snippet("İİİ match here", "i", 6);
    let _ = fts5::extract_snippet("KKK kelvin", "k", 6);

    // ST-11: files_fts gated on search_attachment & encrypt = 0
    store
        .index_attachment_text(&ObjectId::from("f_hit"), &hit.object_id, "m", "AttachmentKeywordX")
        .unwrap();
    store
        .index_attachment_text(&ObjectId::from("f_decoy"), &decoy.object_id, "m", "AttachmentKeywordX")
        .unwrap();
    let att_hits = store
        .search_notes(&SearchQuery {
            keyword: "AttachmentKeywordX".to_owned(),
            include_archive: true,
            ..SearchQuery::default()
        })
        .unwrap();
    assert_eq!(att_hits.len(), 1);
    assert_eq!(att_hits[0].object_id.as_str(), "n_hit");

    store
        .save_settings(&UserSetting {
            search_attachment: false,
            ..UserSetting::default()
        })
        .unwrap();
    assert!(
        store
            .search_notes(&SearchQuery {
                keyword: "AttachmentKeywordX".to_owned(),
                include_archive: true,
                ..SearchQuery::default()
            })
            .unwrap()
            .is_empty()
    );

    // ST-12: simultaneous mtime/ctime, tri-state archive, notebook_ids, stack, encrypt, owner
    let adv_hits = store
        .search_notes(&SearchQuery {
            mtime_from: Some(150),
            mtime_to: Some(250),
            ctime_from: Some(90),
            ctime_to: Some(110),
            archive_filter: Some(false),
            notebook_ids: vec![ObjectId::from("nb_s1")],
            stack: Some("WorkStack".to_owned()),
            encrypt: Some(false),
            owner: Some("scott".to_owned()),
            recycle: Some(false),
            ..SearchQuery::default()
        })
        .unwrap();
    assert_eq!(adv_hits.len(), 1);
    assert_eq!(adv_hits[0].object_id.as_str(), "n_hit");

    // Smart notebook query parsing preserves simultaneous mtime+ctime, stack, archive, encrypt
    store
        .save_smart_notebook(
            &SmartNotebook {
                object_id: ObjectId::from("sm_adv"),
                remote_object_id: None,
                title: "Adv".to_owned(),
                owner: OwnerInfo::default(),
                acl: None,
                mtime: 1,
                ctime: 1,
                link_id: None,
                query: r#"{"parent_id":["nb_s1"],"stack":"WorkStack","encrypt":true,"archive":true,"mtime_start":250,"ctime_start":40,"ctime_end":60}"#.to_owned(),
                category: "smart".to_owned(),
                perm: PermissionLevel::Rw,
            },
            false,
        )
        .unwrap();
    let sm_hits = store.evaluate_smart_notebook(&ObjectId::from("sm_adv")).unwrap();
    assert_eq!(sm_hits.len(), 1);
    assert_eq!(sm_hits[0].object_id.as_str(), "n_decoy");
}

#[test]
fn execute_search_batch_loads_tags_and_att_counts_across_chunk_boundary() {
    use ds_types::Attachment;

    let store = SqliteNoteStore::open_in_memory().unwrap();
    let total = 1050_usize;

    for idx in 0..total {
        let id = format!("chunk_n_{idx:04}");
        let mut note = make_note(&id, "nb_chunk", &format!("Note {idx}"), "<p>body</p>");
        note.mtime = 10_000 - i64::try_from(idx).unwrap_or(0);
        if idx % 3 == 0 {
            note.tags = vec!["z_tag".to_owned(), "a_tag".to_owned()];
        } else if idx % 3 == 1 {
            note.tags = vec!["mid_tag".to_owned()];
        }
        if idx % 2 == 0 {
            let file_id = format!("chunk_f_{idx:04}");
            note.attachments.insert(
                file_id.clone(),
                Attachment {
                    file_id: ObjectId::from(file_id),
                    remote_file_id: None,
                    parent_id: note.object_id.clone(),
                    md5: "md5".to_owned(),
                    path: "blobs/a.bin".to_owned(),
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
        }
        store.save_note(&note, false).unwrap();
    }

    let hits = store.search_notes(&SearchQuery::default()).unwrap();
    assert_eq!(hits.len(), total);

    for idx in [0_usize, 1, 899, 900, 901, 1049] {
        let summary = &hits[idx];
        assert_eq!(summary.object_id.as_str(), format!("chunk_n_{idx:04}"));
        let expected_tags: Vec<String> = match idx % 3 {
            0 => vec!["a_tag".to_owned(), "z_tag".to_owned()],
            1 => vec!["mid_tag".to_owned()],
            _ => Vec::new(),
        };
        assert_eq!(summary.tags, expected_tags, "tag mismatch at idx={idx}");
        let expected_att = usize::from(idx % 2 == 0);
        assert_eq!(summary.attachment_count, expected_att, "att mismatch at idx={idx}");
    }
}

#[test]
fn fts5_text_and_pre_tokenize_parity_cases() {
    assert_eq!(fts5::strip_html_for_index(""), "");
    assert_eq!(fts5::strip_html_for_index("   <p>&nbsp;</p>\t\n  "), "");
    assert_eq!(
        fts5::strip_html_for_index("<div>Hello &amp; <b>世界</b></div>"),
        "Hello & 世界"
    );
    assert_eq!(
        fts5::strip_html_for_index(
            "  &nbsp;a&lt;b&gt;c&quot;d&#39;e&nbsp;&nbsp;<span>f</span>\u{3000}g&unknown; <unclosed"
        ),
        "a<b>c\"d'e f g&unknown;"
    );
    assert_eq!(fts5::strip_html_for_index("a<b>c</b>d"), "a c d");

    assert_eq!(fts5::pre_tokenize(""), "");
    assert_eq!(fts5::pre_tokenize("... --- !!!"), "");
    assert_eq!(
        fts5::pre_tokenize("群晖笔记2026"),
        "群 晖 笔 记 群晖 晖笔 笔记 2026"
    );
    assert_eq!(
        fts5::pre_tokenize("abc123def"),
        "abc 123 def abc123def"
    );
    assert_eq!(
        fts5::pre_tokenize("Rust_2026笔记a1"),
        "rust_ 2026 rust_2026 笔 记 笔记 a 1 a1"
    );
    assert_eq!(fts5::pre_tokenize("İ1"), "i\u{307} 1 i\u{307}1");

    assert_eq!(fts5::extract_snippet("", "q", 10), "");
    assert_eq!(fts5::extract_snippet("hello", "q", 0), "");
    assert_eq!(fts5::extract_snippet("short", "q", 5), "short");
    assert_eq!(fts5::extract_snippet("群晖笔记", "笔记", 10), "群晖笔记");

    let ascii_text = "0123456789 alpha beta TARGET_TOKEN gamma delta epsilon";
    let ascii_snip = fts5::extract_snippet(ascii_text, "\"target_token\"", 18);
    assert!(ascii_snip.starts_with('…'));
    assert!(ascii_snip.ends_with('…'));
    assert!(ascii_snip.contains("TARGET_TOKEN"));

    assert_eq!(
        fts5::extract_snippet("abcdefghi", "", 4),
        "abcd…"
    );
    assert_eq!(
        fts5::extract_snippet("prefix kelvinsuffix", "K", 12),
        "…fix kelvinsu…"
    );

    let cjk_snip = fts5::extract_snippet("前文内容填充字符群晖笔记本离线客户端后缀内容", "笔记本", 10);
    assert!(cjk_snip.starts_with('…'));
    assert!(cjk_snip.ends_with('…'));
    assert!(cjk_snip.contains("笔记本"));
}
