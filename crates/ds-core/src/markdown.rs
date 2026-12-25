//! Compact Markdown and plain-text to canonical Note Station HTML converters.

use std::borrow::Cow;
use std::fmt::Write as _;

fn normalize_newlines(s: &str) -> Cow<'_, str> {
    if memchr::memchr(b'\r', s.as_bytes()).is_some() {
        Cow::Owned(s.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(s)
    }
}

const CHECKBOX_UNCHECKED: &str = "<input class=\"syno-notestation-editor-checkbox\" src=\"webman/3rdparty/NoteStation/images/transparent.gif\" type=\"image\" />";
const CHECKBOX_CHECKED: &str = "<input class=\"syno-notestation-editor-checkbox syno-notestation-editor-checkbox-checked\" src=\"webman/3rdparty/NoteStation/images/transparent.gif\" type=\"image\" />";

/// Converts plain text into canonical Note Station HTML (`<div>...</div>` per line).
#[must_use]
pub fn plain_text_to_note_html(text: &str) -> String {
    let norm = normalize_newlines(text);
    if norm.is_empty() {
        return "<div></div>".to_owned();
    }
    let mut out = String::with_capacity(norm.len() + 32);
    for line in norm.split('\n') {
        out.push_str("<div>");
        push_escaped_html(line, &mut out);
        out.push_str("</div>");
    }
    out
}

/// Converts GitHub-Flavored Markdown into canonical sanitized Note Station HTML.
#[must_use]
pub fn markdown_to_note_html(md: &str) -> String {
    let norm = normalize_newlines(md);
    let lines: Vec<&str> = norm.split('\n').collect();
    let mut out = String::with_capacity(norm.len().saturating_mul(2).max(16));
    let mut i = 0usize;
    let mut para: Vec<&str> = Vec::new();

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        if trimmed.is_empty() {
            flush_para(&mut para, &mut out);
            i += 1;
            continue;
        }
        if let Some((fence, lang)) = parse_fence_open(trimmed) {
            flush_para(&mut para, &mut out);
            i += 1;
            let mut code = Vec::new();
            while i < lines.len() && !is_fence_close(lines[i].trim(), fence) {
                code.push(lines[i]);
                i += 1;
            }
            if i < lines.len() {
                i += 1;
            }
            if lang.is_empty() {
                out.push_str("<pre><code>");
            } else {
                out.push_str("<pre><code class=\"language-");
                push_escaped_html(lang, &mut out);
                out.push_str("\">");
            }
            push_escaped_html(&code.join("\n"), &mut out);
            out.push_str("</code></pre>");
            continue;
        }
        if is_hr_line(trimmed) {
            flush_para(&mut para, &mut out);
            out.push_str("<hr />");
            i += 1;
            continue;
        }
        if let Some((lvl, rest)) = parse_heading_line(trimmed) {
            flush_para(&mut para, &mut out);
            let _ = write!(out, "<h{lvl}>");
            render_inline_md(rest, &mut out);
            let _ = write!(out, "</h{lvl}>");
            i += 1;
            continue;
        }
        if let Some((alt, ref_id)) = parse_notestation_img(trimmed) {
            flush_para(&mut para, &mut out);
            push_img_html(&ref_id, &alt, &mut out);
            i += 1;
            continue;
        }
        if line.contains('|') && i + 1 < lines.len() && is_table_sep(lines[i + 1]) {
            flush_para(&mut para, &mut out);
            let aligns = parse_table_sep_alignments(lines[i + 1]).unwrap_or_default();
            out.push_str("<table border=\"1\"><tbody>");
            push_table_row(&split_table_row(line), &aligns, &mut out);
            i += 2;
            while i < lines.len() && lines[i].contains('|') && !lines[i].trim().is_empty() {
                push_table_row(&split_table_row(lines[i]), &aligns, &mut out);
                i += 1;
            }
            out.push_str("</tbody></table>");
            continue;
        }
        if trimmed.starts_with('>') {
            flush_para(&mut para, &mut out);
            out.push_str("<blockquote>");
            let mut first = true;
            while i < lines.len() {
                let qt = lines[i].trim();
                let Some(rest) = qt.strip_prefix("> ").or_else(|| qt.strip_prefix('>')) else {
                    break;
                };
                if !first {
                    out.push_str("<br />");
                }
                first = false;
                render_inline_md(rest, &mut out);
                i += 1;
            }
            out.push_str("</blockquote>");
            continue;
        }
        if let Some((checked, rest)) = parse_checklist_line(trimmed) {
            flush_para(&mut para, &mut out);
            out.push_str("<div>");
            out.push_str(if checked { CHECKBOX_CHECKED } else { CHECKBOX_UNCHECKED });
            out.push(' ');
            render_inline_md(rest, &mut out);
            out.push_str("</div>");
            i += 1;
            continue;
        }
        if let Some(rest) = strip_bullet_prefix(trimmed) {
            flush_para(&mut para, &mut out);
            out.push_str("<ul><li>");
            render_inline_md(rest, &mut out);
            out.push_str("</li>");
            i += 1;
            while i < lines.len() {
                let next = lines[i].trim();
                if parse_checklist_line(next).is_some() {
                    break;
                }
                let Some(item) = strip_bullet_prefix(next) else {
                    break;
                };
                out.push_str("<li>");
                render_inline_md(item, &mut out);
                out.push_str("</li>");
                i += 1;
            }
            out.push_str("</ul>");
            continue;
        }
        if let Some(rest) = strip_ordered_prefix(trimmed) {
            flush_para(&mut para, &mut out);
            out.push_str("<ol><li>");
            render_inline_md(rest, &mut out);
            out.push_str("</li>");
            i += 1;
            while i < lines.len() {
                let Some(item) = strip_ordered_prefix(lines[i].trim()) else {
                    break;
                };
                out.push_str("<li>");
                render_inline_md(item, &mut out);
                out.push_str("</li>");
                i += 1;
            }
            out.push_str("</ol>");
            continue;
        }
        para.push(line);
        i += 1;
    }
    flush_para(&mut para, &mut out);
    if out.is_empty() {
        "<div></div>".to_owned()
    } else {
        out
    }
}

fn flush_para(para: &mut Vec<&str>, out: &mut String) {
    if para.is_empty() {
        return;
    }
    out.push_str("<div>");
    for (idx, line) in para.iter().enumerate() {
        if idx > 0 {
            out.push_str("<br />");
        }
        render_inline_md(line, out);
    }
    out.push_str("</div>");
    para.clear();
}

fn push_table_row(cells: &[String], aligns: &[Option<&'static str>], out: &mut String) {
    out.push_str("<tr>");
    for (c_idx, cell) in cells.iter().enumerate() {
        match aligns.get(c_idx).copied().flatten() {
            Some("center") => out.push_str("<td style=\"text-align:center\">"),
            Some("right") => out.push_str("<td style=\"text-align:right\">"),
            _ => out.push_str("<td>"),
        }
        render_inline_md(cell, out);
        out.push_str("</td>");
    }
    out.push_str("</tr>");
}

fn push_img_html(ref_id: &str, alt: &str, out: &mut String) {
    out.push_str("<div><img class=\"syno-notestation-image-object\" ref=\"");
    push_escaped_html(ref_id, out);
    out.push_str("\" alt=\"");
    push_escaped_html(alt, out);
    out.push_str("\" /></div>");
}

fn parse_fence_open(t: &str) -> Option<(char, &str)> {
    let ch = if t.starts_with("```") {
        '`'
    } else if t.starts_with("~~~") {
        '~'
    } else {
        return None;
    };
    Some((ch, t.trim_start_matches(ch).trim()))
}

fn is_fence_close(t: &str, ch: char) -> bool {
    let count = t.chars().take_while(|&c| c == ch).count();
    count >= 3 && t[count..].trim().is_empty()
}

fn is_hr_line(t: &str) -> bool {
    let mut marker: Option<char> = None;
    let mut count = 0usize;
    for ch in t.chars() {
        if ch.is_whitespace() {
            continue;
        }
        if !matches!(ch, '-' | '*' | '_') {
            return false;
        }
        match marker {
            None => marker = Some(ch),
            Some(m) if m != ch => return false,
            _ => {}
        }
        count += 1;
    }
    count >= 3
}

fn parse_heading_line(t: &str) -> Option<(u8, &str)> {
    let hashes = t.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) && t.as_bytes().get(hashes) == Some(&b' ') {
        Some((hashes as u8, t[hashes + 1..].trim_start()))
    } else {
        None
    }
}

fn parse_notestation_img(t: &str) -> Option<(String, String)> {
    let inner = t.strip_prefix("![")?;
    let mid = inner.find("](")?;
    let alt = &inner[..mid];
    let after = inner[mid + 2..].strip_suffix(')')?;
    let ref_id = after.strip_prefix("notestation-img://")?;
    Some((alt.to_owned(), ref_id.to_owned()))
}

fn parse_table_sep_alignments(line: &str) -> Option<Vec<Option<&'static str>>> {
    let inner = line.trim().trim_matches('|');
    if !inner.contains('-') {
        return None;
    }
    let mut aligns = Vec::new();
    for cell in inner.split('|') {
        let cell = cell.trim();
        if cell.is_empty() || !cell.contains('-') || !cell.chars().all(|ch| ch == '-' || ch == ':') {
            return None;
        }
        let left = cell.starts_with(':');
        let right = cell.ends_with(':');
        aligns.push(match (left, right) {
            (true, true) => Some("center"),
            (false, true) => Some("right"),
            _ => None,
        });
    }
    (!aligns.is_empty()).then_some(aligns)
}

fn is_table_sep(line: &str) -> bool {
    parse_table_sep_alignments(line).is_some()
}

fn split_table_row(line: &str) -> Vec<String> {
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
            cells.push(cur.trim().to_owned());
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    cells.push(cur.trim().to_owned());
    cells
}

fn parse_checklist_line(t: &str) -> Option<(bool, &str)> {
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

fn strip_bullet_prefix(t: &str) -> Option<&str> {
    t.strip_prefix("- ")
        .or_else(|| t.strip_prefix("* "))
        .or_else(|| t.strip_prefix("+ "))
}

fn strip_ordered_prefix(t: &str) -> Option<&str> {
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    (digits > 0 && t[digits..].starts_with(". ")).then(|| &t[digits + 2..])
}

#[derive(Default)]
struct InlineMissWatermarks {
    backtick: usize,
    image: usize,
    link: usize,
    strong_star: usize,
    strong_under: usize,
    strike: usize,
    em_star: usize,
    em_under: usize,
}

fn render_inline_md(s: &str, out: &mut String) {
    let mut marks = InlineMissWatermarks::default();
    render_inline_md_inner(s, 0, out, &mut marks);
}

fn render_inline_md_inner(s: &str, base_offset: usize, out: &mut String, marks: &mut InlineMissWatermarks) {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let abs = base_offset + i;
        if bytes[i] == b'\\'
            && let Some(ch) = s[i + 1..].chars().next()
        {
            push_escaped_char(ch, out);
            i += 1 + ch.len_utf8();
            continue;
        }
        if bytes[i] == b'`' && abs >= marks.backtick {
            if let Some(end) = s[i + 1..].find('`') {
                out.push_str("<code>");
                push_escaped_html(&s[i + 1..i + 1 + end], out);
                out.push_str("</code>");
                i += end + 2;
                continue;
            }
            marks.backtick = base_offset + s.len();
        }
        if s[i..].starts_with("![") && abs >= marks.image {
            if let Some(mid) = s[i + 2..].find("](")
                && let Some(end) = s[i + 2 + mid + 2..].find(')')
            {
                let alt = &s[i + 2..i + 2 + mid];
                let url = &s[i + 2 + mid + 2..i + 2 + mid + 2 + end];
                if let Some(ref_id) = url.strip_prefix("notestation-img://") {
                    out.push_str("<img class=\"syno-notestation-image-object\" ref=\"");
                    push_escaped_html(ref_id, out);
                    out.push_str("\" alt=\"");
                    push_escaped_html(alt, out);
                    out.push_str("\" />");
                } else {
                    let link_url = url.trim();
                    if is_safe_href(link_url) {
                        out.push_str("<a href=\"");
                        push_escaped_html(link_url, out);
                        out.push_str("\">");
                        render_inline_md_inner(alt, abs + 2, out, marks);
                        out.push_str("</a>");
                    } else {
                        render_inline_md_inner(alt, abs + 2, out, marks);
                    }
                }
                i += 2 + mid + 2 + end + 1;
                continue;
            } else {
                marks.image = base_offset + s.len();
            }
        }
        if bytes[i] == b'[' && abs >= marks.link {
            if let Some(mid) = s[i + 1..].find("](")
                && let Some(end) = s[i + 1 + mid + 2..].find(')')
            {
                let label = &s[i + 1..i + 1 + mid];
                let url = s[i + 1 + mid + 2..i + 1 + mid + 2 + end].trim();
                if is_safe_href(url) {
                    out.push_str("<a href=\"");
                    push_escaped_html(url, out);
                    out.push_str("\">");
                    render_inline_md_inner(label, abs + 1, out, marks);
                    out.push_str("</a>");
                } else {
                    render_inline_md_inner(label, abs + 1, out, marks);
                }
                i += 1 + mid + 2 + end + 1;
                continue;
            }
            marks.link = base_offset + s.len();
        }
        if s[i..].starts_with("**") && abs >= marks.strong_star {
            if let Some(end) = find_closing_delim(&s[i + 2..], "**") {
                if end > 0 {
                    out.push_str("<strong>");
                    render_inline_md_inner(&s[i + 2..i + 2 + end], abs + 2, out, marks);
                    out.push_str("</strong>");
                    i += 4 + end;
                    continue;
                }
            } else {
                marks.strong_star = base_offset + s.len();
            }
        }
        if s[i..].starts_with("__") && abs >= marks.strong_under {
            if let Some(end) = find_closing_delim(&s[i + 2..], "__") {
                if end > 0 {
                    out.push_str("<strong>");
                    render_inline_md_inner(&s[i + 2..i + 2 + end], abs + 2, out, marks);
                    out.push_str("</strong>");
                    i += 4 + end;
                    continue;
                }
            } else {
                marks.strong_under = base_offset + s.len();
            }
        }
        if s[i..].starts_with("~~") && abs >= marks.strike {
            if let Some(end) = find_closing_delim(&s[i + 2..], "~~") {
                if end > 0 {
                    out.push_str("<del>");
                    render_inline_md_inner(&s[i + 2..i + 2 + end], abs + 2, out, marks);
                    out.push_str("</del>");
                    i += 4 + end;
                    continue;
                }
            } else {
                marks.strike = base_offset + s.len();
            }
        }
        if bytes[i] == b'*' && !s[i + 1..].starts_with('*') && abs >= marks.em_star {
            if let Some(end) = find_single_delim(&s[i + 1..], b'*') {
                if end > 0 {
                    out.push_str("<em>");
                    render_inline_md_inner(&s[i + 1..i + 1 + end], abs + 1, out, marks);
                    out.push_str("</em>");
                    i += end + 2;
                    continue;
                }
            } else {
                marks.em_star = base_offset + s.len();
            }
        }
        if bytes[i] == b'_'
            && is_word_boundary_before(s, i)
            && !s[i + 1..].starts_with('_')
            && abs >= marks.em_under
        {
            if let Some(end) = find_single_delim(&s[i + 1..], b'_') {
                if end > 0 {
                    out.push_str("<em>");
                    render_inline_md_inner(&s[i + 1..i + 1 + end], abs + 1, out, marks);
                    out.push_str("</em>");
                    i += end + 2;
                    continue;
                }
            } else {
                marks.em_under = base_offset + s.len();
            }
        }
        let ch = s[i..].chars().next().unwrap_or(' ');
        push_escaped_char(ch, out);
        i += ch.len_utf8();
    }
}

fn find_closing_delim(haystack: &str, delim: &str) -> Option<usize> {
    let mut pos = 0usize;
    while let Some(rel) = haystack[pos..].find(delim) {
        let idx = pos + rel;
        if !haystack[..idx].ends_with('\\') {
            return Some(idx);
        }
        pos = idx + delim.len();
    }
    None
}

fn find_single_delim(haystack: &str, delim: u8) -> Option<usize> {
    let bytes = haystack.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == delim && (idx == 0 || bytes[idx - 1] != b'\\') {
            if delim == b'_' && idx + 1 < bytes.len() && bytes[idx + 1].is_ascii_alphanumeric() {
                continue;
            }
            return Some(idx);
        }
    }
    None
}

fn is_word_boundary_before(s: &str, idx: usize) -> bool {
    s[..idx]
        .chars()
        .next_back()
        .is_none_or(|c| !c.is_alphanumeric())
}

fn is_safe_href(url: &str) -> bool {
    let compact: String = if url.bytes().all(|b| (0x21..=0x7E).contains(&b)) {
        url.to_ascii_lowercase()
    } else {
        url.chars()
            .filter(|c| !c.is_control() && !c.is_whitespace())
            .collect::<String>()
            .to_ascii_lowercase()
    };
    if compact.is_empty() || compact.starts_with("//") {
        return false;
    }
    if compact.starts_with('#') {
        return true;
    }
    if let Some((scheme, _)) = compact.split_once(':') {
        let first_delim = compact.find(['/', '?', '#']);
        if first_delim.is_some_and(|d| d < scheme.len()) {
            return true;
        }
        return matches!(scheme, "http" | "https" | "mailto" | "tel" | "notestation");
    }
    true
}

fn push_escaped_html(s: &str, out: &mut String) {
    for ch in s.chars() {
        push_escaped_char(ch, out);
    }
}

fn push_escaped_char(ch: char, out: &mut String) {
    match ch {
        '&' => out.push_str("&amp;"),
        '<' => out.push_str("&lt;"),
        '>' => out.push_str("&gt;"),
        '"' => out.push_str("&quot;"),
        _ => out.push(ch),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::html_to_markdown;
    use crate::html::sanitize_note_html;

    #[test]
    fn converts_markdown_blocks_inline_and_cjk() {
        let md = "\
# 标题一

正文 **粗体** *斜体* ~~删除~~ `代码` foo_bar_baz [链接](https://example.com) [XSS](javascript:alert(1))

- [x] 已完成
- [ ] 待办

- 项目 A
- 项目 B

1. 第一步
2. 第二步

> 引用内容

```rust
let x = 1;
```

| 列1 | 列2 |
| --- | --- |
| 值1 | 值2 |

---

![图](notestation-img://img_1)";

        let html = markdown_to_note_html(md);
        assert_eq!(sanitize_note_html(&html), html);
        assert!(html.contains("<h1>标题一</h1>"));
        assert!(html.contains("<strong>粗体</strong>"));
        assert!(html.contains("<em>斜体</em>"));
        assert!(html.contains("<del>删除</del>"));
        assert!(html.contains("<code>代码</code>"));
        assert!(html.contains("foo_bar_baz"));
        assert!(html.contains("<a href=\"https://example.com\">链接</a>"));
        assert!(!html.contains("javascript:"));
        assert!(html.contains("syno-notestation-editor-checkbox-checked"));
        assert!(html.contains("<ul><li>项目 A</li><li>项目 B</li></ul>"));
        assert!(html.contains("<ol><li>第一步</li><li>第二步</li></ol>"));
        assert!(html.contains("<blockquote>引用内容</blockquote>"));
        assert!(html.contains("<pre><code class=\"language-rust\">let x = 1;</code></pre>"));
        assert!(html.contains("<table border=\"1\"><tbody><tr><td>列1</td><td>列2</td></tr><tr><td>值1</td><td>值2</td></tr></tbody></table>"));
        assert!(html.contains("<hr />"));
        assert!(html.contains("ref=\"img_1\""));

        let round = html_to_markdown(&html);
        assert!(round.contains("# 标题一"));
        assert!(round.contains("- [x] 已完成"));
        assert!(round.contains("- [ ] 待办"));
        assert!(round.contains("| 列1 | 列2 |"));
        assert!(round.contains("![图](img_1)"));
    }

    #[test]
    fn external_markdown_images_render_as_links_without_stray_bang() {
        let html = markdown_to_note_html("前文 ![架构图](https://example.com/a.png) 后文");
        assert_eq!(
            html,
            "<div>前文 <a href=\"https://example.com/a.png\">架构图</a> 后文</div>"
        );

        let mixed = markdown_to_note_html(
            "![外](https://example.com/x.png) 与 ![内](notestation-img://img_1)",
        );
        assert!(mixed.contains("<a href=\"https://example.com/x.png\">外</a>"));
        assert!(mixed.contains("ref=\"img_1\""));
        assert!(!mixed.contains('!'), "unexpected stray '!': {mixed}");

        let unsafe_url = markdown_to_note_html("![危险](javascript:alert(1))");
        assert!(!unsafe_url.contains("javascript:"));
        assert!(!unsafe_url.contains('!'));
        assert!(unsafe_url.contains("危险"));
    }

    #[test]
    fn empty_and_plain_text_produce_valid_divs() {
        assert_eq!(markdown_to_note_html("  \n\n "), "<div></div>");
        assert_eq!(plain_text_to_note_html(""), "<div></div>");
        assert_eq!(
            plain_text_to_note_html("a & b\n<c>"),
            "<div>a &amp; b</div><div>&lt;c&gt;</div>"
        );
    }

    #[test]
    fn preserves_ascii_backslash_escapes() {
        assert_eq!(
            markdown_to_note_html(r"\*not italic\* and \\slash\\ and \&amp"),
            "<div>*not italic* and \\slash\\ and &amp;amp</div>"
        );
    }

    #[test]
    fn backslash_before_multibyte_utf8_does_not_panic_or_corrupt() {
        let html = markdown_to_note_html(r"\中文 and \😀 and \é");
        assert_eq!(html, "<div>中文 and 😀 and é</div>");
    }

    #[test]
    fn pathological_unclosed_inline_markers_finish_in_linear_time() {
        let input = format!(
            "{}{}{}{}",
            "*".repeat(10_000),
            "_".repeat(10_000),
            "[".repeat(10_000),
            "`".repeat(10_000),
        );
        let start = std::time::Instant::now();
        let html = markdown_to_note_html(&input);
        assert!(start.elapsed() < std::time::Duration::from_millis(250));
        assert!(!html.is_empty());
    }

    #[test]
    fn table_alignments_round_trip_between_markdown_and_note_html() {
        let md = "| Left | Center | Right |\n| --- | :---: | ---: |\n| a | b | 123 |";
        let html = markdown_to_note_html(md);
        assert!(html.contains("<td>Left</td>"));
        assert!(html.contains("<td style=\"text-align:center\">Center</td>"));
        assert!(html.contains("<td style=\"text-align:right\">Right</td>"));
        let round = html_to_markdown(&html);
        assert!(round.contains("| --- | :---: | ---: |"));
    }
}
