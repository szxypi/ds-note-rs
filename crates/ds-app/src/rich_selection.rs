//! Multi-block RichText selection state and single-pass plain-text extraction.

use crate::rich_model::RichDocument;
use crate::text_input_utf16::clamp_char_boundary;

/// Cross-paragraph selection anchored on `(anchor_block, anchor_byte)` and extending to `head_block`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RichBlockSelection {
    pub anchor_block: usize,
    /// Optional byte offset within `anchor_block`'s plain text (`None` selects the whole anchor block).
    pub anchor_byte: Option<usize>,
    pub head_block: usize,
}

impl RichBlockSelection {
    /// Returns a full-document selection covering all blocks when `block_count > 1`.
    #[must_use]
    pub fn all(block_count: usize) -> Option<Self> {
        (block_count > 1).then_some(Self {
            anchor_block: 0,
            anchor_byte: None,
            head_block: block_count - 1,
        })
    }

    /// Returns `true` when the selection spans more than a single block.
    #[must_use]
    pub fn is_multi_block(&self) -> bool {
        self.anchor_block != self.head_block
    }

    /// Returns ordered inclusive `(start_block, end_block)` bounds.
    #[must_use]
    pub fn block_range(&self) -> (usize, usize) {
        (
            self.anchor_block.min(self.head_block),
            self.anchor_block.max(self.head_block),
        )
    }

    /// Returns `true` when `idx` falls inside the inclusive block range.
    #[must_use]
    pub fn contains_block(&self, idx: usize) -> bool {
        let (lo, hi) = self.block_range();
        idx >= lo && idx <= hi
    }

    /// Extracts plain text across the selected block range in a single pre-allocated `String`.
    #[must_use]
    pub fn extract_text(&self, doc: &RichDocument) -> String {
        if doc.blocks.is_empty() {
            return String::new();
        }
        let max_idx = doc.blocks.len() - 1;
        let (lo, hi) = self.block_range();
        let lo = lo.min(max_idx);
        let hi = hi.min(max_idx);
        if lo > hi {
            return String::new();
        }

        let hint: usize = doc.blocks[lo..=hi]
            .iter()
            .map(|b| b.plain_text_len_hint() + 1)
            .sum();
        let mut out = String::with_capacity(hint);

        for idx in lo..=hi {
            let Some(block) = doc.block(idx) else {
                continue;
            };
            if idx == self.anchor_block
                && let Some(anchor_byte) = self.anchor_byte
            {
                let blk_text = block.plain_text();
                let b = clamp_char_boundary(&blk_text, anchor_byte);
                let slice = if self.head_block > self.anchor_block {
                    &blk_text[b..]
                } else if self.head_block < self.anchor_block {
                    &blk_text[..b]
                } else {
                    &blk_text[..]
                };
                if !slice.is_empty() {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(slice);
                }
            } else {
                let prev_len = out.len();
                if prev_len > 0 {
                    out.push('\n');
                }
                block.append_plain_text(&mut out);
                if prev_len > 0 && out.len() == prev_len + 1 {
                    out.pop();
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::RichBlockSelection;
    use crate::rich_model::{BlockAlign, InlineRun, RichBlock, RichDocument};

    fn sample_doc() -> RichDocument {
        let mut doc = RichDocument::default();
        doc.push_block(RichBlock::Heading {
            level: 1,
            runs: vec![InlineRun::plain("AI编程提示词")],
            align: BlockAlign::Left,
        });
        doc.push_block(RichBlock::Paragraph {
            runs: vec![InlineRun::plain("逐个分析每个禅道bug，确认是否修复。")],
            align: BlockAlign::Left,
            indent: 0,
        });
        doc.push_block(RichBlock::Paragraph {
            runs: vec![InlineRun::plain("")],
            align: BlockAlign::Left,
            indent: 0,
        });
        doc.push_block(RichBlock::Paragraph {
            runs: vec![
                InlineRun::plain("注意你的主要任务是分析、"),
                InlineRun::plain("编排、验证和拍板。"),
            ],
            align: BlockAlign::Left,
            indent: 0,
        });
        doc.push_block(RichBlock::table_from_rows(
            vec![
                vec!["ColA".to_owned(), "ColB".to_owned()],
                vec!["V1".to_owned(), "V2".to_owned()],
            ],
            Vec::new(),
        ));
        doc.push_block(RichBlock::CodeBlock {
            language: "rust".to_owned(),
            code: "let x = 1;".to_owned(),
        });
        doc
    }

    #[test]
    fn downward_drag_slices_from_anchor_byte_to_head_block() {
        let doc = sample_doc();
        let b1 = doc.block(1).unwrap().plain_text();
        let byte_off = b1.find("确认").unwrap();
        let sel = RichBlockSelection {
            anchor_block: 1,
            anchor_byte: Some(byte_off),
            head_block: 3,
        };
        assert!(sel.is_multi_block());
        assert_eq!(sel.block_range(), (1, 3));
        assert!(sel.contains_block(2));
        assert!(!sel.contains_block(4));
        assert_eq!(
            sel.extract_text(&doc),
            "确认是否修复。\n注意你的主要任务是分析、编排、验证和拍板。"
        );
    }

    #[test]
    fn upward_drag_slices_to_anchor_byte_and_handles_zero_byte_cleanly() {
        let doc = sample_doc();
        let b3 = doc.block(3).unwrap().plain_text();
        let mid_off = b3.find("编排").unwrap();
        let sel = RichBlockSelection {
            anchor_block: 3,
            anchor_byte: Some(mid_off),
            head_block: 1,
        };
        assert_eq!(sel.block_range(), (1, 3));
        assert_eq!(
            sel.extract_text(&doc),
            "逐个分析每个禅道bug，确认是否修复。\n注意你的主要任务是分析、"
        );

        let sel_zero = RichBlockSelection {
            anchor_block: 3,
            anchor_byte: Some(0),
            head_block: 1,
        };
        assert_eq!(
            sel_zero.extract_text(&doc),
            "逐个分析每个禅道bug，确认是否修复。"
        );

        let sel_end = RichBlockSelection {
            anchor_block: 3,
            anchor_byte: Some(b3.len()),
            head_block: 0,
        };
        assert_eq!(
            sel_end.extract_text(&doc),
            "AI编程提示词\n逐个分析每个禅道bug，确认是否修复。\n注意你的主要任务是分析、编排、验证和拍板。"
        );
    }

    #[test]
    fn all_and_full_block_selection_handle_tables_code_and_clamping() {
        let doc = sample_doc();
        let all = RichBlockSelection::all(doc.blocks.len()).unwrap();
        assert_eq!(all.extract_text(&doc), doc.plain_text());
        assert!(RichBlockSelection::all(1).is_none());

        let clamped = RichBlockSelection {
            anchor_block: 4,
            anchor_byte: None,
            head_block: 99,
        };
        assert_eq!(
            clamped.extract_text(&doc),
            "ColA | ColB\nV1 | V2\nlet x = 1;"
        );
    }

    #[test]
    fn rich_document_plain_text_matches_legacy_semantics() {
        let doc = sample_doc();
        let legacy: String = doc
            .blocks
            .iter()
            .map(|b| b.plain_text())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(doc.plain_text(), legacy);
    }
}
