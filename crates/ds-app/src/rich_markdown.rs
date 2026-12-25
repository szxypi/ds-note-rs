//! Bidirectional converter between [`RichDocument`] and GitHub-Flavored Markdown.

use crate::rich_markdown_parse::{
    is_fence_close, is_hr_line, is_table_sep, parse_checklist_line, parse_fence_open,
    parse_heading_line, parse_inline_md, parse_notestation_img, parse_notestation_pdf,
    parse_ordered_line, parse_table_alignments, split_table_row,
};
use crate::rich_model::{BlockAlign, InlineRun, RichBlock, RichDocument};
use std::fmt::Write as _;
use std::sync::Arc;

/// Converts a [`RichDocument`] to GitHub-Flavored Markdown.
#[must_use]
pub fn rich_doc_to_markdown(doc: &RichDocument) -> String {
    let mut out = String::with_capacity(doc.blocks.len().saturating_mul(64));
    let mut prev_list = false;
    for (i, block) in doc.blocks.iter().enumerate() {
        let is_list = matches!(
            block.as_ref(),
            RichBlock::BulletItem { .. }
                | RichBlock::OrderedItem { .. }
                | RichBlock::ChecklistItem { .. }
        );
        if i > 0 {
            out.push_str(if prev_list && is_list { "\n" } else { "\n\n" });
        }
        prev_list = is_list;
        match block.as_ref() {
            RichBlock::Paragraph { runs, .. } => write_runs_md(runs, &mut out),
            RichBlock::Heading { level, runs, .. } => {
                for _ in 0..(*level).clamp(1, 6) {
                    out.push('#');
                }
                out.push(' ');
                write_runs_md(runs, &mut out);
            }
            RichBlock::BulletItem { runs, indent } => {
                for _ in 0..(*indent).min(6) {
                    out.push_str("  ");
                }
                out.push_str("- ");
                write_runs_md(runs, &mut out);
            }
            RichBlock::OrderedItem {
                index,
                runs,
                indent,
            } => {
                for _ in 0..(*indent).min(6) {
                    out.push_str("  ");
                }
                let _ = write!(out, "{index}. ");
                write_runs_md(runs, &mut out);
            }
            RichBlock::ChecklistItem { checked, text } => {
                out.push_str(if *checked { "- [x] " } else { "- [ ] " });
                out.push_str(text);
            }
            RichBlock::Blockquote { text } => {
                for (li, line) in text.split('\n').enumerate() {
                    if li > 0 {
                        out.push('\n');
                    }
                    out.push_str("> ");
                    out.push_str(line);
                }
            }
            RichBlock::CodeBlock { language, code } => {
                let fence_len = max_backtick_run(code).max(2) + 1;
                let fence = "`".repeat(fence_len);
                let _ = write!(out, "{fence}{language}\n{code}");
                if !code.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str(&fence);
            }
            RichBlock::Table { rows, alignments } => write_table_md(rows, alignments, &mut out),
            RichBlock::HorizontalRule => out.push_str("---"),
            RichBlock::InlineImage { ref_id, alt, .. } => {
                let _ = write!(out, "![{alt}](notestation-img://{ref_id})");
            }
            RichBlock::InlinePdf { pdf_ref, filename } => {
                let safe_name = filename.replace(['\r', '\n'], " ");
                let mut encoded_ref = String::with_capacity(pdf_ref.len());
                for b in pdf_ref.bytes() {
                    if b == b'%' || b == b')' || b <= b' ' || b == 0x7f {
                        let _ = write!(encoded_ref, "%{b:02X}");
                    } else {
                        encoded_ref.push(b as char);
                    }
                }
                let _ = write!(out, "![{safe_name}](notestation-pdf://{encoded_ref})");
            }
        }
    }
    out
}

fn max_backtick_run(s: &str) -> usize {
    let (mut best, mut cur) = (0usize, 0usize);
    for &b in s.as_bytes() {
        if b == b'`' {
            cur += 1;
            best = best.max(cur);
        } else {
            cur = 0;
        }
    }
    best
}

fn write_table_md(rows: &[Vec<String>], alignments: &[BlockAlign], out: &mut String) {
    let Some(header) = rows.first() else {
        return;
    };
    let cols = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
    write_table_row(header, cols, out);
    out.push_str("\n|");
    for c in 0..cols {
        match alignments.get(c).copied().unwrap_or(BlockAlign::Left) {
            BlockAlign::Left => out.push_str(" --- |"),
            BlockAlign::Center => out.push_str(" :---: |"),
            BlockAlign::Right => out.push_str(" ---: |"),
        }
    }
    for row in rows.iter().skip(1) {
        out.push('\n');
        write_table_row(row, cols, out);
    }
}

fn write_table_row(row: &[String], cols: usize, out: &mut String) {
    out.push('|');
    for c in 0..cols {
        out.push(' ');
        if let Some(cell) = row.get(c) {
            out.push_str(&cell.replace('|', "\\|").replace('\n', "<br>"));
        }
        out.push_str(" |");
    }
}

fn write_runs_md(runs: &[InlineRun], out: &mut String) {
    for r in runs {
        if r.text.is_empty() {
            continue;
        }
        let inner = if r.style.code {
            if r.text.contains('`') {
                format!("`` {} ``", r.text)
            } else {
                format!("`{}`", r.text)
            }
        } else {
            let mut s = r.text.clone();
            if r.style.strikethrough {
                s = format!("~~{s}~~");
            }
            if r.style.italic {
                s = format!("*{s}*");
            }
            if r.style.bold {
                s = format!("**{s}**");
            }
            if r.style.bg_color.is_some() {
                s = format!("=={s}==");
            }
            s
        };
        if let Some(url) = r
            .style
            .link
            .as_deref()
            .filter(|u| crate::rich_html_write::is_safe_link_url(u))
        {
            let _ = write!(out, "[{inner}]({url})");
        } else {
            out.push_str(&inner);
        }
    }
}

/// Parses GitHub-Flavored Markdown into a [`RichDocument`].
#[must_use]
pub fn markdown_to_rich_doc(md: &str) -> RichDocument {
    ParsedMarkdown::default().update(md)
}

/// A parsed Markdown source that can be re-parsed incrementally after an edit.
#[derive(Debug, Clone, Default)]
pub struct ParsedMarkdown {
    /// Source with `\n` line endings.
    source: String,
    blocks: Vec<Arc<RichBlock>>,
    /// 0-based source line on which each block starts.
    starts: Vec<usize>,
}

impl ParsedMarkdown {
    /// 0-based source line on which each block starts; empty for a blank source.
    #[must_use]
    pub fn block_lines(&self) -> &[usize] {
        &self.starts
    }

    /// Parses `md`, re-parsing only the blocks around the text that differs from the last call.
    ///
    /// The result equals a full parse. Untouched blocks keep their `Arc` identity.
    pub fn update(&mut self, md: &str) -> RichDocument {
        let source = if memchr::memchr(b'\r', md.as_bytes()).is_some() {
            md.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            md.to_owned()
        };
        let lines: Vec<&str> = source.split('\n').collect();
        let (prefix, suffix) = common_affixes(self.source.as_bytes(), source.as_bytes());
        let newlines = |s: &str| memchr::memchr_iter(b'\n', s.as_bytes()).count();
        let first_changed = newlines(&source[..floor_char_boundary(&source, prefix)]);

        // Restart one block above the edit: a block's kind also depends on the line below its first.
        let keep = self.starts.partition_point(|&s| s <= first_changed).saturating_sub(2);
        let from = if keep == 0 { 0 } else { self.starts[keep] };
        let old_blocks = std::mem::take(&mut self.blocks);
        let old_starts = std::mem::take(&mut self.starts);
        self.blocks.extend_from_slice(&old_blocks[..keep]);
        self.starts.extend_from_slice(&old_starts[..keep]);

        // Every line after a newline inside the common suffix is unchanged through the end.
        let old_line_count = if self.source.is_empty() { 1 } else { newlines(&self.source) + 1 };
        let tail_start = ceil_char_boundary(&source, source.len() - suffix);
        let first_stable = lines.len() - newlines(&source[tail_start..]);
        let resync = |line: usize, blocks: &mut Vec<Arc<RichBlock>>, starts: &mut Vec<usize>| {
            if line < first_stable {
                return false;
            }
            let old_line = line + old_line_count - lines.len();
            let Ok(ix) = old_starts.binary_search(&old_line) else {
                return false;
            };
            blocks.extend_from_slice(&old_blocks[ix..]);
            starts.extend(old_starts[ix..].iter().map(|s| s + lines.len() - old_line_count));
            true
        };
        parse_blocks(&lines, from, &mut self.blocks, &mut self.starts, resync);
        crate::rich_model::renumber_ordered_lists(&mut self.blocks);
        self.source = source;
        if self.blocks.is_empty() {
            RichDocument::empty()
        } else {
            RichDocument { blocks: self.blocks.clone() }
        }
    }
}

fn floor_char_boundary(s: &str, idx: usize) -> usize {
    crate::text_input_utf16::clamp_char_boundary(s, idx)
}

fn ceil_char_boundary(s: &str, mut idx: usize) -> usize {
    while !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

/// Lengths of the common prefix and of the common suffix after it.
pub(crate) fn common_affixes(a: &[u8], b: &[u8]) -> (usize, usize) {
    const CHUNK: usize = 64;
    let max = a.len().min(b.len());
    let mut prefix = 0;
    while prefix + CHUNK <= max && a[prefix..prefix + CHUNK] == b[prefix..prefix + CHUNK] {
        prefix += CHUNK;
    }
    prefix += a[prefix..max].iter().zip(&b[prefix..max]).take_while(|(x, y)| x == y).count();
    let max = max - prefix;
    let (a, b) = (&a[a.len() - max..], &b[b.len() - max..]);
    let mut suffix = 0;
    while suffix + CHUNK <= max
        && a[max - suffix - CHUNK..max - suffix] == b[max - suffix - CHUNK..max - suffix]
    {
        suffix += CHUNK;
    }
    suffix += a[..max - suffix]
        .iter()
        .rev()
        .zip(b[..max - suffix].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    (prefix, suffix)
}

/// Parses `lines[from..]` onto `blocks` and `starts`.
///
/// Between blocks, `resync(line, ..)` may append the remaining blocks itself and return `true`.
fn parse_blocks(
    lines: &[&str],
    from: usize,
    blocks: &mut Vec<Arc<RichBlock>>,
    starts: &mut Vec<usize>,
    resync: impl Fn(usize, &mut Vec<Arc<RichBlock>>, &mut Vec<usize>) -> bool,
) {
    let mut para_buf: Vec<&str> = Vec::new();
    let mut line_start = from;
    let mut i = from;
    // Buffered paragraph lines are always the ones directly above line `end`.
    let flush_para = |buf: &mut Vec<&str>, blocks: &mut Vec<Arc<RichBlock>>, starts: &mut Vec<usize>, end: usize| {
        if !buf.is_empty() {
            starts.push(end - buf.len());
            let joined = buf.join("\n");
            blocks.push(Arc::new(RichBlock::Paragraph {
                runs: parse_inline_md(&joined),
                align: BlockAlign::Left,
                indent: 0,
            }));
            buf.clear();
        }
    };

    while i < lines.len() {
        starts.resize(blocks.len(), line_start);
        if para_buf.is_empty() && resync(i, blocks, starts) {
            return;
        }
        line_start = i;
        let line = lines[i];
        let trimmed = line.trim();
        if trimmed.is_empty() {
            flush_para(&mut para_buf, blocks, starts, i);
            i += 1;
            continue;
        }
        if let Some((fence, fence_len, lang)) = parse_fence_open(trimmed) {
            flush_para(&mut para_buf, blocks, starts, i);
            let mut code_lines = Vec::new();
            i += 1;
            while i < lines.len() && !is_fence_close(lines[i].trim(), fence, fence_len) {
                code_lines.push(lines[i]);
                i += 1;
            }
            if i < lines.len() {
                i += 1;
            }
            blocks.push(Arc::new(RichBlock::CodeBlock {
                language: lang.to_owned(),
                code: code_lines.join("\n"),
            }));
            continue;
        }
        if is_hr_line(trimmed) {
            flush_para(&mut para_buf, blocks, starts, i);
            blocks.push(Arc::new(RichBlock::HorizontalRule));
            i += 1;
            continue;
        }
        if let Some((lvl, rest)) = parse_heading_line(trimmed) {
            flush_para(&mut para_buf, blocks, starts, i);
            blocks.push(Arc::new(RichBlock::Heading {
                level: lvl,
                runs: parse_inline_md(rest),
                align: BlockAlign::Left,
            }));
            i += 1;
            continue;
        }
        if let Some((alt, ref_id)) = parse_notestation_img(trimmed) {
            flush_para(&mut para_buf, blocks, starts, i);
            blocks.push(Arc::new(RichBlock::InlineImage {
                ref_id,
                alt,
                width_px: None,
            }));
            i += 1;
            continue;
        }
        if let Some((filename, pdf_ref)) = parse_notestation_pdf(trimmed) {
            flush_para(&mut para_buf, blocks, starts, i);
            blocks.push(Arc::new(RichBlock::InlinePdf { pdf_ref, filename }));
            i += 1;
            continue;
        }
        if line.contains('|') && i + 1 < lines.len() && is_table_sep(lines[i + 1]) {
            flush_para(&mut para_buf, blocks, starts, i);
            let alignments = parse_table_alignments(lines[i + 1]).unwrap_or_default();
            let mut rows = vec![split_table_row(line)];
            i += 2;
            while i < lines.len() && lines[i].contains('|') && !lines[i].trim().is_empty() {
                rows.push(split_table_row(lines[i]));
                i += 1;
            }
            blocks.push(Arc::new(RichBlock::table_from_rows(rows, alignments)));
            continue;
        }
        if trimmed.starts_with('>') {
            flush_para(&mut para_buf, blocks, starts, i);
            let mut qlines = Vec::new();
            while i < lines.len() {
                let qt = lines[i].trim();
                if let Some(rest) = qt.strip_prefix("> ").or_else(|| qt.strip_prefix('>')) {
                    qlines.push(rest);
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(Arc::new(RichBlock::Blockquote {
                text: qlines.join("\n"),
            }));
            continue;
        }
        if let Some((checked, text)) = parse_checklist_line(trimmed) {
            flush_para(&mut para_buf, blocks, starts, i);
            blocks.push(Arc::new(RichBlock::ChecklistItem {
                checked,
                text: text.to_owned(),
            }));
            i += 1;
            continue;
        }
        let spaces = line.bytes().take_while(|&b| b == b' ').count();
        let indent = ((spaces / 2).min(6)) as u8;
        let after_indent = &line[spaces..];
        if let Some(rest) = after_indent
            .strip_prefix("- ")
            .or_else(|| after_indent.strip_prefix("* "))
            .or_else(|| after_indent.strip_prefix("+ "))
        {
            flush_para(&mut para_buf, blocks, starts, i);
            blocks.push(Arc::new(RichBlock::BulletItem {
                runs: parse_inline_md(rest),
                indent,
            }));
            i += 1;
            continue;
        }
        if let Some((idx, rest)) = parse_ordered_line(after_indent) {
            flush_para(&mut para_buf, blocks, starts, i);
            blocks.push(Arc::new(RichBlock::OrderedItem {
                index: idx,
                runs: parse_inline_md(rest),
                indent,
            }));
            i += 1;
            continue;
        }
        para_buf.push(line);
        i += 1;
    }
    starts.resize(blocks.len(), line_start);
    flush_para(&mut para_buf, blocks, starts, i);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_lines_match_every_block_kind() {
        let md = "p1\np1b\n# h\n\n- a\npara\n```\ncode\n\n```\n> q1\n> q2\n| a | b |\n|---|---|\n| 1 | 2 |\n\n---\ntail";
        let mut parsed = ParsedMarkdown::default();
        let doc = parsed.update(md);
        assert_eq!(parsed.block_lines(), [0, 2, 4, 5, 6, 10, 12, 16, 17]);
        assert_eq!(doc.blocks.len(), parsed.block_lines().len());
    }

    /// Applies random line-level and character-level edits and checks each against a full parse.
    #[test]
    fn incremental_update_equals_full_parse_for_random_edits() {
        const PIECES: [&str; 22] = [
            "", "para 文本", "a | b", "|---|---|", "| 1 | 2 |", "```", "````rs", "~~~", "> quote",
            ">", "- item", "  * nested", "1. one", "7. seven", "- [ ] todo", "- [x] done", "---",
            "# head", "- x | y", "> q | r", "tail 🚀\r\nnext", "   ",
        ];
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        let mut rnd = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        for _ in 0..60 {
            let mut lines: Vec<String> =
                (0..rnd(30)).map(|_| PIECES[rnd(PIECES.len())].to_owned()).collect();
            let mut parsed = ParsedMarkdown::default();
            parsed.update(&lines.join("\n"));
            for _ in 0..60 {
                let at = rnd(lines.len() + 1);
                match rnd(4) {
                    0 => lines.insert(at, PIECES[rnd(PIECES.len())].to_owned()),
                    1 if at < lines.len() => {
                        lines.remove(at);
                    }
                    2 if at < lines.len() => lines[at] = PIECES[rnd(PIECES.len())].to_owned(),
                    _ if at < lines.len() => {
                        if lines[at].pop().is_none() {
                            lines[at].push('`');
                        }
                    }
                    _ => lines.push("|---|---|".to_owned()),
                }
                let md = lines.join("\n");
                let doc = parsed.update(&md);
                let mut fresh = ParsedMarkdown::default();
                assert_eq!(doc, fresh.update(&md), "{md:?}");
                assert_eq!(parsed.block_lines(), fresh.block_lines(), "{md:?}");
            }
        }
    }

    #[test]
    fn incremental_update_keeps_untouched_blocks_shared() {
        let mut parsed = ParsedMarkdown::default();
        let md: String = (0..200).map(|i| format!("para {i}\n\n")).collect();
        let before = parsed.update(&md);
        let after = parsed.update(&md.replace("para 100\n", "para 100 edited\n"));
        let shared = before.blocks.iter().zip(&after.blocks).filter(|(a, b)| Arc::ptr_eq(a, b)).count();
        assert!(shared >= 198, "{shared}");
    }

    #[test]
    fn markdown_round_trip_covers_all_blocks_inline_cjk_and_images() {
        let md = "\
# 标题一

###### Title 6

普通段落 **粗体** *斜体* ~~删除线~~ `行内代码` 与 [群晖链接](https://synology.com)

- 列表项一
  - 缩进子项
1. 第一步
2. 第二步
- [x] 已完成任务
- [ ] 待办任务

> 引用第一行
> 引用第二行

```rust
fn main() {
    println!(\"你好\");
}
```

| 名称 | 状态 |
| --- | --- |
| 模块 A | 完成 |

---

![架构图](notestation-img://img_001)";

        let doc = markdown_to_rich_doc(md);
        assert!(matches!(doc.blocks[0].as_ref(), RichBlock::Heading { level: 1, .. }));
        assert!(matches!(doc.blocks[1].as_ref(), RichBlock::Heading { level: 6, .. }));
        let p_runs = doc.blocks[2].runs().unwrap();
        assert!(p_runs.iter().any(|r| r.text == "粗体" && r.style.bold));
        assert!(p_runs.iter().any(|r| r.text == "斜体" && r.style.italic));
        assert!(p_runs.iter().any(|r| r.text == "删除线" && r.style.strikethrough));
        assert!(p_runs.iter().any(|r| r.text == "行内代码" && r.style.code));
        assert!(p_runs.iter().any(|r| r.text == "群晖链接" && r.style.link.as_deref() == Some("https://synology.com")));

        assert!(matches!(doc.blocks[4].as_ref(), RichBlock::BulletItem { indent: 1, .. }));
        assert!(matches!(doc.blocks[5].as_ref(), RichBlock::OrderedItem { index: 1, .. }));
        assert!(matches!(doc.blocks[7].as_ref(), RichBlock::ChecklistItem { checked: true, .. }));
        assert!(matches!(doc.blocks[8].as_ref(), RichBlock::ChecklistItem { checked: false, .. }));
        assert!(matches!(doc.blocks[9].as_ref(), RichBlock::Blockquote { text } if text.contains("引用第一行\n引用第二行")));
        assert!(matches!(doc.blocks[10].as_ref(), RichBlock::CodeBlock { language, .. } if language == "rust"));
        assert!(matches!(doc.blocks[11].as_ref(), RichBlock::Table { rows, .. } if rows.len() == 2 && rows[1][0] == "模块 A"));
        assert!(matches!(doc.blocks[12].as_ref(), RichBlock::HorizontalRule));
        assert!(matches!(doc.blocks[13].as_ref(), RichBlock::InlineImage { ref_id, alt, .. } if ref_id == "img_001" && alt == "架构图"));

        let round_trip = rich_doc_to_markdown(&doc);
        let reparsed = markdown_to_rich_doc(&round_trip);
        assert_eq!(doc.blocks, reparsed.blocks);
    }

    #[test]
    fn empty_markdown_produces_single_empty_paragraph() {
        let doc = markdown_to_rich_doc("   \n\n  ");
        assert_eq!(doc.blocks.len(), 1);
        assert_eq!(doc.blocks[0].plain_text(), "");
    }

    #[test]
    fn gfm_extended_inline_and_identifier_underscore_guard() {
        let md = "Text __bold2__ _ital2_ ***both*** ==mark== foo_bar_baz";
        let doc = markdown_to_rich_doc(md);
        let runs = doc.blocks[0].runs().unwrap();
        assert!(runs.iter().any(|r| r.text == "bold2" && r.style.bold));
        assert!(runs.iter().any(|r| r.text == "ital2" && r.style.italic));
        assert!(runs.iter().any(|r| r.text == "both" && r.style.bold && r.style.italic));
        assert!(runs.iter().any(|r| r.text == "mark" && r.style.bg_color.as_deref() == Some("#FEF08A")));
        assert!(runs.iter().any(|r| r.text.contains("foo_bar_baz") && !r.style.italic));

        let serialized = rich_doc_to_markdown(&doc);
        assert!(serialized.contains("==mark=="));
        let reparsed = markdown_to_rich_doc(&serialized);
        assert_eq!(doc.blocks, reparsed.blocks);
    }

    #[test]
    fn allows_safe_markdown_link_schemes() {
        let md = "[web](https://example.com) [mail](mailto:a@b.c) [note](notestation://local/self/n1)";
        let doc = markdown_to_rich_doc(md);
        let runs = doc.blocks[0].runs().unwrap();
        assert!(runs.iter().any(|r| r.text == "web" && r.style.link.as_deref() == Some("https://example.com")));
        assert!(runs.iter().any(|r| r.text == "mail" && r.style.link.as_deref() == Some("mailto:a@b.c")));
        assert!(runs.iter().any(|r| r.text == "note" && r.style.link.as_deref() == Some("notestation://local/self/n1")));
    }

    #[test]
    fn code_block_with_nested_backtick_fences_round_trips() {
        let mut doc = RichDocument::default();
        doc.push_block(RichBlock::CodeBlock {
            language: "markdown".to_owned(),
            code: "```rust\nlet x = 1;\n```\n````\n# not a heading".to_owned(),
        });
        let md = rich_doc_to_markdown(&doc);
        let reparsed = markdown_to_rich_doc(&md);
        assert_eq!(reparsed.blocks.len(), 1);
        assert_eq!(reparsed.blocks[0], doc.blocks[0]);
    }

    #[test]
    fn rejects_unsafe_markdown_link_schemes() {
        let md = "[f](file:///etc/passwd) [j](javascript:alert(1)) [u](\\\\evil\\share\\x.exe) [m](ms-msdt:/id)";
        let doc = markdown_to_rich_doc(md);
        let runs = doc.blocks[0].runs().unwrap();
        assert!(runs.iter().all(|r| r.style.link.is_none()), "unsafe link leaked: {runs:?}");
    }

    #[test]
    fn table_alignments_multiline_and_escaped_pipes_round_trip() {
        let md = "| Item | Count | Share |\n| :--- | :---: | ---: |\n| A\\|B | line1<br>line2 | 98% |";
        let doc = markdown_to_rich_doc(md);
        let RichBlock::Table { rows, alignments } = doc.blocks[0].as_ref() else {
            panic!("expected table");
        };
        assert_eq!(alignments, &[BlockAlign::Left, BlockAlign::Center, BlockAlign::Right]);
        assert_eq!(rows[1], vec!["A|B", "line1\nline2", "98%"]);
        let out = rich_doc_to_markdown(&doc);
        assert!(out.contains("| --- | :---: | ---: |"));
        assert!(out.contains("A\\|B"));
        assert!(out.contains("line1<br>line2"));
        assert_eq!(markdown_to_rich_doc(&out).blocks, doc.blocks);
    }

    #[test]
    fn inline_pdf_markdown_round_trip() {
        let md = "# Spec\n\n![设计文档.pdf](notestation-pdf://pdf_ref_42)";
        let doc = markdown_to_rich_doc(md);
        assert_eq!(doc.blocks.len(), 2);
        assert!(matches!(
            doc.blocks[1].as_ref(),
            RichBlock::InlinePdf { pdf_ref, filename }
                if pdf_ref == "pdf_ref_42" && filename == "设计文档.pdf"
        ));
        let serialized = rich_doc_to_markdown(&doc);
        assert!(serialized.contains("![设计文档.pdf](notestation-pdf://pdf_ref_42)"));
        assert_eq!(markdown_to_rich_doc(&serialized).blocks, doc.blocks);

        // Filename with `](` and CR/LF round-trips cleanly using rfind and newline stripping.
        let mut tricky = crate::rich_model::RichDocument::default();
        tricky.push_block(RichBlock::InlinePdf {
            pdf_ref: "pdf_ok".to_owned(),
            filename: "a](b\r\nc.pdf".to_owned(),
        });
        let tricky_md = rich_doc_to_markdown(&tricky);
        assert!(!tricky_md.contains('\r') && !tricky_md.contains('\n'));
        let reparsed = markdown_to_rich_doc(&tricky_md);
        assert!(matches!(
            reparsed.blocks.as_slice(),
            [b] if matches!(
                b.as_ref(),
                RichBlock::InlinePdf { pdf_ref, filename }
                    if pdf_ref == "pdf_ok" && filename == "a](b  c.pdf"
            )
        ));

        // Reject trailing `)`, whitespace, and control chars inside pdf_ref.
        assert!(crate::rich_markdown_parse::parse_notestation_pdf(
            "![f.pdf](notestation-pdf://abc)def)"
        )
        .is_none());
        assert!(crate::rich_markdown_parse::parse_notestation_pdf(
            "![f.pdf](notestation-pdf://abc def)"
        )
        .is_none());
        assert!(crate::rich_markdown_parse::parse_notestation_pdf(
            "![f.pdf](notestation-pdf://abc\x07def)"
        )
        .is_none());
        assert!(crate::rich_markdown_parse::parse_notestation_pdf(
            "![f.pdf](notestation-pdf://   )"
        )
        .is_none());
    }
}
