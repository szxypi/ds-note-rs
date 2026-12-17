//! Formatting-stripper utility converting HTML or Markdown selections/notes into clean plain text.

use std::borrow::Cow;

/// Strips HTML tags/entities and Markdown block/inline syntax to clean plain text.
///
/// Code inside fenced Markdown blocks (` ``` ` / `~~~`) preserves its inner punctuation and
/// heading markers while omitting the fence delimiter lines.
#[must_use]
pub fn strip_formatting_to_plain_text(input: &str) -> String {
    let normalized: Cow<'_, str> = if input.as_bytes().contains(&b'\r') {
        Cow::Owned(input.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(input)
    };
    let text: Cow<'_, str> = if normalized.contains('<') && normalized.contains('>') {
        Cow::Owned(strip_html_like(&normalized))
    } else {
        normalized
    };

    let mut out = String::with_capacity(text.len());
    let mut in_fence = false;
    let mut blank_run = 0usize;
    let mut has_content = false;

    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        let line: Cow<'_, str> = if in_fence {
            Cow::Borrowed(raw_line.trim_end())
        } else {
            if is_hr_or_table_sep(trimmed) {
                continue;
            }
            strip_markdown_line(raw_line)
        };
        if line.is_empty() {
            if has_content {
                blank_run += 1;
            }
        } else {
            if has_content {
                if blank_run > 0 {
                    out.push('\n');
                }
                out.push('\n');
            }
            out.push_str(&line);
            has_content = true;
            blank_run = 0;
        }
    }

    out
}

fn strip_html_like(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(lt) = rest.find('<') {
        out.push_str(&decode_basic_entities(&rest[..lt]));
        let after = &rest[lt + 1..];
        let Some(gt) = after.find('>') else {
            out.push('<');
            out.push_str(&decode_basic_entities(after));
            rest = "";
            break;
        };
        let tag_inner = after[..gt].trim();
        let lower = tag_inner
            .split(|c: char| c.is_ascii_whitespace() || c == '/')
            .find(|s| !s.is_empty())
            .unwrap_or("")
            .to_ascii_lowercase();
        let is_closing = tag_inner.starts_with('/');
        if lower == "br"
            || (is_closing && matches!(lower.as_str(), "p" | "div" | "li" | "tr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "blockquote" | "pre"))
        {
            out.push('\n');
        }
        rest = &after[gt + 1..];
    }
    if !rest.is_empty() {
        out.push_str(&decode_basic_entities(rest));
    }
    out
}

fn decode_basic_entities(s: &str) -> Cow<'_, str> {
    if !s.as_bytes().contains(&b'&') {
        return Cow::Borrowed(s);
    }
    Cow::Owned(
        s.replace("&nbsp;", " ")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&#39;", "'")
            .replace("&apos;", "'")
            .replace("&amp;", "&"),
    )
}

fn is_hr_or_table_sep(trimmed: &str) -> bool {
    if trimmed.len() >= 3
        && (trimmed.bytes().all(|b| b == b'-' || b == b' ') && trimmed.bytes().filter(|&b| b == b'-').count() >= 3
            || trimmed.bytes().all(|b| b == b'*' || b == b' ') && trimmed.bytes().filter(|&b| b == b'*').count() >= 3
            || trimmed.bytes().all(|b| b == b'_' || b == b' ') && trimmed.bytes().filter(|&b| b == b'_').count() >= 3)
    {
        return true;
    }
    if trimmed.contains('|') && trimmed.contains("---") {
        let stripped = trimmed.trim_matches('|').trim();
        if !stripped.is_empty()
            && stripped
                .split('|')
                .all(|col| !col.trim().is_empty() && col.trim().bytes().all(|b| matches!(b, b'-' | b':' | b' ')))
        {
            return true;
        }
    }
    false
}

fn strip_markdown_line(raw: &str) -> Cow<'_, str> {
    let indent_len = raw.len() - raw.trim_start_matches([' ', '\t']).len();
    let indent = &raw[..indent_len];
    let mut s = raw[indent_len..].trim_end();

    if s.starts_with('|') && s.ends_with('|') && s.len() >= 2 {
        let cells: Vec<Cow<'_, str>> = s
            .trim_matches('|')
            .split('|')
            .map(|c| strip_inline_md(c.trim()))
            .collect();
        return Cow::Owned(cells.join("\t").trim_end().to_owned());
    }

    while let Some(after_q) = s.strip_prefix('>') {
        s = after_q.strip_prefix(' ').unwrap_or(after_q).trim_start();
    }
    for callout in ["[!NOTE]", "[!TIP]", "[!IMPORTANT]", "[!WARNING]", "[!CAUTION]"] {
        if let Some(after) = s.strip_prefix(callout) {
            s = after.trim_start();
            break;
        }
    }

    let hash_count = s.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hash_count) && s.as_bytes().get(hash_count) == Some(&b' ') {
        s = s[hash_count + 1..].trim_start();
    }

    for prefix in ["- [ ] ", "- [x] ", "- [X] ", "* [ ] ", "* [x] ", "* [X] "] {
        if let Some(after) = s.strip_prefix(prefix) {
            s = after.trim_start();
            break;
        }
    }
    if let Some(after) = s
        .strip_prefix("- ")
        .or_else(|| s.strip_prefix("* "))
        .or_else(|| s.strip_prefix("+ "))
    {
        s = after;
    }

    let inline = strip_inline_md(s);
    if inline.trim().is_empty() {
        Cow::Borrowed("")
    } else if indent.is_empty() {
        match inline {
            Cow::Borrowed(b) => Cow::Borrowed(b.trim_end()),
            Cow::Owned(o) => Cow::Owned(o.trim_end().to_owned()),
        }
    } else {
        Cow::Owned(format!("{indent}{}", inline.trim_end()))
    }
}

fn strip_inline_md(input: &str) -> Cow<'_, str> {
    if !input
        .bytes()
        .any(|b| matches!(b, b'!' | b'[' | b'`' | b'*' | b'_' | b'~'))
    {
        return Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while !rest.is_empty() {
        if rest.starts_with("![")
            && let Some((alt, after)) = parse_bracket_paren(&rest[1..])
        {
            out.push_str(&strip_inline_md(alt));
            rest = after;
            continue;
        }
        if rest.starts_with('[')
            && let Some((label, after)) = parse_bracket_paren(rest)
        {
            out.push_str(&strip_inline_md(label));
            rest = after;
            continue;
        }
        if let Some(after) = rest.strip_prefix('`')
            && let Some(end) = after.find('`')
        {
            out.push_str(&after[..end]);
            rest = &after[end + 1..];
            continue;
        }
        let mut matched_delim = false;
        for delim in ["**", "__", "~~"] {
            if let Some(after) = rest.strip_prefix(delim)
                && let Some(end) = after.find(delim)
                && end > 0
            {
                out.push_str(&strip_inline_md(&after[..end]));
                rest = &after[end + delim.len()..];
                matched_delim = true;
                break;
            }
        }
        if matched_delim {
            continue;
        }
        if let Some(after) = rest.strip_prefix('*')
            && !after.starts_with(' ')
            && let Some(end) = after.find('*')
            && end > 0
        {
            out.push_str(&strip_inline_md(&after[..end]));
            rest = &after[end + 1..];
            continue;
        }
        let ch = rest.chars().next().expect("non-empty rest");
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    Cow::Owned(out)
}

fn parse_bracket_paren(s: &str) -> Option<(&str, &str)> {
    let after_open = s.strip_prefix('[')?;
    let close_br = after_open.find("](")?;
    let label = &after_open[..close_br];
    let after_paren = &after_open[close_br + 2..];
    let close_paren = after_paren.find(')')?;
    Some((label, &after_paren[close_paren + 1..]))
}

#[cfg(test)]
mod tests {
    use super::strip_formatting_to_plain_text;

    #[test]
    fn strips_markdown_blocks_and_inline_formatting_preserving_fenced_code() {
        let md = "\
# 标题一
> [!NOTE] **重要提示**：查看 [官网](https://example.com) 与 `pkg-ctl` 语法

- [x] 完成 `Docker` ~~旧配置~~ *检查*
- ![架构图](notestation://img/1)

| 栏目 | 值 |
| --- | --- |
| **状态** | `OK` |

---

```ini
# comment in code
Environment=\"HTTP_PROXY=http://127.0.0.1:7890\"
```";
        let expected = "\
标题一
重要提示：查看 官网 与 pkg-ctl 语法

完成 Docker 旧配置 检查
架构图

栏目\t值
状态\tOK

# comment in code
Environment=\"HTTP_PROXY=http://127.0.0.1:7890\"";
        assert_eq!(strip_formatting_to_plain_text(md), expected);
    }

    #[test]
    fn strips_html_tags_and_entities() {
        let html = "<p>Hello&nbsp;<strong>World</strong> &amp; &lt;Rust&gt;<br/>Line 2</p>";
        assert_eq!(
            strip_formatting_to_plain_text(html),
            "Hello World & <Rust>\nLine 2"
        );
    }

    #[test]
    fn preserves_plain_text_unchanged() {
        let text = "sudo synosystemctl restart pkgctl-ContainerManager\nline 2";
        assert_eq!(strip_formatting_to_plain_text(text), text);
    }

    #[test]
    fn normalizes_crlf_and_skips_leading_or_trailing_blanks() {
        let text = "\r\n\r\n第一行\r\n\r\n\r\n第二行\r\n\r\n";
        assert_eq!(strip_formatting_to_plain_text(text), "第一行\n\n第二行");
    }
}
