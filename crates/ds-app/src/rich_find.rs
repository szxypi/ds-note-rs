//! Revision-keyed, zero-alloc ASCII case-insensitive find cache across [`RichDocument`] blocks.

use crate::rich_model::{RichBlock, RichDocument};
use crate::rich_ops::{splice_runs, splice_runs_many};
use crate::text_input_utf16::clamp_byte_range;
use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

/// Exact occurrence location inside a [`RichDocument`] block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockMatch {
    pub block_idx: usize,
    pub table_cell: Option<(usize, usize)>,
    pub byte_range: Range<usize>,
}

/// Cached in-note search matches keyed by `(doc_rev, query)`.
#[derive(Debug, Clone, Default)]
pub struct FindMatchCache {
    pub doc_rev: u64,
    pub query_lower: String,
    pub total_matches: usize,
    pub matching_blocks: Vec<usize>,
    pub matching_set: HashSet<usize>,
    pub occurrences: Vec<BlockMatch>,
    query_raw: String,
    is_ascii: bool,
    initialized: bool,
}

impl FindMatchCache {
    /// Recomputes matches only when `doc_rev` or trimmed `query` changes.
    pub fn ensure(&mut self, doc: &RichDocument, doc_rev: u64, query: &str) {
        let trimmed = query.trim();
        if self.initialized && self.doc_rev == doc_rev && self.query_raw == trimmed {
            return;
        }
        self.initialized = true;
        self.doc_rev = doc_rev;
        self.query_raw.clear();
        self.query_raw.push_str(trimmed);
        self.matching_blocks.clear();
        self.matching_set.clear();
        self.occurrences.clear();
        self.total_matches = 0;

        if trimmed.is_empty() {
            self.query_lower.clear();
            self.is_ascii = true;
            return;
        }

        self.is_ascii = trimmed.is_ascii();
        if self.is_ascii {
            self.query_lower = trimmed.to_ascii_lowercase();
        } else {
            self.query_lower = trimmed.to_lowercase();
        }

        let mut scratch = String::new();
        for (idx, block) in doc.blocks.iter().enumerate() {
            let before = self.occurrences.len();
            collect_block_occurrences(
                idx,
                block.as_ref(),
                &self.query_lower,
                self.is_ascii,
                &mut scratch,
                &mut self.occurrences,
            );
            let added = self.occurrences.len() - before;
            if added > 0 {
                self.total_matches += added;
                self.matching_blocks.push(idx);
                self.matching_set.insert(idx);
            }
        }
    }

    /// O(1) lookup used during per-block render highlighting.
    #[must_use]
    pub fn contains_block(&self, idx: usize) -> bool {
        !self.query_lower.is_empty() && self.matching_set.contains(&idx)
    }

    /// Invalidates cached state.
    pub fn clear(&mut self) {
        self.initialized = false;
        self.query_raw.clear();
        self.query_lower.clear();
        self.total_matches = 0;
        self.matching_blocks.clear();
        self.matching_set.clear();
        self.occurrences.clear();
    }
}

/// Returns all non-overlapping case-insensitive UTF-8 byte ranges of `query` in `haystack`.
#[must_use]
pub fn find_all_match_ranges(haystack: &str, query: &str) -> Vec<Range<usize>> {
    let trimmed = query.trim();
    if trimmed.is_empty() || haystack.is_empty() {
        return Vec::new();
    }
    if trimmed.is_ascii() {
        let query_lower = trimmed.to_ascii_lowercase();
        find_ascii_ci_ranges(haystack, &query_lower)
    } else {
        let query_lower = trimmed.to_lowercase();
        find_unicode_ci_ranges(haystack, &query_lower)
    }
}

fn replace_ranges_in_string(text: &str, ranges: &[Range<usize>], replacement: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut cur = 0usize;
    for r in ranges {
        out.push_str(&text[cur..r.start]);
        out.push_str(replacement);
        cur = r.end;
    }
    out.push_str(&text[cur..]);
    out
}

#[allow(dead_code)]
/// Replaces a single `occ` inside `doc` across any text-bearing `RichBlock` (including cross-run matches).
pub(crate) fn replace_occurrence(
    doc: &mut RichDocument,
    occ: &BlockMatch,
    replacement: &str,
) -> bool {
    if occ.byte_range.is_empty() {
        return false;
    }
    let Some(block_arc) = doc.blocks.get_mut(occ.block_idx) else {
        return false;
    };
    let block = Arc::make_mut(block_arc);
    match (block, occ.table_cell) {
        (RichBlock::Table { rows, .. }, Some((r_idx, c_idx))) => {
            if let Some(cell) = rows.get_mut(r_idx).and_then(|r| r.get_mut(c_idx)) {
                let r = clamp_byte_range(cell, occ.byte_range.clone());
                if !r.is_empty() {
                    cell.replace_range(r, replacement);
                    return true;
                }
            }
            false
        }
        (
            RichBlock::Paragraph { runs, .. }
            | RichBlock::Heading { runs, .. }
            | RichBlock::BulletItem { runs, .. }
            | RichBlock::OrderedItem { runs, .. },
            _,
        ) => {
            let total_len: usize = runs.iter().map(|r| r.text.len()).sum();
            let rs = occ.byte_range.start.min(total_len);
            let re = occ.byte_range.end.min(total_len);
            if re > rs {
                splice_runs(runs, rs..re, replacement, None);
                return true;
            }
            false
        }
        (RichBlock::ChecklistItem { text, .. } | RichBlock::Blockquote { text }, _) => {
            let r = clamp_byte_range(text, occ.byte_range.clone());
            if !r.is_empty() {
                text.replace_range(r, replacement);
                return true;
            }
            false
        }
        (RichBlock::CodeBlock { code, .. }, _) => {
            let r = clamp_byte_range(code, occ.byte_range.clone());
            if !r.is_empty() {
                code.replace_range(r, replacement);
                return true;
            }
            false
        }
        _ => false,
    }
}

#[allow(dead_code)]
/// Replaces the `match_idx`-th text occurrence of `query` in `doc` (wrapping modulo total matches),
/// returning the modified [`BlockMatch`] if replaced.
pub(crate) fn replace_match_at(
    doc: &mut RichDocument,
    query: &str,
    match_idx: usize,
    replacement: &str,
) -> Option<BlockMatch> {
    let mut cache = FindMatchCache::default();
    cache.ensure(doc, 0, query);
    if cache.occurrences.is_empty() {
        return None;
    }
    let total = cache.occurrences.len();
    for step in 0..total {
        let idx = (match_idx + step) % total;
        let occ = cache.occurrences[idx].clone();
        if replace_occurrence(doc, &occ, replacement) {
            return Some(occ);
        }
    }
    None
}

#[allow(dead_code)]
/// Replaces all case-insensitive occurrences of `query` across every text-bearing block in `doc`
/// (including checklists, blockquotes, code blocks, table cells, and cross-run spans).
pub(crate) fn replace_all_matches(
    doc: &mut RichDocument,
    query: &str,
    replacement: &str,
) -> usize {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return 0;
    }
    let is_ascii = trimmed.is_ascii();
    let query_lower = if is_ascii {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed.to_lowercase()
    };
    let find_ranges = |s: &str| {
        if is_ascii {
            find_ascii_ci_ranges(s, &query_lower)
        } else {
            find_unicode_ci_ranges(s, &query_lower)
        }
    };

    let mut count = 0usize;
    let mut scratch = String::new();
    for block_arc in &mut doc.blocks {
        match block_arc.as_ref() {
            RichBlock::Paragraph { runs, .. }
            | RichBlock::Heading { runs, .. }
            | RichBlock::BulletItem { runs, .. }
            | RichBlock::OrderedItem { runs, .. } => {
                scratch.clear();
                for r in runs {
                    scratch.push_str(&r.text);
                }
                let ranges = find_ranges(&scratch);
                if !ranges.is_empty() {
                    count += ranges.len();
                    if let Some(runs_mut) = Arc::make_mut(block_arc).runs_mut() {
                        splice_runs_many(runs_mut, &ranges, replacement);
                    }
                }
            }
            RichBlock::ChecklistItem { text, .. } | RichBlock::Blockquote { text } => {
                let ranges = find_ranges(text);
                if !ranges.is_empty() {
                    count += ranges.len();
                    let next = replace_ranges_in_string(text, &ranges, replacement);
                    match Arc::make_mut(block_arc) {
                        RichBlock::ChecklistItem { text: t, .. } | RichBlock::Blockquote { text: t } => {
                            *t = next;
                        }
                        _ => {}
                    }
                }
            }
            RichBlock::CodeBlock { code, .. } => {
                let ranges = find_ranges(code);
                if !ranges.is_empty() {
                    count += ranges.len();
                    let next = replace_ranges_in_string(code, &ranges, replacement);
                    if let RichBlock::CodeBlock { code: c, .. } = Arc::make_mut(block_arc) {
                        *c = next;
                    }
                }
            }
            RichBlock::Table { rows, .. } => {
                let has_any = rows
                    .iter()
                    .any(|row| row.iter().any(|cell| !find_ranges(cell).is_empty()));
                if has_any && let RichBlock::Table { rows: rows_mut, .. } = Arc::make_mut(block_arc) {
                    for row in rows_mut {
                        for cell in row {
                            let ranges = find_ranges(cell);
                            if !ranges.is_empty() {
                                count += ranges.len();
                                *cell = replace_ranges_in_string(cell, &ranges, replacement);
                            }
                        }
                    }
                }
            }
            RichBlock::HorizontalRule
            | RichBlock::InlineImage { .. }
            | RichBlock::InlinePdf { .. } => {}
        }
    }
    count
}

fn collect_block_occurrences(
    block_idx: usize,
    block: &RichBlock,
    query_lower: &str,
    is_ascii: bool,
    scratch: &mut String,
    out: &mut Vec<BlockMatch>,
) {
    let push_ranges = |text: &str, cell: Option<(usize, usize)>, out: &mut Vec<BlockMatch>| {
        let ranges = if is_ascii {
            find_ascii_ci_ranges(text, query_lower)
        } else {
            find_unicode_ci_ranges(text, query_lower)
        };
        for byte_range in ranges {
            out.push(BlockMatch {
                block_idx,
                table_cell: cell,
                byte_range,
            });
        }
    };
    match block {
        RichBlock::Paragraph { runs, .. }
        | RichBlock::Heading { runs, .. }
        | RichBlock::BulletItem { runs, .. }
        | RichBlock::OrderedItem { runs, .. } => {
            if runs.len() == 1 {
                push_ranges(&runs[0].text, None, out);
            } else {
                scratch.clear();
                for r in runs {
                    scratch.push_str(&r.text);
                }
                push_ranges(scratch, None, out);
            }
        }
        RichBlock::ChecklistItem { text, .. } | RichBlock::Blockquote { text } => {
            push_ranges(text, None, out);
        }
        RichBlock::CodeBlock { code, .. } => push_ranges(code, None, out),
        RichBlock::Table { rows, .. } => {
            for (r_idx, row) in rows.iter().enumerate() {
                for (c_idx, cell) in row.iter().enumerate() {
                    push_ranges(cell, Some((r_idx, c_idx)), out);
                }
            }
        }
        RichBlock::HorizontalRule => {
            let count = count_str_matches("---", query_lower, is_ascii);
            for _ in 0..count {
                out.push(BlockMatch {
                    block_idx,
                    table_cell: None,
                    byte_range: 0..0,
                });
            }
        }
        RichBlock::InlineImage { alt, ref_id, .. } => {
            let count = if !alt.is_empty() {
                count_str_matches(alt, query_lower, is_ascii)
            } else {
                scratch.clear();
                use std::fmt::Write as _;
                let _ = write!(scratch, "[Image {ref_id}]");
                count_str_matches(scratch, query_lower, is_ascii)
            };
            for _ in 0..count {
                out.push(BlockMatch {
                    block_idx,
                    table_cell: None,
                    byte_range: 0..0,
                });
            }
        }
        RichBlock::InlinePdf { filename, pdf_ref } => {
            let count = if !filename.is_empty() {
                count_str_matches(filename, query_lower, is_ascii)
            } else {
                scratch.clear();
                use std::fmt::Write as _;
                let _ = write!(scratch, "[PDF {pdf_ref}]");
                count_str_matches(scratch, query_lower, is_ascii)
            };
            for _ in 0..count {
                out.push(BlockMatch {
                    block_idx,
                    table_cell: None,
                    byte_range: 0..0,
                });
            }
        }
    }
}

#[inline]
fn count_str_matches(haystack: &str, query_lower: &str, is_ascii: bool) -> usize {
    if is_ascii {
        find_ascii_ci_ranges(haystack, query_lower).len()
    } else {
        find_unicode_ci_ranges(haystack, query_lower).len()
    }
}

fn find_ascii_ci_ranges(haystack: &str, needle_lower: &str) -> Vec<Range<usize>> {
    let h = haystack.as_bytes();
    let n = needle_lower.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return Vec::new();
    }
    let first_lo = n[0];
    let first_hi = first_lo.to_ascii_uppercase();
    let mut ranges = Vec::new();
    let mut i = 0usize;
    let limit = h.len() - n.len();
    while i <= limit {
        let pos = if first_lo == first_hi {
            memchr::memchr(first_lo, &h[i..=limit])
        } else {
            memchr::memchr2(first_lo, first_hi, &h[i..=limit])
        };
        let Some(rel) = pos else {
            break;
        };
        let start = i + rel;
        if h[start..start + n.len()].eq_ignore_ascii_case(n) {
            ranges.push(start..start + n.len());
            i = start + n.len();
        } else {
            i = start + 1;
        }
    }
    ranges
}

fn find_unicode_ci_ranges(haystack: &str, needle_lower: &str) -> Vec<Range<usize>> {
    let needle_chars: Vec<char> = needle_lower.chars().collect();
    if needle_chars.is_empty() || haystack.is_empty() {
        return Vec::new();
    }
    let mut hay_chars: Vec<(char, usize, usize)> = Vec::with_capacity(haystack.chars().count());
    for (byte_idx, ch) in haystack.char_indices() {
        let end = byte_idx + ch.len_utf8();
        for lo in ch.to_lowercase() {
            hay_chars.push((lo, byte_idx, end));
        }
    }
    let n = needle_chars.len();
    if hay_chars.len() < n {
        return Vec::new();
    }
    let mut ranges = Vec::new();
    let mut i = 0usize;
    while i + n <= hay_chars.len() {
        if hay_chars[i..i + n]
            .iter()
            .zip(needle_chars.iter())
            .all(|((hc, _, _), nc)| hc == nc)
        {
            let start = hay_chars[i].1;
            let end = hay_chars[i + n - 1].2;
            ranges.push(start..end);
            i += n;
        } else {
            i += 1;
        }
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich_model::{BlockAlign, InlineRun, InlineStyle};

    #[test]
    fn find_cache_handles_ascii_ci_multi_run_unicode_and_revision_invalidation() {
        let mut doc = RichDocument::default();
        doc.push_block(RichBlock::Paragraph {
            runs: vec![
                InlineRun::plain("Hello "),
                InlineRun {
                    text: "SynO".to_owned(),
                    style: InlineStyle {
                        bold: true,
                        ..Default::default()
                    },
                },
                InlineRun::plain("logy and SYNOLOGY!"),
            ],
            align: BlockAlign::Left,
            indent: 0,
        });
        doc.push_block(RichBlock::Paragraph {
            runs: vec![InlineRun::plain("群晖笔记测试 群晖")],
            align: BlockAlign::Left,
            indent: 0,
        });

        let mut cache = FindMatchCache::default();
        cache.ensure(&doc, 0, "  synology ");
        assert_eq!(cache.total_matches, 2);
        assert_eq!(cache.matching_blocks, vec![0]);
        assert!(cache.contains_block(0));
        assert!(!cache.contains_block(1));

        // Same revision and query returns cached values without scanning.
        cache.ensure(&doc, 0, "synology");
        assert_eq!(cache.total_matches, 2);

        // Unicode CJK query triggers recompute on query change.
        cache.ensure(&doc, 0, "群晖");
        assert_eq!(cache.total_matches, 2);
        assert_eq!(cache.matching_blocks, vec![1]);

        // Mutation bumps revision and invalidates.
        doc.push_block(RichBlock::Blockquote {
            text: "群晖 Sync".to_owned(),
        });
        cache.ensure(&doc, 1, "群晖");
        assert_eq!(cache.total_matches, 3);
        assert_eq!(cache.matching_blocks, vec![1, 2]);
        assert_eq!(cache.occurrences.len(), 3);
    }

    #[test]
    fn find_all_match_ranges_and_table_occurrences_return_exact_utf8_spans() {
        let hay = "前文 老的专家库（ABC）和 老的专家库(abc)";
        let r_zh = find_all_match_ranges(hay, "老的专家库");
        assert_eq!(r_zh.len(), 2);
        assert_eq!(&hay[r_zh[0].clone()], "老的专家库");
        assert_eq!(&hay[r_zh[1].clone()], "老的专家库");

        let r_mix = find_all_match_ranges(hay, "库（abc");
        assert_eq!(r_mix.len(), 1);
        assert_eq!(&hay[r_mix[0].clone()], "库（ABC");

        let mut doc = RichDocument::default();
        doc.push_block(RichBlock::table_from_rows(
            vec![
                vec!["系统".into(), "账号".into()],
                vec!["老的专家库".into(), "admin".into()],
            ],
            Vec::new(),
        ));
        let mut cache = FindMatchCache::default();
        cache.ensure(&doc, 5, "老的专家库");
        assert_eq!(cache.occurrences.len(), 1);
        assert_eq!(cache.occurrences[0].block_idx, 0);
        assert_eq!(cache.occurrences[0].table_cell, Some((1, 0)));
        assert_eq!(cache.occurrences[0].byte_range, 0.."老的专家库".len());
    }

    #[test]
    fn replace_helpers_cover_single_cross_run_and_all_text_bearing_blocks() {
        let bold = InlineStyle {
            bold: true,
            ..Default::default()
        };
        let mut doc = RichDocument::default();
        doc.push_block(RichBlock::Paragraph {
            runs: vec![
                InlineRun::plain("foobar "),
                InlineRun {
                    text: "Foo".to_owned(),
                    style: bold.clone(),
                },
                InlineRun::plain("Bar"),
            ],
            align: BlockAlign::Left,
            indent: 0,
        });
        doc.push_block(RichBlock::ChecklistItem {
            checked: false,
            text: "check fooBar".to_owned(),
        });
        doc.push_block(RichBlock::Blockquote {
            text: "quote foobar".to_owned(),
        });
        doc.push_block(RichBlock::CodeBlock {
            language: "rust".to_owned(),
            code: "let x = \"foobar\";".to_owned(),
        });
        doc.push_block(RichBlock::table_from_rows(
            vec![vec!["col".to_owned(), "FOOBAR".to_owned()]],
            Vec::new(),
        ));
        doc.push_block(RichBlock::HorizontalRule);

        // Single replacement at match_idx = 1 targets the cross-run "FooBar" in block 0, preserving "foobar ".
        let occ = replace_match_at(&mut doc, "foobar", 1, "Baz").unwrap();
        assert_eq!(occ.block_idx, 0);
        assert_eq!(doc.blocks[0].plain_text(), "foobar Baz");
        assert!(doc.blocks[0].runs().unwrap().iter().any(|r| r.text == "Baz" && r.style.bold));

        // Replace all updates remaining match in block 0 plus checklist, blockquote, code block, and table cell.
        let replaced = replace_all_matches(&mut doc, "foobar", "foobar_next");
        assert_eq!(replaced, 5);
        assert_eq!(doc.blocks[0].plain_text(), "foobar_next Baz");
        assert_eq!(doc.blocks[1].plain_text(), "check foobar_next");
        assert_eq!(doc.blocks[2].plain_text(), "quote foobar_next");
        assert_eq!(doc.blocks[3].plain_text(), "let x = \"foobar_next\";");
        assert_eq!(doc.blocks[4].plain_text(), "col | foobar_next");
    }

    #[test]
    fn replace_all_matches_handles_many_matches_in_single_pass() {
        let mut runs = Vec::new();
        for i in 0..200 {
            if i % 2 == 0 {
                runs.push(InlineRun::plain("hit "));
            } else {
                runs.push(InlineRun {
                    text: "Hit ".to_owned(),
                    style: InlineStyle { bold: true, ..Default::default() },
                });
            }
        }
        let mut doc = RichDocument::default();
        doc.push_block(RichBlock::Paragraph {
            runs,
            align: BlockAlign::Left,
            indent: 0,
        });
        let replaced = replace_all_matches(&mut doc, "hit", "OK");
        assert_eq!(replaced, 200);
        let text = doc.blocks[0].plain_text();
        assert_eq!(text.matches("OK").count(), 200);
    }
}
