//! Property-based tests (`proptest`) for CJK FTS5 query safety, atomic blob
//! round-trips, and causal sync-queue ordering + local ID remapping.

#![forbid(unsafe_code)]

use ds_storage::blob_store::FsBlobStore;
use ds_storage::fts5;
use ds_storage::sqlite_store::SqliteNoteStore;
use ds_types::{
    BlobStore, Note, NoteStore, Notebook, ObjectId, OwnerInfo, PermissionLevel, SearchQuery,
    SyncActionKind, SyncQueueItem,
};
use proptest::prelude::*;
use std::collections::{BTreeMap, HashSet};

fn make_note(id: &str, nb_id: &str, title: &str, body: &str) -> Note {
    Note {
        object_id: ObjectId::from(id),
        remote_object_id: None,
        parent_id: ObjectId::from(nb_id),
        title: title.to_owned(),
        brief: String::new(),
        content: body.to_owned(),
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
        mtime: 100,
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

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn fts5_query_builder_never_errors_on_arbitrary_input(raw in "\\PC{0,64}") {
        let store = SqliteNoteStore::open_in_memory().unwrap();
        let note = make_note("n1", "nb1", "群晖 Note 2026", "<p>测试内容 hello_world</p>");
        store.save_note(&note, false).unwrap();

        let result = store.search_notes(&SearchQuery {
            keyword: raw.clone(),
            ..SearchQuery::default()
        });
        prop_assert!(result.is_ok(), "search failed for input '{raw}': {:?}", result.err());

        // Also ensure pre_tokenize preserves non-empty searchability for arbitrary CJK segments
        let cjk_only: String = raw.chars().filter(|&c| fts5::is_cjk_char(c)).collect();
        if !cjk_only.is_empty() {
            let dyn_note = make_note("n_dyn", "nb1", &cjk_only, "");
            store.save_note(&dyn_note, false).unwrap();
            let hits = store.search_notes(&SearchQuery {
                keyword: cjk_only.clone(),
                ..SearchQuery::default()
            }).unwrap();
            prop_assert!(hits.iter().any(|h| h.object_id.as_str() == "n_dyn"));
        }
    }

    #[test]
    fn blob_store_roundtrips_arbitrary_bytes(
        content in proptest::collection::vec(any::<u8>(), 0..4096),
        att in proptest::collection::vec(any::<u8>(), 0..4096),
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let blobs = FsBlobStore::new(tmp.path()).unwrap();
        let nid = ObjectId::from("note_prop_1");
        let fid = ObjectId::from("file_prop_1");

        blobs.put_note_content(&nid, &content).unwrap();
        blobs.put_attachment(&fid, &att).unwrap();

        prop_assert_eq!(blobs.get_note_content(&nid).unwrap(), content);
        prop_assert_eq!(blobs.get_attachment(&fid).unwrap(), att);

        // No leftover temp files
        let tmp_entries: usize = std::fs::read_dir(tmp.path().join("blobs/.tmp")).unwrap().count();
        prop_assert_eq!(tmp_entries, 0);
    }

    #[test]
    fn sync_queue_preserves_causal_order_avoids_hol_deadlock_and_remaps_ids(
        ops in proptest::collection::vec((0_u8..3, 0_u8..4, any::<bool>()), 2..16),
    ) {
        let store = SqliteNoteStore::open_in_memory().unwrap();
        let nb_local = ObjectId::from("nb_local_1");
        store.save_notebook(&Notebook {
            object_id: nb_local.clone(),
            remote_object_id: None,
            title: "Keep nb_local_1 in title".to_owned(),
            owner: OwnerInfo::default(),
            acl: None,
            ver: String::new(),
            mtime: 1,
            ctime: 1,
            preset: false,
            stack: None,
            archive: false,
            perm: PermissionLevel::Rw,
            items: 0,
        }, true).unwrap();

        // Enqueue mixed operations across 4 distinct note IDs (two parented by nb_local_1)
        for (idx, (kind, slot, _fail)) in ops.iter().enumerate() {
            let note_id = ObjectId::from(format!("note_local_{slot}"));
            let parent = if *slot < 2 { nb_local.as_str() } else { "remote_nb_99" };
            let (action, payload) = match kind {
                0 => (
                    SyncActionKind::CreateNote,
                    serde_json::json!({
                        "object_id": note_id.as_str(),
                        "parent_id": parent,
                        "title": format!("Title {idx} nb_local_1"),
                    }).to_string(),
                ),
                1 => (
                    SyncActionKind::SetNote,
                    serde_json::json!({
                        "object_id": note_id.as_str(),
                        "parent_id": parent,
                        "ver": "1",
                        "check_conflict": true,
                    }).to_string(),
                ),
                _ => (
                    SyncActionKind::DeleteNote,
                    serde_json::json!({
                        "object_id": note_id.as_str(),
                        "parent_id": parent,
                    }).to_string(),
                ),
            };
            store.enqueue_sync(&SyncQueueItem {
                id: 0,
                action,
                source_id: note_id,
                payload_json: payload,
                ctime: idx as i64,
                retry_count: 0,
                next_retry_at: 0,
                last_error: None,
            }).unwrap();
        }

        let initial_len = store.sync_queue_len().unwrap();
        prop_assert_eq!(initial_len, ops.len() + 1);

        // Fail the head item (nb_local_1) -> must block note_local_{0,1} (causal dependency),
        // MUST NOT block note_local_{2,3} (no head-of-line deadlock!).
        let head = store.peek_sync_head(100).unwrap().unwrap();
        prop_assert_eq!(head.source_id.as_str(), "nb_local_1");
        store.mark_sync_retry(head.id, 500, "temporary network error").unwrap();

        let next_eligible = store.peek_sync_head(100).unwrap();
        let has_independent_note = ops.iter().any(|(_, slot, _)| *slot >= 2);
        if has_independent_note {
            let item = next_eligible.expect("independent note must not suffer HoL deadlock");
            prop_assert!(
                item.source_id.as_str() == "note_local_2" || item.source_id.as_str() == "note_local_3",
                "unexpected dependent item surfaced while parent nb_local_1 is blocked: {}",
                item.source_id
            );
        }

        // Now complete nb_local_1 at t=600 and remap nb_local_1 -> remote_nb_777
        let recovered = store.peek_sync_head(600).unwrap().unwrap();
        prop_assert_eq!(recovered.source_id.as_str(), "nb_local_1");
        store.complete_sync_item(recovered.id).unwrap();

        let nb_remote = ObjectId::from("remote_nb_777");
        store.remap_local_id(&nb_local, &nb_remote).unwrap();

        let remaining = store.list_pending_sync().unwrap();
        prop_assert_eq!(remaining.len(), ops.len());

        let mut seen_ids = HashSet::new();
        for item in &remaining {
            seen_ids.insert(item.id);
            let val: serde_json::Value = serde_json::from_str(&item.payload_json).unwrap();
            if let Some(pid) = val.get("parent_id").and_then(|v| v.as_str()) {
                prop_assert_ne!(pid, "nb_local_1", "parent_id was not remapped");
            }
            if let Some(title) = val.get("title").and_then(|v| v.as_str()) {
                prop_assert!(title.contains("nb_local_1"), "non-ID title text was corrupted");
            }
        }
        prop_assert_eq!(seen_ids.len(), remaining.len());
    }

    #[test]
    fn search_index_matches_direct_sql_on_arbitrary_queries(
        kw_idx in 0usize..14,
        title_idx in 0usize..6,
        tag_mode in 0usize..6,
        intersect_tags in any::<bool>(),
        include_subtags in any::<bool>(),
        include_archive in any::<bool>(),
        archive_opt in 0u8..3,
        recycle_opt in 0u8..3,
        encrypt_opt in 0u8..3,
        nb_opt in 0u8..4,
        search_att in any::<bool>(),
    ) {
        use ds_types::{Attachment, Note, Notebook, OwnerInfo, PermissionLevel, SearchQuery, UserSetting};
        use std::collections::BTreeMap;

        let store = SqliteNoteStore::open_in_memory().unwrap();
        let s = UserSetting {
            search_attachment: search_att,
            ..UserSetting::default()
        };
        store.save_settings(&s).unwrap();

        for (id, stack, archive, owner) in [
            ("nb_a", Some("Alpha"), false, "scott"),
            ("nb_b", Some("Beta"), true, "alice"),
        ] {
            store.save_notebook(&Notebook {
                object_id: ObjectId::from(id),
                remote_object_id: None,
                title: id.to_owned(),
                owner: OwnerInfo { uid: if owner == "scott" { 1 } else { 2 }, display_name: owner.to_owned() },
                acl: None,
                ver: "1".to_owned(),
                mtime: 100,
                ctime: 100,
                preset: false,
                stack: stack.map(ToOwned::to_owned),
                archive,
                perm: PermissionLevel::Rw,
                items: 0,
            }, false).unwrap();
        }

        let seed = [
            ("n1", "nb_a", "Rust Async Architecture", "<p>性能测试 café 架构设计方案 foo_bar</p>", vec!["tech/rust", "perf"], 1000, false, false, false),
            ("n2", "nb_a", "测试笔记 Two", "<p>快速 引擎 search engine İ ü</p>", vec!["tech/rust/async", "notes"], 1000, false, false, false),
            ("n3", "nb_b", "Archived 设计", "<p>archive body 架构 ---</p>", vec!["tech"], 900, false, false, true),
            ("n4", "nb_a", "Trashed Note", "<p>测试 recycle body</p>", vec!["perf"], 800, true, false, false),
            ("n5", "nb_a", "Encrypted Secret", "U2FsdGVkX1abcdef", vec!["secret"], 1100, false, true, false),
        ];
        for (idx, (id, nb, title, body, tags, mtime, recycle, encrypt, archive)) in seed.into_iter().enumerate() {
            let mut atts = BTreeMap::new();
            if idx == 0 {
                atts.insert("f1".to_owned(), Attachment {
                    file_id: ObjectId::from("f1"),
                    remote_file_id: None,
                    parent_id: ObjectId::from("n1"),
                    md5: "d41d8cd98f00b204e9800998ecf8427e".to_owned(),
                    path: String::new(),
                    filename: "report.txt".to_owned(),
                    size: 12,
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
                });
            }
            store.save_note(&Note {
                object_id: ObjectId::from(id),
                remote_object_id: None,
                parent_id: ObjectId::from(nb),
                title: title.to_owned(),
                brief: if encrypt { String::new() } else { body.to_owned() },
                content: body.to_owned(),
                thumb: None,
                thumb_path: None,
                thumb_url: None,
                source_url: None,
                latitude: None,
                longitude: None,
                location: None,
                owner: OwnerInfo { uid: 1, display_name: "scott".to_owned() },
                commit_msg: None,
                acl: None,
                perm: PermissionLevel::Rw,
                ver: "1".to_owned(),
                mtime,
                ctime: mtime - 50,
                recycle,
                encrypt,
                token: None,
                individual_joined: false,
                individual_shared: false,
                archive,
                empty: false,
                tags: tags.into_iter().map(ToOwned::to_owned).collect(),
                attachments: atts,
            }, false).unwrap();
        }
        store
            .index_attachment_text(
                &ObjectId::from("f1"),
                &ObjectId::from("n1"),
                "d41d8cd98f00b204e9800998ecf8427e",
                "attachment_only_payload 季度汇总",
            )
            .unwrap();

        let keywords = [
            "", "测", "架构", "性能", "Rust", "per*", "\"快速 引擎\"",
            "\"架构设计\"", "foo_bar", "---", "café", "İ", "attachment_only_payload", "季度",
        ];
        let titles = [None, Some("Rust"), Some("test"), Some("测试"), Some("note"), Some("two")];
        let tag_sets: [&[&str]; 6] = [
            &[],
            &["tech"],
            &["tech/rust"],
            &["tech", "perf"],
            &["perf", "missing"],
            &["secret"],
        ];

        let q = SearchQuery {
            keyword: keywords[kw_idx].to_owned(),
            title: titles[title_idx].map(ToOwned::to_owned),
            tags: tag_sets[tag_mode].iter().map(|s| (*s).to_owned()).collect(),
            intersect_tags,
            include_subtags,
            include_archive,
            archive_filter: match archive_opt { 0 => None, 1 => Some(true), _ => Some(false) },
            recycle: match recycle_opt { 0 => None, 1 => Some(true), _ => Some(false) },
            encrypt: match encrypt_opt { 0 => None, 1 => Some(true), _ => Some(false) },
            notebook_id: match nb_opt { 1 => Some(ObjectId::from("nb_a")), 2 => Some(ObjectId::from("nb_b")), _ => None },
            stack: if nb_opt == 3 { Some("Alpha".to_owned()) } else { None },
            ..SearchQuery::default()
        };

        let via_index = store.search_notes(&q).unwrap();
        let via_sql = store.search_notes_direct_sql(&q, None).unwrap();
        prop_assert_eq!(via_index, via_sql);
    }
}
