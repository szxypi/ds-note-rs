//! Deterministic 10,000-note benchmark binary (`safe_rust` vs `soa_simd`)
//! for A/B differential parity and 4-stage LLVM PGO telemetry against the
//! legacy Node.js baseline (`124.66 ms` work / `88.69 MB` RSS).

#![forbid(unsafe_code)]

use ds_core::html_plain::extract_brief;
use ds_core::md5::md5_bytes;
use ds_core::search_kernel::{CorpusFlags, NoteSearchCorpus};
use ds_types::ObjectId;
use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BenchMode {
    SafeRust,
    SoaSimd,
}

#[derive(Debug, Serialize, Deserialize)]
struct RawNoteRecord {
    object_id: String,
    title: String,
    content: String,
    mtime: i64,
    encrypt: bool,
    recycle: bool,
}

#[derive(Debug, Serialize)]
struct ParityOutput {
    mode: &'static str,
    count: usize,
    matched: usize,
    digest_prefix: u32,
    work_ms: f64,
    total_ms: f64,
    rss_mb: f64,
    sample_briefs: Vec<String>,
}

fn generate_synthetic_json(count: usize) -> String {
    let mut records = Vec::with_capacity(count);
    for i in 0..count {
        let tag = if i % 5 == 0 { "synology" } else { "archive" };
        let content = format!(
            "<div><h2>Note {i}</h2><p>QuickConnect &amp; NoteStation {tag} benchmark item #{i} with <input class=\"syno-notestation-editor-checkbox\" type=\"image\" /> checklist and <b>rich</b> text.</p></div>"
        );
        records.push(RawNoteRecord {
            object_id: format!("note_{i:05}"),
            title: format!("Engineering Note {i} ({tag})"),
            content,
            mtime: 1_700_000_000 + i as i64,
            encrypt: false,
            recycle: false,
        });
    }
    serde_json::to_string(&records).expect("serialize synthetic corpus")
}

fn run_safe_rust(json_payload: &str, query: &str) -> (usize, u32, Vec<String>) {
    let records: Vec<RawNoteRecord> = serde_json::from_str(json_payload).expect("parse json");
    let query_lower = query.to_lowercase();
    let mut matched = 0usize;
    let mut digest_acc = 0u32;
    let mut samples = Vec::with_capacity(5);

    for (idx, rec) in records.into_iter().enumerate() {
        let brief = extract_brief(&rec.content, 120);
        let digest = md5_bytes(rec.content.as_bytes());
        digest_acc = digest_acc.wrapping_add(u32::from_be_bytes([
            digest[0], digest[1], digest[2], digest[3],
        ]));
        if rec.title.to_lowercase().contains(&query_lower)
            || brief.to_lowercase().contains(&query_lower)
        {
            matched += 1;
        }
        if idx < 5 {
            samples.push(brief);
        }
    }
    (matched, digest_acc, samples)
}

fn run_soa_simd(json_payload: &str, query: &str) -> (usize, u32, Vec<String>) {
    let records: Vec<RawNoteRecord> = serde_json::from_str(json_payload).expect("parse json");
    let mut corpus = NoteSearchCorpus::with_capacity(records.len());
    let mut scratch = String::with_capacity(512);
    for rec in records {
        corpus.push_html_record(
            ObjectId::from(rec.object_id),
            rec.title,
            &rec.content,
            rec.mtime,
            CorpusFlags {
                encrypted: rec.encrypt,
                recycled: rec.recycle,
            },
            &mut scratch,
        );
    }
    let hits = corpus.search_substring(query);
    let digest_acc = corpus.digest_prefix_u32();
    let samples = corpus.briefs.iter().take(5).cloned().collect();
    (hits.len(), digest_acc, samples)
}

fn read_process_rss_mb() -> f64 {
    let Ok(status) = fs::read_to_string("/proc/self/status") else {
        return 0.0;
    };
    for key in ["VmHWM:", "VmRSS:"] {
        if let Some(line) = status.lines().find(|l| l.starts_with(key)) {
            let kb: f64 = line
                .split_whitespace()
                .nth(1)
                .and_then(|s| s.parse().ok())
                .unwrap_or(0.0);
            if kb > 0.0 {
                return kb / 1024.0;
            }
        }
    }
    0.0
}

fn main() {
    let total_start = Instant::now();
    let mut mode = BenchMode::SoaSimd;
    let mut count = 10_000usize;
    let mut query = String::from("synology");
    let mut parity_path: Option<String> = None;

    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--mode" => {
                if let Some(val) = args.next() {
                    mode = match val.as_str() {
                        "safe_rust" => BenchMode::SafeRust,
                        _ => BenchMode::SoaSimd,
                    };
                }
            }
            "--count" => {
                if let Some(val) = args.next() {
                    count = val.parse().unwrap_or(10_000);
                }
            }
            "--query" => {
                if let Some(val) = args.next() {
                    query = val;
                }
            }
            "--parity-json" => {
                parity_path = args.next();
            }
            _ => {}
        }
    }

    let json_payload = generate_synthetic_json(count);
    let work_start = Instant::now();
    let (matched, digest_prefix, sample_briefs) = match mode {
        BenchMode::SafeRust => run_safe_rust(&json_payload, &query),
        BenchMode::SoaSimd => run_soa_simd(&json_payload, &query),
    };
    let work_ms = work_start.elapsed().as_secs_f64() * 1000.0;
    let total_ms = total_start.elapsed().as_secs_f64() * 1000.0;
    let rss_mb = read_process_rss_mb();

    let report = ParityOutput {
        mode: match mode {
            BenchMode::SafeRust => "safe_rust",
            BenchMode::SoaSimd => "soa_simd",
        },
        count,
        matched,
        digest_prefix,
        work_ms,
        total_ms,
        rss_mb,
        sample_briefs,
    };

    let serialized = serde_json::to_string_pretty(&report).expect("serialize report");
    if let Some(path) = parity_path {
        fs::write(path, &serialized).expect("write parity json");
    }
    println!("{serialized}");
}
