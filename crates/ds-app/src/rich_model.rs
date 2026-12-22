//! Structured rich-text document types with `Arc<RichBlock>` structural sharing.

use crate::rich_html::{blocks_to_html, html_to_blocks};
pub use crate::rich_undo::{EditCommand, UndoStack};
use std::sync::Arc;

/// Horizontal alignment for block elements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BlockAlign {
    #[default]
    Left,
    Center,
    Right,
}

/// Inline text run styling.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InlineStyle {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub code: bool,
    pub sub: bool,
    pub sup: bool,
    pub font_size: u8,
    pub font_family: Option<String>,
    pub color: Option<String>,
    pub bg_color: Option<String>,
    pub link: Option<String>,
}

/// Styled inline span inside a rich block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineRun {
    pub text: String,
    pub style: InlineStyle,
}

impl InlineRun {
    /// Creates an unstyled text run.
    #[must_use]
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            style: InlineStyle::default(),
        }
    }
}

/// Rich block nodes matching Note Station HTML capabilities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RichBlock {
    Paragraph {
        runs: Vec<InlineRun>,
        align: BlockAlign,
        indent: u8,
    },
    Heading {
        level: u8,
        runs: Vec<InlineRun>,
        align: BlockAlign,
    },
    BulletItem {
        runs: Vec<InlineRun>,
        indent: u8,
    },
    OrderedItem {
        index: usize,
        runs: Vec<InlineRun>,
        indent: u8,
    },
    ChecklistItem {
        checked: bool,
        text: String,
    },
    Table {
        rows: Vec<Vec<String>>,
        alignments: Vec<BlockAlign>,
    },
    CodeBlock {
        language: String,
        code: String,
    },
    Blockquote {
        text: String,
    },
    HorizontalRule,
    InlineImage {
        ref_id: String,
        alt: String,
        width_px: Option<u32>,
    },
    InlinePdf {
        pdf_ref: String,
        filename: String,
    },
}

impl RichBlock {
    /// Returns an approximate UTF-8 byte length of this block's plain text for pre-allocation.
    #[must_use]
    pub fn plain_text_len_hint(&self) -> usize {
        match self {
            Self::Paragraph { runs, .. }
            | Self::Heading { runs, .. }
            | Self::BulletItem { runs, .. }
            | Self::OrderedItem { runs, .. } => runs.iter().map(|r| r.text.len()).sum(),
            Self::ChecklistItem { text, .. } | Self::Blockquote { text } => text.len(),
            Self::CodeBlock { code, .. } => code.len(),
            Self::Table { rows, .. } => rows
                .iter()
                .map(|r| r.iter().map(String::len).sum::<usize>() + r.len().saturating_sub(1) * 3 + 1)
                .sum(),
            Self::HorizontalRule => 3,
            Self::InlineImage { alt, ref_id, .. } => {
                if alt.is_empty() { 9 + ref_id.len() } else { alt.len() }
            }
            Self::InlinePdf { filename, pdf_ref } => {
                if filename.is_empty() { 7 + pdf_ref.len() } else { filename.len() }
            }
        }
    }

    /// Appends this block's plain text directly into `out` without intermediate allocations.
    pub fn append_plain_text(&self, out: &mut String) {
        match self {
            Self::Paragraph { runs, .. }
            | Self::Heading { runs, .. }
            | Self::BulletItem { runs, .. }
            | Self::OrderedItem { runs, .. } => {
                for r in runs {
                    out.push_str(&r.text);
                }
            }
            Self::ChecklistItem { text, .. } | Self::Blockquote { text } => out.push_str(text),
            Self::CodeBlock { code, .. } => out.push_str(code),
            Self::Table { rows, .. } => {
                for (r_idx, row) in rows.iter().enumerate() {
                    if r_idx > 0 {
                        out.push('\n');
                    }
                    for (c_idx, cell) in row.iter().enumerate() {
                        if c_idx > 0 {
                            out.push_str(" | ");
                        }
                        out.push_str(cell);
                    }
                }
            }
            Self::HorizontalRule => out.push_str("---"),
            Self::InlineImage { alt, ref_id, .. } => {
                if alt.is_empty() {
                    out.push_str("[Image ");
                    out.push_str(ref_id);
                    out.push(']');
                } else {
                    out.push_str(alt);
                }
            }
            Self::InlinePdf { filename, pdf_ref } => {
                if filename.is_empty() {
                    out.push_str("[PDF ");
                    out.push_str(pdf_ref);
                    out.push(']');
                } else {
                    out.push_str(filename);
                }
            }
        }
    }

    /// Returns whether this block produces non-empty plain text.
    #[must_use]
    pub fn has_non_empty_text(&self) -> bool {
        match self {
            Self::Paragraph { runs, .. }
            | Self::Heading { runs, .. }
            | Self::BulletItem { runs, .. }
            | Self::OrderedItem { runs, .. } => runs.iter().any(|r| !r.text.is_empty()),
            Self::ChecklistItem { text, .. } | Self::Blockquote { text } => !text.is_empty(),
            Self::CodeBlock { code, .. } => !code.is_empty(),
            Self::Table { rows, .. } => rows.len() > 1 || rows.iter().any(|r| r.len() > 1 || r.iter().any(|c| !c.is_empty())),
            Self::HorizontalRule | Self::InlineImage { .. } | Self::InlinePdf { .. } => true,
        }
    }

    /// Returns the plain text of this block for editing and search.
    #[must_use]
    pub fn plain_text(&self) -> String {
        let mut out = String::with_capacity(self.plain_text_len_hint());
        self.append_plain_text(&mut out);
        out
    }

    /// Returns immutable slice of inline runs if this block supports rich spans.
    #[must_use]
    pub fn runs(&self) -> Option<&[InlineRun]> {
        match self {
            Self::Paragraph { runs, .. }
            | Self::Heading { runs, .. }
            | Self::BulletItem { runs, .. }
            | Self::OrderedItem { runs, .. } => Some(runs),
            _ => None,
        }
    }

    /// Returns mutable vector of inline runs if this block supports rich spans.
    pub fn runs_mut(&mut self) -> Option<&mut Vec<InlineRun>> {
        match self {
            Self::Paragraph { runs, .. }
            | Self::Heading { runs, .. }
            | Self::BulletItem { runs, .. }
            | Self::OrderedItem { runs, .. } => Some(runs),
            _ => None,
        }
    }

    /// Creates an empty rectangular table of `rows` × `cols` with left-aligned columns.
    #[must_use]
    pub fn new_table(rows: usize, cols: usize) -> Self {
        let rc = rows.clamp(1, crate::rich_table::MAX_TABLE_ROWS);
        let cc = cols.clamp(1, crate::rich_table::MAX_TABLE_COLS);
        Self::Table {
            rows: vec![vec![String::new(); cc]; rc],
            alignments: vec![BlockAlign::Left; cc],
        }
    }

    /// Builds a normalized [`RichBlock::Table`] from existing `rows` and column `alignments`.
    #[must_use]
    pub fn table_from_rows(
        mut rows: Vec<Vec<String>>,
        mut alignments: Vec<BlockAlign>,
    ) -> Self {
        crate::rich_table::normalize_table(&mut rows, &mut alignments);
        Self::Table { rows, alignments }
    }
}

/// Structured rich-text document edited in `EditorView` using `Arc<RichBlock>` structural sharing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RichDocument {
    pub blocks: Vec<Arc<RichBlock>>,
}

impl RichDocument {
    /// Creates an empty single-paragraph document.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            blocks: vec![Arc::new(RichBlock::Paragraph {
                runs: vec![InlineRun::plain("")],
                align: BlockAlign::Left,
                indent: 0,
            })],
        }
    }

    /// Returns an immutable reference to the block at `idx`.
    #[must_use]
    pub fn block(&self, idx: usize) -> Option<&RichBlock> {
        self.blocks.get(idx).map(Arc::as_ref)
    }

    /// Returns a mutable reference to the block at `idx` using copy-on-write (`Arc::make_mut`).
    pub fn block_mut(&mut self, idx: usize) -> Option<&mut RichBlock> {
        self.blocks.get_mut(idx).map(Arc::make_mut)
    }

    /// Appends a block wrapped in `Arc`.
    pub fn push_block(&mut self, block: RichBlock) {
        self.blocks.push(Arc::new(block));
    }

    /// Inserts a block wrapped in `Arc` at `idx`.
    pub fn insert_block(&mut self, idx: usize, block: RichBlock) {
        self.blocks.insert(idx, Arc::new(block));
    }

    /// Concatenates the full plain text of all non-empty blocks separated by newlines.
    #[must_use]
    pub fn plain_text(&self) -> String {
        let hint: usize = self
            .blocks
            .iter()
            .map(|b| b.plain_text_len_hint() + 1)
            .sum();
        let mut out = String::with_capacity(hint);
        for b in &self.blocks {
            let prev_len = out.len();
            if prev_len > 0 {
                out.push('\n');
            }
            b.append_plain_text(&mut out);
            if prev_len > 0 && out.len() == prev_len + 1 {
                out.pop();
            }
        }
        out
    }

    /// Returns `true` when any block contains copyable non-whitespace text without allocating.
    #[must_use]
    pub fn has_non_empty_text(&self) -> bool {
        self.blocks.iter().any(|b| match b.as_ref() {
            RichBlock::Paragraph { runs, .. }
            | RichBlock::Heading { runs, .. }
            | RichBlock::BulletItem { runs, .. }
            | RichBlock::OrderedItem { runs, .. } => runs.iter().any(|r| !r.text.trim().is_empty()),
            RichBlock::ChecklistItem { text, .. } | RichBlock::Blockquote { text } => {
                !text.trim().is_empty()
            }
            RichBlock::CodeBlock { code, .. } => !code.trim().is_empty(),
            RichBlock::Table { rows, .. } => rows
                .iter()
                .any(|r| r.len() > 1 || r.iter().any(|c| !c.trim().is_empty())),
            RichBlock::HorizontalRule
            | RichBlock::InlineImage { .. }
            | RichBlock::InlinePdf { .. } => true,
        })
    }

    /// Parses Note Station HTML into a structured [`RichDocument`].
    #[must_use]
    pub fn from_html(html: &str) -> Self {
        let mut blocks = html_to_blocks(html);
        if blocks.is_empty() {
            Self::empty()
        } else {
            renumber_ordered_lists(&mut blocks);
            Self { blocks }
        }
    }

    /// Serializes this document directly into canonical sanitized Note Station HTML.
    #[must_use]
    pub fn to_html(&self) -> String {
        blocks_to_html(&self.blocks)
    }

    /// Extracts up to `max_chars` of normalized plain-text preview directly from `blocks`
    /// without serializing HTML, stopping as soon as `max_chars` is reached.
    #[must_use]
    pub fn plain_brief(&self, max_chars: usize) -> String {
        if max_chars == 0 {
            return String::new();
        }
        let mut out = String::with_capacity(max_chars.min(256) * 2);
        let mut char_count = 0usize;
        let mut pending_space = false;

        for block in &self.blocks {
            let full = match block.as_ref() {
                RichBlock::Paragraph { runs, .. }
                | RichBlock::Heading { runs, .. }
                | RichBlock::BulletItem { runs, .. }
                | RichBlock::OrderedItem { runs, .. } => {
                    let mut hit = false;
                    for run in runs {
                        if push_brief_str(
                            &run.text,
                            max_chars,
                            &mut out,
                            &mut char_count,
                            &mut pending_space,
                        ) {
                            hit = true;
                            break;
                        }
                    }
                    hit
                }
                RichBlock::ChecklistItem { text, .. } | RichBlock::Blockquote { text } => {
                    push_brief_str(text, max_chars, &mut out, &mut char_count, &mut pending_space)
                }
                RichBlock::CodeBlock { code, .. } => {
                    push_brief_str(code, max_chars, &mut out, &mut char_count, &mut pending_space)
                }
                RichBlock::Table { rows, .. } => {
                    let mut hit = false;
                    'rows: for row in rows {
                        for cell in row {
                            if push_brief_str(
                                cell,
                                max_chars,
                                &mut out,
                                &mut char_count,
                                &mut pending_space,
                            ) {
                                hit = true;
                                break 'rows;
                            }
                            if !out.is_empty() {
                                pending_space = true;
                            }
                        }
                    }
                    hit
                }
                RichBlock::HorizontalRule
                | RichBlock::InlineImage { .. }
                | RichBlock::InlinePdf { .. } => false,
            };
            if full {
                break;
            }
            if !out.is_empty() {
                pending_space = true;
            }
        }
        out
    }
}

/// Renumbers contiguous runs of [`RichBlock::OrderedItem`] per indentation level (`1, 2, 3...`),
/// resetting nested levels on shallower items and resetting all counters across non-list blocks.
pub fn renumber_ordered_lists(blocks: &mut [Arc<RichBlock>]) {
    let mut counters = [0usize; 8];
    for block in blocks.iter_mut() {
        match block.as_ref() {
            RichBlock::OrderedItem { index, indent, .. } => {
                let lvl = usize::from((*indent).min(7));
                for c in &mut counters[lvl + 1..] {
                    *c = 0;
                }
                counters[lvl] += 1;
                let expected = counters[lvl];
                if *index != expected
                    && let RichBlock::OrderedItem { index: dst, .. } = Arc::make_mut(block)
                {
                    *dst = expected;
                }
            }
            RichBlock::BulletItem { indent, .. } => {
                let lvl = usize::from((*indent).min(7));
                for c in &mut counters[lvl..] {
                    *c = 0;
                }
            }
            _ => counters = [0; 8],
        }
    }
}

fn push_brief_str(
    s: &str,
    max_chars: usize,
    out: &mut String,
    char_count: &mut usize,
    pending_space: &mut bool,
) -> bool {
    for ch in s.chars() {
        if ch.is_whitespace() || ch == '\u{00a0}' {
            if !out.is_empty() {
                *pending_space = true;
            }
            continue;
        }
        if *pending_space {
            if *char_count >= max_chars {
                return true;
            }
            out.push(' ');
            *char_count += 1;
            *pending_space = false;
        }
        if *char_count >= max_chars {
            return true;
        }
        out.push(ch);
        *char_count += 1;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_brief_streams_and_stops_at_max_chars() {
        let mut doc = RichDocument::default();
        doc.push_block(RichBlock::Heading {
            level: 1,
            runs: vec![InlineRun::plain("  Hello   World  ")],
            align: BlockAlign::Left,
        });
        doc.push_block(RichBlock::Paragraph {
            runs: vec![InlineRun::plain("Second "), InlineRun::plain("block")],
            align: BlockAlign::Left,
            indent: 0,
        });
        assert_eq!(doc.plain_brief(120), "Hello World Second block");
        assert_eq!(doc.plain_brief(11), "Hello World");
        assert_eq!(doc.plain_brief(0), "");
        assert_eq!(doc.plain_text(), "  Hello   World  \nSecond block");
    }
}
