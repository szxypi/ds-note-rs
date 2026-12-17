//! Streaming parser and canonical serializer for [`crate::html::HtmlDocument`].

use crate::html::{HtmlDocument, HtmlElement, HtmlNode, is_void_tag};
use std::fmt::Write as _;

/// Maximum HTML element nesting depth retained during parsing.
pub const MAX_HTML_DEPTH: usize = 256;

/// Parses Note Station HTML into a lossless [`HtmlDocument`] AST.
///
/// # Examples
///
/// ```
/// use ds_core::html::{parse_html, serialize_html};
///
/// let raw = r#"<div><input class="syno-notestation-editor-checkbox syno-notestation-editor-checkbox-checked" type="image" /> Done</div>"#;
/// let doc = parse_html(raw);
/// let out = serialize_html(&doc);
/// assert!(out.contains("syno-notestation-editor-checkbox-checked"));
/// assert!(out.contains("Done"));
/// ```
#[must_use]
pub fn parse_html(input: &str) -> HtmlDocument {
    let mut stack: Vec<HtmlElement> = vec![HtmlElement::new("__root__")];
    let bytes = input.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'<' {
            if input[i..].starts_with("<!--") {
                if let Some(rel) = memchr::memmem::find(&bytes[i + 4..], b"-->") {
                    let comment = input[i + 4..i + 4 + rel].to_owned();
                    push_node(&mut stack, HtmlNode::Comment(comment));
                    i += 4 + rel + 3;
                } else {
                    break;
                }
                continue;
            }
            let Some(gt_rel) = find_tag_end(&input[i + 1..]) else {
                push_text(&mut stack, &input[i..]);
                break;
            };
            let inner = input[i + 1..i + 1 + gt_rel].trim();
            i += 1 + gt_rel + 1;
            if inner.is_empty() || inner.starts_with('!') || inner.starts_with('?') {
                continue;
            }
            if let Some(closing) = inner.strip_prefix('/') {
                let tag = closing.trim().to_ascii_lowercase();
                if let Some(pos) = stack
                    .iter()
                    .rposition(|el| el.tag == tag && el.tag != "__root__")
                {
                    while stack.len() > pos {
                        if let Some(finished) = stack.pop() {
                            push_node(&mut stack, HtmlNode::Element(finished));
                        }
                    }
                }
                continue;
            }
            let (mut elem, raw_self_closing) = parse_open_tag(inner);
            let void = is_void_tag(&elem.tag);
            elem.self_closing = raw_self_closing || void;
            if elem.self_closing {
                push_node(&mut stack, HtmlNode::Element(elem));
            } else if elem.tag == "script" || elem.tag == "style" {
                let close_pat = format!("</{}", elem.tag);
                if let Some(end_idx) = find_ascii_case_insensitive(&input[i..], &close_pat) {
                    let raw_body = &input[i..i + end_idx];
                    if !raw_body.is_empty() {
                        elem.children.push(HtmlNode::Text(raw_body.to_owned()));
                    }
                    i += end_idx;
                    if let Some(close_gt) = memchr::memchr(b'>', &bytes[i..]) {
                        i += close_gt + 1;
                    } else {
                        i = input.len();
                    }
                } else {
                    let raw_body = &input[i..];
                    if !raw_body.is_empty() {
                        elem.children.push(HtmlNode::Text(raw_body.to_owned()));
                    }
                    i = input.len();
                }
                push_node(&mut stack, HtmlNode::Element(elem));
            } else if stack.len() > MAX_HTML_DEPTH {
                // Flatten nodes beyond MAX_HTML_DEPTH to bound parser/serializer stack usage.
                push_node(&mut stack, HtmlNode::Element(elem));
            } else {
                stack.push(elem);
            }
        } else {
            let next_lt = memchr::memchr(b'<', &bytes[i..]).unwrap_or(bytes.len() - i);
            push_text(&mut stack, &input[i..i + next_lt]);
            i += next_lt;
        }
    }

    while stack.len() > 1 {
        if let Some(finished) = stack.pop() {
            push_node(&mut stack, HtmlNode::Element(finished));
        }
    }
    HtmlDocument {
        nodes: stack.pop().map(|r| r.children).unwrap_or_default(),
    }
}

/// Serializes an [`HtmlDocument`] back to canonical HTML.
#[must_use]
pub fn serialize_html(doc: &HtmlDocument) -> String {
    let mut out = String::new();
    for node in &doc.nodes {
        serialize_node(node, &mut out);
    }
    out
}

fn serialize_node(node: &HtmlNode, out: &mut String) {
    match node {
        HtmlNode::Text(text) => push_escaped_text(text, out),
        HtmlNode::Comment(comment) => {
            out.push_str("<!--");
            let trimmed = comment.trim_start_matches('>');
            let mut prev_dash = false;
            for ch in trimmed.chars() {
                if ch == '-' && prev_dash {
                    out.push(' ');
                }
                out.push(ch);
                prev_dash = ch == '-';
            }
            if out.ends_with('-') {
                out.push(' ');
            }
            out.push_str("-->");
        }
        HtmlNode::Element(el) => {
            let _ = write!(out, "<{}", el.tag);
            for (k, v) in &el.attrs {
                out.push(' ');
                out.push_str(k);
                out.push_str("=\"");
                push_escaped_attr(v, out);
                out.push('"');
            }
            if el.self_closing && el.children.is_empty() {
                out.push_str(" />");
            } else {
                out.push('>');
                for child in &el.children {
                    serialize_node(child, out);
                }
                let _ = write!(out, "</{}>", el.tag);
            }
        }
    }
}

fn push_node(stack: &mut [HtmlElement], node: HtmlNode) {
    if let Some(top) = stack.last_mut() {
        top.children.push(node);
    }
}

fn push_text(stack: &mut [HtmlElement], raw: &str) {
    if raw.is_empty() {
        return;
    }
    let decoded = decode_entities(raw);
    if !decoded.is_empty() {
        push_node(stack, HtmlNode::Text(decoded));
    }
}

fn find_tag_end(s: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    let mut after_eq = false;
    for (idx, b) in s.bytes().enumerate() {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            continue;
        }
        match b {
            b'=' => after_eq = true,
            b'"' | b'\'' if after_eq => {
                quote = Some(b);
                after_eq = false;
            }
            b'>' => return Some(idx),
            c if c.is_ascii_whitespace() => {}
            _ => after_eq = false,
        }
    }
    None
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    if nb.is_empty() || nb.len() > hb.len() {
        return None;
    }
    let first_lower = nb[0].to_ascii_lowercase();
    let first_upper = nb[0].to_ascii_uppercase();
    let mut pos = 0;
    let limit = hb.len() - nb.len();
    while pos <= limit {
        let rel = if first_lower == first_upper {
            memchr::memchr(first_lower, &hb[pos..=limit])?
        } else {
            memchr::memchr2(first_lower, first_upper, &hb[pos..=limit])?
        };
        let idx = pos + rel;
        if hb[idx..idx + nb.len()].eq_ignore_ascii_case(nb) {
            return Some(idx);
        }
        pos = idx + 1;
    }
    None
}

fn parse_open_tag(inner: &str) -> (HtmlElement, bool) {
    let mut s = inner.trim();
    let self_closing = s.ends_with('/');
    if self_closing {
        s = s[..s.len() - 1].trim_end();
    }
    let name_end = s
        .find(|c: char| c.is_ascii_whitespace() || c == '/')
        .unwrap_or(s.len());
    let tag = s[..name_end].to_ascii_lowercase();
    let mut attrs = Vec::new();
    let mut rest = s[name_end..].trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '/');

    while !rest.is_empty() {
        let key_end = rest
            .find(|c: char| c == '=' || c.is_ascii_whitespace() || c == '/')
            .unwrap_or(rest.len());
        let key = rest[..key_end].to_ascii_lowercase();
        rest = rest[key_end..].trim_start();
        if let Some(after_eq) = rest.strip_prefix('=') {
            rest = after_eq.trim_start();
            let (val, next_rest) =
                if let Some(q) = rest.chars().next().filter(|&c| c == '"' || c == '\'') {
                    let after_open = &rest[1..];
                    if let Some(end_q) = after_open.find(q) {
                        (&after_open[..end_q], after_open[end_q + 1..].trim_start())
                    } else {
                        (after_open, "")
                    }
                } else {
                    let end_v = rest
                        .find(|c: char| c.is_ascii_whitespace())
                        .unwrap_or(rest.len());
                    (&rest[..end_v], rest[end_v..].trim_start())
                };
            if !key.is_empty() {
                attrs.push((key, decode_entities(val)));
            }
            rest = next_rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '/');
        } else {
            if !key.is_empty() {
                attrs.push((key, String::new()));
            }
            rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '/');
        }
    }

    (
        HtmlElement {
            tag,
            attrs,
            children: Vec::new(),
            self_closing,
        },
        self_closing,
    )
}

fn decode_entities(input: &str) -> String {
    let bytes = input.as_bytes();
    let Some(first_amp) = memchr::memchr(b'&', bytes) else {
        return input.to_owned();
    };
    let mut out = String::with_capacity(input.len());
    out.push_str(&input[..first_amp]);
    let mut i = first_amp;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            let rest = &input[i..];
            if let Some(semi) = rest.as_bytes().iter().take(16).position(|&b| b == b';') {
                let ent = &rest[1..semi];
                let decoded = if let Some(ch) = crate::html_entities::decode_named_entity(ent) {
                    Some(ch)
                } else if ent.starts_with("#x") || ent.starts_with("#X") {
                    u32::from_str_radix(&ent[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                } else if let Some(dec) = ent.strip_prefix('#') {
                    dec.parse::<u32>().ok().and_then(char::from_u32)
                } else {
                    None
                };
                if let Some(ch) = decoded {
                    out.push(ch);
                    i += semi + 1;
                    continue;
                }
            }
            out.push('&');
            i += 1;
        } else if let Some(rel) = memchr::memchr(b'&', &bytes[i..]) {
            out.push_str(&input[i..i + rel]);
            i += rel;
        } else {
            out.push_str(&input[i..]);
            break;
        }
    }
    out
}

fn push_escaped_text(text: &str, out: &mut String) {
    let bytes = text.as_bytes();
    let mut start = 0;
    while let Some(rel) = memchr::memchr3(b'&', b'<', b'>', &bytes[start..]) {
        let pos = start + rel;
        if pos > start {
            out.push_str(&text[start..pos]);
        }
        match bytes[pos] {
            b'&' => out.push_str("&amp;"),
            b'<' => out.push_str("&lt;"),
            _ => out.push_str("&gt;"),
        }
        start = pos + 1;
    }
    if start < bytes.len() {
        out.push_str(&text[start..]);
    }
}

#[inline]
fn next_escapable_attr_byte(bytes: &[u8]) -> Option<usize> {
    let a = memchr::memchr3(b'&', b'<', b'>', bytes);
    let prefix = match a {
        Some(idx) => &bytes[..idx],
        None => bytes,
    };
    memchr::memchr(b'"', prefix).or(a)
}

fn push_escaped_attr(val: &str, out: &mut String) {
    let bytes = val.as_bytes();
    let mut start = 0;
    while let Some(rel) = next_escapable_attr_byte(&bytes[start..]) {
        let pos = start + rel;
        if pos > start {
            out.push_str(&val[start..pos]);
        }
        match bytes[pos] {
            b'&' => out.push_str("&amp;"),
            b'<' => out.push_str("&lt;"),
            b'>' => out.push_str("&gt;"),
            _ => out.push_str("&quot;"),
        }
        start = pos + 1;
    }
    if start < bytes.len() {
        out.push_str(&val[start..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_html5_named_entities_without_double_escaping() {
        let html = "<p>&ldquo;Hello&rdquo; &mdash; &copy; 2026 &amp; &alpha;</p>";
        let doc = parse_html(html);
        let serialized = serialize_html(&doc);
        assert!(serialized.contains("\u{201c}Hello\u{201d}"));
        assert!(serialized.contains("\u{2014}"));
        assert!(serialized.contains("\u{00a9}"));
        assert!(serialized.contains("\u{03b1}"));
        assert!(!serialized.contains("&amp;ldquo;"));
    }

    #[test]
    fn fast_paths_preserve_comments_scripts_and_escaping() {
        let html = concat!(
            "<!-- comment with -->",
            "<!-- plain comment -->",
            "<script>if (a < b && c > d) {}</SCRIPT>",
            "<div data-plain=\"simple\" data-quoted=\"a&quot;b&lt;c&gt;d&amp;e\">",
            "plain text without entities then &amp; &lt;tag&gt;",
            "</div>",
        );
        let doc = parse_html(html);
        let out = serialize_html(&doc);
        assert!(out.contains("<!-- comment with -->"));
        assert!(out.contains("<!-- plain comment -->"));
        assert!(out.contains("<script>if (a &lt; b &amp;&amp; c &gt; d) {}</script>"));
        assert!(out.contains(r#"data-plain="simple""#));
        assert!(out.contains(r#"data-quoted="a&quot;b&lt;c&gt;d&amp;e""#));
        assert!(out.contains("plain text without entities then &amp; &lt;tag&gt;"));
    }

    #[test]
    fn deeply_nested_html_parses_sanitizes_and_drops_without_stack_overflow() {
        let deep = format!("{}leaf{}", "<div>".repeat(10_000), "</div>".repeat(10_000));
        let doc = parse_html(&deep);
        let clean = crate::html::sanitize_html_doc(&doc);
        let html = serialize_html(&clean);
        assert!(html.contains("leaf"));
        drop(clean);
        drop(doc);
    }

    #[test]
    fn comment_serialization_neutralizes_double_dash_breakouts() {
        let mut doc = HtmlDocument::default();
        doc.nodes.push(HtmlNode::Comment("ok---->><script>alert(1)</script>--!>".into()));
        let out = serialize_html(&doc);
        let inner = out.strip_prefix("<!--").and_then(|s| s.strip_suffix("-->")).unwrap();
        assert!(!inner.contains("--"), "comment contained double dash: {out}");
    }
}
