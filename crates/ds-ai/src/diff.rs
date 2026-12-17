//! Pure-Rust LCS line diff engine used for Editor Diff Preview and Conflict Merge Preview.

use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::fmt::Write as _;

/// Maximum DP matrix cells before falling back to a simple block diff for huge inputs.
const MAX_LCS_CELLS: usize = 2_000_000;

/// Classification of a single line in a line-level diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextDiffKind {
    /// Line is unchanged in both original and proposed text.
    Equal,
    /// Line exists only in the original text.
    Removed,
    /// Line exists only in the proposed text.
    Added,
}

/// Single line entry produced by [`diff_text_lines`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextDiffLine {
    /// Change kind.
    pub kind: TextDiffKind,
    /// Line text without trailing newline.
    pub text: String,
    /// 1-based line number in the original text (`None` for [`TextDiffKind::Added`]).
    pub old_line: Option<usize>,
    /// 1-based line number in the proposed text (`None` for [`TextDiffKind::Removed`]).
    pub new_line: Option<usize>,
}

/// Aggregate line counts for a computed diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TextDiffSummary {
    /// Number of [`TextDiffKind::Added`] lines.
    pub added: usize,
    /// Number of [`TextDiffKind::Removed`] lines.
    pub removed: usize,
    /// Number of [`TextDiffKind::Equal`] lines.
    pub unchanged: usize,
}

fn normalize_newlines(s: &str) -> Cow<'_, str> {
    if s.contains('\r') {
        Cow::Owned(s.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(s)
    }
}

fn split_lines(s: &str) -> Vec<&str> {
    if s.is_empty() {
        Vec::new()
    } else {
        s.split('\n').collect()
    }
}

/// Computes an exact line-by-line LCS diff between `original` and `proposed`.
///
/// Strips common leading/trailing lines first for performance and gracefully falls back to a
/// linear removed/added block if the differing middle region exceeds `MAX_LCS_CELLS`.
#[must_use]
pub fn diff_text_lines(original: &str, proposed: &str) -> Vec<TextDiffLine> {
    let orig_norm = normalize_newlines(original);
    let prop_norm = normalize_newlines(proposed);
    let old_lines = split_lines(&orig_norm);
    let new_lines = split_lines(&prop_norm);

    let mut prefix = 0usize;
    let min_len = old_lines.len().min(new_lines.len());
    while prefix < min_len && old_lines[prefix] == new_lines[prefix] {
        prefix += 1;
    }

    let mut suffix = 0usize;
    while suffix < (min_len - prefix)
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let mut out = Vec::with_capacity(old_lines.len().max(new_lines.len()));
    for (idx, line) in old_lines.iter().enumerate().take(prefix) {
        out.push(TextDiffLine {
            kind: TextDiffKind::Equal,
            text: (*line).to_owned(),
            old_line: Some(idx + 1),
            new_line: Some(idx + 1),
        });
    }

    let old_mid = &old_lines[prefix..old_lines.len() - suffix];
    let new_mid = &new_lines[prefix..new_lines.len() - suffix];

    diff_middle_lcs(old_mid, new_mid, prefix, &mut out);

    let old_tail_start = old_lines.len() - suffix;
    let new_tail_start = new_lines.len() - suffix;
    for offset in 0..suffix {
        out.push(TextDiffLine {
            kind: TextDiffKind::Equal,
            text: old_lines[old_tail_start + offset].to_owned(),
            old_line: Some(old_tail_start + offset + 1),
            new_line: Some(new_tail_start + offset + 1),
        });
    }

    out
}

fn diff_middle_lcs(
    old_mid: &[&str],
    new_mid: &[&str],
    line_offset: usize,
    out: &mut Vec<TextDiffLine>,
) {
    let m = old_mid.len();
    let n = new_mid.len();
    if m == 0 {
        for (j, line) in new_mid.iter().enumerate() {
            out.push(TextDiffLine {
                kind: TextDiffKind::Added,
                text: (*line).to_owned(),
                old_line: None,
                new_line: Some(line_offset + j + 1),
            });
        }
        return;
    }
    if n == 0 {
        for (i, line) in old_mid.iter().enumerate() {
            out.push(TextDiffLine {
                kind: TextDiffKind::Removed,
                text: (*line).to_owned(),
                old_line: Some(line_offset + i + 1),
                new_line: None,
            });
        }
        return;
    }

    let cells = (m + 1).saturating_mul(n + 1);
    if cells > MAX_LCS_CELLS {
        for (i, line) in old_mid.iter().enumerate() {
            out.push(TextDiffLine {
                kind: TextDiffKind::Removed,
                text: (*line).to_owned(),
                old_line: Some(line_offset + i + 1),
                new_line: None,
            });
        }
        for (j, line) in new_mid.iter().enumerate() {
            out.push(TextDiffLine {
                kind: TextDiffKind::Added,
                text: (*line).to_owned(),
                old_line: None,
                new_line: Some(line_offset + j + 1),
            });
        }
        return;
    }

    let cols = n + 1;
    let mut dp = vec![0u32; (m + 1) * cols];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            let val = if old_mid[i] == new_mid[j] {
                dp[(i + 1) * cols + (j + 1)] + 1
            } else {
                dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
            };
            dp[i * cols + j] = val;
        }
    }

    let mut i = 0usize;
    let mut j = 0usize;
    while i < m && j < n {
        if old_mid[i] == new_mid[j] {
            out.push(TextDiffLine {
                kind: TextDiffKind::Equal,
                text: old_mid[i].to_owned(),
                old_line: Some(line_offset + i + 1),
                new_line: Some(line_offset + j + 1),
            });
            i += 1;
            j += 1;
        } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
            out.push(TextDiffLine {
                kind: TextDiffKind::Removed,
                text: old_mid[i].to_owned(),
                old_line: Some(line_offset + i + 1),
                new_line: None,
            });
            i += 1;
        } else {
            out.push(TextDiffLine {
                kind: TextDiffKind::Added,
                text: new_mid[j].to_owned(),
                old_line: None,
                new_line: Some(line_offset + j + 1),
            });
            j += 1;
        }
    }
    while i < m {
        out.push(TextDiffLine {
            kind: TextDiffKind::Removed,
            text: old_mid[i].to_owned(),
            old_line: Some(line_offset + i + 1),
            new_line: None,
        });
        i += 1;
    }
    while j < n {
        out.push(TextDiffLine {
            kind: TextDiffKind::Added,
            text: new_mid[j].to_owned(),
            old_line: None,
            new_line: Some(line_offset + j + 1),
        });
        j += 1;
    }
}

/// Counts added, removed, and unchanged lines in `lines`.
#[must_use]
pub fn summarize_diff(lines: &[TextDiffLine]) -> TextDiffSummary {
    let mut summary = TextDiffSummary::default();
    for line in lines {
        match line.kind {
            TextDiffKind::Equal => summary.unchanged += 1,
            TextDiffKind::Removed => summary.removed += 1,
            TextDiffKind::Added => summary.added += 1,
        }
    }
    summary
}

/// Formats `lines` as a compact unified-style preview (`- `, `+ `, `  `).
#[must_use]
pub fn format_unified_diff(lines: &[TextDiffLine]) -> String {
    let mut out = String::new();
    for (idx, line) in lines.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let prefix = match line.kind {
            TextDiffKind::Equal => "  ",
            TextDiffKind::Removed => "- ",
            TextDiffKind::Added => "+ ",
        };
        let _ = write!(out, "{prefix}{}", line.text);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lcs_diff_tracks_line_numbers_and_summary() {
        let orig = "alpha\nbeta\ngamma\ndelta";
        let prop = "alpha\nBETA\ngamma\nepsilon\ndelta";
        let diff = diff_text_lines(orig, prop);
        let summary = summarize_diff(&diff);
        assert_eq!(
            summary,
            TextDiffSummary {
                added: 2,
                removed: 1,
                unchanged: 3,
            }
        );
        // Reconstructing old and new from diff lines must match originals exactly.
        let rebuilt_old: Vec<&str> = diff
            .iter()
            .filter(|l| l.kind != TextDiffKind::Added)
            .map(|l| l.text.as_str())
            .collect();
        let rebuilt_new: Vec<&str> = diff
            .iter()
            .filter(|l| l.kind != TextDiffKind::Removed)
            .map(|l| l.text.as_str())
            .collect();
        assert_eq!(rebuilt_old.join("\n"), orig);
        assert_eq!(rebuilt_new.join("\n"), prop);
    }
}
