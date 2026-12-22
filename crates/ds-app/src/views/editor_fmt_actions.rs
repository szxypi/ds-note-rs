//! Rich-text block formatting & Markdown snippet mutation helpers for `editor_toolbar`.

use crate::markdown_edit::{
    apply_markdown_format_action, toggle_blockquote_lines, toggle_inline_wrap,
};
use crate::rich_model::{BlockAlign, InlineRun, InlineStyle, RichBlock};
use crate::rich_ops::apply_style_to_range;
use crate::state::{AppState, EditorMode};
use crate::views::editor_toolbar::EditorToolbarAction;
use std::ops::Range;

/// Applies a formatting mutation to the focused block and selection range in `AppState`.
/// Returns `true` if `state.editor_doc` was mutated.
pub fn apply_formatting_action(
    state: &mut AppState,
    block_idx: usize,
    sel_range: Range<usize>,
    action: &EditorToolbarAction,
) -> bool {
    if state.editor_mode != EditorMode::RichText {
        return false;
    }
    match action {
        EditorToolbarAction::SetHeading(lvl) => {
            if matches!(
                state.editor_doc.block(block_idx),
                None | Some(
                    RichBlock::Table { .. }
                        | RichBlock::InlineImage { .. }
                        | RichBlock::InlinePdf { .. }
                        | RichBlock::HorizontalRule
                )
            ) {
                return false;
            }
            state.mutate_editor_block(block_idx, |block| {
                let runs = block
                    .runs()
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| vec![InlineRun::plain(block.plain_text())]);
                *block = if *lvl == 0 {
                    RichBlock::Paragraph {
                        runs,
                        align: BlockAlign::Left,
                        indent: 0,
                    }
                } else {
                    RichBlock::Heading {
                        level: *lvl,
                        runs,
                        align: BlockAlign::Left,
                    }
                };
            })
        }
        EditorToolbarAction::SetAlign(align) => {
            state.mutate_editor_block(block_idx, |block| {
                if let RichBlock::Paragraph { align: a, .. } | RichBlock::Heading { align: a, .. } =
                    block
                {
                    *a = *align;
                }
            })
        }
        EditorToolbarAction::ChangeIndent(delta) => {
            state.mutate_editor_block(block_idx, |block| {
                if let RichBlock::Paragraph { indent, .. }
                | RichBlock::BulletItem { indent, .. }
                | RichBlock::OrderedItem { indent, .. } = block
                {
                    *indent = ((*indent as i16 + *delta).clamp(0, 6)) as u8;
                }
            })
        }
        EditorToolbarAction::ToggleBold
        | EditorToolbarAction::ToggleItalic
        | EditorToolbarAction::ToggleUnderline
        | EditorToolbarAction::ToggleStrike
        | EditorToolbarAction::ToggleSub
        | EditorToolbarAction::ToggleSup
        | EditorToolbarAction::ToggleInlineCode
        | EditorToolbarAction::ToggleHighlight
        | EditorToolbarAction::ClearFormat
        | EditorToolbarAction::SetFontFamily(_)
        | EditorToolbarAction::SetFontSize(_)
        | EditorToolbarAction::AdjustFontSize(_) => {
            let base_sz = state.settings.font_size.clamp(12, 32);
            state.mutate_editor_block(block_idx, |block| {
                if let Some(runs) = block.runs_mut() {
                    apply_style_to_range(runs, sel_range, |s| match action {
                        EditorToolbarAction::ToggleBold => s.bold = !s.bold,
                        EditorToolbarAction::ToggleItalic => s.italic = !s.italic,
                        EditorToolbarAction::ToggleUnderline => s.underline = !s.underline,
                        EditorToolbarAction::ToggleStrike => s.strikethrough = !s.strikethrough,
                        EditorToolbarAction::ToggleInlineCode => s.code = !s.code,
                        EditorToolbarAction::ToggleHighlight => {
                            s.bg_color = if s.bg_color.is_some() {
                                None
                            } else {
                                Some("#FEF08A".to_owned())
                            };
                        }
                        EditorToolbarAction::ToggleSub => {
                            s.sub = !s.sub;
                            if s.sub {
                                s.sup = false;
                            }
                        }
                        EditorToolbarAction::ToggleSup => {
                            s.sup = !s.sup;
                            if s.sup {
                                s.sub = false;
                            }
                        }
                        EditorToolbarAction::ClearFormat => *s = InlineStyle::default(),
                        EditorToolbarAction::SetFontFamily(fam) => s.font_family = fam.clone(),
                        EditorToolbarAction::SetFontSize(sz) => s.font_size = (*sz).clamp(12, 32),
                        EditorToolbarAction::AdjustFontSize(delta) => {
                            let cur = if s.font_size == 0 { base_sz } else { s.font_size };
                            s.font_size = ((cur as i16 + i16::from(*delta)).clamp(12, 32)) as u8;
                        }
                        _ => {}
                    });
                }
            })
        }
        EditorToolbarAction::ToggleBlockquote => {
            if matches!(
                state.editor_doc.block(block_idx),
                None | Some(
                    RichBlock::Table { .. }
                        | RichBlock::InlineImage { .. }
                        | RichBlock::InlinePdf { .. }
                        | RichBlock::HorizontalRule
                )
            ) {
                return false;
            }
            state.mutate_editor_block(block_idx, |block| {
                *block = match block {
                    RichBlock::Blockquote { text } => RichBlock::Paragraph {
                        runs: vec![InlineRun::plain(text.clone())],
                        align: BlockAlign::Left,
                        indent: 0,
                    },
                    _ => RichBlock::Blockquote {
                        text: block.plain_text(),
                    },
                };
            })
        }
        EditorToolbarAction::InsertChecklist => {
            let at = (block_idx + 1).min(state.editor_doc.blocks.len());
            state.insert_editor_block(
                at,
                RichBlock::ChecklistItem {
                    checked: false,
                    text: String::new(),
                },
            );
            true
        }
        EditorToolbarAction::InsertBullet => {
            let at = (block_idx + 1).min(state.editor_doc.blocks.len());
            state.insert_editor_block(
                at,
                RichBlock::BulletItem {
                    runs: vec![InlineRun::plain("")],
                    indent: 0,
                },
            );
            true
        }
        EditorToolbarAction::InsertOrdered => {
            let at = (block_idx + 1).min(state.editor_doc.blocks.len());
            let next_num = match state.editor_doc.block(block_idx) {
                Some(RichBlock::OrderedItem { index, .. }) => index + 1,
                _ => 1,
            };
            state.insert_editor_block(
                at,
                RichBlock::OrderedItem {
                    index: next_num,
                    runs: vec![InlineRun::plain("")],
                    indent: 0,
                },
            );
            true
        }
        EditorToolbarAction::InsertTable => {
            let at = (block_idx + 1).min(state.editor_doc.blocks.len());
            state.insert_editor_block(
                at,
                RichBlock::new_table(
                    crate::rich_table::DEFAULT_TABLE_ROWS,
                    crate::rich_table::DEFAULT_TABLE_COLS,
                ),
            );
            true
        }
        EditorToolbarAction::InsertCodeBlock => {
            let at = (block_idx + 1).min(state.editor_doc.blocks.len());
            state.insert_editor_block(
                at,
                RichBlock::CodeBlock {
                    language: String::new(),
                    code: String::new(),
                },
            );
            true
        }
        EditorToolbarAction::InsertHr => {
            let at = (block_idx + 1).min(state.editor_doc.blocks.len());
            state.insert_editor_block(at, RichBlock::HorizontalRule);
            true
        }
        _ => false,
    }
}

/// Applies an [`EditorToolbarAction`] (including inline code, highlight, and blockquote) to raw Markdown.
#[must_use]
pub fn apply_markdown_toolbar_edit(
    text: &str,
    sel: Range<usize>,
    action: &EditorToolbarAction,
    clipboard_url: Option<&str>,
) -> Option<(String, Range<usize>)> {
    match action {
        EditorToolbarAction::ToggleInlineCode => Some(toggle_inline_wrap(text, sel, "`")),
        EditorToolbarAction::ToggleHighlight => Some(toggle_inline_wrap(text, sel, "==")),
        EditorToolbarAction::ToggleBlockquote => Some(toggle_blockquote_lines(text, sel)),
        _ => apply_markdown_format_action(text, sel, action, clipboard_url),
    }
}

/// Inserts or wraps Markdown syntax around `sel` in `text`, returning `(new_text, new_cursor)`.
#[must_use]
pub fn apply_markdown_format_snippet(
    text: &str,
    sel: Range<usize>,
    action: &EditorToolbarAction,
) -> Option<(String, usize)> {
    apply_markdown_toolbar_edit(text, sel, action, None).map(|(next, range)| (next, range.end))
}

#[cfg(test)]
mod tests {
    use super::apply_formatting_action;
    use crate::rich_model::{BlockAlign, InlineRun, RichBlock, RichDocument};
    use crate::state::{AppState, EditorMode};
    use crate::views::editor_toolbar::EditorToolbarAction;
    use std::sync::Arc;

    fn para(s: &str) -> Arc<RichBlock> {
        Arc::new(RichBlock::Paragraph {
            runs: vec![InlineRun::plain(s)],
            align: BlockAlign::Left,
            indent: 0,
        })
    }

    #[test]
    fn rich_text_formatting_converts_paragraph_and_applies_inline_style() {
        let mut state = AppState::with_demo_store();
        state.editor_mode = EditorMode::RichText;
        state.editor_doc = RichDocument {
            blocks: vec![para("Hello")],
        };

        apply_formatting_action(&mut state, 0, 0..5, &EditorToolbarAction::ToggleBold);
        assert!(state.editor_doc.blocks[0].runs().unwrap()[0].style.bold);

        apply_formatting_action(&mut state, 0, 0..0, &EditorToolbarAction::SetHeading(2));
        assert!(matches!(
            state.editor_doc.blocks[0].as_ref(),
            RichBlock::Heading { level: 2, .. }
        ));

        apply_formatting_action(&mut state, 0, 0..0, &EditorToolbarAction::ToggleBlockquote);
        assert!(matches!(
            state.editor_doc.blocks[0].as_ref(),
            RichBlock::Blockquote { text } if text == "Hello"
        ));
    }

    #[test]
    fn formatting_action_ignored_outside_rich_text_mode() {
        let mut state = AppState::with_demo_store();
        state.editor_doc = RichDocument {
            blocks: vec![para("Hello")],
        };
        state.editor_dirty = false;
        state.editor_mode = EditorMode::MarkdownSplit;

        apply_formatting_action(&mut state, 0, 0..5, &EditorToolbarAction::ToggleUnderline);
        assert!(!state.editor_doc.blocks[0].runs().unwrap()[0].style.underline);
        assert!(!state.editor_dirty);
    }

    #[test]
    fn set_heading_and_blockquote_do_not_flatten_table_image_or_hr() {
        let mut state = AppState::with_demo_store();
        state.editor_mode = EditorMode::RichText;
        let table = Arc::new(RichBlock::table_from_rows(
            vec![vec!["A".into(), "B".into()], vec!["1".into(), "2".into()]],
            Vec::new(),
        ));
        let img = Arc::new(RichBlock::InlineImage {
            ref_id: "ref_1".into(),
            alt: "diagram".into(),
            width_px: Some(320),
        });
        let hr = Arc::new(RichBlock::HorizontalRule);
        state.editor_doc = RichDocument {
            blocks: vec![table.clone(), img.clone(), hr.clone()],
        };
        state.editor_dirty = false;

        for idx in 0..3 {
            apply_formatting_action(&mut state, idx, 0..0, &EditorToolbarAction::SetHeading(1));
            apply_formatting_action(&mut state, idx, 0..0, &EditorToolbarAction::ToggleBlockquote);
        }

        assert_eq!(state.editor_doc.blocks[0], table);
        assert_eq!(state.editor_doc.blocks[1], img);
        assert_eq!(state.editor_doc.blocks[2], hr);
        assert!(!state.editor_dirty);
    }
}
