//! Deterministic 2,000-block (~394 KB HTML) editor benchmark (`ds_editor_bench`).
//!
//! Benchmarks the legacy pre-upgrade algorithms side-by-side against the upgraded
//! `ds-app` engine across all 7 end-to-end metrics.

#![forbid(unsafe_code)]

use ds_app::rich_find::FindMatchCache;
use ds_app::rich_model::{BlockAlign, InlineRun, InlineStyle, RichBlock, RichDocument};
use ds_app::rich_ops::sync_runs_with_plain_edit;
use ds_app::rich_undo::UndoStack;
use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

const BLOCK_COUNT: usize = 2000;

fn generate_sample_html() -> String {
    let mut html = String::with_capacity(560 * 1024);
    for i in 0..BLOCK_COUNT {
        match i % 10 {
            0 => html.push_str(&format!(
                "<h2>Section {i}: High-Throughput Rich Editor Architecture &amp; Incremental Layout Pipeline</h2>"
            )),
            1 | 2 => html.push_str(&format!(
                "<div style=\"text-align:left\">Paragraph block {i} documents <b>structural sharing via Arc</b>, \
                <i>delta undo coalescing</i>, <span style=\"color:#0067C0;font-size:14px\">revision-keyed glyph caching</span>, \
                <u>zero-allocation find scanning</u>, and <a href=\"https://example.com/note/{i}\">reference link {i}</a> \
                with searchable keyword synology_perf_token_{} for viewport virtualization benchmarks.</div>",
                i % 37
            )),
            3 => html.push_str(&format!(
                "<ul><li>Bullet item {i}: latency reduction, memory sharing across rich editor blocks, and sub-millisecond keystroke response</li></ul>"
            )),
            4 => html.push_str(&format!(
                "<ol><li>Ordered step {i}: verify incremental layout caching, UTF-16 IME boundary offsets, and virtualized viewport scrolling</li></ol>"
            )),
            5 => {
                let chk = if i % 2 == 0 {
                    " checked=\"checked\" class=\"syno-notestation-editor-checkbox syno-notestation-editor-checkbox-checked\""
                } else {
                    " class=\"syno-notestation-editor-checkbox\""
                };
                html.push_str(&format!(
                    "<div><input type=\"image\" src=\"webman/3rdparty/NoteStation/images/transparent.gif\"{chk} /> Checklist task {i}: audit virtualized viewport rendering and O(120) brief extraction</div>"
                ));
            }
            6 => html.push_str(&format!(
                "<table border=\"1\"><tbody><tr><td>Metric {i}</td><td>Legacy Path</td><td>Upgraded Path</td></tr>\
                <tr><td>Frame Prep</td><td>Full 2,000-Block Clone</td><td>O(1) Viewport Arc Clone</td></tr></tbody></table>"
            )),
            7 => html.push_str(&format!(
                "<pre><code class=\"language-rust\">fn process_block_{i}(x: usize) -&gt; usize {{ let base = x.saturating_mul(2); base.saturating_add(1) }}</code></pre>"
            )),
            8 => html.push_str(&format!(
                "<blockquote>Note {i}: Structural sharing avoids cloning 2,000 heap blocks on every keystroke and frame, keeping typing latency under 1ms even on 500KB notes.</blockquote>"
            )),
            _ => html.push_str(&format!(
                "<div><img class=\"syno-notestation-image-object\" ref=\"att_ref_{i}\" alt=\"Architecture Diagram {i}\" width=\"480\" /></div>"
            )),
        }
    }
    html
}

#[derive(Default)]
struct BenchScores {
    keystroke_1000: f64,
    frame_prep_500: f64,
    find_in_note_100: f64,
    plain_brief_1000: f64,
    doc_save_20: f64,
    doc_open_20: f64,
}

impl BenchScores {
    fn total(&self) -> f64 {
        self.keystroke_1000
            + self.frame_prep_500
            + self.find_in_note_100
            + self.plain_brief_1000
            + self.doc_save_20
            + self.doc_open_20
    }
}

mod legacy {
    use super::*;
    use ds_app::rich_ops::{merge_adjacent_runs, splice_runs};
    use ds_core::html::{HtmlDocument, HtmlElement, HtmlNode, parse_html, serialize_html};
    use std::fmt::Write as _;

    #[derive(Clone, PartialEq, Eq)]
    struct LegacyDoc {
        blocks: Vec<RichBlock>,
    }

    #[derive(Default)]
    struct LegacyUndo {
        undo: Vec<(String, LegacyDoc)>,
        redo: Vec<(String, LegacyDoc)>,
    }

    impl LegacyUndo {
        fn push(&mut self, title: &str, doc: &LegacyDoc) {
            if self.undo.last().is_some_and(|(t, d)| t == title && d == doc) {
                return;
            }
            if self.undo.len() >= 64 {
                self.undo.remove(0);
            }
            self.undo.push((title.to_owned(), doc.clone()));
            self.redo.clear();
        }
    }

    fn legacy_sync_runs(runs: &mut Vec<InlineRun>, new_plain: &str) {
        let old_plain: String = runs.iter().map(|r| r.text.as_str()).collect();
        if old_plain == new_plain {
            return;
        }
        let mut prefix = 0usize;
        for ((ia, ca), (_, cb)) in old_plain.char_indices().zip(new_plain.char_indices()) {
            if ca != cb {
                break;
            }
            prefix = ia + ca.len_utf8();
        }
        let mut suffix = 0usize;
        for (ca, cb) in old_plain[prefix..].chars().rev().zip(new_plain[prefix..].chars().rev()) {
            if ca != cb {
                break;
            }
            suffix += ca.len_utf8();
        }
        let del_range = prefix..(old_plain.len() - suffix);
        let inserted = &new_plain[prefix..(new_plain.len() - suffix)];
        splice_runs(runs, del_range, inserted, None);
        merge_adjacent_runs(runs);
    }

    fn esc(s: &str) -> String {
        s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
    }

    fn legacy_to_html(blocks: &[RichBlock]) -> String {
        let mut out = String::new();
        for b in blocks {
            match b {
                RichBlock::Paragraph { runs, .. } => {
                    let _ = write!(out, "<div>{}</div>", runs.iter().map(|r| esc(&r.text)).collect::<String>());
                }
                RichBlock::Heading { level, runs, .. } => {
                    let _ = write!(out, "<h{level}>{}</h{level}>", runs.iter().map(|r| esc(&r.text)).collect::<String>());
                }
                RichBlock::BulletItem { runs, .. } => {
                    let _ = write!(out, "<ul><li>{}</li></ul>", runs.iter().map(|r| esc(&r.text)).collect::<String>());
                }
                RichBlock::OrderedItem { runs, .. } => {
                    let _ = write!(out, "<ol><li>{}</li></ol>", runs.iter().map(|r| esc(&r.text)).collect::<String>());
                }
                RichBlock::ChecklistItem { checked, text } => {
                    let doc = HtmlDocument { nodes: vec![HtmlNode::Element(HtmlElement::checkbox(*checked))] };
                    let _ = write!(out, "<div>{} {}</div>", serialize_html(&doc), esc(text));
                }
                RichBlock::Table { rows, alignments } => {
                    out.push_str("<table border=\"1\"><tbody>");
                    for r in rows {
                        out.push_str("<tr>");
                        for (c_idx, c) in r.iter().enumerate() {
                            let align = alignments.get(c_idx).copied().unwrap_or(BlockAlign::Left);
                            match align {
                                BlockAlign::Left => out.push_str("<td>"),
                                BlockAlign::Center => out.push_str("<td style=\"text-align:center\">"),
                                BlockAlign::Right => out.push_str("<td style=\"text-align:right\">"),
                            }
                            out.push_str(&esc(c));
                            out.push_str("</td>");
                        }
                        out.push_str("</tr>");
                    }
                    out.push_str("</tbody></table>");
                }
                RichBlock::CodeBlock { language, code } => {
                    let _ = write!(out, "<pre><code class=\"language-{}\">{}</code></pre>", esc(language), esc(code));
                }
                RichBlock::Blockquote { text } => { let _ = write!(out, "<blockquote>{}</blockquote>", esc(text)); }
                RichBlock::HorizontalRule => out.push_str("<hr />"),
                RichBlock::InlineImage { ref_id, alt, width_px } => {
                    let w = width_px.map(|px| format!(" width=\"{px}\"")).unwrap_or_default();
                    let _ = write!(out, "<div><img class=\"syno-notestation-image-object\" ref=\"{}\" alt=\"{}\"{w} /></div>", esc(ref_id), esc(alt));
                }
                RichBlock::InlinePdf { pdf_ref, filename } => {
                    let t = if filename.is_empty() {
                        String::new()
                    } else {
                        format!(" title=\"{}\"", esc(filename))
                    };
                    let _ = write!(out, "<div><embed type=\"application/pdf\" pdf_ref=\"{}\"{t} /></div>", esc(pdf_ref));
                }
            }
        }
        ds_core::html::sanitize_note_html(&out)
    }

    fn legacy_parse_dom(html: &str) -> Vec<RichBlock> {
        let doc = parse_html(html);
        let mut out = Vec::new();
        for node in &doc.nodes {
            if let HtmlNode::Element(el) = node {
                let mut txt = String::new();
                for c in &el.children {
                    if let HtmlNode::Text(t) = c {
                        txt.push_str(t);
                    }
                }
                out.push(RichBlock::Paragraph {
                    runs: vec![InlineRun::plain(txt)],
                    align: BlockAlign::Left,
                    indent: 0,
                });
            }
        }
        out
    }

    pub(super) fn run(sample_html: &str, base_doc: &RichDocument) -> BenchScores {
        let legacy_doc = LegacyDoc {
            blocks: base_doc.blocks.iter().map(|b| b.as_ref().clone()).collect(),
        };
        let mut doc = legacy_doc.clone();
        let mut undo = LegacyUndo::default();
        let t1 = Instant::now();
        for k in 0..1000usize {
            undo.push("Large Performance Note", &doc);
            let txt = format!(
                "Paragraph block 1 documents structural sharing via Arc, delta undo coalescing, revision-keyed glyph caching, zero-allocation find scanning, and reference link 1 with searchable keyword synology_perf_token_1 keystroke #{k}"
            );
            if let Some(runs) = doc.blocks[1].runs_mut() {
                legacy_sync_runs(runs, &txt);
            }
        }
        let keystroke_1000 = t1.elapsed().as_secs_f64() * 1000.0;
        black_box((&doc, &undo));

        let find_q = "synology_perf_token_12";
        let t2 = Instant::now();
        for _ in 0..500usize {
            let blocks = legacy_doc.blocks.clone();
            let mut hits = 0usize;
            for b in &blocks {
                if b.plain_text().to_lowercase().contains(&find_q.to_lowercase()) {
                    hits += 1;
                }
            }
            black_box((blocks.len(), hits));
        }
        let frame_prep_500 = t2.elapsed().as_secs_f64() * 1000.0;

        let t3 = Instant::now();
        for step in 0..100usize {
            let q = find_q.to_lowercase();
            let matching: Vec<usize> = legacy_doc.blocks.iter().enumerate()
                .filter(|(_, b)| b.plain_text().to_lowercase().contains(&q))
                .map(|(i, _)| i).collect();
            let count: usize = legacy_doc.blocks.iter()
                .map(|b| b.plain_text().to_lowercase().matches(&q).count()).sum();
            black_box((count, matching.get(step % matching.len().max(1)).copied().unwrap_or(0)));
        }
        let find_in_note_100 = t3.elapsed().as_secs_f64() * 1000.0;

        let t4 = Instant::now();
        for _ in 0..1000usize {
            let html = legacy_to_html(&legacy_doc.blocks);
            black_box(ds_core::html_plain::extract_brief(&html, ds_core::html_plain::BRIEF_MAX_CHARS));
        }
        let plain_brief_1000 = t4.elapsed().as_secs_f64() * 1000.0;

        let t5 = Instant::now();
        for _ in 0..20usize {
            let h = legacy_to_html(&legacy_doc.blocks);
            let b = ds_core::html_plain::extract_brief(&h, ds_core::html_plain::BRIEF_MAX_CHARS);
            black_box((h.len(), b.len()));
        }
        let doc_save_20 = t5.elapsed().as_secs_f64() * 1000.0;

        let t6 = Instant::now();
        for _ in 0..20usize {
            black_box(legacy_parse_dom(sample_html).len());
        }
        let doc_open_20 = t6.elapsed().as_secs_f64() * 1000.0;

        BenchScores { keystroke_1000, frame_prep_500, find_in_note_100, plain_brief_1000, doc_save_20, doc_open_20 }
    }
}

fn run_upgraded(sample_html: &str, base_doc: &RichDocument) -> BenchScores {
    // 1. keystroke_1000: delta coalesced UndoStack + Arc::make_mut + zero-alloc sync_runs
    let mut doc = base_doc.clone();
    let mut undo = UndoStack::default();
    let t1 = Instant::now();
    for k in 0..1000usize {
        let old_arc = Arc::clone(&doc.blocks[1]);
        let txt = format!(
            "Paragraph block 1 documents structural sharing via Arc, delta undo coalescing, revision-keyed glyph caching, zero-allocation find scanning, and reference link 1 with searchable keyword synology_perf_token_1 keystroke #{k}"
        );
        if let Some(block) = doc.block_mut(1)
            && let Some(runs) = block.runs_mut()
        {
            sync_runs_with_plain_edit(runs, &txt);
        }
        let new_arc = Arc::clone(&doc.blocks[1]);
        undo.push_modify_block(1, old_arc, new_arc);
    }
    let keystroke_1000 = t1.elapsed().as_secs_f64() * 1000.0;
    black_box((&doc, &undo));

    // 2. frame_prep_500: FindMatchCache O(1) + 25 visible viewport Arc::clone items
    let find_q = "synology_perf_token_12";
    let mut find_cache = FindMatchCache::default();
    find_cache.ensure(base_doc, 1, find_q);
    let t2 = Instant::now();
    for _ in 0..500usize {
        find_cache.ensure(base_doc, 1, find_q);
        let mut hits = 0usize;
        for (idx, b) in base_doc.blocks.iter().enumerate().take(25) {
            let block = Arc::clone(b);
            if find_cache.contains_block(idx) {
                hits += 1;
            }
            black_box(block);
        }
        black_box(hits);
    }
    let frame_prep_500 = t2.elapsed().as_secs_f64() * 1000.0;

    // 3. find_in_note_100: 100 find count + navigation steps using FindMatchCache
    let mut nav_cache = FindMatchCache::default();
    let t3 = Instant::now();
    for step in 0..100usize {
        nav_cache.ensure(base_doc, 1, find_q);
        let count = nav_cache.total_matches;
        let picked = nav_cache
            .matching_blocks
            .get(step % nav_cache.matching_blocks.len().max(1))
            .copied()
            .unwrap_or(0);
        black_box((count, picked));
    }
    let find_in_note_100 = t3.elapsed().as_secs_f64() * 1000.0;

    // 4. plain_brief_1000: direct O(120) brief extraction without HTML serialization
    let t4 = Instant::now();
    for _ in 0..1000usize {
        let b = base_doc.plain_brief(ds_core::html_plain::BRIEF_MAX_CHARS);
        black_box(b);
    }
    let plain_brief_1000 = t4.elapsed().as_secs_f64() * 1000.0;

    // 5. doc_save_20: single-pass blocks_to_html + direct plain_brief
    let t5 = Instant::now();
    for _ in 0..20usize {
        let h = base_doc.to_html();
        let b = base_doc.plain_brief(ds_core::html_plain::BRIEF_MAX_CHARS);
        black_box((h.len(), b.len()));
    }
    let doc_save_20 = t5.elapsed().as_secs_f64() * 1000.0;

    // 6. doc_open_20: streaming memchr RichDocument::from_html
    let t6 = Instant::now();
    for _ in 0..20usize {
        let d = RichDocument::from_html(sample_html);
        black_box(d.blocks.len());
    }
    let doc_open_20 = t6.elapsed().as_secs_f64() * 1000.0;

    let _ = InlineStyle::default();
    BenchScores {
        keystroke_1000,
        frame_prep_500,
        find_in_note_100,
        plain_brief_1000,
        doc_save_20,
        doc_open_20,
    }
}

fn print_row(name: &str, before: f64, after: f64) {
    let speedup = if after > 0.0001 { before / after } else { 0.0 };
    println!("{name:<18} | {before:>10.2} ms | {after:>10.2} ms | {speedup:>8.1}x");
}

fn main() {
    let sample_html = generate_sample_html();
    let parsed_doc = RichDocument::from_html(&sample_html);
    assert_eq!(parsed_doc.blocks.len(), BLOCK_COUNT);

    let before = legacy::run(&sample_html, &parsed_doc);
    let after = run_upgraded(&sample_html, &parsed_doc);

    println!(
        "=== DS Note RS Editor Benchmark (2,000 blocks, ~{} KB HTML) ===",
        sample_html.len() / 1024
    );
    println!("{:<18} | {:>13} | {:>13} | {:>9}", "Metric", "Before", "After", "Speedup");
    println!("{:-<19}+{:-<15}+{:-<15}+{:-<10}", "", "", "", "");
    print_row("1. keystroke_1000", before.keystroke_1000, after.keystroke_1000);
    print_row("2. frame_prep_500", before.frame_prep_500, after.frame_prep_500);
    print_row("3. find_in_note_100", before.find_in_note_100, after.find_in_note_100);
    print_row("4. plain_brief_1000", before.plain_brief_1000, after.plain_brief_1000);
    print_row("5. doc_save_20", before.doc_save_20, after.doc_save_20);
    print_row("6. doc_open_20", before.doc_open_20, after.doc_open_20);
    print_row("7. total_session", before.total(), after.total());
}
