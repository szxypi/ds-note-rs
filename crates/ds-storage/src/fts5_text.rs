//! HTML stripping and UTF-8-safe snippet extraction for [`crate::fts5`].

/// Strips HTML tags and decodes basic entities into plain text for FTS5 indexing.
///
/// # Examples
///
/// ```
/// use ds_storage::fts5::strip_html_for_index;
///
/// assert_eq!(strip_html_for_index("<div>Hello &amp; <b>世界</b></div>"), "Hello & 世界");
/// ```
#[must_use]
pub fn strip_html_for_index(html: &str) -> String {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0;
    let mut last_space = true;

    while i < len {
        match bytes[i] {
            b'<' => {
                if !last_space {
                    out.push(' ');
                    last_space = true;
                }
                i += 1;
                while i < len && bytes[i] != b'>' {
                    i += 1;
                }
                if i < len {
                    i += 1;
                }
            }
            b'&' => {
                let rest = &bytes[i..];
                if rest.starts_with(b"&nbsp;") {
                    if !last_space {
                        out.push(' ');
                        last_space = true;
                    }
                    i += 6;
                } else if rest.starts_with(b"&amp;") {
                    out.push('&');
                    last_space = false;
                    i += 5;
                } else if rest.starts_with(b"&lt;") {
                    out.push('<');
                    last_space = false;
                    i += 4;
                } else if rest.starts_with(b"&gt;") {
                    out.push('>');
                    last_space = false;
                    i += 4;
                } else if rest.starts_with(b"&quot;") {
                    out.push('"');
                    last_space = false;
                    i += 6;
                } else if rest.starts_with(b"&#39;") {
                    out.push('\'');
                    last_space = false;
                    i += 5;
                } else {
                    out.push('&');
                    last_space = false;
                    i += 1;
                }
            }
            _ => {
                let mut run_start = i;
                while i < len {
                    let b = bytes[i];
                    if b == b'<' || b == b'&' {
                        break;
                    }
                    if b < 0x80 {
                        if b == b' ' || (0x09..=0x0D).contains(&b) {
                            if run_start < i {
                                out.push_str(&html[run_start..i]);
                                last_space = false;
                            }
                            if !last_space {
                                out.push(' ');
                                last_space = true;
                            }
                            i += 1;
                            run_start = i;
                        } else {
                            i += 1;
                        }
                    } else {
                        let ch = html[i..].chars().next().unwrap_or('\0');
                        if ch.is_whitespace() {
                            if run_start < i {
                                out.push_str(&html[run_start..i]);
                                last_space = false;
                            }
                            if !last_space {
                                out.push(' ');
                                last_space = true;
                            }
                            i += ch.len_utf8();
                            run_start = i;
                        } else {
                            i += ch.len_utf8();
                        }
                    }
                }
                if run_start < i {
                    out.push_str(&html[run_start..i]);
                    last_space = false;
                }
            }
        }
    }

    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn lowercase_term(term: &str) -> String {
    if term.is_ascii() {
        term.to_ascii_lowercase()
    } else {
        term.to_lowercase()
    }
}

/// Extracts a concise plain-text snippet centered around the first matching query term.
///
/// # Examples
///
/// ```
/// use ds_storage::fts5::extract_snippet;
///
/// let snippet = extract_snippet("Synology Note Station 群晖笔记本离线客户端", "笔记", 20);
/// assert!(snippet.contains("笔记"));
/// ```
#[must_use]
pub fn extract_snippet(plain_text: &str, raw_query: &str, max_chars: usize) -> String {
    if max_chars == 0 || plain_text.is_empty() {
        return String::new();
    }
    if plain_text.len() <= max_chars {
        return plain_text.to_owned();
    }

    if plain_text.is_ascii() {
        let first_match = if raw_query.trim().is_empty() {
            None
        } else {
            let lower_text = plain_text.to_ascii_lowercase();
            raw_query
                .split_whitespace()
                .map(|term| term.trim_matches('"'))
                .filter(|term| !term.is_empty())
                .filter_map(|term| lower_text.find(&lowercase_term(term)))
                .min()
        };
        let start = first_match.map_or(0, |idx| idx.saturating_sub(max_chars / 3));
        let end = (start + max_chars).min(plain_text.len());
        let adjusted_start = end.saturating_sub(max_chars);
        let mut snippet = String::with_capacity((end - adjusted_start) + 6);
        if adjusted_start > 0 {
            snippet.push('…');
        }
        snippet.push_str(&plain_text[adjusted_start..end]);
        if end < plain_text.len() {
            snippet.push('…');
        }
        return snippet;
    }

    if plain_text.chars().nth(max_chars).is_none() {
        return plain_text.to_owned();
    }

    if raw_query.trim().is_empty() {
        return plain_text
            .chars()
            .take(max_chars)
            .chain(std::iter::once('…'))
            .collect();
    }

    let mut lower_text = String::with_capacity(plain_text.len());
    let mut char_map: Vec<(usize, usize)> = Vec::with_capacity((plain_text.len() / 2).max(16));
    for (orig_byte, ch) in plain_text.char_indices() {
        char_map.push((lower_text.len(), orig_byte));
        if ch.is_ascii() {
            lower_text.push(ch.to_ascii_lowercase());
        } else {
            for lc in ch.to_lowercase() {
                lower_text.push(lc);
            }
        }
    }

    let first_byte_idx = raw_query
        .split_whitespace()
        .map(|term| term.trim_matches('"'))
        .filter(|term| !term.is_empty())
        .filter_map(|term| lower_text.find(&lowercase_term(term)))
        .min();

    let start_char = match first_byte_idx {
        Some(byte_idx) => {
            let pos = char_map.partition_point(|&(lb, _)| lb <= byte_idx);
            let match_char = pos.saturating_sub(1);
            match_char.saturating_sub(max_chars / 3)
        }
        None => 0,
    };

    let end_char = (start_char + max_chars).min(char_map.len());
    let adjusted_start = end_char.saturating_sub(max_chars);
    let byte_start = char_map[adjusted_start].1;
    let byte_end = char_map
        .get(end_char)
        .map_or(plain_text.len(), |&(_, orig_byte)| orig_byte);
    let mut snippet = String::with_capacity((byte_end - byte_start) + 6);
    if adjusted_start > 0 {
        snippet.push('…');
    }
    snippet.push_str(&plain_text[byte_start..byte_end]);
    if end_char < char_map.len() {
        snippet.push('…');
    }
    snippet
}
