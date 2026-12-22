//! Zero-alloc attribute parsing, CSS inline style extraction, and fast `memchr` entity decoding.

use crate::rich_html_write::is_safe_link_url;
use crate::rich_model::{BlockAlign, InlineStyle};

/// Finds the closing `>` of an HTML tag starting after `<`, respecting quoted attributes.
pub(crate) fn find_tag_end(bytes: &[u8]) -> Option<usize> {
    let gt = memchr::memchr(b'>', bytes)?;
    let prefix = &bytes[..gt];
    if memchr::memchr2(b'"', b'\'', prefix).is_none() {
        return Some(gt);
    }
    let mut quote: Option<u8> = None;
    for (idx, &b) in bytes.iter().enumerate() {
        match (quote, b) {
            (None, b'"' | b'\'') => quote = Some(b),
            (Some(q), c) if q == c => quote = None,
            (None, b'>') => return Some(idx),
            _ => {}
        }
    }
    None
}

/// Finds `</script` or `</style` case-insensitively and returns the offset past `>`.
pub(crate) fn skip_raw_text_element(bytes: &[u8], close_tag: &[u8]) -> usize {
    let mut i = 0usize;
    while i < bytes.len() {
        let Some(rel) = memchr::memchr(b'<', &bytes[i..]) else {
            return bytes.len();
        };
        let pos = i + rel;
        if pos + close_tag.len() <= bytes.len()
            && bytes[pos..pos + close_tag.len()].eq_ignore_ascii_case(close_tag)
            && let Some(gt) = memchr::memchr(b'>', &bytes[pos..])
        {
            return pos + gt + 1;
        }
        i = pos + 1;
    }
    bytes.len()
}

/// Decodes HTML entities into `out` using a `memchr` fast path when no `&` is present.
pub(crate) fn decode_entities_into(raw: &str, nbsp_to_space: bool, out: &mut String) {
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let Some(rel) = memchr::memchr(b'&', &bytes[i..]) else {
            if i < raw.len() {
                out.push_str(&raw[i..]);
            }
            break;
        };
        if rel > 0 {
            out.push_str(&raw[i..i + rel]);
        }
        let amp = i + rel;
        let rest = &raw[amp..];
        if let Some(semi) = rest.as_bytes().iter().take(16).position(|&b| b == b';')
            && let Some(ch) = decode_entity_body(&rest[1..semi], nbsp_to_space)
        {
            out.push(ch);
            i = amp + semi + 1;
            continue;
        }
        out.push('&');
        i = amp + 1;
    }
}

fn decode_entity_body(ent: &str, nbsp_to_space: bool) -> Option<char> {
    match ent {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some(if nbsp_to_space { ' ' } else { '\u{00a0}' }),
        "ldquo" => Some('\u{201c}'),
        "rdquo" => Some('\u{201d}'),
        "lsquo" => Some('\u{2018}'),
        "rsquo" => Some('\u{2019}'),
        "ndash" => Some('\u{2013}'),
        "mdash" => Some('\u{2014}'),
        "hellip" => Some('\u{2026}'),
        "copy" => Some('\u{00a9}'),
        "reg" => Some('\u{00ae}'),
        "trade" => Some('\u{2122}'),
        _ if ent.starts_with("#x") || ent.starts_with("#X") => {
            u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32)
        }
        _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
        _ => None,
    }
}

/// Extracted tag attributes needed by the block/inline scanner without heap-allocating an attr `Vec`.
#[derive(Default)]
pub(crate) struct TagAttrs<'a> {
    pub class: Option<&'a str>,
    pub style: Option<&'a str>,
    pub href: Option<&'a str>,
    pub ref_attr: Option<&'a str>,
    pub pdf_ref: Option<&'a str>,
    pub type_attr: Option<&'a str>,
    pub title: Option<&'a str>,
    pub alt: Option<&'a str>,
    pub width: Option<&'a str>,
    pub align: Option<&'a str>,
    pub has_checked: bool,
}

impl<'a> TagAttrs<'a> {
    pub fn parse(mut rest: &'a str) -> Self {
        let mut out = Self::default();
        while !rest.is_empty() {
            rest = rest.trim_start();
            if rest.is_empty() {
                break;
            }
            let key_end = rest
                .find(|c: char| c == '=' || c.is_ascii_whitespace())
                .unwrap_or(rest.len());
            let key = &rest[..key_end];
            rest = rest[key_end..].trim_start();
            let val = if let Some(after_eq) = rest.strip_prefix('=') {
                rest = after_eq.trim_start();
                if let Some(q) = rest.chars().next().filter(|&c| c == '"' || c == '\'') {
                    let after_open = &rest[1..];
                    if let Some(end_q) = after_open.find(q) {
                        rest = &after_open[end_q + 1..];
                        &after_open[..end_q]
                    } else {
                        rest = "";
                        after_open
                    }
                } else {
                    let end_v = rest.find(|c: char| c.is_ascii_whitespace()).unwrap_or(rest.len());
                    let v = &rest[..end_v];
                    rest = &rest[end_v..];
                    v
                }
            } else {
                ""
            };
            if key.eq_ignore_ascii_case("class") {
                out.class = Some(val);
            } else if key.eq_ignore_ascii_case("style") {
                out.style = Some(val);
            } else if key.eq_ignore_ascii_case("href") {
                out.href = Some(val);
            } else if key.eq_ignore_ascii_case("ref") {
                out.ref_attr = Some(val);
            } else if key.eq_ignore_ascii_case("pdf_ref") {
                out.pdf_ref = Some(val);
            } else if key.eq_ignore_ascii_case("type") {
                out.type_attr = Some(val);
            } else if key.eq_ignore_ascii_case("title") {
                out.title = Some(val);
            } else if key.eq_ignore_ascii_case("alt") {
                out.alt = Some(val);
            } else if key.eq_ignore_ascii_case("width") {
                out.width = Some(val);
            } else if key.eq_ignore_ascii_case("align") {
                out.align = Some(val);
            } else if key.eq_ignore_ascii_case("checked") {
                out.has_checked = true;
            }
        }
        out
    }

    pub fn has_class(&self, cls: &str) -> bool {
        self.class
            .is_some_and(|c| c.split_whitespace().any(|tok| tok == cls))
    }

    pub fn decode_str(raw: &str) -> String {
        if memchr::memchr(b'&', raw.as_bytes()).is_none() {
            raw.to_owned()
        } else {
            let mut s = String::with_capacity(raw.len());
            decode_entities_into(raw, false, &mut s);
            s
        }
    }
}

pub(crate) fn apply_css_inline_props(css: &str, style: &mut InlineStyle) {
    for decl in css.split(';') {
        let Some((k, v)) = decl.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if val.is_empty() {
            continue;
        }
        if key.eq_ignore_ascii_case("color") {
            style.color = Some(TagAttrs::decode_str(val));
        } else if key.eq_ignore_ascii_case("background-color")
            || key.eq_ignore_ascii_case("background")
        {
            style.bg_color = Some(TagAttrs::decode_str(val));
        } else if key.eq_ignore_ascii_case("font-family") {
            style.font_family = Some(TagAttrs::decode_str(val));
        } else if key.eq_ignore_ascii_case("font-size") {
            if let Some(px_val) = val.strip_suffix("px").or_else(|| val.strip_suffix("pt"))
                && let Ok(n) = px_val.trim().parse::<f32>()
            {
                style.font_size = (n.round() as u8).clamp(9, 36);
            }
        } else if key.eq_ignore_ascii_case("font-weight")
            && (val.eq_ignore_ascii_case("bold") || val == "700")
        {
            style.bold = true;
        } else if key.eq_ignore_ascii_case("font-style") && val.eq_ignore_ascii_case("italic") {
            style.italic = true;
        }
    }
}

pub(crate) fn apply_href_attr(href: &str, style: &mut InlineStyle) {
    let decoded = TagAttrs::decode_str(href);
    if is_safe_link_url(&decoded) {
        style.link = Some(decoded);
    }
}

pub(crate) fn detect_align(style: Option<&str>) -> BlockAlign {
    let Some(css) = style else {
        return BlockAlign::Left;
    };
    let lower = css.to_ascii_lowercase();
    if lower.contains("text-align: center") || lower.contains("text-align:center") {
        BlockAlign::Center
    } else if lower.contains("text-align: right") || lower.contains("text-align:right") {
        BlockAlign::Right
    } else {
        BlockAlign::Left
    }
}

pub(crate) fn detect_cell_align(style: Option<&str>, align_attr: Option<&str>) -> Option<BlockAlign> {
    if let Some(css) = style {
        let lower = css.to_ascii_lowercase();
        if lower.contains("text-align: center") || lower.contains("text-align:center") {
            return Some(BlockAlign::Center);
        }
        if lower.contains("text-align: right") || lower.contains("text-align:right") {
            return Some(BlockAlign::Right);
        }
        if lower.contains("text-align: left") || lower.contains("text-align:left") {
            return Some(BlockAlign::Left);
        }
    }
    let raw = align_attr?.trim();
    if raw.eq_ignore_ascii_case("center") {
        Some(BlockAlign::Center)
    } else if raw.eq_ignore_ascii_case("right") {
        Some(BlockAlign::Right)
    } else if raw.eq_ignore_ascii_case("left") {
        Some(BlockAlign::Left)
    } else {
        None
    }
}

pub(crate) fn detect_indent(style: Option<&str>, fallback: u8) -> u8 {
    let Some(css) = style else {
        return fallback;
    };
    let mut found_prop = false;
    let mut best_indent = 0u8;
    for decl in css.split(';') {
        let Some((k, v)) = decl.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        let step_px = if key.eq_ignore_ascii_case("padding-left") {
            30.0f32
        } else if key.eq_ignore_ascii_case("margin-left") {
            24.0f32
        } else {
            continue;
        };
        found_prop = true;
        let num_str = val
            .strip_suffix("px")
            .or_else(|| val.strip_suffix("PX"))
            .unwrap_or(val)
            .trim();
        if let Ok(px) = num_str.parse::<f32>()
            && px >= 20.0
        {
            let level = (((px + step_px * 0.5) / step_px) as u8).clamp(1, 6);
            best_indent = best_indent.max(level);
        }
    }
    if found_prop { best_indent } else { fallback }
}
