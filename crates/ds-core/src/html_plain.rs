//! Fast single-pass HTML-to-plain-text converter and 120-character brief
//! extractor for Note Station note bodies.
//!
//! Designed for zero-regex, allocation-light scanning (`html_to_plain_text_into`)
//! so [`crate::search_kernel::NoteSearchCorpus`] can reuse scratch buffers across
//! 10,000+ notes.

/// Default maximum character length of a Synology Note Station preview `brief`.
pub const BRIEF_MAX_CHARS: usize = 120;

/// Extracts plain text from Note Station HTML into an existing `out` buffer.
///
/// Collapses consecutive whitespace, strips `<script>`/`<style>` contents,
/// inserts word-separating spaces across block boundaries, and decodes common
/// named and numeric HTML entities.
pub fn html_to_plain_text_into(html: &str, out: &mut String) {
    html_to_plain_text_into_limit(html, out, None);
}

/// Extracts plain text from Note Station HTML into an existing `out` buffer,
/// stopping early once `max_chars` Unicode scalar values have been emitted
/// while preserving trailing-space trimming parity with [`truncate_chars_in_place`].
pub fn html_to_plain_text_into_limit(html: &str, out: &mut String, max_chars: Option<usize>) {
    out.clear();
    if max_chars == Some(0) {
        return;
    }
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut emitted = 0usize;
    let mut last_was_space = true;
    let mut skip_until_close: Option<&'static [u8]> = None;

    'outer: while i < len {
        if let Some(end_tag) = skip_until_close {
            let Some(lt_rel) = memchr::memchr(b'<', &bytes[i..]) else {
                break;
            };
            let lt_pos = i + lt_rel;
            if lt_pos + end_tag.len() <= len
                && bytes[lt_pos..lt_pos + end_tag.len()].eq_ignore_ascii_case(end_tag)
            {
                if let Some(gt) = memchr::memchr(b'>', &bytes[lt_pos..]) {
                    i = lt_pos + gt + 1;
                    skip_until_close = None;
                    continue;
                }
                break;
            }
            i = lt_pos + 1;
            continue;
        }

        match bytes[i] {
            b'<' => {
                if bytes[i..].starts_with(b"<!--") {
                    if let Some(rel) = memchr::memmem::find(&bytes[i + 4..], b"-->") {
                        i += 4 + rel + 3;
                    } else {
                        break;
                    }
                    continue;
                }
                let Some(gt_rel) = memchr::memchr(b'>', &bytes[i..]) else {
                    break;
                };
                let tag_slice = &bytes[i + 1..i + gt_rel];
                let trimmed = trim_ascii_bytes(tag_slice);
                let is_closing = trimmed.starts_with(b"/");
                let name_bytes = extract_tag_name(if is_closing { &trimmed[1..] } else { trimmed });
                if !is_closing {
                    if name_bytes.eq_ignore_ascii_case(b"script") {
                        skip_until_close = Some(b"</script");
                    } else if name_bytes.eq_ignore_ascii_case(b"style") {
                        skip_until_close = Some(b"</style");
                    }
                }
                if is_block_boundary_tag(name_bytes) && !last_was_space {
                    out.push(' ');
                    emitted += 1;
                    last_was_space = true;
                    if max_chars.is_some_and(|limit| emitted >= limit) {
                        break 'outer;
                    }
                }
                i += gt_rel + 1;
            }
            b'&' => {
                if let Some((ch, consumed)) = decode_entity(&html[i..]) {
                    push_normalized_char(ch, out, &mut last_was_space, &mut emitted);
                    i += consumed;
                } else {
                    push_normalized_char('&', out, &mut last_was_space, &mut emitted);
                    i += 1;
                }
                if max_chars.is_some_and(|limit| emitted >= limit) {
                    break 'outer;
                }
            }
            _ => {
                let chunk_end = i + memchr::memchr2(b'<', b'&', &bytes[i..]).unwrap_or(len - i);
                while i < chunk_end {
                    if bytes[i] < 0x80 {
                        if is_ascii_ws(bytes[i]) {
                            if !last_was_space {
                                out.push(' ');
                                emitted += 1;
                                last_was_space = true;
                                if max_chars.is_some_and(|limit| emitted >= limit) {
                                    break 'outer;
                                }
                            }
                            i += 1;
                            while i < chunk_end && bytes[i] < 0x80 && is_ascii_ws(bytes[i]) {
                                i += 1;
                            }
                        } else {
                            let cap = match max_chars {
                                Some(limit) => {
                                    let rem = limit.saturating_sub(emitted);
                                    if rem == 0 {
                                        break 'outer;
                                    }
                                    chunk_end.min(i + rem)
                                }
                                None => chunk_end,
                            };
                            let mut run_end = i + 1;
                            while run_end < cap
                                && bytes[run_end] < 0x80
                                && !is_ascii_ws(bytes[run_end])
                            {
                                run_end += 1;
                            }
                            out.push_str(&html[i..run_end]);
                            emitted += run_end - i;
                            last_was_space = false;
                            i = run_end;
                            if max_chars.is_some_and(|limit| emitted >= limit) {
                                break 'outer;
                            }
                        }
                    } else {
                        let ch = html[i..chunk_end].chars().next().unwrap_or(' ');
                        push_normalized_char(ch, out, &mut last_was_space, &mut emitted);
                        i += ch.len_utf8();
                        if max_chars.is_some_and(|limit| emitted >= limit) {
                            break 'outer;
                        }
                    }
                }
            }
        }
    }

    while out.ends_with(' ') {
        out.pop();
    }
}

/// Converts Note Station HTML into collapsed plain text.
///
/// # Examples
///
/// ```
/// use ds_core::html_plain::html_to_plain_text;
///
/// let text = html_to_plain_text("<div>Hello &amp; <b>world</b></div><p>Line 2</p>");
/// assert_eq!(text, "Hello & world Line 2");
/// ```
#[must_use]
pub fn html_to_plain_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    html_to_plain_text_into(html, &mut out);
    out
}

/// Extracts a plain-text preview brief truncated to at most `max_chars` Unicode
/// scalar values without splitting multi-byte UTF-8 sequences.
///
/// # Examples
///
/// ```
/// use ds_core::html_plain::{BRIEF_MAX_CHARS, extract_brief};
///
/// let brief = extract_brief("<div>Synology&nbsp;Note&nbsp;Station</div>", BRIEF_MAX_CHARS);
/// assert_eq!(brief, "Synology Note Station");
/// assert_eq!(extract_brief("<div>abcdef</div>", 3), "abc");
/// ```
#[must_use]
pub fn extract_brief(html: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut plain = String::with_capacity(max_chars.min(html.len()));
    html_to_plain_text_into_limit(html, &mut plain, Some(max_chars));
    plain
}

/// Extracts a 120-character Note Station brief, returning an empty string when
/// `encrypted` is `true` (matching Note Station sync/storage semantics).
#[must_use]
pub fn extract_note_brief(html: &str, encrypted: bool) -> String {
    if encrypted {
        String::new()
    } else {
        extract_brief(html, BRIEF_MAX_CHARS)
    }
}

/// Truncates `s` in place to at most `max_chars` Unicode characters.
pub fn truncate_chars_in_place(s: &mut String, max_chars: usize) {
    if let Some((idx, _)) = s.char_indices().nth(max_chars) {
        s.truncate(idx);
        while s.ends_with(' ') {
            s.pop();
        }
    }
}

#[inline]
const fn is_ascii_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | 0x0B | 0x0C | b'\r')
}

#[inline]
fn push_normalized_char(
    ch: char,
    out: &mut String,
    last_was_space: &mut bool,
    emitted: &mut usize,
) {
    if ch.is_whitespace() || ch == '\u{00a0}' {
        if !*last_was_space {
            out.push(' ');
            *last_was_space = true;
            *emitted += 1;
        }
    } else {
        out.push(ch);
        *last_was_space = false;
        *emitted += 1;
    }
}

fn trim_ascii_bytes(mut s: &[u8]) -> &[u8] {
    while let Some((&first, rest)) = s.split_first() {
        if first.is_ascii_whitespace() {
            s = rest;
        } else {
            break;
        }
    }
    while let Some((&last, rest)) = s.split_last() {
        if last.is_ascii_whitespace() {
            s = rest;
        } else {
            break;
        }
    }
    s
}

fn extract_tag_name(bytes: &[u8]) -> &[u8] {
    let trimmed = trim_ascii_bytes(bytes);
    let end = trimmed
        .iter()
        .position(|&b| b.is_ascii_whitespace() || b == b'/')
        .unwrap_or(trimmed.len());
    &trimmed[..end]
}

fn is_block_boundary_tag(name: &[u8]) -> bool {
    match name.len() {
        1 => name[0].eq_ignore_ascii_case(&b'p'),
        2 => {
            let lower = [name[0].to_ascii_lowercase(), name[1].to_ascii_lowercase()];
            matches!(
                &lower,
                b"br"
                    | b"hr"
                    | b"li"
                    | b"ul"
                    | b"ol"
                    | b"tr"
                    | b"td"
                    | b"th"
                    | b"h1"
                    | b"h2"
                    | b"h3"
                    | b"h4"
                    | b"h5"
                    | b"h6"
            )
        }
        3 => {
            let lower = [
                name[0].to_ascii_lowercase(),
                name[1].to_ascii_lowercase(),
                name[2].to_ascii_lowercase(),
            ];
            matches!(&lower, b"div" | b"pre")
        }
        6 => name.eq_ignore_ascii_case(b"header") || name.eq_ignore_ascii_case(b"footer"),
        7 => name.eq_ignore_ascii_case(b"section") || name.eq_ignore_ascii_case(b"article"),
        10 => name.eq_ignore_ascii_case(b"blockquote"),
        _ => false,
    }
}

fn decode_entity(slice: &str) -> Option<(char, usize)> {
    let semi = slice.as_bytes().iter().take(16).position(|&b| b == b';')?;
    let entity = &slice[1..semi];
    let ch = if entity == "nbsp" {
        ' '
    } else if let Some(c) = crate::html_entities::decode_named_entity(entity) {
        c
    } else if entity.starts_with("#x") || entity.starts_with("#X") {
        let code = u32::from_str_radix(&entity[2..], 16).ok()?;
        char::from_u32(code)?
    } else {
        let dec = entity.strip_prefix('#')?;
        let code = dec.parse::<u32>().ok()?;
        char::from_u32(code)?
    };
    Some((ch, semi + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_scripts_and_decodes_entities() {
        let html = "<div>Hello<script>alert('x')</script> &lt;World&gt; &ldquo;hi&rdquo;&mdash;&copy; &#x4E2D;&#25991;</div>";
        assert_eq!(
            html_to_plain_text(html),
            "Hello <World> \u{201c}hi\u{201d}\u{2014}\u{00a9} 中文"
        );
    }

    #[test]
    fn truncates_cjk_safely_at_char_boundary() {
        let html = format!("<div>{}</div>", "笔记".repeat(80));
        let brief = extract_brief(&html, BRIEF_MAX_CHARS);
        assert_eq!(brief.chars().count(), 120);
        assert!(extract_note_brief(&html, true).is_empty());
    }

    #[test]
    fn limit_matches_unlimited_plus_truncate_parity() {
        let cases = [
            "",
            "   \t\n\x0B  ",
            "<div>Hello &amp; <b>world</b></div><p>Line 2</p>",
            "<div>   Synology&nbsp;Note&nbsp;Station   </div>",
            "<div>abcd</div><p>efgh</p>",
            "<div>abcd<span>ef</span></div>",
            "<div>abcd&nbsp;ef</div>",
            "<div>ab\u{00a0}cd  \u{3000} ef</div>",
            "<div><script>var x = '<div>ignored</div>';</script><style>.a{}</style>Body <!-- hidden --> text &mdash; 笔记测试</div>",
            "<div><h2>Note 0</h2><p>QuickConnect &amp; NoteStation synology benchmark item #0 with <input class=\"syno-notestation-editor-checkbox\" type=\"image\" /> checklist and <b>rich</b> text.</p></div>",
            "<div>unclosed <!-- comment",
            "<div>unclosed <span",
            "<div>&unknown; &amp; &#x4E2D; &#25991;</div>",
        ];

        for html in cases {
            let full = html_to_plain_text(html);
            let mut unlimited = String::new();
            html_to_plain_text_into_limit(html, &mut unlimited, None);
            assert_eq!(unlimited, full, "unlimited mismatch for {html}");

            for limit in [0usize, 1, 2, 3, 4, 5, 6, 10, 15, 30, 120, 500] {
                let mut expected = full.clone();
                if limit == 0 {
                    expected.clear();
                } else {
                    truncate_chars_in_place(&mut expected, limit);
                }
                let mut limited = String::from("dirty-prefix");
                html_to_plain_text_into_limit(html, &mut limited, Some(limit));
                assert_eq!(limited, expected, "limit={limit} mismatch for {html}");
                assert_eq!(extract_brief(html, limit), expected);
            }
        }
    }
}
