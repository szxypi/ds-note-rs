//! Line-level and inline Markdown parsing helpers for [`crate::rich_markdown`].

use crate::rich_html_write::is_safe_link_url;
use crate::rich_model::{BlockAlign, InlineRun, InlineStyle};
use crate::rich_ops::merge_adjacent_runs;

pub(crate) fn parse_fence_open(t: &str) -> Option<(char, usize, &str)> {
    let ch = if t.starts_with("```") {
        '`'
    } else if t.starts_with("~~~") {
        '~'
    } else {
        return None;
    };
    let count = t.bytes().take_while(|&b| b == ch as u8).count();
    let lang = t[count..].trim();
    if ch == '`' && lang.contains('`') {
        return None;
    }
    Some((ch, count, lang))
}

pub(crate) fn is_fence_close(t: &str, ch: char, min_len: usize) -> bool {
    let count = t.bytes().take_while(|&b| b == ch as u8).count();
    count >= min_len.max(3) && t[count..].trim().is_empty()
}

pub(crate) fn is_hr_line(t: &str) -> bool {
    let compact: String = t.chars().filter(|c| !c.is_whitespace()).collect();
    compact.len() >= 3
        && (compact.chars().all(|c| c == '-')
            || compact.chars().all(|c| c == '*')
            || compact.chars().all(|c| c == '_'))
}

pub(crate) fn parse_heading_line(t: &str) -> Option<(u8, &str)> {
    let hashes = t.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) && t.as_bytes().get(hashes) == Some(&b' ') {
        Some((hashes as u8, t[hashes + 1..].trim_start()))
    } else {
        None
    }
}

pub(crate) fn parse_notestation_img(t: &str) -> Option<(String, String)> {
    let inner = t.strip_prefix("![")?;
    let mid = inner.find("](")?;
    let alt = &inner[..mid];
    let after = inner[mid + 2..].strip_suffix(')')?;
    let ref_id = after.strip_prefix("notestation-img://")?;
    Some((alt.to_owned(), ref_id.to_owned()))
}

pub(crate) fn parse_notestation_pdf(t: &str) -> Option<(String, String)> {
    let inner = t.strip_prefix("![")?;
    let marker = "](notestation-pdf://";
    let mid = inner.rfind(marker)?;
    let filename = &inner[..mid];
    let raw_ref = inner[mid + marker.len()..].strip_suffix(')')?.trim();
    if raw_ref.is_empty()
        || raw_ref
            .chars()
            .any(|c| c == ')' || c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let pdf_ref = percent_decode_pdf_ref(raw_ref)?;
    if pdf_ref.trim().is_empty() {
        return None;
    }
    Some((filename.to_owned(), pdf_ref))
}

fn percent_decode_pdf_ref(raw: &str) -> Option<String> {
    if !raw.contains('%') {
        return Some(raw.to_owned());
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

pub(crate) fn parse_table_alignments(line: &str) -> Option<Vec<BlockAlign>> {
    let trimmed = line.trim();
    if !trimmed.contains('-') {
        return None;
    }
    let cells: Vec<&str> = trimmed
        .trim_matches('|')
        .split('|')
        .map(str::trim)
        .collect();
    if cells.is_empty()
        || !cells
            .iter()
            .all(|c| c.contains('-') && c.chars().all(|ch| ch == '-' || ch == ':'))
    {
        return None;
    }
    let aligns = cells
        .into_iter()
        .map(|c| {
            let left = c.starts_with(':');
            let right = c.ends_with(':');
            match (left, right) {
                (true, true) => BlockAlign::Center,
                (false, true) => BlockAlign::Right,
                _ => BlockAlign::Left,
            }
        })
        .collect();
    Some(aligns)
}

pub(crate) fn is_table_sep(line: &str) -> bool {
    parse_table_alignments(line).is_some()
}

fn decode_cell_breaks(raw: &str) -> String {
    let trimmed = raw.trim();
    if !trimmed.as_bytes().contains(&b'<') {
        return trimmed.to_owned();
    }
    let mut out = String::with_capacity(trimmed.len());
    let mut rest = trimmed;
    while !rest.is_empty() {
        let br_len = ["<br />", "<br/>", "<br>"]
            .into_iter()
            .find(|tag| rest.get(..tag.len()).is_some_and(|h| h.eq_ignore_ascii_case(tag)))
            .map(str::len);
        if let Some(len) = br_len {
            out.push('\n');
            rest = &rest[len..];
        } else if let Some(ch) = rest.chars().next() {
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    out
}

pub(crate) fn split_table_row(line: &str) -> Vec<String> {
    let mut s = line.trim();
    if let Some(rest) = s.strip_prefix('|') {
        s = rest;
    }
    if let Some(rest) = s.strip_suffix('|')
        && !rest.ends_with('\\')
    {
        s = rest;
    }
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' && chars.peek() == Some(&'|') {
            chars.next();
            cur.push('|');
        } else if ch == '|' {
            cells.push(decode_cell_breaks(&cur));
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    cells.push(decode_cell_breaks(&cur));
    cells
}

pub(crate) fn parse_checklist_line(t: &str) -> Option<(bool, &str)> {
    for (p, done) in [
        ("- [x] ", true),
        ("- [X] ", true),
        ("- [ ] ", false),
        ("* [x] ", true),
        ("* [X] ", true),
        ("* [ ] ", false),
    ] {
        if let Some(rest) = t.strip_prefix(p) {
            return Some((done, rest));
        }
    }
    None
}

pub(crate) fn parse_ordered_line(s: &str) -> Option<(usize, &str)> {
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 && s[digits..].starts_with(". ") {
        let idx = s[..digits].parse::<usize>().ok()?;
        Some((idx, &s[digits + 2..]))
    } else {
        None
    }
}

/// Parses inline Markdown spans (`**bold**`, `__bold__`, `*italic*`, `_italic_`, `***bold italic***`, `~~strike~~`, `==highlight==`, `` `code` ``, `[text](url)`).
pub(crate) fn parse_inline_md(input: &str) -> Vec<InlineRun> {
    let mut runs = Vec::new();
    parse_inline_into(input, &InlineStyle::default(), &mut runs);
    merge_adjacent_runs(&mut runs);
    if runs.is_empty() {
        runs.push(InlineRun::plain(""));
    }
    runs
}

fn parse_inline_into(s: &str, base: &InlineStyle, out: &mut Vec<InlineRun>) {
    let mut i = 0usize;
    let mut plain_start = 0usize;
    let flush_plain = |from: usize, to: usize, out: &mut Vec<InlineRun>| {
        if to > from {
            out.push(InlineRun {
                text: s[from..to].to_owned(),
                style: base.clone(),
            });
        }
    };
    while i < s.len() {
        let rest = &s[i..];
        if rest.starts_with('\\') && rest.len() > 1 {
            flush_plain(plain_start, i, out);
            let next_len = rest[1..].chars().next().map_or(1, char::len_utf8);
            out.push(InlineRun {
                text: rest[1..1 + next_len].to_owned(),
                style: base.clone(),
            });
            i += 1 + next_len;
            plain_start = i;
            continue;
        }
        if rest.starts_with("``")
            && let Some(end) = rest[2..].find("``")
        {
            flush_plain(plain_start, i, out);
            let mut st = base.clone();
            st.code = true;
            out.push(InlineRun {
                text: rest[2..2 + end].trim().to_owned(),
                style: st,
            });
            i += end + 4;
            plain_start = i;
            continue;
        }
        if rest.starts_with('`')
            && let Some(end) = rest[1..].find('`')
        {
            flush_plain(plain_start, i, out);
            let mut st = base.clone();
            st.code = true;
            out.push(InlineRun {
                text: rest[1..1 + end].to_owned(),
                style: st,
            });
            i += end + 2;
            plain_start = i;
            continue;
        }
        if rest.starts_with('[')
            && let Some(mid) = rest[1..].find("](")
            && let Some(end) = rest[1 + mid + 2..].find(')')
        {
            let label = &rest[1..1 + mid];
            let url = &rest[1 + mid + 2..1 + mid + 2 + end];
            if is_safe_link_url(url) {
                flush_plain(plain_start, i, out);
                let mut st = base.clone();
                st.link = Some(url.to_owned());
                parse_inline_into(label, &st, out);
                i += 1 + mid + 2 + end + 1;
                plain_start = i;
                continue;
            }
        }
        let delim = if rest.starts_with("***") {
            Some(("***", 4u8))
        } else if rest.starts_with("**") {
            Some(("**", 0u8))
        } else if rest.starts_with("__") {
            Some(("__", 0u8))
        } else if rest.starts_with("~~") {
            Some(("~~", 1u8))
        } else if rest.starts_with("==") {
            Some(("==", 3u8))
        } else if rest.starts_with('*') && !rest.starts_with("**") {
            Some(("*", 2u8))
        } else {
            None
        };
        if let Some((d, kind)) = delim
            && let Some(end) = rest[d.len()..].find(d)
            && end > 0
        {
            flush_plain(plain_start, i, out);
            let mut st = base.clone();
            match kind {
                0 => st.bold = true,
                1 => st.strikethrough = true,
                2 => st.italic = true,
                3 => st.bg_color = Some("#FEF08A".to_owned()),
                _ => {
                    st.bold = true;
                    st.italic = true;
                }
            }
            parse_inline_into(&rest[d.len()..d.len() + end], &st, out);
            i += d.len() + end + d.len();
            plain_start = i;
            continue;
        }
        if rest.starts_with('_')
            && !rest.starts_with("__")
            && can_open_underscore(s, i)
            && let Some(end) = find_closing_underscore(&rest[1..])
            && end > 0
        {
            flush_plain(plain_start, i, out);
            let mut st = base.clone();
            st.italic = true;
            parse_inline_into(&rest[1..1 + end], &st, out);
            i += 2 + end;
            plain_start = i;
            continue;
        }
        i += rest.chars().next().map_or(1, char::len_utf8);
    }
    flush_plain(plain_start, s.len(), out);
}

fn is_ident_ascii(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn can_open_underscore(s: &str, idx: usize) -> bool {
    let prev_ok = s[..idx].chars().next_back().is_none_or(|c| !is_ident_ascii(c));
    let next_ok = s[idx + 1..].chars().next().is_some_and(|c| !c.is_whitespace());
    prev_ok && next_ok
}

fn find_closing_underscore(inner: &str) -> Option<usize> {
    for (pos, ch) in inner.char_indices() {
        if ch != '_' {
            continue;
        }
        let prev_ok = inner[..pos].chars().next_back().is_some_and(|c| !c.is_whitespace());
        let next_ok = inner[pos + 1..].chars().next().is_none_or(|c| !is_ident_ascii(c));
        if prev_ok && next_ok {
            return Some(pos);
        }
    }
    None
}
