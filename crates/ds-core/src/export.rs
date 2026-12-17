//! Markdown (`.md`) and standalone self-contained HTML exporters.

use crate::crypto::{is_encrypted_attachment_blob, is_salted_ciphertext};
use crate::html::{HtmlElement, HtmlNode, parse_html, sanitize_html_doc, serialize_html};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use chrono::{DateTime, Utc};
use ds_types::{CryptoError, Note};
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// Returns `true` when `mime` is a safe static raster image MIME type (never SVG/HTML).
#[must_use]
pub fn is_safe_raster_image_mime(mime: &str) -> bool {
    matches!(
        mime.trim().to_ascii_lowercase().as_str(),
        "image/png"
            | "image/jpeg"
            | "image/jpg"
            | "image/gif"
            | "image/webp"
            | "image/bmp"
            | "image/x-icon"
            | "image/vnd.microsoft.icon"
            | "image/avif"
    )
}

fn sniff_safe_raster_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(b"BM") {
        Some("image/bmp")
    } else {
        None
    }
}

/// Converts a [`Note`] into clean CommonMark/GFM Markdown with YAML frontmatter.
///
/// Locked encrypted notes emit a placeholder warning rather than raw ciphertext.
///
/// # Examples
///
/// ```
/// use ds_core::export::note_to_markdown;
/// use ds_types::{Note, ObjectId, OwnerInfo, PermissionLevel};
/// use std::collections::BTreeMap;
///
/// let note = Note {
///     object_id: ObjectId::from("n1"),
///     remote_object_id: None,
///     parent_id: ObjectId::from("nb1"),
///     title: "Meeting".into(),
///     brief: String::new(),
///     content: r#"<h1>Agenda</h1><div><input class="syno-notestation-editor-checkbox syno-notestation-editor-checkbox-checked" type="image" /> Review</div>"#.into(),
///     thumb: None, thumb_path: None, thumb_url: None, source_url: None,
///     latitude: None, longitude: None, location: None,
///     owner: OwnerInfo::default(), commit_msg: None, acl: None,
///     perm: PermissionLevel::Rw, ver: "1".into(), mtime: 1700000000, ctime: 1700000000,
///     recycle: false, encrypt: false, token: None, individual_joined: false,
///     individual_shared: false, archive: false, empty: false,
///     tags: vec!["work".into()], attachments: BTreeMap::new(),
/// };
/// let md = note_to_markdown(&note);
/// assert!(md.starts_with("---\n"));
/// assert!(md.contains("# Agenda"));
/// assert!(md.contains("- [x] Review"));
/// ```
#[must_use]
pub fn note_to_markdown(note: &Note) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "---");
    let _ = writeln!(out, "title: \"{}\"", escape_yaml_str(&note.title));
    let _ = writeln!(out, "created: \"{}\"", format_epoch_iso(note.ctime));
    let _ = writeln!(out, "updated: \"{}\"", format_epoch_iso(note.mtime));
    if !note.tags.is_empty() {
        let quoted_tags: Vec<String> = note
            .tags
            .iter()
            .map(|t| format!("\"{}\"", escape_yaml_str(t)))
            .collect();
        let _ = writeln!(out, "tags: [{}]", quoted_tags.join(", "));
    }
    let _ = writeln!(out, "---\n");
    let safe_heading_title = sanitize_md_heading(&note.title);
    let _ = writeln!(out, "# {safe_heading_title}\n");
    if is_locked_note(note) {
        out.push_str("> [Encrypted note: unlock before exporting]\n");
        return out;
    }
    let doc = sanitize_html_doc(&parse_html(&note.content));
    render_md_nodes(&doc.nodes, &mut out, 0);
    while out.ends_with("\n\n\n") {
        out.pop();
    }
    out
}

/// Converts an unlocked [`Note`] into Markdown, returning an error if the note is still encrypted.
///
/// # Errors
/// Returns [`CryptoError::Internal`] if `note.encrypt` is `true` or `content` is encrypted ciphertext.
pub fn try_note_to_markdown(note: &Note) -> Result<String, CryptoError> {
    if is_locked_note(note) {
        return Err(CryptoError::Internal(
            "encrypted note must be unlocked before exporting".to_owned(),
        ));
    }
    Ok(note_to_markdown(note))
}

/// Converts Note Station HTML body into clean CommonMark/GFM Markdown without YAML frontmatter.
#[must_use]
pub fn html_to_markdown(html: &str) -> String {
    let doc = sanitize_html_doc(&parse_html(html));
    let mut out = String::new();
    render_md_nodes(&doc.nodes, &mut out, 0);
    out.trim_matches('\n').to_owned()
}

/// Exports a [`Note`] to a standalone self-contained HTML5 document.
///
/// Any `embedded_blobs` keyed by `img[ref]` (`(mime_type, bytes)`) are inlined as
/// `data:<mime>;base64,...` URIs so the exported file opens offline without external assets.
/// Locked encrypted notes emit a placeholder warning instead of raw ciphertext.
#[must_use]
pub fn note_to_standalone_html(
    note: &Note,
    embedded_blobs: &BTreeMap<String, (String, Vec<u8>)>,
) -> String {
    render_standalone_html(note, embedded_blobs, false)
}

/// Exports a [`Note`] to a print-ready standalone HTML5 document with an automatic `window.print()` trigger.
#[must_use]
pub fn note_to_printable_html(
    note: &Note,
    embedded_blobs: &BTreeMap<String, (String, Vec<u8>)>,
) -> String {
    render_standalone_html(note, embedded_blobs, true)
}

fn render_standalone_html(
    note: &Note,
    embedded_blobs: &BTreeMap<String, (String, Vec<u8>)>,
    auto_print: bool,
) -> String {
    let body = if is_locked_note(note) {
        "<p class=\"encrypted-warning\">Encrypted note: unlock before exporting.</p>".to_owned()
    } else {
        let mut doc = sanitize_html_doc(&parse_html(&note.content));
        inline_images_and_checkboxes(&mut doc.nodes, embedded_blobs);
        serialize_html(&doc)
    };
    let mtime_iso = format_epoch_iso(note.mtime);
    let ctime_iso = format_epoch_iso(note.ctime);
    let tags_html = if note.tags.is_empty() {
        String::new()
    } else {
        format!(
            "<div class=\"meta-tags\">Tags: {}</div>",
            escape_html_text(&note.tags.join(", "))
        )
    };
    let csp = if auto_print {
        "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src data: https: http:; style-src 'unsafe-inline'; script-src 'unsafe-inline';\" />"
    } else {
        "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src data: https: http:; style-src 'unsafe-inline';\" />"
    };
    let print_script = if auto_print {
        "<script>window.print();</script>"
    } else {
        ""
    };

    format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\" />\n{csp}\n<title>{title}</title>\n<style>\nbody {{ font-family: system-ui, -apple-system, sans-serif; max-width: 820px; margin: 2rem auto; padding: 0 1rem; color: #1e293b; line-height: 1.6; }}\nheader {{ border-bottom: 1px solid #e2e8f0; margin-bottom: 1.5rem; padding-bottom: 0.75rem; }}\n.meta {{ color: #64748b; font-size: 0.875rem; }}\npre {{ background: #f8fafc; border: 1px solid #e2e8f0; padding: 0.75rem; border-radius: 6px; overflow-x: auto; }}\ntable {{ border-collapse: collapse; width: 100%; margin: 1rem 0; }}\nth, td {{ border: 1px solid #cbd5e1; padding: 0.4rem 0.6rem; }}\n</style>\n</head>\n<body>\n<header>\n<h1>{title}</h1>\n<div class=\"meta\">Created: {ctime_iso} | Updated: {mtime_iso}</div>\n{tags_html}\n</header>\n<main>\n{body}\n</main>\n{print_script}\n</body>\n</html>\n",
        title = escape_html_text(&note.title)
    )
}

/// Exports an unlocked [`Note`] to standalone HTML5, returning an error if still encrypted.
///
/// # Errors
/// Returns [`CryptoError::Internal`] if `note.encrypt` is `true` or `content` is encrypted ciphertext.
pub fn try_note_to_standalone_html(
    note: &Note,
    embedded_blobs: &BTreeMap<String, (String, Vec<u8>)>,
) -> Result<String, CryptoError> {
    if is_locked_note(note) {
        return Err(CryptoError::Internal(
            "encrypted note must be unlocked before exporting".to_owned(),
        ));
    }
    Ok(note_to_standalone_html(note, embedded_blobs))
}

fn is_locked_note(note: &Note) -> bool {
    note.encrypt || is_salted_ciphertext(&note.content)
}

fn escape_yaml_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{0085}' => out.push_str("\\N"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if c.is_ascii_control() => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

fn sanitize_md_heading(s: &str) -> String {
    s.chars()
        .map(|c| if matches!(c, '\r' | '\n') { ' ' } else { c })
        .collect()
}

fn inline_images_and_checkboxes(
    nodes: &mut [HtmlNode],
    embedded_blobs: &BTreeMap<String, (String, Vec<u8>)>,
) {
    for node in nodes {
        if let HtmlNode::Element(el) = node {
            if let Some(ref_id) = el.syno_image_ref().map(ToOwned::to_owned)
                && let Some((mime, bytes)) = embedded_blobs.get(&ref_id)
                && !is_encrypted_attachment_blob(bytes)
            {
                let safe_mime = if is_safe_raster_image_mime(mime) {
                    Some(mime.trim().to_ascii_lowercase())
                } else {
                    sniff_safe_raster_mime(bytes).map(str::to_owned)
                };
                if let Some(valid_mime) = safe_mime {
                    let data_uri = format!("data:{valid_mime};base64,{}", B64.encode(bytes));
                    el.set_attr("src", data_uri);
                }
            }
            if el.is_syno_checkbox() {
                let checked = el.is_checked();
                el.tag = "input".to_owned();
                el.set_attr("type", "checkbox");
                if checked {
                    el.set_attr("checked", "checked");
                }
                el.set_attr("disabled", "disabled");
            }
            inline_images_and_checkboxes(&mut el.children, embedded_blobs);
        }
    }
}

fn render_md_nodes(nodes: &[HtmlNode], out: &mut String, list_depth: usize) {
    let mut after_checkbox = false;
    for node in nodes {
        match node {
            HtmlNode::Text(t) => {
                let slice = if after_checkbox {
                    after_checkbox = false;
                    t.trim_start_matches([' ', '\u{00a0}'])
                } else {
                    t.as_str()
                };
                push_md_escaped_text(slice, out);
            }
            HtmlNode::Comment(_) => {}
            HtmlNode::Element(el) => {
                after_checkbox = el.is_syno_checkbox();
                render_md_element(el, out, list_depth);
            }
        }
    }
}

fn push_md_escaped_text(text: &str, out: &mut String) {
    for ch in text.chars() {
        match ch {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

fn max_backtick_run(s: &str) -> usize {
    let mut best = 0usize;
    let mut cur = 0usize;
    for b in s.bytes() {
        if b == b'`' {
            cur += 1;
            if cur > best {
                best = cur;
            }
        } else {
            cur = 0;
        }
    }
    best
}

fn escape_md_link_label(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    for ch in label.chars() {
        match ch {
            '[' | ']' => {
                out.push('\\');
                out.push(ch);
            }
            '\r' | '\n' => out.push(' '),
            _ => out.push(ch),
        }
    }
    out
}

fn sanitize_md_link_url(url: &str) -> String {
    let mut out = String::with_capacity(url.len());
    for ch in url.trim().chars() {
        if ch.is_control() || ch.is_whitespace() {
            continue;
        }
        match ch {
            '(' => out.push_str("%28"),
            ')' => out.push_str("%29"),
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            _ => out.push(ch),
        }
    }
    out
}

fn render_md_element(el: &HtmlElement, out: &mut String, list_depth: usize) {
    if el.is_syno_checkbox() {
        out.push_str(if el.is_checked() { "- [x] " } else { "- [ ] " });
        return;
    }
    match el.tag.as_str() {
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let level = el.tag[1..].parse::<usize>().unwrap_or(1);
            ensure_newline(out);
            out.push_str(&"#".repeat(level));
            out.push(' ');
            render_md_nodes(&el.children, out, list_depth);
            out.push_str("\n\n");
        }
        "p" | "div" => {
            ensure_newline(out);
            render_md_nodes(&el.children, out, list_depth);
            ensure_newline(out);
        }
        "br" => out.push('\n'),
        "hr" => {
            ensure_newline(out);
            out.push_str("---\n\n");
        }
        "strong" | "b" => {
            out.push_str("**");
            render_md_nodes(&el.children, out, list_depth);
            out.push_str("**");
        }
        "em" | "i" => {
            out.push('*');
            render_md_nodes(&el.children, out, list_depth);
            out.push('*');
        }
        "del" | "s" | "strike" => {
            out.push_str("~~");
            render_md_nodes(&el.children, out, list_depth);
            out.push_str("~~");
        }
        "code" => {
            let mut inner = String::new();
            render_plain_children(&el.children, &mut inner);
            let ticks = max_backtick_run(&inner) + 1;
            for _ in 0..ticks {
                out.push('`');
            }
            if inner.starts_with('`') || inner.ends_with('`') {
                out.push(' ');
                out.push_str(&inner);
                out.push(' ');
            } else {
                out.push_str(&inner);
            }
            for _ in 0..ticks {
                out.push('`');
            }
        }
        "pre" => {
            ensure_newline(out);
            let mut inner = String::new();
            render_plain_children(&el.children, &mut inner);
            let fence_len = max_backtick_run(&inner).max(2) + 1;
            let fence = "`".repeat(fence_len);
            let _ = writeln!(out, "{fence}");
            out.push_str(&inner);
            ensure_newline(out);
            let _ = writeln!(out, "{fence}\n");
        }
        "blockquote" => {
            ensure_newline(out);
            let mut inner = String::new();
            render_md_nodes(&el.children, &mut inner, list_depth);
            for line in inner.lines() {
                let _ = writeln!(out, "> {line}");
            }
            out.push('\n');
        }
        "ul" | "ol" => {
            ensure_newline(out);
            let ordered = el.tag == "ol";
            let mut idx = 1usize;
            for child in &el.children {
                if let HtmlNode::Element(li) = child
                    && li.tag == "li"
                {
                    let indent = "  ".repeat(list_depth);
                    if ordered {
                        let _ = write!(out, "{indent}{idx}. ");
                        idx += 1;
                    } else {
                        let _ = write!(out, "{indent}- ");
                    }
                    render_md_nodes(&li.children, out, list_depth + 1);
                    ensure_newline(out);
                }
            }
            out.push('\n');
        }
        "a" => {
            let href = sanitize_md_link_url(el.attr("href").unwrap_or(""));
            let mut label = String::new();
            render_md_nodes(&el.children, &mut label, list_depth);
            let escaped_label = escape_md_link_label(&label);
            let _ = write!(out, "[{escaped_label}]({href})");
        }
        "img" => {
            let alt = escape_md_link_label(el.attr("alt").unwrap_or("image"));
            let src = sanitize_md_link_url(el.syno_image_ref().or_else(|| el.attr("src")).unwrap_or(""));
            let _ = write!(out, "![{alt}]({src})");
        }
        "table" => {
            ensure_newline(out);
            render_md_table(el, out);
            out.push('\n');
        }
        _ => render_md_nodes(&el.children, out, list_depth),
    }
}

fn render_md_table(table: &HtmlElement, out: &mut String) {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut aligns: Vec<Option<&'static str>> = Vec::new();
    collect_table_rows(table, &mut rows, &mut aligns);
    let Some(header) = rows.first() else {
        return;
    };
    let cols = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
    let fmt_row = |cells: &[String]| -> String {
        let mut padded: Vec<String> = (0..cols)
            .map(|c| {
                cells
                    .get(c)
                    .map(|s| s.replace('|', "\\|"))
                    .unwrap_or_default()
            })
            .collect();
        if padded.is_empty() {
            padded.push(String::new());
        }
        format!("| {} |", padded.join(" | "))
    };
    let _ = writeln!(out, "{}", fmt_row(header));
    let sep: Vec<&str> = (0..cols)
        .map(|c| match aligns.get(c).copied().flatten() {
            Some("center") => ":---:",
            Some("right") => "---:",
            _ => "---",
        })
        .collect();
    let _ = writeln!(out, "| {} |", sep.join(" | "));
    for row in rows.iter().skip(1) {
        let _ = writeln!(out, "{}", fmt_row(row));
    }
}

fn detect_html_cell_align(el: &HtmlElement) -> Option<&'static str> {
    if let Some(style) = el.attr("style") {
        let lower = style.to_ascii_lowercase();
        if lower.contains("text-align: center") || lower.contains("text-align:center") {
            return Some("center");
        }
        if lower.contains("text-align: right") || lower.contains("text-align:right") {
            return Some("right");
        }
    }
    match el.attr("align").map(str::trim) {
        Some(a) if a.eq_ignore_ascii_case("center") => Some("center"),
        Some(a) if a.eq_ignore_ascii_case("right") => Some("right"),
        _ => None,
    }
}

fn collect_table_rows(
    el: &HtmlElement,
    rows: &mut Vec<Vec<String>>,
    aligns: &mut Vec<Option<&'static str>>,
) {
    for child in &el.children {
        if let HtmlNode::Element(sub) = child {
            if sub.tag == "tr" {
                let mut cells = Vec::new();
                for cell in &sub.children {
                    if let HtmlNode::Element(c) = cell
                        && (c.tag == "td" || c.tag == "th")
                    {
                        let col_idx = cells.len();
                        if aligns.len() <= col_idx {
                            aligns.resize(col_idx + 1, None);
                        }
                        if (rows.is_empty() || aligns[col_idx].is_none())
                            && let Some(al) = detect_html_cell_align(c)
                        {
                            aligns[col_idx] = Some(al);
                        }
                        let mut text = String::new();
                        render_table_cell_children(&c.children, &mut text);
                        cells.push(text.trim().replace('\n', "<br>"));
                    }
                }
                if !cells.is_empty() {
                    rows.push(cells);
                }
            } else {
                collect_table_rows(sub, rows, aligns);
            }
        }
    }
}

fn render_table_cell_children(nodes: &[HtmlNode], out: &mut String) {
    for node in nodes {
        match node {
            HtmlNode::Text(t) => out.push_str(t),
            HtmlNode::Comment(_) => {}
            HtmlNode::Element(el) if el.tag == "br" => out.push('\n'),
            HtmlNode::Element(el) => render_table_cell_children(&el.children, out),
        }
    }
}

fn render_plain_children(nodes: &[HtmlNode], out: &mut String) {
    for node in nodes {
        match node {
            HtmlNode::Text(t) => out.push_str(t),
            HtmlNode::Comment(_) => {}
            HtmlNode::Element(el) => render_plain_children(&el.children, out),
        }
    }
}

fn ensure_newline(out: &mut String) {
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
}

fn format_epoch_iso(epoch_secs: i64) -> String {
    DateTime::<Utc>::from_timestamp(epoch_secs, 0)
        .map_or_else(|| epoch_secs.to_string(), |dt| dt.format("%Y-%m-%d %H:%M:%S UTC").to_string())
}

fn escape_html_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::html_to_markdown;
    use crate::markdown::markdown_to_note_html;

    #[test]
    fn export_preserves_table_alignment_and_escaped_pipes() {
        let md = "| Key | Align | Note |\n| --- | :---: | ---: |\n| A\\|B | mid | 99 |";
        let html = markdown_to_note_html(md);
        let round = html_to_markdown(&html);
        assert!(round.contains("| --- | :---: | ---: |"));
        assert!(round.contains("A\\|B"));
    }
}
