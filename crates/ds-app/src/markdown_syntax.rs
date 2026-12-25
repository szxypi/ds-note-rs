//! Live Markdown syntax highlighter with Focus Mode dimming and IME preedit overlay.

use crate::rich_markdown_parse::{
    is_fence_close, is_hr_line, parse_checklist_line, parse_fence_open, parse_ordered_line,
};
use crate::text_input_runs::{runs_for_space, sanitize_runs_for_line};
use crate::text_input_utf16::clamp_char_boundary;
use crate::theme::{DsTheme, mono_font, resolve_editor_font};
use gpui::{FontStyle, FontWeight, Hsla, StrikethroughStyle, TextRun, UnderlineStyle, hsla, px};
use std::ops::Range;

#[derive(Clone, Copy)]
struct SpanStyle<'a> {
    color: Hsla,
    weight: FontWeight,
    italic: bool,
    mono: bool,
    strike: bool,
    bg: Option<Hsla>,
    ul: Option<UnderlineStyle>,
    font_family: Option<&'a str>,
}

impl<'a> SpanStyle<'a> {
    fn base(color: Hsla, weight: FontWeight, font_family: Option<&'a str>) -> Self {
        Self { color, weight, italic: false, mono: false, strike: false, bg: None, ul: None, font_family }
    }
}

/// Expands from `cursor_line` to the enclosing non-blank paragraph line range `(start, end)`.
#[must_use]
pub fn active_paragraph_line_range(lines: &[&str], cursor_line: usize) -> (usize, usize) {
    if lines.is_empty() { return (0, 0); }
    let cur = cursor_line.min(lines.len() - 1);
    if lines[cur].trim().is_empty() { return (cur, cur); }
    let (mut start, mut end) = (cur, cur);
    while start > 0 && !lines[start - 1].trim().is_empty() { start -= 1; }
    while end + 1 < lines.len() && !lines[end + 1].trim().is_empty() { end += 1; }
    (start, end)
}

fn dim_toward(c: Hsla, target: Hsla, t: f32) -> Hsla {
    hsla(
        c.h + (target.h - c.h) * t,
        c.s + (target.s - c.s) * t,
        c.l + (target.l - c.l) * t,
        (c.a + (target.a - c.a) * t) * 0.65,
    )
}

fn push_run(out: &mut Vec<(Range<usize>, TextRun)>, range: Range<usize>, st: SpanStyle<'_>) {
    if range.end <= range.start { return; }
    let mut font = if st.mono { mono_font() } else { resolve_editor_font(st.font_family) };
    font.weight = st.weight;
    font.style = if st.italic { FontStyle::Italic } else { FontStyle::Normal };
    out.push((
        range.clone(),
        TextRun {
            len: range.end - range.start,
            font,
            color: st.color,
            background_color: st.bg,
            underline: st.ul,
            strikethrough: st.strike.then_some(StrikethroughStyle { thickness: px(1.0), color: Some(st.color) }),
        },
    ));
}

fn is_ident_ascii(c: char) -> bool { c.is_ascii_alphanumeric() || c == '_' }

fn find_close_underscore(s: &str) -> Option<usize> {
    s.char_indices().find_map(|(pos, ch)| {
        (ch == '_'
            && s[..pos].chars().next_back().is_some_and(|c| !c.is_whitespace())
            && s[pos + 1..].chars().next().is_none_or(|c| !is_ident_ascii(c)))
        .then_some(pos)
    })
}

fn push_inline_runs(line: &str, start: usize, end: usize, b: SpanStyle<'_>, theme: &DsTheme, out: &mut Vec<(Range<usize>, TextRun)>) {
    let (mut i, mut plain) = (start, start);
    let mut delim = SpanStyle { color: theme.muted_subtle, ..b };
    while i < end {
        let rest = &line[i..end];
        if rest.starts_with('\\') && rest.len() > 1 {
            push_run(out, plain..i, b);
            let n = rest[1..].chars().next().map_or(1, char::len_utf8);
            push_run(out, i..i + 1, delim);
            push_run(out, i + 1..i + 1 + n, b);
            i += 1 + n;
            plain = i;
            continue;
        }
        if rest.starts_with('`') && let Some(ce) = rest[1..].find('`') {
            push_run(out, plain..i, b);
            let bg = Some(theme.input_bg);
            push_run(out, i..i + 1, SpanStyle { mono: true, italic: false, bg, ..delim });
            push_run(out, i + 1..i + 1 + ce, SpanStyle { mono: true, italic: false, bg, ..b });
            push_run(out, i + 1 + ce..i + 2 + ce, SpanStyle { mono: true, italic: false, bg, ..delim });
            i += ce + 2;
            plain = i;
            continue;
        }
        if (rest.starts_with("![") || rest.starts_with('['))
            && let Some(mid) = rest[1..].find("](")
            && let Some(pe) = rest[1 + mid + 2..].find(')')
        {
            let pfx = if rest.starts_with("![") { 2 } else { 1 };
            if 1 + mid >= pfx {
                push_run(out, plain..i, b);
                let (ls, le, ue) = (i + pfx, i + 1 + mid, i + 1 + mid + 2 + pe + 1);
                let ul = Some(UnderlineStyle { thickness: px(1.0), color: Some(theme.primary), wavy: false });
                push_run(out, i..ls, delim);
                push_run(out, ls..le, SpanStyle { color: theme.primary, ul, ..b });
                push_run(out, le..ue, delim);
                i = ue;
                plain = i;
                continue;
            }
        }
        if let Some(d) = ["***", "**", "__", "~~", "==", "*"].into_iter().find(|d| rest.starts_with(d))
            && let Some(ce) = rest[d.len()..].find(d) && ce > 0
        {
            push_run(out, plain..i, b);
            let (is, ie) = (i + d.len(), i + d.len() + ce);
            delim.bg = (d == "==").then_some(theme.mark_bg());
            let w = if matches!(d, "***" | "**" | "__") { FontWeight::BOLD } else { b.weight };
            push_run(out, i..is, delim);
            push_run(out, is..ie, SpanStyle { weight: w, italic: b.italic || matches!(d, "***" | "*"), strike: b.strike || d == "~~", bg: delim.bg, ..b });
            push_run(out, ie..ie + d.len(), delim);
            delim.bg = None;
            i = ie + d.len();
            plain = i;
            continue;
        }
        if rest.starts_with('_') && !rest.starts_with("__")
            && line[..i].chars().next_back().is_none_or(|c| !is_ident_ascii(c))
            && rest[1..].chars().next().is_some_and(|c| !c.is_whitespace())
            && let Some(ce) = find_close_underscore(&rest[1..]) && ce > 0
        {
            push_run(out, plain..i, b);
            push_run(out, i..i + 1, delim);
            push_run(out, i + 1..i + 1 + ce, SpanStyle { italic: true, ..b });
            push_run(out, i + 1 + ce..i + 2 + ce, delim);
            i += 2 + ce;
            plain = i;
            continue;
        }
        i += rest.chars().next().map_or(1, char::len_utf8);
    }
    push_run(out, plain..end, b);
}

fn highlight_line(
    line: &str,
    default_color: Hsla,
    default_weight: FontWeight,
    font_family: Option<&str>,
    in_fence: &mut Option<(char, usize)>,
    theme: &DsTheme,
) -> Vec<(Range<usize>, TextRun)> {
    let mut out = Vec::new();
    let trimmed = line.trim();
    let base = SpanStyle::base(default_color, default_weight, font_family);
    if let Some((fch, flen)) = *in_fence {
        let color = if is_fence_close(trimmed, fch, flen) { *in_fence = None; theme.muted_subtle } else { default_color };
        push_run(&mut out, 0..line.len(), SpanStyle { color, mono: true, bg: Some(theme.input_bg), ..base });
        return out;
    }
    if let Some((fch, flen, _)) = parse_fence_open(trimmed) {
        *in_fence = Some((fch, flen));
        let me = line.bytes().position(|b| b == fch as u8).map_or(0, |p| p + line[p..].bytes().take_while(|&b| b == fch as u8).count());
        let bg = Some(theme.input_bg);
        push_run(&mut out, 0..me, SpanStyle { color: theme.muted_subtle, mono: true, bg, ..base });
        push_run(&mut out, me..line.len(), SpanStyle { color: theme.primary, mono: true, bg, ..base });
        return out;
    }
    let indent = line.bytes().take_while(|&b| b == b' ' || b == b'\t').count();
    let rest = &line[indent..];
    let hashes = rest.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) && rest.as_bytes().get(hashes) == Some(&b' ') {
        let pfx = indent + hashes + 1;
        push_run(&mut out, 0..pfx, SpanStyle { color: theme.muted_subtle, weight: FontWeight::BOLD, ..base });
        push_inline_runs(line, pfx, line.len(), SpanStyle { color: theme.primary, weight: FontWeight::BOLD, ..base }, theme, &mut out);
    } else if is_hr_line(trimmed) {
        push_run(&mut out, 0..line.len(), SpanStyle { color: theme.muted_subtle, ..base });
    } else if rest.starts_with('>') {
        let pfx = indent + if rest.starts_with("> ") { 2 } else { 1 };
        push_run(&mut out, 0..pfx, SpanStyle { color: theme.muted_subtle, ..base });
        push_inline_runs(line, pfx, line.len(), SpanStyle { color: theme.muted, italic: true, ..base }, theme, &mut out);
    } else if let Some((checked, after)) = parse_checklist_line(rest) {
        let pfx = line.len() - after.len();
        push_run(&mut out, 0..pfx, SpanStyle { color: if checked { theme.success } else { theme.primary }, weight: FontWeight::SEMIBOLD, ..base });
        push_inline_runs(line, pfx, line.len(), SpanStyle { color: if checked { theme.muted } else { default_color }, strike: checked, ..base }, theme, &mut out);
    } else if let Some(pfx) = (rest.starts_with("- ") || rest.starts_with("* ") || rest.starts_with("+ "))
        .then_some(indent + 2)
        .or_else(|| parse_ordered_line(rest).map(|(_, after)| line.len() - after.len()))
    {
        push_run(&mut out, 0..pfx, SpanStyle { color: theme.primary, weight: FontWeight::SEMIBOLD, ..base });
        push_inline_runs(line, pfx, line.len(), base, theme, &mut out);
    } else {
        push_inline_runs(line, 0, line.len(), base, theme, &mut out);
    }
    out
}

fn apply_marked_range(
    runs: Vec<(Range<usize>, TextRun)>,
    line: &str,
    line_start: usize,
    marked_range: Option<&Range<usize>>,
    base: SpanStyle<'_>,
    theme: &DsTheme,
) -> Vec<TextRun> {
    let line_end = line_start + line.len();
    let Some(mr) = marked_range.filter(|m| m.end > line_start && m.start < line_end) else {
        return sanitize_runs_for_line(
            line,
            runs.into_iter().map(|(_, r)| r).collect(),
            base.color,
            base.weight,
            base.font_family,
        );
    };
    let ms_local = clamp_char_boundary(line, mr.start.saturating_sub(line_start));
    let me_local = clamp_char_boundary(line, mr.end.min(line_end).saturating_sub(line_start));
    if me_local <= ms_local {
        return sanitize_runs_for_line(
            line,
            runs.into_iter().map(|(_, r)| r).collect(),
            base.color,
            base.weight,
            base.font_family,
        );
    }
    let (mr_start, mr_end) = (line_start + ms_local, line_start + me_local);
    let ime_ul = Some(UnderlineStyle { thickness: px(1.5), color: Some(theme.primary), wavy: false });
    let mut out = Vec::new();
    for (local, run) in runs {
        let (abs_s, abs_e) = (line_start + local.start, line_start + local.end);
        if mr_end <= abs_s || mr_start >= abs_e { out.push(run); continue; }
        if mr_start > abs_s { let mut l = run.clone(); l.len = mr_start - abs_s; out.push(l); }
        let (ms, me) = (mr_start.max(abs_s), mr_end.min(abs_e));
        if me > ms { let mut m = run.clone(); m.len = me - ms; m.underline = ime_ul; out.push(m); }
        if mr_end < abs_e { let mut r = run; r.len = abs_e - mr_end; out.push(r); }
    }
    sanitize_runs_for_line(line, out, base.color, base.weight, base.font_family)
}

/// Open code fence carried between lines: `(fence char, fence length)`.
pub(crate) type FenceState = Option<(char, usize)>;

/// Highlights one Markdown line, advancing `fence` past it.
///
/// The result depends only on the arguments, so callers may reuse a line whose arguments are unchanged.
#[allow(clippy::too_many_arguments)]
pub(crate) fn highlight_markdown_line(
    line: &str,
    line_start: usize,
    default_color: Hsla,
    default_weight: FontWeight,
    default_font_family: Option<&str>,
    fence: &mut FenceState,
    dimmed: bool,
    marked_range: Option<&Range<usize>>,
    theme: &DsTheme,
) -> Vec<TextRun> {
    if line.is_empty() {
        let c = if dimmed { dim_toward(default_color, theme.muted_subtle, 0.65) } else { default_color };
        return runs_for_space(c, default_weight, default_font_family).to_vec();
    }
    let mut spans = highlight_line(line, default_color, default_weight, default_font_family, fence, theme);
    if dimmed { for (_, r) in &mut spans { r.color = dim_toward(r.color, theme.muted_subtle, 0.65); } }
    apply_marked_range(
        spans,
        line,
        line_start,
        marked_range,
        SpanStyle::base(default_color, default_weight, default_font_family),
        theme,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::too_many_arguments)]
    fn highlight_markdown_document(
        lines: &[&str], offsets: &[usize], color: Hsla, weight: FontWeight, family: Option<&str>,
        focus_para: Option<(usize, usize)>, marked: Option<&Range<usize>>, theme: &DsTheme,
    ) -> Vec<Vec<TextRun>> {
        let mut fence = None;
        lines.iter().zip(offsets).enumerate().map(|(idx, (line, start))| {
            let dimmed = focus_para.is_some_and(|(s, e)| !(s..=e).contains(&idx));
            highlight_markdown_line(line, *start, color, weight, family, &mut fence, dimmed, marked, theme)
        }).collect()
    }

    #[test]
    fn active_paragraph_expands_to_blank_lines() {
        let lines = ["a", "b", "", "c", "d", "e", ""];
        assert_eq!(active_paragraph_line_range(&lines, 4), (3, 5));
        assert_eq!(active_paragraph_line_range(&lines, 2), (2, 2));
    }

    #[test]
    fn byte_sum_invariant_holds_across_cjk_emoji_fences_and_ime() {
        let doc = "# 标题 🚀\n\n普通 **加粗** _斜体_ foo_bar_baz ==高亮== `code` [链接](https://a.b)\n- [x] 任务 ✅\n> 引用\n```rs\nlet s = \"你好\";\n```\n";
        let lines: Vec<&str> = doc.split('\n').collect();
        let mut off = 0usize;
        let offsets: Vec<usize> = lines.iter().map(|l| { let s = off; off += l.len() + 1; s }).collect();
        let theme = DsTheme::default();
        let ime_s = doc.find("加粗").unwrap();
        let out = highlight_markdown_document(&lines, &offsets, theme.text, FontWeight::NORMAL, None, Some((2, 4)), Some(&(ime_s..ime_s + "加粗".len())), &theme);
        for (line, runs) in lines.iter().zip(out.iter()) {
            assert_eq!(runs.iter().map(|r| r.len).sum::<usize>(), if line.is_empty() { 1 } else { line.len() });
        }
        assert!(out[2].iter().any(|r| r.underline.is_some()));
        assert!(out[2].iter().any(|r| r.background_color == Some(theme.mark_bg())));

        // Mid-UTF-8 marked_range (byte 3..7 inside "# 标题 🚀") snaps cleanly without invalid splits.
        let bad_ime = highlight_markdown_document(
            &lines,
            &offsets,
            theme.text,
            FontWeight::NORMAL,
            None,
            None,
            Some(&(3..7)),
            &theme,
        );
        for (line, runs) in lines.iter().zip(bad_ime.iter()) {
            if !line.is_empty() {
                let mut pos = 0usize;
                for r in runs {
                    assert!(r.len > 0);
                    pos += r.len;
                    assert!(line.is_char_boundary(pos));
                }
                assert_eq!(pos, line.len());
            }
        }
    }

    #[test]
    fn four_backtick_fence_keeps_inner_triple_backticks_as_code() {
        let doc = "````md\n```\n# inside\n```\n````\n# outside";
        let lines: Vec<&str> = doc.split('\n').collect();
        let mut off = 0usize;
        let offsets: Vec<usize> = lines.iter().map(|l| { let s = off; off += l.len() + 1; s }).collect();
        let theme = DsTheme::default();
        let out = highlight_markdown_document(&lines, &offsets, theme.text, FontWeight::NORMAL, None, None, None, &theme);
        // Line 2 ("# inside") and line 3 ("```") must still be inside the code fence (background_color == Some(theme.input_bg)).
        assert_eq!(out[2].len(), 1);
        assert_eq!(out[2][0].background_color, Some(theme.input_bg));
        assert_eq!(out[3][0].background_color, Some(theme.input_bg));
        // Line 5 ("# outside") is a real heading outside the closed 4-backtick fence.
        assert_eq!(out[5][0].color, theme.muted_subtle);
        assert_eq!(out[5][0].background_color, None);
    }
}
