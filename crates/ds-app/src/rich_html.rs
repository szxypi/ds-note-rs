//! Single-pass `memchr`-driven streaming HTML -> `Vec<Arc<RichBlock>>` parser.

use crate::rich_html_frames::{
    BlockFrame, InlineTagKind, append_inline_run, find_comment_end, finish_block_frame,
};
use crate::rich_html_scan::{
    TagAttrs, apply_css_inline_props, apply_href_attr, decode_entities_into, detect_align,
    detect_cell_align, detect_indent, find_tag_end, skip_raw_text_element,
};
pub use crate::rich_html_write::blocks_to_html;
use crate::rich_model::{BlockAlign, InlineRun, InlineStyle, RichBlock};
use std::sync::Arc;

/// Converts Note Station HTML into structured `Arc<RichBlock>` items in a single pass.
#[must_use]
pub fn html_to_blocks(html: &str) -> Vec<Arc<RichBlock>> {
    if html.trim().is_empty() {
        return Vec::new();
    }
    let mut parser = StreamingParser::new(html);
    parser.run();
    parser.out
}

struct StreamingParser<'a> {
    html: &'a str,
    bytes: &'a [u8],
    out: Vec<Arc<RichBlock>>,
    frames: Vec<BlockFrame>,
    loose_runs: Vec<InlineRun>,
    style_stack: Vec<(usize, InlineTagKind, InlineStyle)>,
    cur_style: InlineStyle,
    list_depth: u8,
    text_scratch: String,
}

impl<'a> StreamingParser<'a> {
    fn new(html: &'a str) -> Self {
        Self {
            html,
            bytes: html.as_bytes(),
            out: Vec::with_capacity((html.len() / 160).max(4)),
            frames: Vec::with_capacity(8),
            loose_runs: Vec::new(),
            style_stack: Vec::with_capacity(8),
            cur_style: InlineStyle::default(),
            list_depth: 0,
            text_scratch: String::with_capacity(128),
        }
    }

    fn run(&mut self) {
        let mut i = 0usize;
        while i < self.bytes.len() {
            let Some(rel) = memchr::memchr(b'<', &self.bytes[i..]) else {
                self.push_text_slice(&self.html[i..]);
                break;
            };
            if rel > 0 {
                self.push_text_slice(&self.html[i..i + rel]);
            }
            let tag_start = i + rel;
            if self.bytes[tag_start..].starts_with(b"<!--") {
                if let Some(end_rel) = find_comment_end(&self.bytes[tag_start + 4..]) {
                    i = tag_start + 4 + end_rel + 3;
                } else {
                    break;
                }
                continue;
            }
            let Some(gt_rel) = find_tag_end(&self.bytes[tag_start + 1..]) else {
                self.push_text_slice(&self.html[tag_start..]);
                break;
            };
            let raw_inner = self.html[tag_start + 1..tag_start + 1 + gt_rel].trim();
            i = tag_start + 1 + gt_rel + 1;
            if raw_inner.is_empty() || raw_inner.starts_with('!') || raw_inner.starts_with('?') {
                continue;
            }
            if let Some(closing) = raw_inner.strip_prefix('/') {
                self.handle_close_tag(closing.trim());
                continue;
            }
            let mut inner = raw_inner;
            if inner.ends_with('/') {
                inner = inner[..inner.len() - 1].trim_end();
            }
            let name_end = inner.find(|c: char| c.is_ascii_whitespace()).unwrap_or(inner.len());
            let tag_name = &inner[..name_end];
            let attr_str = inner[name_end..].trim_start();
            if tag_name.eq_ignore_ascii_case("script") {
                i += skip_raw_text_element(&self.bytes[i..], b"</script");
                continue;
            }
            if tag_name.eq_ignore_ascii_case("style") {
                i += skip_raw_text_element(&self.bytes[i..], b"</style");
                continue;
            }
            self.handle_open_tag(tag_name, attr_str);
        }

        while let Some(frame) = self.frames.pop() {
            finish_block_frame(frame, &mut self.out, &mut self.list_depth);
        }
        self.flush_top_loose();
    }

    fn flush_top_loose(&mut self) {
        if !self.loose_runs.is_empty() {
            let runs = std::mem::take(&mut self.loose_runs);
            self.out.push(Arc::new(RichBlock::Paragraph {
                runs,
                align: BlockAlign::Left,
                indent: self.list_depth,
            }));
        }
    }

    fn notify_parent_nested_block(&mut self) {
        self.flush_top_loose();
        for frame in self.frames.iter_mut().rev() {
            match frame {
                BlockFrame::Container {
                    align,
                    indent,
                    runs,
                    had_nested_block,
                    list_marker,
                    ..
                } => {
                    *had_nested_block = true;
                    if runs.iter().any(|r| !r.text.trim().is_empty()) {
                        let taken = std::mem::take(runs);
                        if let Some((ordered, index, li_indent)) = list_marker.take() {
                            self.out.push(Arc::new(if ordered {
                                RichBlock::OrderedItem {
                                    index,
                                    runs: taken,
                                    indent: li_indent,
                                }
                            } else {
                                RichBlock::BulletItem {
                                    runs: taken,
                                    indent: li_indent,
                                }
                            }));
                        } else {
                            self.out.push(Arc::new(RichBlock::Paragraph {
                                runs: taken,
                                align: *align,
                                indent: *indent,
                            }));
                        }
                    } else if !runs.is_empty() {
                        runs.clear();
                    }
                    break;
                }
                BlockFrame::ListItem {
                    ordered,
                    index,
                    indent,
                    runs,
                    flushed,
                } => {
                    if !*flushed {
                        *flushed = true;
                        if runs.iter().any(|r| !r.text.trim().is_empty()) {
                            let taken = std::mem::take(runs);
                            self.out.push(Arc::new(if *ordered {
                                RichBlock::OrderedItem {
                                    index: *index,
                                    runs: taken,
                                    indent: *indent,
                                }
                            } else {
                                RichBlock::BulletItem {
                                    runs: taken,
                                    indent: *indent,
                                }
                            }));
                        } else {
                            runs.clear();
                        }
                    }
                    break;
                }
                _ => {}
            }
        }
    }

    fn handle_open_tag(&mut self, tag: &str, attr_str: &str) {
        let tb = tag.as_bytes();
        if tb.eq_ignore_ascii_case(b"br") {
            self.push_newline();
            return;
        }
        if tb.eq_ignore_ascii_case(b"hr") {
            self.notify_parent_nested_block();
            self.out.push(Arc::new(RichBlock::HorizontalRule));
            return;
        }
        if tb.eq_ignore_ascii_case(b"input") {
            let attrs = TagAttrs::parse(attr_str);
            if attrs.has_class("syno-notestation-editor-checkbox") {
                let checked = attrs.has_class("syno-notestation-editor-checkbox-checked") || attrs.has_checked;
                if let Some(BlockFrame::Container { checkbox, .. }) = self.frames.last_mut()
                    && checkbox.is_none()
                {
                    *checkbox = Some((checked, String::new()));
                } else {
                    self.notify_parent_nested_block();
                    self.out.push(Arc::new(RichBlock::ChecklistItem { checked, text: String::new() }));
                }
            }
            return;
        }
        if tb.eq_ignore_ascii_case(b"img") {
            let attrs = TagAttrs::parse(attr_str);
            if attrs.has_class("syno-notestation-image-object")
                && let Some(ref_raw) = attrs.ref_attr
            {
                self.notify_parent_nested_block();
                self.out.push(Arc::new(RichBlock::InlineImage {
                    ref_id: TagAttrs::decode_str(ref_raw),
                    alt: attrs.alt.map(TagAttrs::decode_str).unwrap_or_default(),
                    width_px: attrs.width.and_then(|w| w.trim().parse::<u32>().ok()),
                }));
            }
            return;
        }
        if let Some(BlockFrame::Pre { language, code }) = self.frames.last_mut() {
            if tb.eq_ignore_ascii_case(b"code") && language.is_empty()
                && let Some(cls) = TagAttrs::parse(attr_str).class
                && let Some(lang) = cls.strip_prefix("language-")
            {
                *language = TagAttrs::decode_str(lang);
            } else if (tb.eq_ignore_ascii_case(b"div") || tb.eq_ignore_ascii_case(b"p"))
                && !code.is_empty()
                && !code.ends_with('\n')
            {
                code.push('\n');
            }
            return;
        }
        if let Some(BlockFrame::Table { rows, alignments, cur_row, cur_cell, in_cell }) = self.frames.last_mut() {
            if tb.eq_ignore_ascii_case(b"tr") {
                cur_row.clear();
            } else if tb.eq_ignore_ascii_case(b"td") || tb.eq_ignore_ascii_case(b"th") {
                let attrs = TagAttrs::parse(attr_str);
                let col_idx = cur_row.len();
                if alignments.len() <= col_idx {
                    alignments.resize(col_idx + 1, BlockAlign::Left);
                }
                if let Some(cell_align) = detect_cell_align(attrs.style, attrs.align)
                    && (rows.is_empty() || alignments[col_idx] == BlockAlign::Left)
                {
                    alignments[col_idx] = cell_align;
                }
                cur_cell.clear();
                *in_cell = true;
            } else if *in_cell
                && (tb.eq_ignore_ascii_case(b"div") || tb.eq_ignore_ascii_case(b"p"))
                && !cur_cell.is_empty()
                && !cur_cell.ends_with('\n')
            {
                cur_cell.push('\n');
            }
            return;
        }
        if let Some(BlockFrame::Blockquote { text }) = self.frames.last_mut() {
            if (tb.eq_ignore_ascii_case(b"div") || tb.eq_ignore_ascii_case(b"p"))
                && !text.is_empty()
                && !text.ends_with('\n')
            {
                text.push('\n');
            }
            return;
        }
        if tb.eq_ignore_ascii_case(b"embed") {
            let attrs = TagAttrs::parse(attr_str);
            let pdf_ref = attrs
                .pdf_ref
                .map(|s| TagAttrs::decode_str(s.trim()).trim().to_owned())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    attrs
                        .ref_attr
                        .map(|s| TagAttrs::decode_str(s.trim()).trim().to_owned())
                        .filter(|s| !s.is_empty())
                });
            let is_pdf = match attrs.type_attr {
                Some(t) => {
                    let decoded = TagAttrs::decode_str(t.trim());
                    let media = decoded.split(';').next().unwrap_or("").trim();
                    media.eq_ignore_ascii_case("application/pdf")
                }
                None => attrs.pdf_ref.is_some_and(|s| !s.trim().is_empty()),
            };
            if is_pdf && let Some(pdf_ref) = pdf_ref {
                self.notify_parent_nested_block();
                let filename = attrs
                    .title
                    .map(|s| TagAttrs::decode_str(s.trim()).trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        attrs
                            .alt
                            .map(|s| TagAttrs::decode_str(s.trim()).trim().to_owned())
                            .filter(|s| !s.is_empty())
                    })
                    .unwrap_or_default();
                self.out.push(Arc::new(RichBlock::InlinePdf {
                    pdf_ref,
                    filename,
                }));
            }
            return;
        }

        if tb.eq_ignore_ascii_case(b"pre") {
            self.notify_parent_nested_block();
            self.frames.push(BlockFrame::Pre { language: String::new(), code: String::new() });
        } else if tb.eq_ignore_ascii_case(b"blockquote") {
            self.notify_parent_nested_block();
            self.frames.push(BlockFrame::Blockquote { text: String::new() });
        } else if tb.eq_ignore_ascii_case(b"table") {
            self.notify_parent_nested_block();
            self.frames.push(BlockFrame::Table {
                rows: Vec::new(),
                alignments: Vec::new(),
                cur_row: Vec::new(),
                cur_cell: String::new(),
                in_cell: false,
            });
        } else if tb.eq_ignore_ascii_case(b"ul") || tb.eq_ignore_ascii_case(b"ol") {
            self.notify_parent_nested_block();
            let attrs = TagAttrs::parse(attr_str);
            let prev_depth = self.list_depth;
            let extra = detect_indent(attrs.style, 0);
            let indent = prev_depth.saturating_add(extra).min(6);
            self.list_depth = indent.saturating_add(1).min(6);
            self.frames.push(BlockFrame::List {
                ordered: tb.eq_ignore_ascii_case(b"ol"),
                next_idx: 1,
                indent,
                prev_list_depth: prev_depth,
            });
        } else if tb.eq_ignore_ascii_case(b"li") {
            if let Some(BlockFrame::List { ordered, next_idx, indent, .. }) = self.frames.last_mut() {
                let (ord, idx, ind) = (*ordered, *next_idx, *indent);
                if ord {
                    *next_idx += 1;
                }
                self.frames.push(BlockFrame::ListItem {
                    ordered: ord, index: idx, indent: ind, runs: Vec::new(), flushed: false,
                });
            }
        } else if tb.len() == 2 && (tb[0] == b'h' || tb[0] == b'H') && (b'1'..=b'6').contains(&tb[1]) {
            self.notify_parent_nested_block();
            let attrs = TagAttrs::parse(attr_str);
            self.frames.push(BlockFrame::Heading {
                level: tb[1] - b'0', align: detect_align(attrs.style), runs: Vec::new(),
            });
        } else if tb.eq_ignore_ascii_case(b"div") || tb.eq_ignore_ascii_case(b"p") {
            let inherited_marker = match self.frames.last_mut() {
                Some(BlockFrame::ListItem {
                    ordered,
                    index,
                    indent,
                    runs,
                    flushed,
                }) if !*flushed && runs.iter().all(|r| r.text.trim().is_empty()) => {
                    *flushed = true;
                    runs.clear();
                    Some((*ordered, *index, *indent))
                }
                Some(BlockFrame::Container {
                    runs,
                    list_marker,
                    ..
                }) if list_marker.is_some() && runs.iter().all(|r| r.text.trim().is_empty()) => {
                    runs.clear();
                    list_marker.take()
                }
                _ => None,
            };
            self.notify_parent_nested_block();
            let attrs = TagAttrs::parse(attr_str);
            self.frames.push(BlockFrame::Container {
                is_p: tb.eq_ignore_ascii_case(b"p"),
                align: detect_align(attrs.style),
                indent: detect_indent(attrs.style, self.list_depth),
                runs: Vec::new(),
                checkbox: None,
                had_nested_block: false,
                list_marker: inherited_marker,
            });
        } else {
        let kind = InlineTagKind::from_bytes(tb);
        let prev = self.cur_style.clone();
        match kind {
            InlineTagKind::B | InlineTagKind::Strong => self.cur_style.bold = true,
            InlineTagKind::I | InlineTagKind::Em => self.cur_style.italic = true,
            InlineTagKind::U => self.cur_style.underline = true,
            InlineTagKind::S | InlineTagKind::Del | InlineTagKind::Strike => self.cur_style.strikethrough = true,
            InlineTagKind::Code => self.cur_style.code = true,
            InlineTagKind::Sub => self.cur_style.sub = true,
            InlineTagKind::Sup => self.cur_style.sup = true,
            InlineTagKind::A | InlineTagKind::Span | InlineTagKind::Font => {
                let attrs = TagAttrs::parse(attr_str);
                if kind == InlineTagKind::A && let Some(href) = attrs.href {
                    apply_href_attr(href, &mut self.cur_style);
                }
                if let Some(css) = attrs.style {
                    apply_css_inline_props(css, &mut self.cur_style);
                }
            }
            InlineTagKind::Other if attr_str.contains("style") => {
                if let Some(css) = TagAttrs::parse(attr_str).style {
                    apply_css_inline_props(css, &mut self.cur_style);
                }
            }
            InlineTagKind::Other => {}
        }
        self.style_stack.push((self.frames.len(), kind, prev));
        }
    }

    fn unwind_styles_above(&mut self, depth: usize) {
        if let Some(idx) = self.style_stack.iter().position(|(d, _, _)| *d > depth) {
            let (_, _, prev) = self.style_stack.swap_remove(idx);
            self.style_stack.truncate(idx);
            self.cur_style = prev;
        }
    }

    fn handle_close_tag(&mut self, tag: &str) {
        let tb = tag.as_bytes();
        if (tb.eq_ignore_ascii_case(b"pre") && matches!(self.frames.last(), Some(BlockFrame::Pre { .. })))
            || (tb.eq_ignore_ascii_case(b"blockquote") && matches!(self.frames.last(), Some(BlockFrame::Blockquote { .. })))
        {
            if let Some(f) = self.frames.pop() {
                finish_block_frame(f, &mut self.out, &mut self.list_depth);
                self.unwind_styles_above(self.frames.len());
            }
            return;
        }
        if let Some(BlockFrame::Table { rows, cur_row, cur_cell, in_cell, .. }) = self.frames.last_mut() {
            if tb.eq_ignore_ascii_case(b"td") || tb.eq_ignore_ascii_case(b"th") {
                if *in_cell {
                    cur_row.push(cur_cell.trim().to_owned());
                    cur_cell.clear();
                    *in_cell = false;
                }
            } else if tb.eq_ignore_ascii_case(b"tr") {
                if !cur_row.is_empty() {
                    rows.push(std::mem::take(cur_row));
                }
            } else if tb.eq_ignore_ascii_case(b"table") && let Some(f) = self.frames.pop() {
                finish_block_frame(f, &mut self.out, &mut self.list_depth);
                self.unwind_styles_above(self.frames.len());
            }
            return;
        }
        if matches!(self.frames.last(), Some(BlockFrame::Pre { .. } | BlockFrame::Blockquote { .. })) {
            return;
        }
        let is_heading = tb.len() == 2 && (tb[0] == b'h' || tb[0] == b'H') && (b'1'..=b'6').contains(&tb[1]);
        if tb.eq_ignore_ascii_case(b"div")
            || tb.eq_ignore_ascii_case(b"p")
            || tb.eq_ignore_ascii_case(b"li")
            || tb.eq_ignore_ascii_case(b"ul")
            || tb.eq_ignore_ascii_case(b"ol")
            || is_heading
        {
            let match_idx = self.frames.iter().rposition(|f| match f {
                BlockFrame::Container { is_p, .. } => (*is_p && tb.eq_ignore_ascii_case(b"p")) || (!*is_p && tb.eq_ignore_ascii_case(b"div")),
                BlockFrame::Heading { level, .. } => is_heading && *level == tb[1] - b'0',
                BlockFrame::List { ordered, .. } => (*ordered && tb.eq_ignore_ascii_case(b"ol")) || (!*ordered && tb.eq_ignore_ascii_case(b"ul")),
                BlockFrame::ListItem { .. } => tb.eq_ignore_ascii_case(b"li"),
                _ => false,
            });
            if let Some(pos) = match_idx {
                while self.frames.len() > pos {
                    if let Some(f) = self.frames.pop() {
                        finish_block_frame(f, &mut self.out, &mut self.list_depth);
                    }
                }
                self.unwind_styles_above(pos);
            }
            return;
        }
        let kind = InlineTagKind::from_bytes(tb);
        if let Some(pos) = self.style_stack.iter().rposition(|(_, k, _)| *k == kind) {
            let (_, _, prev) = self.style_stack.swap_remove(pos);
            self.style_stack.truncate(pos);
            self.cur_style = prev;
        }
    }

    fn push_newline(&mut self) {
        match self.frames.last_mut() {
            Some(BlockFrame::Pre { code, .. }) => code.push('\n'),
            Some(BlockFrame::Blockquote { text }) => text.push('\n'),
            Some(BlockFrame::Table { cur_cell, in_cell, .. }) if *in_cell => cur_cell.push('\n'),
            Some(BlockFrame::Container { checkbox: Some((_, text)), .. }) => text.push('\n'),
            Some(BlockFrame::Container { runs, .. })
            | Some(BlockFrame::Heading { runs, .. })
            | Some(BlockFrame::ListItem { runs, .. }) => {
                append_inline_run(runs, "\n", &self.cur_style);
            }
            _ => append_inline_run(&mut self.loose_runs, "\n", &self.cur_style),
        }
    }

    fn push_text_slice(&mut self, raw: &str) {
        if raw.is_empty() {
            return;
        }
        let has_amp = memchr::memchr(b'&', raw.as_bytes()).is_some();
        let has_cr = memchr::memchr(b'\r', raw.as_bytes()).is_some();
        let text: &str = if !has_amp && !has_cr {
            raw
        } else {
            self.text_scratch.clear();
            if has_amp {
                decode_entities_into(raw, true, &mut self.text_scratch);
            } else {
                self.text_scratch.push_str(raw);
            }
            if memchr::memchr(b'\r', self.text_scratch.as_bytes()).is_some() {
                normalize_cr_in_place(&mut self.text_scratch);
            }
            if self.text_scratch.is_empty() {
                return;
            }
            &self.text_scratch
        };
        match self.frames.last_mut() {
            Some(BlockFrame::Pre { code, .. }) => code.push_str(text),
            Some(BlockFrame::Blockquote { text: bq }) => bq.push_str(text),
            Some(BlockFrame::Table { cur_cell, in_cell, .. }) if *in_cell => {
                cur_cell.push_str(text);
            }
            Some(BlockFrame::Container { checkbox: Some((_, cb_text)), .. }) => {
                cb_text.push_str(text);
            }
            Some(BlockFrame::Container { runs, .. })
            | Some(BlockFrame::Heading { runs, .. })
            | Some(BlockFrame::ListItem { runs, .. }) => {
                append_inline_run(runs, text, &self.cur_style);
            }
            Some(BlockFrame::List { .. } | BlockFrame::Table { .. }) => {}
            None => {
                if !text.trim().is_empty() || !self.loose_runs.is_empty() {
                    append_inline_run(&mut self.loose_runs, text, &self.cur_style);
                }
            }
        }
    }
}

fn normalize_cr_in_place(buf: &mut String) {
    let bytes = buf.as_bytes();
    let mut out = String::with_capacity(buf.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let Some(rel) = memchr::memchr(b'\r', &bytes[i..]) else {
            out.push_str(&buf[i..]);
            break;
        };
        if rel > 0 {
            out.push_str(&buf[i..i + rel]);
        }
        out.push('\n');
        i += rel + 1;
        if i < bytes.len() && bytes[i] == b'\n' {
            i += 1;
        }
    }
    *buf = out;
}
