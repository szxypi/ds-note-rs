//! Pure Markdown editing engine: smart Enter, indent, auto-pair, formatting, history, outline, and stats.

use crate::rich_markdown_parse::{
    is_fence_close, parse_checklist_line, parse_fence_open, parse_heading_line, parse_inline_md,
    parse_ordered_line, parse_table_alignments, split_table_row,
};
use crate::rich_markdown::common_affixes;
use crate::rich_model::BlockAlign;
use crate::rich_table::{MAX_TABLE_COLS, MAX_TABLE_ROWS};
use crate::views::editor_toolbar::EditorToolbarAction;
use std::collections::VecDeque;
use std::ops::Range;

const HISTORY_CAP: usize = 200;

fn clamp_char(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) { i -= 1; }
    i
}

fn clamp_sel(s: &str, sel: Range<usize>) -> (usize, usize) {
    let a = clamp_char(s, sel.start);
    (a, clamp_char(s, sel.end).max(a))
}

fn line_bounds(text: &str, pos: usize) -> (usize, usize) {
    let p = clamp_char(text, pos);
    (text[..p].rfind('\n').map_or(0, |i| i + 1), text[p..].find('\n').map_or(text.len(), |i| p + i))
}

fn selected_line_range(text: &str, sel: &Range<usize>) -> (usize, usize) {
    let probe = if sel.end > sel.start && text.as_bytes().get(sel.end - 1) == Some(&b'\n') { sel.end - 1 } else { sel.end };
    (line_bounds(text, sel.start).0, line_bounds(text, probe).1)
}

fn replace_range(text: &str, s: usize, e: usize, repl: &str) -> String {
    let mut out = String::with_capacity(text.len() - (e - s) + repl.len());
    out.push_str(&text[..s]);
    out.push_str(repl);
    out.push_str(&text[e..]);
    out
}

fn in_fenced_code_block(text: &str, pos: usize) -> bool {
    let mut fence = None;
    for line in text[..line_bounds(text, pos).0].split('\n') {
        let t = line.trim();
        if let Some((ch, len)) = fence { if is_fence_close(t, ch, len) { fence = None; } }
        else if let Some((ch, len, _)) = parse_fence_open(t) { fence = Some((ch, len)); }
    }
    fence.is_some()
}

fn map_selected_lines(text: &str, sel: Range<usize>, mut f: impl FnMut(usize, usize, &str) -> String) -> (String, Range<usize>) {
    let (s, e) = clamp_sel(text, sel);
    let (blk_s, blk_e) = selected_line_range(text, &(s..e));
    let lines: Vec<&str> = text[blk_s..blk_e].split('\n').collect();
    let (count, mut orig_off, mut new_s, mut new_e) = (lines.len(), blk_s, s, e);
    let mut rep = String::with_capacity(blk_e - blk_s + count * 4);
    for (idx, line) in lines.into_iter().enumerate() {
        if idx > 0 { rep.push('\n'); }
        let updated = f(idx, count, line);
        let delta = updated.len() as isize - line.len() as isize;
        if delta > 0 {
            if s >= orig_off { new_s += delta as usize; }
            if e >= orig_off { new_e += delta as usize; }
        } else if delta < 0 {
            let k = (-delta) as usize;
            if s > orig_off { new_s -= k.min(s - orig_off); }
            if e > orig_off { new_e -= k.min(e - orig_off); }
        }
        rep.push_str(&updated);
        orig_off += line.len() + 1;
    }
    (replace_range(text, blk_s, blk_e, &rep), new_s..new_e)
}

fn char_display_width(c: char) -> usize {
    if is_cjk(c) || matches!(c as u32, 0x3000..=0x303F | 0xFF00..=0xFFEF) {
        2
    } else {
        1
    }
}

fn str_display_width(s: &str) -> usize {
    s.chars().map(char_display_width).sum()
}

fn line_spans(text: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start = 0usize;
    for pos in memchr::memchr_iter(b'\n', text.as_bytes()) {
        spans.push((start, pos));
        start = pos + 1;
    }
    spans.push((start, text.len()));
    spans
}

fn count_pipes_before(line: &str, byte_rel: usize) -> usize {
    let prefix = &line[..byte_rel.min(line.len())];
    let mut pipes = 0usize;
    let mut escaped = false;
    for ch in prefix.chars() {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '|' {
            pipes += 1;
        }
    }
    pipes
}

struct ParsedMdTable {
    block_start: usize,
    block_end: usize,
    rel_line: usize,
    cur_col: usize,
    rows: Vec<Vec<String>>,
    alignments: Vec<BlockAlign>,
}

fn parse_md_table_at_cursor(text: &str, cursor: usize) -> Option<ParsedMdTable> {
    if in_fenced_code_block(text, cursor) {
        return None;
    }
    let spans = line_spans(text);
    let c = clamp_char(text, cursor);
    let cur_idx = spans.iter().position(|&(s, e)| c >= s && c <= e)?;
    let is_tbl_line = |idx: usize| {
        let l = &text[spans[idx].0..spans[idx].1];
        !l.trim().is_empty() && l.contains('|') && !in_fenced_code_block(text, spans[idx].0)
    };
    if !is_tbl_line(cur_idx) {
        return None;
    }
    let mut top = cur_idx;
    while top > 0 && is_tbl_line(top - 1) {
        top -= 1;
    }
    let mut bottom = cur_idx;
    while bottom + 1 < spans.len() && is_tbl_line(bottom + 1) {
        bottom += 1;
    }
    if bottom <= top {
        return None;
    }
    let alignments = parse_table_alignments(&text[spans[top + 1].0..spans[top + 1].1])?;
    let mut rows = Vec::with_capacity(bottom - top);
    rows.push(split_table_row(&text[spans[top].0..spans[top].1]));
    for span in &spans[top + 2..=bottom] {
        rows.push(split_table_row(&text[span.0..span.1]));
    }
    let cols = rows.iter().map(Vec::len).max().unwrap_or(1).max(alignments.len()).max(1);
    for row in &mut rows {
        row.resize_with(cols, String::new);
    }
    let cur_line = &text[spans[cur_idx].0..spans[cur_idx].1];
    let rel_byte = c.saturating_sub(spans[cur_idx].0);
    let has_leading_pipe = cur_line.trim_start().starts_with('|');
    let pipe_cnt = count_pipes_before(cur_line, rel_byte);
    let col_idx = if has_leading_pipe {
        pipe_cnt.saturating_sub(1)
    } else {
        pipe_cnt
    }
    .min(cols - 1);
    let rel_line = cur_idx - top;
    Some(ParsedMdTable {
        block_start: spans[top].0,
        block_end: spans[bottom].1,
        rel_line,
        cur_col: col_idx,
        rows,
        alignments,
    })
}

fn format_aligned_md_table(
    rows: &[Vec<String>],
    alignments: &[BlockAlign],
    base_offset: usize,
) -> (String, Vec<Vec<Range<usize>>>) {
    let cols = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
    let mut widths = vec![3usize; cols];
    for row in rows {
        for (c, cell) in row.iter().enumerate() {
            let escaped = cell.replace('|', "\\|");
            widths[c] = widths[c].max(str_display_width(&escaped));
        }
    }
    let mut out = String::new();
    let mut cell_ranges: Vec<Vec<Range<usize>>> = Vec::with_capacity(rows.len());

    let push_row = |row: &[String], out: &mut String, ranges: &mut Vec<Range<usize>>| {
        out.push('|');
        for (c, w) in widths.iter().enumerate() {
            out.push(' ');
            let val = row.get(c).map_or(String::new(), |s| s.replace('|', "\\|"));
            let cell_start = base_offset + out.len();
            out.push_str(&val);
            let cell_end = base_offset + out.len();
            ranges.push(cell_start..cell_end);
            let pad = w.saturating_sub(str_display_width(&val));
            for _ in 0..pad {
                out.push(' ');
            }
            out.push_str(" |");
        }
    };

    if let Some(hdr) = rows.first() {
        let mut r = Vec::with_capacity(cols);
        push_row(hdr, &mut out, &mut r);
        cell_ranges.push(r);
    }
    out.push('\n');
    out.push('|');
    for (c, w) in widths.iter().enumerate() {
        out.push(' ');
        match alignments.get(c).copied().unwrap_or(BlockAlign::Left) {
            BlockAlign::Left => {
                for _ in 0..*w {
                    out.push('-');
                }
            }
            BlockAlign::Center => {
                out.push(':');
                for _ in 0..w.saturating_sub(2).max(1) {
                    out.push('-');
                }
                out.push(':');
            }
            BlockAlign::Right => {
                for _ in 0..w.saturating_sub(1).max(2) {
                    out.push('-');
                }
                out.push(':');
            }
        }
        out.push_str(" |");
    }
    for row in rows.iter().skip(1) {
        out.push('\n');
        let mut r = Vec::with_capacity(cols);
        push_row(row, &mut out, &mut r);
        cell_ranges.push(r);
    }
    (out, cell_ranges)
}

/// Inserts a blank Markdown table of `rows` × `cols` and returns `(inserted_md, cursor_range)`.
#[must_use]
pub fn format_markdown_table_insert(rows: usize, cols: usize, leading_nl: &str) -> (String, Range<usize>) {
    let rc = rows.clamp(1, MAX_TABLE_ROWS);
    let cc = cols.clamp(1, MAX_TABLE_COLS);
    let mut out = String::with_capacity(leading_nl.len() + rc * cc * 8);
    out.push_str(leading_nl);
    let first_cell_offset = out.len() + 2;
    let push_blank = |s: &mut String| {
        s.push('|');
        for _ in 0..cc {
            s.push_str("  |");
        }
    };
    push_blank(&mut out);
    out.push_str("\n|");
    for _ in 0..cc {
        out.push_str(" --- |");
    }
    for _ in 1..rc {
        out.push('\n');
        push_blank(&mut out);
    }
    out.push('\n');
    (out, first_cell_offset..first_cell_offset)
}

/// Auto-aligns the Markdown table around `sel` and steps to the next (`backward == false`)
/// or previous (`backward == true`) cell, appending a new empty row when advancing past the last cell.
#[must_use]
pub fn smart_markdown_table_tab(
    text: &str,
    sel: Range<usize>,
    backward: bool,
) -> Option<(String, Range<usize>)> {
    let (s, _) = clamp_sel(text, sel);
    let mut tbl = parse_md_table_at_cursor(text, s)?;
    let cols = tbl.rows[0].len();
    let cur_row = if tbl.rel_line == 0 {
        0
    } else if tbl.rel_line == 1 {
        if backward { 0 } else { 1.min(tbl.rows.len().saturating_sub(1)) }
    } else {
        (tbl.rel_line - 1).min(tbl.rows.len().saturating_sub(1))
    };
    let cur_col = tbl.cur_col.min(cols - 1);

    let target = if tbl.rel_line == 1 {
        Some((cur_row, 0))
    } else if backward {
        if cur_col > 0 {
            Some((cur_row, cur_col - 1))
        } else if cur_row > 0 {
            Some((cur_row - 1, cols - 1))
        } else {
            None
        }
    } else if cur_col + 1 < cols {
        Some((cur_row, cur_col + 1))
    } else if cur_row + 1 < tbl.rows.len() {
        Some((cur_row + 1, 0))
    } else {
        tbl.rows.push(vec![String::new(); cols]);
        Some((tbl.rows.len() - 1, 0))
    };
    let (tr, tc) = target.unwrap_or((0, 0));
    let (formatted, ranges) = format_aligned_md_table(&tbl.rows, &tbl.alignments, tbl.block_start);
    let next_text = replace_range(text, tbl.block_start, tbl.block_end, &formatted);
    let next_sel = ranges
        .get(tr)
        .and_then(|r| r.get(tc))
        .cloned()
        .unwrap_or(tbl.block_start..tbl.block_start);
    Some((next_text, next_sel))
}

/// Inserts a newline while continuing or exiting Markdown lists, checklists, blockquotes, tables, or code fences.
#[must_use]
pub fn smart_markdown_enter(text: &str, sel: Range<usize>) -> (String, usize) {
    let (s, e) = clamp_sel(text, sel);
    if s == e
        && let Some(mut tbl) = parse_md_table_at_cursor(text, s)
        && !tbl.rows.is_empty()
    {
        let cols = tbl.rows[0].len();
        if tbl.rel_line == 0 || tbl.rel_line == 1 {
            if tbl.rows.len() == 1 {
                tbl.rows.push(vec![String::new(); cols]);
            }
            let (formatted, ranges) =
                format_aligned_md_table(&tbl.rows, &tbl.alignments, tbl.block_start);
            let next_text = replace_range(text, tbl.block_start, tbl.block_end, &formatted);
            let cur = ranges.get(1).and_then(|r| r.first()).map_or(s, |r| r.start);
            return (next_text, cur);
        }
        let body_idx = (tbl.rel_line - 1).min(tbl.rows.len() - 1);
        if tbl.rows.len() > 2
            && body_idx + 1 == tbl.rows.len()
            && tbl.rows[body_idx].iter().all(|c| c.trim().is_empty())
        {
            tbl.rows.remove(body_idx);
            let (formatted, _) =
                format_aligned_md_table(&tbl.rows, &tbl.alignments, tbl.block_start);
            let mut replacement = formatted;
            replacement.push('\n');
            let exit_cur = tbl.block_start + replacement.len();
            let next_text = replace_range(text, tbl.block_start, tbl.block_end, &replacement);
            return (next_text, exit_cur);
        }
        let insert_at = body_idx + 1;
        tbl.rows.insert(insert_at, vec![String::new(); cols]);
        let (formatted, ranges) =
            format_aligned_md_table(&tbl.rows, &tbl.alignments, tbl.block_start);
        let next_text = replace_range(text, tbl.block_start, tbl.block_end, &formatted);
        let cur = ranges
            .get(insert_at)
            .and_then(|r| r.first())
            .map_or(s, |r| r.start);
        return (next_text, cur);
    }

    let (ls, le) = line_bounds(text, s);
    let line = &text[ls..le];
    let ilen = line.bytes().take_while(|&b| b == b' ' || b == b'\t').count();
    let indent = &line[..ilen];
    if in_fenced_code_block(text, s) {
        let ins = format!("\n{}", &text[ls..(ls + ilen).min(s)]);
        return (replace_range(text, s, e, &ins), s + ins.len());
    }
    let rest = &line[ilen..];
    let parsed = if parse_checklist_line(rest).is_some() {
        Some((6, format!("{indent}{} [ ] ", &rest[..1])))
    } else if rest.starts_with("- ") || rest.starts_with("* ") || rest.starts_with("+ ") {
        Some((2, format!("{indent}{} ", &rest[..1])))
    } else if let Some((num, after)) = parse_ordered_line(rest) {
        Some((rest.len() - after.len(), format!("{indent}{}. ", num + 1)))
    } else if rest.starts_with("> ") || rest == ">" {
        Some((if rest.len() > 1 { 2 } else { 1 }, format!("{indent}> ")))
    } else {
        None
    };
    if let Some((plen, next_pfx)) = parsed {
        if s == e && line[ilen + plen..].trim().is_empty() && s >= ls + ilen {
            return (replace_range(text, ls, le, ""), ls);
        }
        if s >= ls + ilen + plen {
            let ins = format!("\n{next_pfx}");
            return (replace_range(text, s, e, &ins), s + ins.len());
        }
    }
    (replace_range(text, s, e, "\n"), s + 1)
}

/// Indents by 2 spaces or outdents up to 2 spaces / 1 tab across selected Markdown lines.
#[must_use]
pub fn indent_markdown_lines(text: &str, sel: Range<usize>, outdent: bool) -> (String, Range<usize>) {
    map_selected_lines(text, sel, |_, count, line| {
        if outdent {
            line.strip_prefix('\t')
                .unwrap_or_else(|| &line[line.bytes().take(2).take_while(|&b| b == b' ').count()..])
                .to_owned()
        } else if count == 1 || !line.is_empty() { format!("  {line}") } else { String::new() }
    })
}

/// Auto-pairs or wraps Markdown delimiters (`*`, `_`, `` ` ``, `~`, `[`, `(`, `{`, `"`, `'`).
#[must_use]
pub fn try_markdown_auto_pair(text: &str, sel: Range<usize>, ch: char) -> Option<(String, Range<usize>)> {
    let (s, e) = clamp_sel(text, sel);
    let close = match ch {
        '*' | '_' | '`' | '~' | '"' | '\'' => ch,
        '[' => ']', '(' => ')', '{' => '}',
        ')' | ']' | '}' if s == e && text[s..].starts_with(ch) => {
            let n = s + ch.len_utf8();
            return Some((text.to_owned(), n..n));
        }
        _ => return None,
    };
    if s < e {
        let n = ch.len_utf8();
        return Some((replace_range(text, s, e, &format!("{ch}{}{close}", &text[s..e])), (s + n)..(e + n)));
    }
    if matches!(ch, '"' | '\'' | '`') && text[s..].starts_with(ch) {
        let n = s + ch.len_utf8();
        return Some((text.to_owned(), n..n));
    }
    if !matches!(ch, '(' | '[' | '{' | '`' | '"')
        || text[s..].chars().next().is_some_and(char::is_alphanumeric)
        || (matches!(ch, '"' | '`') && text[..s].chars().next_back().is_some_and(char::is_alphanumeric))
    {
        return None;
    }
    let cur = s + ch.len_utf8();
    Some((replace_range(text, s, s, &format!("{ch}{close}")), cur..cur))
}

/// Deletes both halves of an empty adjacent delimiter pair when cursor sits between them.
#[must_use]
pub fn try_markdown_pair_backspace(text: &str, cursor: usize) -> Option<(String, usize)> {
    let c = clamp_char(text, cursor);
    for d in ["**", "~~", "__"] {
        if text[..c].ends_with(d) && text[c..].starts_with(d) {
            return Some((replace_range(text, c - 2, c + 2, ""), c - 2));
        }
    }
    let (prev, next) = (text[..c].chars().next_back()?, text[c..].chars().next()?);
    let ok = matches!((prev, next), ('(', ')') | ('[', ']') | ('{', '}') | ('"', '"') | ('\'', '\'') | ('`', '`') | ('*', '*') | ('~', '~') | ('_', '_'));
    ok.then(|| { let ps = c - prev.len_utf8(); (replace_range(text, ps, c + next.len_utf8(), ""), ps) })
}

/// Toggles an asymmetric HTML inline tag pair (`<u>`..`</u>`, `<sub>`..`</sub>`, `<sup>`..`</sup>`) around `sel`.
#[must_use]
fn toggle_tag_wrap(text: &str, sel: Range<usize>, open: &str, close: &str) -> (String, Range<usize>) {
    let (s, e) = clamp_sel(text, sel);
    let (olen, clen) = (open.len(), close.len());
    if s >= olen && text[..s].ends_with(open) && text[e..].starts_with(close) {
        return (format!("{}{}{}", &text[..s - olen], &text[s..e], &text[e + clen..]), (s - olen)..(e - olen));
    }
    if e - s >= olen + clen && text[s..e].starts_with(open) && text[s..e].ends_with(close) {
        return (replace_range(text, s, e, &text[s + olen..e - clen]), s..(e - olen - clen));
    }
    (replace_range(text, s, e, &format!("{open}{}{close}", &text[s..e])), (s + olen)..(e + olen))
}

fn strip_inline_format_markers(input: &str) -> String {
    let mut without_tags = String::with_capacity(input.len());
    let mut rest = input;
    while !rest.is_empty() {
        let matched = ["<u>", "</u>", "<sub>", "</sub>", "<sup>", "</sup>"]
            .into_iter()
            .find(|tag| rest.get(..tag.len()).is_some_and(|head| head.eq_ignore_ascii_case(tag)));
        if let Some(tag) = matched {
            rest = &rest[tag.len()..];
        } else if let Some(ch) = rest.chars().next() {
            without_tags.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    let runs = parse_inline_md(&without_tags);
    let mut plain = String::with_capacity(without_tags.len());
    for r in runs {
        plain.push_str(&r.text);
    }
    plain
}

/// Toggles an inline Markdown delimiter (`**`, `*`, `~~`, `` ` ``, `==`) around `sel`.
#[must_use]
pub fn toggle_inline_wrap(text: &str, sel: Range<usize>, delim: &str) -> (String, Range<usize>) {
    let (s, e) = clamp_sel(text, sel);
    let dlen = delim.len();
    if dlen == 0 { return (text.to_owned(), s..e); }
    if s >= dlen && text[..s].ends_with(delim) && text[e..].starts_with(delim) {
        return (format!("{}{}{}", &text[..s - dlen], &text[s..e], &text[e + dlen..]), (s - dlen)..(e - dlen));
    }
    if e - s >= dlen * 2 && text[s..e].starts_with(delim) && text[s..e].ends_with(delim) {
        return (replace_range(text, s, e, &text[s + dlen..e - dlen]), s..(e - dlen * 2));
    }
    (replace_range(text, s, e, &format!("{delim}{}{delim}", &text[s..e])), (s + dlen)..(e + dlen))
}

/// Toggles `> ` blockquote prefixes across all selected lines.
#[must_use]
pub fn toggle_blockquote_lines(text: &str, sel: Range<usize>) -> (String, Range<usize>) {
    let (s, e) = clamp_sel(text, sel);
    let (bs, be) = selected_line_range(text, &(s..e));
    let all_q = text[bs..be].split('\n').all(|l| l.starts_with("> ") || l == ">");
    map_selected_lines(text, s..e, |_, _, l| {
        if all_q { l.strip_prefix("> ").or_else(|| l.strip_prefix('>')).unwrap_or(l).to_owned() } else { format!("> {l}") }
    })
}

fn strip_list_prefix(line: &str) -> &str {
    if let Some((_, r)) = parse_checklist_line(line) { return r; }
    for p in ["- ", "* ", "+ "] { if let Some(r) = line.strip_prefix(p) { return r; } }
    parse_ordered_line(line).map_or(line, |(_, r)| r)
}

/// Applies an [`EditorToolbarAction`] to raw Markdown `text` and selection `sel`.
#[must_use]
pub fn apply_markdown_format_action(
    text: &str, sel: Range<usize>, action: &EditorToolbarAction, clipboard_url: Option<&str>,
) -> Option<(String, Range<usize>)> {
    let (s, e) = clamp_sel(text, sel);
    let nl = if s == 0 || text[..s].ends_with('\n') { "" } else { "\n" };
    match action {
        EditorToolbarAction::ToggleBold => Some(toggle_inline_wrap(text, s..e, "**")),
        EditorToolbarAction::ToggleItalic => Some(toggle_inline_wrap(text, s..e, "*")),
        EditorToolbarAction::ToggleUnderline => Some(toggle_tag_wrap(text, s..e, "<u>", "</u>")),
        EditorToolbarAction::ToggleStrike => Some(toggle_inline_wrap(text, s..e, "~~")),
        EditorToolbarAction::ToggleSub => Some(toggle_tag_wrap(text, s..e, "<sub>", "</sub>")),
        EditorToolbarAction::ToggleSup => Some(toggle_tag_wrap(text, s..e, "<sup>", "</sup>")),
        EditorToolbarAction::ClearFormat => {
            if s < e {
                let cleared = strip_inline_format_markers(&text[s..e]);
                let end = s + cleared.len();
                Some((replace_range(text, s, e, &cleared), s..end))
            } else {
                let (ls, le) = line_bounds(text, s);
                let cleared = strip_inline_format_markers(&text[ls..le]);
                let cur = ls + clamp_char(&cleared, (s - ls).min(cleared.len()));
                Some((replace_range(text, ls, le, &cleared), cur..cur))
            }
        }
        EditorToolbarAction::ChangeIndent(d) if *d != 0 => Some(indent_markdown_lines(text, s..e, *d < 0)),
        EditorToolbarAction::SetHeading(lvl) => Some(map_selected_lines(text, s..e, |_, _, line| {
            let (cur, rest) = parse_heading_line(line).unwrap_or((0, line));
            if *lvl == 0 || cur == *lvl { rest.to_owned() } else { format!("{} {rest}", "#".repeat((*lvl).clamp(1, 6) as usize)) }
        })),
        EditorToolbarAction::InsertBullet | EditorToolbarAction::InsertChecklist | EditorToolbarAction::InsertOrdered => {
            let (bs, be) = selected_line_range(text, &(s..e));
            let all_same = text[bs..be].split('\n').all(|l| match action {
                EditorToolbarAction::InsertBullet => l.starts_with("- ") && !l.starts_with("- ["),
                EditorToolbarAction::InsertChecklist => parse_checklist_line(l).is_some(),
                _ => parse_ordered_line(l).is_some(),
            });
            Some(map_selected_lines(text, s..e, |idx, _, line| {
                let body = strip_list_prefix(line);
                if all_same { body.to_owned() } else {
                    match action {
                        EditorToolbarAction::InsertBullet => format!("- {body}"),
                        EditorToolbarAction::InsertChecklist => format!("- [ ] {body}"),
                        _ => format!("{}. {body}", idx + 1),
                    }
                }
            }))
        }
        EditorToolbarAction::InsertLinkPrompt => {
            let label = if s == e { "link" } else { &text[s..e] };
            if let Some(url) = clipboard_url.map(str::trim).filter(|u| u.starts_with("http://") || u.starts_with("https://")) {
                let md = format!("[{label}]({url})");
                let r = if s == e { (s + 1)..(s + 5) } else { (s + md.len())..(s + md.len()) };
                Some((replace_range(text, s, e, &md), r))
            } else {
                let md = format!("[{label}](https://)");
                let us = s + 1 + label.len() + 2;
                Some((replace_range(text, s, e, &md), us..(us + 8)))
            }
        }
        EditorToolbarAction::InsertCodeBlock => {
            let inner = &text[s..e];
            let (md, is) = (format!("{nl}```\n{inner}\n```\n"), s + nl.len() + 4);
            Some((replace_range(text, s, e, &md), is..(is + inner.len())))
        }
        EditorToolbarAction::InsertTable => {
            let (md, cur_range) = format_markdown_table_insert(
                crate::rich_table::DEFAULT_TABLE_ROWS,
                crate::rich_table::DEFAULT_TABLE_COLS,
                nl,
            );
            Some((replace_range(text, s, e, &md), (s + cur_range.start)..(s + cur_range.end)))
        }
        EditorToolbarAction::InsertTableSized { rows, cols } => {
            let (md, cur_range) = format_markdown_table_insert(*rows, *cols, nl);
            Some((replace_range(text, s, e, &md), (s + cur_range.start)..(s + cur_range.end)))
        }
        EditorToolbarAction::InsertHr => {
            let md = format!("{nl}---\n");
            let end = s + md.len();
            Some((replace_range(text, s, e, &md), end..end))
        }
        _ => None,
    }
}

/// Bounded undo/redo snapshot history for raw Markdown editing (cap 200).
#[derive(Debug, Clone, Default)]
pub struct MarkdownHistory { undo_stack: SnapshotStack, redo_stack: SnapshotStack }

type Snapshot = (String, Range<usize>);

/// Bounded stack of text snapshots: the newest is stored whole, each older one as its difference
/// from the snapshot above it.
#[derive(Debug, Clone, Default)]
struct SnapshotStack { top: Option<Snapshot>, below: VecDeque<SnapshotDelta> }

/// Rebuilds a text from the one above it as `above[..prefix] + middle + above[len - suffix..]`.
#[derive(Debug, Clone)]
struct SnapshotDelta { prefix: usize, middle: String, suffix: usize, sel: Range<usize> }

impl SnapshotStack {
    fn push(&mut self, item: Snapshot) {
        if let Some((text, sel)) = self.top.take() {
            let (prefix, suffix) = common_affixes(text.as_bytes(), item.0.as_bytes());
            let prefix = clamp_char(&text, prefix);
            let mut end = text.len() - suffix;
            while !text.is_char_boundary(end) { end += 1; }
            let suffix = text.len() - end;
            self.below.push_back(SnapshotDelta { prefix, middle: text[prefix..end].to_owned(), suffix, sel });
            if self.below.len() >= HISTORY_CAP { self.below.pop_front(); }
        }
        self.top = Some(item);
    }

    fn pop(&mut self) -> Option<Snapshot> {
        let (text, sel) = self.top.take()?;
        self.top = self.below.pop_back().map(|d| {
            (replace_range(&text, d.prefix, text.len() - d.suffix, &d.middle), d.sel)
        });
        Some((text, sel))
    }
}

impl MarkdownHistory {
    #[must_use] pub fn new() -> Self { Self::default() }
    pub fn record(&mut self, prev_text: String, prev_sel: Range<usize>) { self.redo_stack = SnapshotStack::default(); self.undo_stack.push((prev_text, prev_sel)); }
    pub fn undo(&mut self, cur_text: &str, cur_sel: Range<usize>) -> Option<(String, Range<usize>)> {
        while let Some((prev_text, prev_sel)) = self.undo_stack.pop() {
            if prev_text == cur_text {
                continue;
            }
            self.redo_stack.push((cur_text.to_owned(), cur_sel));
            return Some((prev_text, prev_sel));
        }
        None
    }
    pub fn redo(&mut self, cur_text: &str, cur_sel: Range<usize>) -> Option<(String, Range<usize>)> {
        while let Some((next_text, next_sel)) = self.redo_stack.pop() {
            if next_text == cur_text {
                continue;
            }
            self.undo_stack.push((cur_text.to_owned(), cur_sel));
            return Some((next_text, next_sel));
        }
        None
    }
    #[must_use] pub fn can_undo(&self) -> bool { self.undo_stack.top.is_some() }
    #[must_use] pub fn can_redo(&self) -> bool { self.redo_stack.top.is_some() }
    pub fn clear(&mut self) { *self = Self::default(); }
}

/// Heading entry extracted for document outline navigation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineHeading { pub level: u8, pub title: String, pub line_idx: usize, pub byte_offset: usize }

/// Extracts ATX headings (`#`..`######`) while ignoring headings inside fenced code blocks.
#[must_use]
pub fn extract_markdown_outline(md: &str) -> Vec<OutlineHeading> {
    let (mut out, mut fence, mut offset) = (Vec::new(), None, 0usize);
    for (line_idx, raw) in md.split('\n').enumerate() {
        let t = raw.strip_suffix('\r').unwrap_or(raw).trim();
        if let Some((ch, len)) = fence { if is_fence_close(t, ch, len) { fence = None; } }
        else if let Some((ch, len, _)) = parse_fence_open(t) { fence = Some((ch, len)); }
        else if let Some((level, title)) = parse_heading_line(t) {
            out.push(OutlineHeading { level, title: title.trim().to_owned(), line_idx, byte_offset: offset });
        }
        offset += raw.len() + 1;
    }
    out
}

/// Document-level Markdown statistics independent of cursor position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MarkdownDocStats {
    pub words: usize,
    pub chars: usize,
    pub lines: usize,
    pub reading_mins: usize,
}

/// Document and cursor statistics for the Markdown status bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MarkdownStats { pub words: usize, pub chars: usize, pub lines: usize, pub reading_mins: usize, pub cursor_line: usize, pub cursor_col: usize }

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0x20000..=0x2A6DF)
}

/// Computes CJK-aware word count, char/line totals, and reading minutes without scanning cursor position.
#[must_use]
pub fn compute_markdown_doc_stats(md: &str) -> MarkdownDocStats {
    let bytes = md.as_bytes();
    let lines = memchr::memchr_iter(b'\n', bytes).count() + 1;
    let (words, chars) = if md.is_ascii() {
        let (mut w, mut in_word) = (0usize, false);
        for &b in bytes {
            if matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C) {
                if in_word {
                    w += 1;
                    in_word = false;
                }
            } else {
                in_word = true;
            }
        }
        if in_word {
            w += 1;
        }
        (w, bytes.len())
    } else {
        let (mut w, mut c, mut in_word) = (0usize, 0usize, false);
        for ch in md.chars() {
            c += 1;
            if is_cjk(ch) {
                if in_word {
                    w += 1;
                    in_word = false;
                }
                w += 1;
            } else if ch.is_whitespace() {
                if in_word {
                    w += 1;
                    in_word = false;
                }
            } else {
                in_word = true;
            }
        }
        if in_word {
            w += 1;
        }
        (w, c)
    };
    MarkdownDocStats {
        words,
        chars,
        lines,
        reading_mins: if words == 0 { 0 } else { words.div_ceil(200) },
    }
}

/// Computes 1-based `(cursor_line, cursor_col)` at `cursor_byte` using `memchr` newline scanning.
#[must_use]
pub fn compute_markdown_cursor_pos(md: &str, cursor_byte: usize) -> (usize, usize) {
    let prefix = &md[..clamp_char(md, cursor_byte)];
    let mut newline_count = 0usize;
    let mut last_nl_plus_one = 0usize;
    for pos in memchr::memchr_iter(b'\n', prefix.as_bytes()) {
        newline_count += 1;
        last_nl_plus_one = pos + 1;
    }
    let line_slice = &prefix[last_nl_plus_one..];
    let col = if line_slice.is_ascii() {
        line_slice.len() + 1
    } else {
        line_slice.chars().count() + 1
    };
    (newline_count + 1, col)
}

/// Computes CJK-aware word count, char/line totals, reading minutes, and 1-based cursor position.
#[must_use]
pub fn compute_markdown_stats(md: &str, cursor_byte: usize) -> MarkdownStats {
    let doc = compute_markdown_doc_stats(md);
    let (cursor_line, cursor_col) = compute_markdown_cursor_pos(md, cursor_byte);
    MarkdownStats {
        words: doc.words,
        chars: doc.chars,
        lines: doc.lines,
        reading_mins: doc.reading_mins,
        cursor_line,
        cursor_col,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smart_enter_continues_and_exits_lists_and_fences() {
        assert_eq!(smart_markdown_enter("  - item", 8..8), ("  - item\n  - ".into(), 13));
        assert_eq!(smart_markdown_enter("3. third", 8..8), ("3. third\n4. ".into(), 12));
        assert_eq!(smart_markdown_enter("- [x] done", 10..10), ("- [x] done\n- [ ] ".into(), 17));
        assert_eq!(smart_markdown_enter("  - ", 4..4), ("".into(), 0));
        assert_eq!(smart_markdown_enter("> ", 2..2), ("".into(), 0));
        assert_eq!(smart_markdown_enter("```rust\n    let x = 1;", 22..22), ("```rust\n    let x = 1;\n    ".into(), 27));
    }

    #[test]
    fn indent_auto_pair_and_backspace() {
        let (t, r) = indent_markdown_lines("aa\nbb", 0..5, false);
        assert_eq!((t.as_str(), r.clone()), ("  aa\n  bb", 2..9));
        assert_eq!(indent_markdown_lines(&t, r, true), ("aa\nbb".into(), 0..5));
        assert_eq!(try_markdown_auto_pair("中文", 0..6, '*'), Some(("*中文*".into(), 1..7)));
        assert_eq!(try_markdown_auto_pair("()", 1..1, ')'), Some(("()".into(), 2..2)));
        assert_eq!(try_markdown_auto_pair("hi ", 3..3, '"'), Some(("hi \"\"".into(), 4..4)));
        assert_eq!(try_markdown_auto_pair("hi", 2..2, '"'), None);
        assert_eq!(try_markdown_pair_backspace("****", 2), Some(("".into(), 0)));
        assert_eq!(try_markdown_pair_backspace("()", 1), Some(("".into(), 0)));
    }

    #[test]
    fn format_actions_outline_stats_and_history() {
        let (b, r) = apply_markdown_format_action("hi", 0..2, &EditorToolbarAction::ToggleBold, None).unwrap();
        assert_eq!(apply_markdown_format_action(&b, r, &EditorToolbarAction::ToggleBold, None), Some(("hi".into(), 0..2)));
        let (h, hr) = apply_markdown_format_action("Title", 0..5, &EditorToolbarAction::SetHeading(2), None).unwrap();
        assert_eq!(apply_markdown_format_action(&h, hr, &EditorToolbarAction::SetHeading(2), None), Some(("Title".into(), 0..5)));
        let (l, lr) = apply_markdown_format_action("docs", 0..4, &EditorToolbarAction::InsertLinkPrompt, None).unwrap();
        assert_eq!((l.as_str(), &l[lr]), ("[docs](https://)", "https://"));
        assert_eq!(apply_markdown_format_action("docs", 0..4, &EditorToolbarAction::InsertLinkPrompt, Some("https://x.io")).unwrap().0, "[docs](https://x.io)");
        let (q, qr) = toggle_blockquote_lines("a\nb", 0..3);
        assert_eq!(toggle_blockquote_lines(&q, qr), ("a\nb".into(), 0..3));
        let md = "# 标题\n```\n# skip\n```\n## Sub\nHello 世界";
        let outline = extract_markdown_outline(md);
        assert_eq!((outline.len(), outline[0].title.as_str()), (2, "标题"));
        let stats = compute_markdown_stats(md, md.len());
        assert_eq!((stats.words, stats.lines, stats.cursor_line), (12, 6, 6));
        let mut hist = MarkdownHistory::new();
        hist.record("a".into(), 1..1);
        assert_eq!(hist.undo("ab", 2..2), Some(("a".into(), 1..1)));
        assert_eq!(hist.redo("a", 1..1), Some(("ab".into(), 2..2)));
    }

    #[test]
    fn outline_ignores_inner_triple_backticks_inside_four_backtick_fence() {
        let md = "````markdown\n```\n# inside fence\n```\n````\n# real heading";
        let outline = extract_markdown_outline(md);
        assert_eq!(outline.len(), 1);
        assert_eq!(outline[0].title, "real heading");
    }

    #[test]
    fn format_actions_handle_underline_sub_sup_and_clear_format() {
        let (u, ur) = apply_markdown_format_action("hi", 0..2, &EditorToolbarAction::ToggleUnderline, None).unwrap();
        assert_eq!(u, "<u>hi</u>");
        assert_eq!(apply_markdown_format_action(&u, ur, &EditorToolbarAction::ToggleUnderline, None), Some(("hi".into(), 0..2)));

        let (sub_t, sub_r) = apply_markdown_format_action("2", 0..1, &EditorToolbarAction::ToggleSub, None).unwrap();
        assert_eq!(sub_t, "<sub>2</sub>");
        assert_eq!(apply_markdown_format_action(&sub_t, sub_r, &EditorToolbarAction::ToggleSub, None), Some(("2".into(), 0..1)));

        let (sup_t, sup_r) = apply_markdown_format_action("n", 0..1, &EditorToolbarAction::ToggleSup, None).unwrap();
        assert_eq!(sup_t, "<sup>n</sup>");
        assert_eq!(apply_markdown_format_action(&sup_t, sup_r, &EditorToolbarAction::ToggleSup, None), Some(("n".into(), 0..1)));

        let rich = "**粗体** *斜体* <u>下划线</u> ~~删除~~ ==高亮== `code` [链接](https://x.io) foo_bar";
        let (cleared, cr) = apply_markdown_format_action(rich, 0..rich.len(), &EditorToolbarAction::ClearFormat, None).unwrap();
        assert_eq!(cleared, "粗体 斜体 下划线 删除 高亮 code 链接 foo_bar");
        assert_eq!(cr, 0..cleared.len());

        let mb = "**中文表情😀测**";
        let cursor = mb.len() - 3;
        let (out, r) = apply_markdown_format_action(mb, cursor..cursor, &EditorToolbarAction::ClearFormat, None).unwrap();
        assert_eq!(out, "中文表情😀测");
        assert!(out.is_char_boundary(r.start));
    }

    #[test]
    fn history_rebuilds_every_snapshot_and_stays_bounded() {
        let mut hist = MarkdownHistory::new();
        let mut text = "开头 😀\n".repeat(200);
        let mut seen = Vec::new();
        for i in 0..HISTORY_CAP + 20 {
            seen.push(text.clone());
            hist.record(text.clone(), i..i);
            // Neighbouring characters share leading or trailing UTF-8 bytes.
            let at = clamp_char(&text, (i * 37) % text.len());
            if i % 7 == 0 { text.truncate(clamp_char(&text, text.len() - 9)); }
            else { text.insert_str(at, ["你", "佣", "😁", "a", "\n"][i % 5]); }
        }
        let retained: usize = hist.undo_stack.below.iter().map(|d| d.middle.len()).sum();
        assert!(retained < 16 * HISTORY_CAP, "{retained}");
        let last = text.clone();
        for want in seen.iter().rev().take(HISTORY_CAP) {
            text = hist.undo(&text, 0..0).unwrap().0;
            assert_eq!(&text, want);
        }
        assert_eq!(hist.undo(&text, 0..0), None);
        for _ in 0..HISTORY_CAP { text = hist.redo(&text, 0..0).unwrap().0; }
        assert_eq!(text, last);
    }

    #[test]
    fn history_skips_noop_entries_on_undo_and_redo() {
        let mut hist = MarkdownHistory::new();
        hist.record("hello".into(), 5..5);
        hist.record("hello world".into(), 11..11);
        hist.record("hello world".into(), 11..11);
        assert_eq!(hist.undo("hello world", 11..11), Some(("hello".into(), 5..5)));
        assert_eq!(hist.undo("hello", 5..5), None);
        assert_eq!(hist.redo("hello", 5..5), Some(("hello world".into(), 11..11)));
        assert_eq!(hist.redo("hello world", 11..11), None);
    }

    #[test]
    fn markdown_table_insert_tab_alignment_and_enter_work() {
        let (ins, range) = format_markdown_table_insert(3, 4, "");
        assert_eq!(range, 2..2);
        assert!(ins.contains("|  |  |  |  |"));
        assert!(ins.contains("| --- | --- | --- | --- |"));

        let raw = "| Name | 备注 |\n| :--- | ---: |\n| A | 10 |";
        let (aligned, r1) = smart_markdown_table_tab(raw, 3..3, false).unwrap();
        assert!(aligned.contains("| Name | 备注 |"));
        assert_eq!(&aligned[r1.clone()], "备注");

        let last_cell = aligned.rfind("10").unwrap();
        let (appended, r2) = smart_markdown_table_tab(&aligned, last_cell..last_cell, false).unwrap();
        assert_eq!(appended.lines().count(), 4);
        assert!(r2.is_empty());

        let (entered, _prev) = smart_markdown_table_tab(&appended, r2.clone(), true).unwrap();
        assert_eq!(entered, appended);

        let after_enter = smart_markdown_enter(&aligned, last_cell..last_cell);
        assert_eq!(after_enter.0.lines().count(), 4);
        let exited = smart_markdown_enter(&after_enter.0, after_enter.1..after_enter.1);
        assert!(!exited.0.ends_with('|'));
    }
}
