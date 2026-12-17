//! Multi-run inline editing and per-selection formatting helpers for [`RichBlock`].

use crate::rich_model::{InlineRun, InlineStyle};
use crate::text_input_utf16::clamp_char_boundary;
use std::ops::Range;

/// Synchronizes `runs` to match `new_plain` using a zero-alloc single-run fast path
/// and byte-slice prefix/suffix diffing snapped to UTF-8 char boundaries for multi-run blocks.
pub fn sync_runs_with_plain_edit(runs: &mut Vec<InlineRun>, new_plain: &str) {
    if runs.is_empty() {
        runs.push(InlineRun::plain(new_plain));
        return;
    }
    if runs.len() == 1 {
        if runs[0].text != new_plain {
            runs[0].text.clear();
            runs[0].text.push_str(new_plain);
        }
        return;
    }

    let new_bytes = new_plain.as_bytes();
    let total_old_len: usize = runs.iter().map(|r| r.text.len()).sum();
    let mut prefix = 0usize;
    'prefix_loop: for run in runs.iter() {
        let rb = run.text.as_bytes();
        let avail = new_bytes.len() - prefix;
        let cmp_len = rb.len().min(avail);
        if rb[..cmp_len] == new_bytes[prefix..prefix + cmp_len] {
            prefix += cmp_len;
            if cmp_len < rb.len() {
                break 'prefix_loop;
            }
        } else {
            for i in 0..cmp_len {
                if rb[i] != new_bytes[prefix + i] {
                    prefix += i;
                    break 'prefix_loop;
                }
            }
        }
    }

    if prefix == total_old_len && prefix == new_plain.len() {
        return;
    }
    while prefix > 0 && !new_plain.is_char_boundary(prefix) {
        prefix -= 1;
    }

    let max_suffix = (total_old_len - prefix).min(new_plain.len() - prefix);
    let mut suffix = 0usize;
    let mut rem_new = &new_bytes[prefix..];
    'suffix_loop: for run in runs.iter().rev() {
        let rb = run.text.as_bytes();
        let max_here = max_suffix - suffix;
        if max_here == 0 {
            break;
        }
        let take = rb.len().min(max_here);
        let r_slice = &rb[rb.len() - take..];
        let n_slice = &rem_new[rem_new.len() - take..];
        if r_slice == n_slice {
            suffix += take;
            rem_new = &rem_new[..rem_new.len() - take];
            if take < rb.len() {
                break 'suffix_loop;
            }
        } else {
            for i in 0..take {
                if r_slice[take - 1 - i] != n_slice[take - 1 - i] {
                    suffix += i;
                    break 'suffix_loop;
                }
            }
        }
    }
    while suffix > 0 && !new_plain.is_char_boundary(new_plain.len() - suffix) {
        suffix -= 1;
    }

    let del_start = prefix;
    let del_end = total_old_len - suffix;
    let inserted = &new_plain[prefix..(new_plain.len() - suffix)];

    // Fast path: edit falls cleanly within a single run in-place.
    let mut cursor = 0usize;
    let mut target_idx = None;
    for (idx, run) in runs.iter().enumerate() {
        let run_start = cursor;
        let run_end = cursor + run.text.len();
        cursor = run_end;
        let at_boundary_with_delete = run_end == del_start && del_start < del_end;
        if !at_boundary_with_delete
            && del_start >= run_start
            && del_end <= run_end
            && run.text.is_char_boundary(del_start - run_start)
            && run.text.is_char_boundary(del_end - run_start)
        {
            target_idx = Some((idx, del_start - run_start, del_end - run_start));
            break;
        }
    }

    if let Some((idx, ls, le)) = target_idx {
        runs[idx].text.replace_range(ls..le, inserted);
        if runs[idx].text.is_empty() && runs.len() > 1 {
            runs.remove(idx);
            merge_adjacent_runs(runs);
        }
        return;
    }

    splice_runs(runs, del_start..del_end, inserted, None);
    merge_adjacent_runs(runs);
}

/// Replaces `range` (byte offsets in concatenated plain text) inside `runs` with `inserted`,
/// optionally applying `override_style` to the inserted segment.
pub fn splice_runs(
    runs: &mut Vec<InlineRun>,
    range: Range<usize>,
    inserted: &str,
    override_style: Option<InlineStyle>,
) {
    if runs.is_empty() {
        runs.push(InlineRun {
            text: inserted.to_owned(),
            style: override_style.unwrap_or_default(),
        });
        return;
    }

    let mut out = Vec::with_capacity(runs.len() + 2);
    let mut cursor = 0usize;
    let mut inserted_done = false;
    let total_len: usize = runs.iter().map(|r| r.text.len()).sum();
    let rs = range.start.min(total_len);
    let re = range.end.min(total_len).max(rs);

    for run in runs.drain(..) {
        let len = run.text.len();
        let run_start = cursor;
        let run_end = cursor + len;
        cursor = run_end;

        if run_end < rs || (run_end == rs && rs < re) {
            out.push(run);
            continue;
        }
        if run_start > re {
            if !inserted_done {
                let st = override_style.clone().unwrap_or_default();
                if !inserted.is_empty() {
                    out.push(InlineRun {
                        text: inserted.to_owned(),
                        style: st,
                    });
                }
                inserted_done = true;
            }
            out.push(run);
            continue;
        }

        let left_len = clamp_char_boundary(&run.text, rs.saturating_sub(run_start));
        let right_start = clamp_char_boundary(&run.text, re.saturating_sub(run_start)).max(left_len);
        let left_str = &run.text[..left_len];
        let right_str = &run.text[right_start..];

        if !left_str.is_empty() {
            out.push(InlineRun {
                text: left_str.to_owned(),
                style: run.style.clone(),
            });
        }
        if !inserted_done && rs >= run_start && rs <= run_end {
            if !inserted.is_empty() {
                let style = override_style.clone().unwrap_or_else(|| run.style.clone());
                out.push(InlineRun {
                    text: inserted.to_owned(),
                    style,
                });
            }
            inserted_done = true;
        }
        if !right_str.is_empty() {
            out.push(InlineRun {
                text: right_str.to_owned(),
                style: run.style,
            });
        }
    }

    if !inserted_done && !inserted.is_empty() {
        out.push(InlineRun {
            text: inserted.to_owned(),
            style: override_style.unwrap_or_default(),
        });
    }
    if out.is_empty() {
        out.push(InlineRun::plain(""));
    }
    *runs = out;
    merge_adjacent_runs(runs);
}

/// Replaces sorted, non-overlapping byte `ranges` inside `runs` with `inserted` in a single linear pass,
/// preserving each match's starting run style.
pub(crate) fn splice_runs_many(
    runs: &mut Vec<InlineRun>,
    ranges: &[Range<usize>],
    inserted: &str,
) {
    if ranges.is_empty() {
        return;
    }
    if runs.is_empty() {
        runs.push(InlineRun::plain(inserted));
        return;
    }
    let total_len: usize = runs.iter().map(|r| r.text.len()).sum();
    let mut out = Vec::with_capacity(runs.len() + ranges.len());
    let mut run_start = 0usize;
    let mut r_idx = 0usize;
    let mut match_started = false;

    for run in runs.drain(..) {
        let run_len = run.text.len();
        let run_end = run_start + run_len;
        let mut pos = 0usize;

        while r_idx < ranges.len() {
            let rs = ranges[r_idx].start.min(total_len);
            let re = ranges[r_idx].end.min(total_len).max(rs);
            if re <= rs {
                r_idx += 1;
                continue;
            }
            if rs >= run_end {
                break;
            }
            if !match_started {
                let rel_s = clamp_char_boundary(&run.text, rs.saturating_sub(run_start));
                if rel_s > pos {
                    out.push(InlineRun {
                        text: run.text[pos..rel_s].to_owned(),
                        style: run.style.clone(),
                    });
                }
                if !inserted.is_empty() {
                    out.push(InlineRun {
                        text: inserted.to_owned(),
                        style: run.style.clone(),
                    });
                }
                match_started = true;
            }
            if re <= run_end {
                let rel_e = clamp_char_boundary(&run.text, re - run_start);
                pos = rel_e;
                match_started = false;
                r_idx += 1;
            } else {
                pos = run_len;
                break;
            }
        }

        if pos < run_len {
            out.push(InlineRun {
                text: run.text[pos..].to_owned(),
                style: run.style,
            });
        }
        run_start = run_end;
    }

    if out.is_empty() {
        out.push(InlineRun::plain(""));
    }
    *runs = out;
    merge_adjacent_runs(runs);
}

/// Applies `style_fn` ONLY to the byte `range` within `runs` (splitting boundary runs as needed).
/// If `range` is empty, applies `style_fn` to all runs in the block.
pub fn apply_style_to_range(
    runs: &mut Vec<InlineRun>,
    range: Range<usize>,
    mut style_fn: impl FnMut(&mut InlineStyle),
) {
    let total: usize = runs.iter().map(|r| r.text.len()).sum();
    if total == 0 || range.is_empty() || (range.start == 0 && range.end >= total) {
        for run in runs.iter_mut() {
            style_fn(&mut run.style);
        }
        merge_adjacent_runs(runs);
        return;
    }

    let rs = range.start.min(total);
    let re = range.end.min(total).max(rs);
    let mut out = Vec::with_capacity(runs.len() + 2);
    let mut cursor = 0usize;

    for run in runs.drain(..) {
        let len = run.text.len();
        let run_start = cursor;
        let run_end = cursor + len;
        cursor = run_end;

        if run_end <= rs || run_start >= re {
            out.push(run);
            continue;
        }
        let s_rel = clamp_char_boundary(&run.text, rs.saturating_sub(run_start));
        let e_rel = clamp_char_boundary(&run.text, re.saturating_sub(run_start)).max(s_rel);
        if s_rel > 0 {
            out.push(InlineRun {
                text: run.text[..s_rel].to_owned(),
                style: run.style.clone(),
            });
        }
        if e_rel > s_rel {
            let mut st = run.style.clone();
            style_fn(&mut st);
            out.push(InlineRun {
                text: run.text[s_rel..e_rel].to_owned(),
                style: st,
            });
        }
        if e_rel < len {
            out.push(InlineRun {
                text: run.text[e_rel..].to_owned(),
                style: run.style,
            });
        }
    }
    *runs = out;
    merge_adjacent_runs(runs);
}

/// Merges consecutive runs that share identical [`InlineStyle`].
pub fn merge_adjacent_runs(runs: &mut Vec<InlineRun>) {
    if runs.len() <= 1 {
        return;
    }
    let mut merged: Vec<InlineRun> = Vec::with_capacity(runs.len());
    for run in runs.drain(..) {
        if run.text.is_empty() && !merged.is_empty() {
            continue;
        }
        if let Some(last) = merged.last_mut()
            && last.style == run.style
        {
            last.text.push_str(&run.text);
        } else {
            merged.push(run);
        }
    }
    if merged.is_empty() {
        merged.push(InlineRun::plain(""));
    }
    *runs = merged;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_preserves_surrounding_inline_runs() {
        let bold_style = InlineStyle {
            bold: true,
            ..Default::default()
        };
        let mut runs = vec![
            InlineRun::plain("Hello "),
            InlineRun {
                text: "world".to_owned(),
                style: bold_style,
            },
            InlineRun::plain("!"),
        ];
        sync_runs_with_plain_edit(&mut runs, "Hello Rust world!");
        assert_eq!(runs.len(), 3);
        assert_eq!(runs[0].text, "Hello Rust ");
        assert!(!runs[0].style.bold);
        assert_eq!(runs[1].text, "world");
        assert!(runs[1].style.bold);
        assert_eq!(runs[2].text, "!");
    }

    #[test]
    fn sync_runs_zero_alloc_handles_single_run_and_utf8_boundaries() {
        let mut single = vec![InlineRun::plain("笔记")];
        sync_runs_with_plain_edit(&mut single, "笔记更新");
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].text, "笔记更新");

        let bold = InlineStyle {
            bold: true,
            ..Default::default()
        };
        let mut multi = vec![
            InlineRun::plain("😀 "),
            InlineRun {
                text: "中文".to_owned(),
                style: bold,
            },
            InlineRun::plain(" 末尾"),
        ];
        // 1. Replace 😀 -> 😁 (shares leading 0xF0 0x9F UTF-8 bytes) while preserving bold "中文"
        sync_runs_with_plain_edit(&mut multi, "😁 中文 末尾");
        assert!(multi.iter().any(|r| r.style.bold && r.text == "中文"));
        // 2. Append inside bold CJK run
        sync_runs_with_plain_edit(&mut multi, "😁 中文测试 末尾");
        let combined: String = multi.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(combined, "😁 中文测试 末尾");
        assert!(multi.iter().any(|r| r.style.bold && r.text == "中文测试"));
    }

    #[test]
    fn style_applies_only_to_selected_range() {
        let mut runs = vec![InlineRun::plain("Hello Rust World")];
        apply_style_to_range(&mut runs, 6..10, |s| s.bold = true);
        assert_eq!(runs.len(), 3);
        assert_eq!(runs[0].text, "Hello ");
        assert!(!runs[0].style.bold);
        assert_eq!(runs[1].text, "Rust");
        assert!(runs[1].style.bold);
        assert_eq!(runs[2].text, " World");
        assert!(!runs[2].style.bold);
    }

    #[test]
    fn emptying_and_multi_run_deletion_leave_valid_plain_run() {
        let bold = InlineStyle {
            bold: true,
            ..Default::default()
        };
        let mut runs = vec![
            InlineRun::plain("Alpha "),
            InlineRun {
                text: "Beta".to_owned(),
                style: bold,
            },
            InlineRun::plain(" Gamma"),
        ];
        sync_runs_with_plain_edit(&mut runs, "Alpha Gamma");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].text, "Alpha Gamma");

        let mut multi = vec![
            InlineRun::plain("One "),
            InlineRun {
                text: "Two".to_owned(),
                style: InlineStyle {
                    italic: true,
                    ..Default::default()
                },
            },
        ];
        sync_runs_with_plain_edit(&mut multi, "");
        assert_eq!(multi.len(), 1);
        assert_eq!(multi[0].text, "");
    }

    #[test]
    fn cjk_ime_edits_and_misaligned_offsets_never_panic() {
        let bold = InlineStyle { bold: true, ..Default::default() };
        let mut runs = vec![
            InlineRun::plain("你好 "),
            InlineRun { text: "世界".to_owned(), style: bold.clone() },
            InlineRun::plain(" 测试"),
        ];
        // Simulates Windows IME preedit typing pinyin then committing Chinese in bold run
        for step in ["你好 ni 世界 测试", "你好 niha 世界 测试", "你好 世界 测试", "你好 中文 测试"] {
            sync_runs_with_plain_edit(&mut runs, step);
        }
        let plain: String = runs.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(plain, "你好 中文 测试");

        // Mid-char byte ranges to splice_runs and apply_style_to_range must snap safely
        let mut mid = vec![InlineRun::plain("群晖"), InlineRun { text: "笔记".to_owned(), style: bold }];
        splice_runs(&mut mid, 1..8, "云", None);
        apply_style_to_range(&mut mid, 1..5, |s| s.italic = true);
    }
}
