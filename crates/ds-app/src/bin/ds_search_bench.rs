//! Realistic 5,000-note WAL SQLite search benchmark (`ds_search_bench`).
//!
//! Benchmarks pre-optimization SQLite search (`IN (SELECT ref_object_id FROM notes_fts ...)` +
//! `files_fts` + uncached `prepare` + per-query settings lookup) and legacy UI refresh/formatting
//! (`list_notes` + eager `ensure_items` + `chrono::DateTime::format`) against the upgraded
//! `NoteSearchIndex`, `search_notes_shared`, `AppState::refresh_note_list_for_search`, and
//! viewport-only `NoteListSnippetPool` formatting.

#![forbid(unsafe_code)]

use ds_app::demo_store::MemoryDemoStore;
use ds_app::i18n_ui::UiLocale;
use ds_app::note_list_cache::NoteListDisplayCache;
use ds_app::state::{AppState, SidebarNav};
use ds_storage::{FsBlobStore, SqliteNoteStore};
use ds_types::{
    Attachment, Note, NoteSortBy, NoteStore, Notebook, ObjectId, OwnerInfo, PermissionLevel,
    SearchQuery, SortDirection,
};
use std::collections::{BTreeMap, HashSet};
use std::hint::black_box;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

const NOTE_COUNT: usize = 5_000;
const VIEWPORT_ROWS: usize = 15;
const ITERS: usize = 40;
const BASE_TS: i64 = 1_740_000_000;

struct TempBenchDir(PathBuf);
impl TempBenchDir {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("ds-search-bench-{}", std::process::id()));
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

const PARAGRAPH_POOL: [&str; 12] = [
    "工程研发团队每周同步记录接口吞吐指标与连接池配置，追踪长尾延迟变化趋势与磁盘随机读写开销。",
    "Distributed storage engines rely on write-ahead logging, compact inverted posting lists, and cache-friendly layouts.",
    "客户端列表渲染采用虚拟化行池按需格式化可见窗口条目，减少非可见区域的字符串拼接与日期格式转换。",
    "Full-text search pipelines tokenize CJK bigrams cleanly alongside ASCII stems to keep phrase queries exact.",
    "项目里程碑评审总结了本周服务端同步队列重构进展，重点核查幂等重传逻辑与本地主键映射一致性。",
    "Database maintenance tasks periodically inspect PRAGMA data_version counters to detect external WAL writers.",
    "移动办公与离线编辑模式下需要保证加密笔记密文隔离，任何全文索引与摘要生成都不得泄露明文载荷。",
    "Query planners evaluate selective metadata constraints early via galloping list intersections and bitsets.",
    "测试方案涵盖了四十余种组合过滤条件，包括子标签层级匹配、笔记本归档开关、回收站隔离以及时间范围。",
    "Cross-platform packaging builds signed universal installers for both Windows x64 and macOS Apple Silicon hosts.",
    "团队知识库整理了季度成本优化清单，围绕内存复用、零拷贝快照与预编译语句缓存降低常驻开销。",
    "Interactive keyword filtering debounces rapid IME composition events cleanly so typing feels instantaneous.",
];

fn populate_corpus(store: &SqliteNoteStore) {
    let mut notebooks = Vec::with_capacity(20);
    for i in 0..20usize {
        let archive = i == 19;
        notebooks.push(Notebook {
            object_id: ObjectId::from(format!("nb_{i:03}")),
            remote_object_id: Some(ObjectId::from(format!("nb_{i:03}"))),
            title: format!("Notebook {i:02} 笔记本"),
            owner: OwnerInfo {
                uid: if i % 5 == 0 { 42 } else { 7 },
                display_name: if i % 5 == 0 {
                    "alice".to_owned()
                } else {
                    "scott".to_owned()
                },
            },
            acl: None,
            ver: "1".to_owned(),
            mtime: BASE_TS - (i as i64 * 100),
            ctime: BASE_TS - 10_000,
            preset: i == 0,
            stack: Some(format!("Stack_{:02}", i / 4)),
            archive,
            perm: PermissionLevel::Rw,
            items: 0,
        });
    }

    let mut notes = Vec::with_capacity(NOTE_COUNT);
    let mut att_texts = Vec::new();

    for i in 0..NOTE_COUNT {
        let nb_idx = i % 20;
        let nb_id = format!("nb_{nb_idx:03}");
        let archive = nb_idx == 19 || i % 37 == 0;
        let recycle = i % 41 == 0;
        let encrypt = i % 53 == 0;

        let mut extra_terms = String::new();
        let mut tags = vec![if i % 3 == 0 {
            "proj/backend".to_owned()
        } else {
            "notes/daily".to_owned()
        }];
        if i % 19 == 0 {
            extra_terms.push_str(" 架构 ");
        }
        if i % 83 == 0 {
            extra_terms.push_str(" 分布式缓存 ");
        }
        if i % 17 == 0 {
            extra_terms.push_str(" performance optimization ");
        }
        if i % 97 == 0 {
            extra_terms.push_str(" 微服务 网关 ");
        }
        if i % 61 == 0 {
            tags.push("proj/rust/perf".to_owned());
            extra_terms.push_str(" 异步 调度 ");
        }

        let title = if encrypt {
            format!("Encrypted Secret #{i:04}")
        } else {
            format!("Note #{i:04} 笔记 {extra_terms}")
        };
        let brief = if encrypt {
            String::new()
        } else {
            format!("Summary {i:04}: {extra_terms} daily worklog and technical notes.")
        };
        let content = if encrypt {
            "U2FsdGVkX1+encryptedpayload0123456789abcdef".to_owned()
        } else {
            let mut body = format!("<p>{title}</p><p>{extra_terms}</p>");
            for k in 0..8usize {
                body.push_str("<p>");
                body.push_str(PARAGRAPH_POOL[(i + k * 5) % PARAGRAPH_POOL.len()]);
                body.push_str("</p>");
            }
            body
        };

        let mut attachments = BTreeMap::new();
        if i % 11 == 0 || i % 197 == 0 {
            let file_id = format!("file_{i:04}");
            let note_id = format!("note_{i:04}");
            attachments.insert(
                file_id.clone(),
                Attachment {
                    file_id: ObjectId::from(file_id.as_str()),
                    remote_file_id: None,
                    parent_id: ObjectId::from(note_id.as_str()),
                    md5: "d41d8cd98f00b204e9800998ecf8427e".to_owned(),
                    path: String::new(),
                    filename: format!("doc_{i:04}.txt"),
                    size: 512,
                    width: 0,
                    height: 0,
                    mime_type: "text/plain".to_owned(),
                    ctime: BASE_TS,
                    ref_id: None,
                    pdf_ref: None,
                    url: None,
                    progress: 100,
                    encrypt: false,
                    extra: None,
                },
            );
            let att_body = if i % 197 == 0 {
                format!("quarterly_audit_token 季度审计附件 #{i:04}")
            } else {
                format!("regular attachment appendix #{i:04}")
            };
            att_texts.push((file_id, note_id, att_body));
        }

        let mtime = BASE_TS - ((i as i64) * 60);
        notes.push(Note {
            object_id: ObjectId::from(format!("note_{i:04}")),
            remote_object_id: Some(ObjectId::from(format!("note_{i:04}"))),
            parent_id: ObjectId::from(nb_id),
            title,
            brief,
            content,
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
            mtime,
            ctime: mtime - 300,
            recycle,
            encrypt,
            token: None,
            individual_joined: false,
            individual_shared: false,
            archive,
            empty: false,
            tags,
            attachments,
        });
    }

    store
        .apply_pull_snapshot_batch(&notebooks, &notes, &[], &[], &[], &[], &[])
        .expect("seed 5000 notes");
    for (fid, nid, txt) in att_texts {
        store
            .index_attachment_text(
                &ObjectId::from(fid.as_str()),
                &ObjectId::from(nid.as_str()),
                "d41d8cd98f00b204e9800998ecf8427e",
                &txt,
            )
            .expect("index attachment text");
    }
}

fn legacy_chrono_short_date(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|dt| dt.format("%m/%d").to_string())
        .unwrap_or_else(|| "—".to_owned())
}

fn bench_storage_workload(
    store: &SqliteNoteStore,
    label: &str,
    q: &SearchQuery,
) -> (usize, f64, f64, f64, f64, f64) {
    let legacy_res = store.search_notes_legacy_baseline(q).expect("legacy search");
    let direct_sql_res = store.search_notes_direct_sql(q, None).expect("direct sql");
    let idx_res = store.search_notes(q).expect("indexed search");
    let shared_res = store.search_notes_shared(q).expect("shared search");

    assert!(!idx_res.is_empty(), "workload '{label}' must have > 0 hits");
    let legacy_ids: Vec<&str> = legacy_res.iter().map(|n| n.object_id.as_str()).collect();
    let direct_ids: Vec<&str> = direct_sql_res.iter().map(|n| n.object_id.as_str()).collect();
    let idx_ids: Vec<&str> = idx_res.iter().map(|n| n.object_id.as_str()).collect();
    let shared_ids: Vec<&str> = shared_res.iter().map(|n| n.object_id.as_str()).collect();
    assert_eq!(legacy_ids, direct_ids, "parity mismatch direct_sql for {label}");
    assert_eq!(legacy_ids, idx_ids, "parity mismatch index for {label}");
    assert_eq!(legacy_ids, shared_ids, "parity mismatch shared for {label}");

    let hits = idx_res.len();

    let t0 = Instant::now();
    for _ in 0..ITERS {
        let r = store.search_notes_legacy_baseline(q).unwrap();
        black_box(r.len());
    }
    let legacy_ms = t0.elapsed().as_secs_f64() * 1000.0 / (ITERS as f64);

    let t1 = Instant::now();
    for _ in 0..ITERS {
        let r = store.search_notes(q).unwrap();
        black_box(r.len());
    }
    let upgraded_us = t1.elapsed().as_secs_f64() * 1_000_000.0 / (ITERS as f64);

    let t2 = Instant::now();
    for _ in 0..ITERS {
        let r = store.search_notes_shared(q).unwrap();
        black_box(r.len());
    }
    let shared_us = t2.elapsed().as_secs_f64() * 1_000_000.0 / (ITERS as f64);

    let spd_clone = (legacy_ms * 1000.0) / upgraded_us;
    let spd_shared = (legacy_ms * 1000.0) / shared_us;
    (hits, legacy_ms, upgraded_us, spd_clone, shared_us, spd_shared)
}

fn bench_e2e_ui_search(store: &Arc<SqliteNoteStore>, dir: &TempBenchDir) -> (usize, f64, f64, f64) {
    let blobs = Arc::new(FsBlobStore::new(&dir.0).expect("blob store"));
    let vault = Arc::new(MemoryDemoStore::default());
    let mut state = AppState::from_stores(
        store.clone(),
        blobs,
        vault,
        Some(store.clone()),
        None,
        None,
    );
    state.refresh_all();
    state.nav = SidebarNav::Stack("Stack_01".to_owned());
    state.search_query = SearchQuery {
        keyword: "架构".to_owned(),
        ..Default::default()
    };

    let nb_ids: HashSet<ObjectId> = state
        .notebooks
        .iter()
        .filter(|n| n.stack.as_deref() == Some("Stack_01"))
        .map(|n| n.object_id.clone())
        .collect();

    let query = state.search_query.clone();
    let legacy_once = || {
        let base = store
            .list_notes(None, false, NoteSortBy::Mtime, SortDirection::Desc)
            .unwrap();
        let allowed: HashSet<ObjectId> = base
            .into_iter()
            .filter(|n| nb_ids.contains(&n.parent_id))
            .map(|n| n.object_id)
            .collect();
        let mut hits = store
            .search_notes_legacy_baseline(&query)
            .unwrap();
        hits.retain(|n| allowed.contains(&n.object_id));
        let mut cache = NoteListDisplayCache::default();
        let items = cache.ensure_items(1, &hits, NoteSortBy::Mtime, UiLocale::ZhCn);
        for h in &hits {
            black_box(legacy_chrono_short_date(h.mtime));
        }
        black_box(items.len());
        hits.into_iter().map(|n| n.object_id).collect::<Vec<_>>()
    };

    let legacy_ids = legacy_once();

    state.refresh_note_list_for_search();
    let pool = state.ensure_note_list_snippet_pool();
    let upgraded_ids: Vec<ObjectId> = state
        .note_summaries
        .iter()
        .map(|n| n.object_id.clone())
        .collect();
    assert!(!upgraded_ids.is_empty(), "E2E UI Stack search must have > 0 hits");
    assert_eq!(legacy_ids, upgraded_ids, "E2E UI Stack search parity mismatch");
    let visible = VIEWPORT_ROWS.min(pool.len());
    for row in 0..visible {
        black_box(pool.get(row));
    }
    let hits = upgraded_ids.len();

    let t0 = Instant::now();
    for _ in 0..ITERS {
        let ids = legacy_once();
        black_box(ids.len());
    }
    let legacy_ms = t0.elapsed().as_secs_f64() * 1000.0 / (ITERS as f64);

    let t1 = Instant::now();
    for _ in 0..ITERS {
        state.refresh_note_list_for_search();
        let pool = state.ensure_note_list_snippet_pool();
        let v = VIEWPORT_ROWS.min(pool.len());
        for row in 0..v {
            black_box(&pool.get(row).sort_date);
        }
    }
    let upgraded_us = t1.elapsed().as_secs_f64() * 1_000_000.0 / (ITERS as f64);
    let speedup = (legacy_ms * 1000.0) / upgraded_us;
    (hits, legacy_ms, upgraded_us, speedup)
}

fn main() {
    let dir = TempBenchDir::new();
    let db_path = dir.0.join("bench.db");
    let store = Arc::new(SqliteNoteStore::open(&db_path).expect("open bench db"));
    populate_corpus(&store);

    let warm_start = Instant::now();
    store.warm_search_index().expect("warm index");
    let warm_ms = warm_start.elapsed().as_secs_f64() * 1000.0;

    let workloads: Vec<(&str, SearchQuery)> = vec![
        (
            "CJK 2-char (架构)",
            SearchQuery { keyword: "架构".into(), ..Default::default() },
        ),
        (
            "CJK 5-char (分布式缓存)",
            SearchQuery { keyword: "分布式缓存".into(), ..Default::default() },
        ),
        (
            "ASCII word (performance)",
            SearchQuery { keyword: "performance".into(), ..Default::default() },
        ),
        (
            "Quoted CJK phrase (\"微服务 网关\")",
            SearchQuery { keyword: "\"微服务 网关\"".into(), ..Default::default() },
        ),
        (
            "Subtag + CJK (proj/rust + 异步)",
            SearchQuery {
                keyword: "异步".into(),
                tags: vec!["proj/rust".into()],
                include_subtags: true,
                ..Default::default()
            },
        ),
        (
            "Notebook + Time + CJK (nb_003)",
            SearchQuery {
                keyword: "架构".into(),
                notebook_id: Some(ObjectId::from("nb_003")),
                mtime_from: Some(BASE_TS - (3_000 * 60)),
                ..Default::default()
            },
        ),
        (
            "Attachment FTS CJK (季度审计)",
            SearchQuery { keyword: "季度审计".into(), ..Default::default() },
        ),
        (
            "Attachment FTS phrase (quarterly_audit_token)",
            SearchQuery { keyword: "quarterly_audit_token".into(), ..Default::default() },
        ),
    ];

    println!("# ds-note-rs Search Performance Benchmark ({NOTE_COUNT} notes, WAL SQLite)");
    println!();
    println!("Cold `warm_search_index()` build time: **{warm_ms:.2} ms**");
    println!();
    println!("| Workload | Hits | Legacy (ms) | `search_notes` (µs / Speedup) | `search_notes_shared` (µs / Speedup) |");
    println!("| :--- | ---: | ---: | ---: | ---: |");

    let mut clone_speedups = Vec::new();
    let mut shared_speedups = Vec::new();
    for (label, q) in &workloads {
        let (hits, leg_ms, up_us, spd_clone, sh_us, spd_sh) =
            bench_storage_workload(&store, label, q);
        clone_speedups.push(spd_clone);
        shared_speedups.push(spd_sh);
        println!(
            "| {label} | {hits} | {leg_ms:.2} ms | {up_us:.1} µs (**{spd_clone:.1}x**) | {sh_us:.1} µs (**{spd_sh:.1}x**) |"
        );
    }

    let (ui_hits, ui_leg_ms, ui_up_us, ui_spd) = bench_e2e_ui_search(&store, &dir);
    println!(
        "| End-to-End UI Stack search + {VIEWPORT_ROWS} rows | {ui_hits} | {ui_leg_ms:.2} ms | {ui_up_us:.1} µs (**{ui_spd:.1}x**) | — |"
    );

    let direct_q = &workloads[0].1;
    let t_sql = Instant::now();
    for _ in 0..ITERS {
        let r = store.search_notes_direct_sql(direct_q, None).unwrap();
        black_box(r.len());
    }
    let direct_sql_ms = t_sql.elapsed().as_secs_f64() * 1000.0 / (ITERS as f64);

    let avg_clone = clone_speedups.iter().sum::<f64>() / (clone_speedups.len() as f64);
    let avg_shared = shared_speedups.iter().sum::<f64>() / (shared_speedups.len() as f64);
    println!();
    println!(
        "Summary: mean `search_notes` speedup **{avg_clone:.1}x**, mean `search_notes_shared` speedup **{avg_shared:.1}x**, E2E UI Stack speedup **{ui_spd:.1}x**, direct SQLite FTS5 (`search_notes_direct_sql`, CLI mode) = {direct_sql_ms:.2} ms."
    );
    println!("All parity checks passed (100% non-empty hit sets, ID and sort-order match).");
}
