//! Realistic large-dataset WAL SQLite sidebar benchmark (`ds_sidebar_bench`).
//!
//! Benchmarks the legacy pre-upgrade sidebar path (5 separate DB queries + 2x `list_notes`
//! scans per frame + per-frame `BTreeMap`/`BTreeSet`/todo loops + eager row build) against
//! `SqliteNoteStore::load_sidebar_snapshot` + `SidebarTreeCache` + 28-row `uniform_list` slice.

#![forbid(unsafe_code)]

use ds_app::i18n_ui::{UiLocale, tr};
use ds_app::sidebar_tree::{SidebarRow, SidebarTreeCache, SidebarTreeInput};
use ds_storage::SqliteNoteStore;
use ds_types::id::ObjectId;
use ds_types::models::{
    Attachment, Note, NoteSortBy, Notebook, OwnerInfo, PermissionLevel, Shortcut, SmartNotebook,
    SortDirection, Tag, Todo, TodoPriority,
};
use ds_types::traits::NoteStore;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::hint::black_box;
use std::path::PathBuf;
use std::time::Instant;

const VIEWPORT_ROWS: usize = 28;

struct TempBenchDir(PathBuf);
impl TempBenchDir {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("ds-sidebar-bench-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp bench dir");
        Self(dir)
    }
}
impl Drop for TempBenchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn populate_bench_db(store: &SqliteNoteStore, now: i64) {
    let mut notebooks = Vec::with_capacity(500);
    for i in 0..400usize {
        let stack = format!("Stack_{:02}", i / 8);
        notebooks.push(make_nb(
            &format!("nb_s_{i:03}"),
            &format!("Stacked Notebook {i:03}"),
            "scott",
            Some(stack),
            false,
            i == 0,
            now,
        ));
    }
    for i in 0..50usize {
        notebooks.push(make_nb(
            &format!("nb_u_{i:02}"),
            &format!("Unstacked Notebook {i:02}"),
            "scott",
            None,
            false,
            false,
            now,
        ));
    }
    for i in 0..30usize {
        notebooks.push(make_nb(
            &format!("nb_a_{i:02}"),
            &format!("Archived Notebook {i:02}"),
            "scott",
            None,
            true,
            false,
            now,
        ));
    }
    for i in 0..20usize {
        let owner = format!("owner_{}", i / 4);
        notebooks.push(make_nb(
            &format!("nb_j_{i:02}"),
            &format!("Joined Notebook {i:02}"),
            &owner,
            None,
            false,
            false,
            now,
        ));
    }
    for nb in &notebooks {
        store.save_notebook(nb, false).expect("save notebook");
    }

    let mut tag_pool = Vec::with_capacity(500);
    for d in 0..10usize {
        for t in 0..5usize {
            for k in 0..10usize {
                tag_pool.push(format!("domain_{d:02}/team_{t:02}/topic_{k:02}"));
            }
        }
    }

    for i in 0..5000usize {
        let nb = &notebooks[i % notebooks.len()];
        let recycle = i >= 4750;
        let t1 = tag_pool[i % 500].clone();
        let t2 = tag_pool[(i * 7 + 13) % 500].clone();
        let mut attachments = BTreeMap::new();
        if i < 1500 {
            let fid = ObjectId::from(format!("att_{i:04}"));
            attachments.insert(
                fid.as_str().to_owned(),
                Attachment {
                    file_id: fid,
                    remote_file_id: None,
                    parent_id: ObjectId::from(format!("note_{i:04}")),
                    md5: "d41d8cd98f00b204e9800998ecf8427e".to_owned(),
                    path: format!("blobs/att_{i:04}.bin"),
                    filename: format!("doc_{i:04}.pdf"),
                    size: 4096,
                    width: 0,
                    height: 0,
                    mime_type: "application/pdf".to_owned(),
                    ctime: now,
                    ref_id: None,
                    pdf_ref: None,
                    url: None,
                    progress: 100,
                    encrypt: false,
                    extra: None,
                },
            );
        }
        let note = Note {
            object_id: ObjectId::from(format!("note_{i:04}")),
            remote_object_id: None,
            parent_id: nb.object_id.clone(),
            title: format!("Benchmark Note {i:04}"),
            brief: format!("Benchmark brief preview text for note {i:04}"),
            content: "<div>Benchmark body</div>".to_owned(),
            thumb: None,
            thumb_path: None,
            thumb_url: None,
            source_url: None,
            latitude: None,
            longitude: None,
            location: None,
            owner: OwnerInfo { uid: 1024, display_name: "scott".to_owned() },
            commit_msg: None,
            acl: None,
            perm: PermissionLevel::Rw,
            ver: "1".to_owned(),
            mtime: now - i as i64,
            ctime: now - i as i64,
            recycle,
            encrypt: false,
            token: None,
            individual_joined: false,
            individual_shared: false,
            archive: nb.archive,
            empty: false,
            tags: vec![t1, t2],
            attachments,
        };
        store.save_note(&note, false).expect("save note");
    }

    for i in 0..50usize {
        let smart = SmartNotebook {
            object_id: ObjectId::from(format!("smart_{i:02}")),
            remote_object_id: None,
            title: format!("Smart View {i:02}"),
            owner: OwnerInfo { uid: 1024, display_name: "scott".to_owned() },
            acl: None,
            mtime: now,
            ctime: now,
            link_id: None,
            query: r#"{"keyword":"Benchmark"}"#.to_owned(),
            category: "smart".to_owned(),
            perm: PermissionLevel::Rw,
        };
        store.save_smart_notebook(&smart, false).expect("save smart");
    }
    for i in 0..200usize {
        let sc = Shortcut {
            ref_object_id: format!("note_{i:04}"),
            owner: 1024,
            owner_name: "scott".to_owned(),
            category: "note".to_owned(),
            title: format!("Shortcut {i:03}"),
        };
        store.save_shortcut(&sc, false).expect("save shortcut");
    }
    for i in 0..200usize {
        let todo = Todo {
            object_id: ObjectId::from(format!("todo_{i:03}")),
            remote_object_id: None,
            title: format!("Task {i:03}"),
            done: i % 4 == 0,
            due_date: Some(if i % 3 == 0 { now - 3600 } else { now + 86_400 }),
            priority: TodoPriority::Medium,
            reminder_offset: None,
            note_id: None,
            new_add: false,
            star: i % 5 == 0,
            parent_id: None,
            comment: String::new(),
            subtasks: Vec::new(),
        };
        store.save_todo(&todo, false).expect("save todo");
    }
}

fn make_nb(
    id: &str,
    title: &str,
    owner: &str,
    stack: Option<String>,
    archive: bool,
    preset: bool,
    now: i64,
) -> Notebook {
    Notebook {
        object_id: ObjectId::from(id),
        remote_object_id: None,
        title: title.to_owned(),
        owner: OwnerInfo { uid: 1024, display_name: owner.to_owned() },
        acl: None,
        ver: "1".to_owned(),
        mtime: now,
        ctime: now,
        preset,
        stack,
        archive,
        perm: PermissionLevel::Rw,
        items: 0,
    }
}

mod legacy {
    use super::*;

    #[allow(dead_code)]
    struct LegacyRow {
        id: String,
        label: String,
        count: Option<String>,
        indent: usize,
    }

    pub(super) struct LegacyData {
        pub notebooks: Vec<Notebook>,
        pub smart_notebooks: Vec<SmartNotebook>,
        pub tags: Vec<Tag>,
        pub shortcuts: Vec<Shortcut>,
        pub todos: Vec<Todo>,
    }

    pub(super) fn load_db(store: &SqliteNoteStore) -> LegacyData {
        LegacyData {
            notebooks: store.list_notebooks().unwrap_or_default(),
            smart_notebooks: store.list_smart_notebooks().unwrap_or_default(),
            tags: store.list_tags().unwrap_or_default(),
            shortcuts: store.list_shortcuts().unwrap_or_default(),
            todos: store.list_todos().unwrap_or_default(),
        }
    }

    pub(super) fn render_frame(
        store: &SqliteNoteStore,
        data: &LegacyData,
        collapsed: &HashSet<String>,
    ) -> usize {
        let total_notes = store
            .list_notes(None, false, NoteSortBy::Mtime, SortDirection::Desc)
            .map(|v| v.len())
            .unwrap_or(0);
        let trash_count = store
            .list_notes(None, true, NoteSortBy::Mtime, SortDirection::Desc)
            .map(|v| v.len())
            .unwrap_or(0);
        let active_todos = data.todos.iter().filter(|t| !t.done).count();
        let starred_todos = data.todos.iter().filter(|t| !t.done && t.star).count();
        let now = chrono::Utc::now().timestamp();
        let overdue_todos = data
            .todos
            .iter()
            .filter(|t| !t.done && t.due_date.is_some_and(|d| d < now))
            .count();

        let mut stack_groups: BTreeMap<String, Vec<&Notebook>> = BTreeMap::new();
        let mut unstacked = Vec::new();
        let mut archived = Vec::new();
        let mut joined_by_owner: BTreeMap<String, Vec<&Notebook>> = BTreeMap::new();
        for nb in &data.notebooks {
            if nb.archive {
                archived.push(nb);
            } else if nb.owner.display_name != "scott" {
                joined_by_owner.entry(nb.owner.display_name.clone()).or_default().push(nb);
            } else if let Some(stack) = &nb.stack {
                stack_groups.entry(stack.clone()).or_default().push(nb);
            } else {
                unstacked.push(nb);
            }
        }

        let locale = UiLocale::En;
        let mut rows = Vec::new();
        rows.push(LegacyRow { id: "nav-favorites".into(), label: tr(locale, "favorites").into(), count: Some(format!("{}", data.shortcuts.len())), indent: 0 });
        rows.push(LegacyRow { id: "nav-sec-todo".into(), label: tr(locale, "todo_list").to_uppercase(), count: None, indent: 0 });
        rows.push(LegacyRow { id: "nav-todo-all".into(), label: tr(locale, "all_tasks").into(), count: Some(format!("{active_todos}")), indent: 1 });
        rows.push(LegacyRow { id: "nav-todo-starred".into(), label: tr(locale, "starred").into(), count: Some(format!("{starred_todos}")), indent: 1 });
        rows.push(LegacyRow { id: "nav-todo-overdue".into(), label: tr(locale, "overdue").into(), count: Some(format!("{overdue_todos}")), indent: 1 });
        rows.push(LegacyRow { id: "nav-sec-notes".into(), label: tr(locale, "notes_sec").to_uppercase(), count: None, indent: 0 });
        rows.push(LegacyRow { id: "nav-all-notes".into(), label: tr(locale, "all_notes").into(), count: Some(format!("{total_notes}")), indent: 0 });
        rows.push(LegacyRow { id: "nav-shared-notes".into(), label: tr(locale, "shared_notes").into(), count: None, indent: 0 });
        rows.push(LegacyRow { id: "nav-sec-nb".into(), label: tr(locale, "notebooks").to_uppercase(), count: None, indent: 0 });

        for (stack_idx, (stack_name, nbs)) in stack_groups.iter().enumerate() {
            let is_col = collapsed.contains(stack_name);
            rows.push(LegacyRow { id: format!("nav-stack-{stack_idx}"), label: stack_name.clone(), count: Some(format!("{}", nbs.len())), indent: 0 });
            if !is_col {
                for (i, nb) in nbs.iter().enumerate() {
                    rows.push(LegacyRow { id: format!("nav-snb-{stack_idx}-{i}"), label: nb.title.clone(), count: Some(format!("{}", nb.items)), indent: 1 });
                }
            }
        }
        for (i, nb) in unstacked.iter().enumerate() {
            rows.push(LegacyRow { id: format!("nav-nb-{i}"), label: nb.title.clone(), count: Some(format!("{}", nb.items)), indent: 0 });
        }
        for (i, sm) in data.smart_notebooks.iter().enumerate() {
            rows.push(LegacyRow { id: format!("nav-smart-{i}"), label: sm.title.clone(), count: None, indent: 0 });
        }
        for (i, nb) in archived.iter().enumerate() {
            rows.push(LegacyRow { id: format!("nav-arch-{i}"), label: nb.title.clone(), count: Some(format!("{}", nb.items)), indent: 0 });
        }
        for (i, (owner, nbs)) in joined_by_owner.iter().enumerate() {
            rows.push(LegacyRow { id: format!("nav-joined-{i}"), label: format!("@{owner}"), count: Some(format!("{}", nbs.len())), indent: 0 });
        }
        let mut seen_paths = BTreeSet::new();
        for tag in &data.tags {
            let parts: Vec<&str> = tag.title.split('/').collect();
            for depth in 0..parts.len() {
                let prefix_path = parts[..=depth].join("/");
                if seen_paths.insert(prefix_path) {
                    let count = (depth + 1 == parts.len()).then(|| format!("{}", tag.item_count));
                    rows.push(LegacyRow { id: format!("nav-tag-{}", seen_paths.len()), label: parts[depth].to_owned(), count, indent: depth.min(3) });
                }
            }
        }
        rows.push(LegacyRow { id: "nav-recycle-bin".into(), label: tr(locale, "recycle_bin").into(), count: Some(format!("{trash_count}")), indent: 0 });
        black_box(rows).len()
    }
}

fn prep_viewport(rows: &[SidebarRow]) -> usize {
    let mut count = 0usize;
    for row in rows.iter().take(VIEWPORT_ROWS) {
        match row {
            SidebarRow::NavItem { label, count: c, .. } => {
                black_box((label.clone(), c.clone()));
            }
            SidebarRow::SectionHeader { label, .. }
            | SidebarRow::NotebooksHeader { label } => {
                black_box(label.clone());
            }
            SidebarRow::Stack { name, count: c, collapsed, .. } => {
                black_box((name.clone(), c.clone(), *collapsed));
            }
            SidebarRow::Notebook { title, count: c, indent, preset, .. } => {
                black_box((title.clone(), c.clone(), *indent, *preset));
            }
            SidebarRow::SmartNotebook { title, .. } => {
                black_box(title.clone());
            }
            SidebarRow::ArchiveNotebook { title, count: c, .. } => {
                black_box((title.clone(), c.clone()));
            }
            SidebarRow::JoinedOwner { label, count: c, .. } => {
                black_box((label.clone(), c.clone()));
            }
            SidebarRow::TagsHeader { label, count: c, collapsed } => {
                black_box((label.clone(), c.clone(), *collapsed));
            }
            SidebarRow::Tag { full_path, label, count: c, indent, has_children, collapsed, .. } => {
                black_box((full_path.clone(), label.clone(), c.clone(), *indent, *has_children, *collapsed));
            }
            SidebarRow::RecycleBin { label, count: c } => {
                black_box((label.clone(), c.clone()));
            }
        }
        count += 1;
    }
    count
}

fn main() {
    let tmp = TempBenchDir::new();
    let db_path = tmp.0.join("sidebar_bench.db");
    let store = SqliteNoteStore::open(&db_path).expect("open bench db");
    let now = chrono::Utc::now().timestamp();
    populate_bench_db(&store, now);

    // 1. initial_load_db
    let mut legacy_collapsed = HashSet::new();
    let t_b1 = Instant::now();
    let legacy_data = legacy::load_db(&store);
    let legacy_rows_init = legacy::render_frame(&store, &legacy_data, &legacy_collapsed);
    let b_initial_ms = t_b1.elapsed().as_secs_f64() * 1000.0;
    black_box(legacy_rows_init);

    let mut cache = SidebarTreeCache::default();
    let mut after_collapsed = HashSet::new();
    let empty_collapsed_tags = HashSet::new();
    let t_a1 = Instant::now();
    let snap = store.load_sidebar_snapshot().expect("snapshot");
    let data_rev = 1u64;
    let mut view_rev = 0u64;
    let rows = cache.ensure_at(
        &SidebarTreeInput {
            data_revision: data_rev,
            view_revision: view_rev,
            current_user: "scott",
            locale: UiLocale::En,
            todo_show_badge: true,
            notebooks: &snap.notebooks,
            smart_notebooks: &snap.smart_notebooks,
            tags: &snap.tags,
            shortcuts_count: snap.shortcuts.len(),
            todos: &snap.todos,
            total_active_notes: snap.active_note_count,
            trash_notes: snap.trash_note_count,
            collapsed_stacks: &after_collapsed,
            tags_section_collapsed: false,
            collapsed_tags: &empty_collapsed_tags,
            notebook_order: &[],
            stack_order: &[],
        },
        now,
    );
    black_box(prep_viewport(&rows));
    let a_initial_ms = t_a1.elapsed().as_secs_f64() * 1000.0;

    // 2. steady_frames_100
    let t_b2 = Instant::now();
    for _ in 0..100usize {
        black_box(legacy::render_frame(&store, &legacy_data, &legacy_collapsed));
    }
    let b_steady_ms = t_b2.elapsed().as_secs_f64() * 1000.0;

    let t_a2 = Instant::now();
    for _ in 0..100usize {
        let r = cache.ensure_at(
            &SidebarTreeInput {
                data_revision: data_rev,
                view_revision: view_rev,
                current_user: "scott",
                locale: UiLocale::En,
                todo_show_badge: true,
                notebooks: &snap.notebooks,
                smart_notebooks: &snap.smart_notebooks,
                tags: &snap.tags,
                shortcuts_count: snap.shortcuts.len(),
                todos: &snap.todos,
                total_active_notes: snap.active_note_count,
                trash_notes: snap.trash_note_count,
                collapsed_stacks: &after_collapsed,
                tags_section_collapsed: false,
                collapsed_tags: &empty_collapsed_tags,
                notebook_order: &[],
                stack_order: &[],
            },
            now,
        );
        black_box(prep_viewport(&r));
    }
    let a_steady_ms = t_a2.elapsed().as_secs_f64() * 1000.0;

    // 3. toggle_stack_100
    let t_b3 = Instant::now();
    for i in 0..100usize {
        let key = format!("Stack_{:02}", i % 50);
        if !legacy_collapsed.remove(&key) {
            legacy_collapsed.insert(key);
        }
        black_box(legacy::render_frame(&store, &legacy_data, &legacy_collapsed));
    }
    let b_toggle_ms = t_b3.elapsed().as_secs_f64() * 1000.0;

    let l1_before = cache.level1_rebuilds();
    let t_a3 = Instant::now();
    for i in 0..100usize {
        let key = format!("Stack_{:02}", i % 50);
        if !after_collapsed.remove(&key) {
            after_collapsed.insert(key);
        }
        view_rev += 1;
        let r = cache.ensure_at(
            &SidebarTreeInput {
                data_revision: data_rev,
                view_revision: view_rev,
                current_user: "scott",
                locale: UiLocale::En,
                todo_show_badge: true,
                notebooks: &snap.notebooks,
                smart_notebooks: &snap.smart_notebooks,
                tags: &snap.tags,
                shortcuts_count: snap.shortcuts.len(),
                todos: &snap.todos,
                total_active_notes: snap.active_note_count,
                trash_notes: snap.trash_note_count,
                collapsed_stacks: &after_collapsed,
                tags_section_collapsed: false,
                collapsed_tags: &empty_collapsed_tags,
                notebook_order: &[],
                stack_order: &[],
            },
            now,
        );
        black_box(prep_viewport(&r));
    }
    let a_toggle_ms = t_a3.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(cache.level1_rebuilds(), l1_before, "toggle must not rebuild Level 1");

    // 4. total_session: 1 initial load + 100 steady frames + 20 stack toggles
    let b_total = b_initial_ms + b_steady_ms + b_toggle_ms * 0.2;
    let a_total = a_initial_ms + a_steady_ms + a_toggle_ms * 0.2;

    println!(
        "=== DS Note RS Sidebar Benchmark (500 notebooks, 500 nested tags, 5,000 notes, {} rows) ===",
        rows.len()
    );
    println!("| Metric | Before (ms) | After (ms) | Speedup (x) |");
    println!("| --- | ---: | ---: | ---: |");
    for (name, b, a) in [
        ("initial_load_db", b_initial_ms, a_initial_ms),
        ("steady_frames_100", b_steady_ms, a_steady_ms),
        ("toggle_stack_100", b_toggle_ms, a_toggle_ms),
        ("total_session", b_total, a_total),
    ] {
        println!("| {name} | {b:.2} | {a:.2} | {:.1}x |", b / a.max(0.0001));
    }
}
