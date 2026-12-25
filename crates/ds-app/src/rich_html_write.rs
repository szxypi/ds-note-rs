//! Single-pass canonical Note Station HTML serializer with inline URL sanitization.

use crate::rich_model::{BlockAlign, InlineRun, RichBlock};
use std::fmt::Write as _;
use std::sync::Arc;

const CHECKBOX_UNCHECKED: &str = "<input class=\"syno-notestation-editor-checkbox\" src=\"webman/3rdparty/NoteStation/images/transparent.gif\" type=\"image\" />";
const CHECKBOX_CHECKED: &str = "<input class=\"syno-notestation-editor-checkbox syno-notestation-editor-checkbox-checked\" src=\"webman/3rdparty/NoteStation/images/transparent.gif\" type=\"image\" />";

#[derive(Clone, Copy)]
struct OpenList {
    ordered: bool,
    indent: u8,
}

fn close_all_lists(list_stack: &mut Vec<OpenList>, out: &mut String) {
    while let Some(top) = list_stack.pop() {
        out.push_str(if top.ordered { "</li></ol>" } else { "</li></ul>" });
    }
}

fn open_list_tag(ordered: bool, extra_indent: u8, out: &mut String) {
    out.push_str(if ordered { "<ol" } else { "<ul" });
    if extra_indent > 0 {
        let _ = write!(out, " style=\"margin-left:{}px\"", u16::from(extra_indent) * 30);
    }
    out.push_str("><li>");
}

fn write_list_item(
    ordered: bool,
    indent: u8,
    runs: &[InlineRun],
    list_stack: &mut Vec<OpenList>,
    out: &mut String,
) {
    while let Some(&top) = list_stack.last() {
        if top.indent > indent {
            list_stack.pop();
            out.push_str(if top.ordered { "</li></ol>" } else { "</li></ul>" });
        } else {
            break;
        }
    }
    if let Some(&top) = list_stack.last()
        && top.indent == indent
    {
        if top.ordered == ordered {
            out.push_str("</li><li>");
        } else {
            list_stack.pop();
            out.push_str(if top.ordered { "</li></ol>" } else { "</li></ul>" });
            let extra = list_stack
                .last()
                .map_or(indent, |p| indent.saturating_sub(p.indent + 1));
            open_list_tag(ordered, extra, out);
            list_stack.push(OpenList { ordered, indent });
        }
    } else if let Some(&parent) = list_stack.last() {
        let extra = indent.saturating_sub(parent.indent + 1);
        open_list_tag(ordered, extra, out);
        list_stack.push(OpenList { ordered, indent });
    } else {
        open_list_tag(ordered, indent, out);
        list_stack.push(OpenList { ordered, indent });
    }
    write_runs_html(runs, out);
}

/// Serializes `Arc<RichBlock>` items into canonical sanitized Note Station HTML in one pass.
#[must_use]
pub fn blocks_to_html(blocks: &[Arc<RichBlock>]) -> String {
    let est_cap = blocks.len().saturating_mul(96).max(64);
    let mut out = String::with_capacity(est_cap);
    let mut list_stack: Vec<OpenList> = Vec::with_capacity(4);

    for block in blocks {
        match block.as_ref() {
            RichBlock::BulletItem { runs, indent } => {
                write_list_item(false, *indent, runs, &mut list_stack, &mut out);
                continue;
            }
            RichBlock::OrderedItem { runs, indent, .. } => {
                write_list_item(true, *indent, runs, &mut list_stack, &mut out);
                continue;
            }
            _ => close_all_lists(&mut list_stack, &mut out),
        }

        match block.as_ref() {
            RichBlock::Paragraph {
                runs,
                align,
                indent,
            } => {
                out.push_str("<div");
                write_block_style_attr(*align, *indent, &mut out);
                out.push('>');
                write_runs_html(runs, &mut out);
                out.push_str("</div>");
            }
            RichBlock::Heading { level, runs, align } => {
                let (open_tag, close_tag) = match (*level).clamp(1, 6) {
                    1 => ("<h1", "</h1>"),
                    2 => ("<h2", "</h2>"),
                    3 => ("<h3", "</h3>"),
                    4 => ("<h4", "</h4>"),
                    5 => ("<h5", "</h5>"),
                    _ => ("<h6", "</h6>"),
                };
                out.push_str(open_tag);
                write_block_style_attr(*align, 0, &mut out);
                out.push('>');
                write_runs_html(runs, &mut out);
                out.push_str(close_tag);
            }
            RichBlock::BulletItem { .. } | RichBlock::OrderedItem { .. } => unreachable!(),
            RichBlock::ChecklistItem { checked, text } => {
                out.push_str("<div>");
                out.push_str(if *checked {
                    CHECKBOX_CHECKED
                } else {
                    CHECKBOX_UNCHECKED
                });
                out.push(' ');
                push_escaped_html(text, &mut out);
                out.push_str("</div>");
            }
            RichBlock::Table { rows, alignments } => {
                out.push_str("<table border=\"1\"><tbody>");
                for row in rows {
                    out.push_str("<tr>");
                    for (c_idx, cell) in row.iter().enumerate() {
                        match alignments.get(c_idx).copied().unwrap_or(BlockAlign::Left) {
                            BlockAlign::Left => out.push_str("<td>"),
                            BlockAlign::Center => out.push_str("<td style=\"text-align:center\">"),
                            BlockAlign::Right => out.push_str("<td style=\"text-align:right\">"),
                        }
                        for (line_idx, part) in cell.split('\n').enumerate() {
                            if line_idx > 0 {
                                out.push_str("<br />");
                            }
                            push_escaped_html(part, &mut out);
                        }
                        out.push_str("</td>");
                    }
                    out.push_str("</tr>");
                }
                out.push_str("</tbody></table>");
            }
            RichBlock::CodeBlock { language, code } => {
                if language.is_empty() {
                    out.push_str("<pre><code>");
                } else {
                    out.push_str("<pre><code class=\"language-");
                    push_escaped_html(language, &mut out);
                    out.push_str("\">");
                }
                push_escaped_html(code, &mut out);
                out.push_str("</code></pre>");
            }
            RichBlock::Blockquote { text } => {
                out.push_str("<blockquote>");
                push_escaped_html(text, &mut out);
                out.push_str("</blockquote>");
            }
            RichBlock::HorizontalRule => out.push_str("<hr />"),
            RichBlock::InlineImage {
                ref_id,
                alt,
                width_px,
            } => {
                out.push_str("<div><img class=\"syno-notestation-image-object\" ref=\"");
                push_escaped_html(ref_id, &mut out);
                out.push_str("\" alt=\"");
                push_escaped_html(alt, &mut out);
                out.push('"');
                if let Some(px) = width_px {
                    let _ = write!(out, " width=\"{px}\"");
                }
                out.push_str(" /></div>");
            }
            RichBlock::InlinePdf { pdf_ref, filename } => {
                out.push_str("<div><embed type=\"application/pdf\" pdf_ref=\"");
                push_escaped_html(pdf_ref, &mut out);
                out.push('"');
                if !filename.is_empty() {
                    out.push_str(" title=\"");
                    push_escaped_html(filename, &mut out);
                    out.push('"');
                }
                out.push_str(" /></div>");
            }
        }
    }
    close_all_lists(&mut list_stack, &mut out);
    out
}

/// Returns `true` if `raw` uses a safe Note Station link scheme (`http`, `https`, `mailto`, `notestation`).
#[must_use]
pub fn is_safe_link_url(raw: &str) -> bool {
    let mut buf = [0u8; 16];
    let mut len = 0usize;
    for ch in raw.chars() {
        if !ch.is_control() && !ch.is_whitespace() {
            buf[len] = if ch.is_ascii() {
                (ch as u8).to_ascii_lowercase()
            } else {
                b'?'
            };
            len += 1;
            if len >= buf.len() {
                break;
            }
        }
    }
    let prefix = &buf[..len];
    prefix.starts_with(b"http://")
        || prefix.starts_with(b"https://")
        || prefix.starts_with(b"mailto:")
        || prefix.starts_with(b"notestation://")
}

/// Validates and trims an external link URL (`http://`, `https://`, `mailto:`),
/// rejecting internal `notestation://` schemes, control characters, and empty targets.
#[must_use]
pub fn normalize_external_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    let mut prefix = [0u8; 16];
    let mut len = 0usize;
    for ch in trimmed.chars() {
        if ch.is_whitespace() {
            continue;
        }
        prefix[len] = if ch.is_ascii() {
            (ch as u8).to_ascii_lowercase()
        } else {
            b'?'
        };
        len += 1;
        if len >= prefix.len() {
            break;
        }
    }
    let lower_bytes = trimmed.as_bytes();
    let scheme_len = if prefix[..len].starts_with(b"http://") {
        7
    } else if prefix[..len].starts_with(b"https://") {
        8
    } else if prefix[..len].starts_with(b"mailto:") {
        7
    } else {
        return None;
    };
    let rest = trimmed.get(scheme_len..).unwrap_or("").trim();
    if rest.is_empty() {
        return None;
    }
    let _ = lower_bytes;
    Some(trimmed.to_owned())
}

fn write_block_style_attr(align: BlockAlign, indent: u8, out: &mut String) {
    let has_align = !matches!(align, BlockAlign::Left);
    let has_indent = indent > 0;
    if !has_align && !has_indent {
        return;
    }
    out.push_str(" style=\"");
    match align {
        BlockAlign::Left => {}
        BlockAlign::Center => out.push_str("text-align:center"),
        BlockAlign::Right => out.push_str("text-align:right"),
    }
    if has_indent {
        if has_align {
            out.push(';');
        }
        let _ = write!(out, "padding-left:{}px", u16::from(indent) * 30);
    }
    out.push('"');
}

fn write_runs_html(runs: &[InlineRun], out: &mut String) {
    let mut at_line_start = true;
    let mut prev_was_space = false;
    for run in runs {
        let safe_link = run
            .style
            .link
            .as_deref()
            .filter(|href| is_safe_link_url(href));
        if let Some(href) = safe_link {
            out.push_str("<a href=\"");
            push_escaped_html(href, out);
            out.push_str("\">");
        }
        if run.style.strikethrough {
            out.push_str("<s>");
        }
        if run.style.underline {
            out.push_str("<u>");
        }
        if run.style.italic {
            out.push_str("<i>");
        }
        if run.style.bold {
            out.push_str("<b>");
        }
        if run.style.sup {
            out.push_str("<sup>");
        }
        if run.style.sub {
            out.push_str("<sub>");
        }
        if run.style.code {
            out.push_str("<code>");
        }

        let has_span = run.style.color.is_some()
            || run.style.bg_color.is_some()
            || run.style.font_size != 0
            || run.style.font_family.is_some();
        if has_span {
            out.push_str("<span style=\"");
            let mut need_semi = false;
            if let Some(c) = &run.style.color {
                out.push_str("color:");
                push_escaped_css_val(c, out);
                need_semi = true;
            }
            if let Some(bg) = &run.style.bg_color {
                if need_semi {
                    out.push(';');
                }
                out.push_str("background-color:");
                push_escaped_css_val(bg, out);
                need_semi = true;
            }
            if run.style.font_size != 0 {
                if need_semi {
                    out.push(';');
                }
                let _ = write!(out, "font-size:{}px", run.style.font_size);
                need_semi = true;
            }
            if let Some(ff) = &run.style.font_family {
                if need_semi {
                    out.push(';');
                }
                out.push_str("font-family:");
                push_escaped_css_val(ff, out);
            }
            out.push_str("\">");
        }

        push_escaped_run_text(&run.text, &mut at_line_start, &mut prev_was_space, out);

        if has_span {
            out.push_str("</span>");
        }
        if run.style.code {
            out.push_str("</code>");
        }
        if run.style.sub {
            out.push_str("</sub>");
        }
        if run.style.sup {
            out.push_str("</sup>");
        }
        if run.style.bold {
            out.push_str("</b>");
        }
        if run.style.italic {
            out.push_str("</i>");
        }
        if run.style.underline {
            out.push_str("</u>");
        }
        if run.style.strikethrough {
            out.push_str("</s>");
        }
        if safe_link.is_some() {
            out.push_str("</a>");
        }
    }
}

fn push_escaped_css_val(input: &str, out: &mut String) {
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            ';' => {}
            _ => out.push(ch),
        }
    }
}

fn find_next_html_escape(bytes: &[u8]) -> Option<usize> {
    let p1 = memchr::memchr3(b'&', b'<', b'>', bytes);
    let end = p1.unwrap_or(bytes.len());
    memchr::memchr(b'"', &bytes[..end]).or(p1)
}

fn find_next_run_escape(bytes: &[u8]) -> Option<usize> {
    let p1 = memchr::memchr3(b'&', b'<', b'>', bytes);
    let end = p1.unwrap_or(bytes.len());
    memchr::memchr3(b'"', b'\n', b' ', &bytes[..end]).or(p1)
}

fn push_escaped_html(input: &str, out: &mut String) {
    let bytes = input.as_bytes();
    let mut last = 0usize;
    while let Some(rel) = find_next_html_escape(&bytes[last..]) {
        let i = last + rel;
        if rel > 0 {
            out.push_str(&input[last..i]);
        }
        let esc = match bytes[i] {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            _ => "&quot;",
        };
        out.push_str(esc);
        last = i + 1;
    }
    if last < input.len() {
        out.push_str(&input[last..]);
    }
}

fn push_escaped_run_text(
    input: &str,
    at_line_start: &mut bool,
    prev_was_space: &mut bool,
    out: &mut String,
) {
    let bytes = input.as_bytes();
    let mut last = 0usize;
    while let Some(rel) = find_next_run_escape(&bytes[last..]) {
        let i = last + rel;
        if rel > 0 {
            out.push_str(&input[last..i]);
            *at_line_start = false;
            *prev_was_space = false;
        }
        match bytes[i] {
            b' ' => {
                if *at_line_start || *prev_was_space {
                    out.push_str("&nbsp;");
                } else {
                    out.push(' ');
                }
                *at_line_start = false;
                *prev_was_space = true;
            }
            b'\n' => {
                out.push_str("<br />");
                *at_line_start = true;
                *prev_was_space = false;
            }
            b'&' => {
                out.push_str("&amp;");
                *at_line_start = false;
                *prev_was_space = false;
            }
            b'<' => {
                out.push_str("&lt;");
                *at_line_start = false;
                *prev_was_space = false;
            }
            b'>' => {
                out.push_str("&gt;");
                *at_line_start = false;
                *prev_was_space = false;
            }
            _ => {
                out.push_str("&quot;");
                *at_line_start = false;
                *prev_was_space = false;
            }
        }
        last = i + 1;
    }
    if last < input.len() {
        out.push_str(&input[last..]);
        *at_line_start = false;
        *prev_was_space = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich_model::{BlockAlign, InlineStyle, RichBlock, RichDocument};

    #[test]
    fn html_round_trip_preserves_multi_run_spans_checkboxes_tables_and_code() {
        let sample = "<h1>Project Plan</h1>\
            <div style=\"text-align:center;margin-left:24px\">Hello <b>bold</b> and <i>italic</i> <sub>2</sub> <sup>n</sup> <span style=\"color:#0067C0;font-size:16px\">blue</span> <a href=\"https://example.com\">link</a></div>\
            <div><input type=\"checkbox\" class=\"syno-notestation-editor-checkbox\" checked=\"checked\" /> Ship Rust shell</div>\
            <pre><code>fn main() {}</code></pre>\
            <table border=\"1\"><tbody><tr><td>Task</td><td>Status</td></tr></tbody></table>";
        let doc = RichDocument::from_html(sample);
        assert_eq!(doc.blocks.len(), 5);
        let p_runs = doc.blocks[1].runs().unwrap();
        assert!(p_runs.iter().any(|r| r.text == "bold" && r.style.bold));
        assert!(p_runs.iter().any(|r| r.text == "italic" && r.style.italic));
        assert!(p_runs.iter().any(|r| r.text == "2" && r.style.sub));
        assert!(p_runs.iter().any(|r| r.text == "n" && r.style.sup));
        assert!(p_runs.iter().any(|r| {
            r.text == "blue"
                && r.style.color.as_deref() == Some("#0067C0")
                && r.style.font_size == 16
        }));
        assert!(p_runs.iter().any(|r| {
            r.text == "link" && r.style.link.as_deref() == Some("https://example.com")
        }));
        if let RichBlock::Paragraph { align, indent, .. } = doc.blocks[1].as_ref() {
            assert_eq!(*align, BlockAlign::Center);
            assert_eq!(*indent, 1);
        } else {
            panic!("expected paragraph");
        }
        assert!(matches!(
            doc.blocks[2].as_ref(),
            RichBlock::ChecklistItem { checked: true, .. }
        ));
        let round_trip = doc.to_html();
        assert!(round_trip.contains("<b>bold</b>"));
        assert!(round_trip.contains("syno-notestation-editor-checkbox-checked"));
        assert!(round_trip.contains("<pre><code>fn main() {}</code></pre>"));
        assert!(round_trip.contains("<td>Task</td>"));
        let reparsed = RichDocument::from_html(&round_trip);
        assert!(matches!(
            reparsed.blocks[2].as_ref(),
            RichBlock::ChecklistItem { checked: true, .. }
        ));
    }

    #[test]
    fn single_pass_html_sanitizes_xss_and_unsafe_urls() {
        let dirty = "<div><script>alert(1)</script><p onclick=\"evil()\">Safe &lt;ok&gt; \
            <a href=\"javascript:alert(2)\">bad</a> \
            <a href=\"notestation://remote/self/n1\">good</a></p></div>";
        let doc = RichDocument::from_html(dirty);
        let out = doc.to_html();
        assert!(!out.contains("<script"));
        assert!(!out.contains("alert(1)"));
        assert!(!out.contains("onclick"));
        assert!(!out.contains("javascript:"));
        assert!(out.contains("notestation://remote/self/n1"));

        let mut direct_doc = RichDocument::default();
        direct_doc.push_block(RichBlock::Paragraph {
            runs: vec![InlineRun {
                text: "click".to_owned(),
                style: InlineStyle {
                    link: Some("vbscript:msgbox(1)".to_owned()),
                    ..Default::default()
                },
            }],
            align: BlockAlign::Left,
            indent: 0,
        });
        assert!(!direct_doc.to_html().contains("vbscript:"));
    }

    #[test]
    fn list_item_wrapping_paragraph_preserves_bullet_without_orphan_dot() {
        let html = "<ul><li>\n  <p><strong>群晖 7.2 以前版本</strong></p>\n  <ol><li><p>编辑文件</p></li></ol>\n</li></ul>";
        let doc = RichDocument::from_html(html);
        assert_eq!(doc.blocks.len(), 2);
        match doc.blocks[0].as_ref() {
            RichBlock::BulletItem { runs, indent } => {
                assert_eq!(*indent, 0);
                assert!(runs.iter().any(|r| r.text.contains("群晖 7.2 以前版本") && r.style.bold));
            }
            other => panic!("expected BulletItem, got {other:?}"),
        }
        match doc.blocks[1].as_ref() {
            RichBlock::OrderedItem { index, runs, indent } => {
                assert_eq!(*index, 1);
                assert_eq!(*indent, 1);
                assert!(runs.iter().any(|r| r.text.contains("编辑文件")));
            }
            other => panic!("expected OrderedItem, got {other:?}"),
        }
    }

    #[test]
    fn list_item_wrapping_code_block_omits_orphan_dot() {
        let html = "<ul><li><pre><code>echo hi</code></pre></li></ul>";
        let doc = RichDocument::from_html(html);
        assert_eq!(doc.blocks.len(), 1);
        assert!(matches!(doc.blocks[0].as_ref(), RichBlock::CodeBlock { .. }));
    }

    #[test]
    fn wrapper_div_around_nested_blocks_does_not_emit_extra_empty_paragraph() {
        let html = "<div><p>First</p><p>Second</p></div>";
        let doc = RichDocument::from_html(html);
        assert_eq!(doc.blocks.len(), 2);
        assert_eq!(doc.blocks[0].plain_text(), "First");
        assert_eq!(doc.blocks[1].plain_text(), "Second");
    }

    #[test]
    fn html_round_trip_preserves_blank_paragraphs_between_and_after_blocks() {
        let mut doc = RichDocument::default();
        doc.push_block(RichBlock::Paragraph {
            runs: vec![InlineRun::plain("First")],
            align: BlockAlign::Left,
            indent: 0,
        });
        doc.push_block(RichBlock::Paragraph {
            runs: vec![InlineRun::plain("")],
            align: BlockAlign::Left,
            indent: 0,
        });
        doc.push_block(RichBlock::Paragraph {
            runs: vec![InlineRun::plain("Second")],
            align: BlockAlign::Left,
            indent: 0,
        });
        doc.push_block(RichBlock::Paragraph {
            runs: vec![InlineRun::plain("")],
            align: BlockAlign::Left,
            indent: 0,
        });
        let html = doc.to_html();
        let reparsed = RichDocument::from_html(&html);
        assert_eq!(reparsed.blocks.len(), 4);
        assert_eq!(reparsed.blocks[0].plain_text(), "First");
        assert_eq!(reparsed.blocks[1].plain_text(), "");
        assert_eq!(reparsed.blocks[2].plain_text(), "Second");
        assert_eq!(reparsed.blocks[3].plain_text(), "");
    }

    #[test]
    fn unclosed_inline_tag_inside_block_does_not_leak_to_next_block() {
        let html = "<div><b>bold heading</div><div>plain body</div>\
            <p><a href=\"https://example.com\">link</p><p>next</p>\
            <b><div>wrapped1</div><div>wrapped2</div></b>";
        let doc = RichDocument::from_html(html);
        assert_eq!(doc.blocks.len(), 6);
        assert!(doc.blocks[0].runs().unwrap().iter().all(|r| r.style.bold));
        assert!(doc.blocks[1].runs().unwrap().iter().all(|r| !r.style.bold));
        assert!(doc.blocks[2].runs().unwrap().iter().any(|r| r.style.link.is_some()));
        assert!(doc.blocks[3].runs().unwrap().iter().all(|r| r.style.link.is_none()));
        assert!(doc.blocks[4].runs().unwrap().iter().all(|r| r.style.bold));
        assert!(doc.blocks[5].runs().unwrap().iter().all(|r| r.style.bold));
    }

    #[test]
    fn ordered_and_bullet_lists_group_nest_and_heal_split_html() {
        let mut doc = RichDocument::default();
        doc.push_block(RichBlock::OrderedItem {
            index: 1,
            runs: vec![InlineRun::plain("First")],
            indent: 0,
        });
        doc.push_block(RichBlock::OrderedItem {
            index: 2,
            runs: vec![InlineRun::plain("Second")],
            indent: 0,
        });
        doc.push_block(RichBlock::BulletItem {
            runs: vec![InlineRun::plain("Nested bullet")],
            indent: 1,
        });
        doc.push_block(RichBlock::OrderedItem {
            index: 3,
            runs: vec![InlineRun::plain("Third")],
            indent: 0,
        });
        let html = doc.to_html();
        assert_eq!(
            html,
            "<ol><li>First</li><li>Second<ul><li>Nested bullet</li></ul></li><li>Third</li></ol>"
        );
        let reparsed = RichDocument::from_html(&html);
        assert_eq!(reparsed.blocks.len(), 4);
        assert!(matches!(
            reparsed.blocks[0].as_ref(),
            RichBlock::OrderedItem { index: 1, indent: 0, .. }
        ));
        assert!(matches!(
            reparsed.blocks[1].as_ref(),
            RichBlock::OrderedItem { index: 2, indent: 0, .. }
        ));
        assert!(matches!(
            reparsed.blocks[2].as_ref(),
            RichBlock::BulletItem { indent: 1, .. }
        ));
        assert!(matches!(
            reparsed.blocks[3].as_ref(),
            RichBlock::OrderedItem { index: 3, indent: 0, .. }
        ));

        // Legacy split <ol><li>...</li></ol><ol><li>...</li></ol> heals numbering to 1, 2 on load.
        let legacy = "<ol><li>One</li></ol><ol><li>Two</li></ol>";
        let healed = RichDocument::from_html(legacy);
        assert!(matches!(
            healed.blocks[1].as_ref(),
            RichBlock::OrderedItem { index: 2, .. }
        ));

        // Orphan indented list preserves indent across round-trip.
        let mut orphan = RichDocument::default();
        orphan.push_block(RichBlock::OrderedItem {
            index: 1,
            runs: vec![InlineRun::plain("Indented item")],
            indent: 1,
        });
        let orphan_html = orphan.to_html();
        assert_eq!(
            orphan_html,
            "<ol style=\"margin-left:30px\"><li>Indented item</li></ol>"
        );
        let orphan_reparsed = RichDocument::from_html(&orphan_html);
        assert!(matches!(
            orphan_reparsed.blocks[0].as_ref(),
            RichBlock::OrderedItem { index: 1, indent: 1, .. }
        ));
    }

    #[test]
    fn padding_left_indent_and_leading_consecutive_spaces_round_trip() {
        let mut doc = RichDocument::default();
        doc.push_block(RichBlock::Paragraph {
            runs: vec![InlineRun::plain("  2.1  许可端")],
            align: BlockAlign::Left,
            indent: 1,
        });
        let html = doc.to_html();
        assert_eq!(
            html,
            "<div style=\"padding-left:30px\">&nbsp;&nbsp;2.1 &nbsp;许可端</div>"
        );
        let reparsed = RichDocument::from_html(&html);
        assert!(matches!(
            reparsed.blocks[0].as_ref(),
            RichBlock::Paragraph { indent: 1, .. }
        ));
        assert_eq!(reparsed.blocks[0].plain_text(), "  2.1  许可端");

        // Sub-20px or negative margins/paddings do not count as indentation blocks.
        let web_clipped = "<div style=\"padding-left: 15px; margin-left: -15px;\">text</div>\
            <div style=\"padding-left: 30px;\">nested</div>\
            <div style=\"margin-left: 24px;\">legacy</div>";
        let clipped_doc = RichDocument::from_html(web_clipped);
        assert!(matches!(clipped_doc.blocks[0].as_ref(), RichBlock::Paragraph { indent: 0, .. }));
        assert!(matches!(clipped_doc.blocks[1].as_ref(), RichBlock::Paragraph { indent: 1, .. }));
        assert!(matches!(clipped_doc.blocks[2].as_ref(), RichBlock::Paragraph { indent: 1, .. }));
    }

    #[test]
    fn br_inside_blocks_merges_same_style_runs_and_round_trips() {
        let html = "<div>user<br>pass</div><h2>h1<br>h2</h2><ul><li>li1<br>li2</li></ul>";
        let doc = RichDocument::from_html(html);
        assert_eq!(doc.blocks.len(), 3);
        assert_eq!(doc.blocks[0].runs().unwrap().len(), 1);
        assert_eq!(doc.blocks[0].plain_text(), "user\npass");
        assert_eq!(doc.blocks[1].runs().unwrap().len(), 1);
        assert_eq!(doc.blocks[1].plain_text(), "h1\nh2");
        assert_eq!(doc.blocks[2].runs().unwrap().len(), 1);
        assert_eq!(doc.blocks[2].plain_text(), "li1\nli2");
        let rt = doc.to_html();
        assert!(rt.contains("<div>user<br />pass</div>"));
        assert!(rt.contains("<h2>h1<br />h2</h2>"));
        assert!(rt.contains("<li>li1<br />li2</li>"));
    }

    #[test]
    fn nested_blocks_in_quote_table_pre_and_crlf_normalize_cleanly() {
        let html = "<blockquote><p>q1</p><p>q2</p></blockquote>\
            <blockquote><p>q3</p>\n<p>q4</p></blockquote>\
            <table><tr><td><div>c1</div><div>c2</div></td><td><div>c3</div>\r\n<div>c4</div></td></tr></table>\
            <pre><div>p1</div><div>p2</div></pre>\
            <div>win\r\nline\rmac</div>";
        let doc = RichDocument::from_html(html);
        assert_eq!(doc.blocks.len(), 5);
        assert_eq!(doc.blocks[0].plain_text(), "q1\nq2");
        assert_eq!(doc.blocks[1].plain_text(), "q3\nq4");
        if let RichBlock::Table { rows, .. } = doc.blocks[2].as_ref() {
            assert_eq!(rows[0][0], "c1\nc2");
            assert_eq!(rows[0][1], "c3\nc4");
        } else {
            panic!("expected table");
        }
        assert_eq!(doc.blocks[3].plain_text(), "p1\np2");
        assert_eq!(doc.blocks[4].plain_text(), "win\nline\nmac");
        assert!(!doc.blocks[4].plain_text().contains('\r'));
    }

    #[test]
    fn table_alignment_and_multiline_cells_round_trip_through_html() {
        let mut doc = RichDocument::default();
        doc.push_block(RichBlock::table_from_rows(
            vec![
                vec!["Left".into(), "Mid".into(), "Right".into()],
                vec!["a\nb".into(), "c".into(), "42".into()],
            ],
            vec![BlockAlign::Left, BlockAlign::Center, BlockAlign::Right],
        ));
        let html = doc.to_html();
        assert!(html.contains("<td>Left</td>"));
        assert!(html.contains("<td style=\"text-align:center\">Mid</td>"));
        assert!(html.contains("<td style=\"text-align:right\">Right</td>"));
        assert!(html.contains("<td>a<br />b</td>"));
        let reparsed = RichDocument::from_html(&html);
        assert_eq!(doc.blocks, reparsed.blocks);
    }

    #[test]
    fn inline_pdf_embed_round_trips_and_sanitizes_non_pdf_embeds() {
        let html = "<div><embed type=\"application/pdf\" pdf_ref=\"pdf_1\" title=\"spec.pdf\" /></div>\
            <div><embed type=\"application/x-shockwave-flash\" src=\"evil.swf\" /></div>\
            <div><embed type=\"application/pdf\" ref=\"pdf_2\" /></div>";
        let doc = RichDocument::from_html(html);
        let pdfs: Vec<_> = doc
            .blocks
            .iter()
            .filter_map(|b| match b.as_ref() {
                RichBlock::InlinePdf { pdf_ref, filename } => Some((pdf_ref.as_str(), filename.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(pdfs, vec![("pdf_1", "spec.pdf"), ("pdf_2", "")]);
        let serialized = doc.to_html();
        let sanitized = ds_core::html::sanitize_note_html(&serialized);
        assert!(sanitized.contains("application/pdf"));
        assert!(sanitized.contains("pdf_ref=\"pdf_1\""));
        assert!(!sanitized.contains("evil.swf"));
        let reparsed = RichDocument::from_html(&sanitized);
        let reparsed_pdfs: Vec<_> = reparsed
            .blocks
            .iter()
            .filter_map(|b| match b.as_ref() {
                RichBlock::InlinePdf { pdf_ref, filename } => Some((pdf_ref.as_str(), filename.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(reparsed_pdfs, pdfs);

        // Whitespace entities are decoded before emptiness checks so fallbacks trigger cleanly.
        let edge_html = "<div><embed type=\"application/pdf\" pdf_ref=\"&#32;\" title=\"skip.pdf\" /></div>\
            <div><embed type=\"application/pdf\" pdf_ref=\"\" ref=\"pdf_fallback\" title=\"&#32;\" alt=\"alt.pdf\" /></div>\
            <div><embed type=\"application/pdf\" pdf_ref=\"&#32;\" ref=\"pdf_ent\" title=\"A &amp; B.pdf\" /></div>";
        let edge_doc = RichDocument::from_html(edge_html);
        let edge_pdfs: Vec<_> = edge_doc
            .blocks
            .iter()
            .filter_map(|b| match b.as_ref() {
                RichBlock::InlinePdf { pdf_ref, filename } => Some((pdf_ref.as_str(), filename.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(
            edge_pdfs,
            vec![("pdf_fallback", "alt.pdf"), ("pdf_ent", "A & B.pdf")]
        );
    }
}
