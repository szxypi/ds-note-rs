//! Frame and inline-tag state types for the streaming HTML parser in [`super::rich_html`].

use crate::rich_model::{BlockAlign, InlineRun, InlineStyle, RichBlock};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum InlineTagKind {
    B,
    Strong,
    I,
    Em,
    U,
    S,
    Del,
    Strike,
    Code,
    Sub,
    Sup,
    A,
    Span,
    Font,
    Other,
}

impl InlineTagKind {
    pub fn from_bytes(tag: &[u8]) -> Self {
        if tag.eq_ignore_ascii_case(b"b") {
            Self::B
        } else if tag.eq_ignore_ascii_case(b"strong") {
            Self::Strong
        } else if tag.eq_ignore_ascii_case(b"i") {
            Self::I
        } else if tag.eq_ignore_ascii_case(b"em") {
            Self::Em
        } else if tag.eq_ignore_ascii_case(b"u") {
            Self::U
        } else if tag.eq_ignore_ascii_case(b"s") {
            Self::S
        } else if tag.eq_ignore_ascii_case(b"del") {
            Self::Del
        } else if tag.eq_ignore_ascii_case(b"strike") {
            Self::Strike
        } else if tag.eq_ignore_ascii_case(b"code") {
            Self::Code
        } else if tag.eq_ignore_ascii_case(b"sub") {
            Self::Sub
        } else if tag.eq_ignore_ascii_case(b"sup") {
            Self::Sup
        } else if tag.eq_ignore_ascii_case(b"a") {
            Self::A
        } else if tag.eq_ignore_ascii_case(b"span") {
            Self::Span
        } else if tag.eq_ignore_ascii_case(b"font") {
            Self::Font
        } else {
            Self::Other
        }
    }
}

pub(crate) enum BlockFrame {
    Container {
        is_p: bool,
        align: BlockAlign,
        indent: u8,
        runs: Vec<InlineRun>,
        checkbox: Option<(bool, String)>,
        had_nested_block: bool,
        list_marker: Option<(bool, usize, u8)>,
    },
    Heading {
        level: u8,
        align: BlockAlign,
        runs: Vec<InlineRun>,
    },
    List {
        ordered: bool,
        next_idx: usize,
        indent: u8,
        prev_list_depth: u8,
    },
    ListItem {
        ordered: bool,
        index: usize,
        indent: u8,
        runs: Vec<InlineRun>,
        flushed: bool,
    },
    Pre {
        language: String,
        code: String,
    },
    Blockquote {
        text: String,
    },
    Table {
        rows: Vec<Vec<String>>,
        alignments: Vec<BlockAlign>,
        cur_row: Vec<String>,
        cur_cell: String,
        in_cell: bool,
    },
}

pub(crate) fn finish_block_frame(
    frame: BlockFrame,
    out: &mut Vec<Arc<RichBlock>>,
    list_depth: &mut u8,
) {
    match frame {
        BlockFrame::Container {
            align,
            indent,
            mut runs,
            checkbox,
            had_nested_block,
            list_marker,
            ..
        } => {
            if let Some((checked, text)) = checkbox {
                out.push(Arc::new(RichBlock::ChecklistItem {
                    checked,
                    text: text.trim_start().to_owned(),
                }));
            } else if let Some((ordered, index, li_indent)) = list_marker {
                if runs.iter().any(|r| !r.text.trim().is_empty()) {
                    out.push(Arc::new(if ordered {
                        RichBlock::OrderedItem {
                            index,
                            runs,
                            indent: li_indent,
                        }
                    } else {
                        RichBlock::BulletItem {
                            runs,
                            indent: li_indent,
                        }
                    }));
                }
            } else if !runs.is_empty() || !had_nested_block {
                if runs.is_empty() {
                    runs.push(InlineRun::plain(""));
                }
                out.push(Arc::new(RichBlock::Paragraph {
                    runs,
                    align,
                    indent,
                }));
            }
        }
        BlockFrame::Heading {
            level,
            align,
            mut runs,
        } => {
            if runs.is_empty() {
                runs.push(InlineRun::plain(""));
            }
            out.push(Arc::new(RichBlock::Heading { level, runs, align }));
        }
        BlockFrame::List {
            prev_list_depth, ..
        } => {
            *list_depth = prev_list_depth;
        }
        BlockFrame::ListItem {
            ordered,
            index,
            indent,
            mut runs,
            flushed,
        } => {
            if !flushed {
                if runs.is_empty() {
                    runs.push(InlineRun::plain(""));
                }
                if ordered {
                    out.push(Arc::new(RichBlock::OrderedItem {
                        index,
                        runs,
                        indent,
                    }));
                } else {
                    out.push(Arc::new(RichBlock::BulletItem { runs, indent }));
                }
            }
        }
        BlockFrame::Pre { language, code } => {
            out.push(Arc::new(RichBlock::CodeBlock { language, code }));
        }
        BlockFrame::Blockquote { text } => {
            out.push(Arc::new(RichBlock::Blockquote {
                text: text.trim().to_owned(),
            }));
        }
        BlockFrame::Table {
            mut rows,
            alignments,
            cur_row,
            ..
        } => {
            if !cur_row.is_empty() {
                rows.push(cur_row);
            }
            if !rows.is_empty() {
                out.push(Arc::new(RichBlock::table_from_rows(rows, alignments)));
            }
        }
    }
}

pub(crate) fn append_inline_run(out: &mut Vec<InlineRun>, text: &str, style: &InlineStyle) {
    if let Some(last) = out.last_mut()
        && last.style == *style
    {
        last.text.push_str(text);
    } else {
        out.push(InlineRun {
            text: text.to_owned(),
            style: style.clone(),
        });
    }
}

pub(crate) fn find_comment_end(bytes: &[u8]) -> Option<usize> {
    let mut i = 0usize;
    while i + 2 < bytes.len() {
        let rel = memchr::memchr(b'-', &bytes[i..bytes.len() - 2])?;
        let pos = i + rel;
        if bytes[pos + 1] == b'-' && bytes[pos + 2] == b'>' {
            return Some(pos);
        }
        i = pos + 1;
    }
    None
}
