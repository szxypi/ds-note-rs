//! Unit tests for AI privacy guards and single-step-undo write-back operations.

use super::*;
use crate::ai_state::{AiSession, AiTask, AiTodoPick};
use ds_ai::{TextDiffSummary, AiRewriteResult};
use ds_types::models::TodoPriority;
use ds_types::{AiProviderKind, AiProviderProfile};

fn ai_ready_state() -> AppState {
    let mut s = AppState::with_demo_store();
    s.ai_update_settings(|ai| {
        ai.enabled = true;
        ai.upsert_profile(AiProviderProfile::default_ollama(), true);
    });
    s
}

fn set_doc(s: &mut AppState, md: &str) {
    s.editor_doc = markdown_to_rich_doc(md);
    s.editor_undo.clear();
}

#[test]
fn guards_block_disabled_ai_and_encrypted_notes_even_when_unlocked() {
    let mut s = AppState::with_demo_store();
    s.create_new_note(false);
    assert_eq!(s.ai_readiness(), Err(AiBlock::Disabled));
    s.ai_update_settings(|ai| ai.enabled = true);
    assert_eq!(s.ai_readiness(), Err(AiBlock::NoProfile));

    let mut s = ai_ready_state();
    assert!(s.ai_readiness().is_ok());
    let enc = s.create_encrypted_note("pw123").unwrap();
    assert!(s.unlocked_notes.contains_key(&enc));
    assert_eq!(s.ai_note_guard(false).err(), Some(AiBlock::Encrypted));
    assert_eq!(s.ai_active_note_snapshot().err(), Some(AiBlock::Encrypted));
    assert_eq!(s.ai_load_note(&enc, &s.settings.ai.clone()).err(), Some(AiBlock::Encrypted));
    assert!(s.ai_apply_rewrite_rich(&RewriteTarget::RichWhole, "leak", AiApplyMode::Replace).is_none());
    assert!(AiBlock::Encrypted.message(UiLocale::ZhCn).contains("加密"));
    assert!(AiBlock::Encrypted.message(UiLocale::En).contains("encrypted"));
}

#[test]
fn excluded_notebook_is_refused_by_guard() {
    let mut s = ai_ready_state();
    s.create_new_note(false);
    let nb = s.active_note.as_ref().unwrap().parent_id.clone();
    s.ai_update_settings(|ai| ai.excluded_notebook_ids = vec![nb]);
    assert!(matches!(s.ai_note_guard(false), Err(AiBlock::Excluded(_))));
}

#[test]
fn whole_note_rewrite_and_insert_below_each_undo_in_one_step() {
    let mut s = ai_ready_state();
    s.create_new_note(false);
    set_doc(&mut s, "alpha\n\nbeta");
    let original = s.editor_doc.blocks.clone();

    assert_eq!(s.ai_apply_rewrite_rich(&RewriteTarget::RichWhole, "# New\n\n- one\n- two", AiApplyMode::Replace), Some(0));
    assert_eq!(s.editor_doc.blocks[0].plain_text(), "New");
    assert!(s.editor_dirty);
    assert_eq!(s.editor_undo.undo_len(), 1);
    assert!(s.editor_undo());
    assert_eq!(s.editor_doc.blocks, original);

    let focus = s.ai_apply_rewrite_rich(&RewriteTarget::RichWhole, "gamma", AiApplyMode::InsertBelow);
    assert_eq!(focus, Some(original.len()));
    assert_eq!(s.editor_doc.blocks.last().unwrap().plain_text(), "gamma");
    assert!(s.editor_undo());
    assert_eq!(s.editor_doc.blocks, original);
}

#[test]
fn selection_rewrite_splices_inline_or_splits_block_with_single_undo() {
    let mut s = ai_ready_state();
    s.create_new_note(false);
    set_doc(&mut s, "Hello brave world");
    let target = RewriteTarget::RichSelection { block_idx: 0, range: 6..11 };
    assert_eq!(s.ai_apply_rewrite_rich(&target, "kind", AiApplyMode::Replace), Some(0));
    assert_eq!(s.editor_doc.blocks[0].plain_text(), "Hello kind world");
    assert!(s.editor_undo());
    assert_eq!(s.editor_doc.blocks[0].plain_text(), "Hello brave world");

    assert!(s.ai_apply_rewrite_rich(&target, "line one\nline two", AiApplyMode::Replace).is_some());
    let texts: Vec<String> = s.editor_doc.blocks.iter().map(|b| b.plain_text()).collect();
    assert_eq!(texts.first().map(String::as_str), Some("Hello "));
    assert_eq!(texts.last().map(String::as_str), Some(" world"));
    assert!(texts.iter().any(|t| t.contains("line one")));
    assert!(s.editor_undo());
    assert_eq!(s.editor_doc.blocks.len(), 1);

    assert_eq!(s.ai_apply_rewrite_rich(&target, "Appended", AiApplyMode::InsertBelow), Some(1));
    assert_eq!(s.editor_doc.blocks[1].plain_text(), "Appended");
}

#[test]
fn markdown_rewrite_replaces_selection_or_appends() {
    let (out, sel) = apply_rewrite_markdown("one two three", Some(4..7), "2", AiApplyMode::Replace);
    assert_eq!(out, "one 2 three");
    assert_eq!(&out[sel], "2");
    let (out, sel) = apply_rewrite_markdown("one two", Some(0..3), "extra\n", AiApplyMode::InsertBelow);
    assert_eq!(out, "one\n\nextra two");
    assert_eq!(&out[sel], "extra");
    assert_eq!(apply_rewrite_markdown("body\n", None, "new", AiApplyMode::Replace).0, "new");
    assert_eq!(apply_rewrite_markdown("body\n", None, "tail", AiApplyMode::InsertBelow).0, "body\n\ntail");
    // Mid-codepoint byte ranges are clamped instead of panicking.
    let (out, _) = apply_rewrite_markdown("中文笔记", Some(1..5), "X", AiApplyMode::Replace);
    assert!(out.contains('X'));
}

#[test]
fn summary_insert_and_title_apply_are_single_undo_steps() {
    let mut s = ai_ready_state();
    s.create_new_note(false);
    set_doc(&mut s, "body text");
    let ts = AiTitleSummary { title: "T".into(), summary: "Short".into(), key_points: vec!["k1".into(), "k2".into()] };
    assert!(summary_markdown(&ts).contains("- k2"));
    assert!(s.ai_insert_summary_rich(&ts));
    assert!(s.editor_doc.blocks[0].plain_text().contains("Short"));
    assert!(s.editor_doc.blocks.iter().any(|b| b.plain_text() == "body text"));
    assert!(s.editor_undo());
    assert_eq!(s.editor_doc.blocks.len(), 1);
}

#[test]
fn extracted_todos_are_created_linked_with_priority_due_and_subtasks() {
    let mut s = ai_ready_state();
    let nid = s.create_new_note(false);
    let mut session = AiSession {
        todos: AiTask::Ready(vec![
            AiTodoPick {
                item: AiExtractedTodo {
                    title: "Ship release".into(),
                    priority: TodoPriority::High,
                    due_date: Some(1_800_000_000),
                    subtasks: vec!["tag".into(), " ".into(), "notes".into()],
                    comment: "from meeting".into(),
                },
                selected: true,
            },
            AiTodoPick {
                item: AiExtractedTodo { title: "Skip me".into(), priority: TodoPriority::None, due_date: None, subtasks: vec![], comment: String::new() },
                selected: true,
            },
        ]),
        ..AiSession::default()
    };
    session.toggle_todo(1);
    let picked = session.selected_todos();
    assert_eq!(picked.len(), 1);
    assert_eq!(s.ai_create_todos(&picked, Some(nid.clone())), 1);
    let todo = s.todos.iter().find(|t| t.title == "Ship release").expect("todo created");
    assert_eq!(todo.note_id.as_ref(), Some(&nid));
    assert_eq!(todo.priority, TodoPriority::High);
    assert_eq!(todo.due_date, Some(1_800_000_000));
    assert_eq!(todo.subtasks.len(), 2);
    assert!(!s.todos.iter().any(|t| t.title == "Skip me"));
}

#[test]
fn smart_query_preview_and_save_create_navigable_smart_notebook() {
    let mut s = ai_ready_state();
    let nid = s.create_new_note(false);
    s.set_editor_title("Quarterly planning zebra".into());
    s.save_active_note().unwrap();
    let query = SearchQuery { keyword: "zebra".into(), ..SearchQuery::default() };
    let preview = s.ai_smart_preview(&query);
    assert!(preview.iter().any(|n| n.object_id == nid));
    assert!(s.ai_save_smart_notebook("  ", &query).is_none());
    let sid = s.ai_save_smart_notebook("Zebra notes", &query).expect("saved");
    assert_eq!(s.nav, SidebarNav::SmartNotebook(sid.clone()));
    let saved = s.smart_notebooks.iter().find(|n| n.object_id == sid).unwrap();
    assert_eq!(serde_json::from_str::<SearchQuery>(&saved.query).unwrap(), query);
    let catalog = s.ai_smart_catalog();
    assert!(!catalog.notebooks.is_empty());
}

#[test]
fn conflict_merge_applies_server_ver_and_refuses_encrypted() {
    let mut s = ai_ready_state();
    let nid = s.create_new_note(false);
    s.set_editor_title("Dirty".into());
    let info = ConflictInfo {
        note_id: nid.clone(),
        local_title: "Local".into(),
        local_content: "<div>local</div>".into(),
        local_mtime: 1,
        server_title: "Server".into(),
        server_content: "<div>server</div>".into(),
        server_mtime: 2,
        server_ver: "v42".into(),
    };
    let merge = AiConflictMerge {
        merged_title: "Merged".into(),
        merged_markdown: "local and server".into(),
        merged_html: "<div>local and server</div>".into(),
        summary: String::new(),
        diff_vs_local: vec![],
        diff_vs_server: vec![],
    };
    s.ai_apply_conflict_merge(&info, &merge).unwrap();
    let saved = s.note_store.get_note(&nid).unwrap();
    assert_eq!(saved.ver, "v42");
    assert_eq!(saved.title, "Merged");
    assert!(s.editor_doc.plain_text().contains("local and server"));
    assert!(!s.editor_dirty);

    let enc = s.create_encrypted_note("pw").unwrap();
    let enc_info = ConflictInfo { note_id: enc, ..info };
    assert_eq!(s.ai_apply_conflict_merge(&enc_info, &merge), Err(AiBlock::Encrypted));
}

#[test]
fn synth_note_creation_and_ai_settings_keep_api_keys_out_of_settings_json() {
    let mut s = ai_ready_state();
    let id = s.ai_create_synth_note(&AiSynthesizedNote {
        title: "Weekly brief".into(),
        markdown: "# Summary\n\nAll good".into(),
        suggested_tags: vec!["brief".into()],
    });
    let note = s.note_store.get_note(&id).unwrap();
    assert_eq!(note.title, "Weekly brief");
    assert!(note.tags.contains(&"brief".to_owned()));
    assert!(note.content.contains("All good"));

    let profile = AiProviderProfile::default_for_kind("oa", "OpenAI", AiProviderKind::OpenAiCompatible);
    s.ai_update_settings(|ai| ai.upsert_profile(profile, true));
    ds_ai::save_api_key(s.vault_store.as_ref(), "oa", "sk-secret-value-123456").unwrap();
    assert!(ds_ai::has_api_key(s.vault_store.as_ref(), "oa").unwrap());
    let json = serde_json::to_string(&s.settings).unwrap();
    assert!(!json.contains("sk-secret-value-123456"));
    assert_eq!(s.settings.ai.active_profile_id.as_deref(), Some("oa"));

    let rewrite = AiRewriteResult {
        original: "a".into(),
        proposed: "b".into(),
        diff: vec![],
        summary: TextDiffSummary::default(),
        truncated: false,
        input_truncated: false,
        finish_reason: None,
    };
    assert_eq!(rewrite.proposed, "b");
}

#[test]
fn empty_ai_proposals_never_blank_notes_or_conflicts() {
    let mut s = ai_ready_state();
    s.create_new_note(false);
    set_doc(&mut s, "# 1. 账号\n\n| 说明 | 账号 | 密码 |\n| --- | --- | --- |\n| 窗口 | 33000011 | pw |\n\n保留段落");
    let before = s.editor_doc.blocks.clone();

    for empty in ["", "   \n\n  ", "\t\r\n"] {
        assert_eq!(
            s.ai_apply_rewrite_rich(&RewriteTarget::RichWhole, empty, AiApplyMode::Replace),
            None
        );
        assert_eq!(s.editor_doc.blocks, before);
        assert_eq!(
            apply_rewrite_markdown("原 Markdown 内容", None, empty, AiApplyMode::Replace),
            ("原 Markdown 内容".to_owned(), 0..0)
        );
    }
    assert_eq!(
        s.ai_apply_rewrite_rich(&RewriteTarget::RichWhole, "```markdown\n```", AiApplyMode::Replace),
        None
    );
    assert_eq!(s.editor_doc.blocks, before);

    let nid = s.active_note.as_ref().unwrap().object_id.clone();
    let info = ConflictInfo {
        note_id: nid.clone(),
        local_title: "Local".into(),
        local_content: "<div>keep local</div>".into(),
        local_mtime: 1,
        server_title: "Server".into(),
        server_content: "<div>keep server</div>".into(),
        server_mtime: 2,
        server_ver: "v9".into(),
    };
    let empty_merge = AiConflictMerge {
        merged_title: "Merged".into(),
        merged_markdown: "   ".into(),
        merged_html: "<div>   </div>".into(),
        summary: String::new(),
        diff_vs_local: vec![],
        diff_vs_server: vec![],
    };
    assert_eq!(s.ai_apply_conflict_merge(&info, &empty_merge), Err(AiBlock::EmptyOutput));
    assert_eq!(s.editor_doc.blocks, before);
}

#[test]
fn complex_multi_table_note_round_trips_through_ai_rewrite_and_single_undo() {
    let mut s = ai_ready_state();
    s.create_new_note(false);
    let mut md = String::from("# 1. 账号\n\n| 说明 | 账号 | 密码 | 昵称 | 手机号 |\n| --- | --- | --- | --- | --- |\n");
    for i in 0..40 {
        md.push_str(&format!("| 部门{i} | 3300{i:04} | x4%2T4G9#x | 用户{i} | 1380000{i:04} |\n"));
    }
    md.push_str("\n## 2. 监管部门\n\n| 单位 | 编号 | 备注 |\n| --- | --- | --- |\n");
    for i in 0..40 {
        md.push_str(&format!("| 单位{i} | J330{i:04} | 测试备注 |\n"));
    }
    for i in 0..80 {
        md.push_str(&format!("\n\n说明行 {i}"));
    }

    set_doc(&mut s, &md);
    assert!(s.editor_doc.blocks.len() > 80);
    let original_blocks = s.editor_doc.blocks.clone();
    let exported = rich_doc_to_markdown(&s.editor_doc);
    let updated_md = exported.replace("测试备注", "已核对");

    let focus = s.ai_apply_rewrite_rich(&RewriteTarget::RichWhole, &updated_md, AiApplyMode::Replace);
    assert_eq!(focus, Some(0));
    assert!(!s.editor_markdown_ahead);
    assert!(s.editor_doc.blocks.len() > 80);
    assert!(s.editor_doc.plain_text().contains("已核对"));
    assert!(s.editor_undo());
    assert_eq!(s.editor_doc.blocks, original_blocks);
}

#[test]
fn background_ai_eligibility_excludes_encrypted_trashed_archived_and_excluded_notes() {
    use crate::ai_state::{BatchAiFilter, BatchAiScope};
    use ds_types::models::{Notebook, OwnerInfo};
    use ds_types::{AiBgTaskKind, AiNoteTaskStatus};

    let mut s = ai_ready_state();
    let default_nb = s.default_notebook_id();
    let excluded_nb = ObjectId::from("nb_private_excluded");
    s.note_store
        .save_notebook(
            &Notebook {
                object_id: excluded_nb.clone(),
                remote_object_id: None,
                title: "Private".into(),
                owner: OwnerInfo { uid: 1, display_name: "scott".into() },
                acl: None,
                ver: "1".into(),
                mtime: 1,
                ctime: 1,
                preset: false,
                items: 0,
                stack: None,
                archive: false,
                perm: PermissionLevel::Rw,
            },
            false,
        )
        .unwrap();
    s.ai_update_settings(|ai| {
        ai.excluded_notebook_ids = vec![excluded_nb.clone()];
        ai.excluded_tags = vec!["Secret".to_owned()];
    });
    s.refresh_all();

    // 1. Clean eligible note in default notebook.
    let ok_id = s.create_new_note(false);
    s.set_editor_title("Quarterly Plan".to_owned());
    let _ = s.save_active_note();

    // 2. Excluded-tag note (nested tag).
    let ex_tag_id = s.create_new_note(false);
    s.add_tag_to_active_note("secret/finance");

    // 3. Excluded-notebook note.
    s.nav = SidebarNav::Notebook(excluded_nb);
    let ex_nb_id = s.create_new_note(false);

    // 4. Encrypted note (even while unlocked).
    s.nav = SidebarNav::Notebook(default_nb);
    let enc_id = s.create_encrypted_note("pw").unwrap();

    // 5. Recycled note.
    let trash_id = s.create_new_note(false);
    s.note_store.delete_note(&trash_id, false, true).unwrap();
    s.refresh_all();

    // Clear initial demo seed notes except ours? Just filter to Selected of all 5!
    let scope = BatchAiScope::Selected(vec![
        ok_id.clone(),
        ex_tag_id,
        ex_nb_id,
        enc_id,
        trash_id,
    ]);
    let overview = s.ai_bg_overview(&scope);
    assert_eq!(overview.eligible_total, 1);
    assert_eq!(overview.skipped_excluded_or_encrypted, 4);
    assert_eq!(overview.tag.pending, 1);

    let (drafts, skipped) =
        s.ai_collect_bg_drafts(&scope, AiBgTaskKind::Tag, BatchAiFilter::PendingOnly, &AiBgDraftOptions::default());
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].note_id, ok_id);
    assert_eq!(skipped, 4);

    // Marking failed makes FailedOnly pick it up and leaves PendingOnly true until Succeeded.
    let ok_mtime = s.note_store.get_note(&ok_id).unwrap().mtime;
    s.note_store
        .set_ai_note_state(&ok_id, AiBgTaskKind::Tag, ok_mtime, Some("timeout"))
        .unwrap();
    let (failed_drafts, _) =
        s.ai_collect_bg_drafts(&scope, AiBgTaskKind::Tag, BatchAiFilter::FailedOnly, &AiBgDraftOptions::default());
    assert_eq!(failed_drafts.len(), 1);
    assert_eq!(s.ai_bg_overview(&scope).tag.failed, 1);

    // Marking succeeded at current mtime clears Tag pending, until note mtime advances.
    s.note_store
        .set_ai_note_state(&ok_id, AiBgTaskKind::Tag, ok_mtime, None)
        .unwrap();
    assert_eq!(s.ai_bg_overview(&scope).tag.pending, 0);
    assert!(
        s.ai_collect_bg_drafts(&scope, AiBgTaskKind::Tag, BatchAiFilter::PendingOnly, &AiBgDraftOptions::default())
            .0
            .is_empty()
    );
    let mut modified = s.note_store.get_note(&ok_id).unwrap();
    modified.mtime = ok_mtime + 10;
    s.note_store.save_note(&modified, true).unwrap();
    s.refresh_all();
    assert_eq!(
        s.note_store.list_ai_note_states().unwrap()[0].status,
        AiNoteTaskStatus::Succeeded
    );
    assert_eq!(s.ai_bg_overview(&scope).tag.pending, 1);
}

#[test]
fn background_ai_write_backs_replace_summary_losslessly_and_preserve_active_editor() {
    use ds_types::models::{Notebook, OwnerInfo};

    let mut s = ai_ready_state();
    s.locale = UiLocale::En;
    let dst_nb = ObjectId::from("nb_ai_target");
    s.note_store
        .save_notebook(
            &Notebook {
                object_id: dst_nb.clone(),
                remote_object_id: None,
                title: "Research".into(),
                owner: OwnerInfo { uid: 1, display_name: "scott".into() },
                acl: None,
                ver: "1".into(),
                mtime: 1,
                ctime: 1,
                preset: false,
                items: 0,
                stack: None,
                archive: false,
                perm: PermissionLevel::Rw,
            },
            false,
        )
        .unwrap();
    s.refresh_all();

    // Background target note with paragraph + inline image + table preserved.
    let bg_id = s.create_new_note(false);
    s.set_editor_title("Original Title".to_owned());
    s.editor_doc = RichDocument {
        blocks: vec![
            Arc::new(RichBlock::Paragraph {
                runs: vec![crate::rich_model::InlineRun::plain("Body text stays intact")],
                align: BlockAlign::Left,
                indent: 0,
            }),
            Arc::new(RichBlock::InlineImage {
                ref_id: "img_ref_1".to_owned(),
                alt: "diagram".to_owned(),
                width_px: Some(320),
            }),
        ],
    };
    s.mark_editor_dirty();
    s.save_active_note().unwrap();

    // Switch active editor away to a completely different note with unsaved edits.
    let active_id = s.create_new_note(false);
    s.set_editor_title("Active Work".to_owned());
    set_doc(&mut s, "Do not disturb active editor");

    // 1. Background summary run #1 and run #2 must replace cleanly without stacking & keep image!
    let ts1 = AiTitleSummary {
        title: "First".to_owned(),
        summary: "First summary.".to_owned(),
        key_points: vec!["First point".to_owned()],
    };
    assert_eq!(s.ai_bg_apply_summary(&bg_id, &ts1), Ok(None));
    let ts2 = AiTitleSummary {
        title: "Second".to_owned(),
        summary: "Updated summary.".to_owned(),
        key_points: vec!["Updated point".to_owned()],
    };
    assert_eq!(s.ai_bg_apply_summary(&bg_id, &ts2), Ok(None));

    let bg_after = s.note_store.get_note(&bg_id).unwrap();
    assert!(!bg_after.content.contains("First summary."));
    assert!(bg_after.content.contains("Updated summary."));
    assert!(bg_after.content.contains("Body text stays intact"));
    assert!(bg_after.content.contains("img_ref_1"));

    // 2. Tags + optional move.
    assert_eq!(
        s.ai_bg_apply_tags(&bg_id, &["alpha".into(), "BETA".into()], Some(&dst_nb), false),
        Ok((2, false))
    );
    assert_eq!(
        s.ai_bg_apply_tags(&bg_id, &["ALPHA".into(), "gamma".into()], Some(&dst_nb), true),
        Ok((1, true))
    );
    assert_eq!(s.note_store.get_note(&bg_id).unwrap().parent_id, dst_nb);

    // 3. Todos deduplicate case-insensitively across repeated runs.
    let todos = vec![AiExtractedTodo {
        title: "Review metrics".to_owned(),
        due_date: None,
        priority: TodoPriority::High,
        comment: String::new(),
        subtasks: Vec::new(),
    }];
    assert_eq!(s.ai_bg_apply_todos(&bg_id, &todos), Ok(1));
    assert_eq!(s.ai_bg_apply_todos(&bg_id, &todos), Ok(0));

    // 4. Title update.
    assert_eq!(s.ai_bg_apply_title(&bg_id, "Refined Bg Title"), Ok(false));
    assert_eq!(s.note_store.get_note(&bg_id).unwrap().title, "Refined Bg Title");

    // 5. Copy-mode background translation creates new note in target notebook without stealing focus!
    let (copy_id, touched) = s
        .ai_bg_apply_translation(&bg_id, "日本語", "# 翻訳見出し\n\n翻訳本文", false, false, None)
        .unwrap();
    assert!(!touched);
    assert_ne!(copy_id, bg_id);
    let copy = s.note_store.get_note(&copy_id).unwrap();
    assert_eq!(copy.title, "Refined Bg Title (日本語)");
    assert_eq!(copy.parent_id, dst_nb);

    // Active note buffer remains untouched throughout all background operations.
    assert_eq!(s.active_note.as_ref().unwrap().object_id, active_id);
    assert_eq!(s.editor_title, "Active Work");
    assert!(s.editor_doc.plain_text().contains("Do not disturb"));
}

#[test]
fn truncated_translation_is_rejected_without_overwriting_or_creating_copy() {
    let mut s = ai_ready_state();
    let id = s.create_new_note(false);
    set_doc(&mut s, "Original full note body");
    s.mark_editor_dirty();
    s.save_active_note().unwrap();

    let before = s.note_store.get_note(&id).unwrap().content;
    assert_eq!(
        s.ai_bg_apply_translation(&id, "English", "Partial", true, true, None),
        Err(AiBlock::TruncatedOutput)
    );
    assert_eq!(
        s.ai_bg_apply_translation(&id, "English", "Partial", false, true, None),
        Err(AiBlock::TruncatedOutput)
    );
    assert_eq!(s.note_store.get_note(&id).unwrap().content, before);
}

#[test]
fn background_tasks_preserve_other_kinds_freshness_and_skip_unchanged_title() {
    let tmp = tempfile::tempdir().unwrap();
    let mut s = AppState::open_local(tmp.path()).unwrap();
    s.ai_update_settings(|ai| {
        ai.enabled = true;
        ai.upsert_profile(AiProviderProfile::default_ollama(), true);
    });
    let id = s.create_new_note(false);
    s.set_editor_title("Keep Same Title".to_owned());
    set_doc(&mut s, "Original content for freshness check");
    s.mark_editor_dirty();
    s.save_active_note().unwrap();

    // Force an older mtime so subsequent writes strictly advance mtime.
    let mut aged = s.note_store.get_note(&id).unwrap();
    aged.mtime = 1_700_000_000;
    s.note_store.save_note(&aged, false).unwrap();
    s.open_note(&id);
    s.editor_dirty = false;

    // Seed another note active so `id` takes the background path too.
    let _other = s.create_new_note(false);

    let scope = BatchAiScope::Selected(vec![id.clone()]);
    assert_eq!(s.ai_bg_apply_tags(&id, &["tagA".into()], None, false), Ok((1, false)));
    let after_tag_mtime = s.note_store.get_note(&id).unwrap().mtime;
    assert!(after_tag_mtime > 1_700_000_000);

    // Force older mtime again after tagging, then apply summary & check Tag stays fresh!
    let mut aged2 = s.note_store.get_note(&id).unwrap();
    aged2.mtime = 1_700_000_100;
    s.note_store.save_note(&aged2, false).unwrap();
    s.note_store
        .set_ai_note_state(&id, AiBgTaskKind::Tag, aged2.mtime, None)
        .unwrap();
    let ts = AiTitleSummary {
        title: "Keep Same Title".to_owned(),
        summary: "Concise summary.".to_owned(),
        key_points: vec!["One".to_owned()],
    };
    assert_eq!(s.ai_bg_apply_summary(&id, &ts), Ok(None));
    let after_sum_mtime = s.note_store.get_note(&id).unwrap().mtime;
    assert!(after_sum_mtime > aged2.mtime);

    // Unchanged title must NOT write back or advance mtime.
    assert_eq!(s.ai_bg_apply_title(&id, "Keep Same Title"), Ok(false));
    assert_eq!(s.note_store.get_note(&id).unwrap().mtime, after_sum_mtime);

    s.refresh_all();
    let ov = s.ai_bg_overview(&scope);
    assert_eq!(ov.tag.pending, 0, "tag freshness must survive summary write-back");
    assert_eq!(ov.summary.pending, 0);
    assert_eq!(ov.title.pending, 0);

    // Real unsaved user edit on active note must NOT advance other kinds' freshness.
    s.open_note(&id);
    s.editor_dirty = true;
    let mut aged3 = s.note_store.get_note(&id).unwrap();
    aged3.mtime = 1_700_000_200;
    s.note_store.save_note(&aged3, false).unwrap();
    s.note_store
        .set_ai_note_state(&id, AiBgTaskKind::Tag, aged3.mtime, None)
        .unwrap();
    s.active_note.as_mut().unwrap().mtime = aged3.mtime;
    let _ = s.ai_bg_apply_title(&id, "Renamed By AI While Dirty").unwrap();
    s.refresh_all();
    assert_eq!(s.ai_bg_overview(&scope).tag.pending, 1);
}

#[test]
fn summary_stripping_preserves_user_authored_summary_quote() {
    let user_md = "> 摘要：我手写的内容\n\n- 要点 A\n\n---\n\n正文段落";
    let user_doc = markdown_to_rich_doc(user_md);
    assert_eq!(strip_leading_ai_summary_count(&user_doc.blocks), 0);
    assert_eq!(strip_leading_ai_summary_blocks(&user_doc.blocks).len(), user_doc.blocks.len());

    let mut s = ai_ready_state();
    s.locale = UiLocale::ZhCn;
    let id = s.create_new_note(false);
    s.editor_doc = user_doc.clone();
    s.mark_editor_dirty();
    s.save_active_note().unwrap();

    let ts = AiTitleSummary {
        title: "T".to_owned(),
        summary: "AI 生成的摘要".to_owned(),
        key_points: vec!["AI 要点".to_owned()],
    };
    let delta = s.ai_bg_apply_summary(&id, &ts).unwrap().expect("active delta");
    assert_eq!(delta.stripped_blocks, 0);
    assert!(delta.inserted_blocks >= 2);
    let plain = s.editor_doc.plain_text();
    assert!(plain.contains("我手写的内容"));
    assert!(plain.contains("AI 生成的摘要"));
    assert!(plain.contains("正文段落"));

    // Second AI summary replaces ONLY the AI callout, still preserving user quote below it!
    let ts2 = AiTitleSummary {
        title: "T".to_owned(),
        summary: "第二版 AI 摘要".to_owned(),
        key_points: vec![],
    };
    let delta2 = s.ai_bg_apply_summary(&id, &ts2).unwrap().expect("second active delta");
    assert!(delta2.stripped_blocks >= 2);
    let plain2 = s.editor_doc.plain_text();
    assert!(!plain2.contains("AI 生成的摘要"));
    assert!(plain2.contains("第二版 AI 摘要"));
    assert!(plain2.contains("我手写的内容"));
}

#[test]
fn overwrite_translation_rejects_stale_claim_on_active_and_inactive_notes() {
    let mut s = ai_ready_state();
    let id = s.create_new_note(false);
    set_doc(&mut s, "Initial body v1");
    s.mark_editor_dirty();
    s.save_active_note().unwrap();

    let live_html = s.editor_doc.to_html();
    let claim_active = BgNoteClaimSnapshot {
        claimed_mtime: s.active_note.as_ref().unwrap().mtime,
        claimed_active_revision: Some(s.editor_revision),
        claimed_content_hash: hash_note_content(&live_html),
    };
    s.mutate_editor_block(0, |b| {
        *b = RichBlock::Paragraph {
            runs: vec![crate::rich_model::InlineRun::plain("User typed v2")],
            align: BlockAlign::Left,
            indent: 0,
        };
    });
    assert_eq!(
        s.ai_bg_apply_translation(&id, "EN", "Translated v1", true, false, Some(&claim_active)),
        Err(AiBlock::Stale)
    );
    assert!(s.editor_doc.plain_text().contains("User typed v2"));

    // Inactive note changed on disk between claim and apply.
    let bg_id = s.create_new_note(false);
    set_doc(&mut s, "BG body v1");
    s.mark_editor_dirty();
    s.save_active_note().unwrap();
    let bg_snap = s.note_store.get_note(&bg_id).unwrap();
    let claim_inactive = BgNoteClaimSnapshot {
        claimed_mtime: bg_snap.mtime,
        claimed_active_revision: None,
        claimed_content_hash: hash_note_content(&bg_snap.content),
    };
    let _switch = s.create_new_note(false);
    let mut updated = bg_snap;
    updated.content = "<p>BG body edited externally</p>".to_owned();
    s.blob_store
        .put_note_content(&updated.object_id, updated.content.as_bytes())
        .unwrap();
    s.note_store.save_note(&updated, false).unwrap();
    assert_eq!(
        s.ai_bg_apply_translation(&bg_id, "EN", "Old translation", true, false, Some(&claim_inactive)),
        Err(AiBlock::Stale)
    );
    assert!(s.note_store.get_note(&bg_id).unwrap().content.contains("edited externally"));
}

#[test]
fn translated_copies_clone_attachments_and_preserve_image_references() {
    let mut s = ai_ready_state();
    let src_id = s.create_new_note(false);
    let att = s
        .attach_file_to_active_note("chart.png", b"FAKE_PNG_BYTES")
        .expect("attach image");
    let ref_key = att.ref_id.clone().unwrap();
    let _other = s.create_new_note(false);

    let (copy_id, touched) = s
        .ai_bg_apply_translation(
            &src_id,
            "EN",
            &format!("Translated body\n\n![chart](notestation-img://{ref_key})"),
            false,
            false,
            None,
        )
        .unwrap();
    assert!(!touched);
    let copy = s.note_store.get_note(&copy_id).unwrap();
    assert_eq!(copy.attachments.len(), 1);
    let cloned_att = copy.attachments.values().next().unwrap();
    assert_ne!(cloned_att.file_id, att.file_id);
    assert_eq!(s.blob_store.get_attachment(&cloned_att.file_id).unwrap(), b"FAKE_PNG_BYTES");

    // Interactive Save as New Note helper also clones attachments.
    let interactive_id = s.ai_create_note_with_body_and_attachments(
        "Interactive Copy",
        "Interactive translated text",
        &["tr".into()],
        &copy.attachments,
    );
    let inter_note = s.note_store.get_note(&interactive_id).unwrap();
    assert_eq!(inter_note.attachments.len(), 1);
    let inter_att = inter_note.attachments.values().next().unwrap();
    assert_ne!(inter_att.file_id, cloned_att.file_id);
    assert_eq!(s.blob_store.get_attachment(&inter_att.file_id).unwrap(), b"FAKE_PNG_BYTES");
}

#[test]
fn session_reset_and_invalidate_bump_seq_and_filter_and_scope_checks_are_strict() {
    let mut session = AiSession::default();
    let s0 = session.seq;
    session.rewrite = AiTask::Loading;
    session.reset_workflows();
    assert_ne!(session.seq, s0);
    assert!(matches!(session.rewrite, AiTask::Idle));

    let s1 = session.seq;
    session.rewrite = AiTask::Loading;
    session.invalidate_rewrite();
    assert_ne!(session.seq, s1);
    assert!(matches!(session.rewrite, AiTask::Idle));

    let mut s = ai_ready_state();
    assert!(!s.has_active_list_filters());
    s.search_query.title = Some("needle".into());
    assert!(s.has_active_list_filters());
    s.search_query = SearchQuery::default();
    s.search_query.mtime_from = Some(100);
    assert!(s.has_active_list_filters());
    s.search_query = SearchQuery::default();
    s.search_query.include_archive = true;
    assert!(s.has_active_list_filters());

    s.nav = SidebarNav::AllNotes;
    assert_eq!(
        s.resolve_bg_scope(AiBgScopeChoice::CurrentNotebook),
        BatchAiScope::Selected(Vec::new())
    );
    assert!(s.current_scope_notebook().is_none());
}

#[test]
fn queue_counts_and_scoped_translate_failed_exceed_500_rows() {
    let tmp = tempfile::tempdir().unwrap();
    let mut s = AppState::open_local(tmp.path()).unwrap();
    s.ai_update_settings(|ai| {
        ai.enabled = true;
        ai.upsert_profile(AiProviderProfile::default_ollama(), true);
    });
    let id1 = s.create_new_note(false);
    let id2 = s.create_new_note(false);
    // Insert 520 queued-then-completed rows via distinct synthetic translate target_lang values.
    let mut drafts = Vec::with_capacity(520);
    for i in 0..520 {
        drafts.push(AiBackgroundJobDraft {
            note_id: id1.clone(),
            kind: AiBgTaskKind::Translate,
            target_lang: Some(format!("lang-{i}")),
            overwrite_target: false,
            prompt_id: None,
            custom_instruction: None,
        });
    }
    assert_eq!(s.note_store.enqueue_ai_jobs(&drafts).unwrap(), 520);
    for _ in 0..520 {
        let j = s.note_store.claim_next_ai_job().unwrap().unwrap();
        s.note_store
            .complete_ai_job(j.id, &j.note_id, j.kind, 1, None)
            .unwrap();
    }
    // Fail one Tag job on id2 and one Translate job on id2.
    s.note_store
        .enqueue_ai_jobs(&[
            AiBackgroundJobDraft {
                note_id: id2.clone(),
                kind: AiBgTaskKind::Tag,
                target_lang: None,
                overwrite_target: false,
                prompt_id: None,
                custom_instruction: None,
            },
            AiBackgroundJobDraft {
                note_id: id2.clone(),
                kind: AiBgTaskKind::Translate,
                target_lang: Some("ja".into()),
                overwrite_target: false,
                prompt_id: None,
                custom_instruction: None,
            },
        ])
        .unwrap();
    for _ in 0..2 {
        let j = s.note_store.claim_next_ai_job().unwrap().unwrap();
        s.note_store
            .complete_ai_job(j.id, &j.note_id, j.kind, 1, Some("boom"))
            .unwrap();
    }
    s.bump_ai_bg_revision();
    let counts = s.ai_bg_queue_counts_cached();
    assert_eq!(counts.completed, 520);
    assert_eq!(counts.failed, 2);
    // Only id2 has a failed Translate job; id1 scope must show translate_failed == 0.
    let ov1 = s.ai_bg_overview(&BatchAiScope::Selected(vec![id1]));
    assert_eq!(ov1.completed, 520);
    assert_eq!(ov1.failed, 2);
    assert_eq!(ov1.translate_failed, 0);
    let ov2 = s.ai_bg_overview(&BatchAiScope::Selected(vec![id2]));
    assert_eq!(ov2.translate_failed, 1);
}

#[test]
fn batch_rewrite_resolves_templates_collects_drafts_and_applies_safely() {
    use ds_types::{AiPromptScope, AiPromptTemplate};

    let mut s = ai_ready_state();
    // Auto-reads built-in default template.
    assert_eq!(
        s.resolve_batch_rewrite_prompt_id(None).as_deref(),
        Some("rewrite_polish")
    );
    // Rejects MultiNote templates and falls back cleanly.
    assert_eq!(
        s.resolve_batch_rewrite_prompt_id(Some("synthesize_brief")).as_deref(),
        Some("rewrite_polish")
    );
    // Falls back cleanly when a deleted/missing template ID is passed.
    assert_eq!(
        s.resolve_batch_rewrite_prompt_id(Some("missing_tpl")).as_deref(),
        Some("rewrite_polish")
    );
    // Automatically picks up custom templates and preserves valid selection.
    s.ai_update_settings(|ai| {
        ai.upsert_custom_prompt(AiPromptTemplate {
            id: "custom_clarity".to_owned(),
            name: "Clarity Template".to_owned(),
            description: "Make crisp".to_owned(),
            system_prompt: "Editor".to_owned(),
            user_template: "Clarify:\n{{content}}".to_owned(),
            scope: AiPromptScope::Note,
            builtin: false,
        });
    });
    assert_eq!(
        s.resolve_batch_rewrite_prompt_id(Some("custom_clarity")).as_deref(),
        Some("custom_clarity")
    );

    // Prepare writable note with attachment, read-only note, and encrypted note.
    let rw_id = s.create_new_note(false);
    s.set_editor_title("Draft Spec".to_owned());
    let att = s
        .attach_file_to_active_note("spec.png", b"SPEC_BYTES")
        .expect("attach");
    let ref_key = att.ref_id.clone().unwrap();

    let ro_id = s.create_new_note(false);
    let mut ro_note = s.note_store.get_note(&ro_id).unwrap();
    ro_note.perm = PermissionLevel::Ro;
    s.note_store.save_note(&ro_note, false).unwrap();

    let enc_id = s.create_encrypted_note("pw").unwrap();
    let active_id = s.create_new_note(false);
    s.set_editor_title("Active Untouched".to_owned());
    set_doc(&mut s, "Keep editing");
    s.refresh_all();

    let scope = BatchAiScope::Selected(vec![rw_id.clone(), ro_id.clone(), enc_id]);
    // Copy mode allows read-only note, always skips encrypted note, and populates template metadata.
    let (copy_drafts, copy_skipped) = s.ai_collect_bg_drafts(
        &scope,
        AiBgTaskKind::Rewrite,
        BatchAiFilter::PendingOnly,
        &AiBgDraftOptions {
            prompt_id: Some("custom_clarity"),
            overwrite_target: false,
            ..AiBgDraftOptions::default()
        },
    );
    assert_eq!(copy_drafts.len(), 2);
    assert_eq!(copy_skipped, 1);
    assert_eq!(copy_drafts[0].prompt_id.as_deref(), Some("custom_clarity"));
    assert!(!copy_drafts[0].overwrite_target);

    // Overwrite mode additionally skips read-only note.
    let (ow_drafts, ow_skipped) = s.ai_collect_bg_drafts(
        &scope,
        AiBgTaskKind::Rewrite,
        BatchAiFilter::AllEligible,
        &AiBgDraftOptions {
            custom_instruction: Some("Polish tone"),
            overwrite_target: true,
            ..AiBgDraftOptions::default()
        },
    );
    assert_eq!(ow_drafts.len(), 1);
    assert_eq!(ow_drafts[0].note_id, rw_id);
    assert_eq!(ow_drafts[0].custom_instruction.as_deref(), Some("Polish tone"));
    assert!(ow_drafts[0].overwrite_target);
    assert_eq!(ow_skipped, 2);

    // Failed rewrite job populates rewrite_failed and FailedOnly draft selection.
    assert_eq!(s.note_store.enqueue_ai_jobs(&ow_drafts).unwrap(), 1);
    let j = s.note_store.claim_next_ai_job().unwrap().unwrap();
    s.note_store
        .complete_ai_job(j.id, &j.note_id, j.kind, 1, Some("timeout"))
        .unwrap();
    s.bump_ai_bg_revision();
    let ov = s.ai_bg_overview(&scope);
    assert_eq!(ov.rewrite_failed, 1);
    let (failed_drafts, _) = s.ai_collect_bg_drafts(
        &scope,
        AiBgTaskKind::Rewrite,
        BatchAiFilter::FailedOnly,
        &AiBgDraftOptions {
            prompt_id: Some("custom_clarity"),
            overwrite_target: false,
            ..AiBgDraftOptions::default()
        },
    );
    assert_eq!(failed_drafts.len(), 1);
    assert_eq!(failed_drafts[0].note_id, rw_id);

    // Copy-mode apply clones attachments and leaves active editor untouched.
    let (copy_id, touched) = s
        .ai_bg_apply_rewrite(
            &rw_id,
            "Clarity Template",
            &format!("Polished spec\n\n![spec](notestation-img://{ref_key})"),
            false,
            false,
            None,
        )
        .unwrap();
    assert!(!touched);
    let copy = s.note_store.get_note(&copy_id).unwrap();
    assert_eq!(copy.title, "Draft Spec (Clarity Template)");
    assert_eq!(copy.attachments.len(), 1);
    let cloned_att = copy.attachments.values().next().unwrap();
    assert_ne!(cloned_att.file_id, att.file_id);
    assert_eq!(
        s.blob_store.get_attachment(&cloned_att.file_id).unwrap(),
        b"SPEC_BYTES"
    );
    assert_eq!(s.active_note.as_ref().unwrap().object_id, active_id);
    assert_eq!(s.editor_title, "Active Untouched");

    // Overwrite mode rejects truncated, empty, and stale claims, and supports single undo when active.
    assert_eq!(
        s.ai_bg_apply_rewrite(&active_id, "Polish", "Partial", true, true, None),
        Err(AiBlock::TruncatedOutput)
    );
    assert_eq!(
        s.ai_bg_apply_rewrite(&active_id, "Polish", "   ", true, false, None),
        Err(AiBlock::EmptyOutput)
    );
    s.mark_editor_dirty();
    s.save_active_note().unwrap();
    let stale_claim = BgNoteClaimSnapshot {
        claimed_mtime: s.active_note.as_ref().unwrap().mtime,
        claimed_active_revision: Some(s.editor_revision.wrapping_sub(1)),
        claimed_content_hash: hash_note_content(&s.editor_doc.to_html()),
    };
    assert_eq!(
        s.ai_bg_apply_rewrite(&active_id, "Polish", "Stale rewrite", true, false, Some(&stale_claim)),
        Err(AiBlock::Stale)
    );
    let fresh_claim = BgNoteClaimSnapshot {
        claimed_mtime: s.active_note.as_ref().unwrap().mtime,
        claimed_active_revision: Some(s.editor_revision),
        claimed_content_hash: hash_note_content(&s.editor_doc.to_html()),
    };
    let (applied_id, touched_active) = s
        .ai_bg_apply_rewrite(
            &active_id,
            "Polish",
            "Rewritten active body",
            true,
            false,
            Some(&fresh_claim),
        )
        .unwrap();
    assert_eq!(applied_id, active_id);
    assert!(touched_active);
    assert!(s.editor_doc.plain_text().contains("Rewritten active body"));
    assert!(s.editor_undo());
    assert!(s.editor_doc.plain_text().contains("Keep editing"));
}
