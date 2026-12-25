//! Editor block removal and adjacent-block merge operations with undo/redo on [`AppState`].

use crate::rich_input_rules::{BlockConvertKind, split_runs_at_byte};
use crate::rich_model::{BlockAlign, InlineRun, RichBlock};
use crate::rich_ops::{apply_style_to_range, merge_adjacent_runs};
use crate::state::AppState;
use crate::text_input_utf16::clamp_char_boundary;
use std::ops::Range;
use std::sync::Arc;

impl AppState {
    /// Removes editor block `idx`, pushing a `ReplaceAll` undo entry and keeping at least one `Paragraph`.
    pub fn remove_editor_block(&mut self, idx: usize) -> bool {
        if idx >= self.editor_doc.blocks.len() {
            return false;
        }
        let old_title = self.editor_title.clone();
        let old_blocks = self.editor_doc.blocks.clone();
        self.editor_doc.blocks.remove(idx);
        if self.editor_doc.blocks.is_empty() {
            self.editor_doc.push_block(RichBlock::Paragraph {
                runs: vec![InlineRun::plain("")],
                align: BlockAlign::Left,
                indent: 0,
            });
        }
        crate::rich_model::renumber_ordered_lists(&mut self.editor_doc.blocks);
        let new_blocks = self.editor_doc.blocks.clone();
        self.editor_undo
            .push_replace_all(old_title.clone(), old_blocks, old_title, new_blocks);
        self.mark_editor_dirty();
        true
    }

    /// Handles Backspace at start of block `idx`: unwraps list/heading/quote or merges into `idx - 1`.
    /// Returns `Some((target_block_idx, cursor_byte_offset))` if the document changed.
    pub fn merge_editor_block_with_prev(&mut self, idx: usize) -> Option<(usize, usize)> {
        let cur = self.editor_doc.blocks.get(idx)?.clone();
        let old_title = self.editor_title.clone();
        let old_blocks = self.editor_doc.blocks.clone();

        match cur.as_ref() {
            RichBlock::Paragraph {
                runs,
                align,
                indent,
            } if *indent > 0 => {
                self.editor_doc.blocks[idx] = Arc::new(RichBlock::Paragraph {
                    runs: runs.clone(),
                    align: *align,
                    indent: indent - 1,
                });
                self.push_blocks_undo(old_title, old_blocks);
                return Some((idx, 0));
            }
            RichBlock::BulletItem { runs, indent } if *indent > 0 => {
                self.editor_doc.blocks[idx] = Arc::new(RichBlock::BulletItem {
                    runs: runs.clone(),
                    indent: indent - 1,
                });
                self.push_blocks_undo(old_title, old_blocks);
                return Some((idx, 0));
            }
            RichBlock::OrderedItem {
                index,
                runs,
                indent,
            } if *indent > 0 => {
                self.editor_doc.blocks[idx] = Arc::new(RichBlock::OrderedItem {
                    index: *index,
                    runs: runs.clone(),
                    indent: indent - 1,
                });
                self.push_blocks_undo(old_title, old_blocks);
                return Some((idx, 0));
            }
            RichBlock::Heading { runs, .. }
            | RichBlock::BulletItem { runs, .. }
            | RichBlock::OrderedItem { runs, .. } => {
                self.editor_doc.blocks[idx] = Arc::new(RichBlock::Paragraph {
                    runs: runs.clone(),
                    align: BlockAlign::Left,
                    indent: 0,
                });
                self.push_blocks_undo(old_title, old_blocks);
                return Some((idx, 0));
            }
            RichBlock::ChecklistItem { text, .. } | RichBlock::Blockquote { text } => {
                self.editor_doc.blocks[idx] = Arc::new(RichBlock::Paragraph {
                    runs: vec![InlineRun::plain(text.clone())],
                    align: BlockAlign::Left,
                    indent: 0,
                });
                self.push_blocks_undo(old_title, old_blocks);
                return Some((idx, 0));
            }
            RichBlock::CodeBlock { code, .. } if code.is_empty() => {
                self.editor_doc.blocks[idx] = Arc::new(RichBlock::Paragraph {
                    runs: vec![InlineRun::plain("")],
                    align: BlockAlign::Left,
                    indent: 0,
                });
                self.push_blocks_undo(old_title, old_blocks);
                return Some((idx, 0));
            }
            _ => {}
        }

        if idx == 0 {
            return None;
        }
        let cur_runs = cur.runs()?;
        let cur_empty = cur_runs.iter().all(|r| r.text.is_empty());
        let prev_idx = idx - 1;
        let prev_kind = self.editor_doc.blocks[prev_idx].clone();

        match prev_kind.as_ref() {
            RichBlock::HorizontalRule => {
                self.editor_doc.blocks.remove(prev_idx);
                self.push_blocks_undo(old_title, old_blocks);
                Some((prev_idx, 0))
            }
            RichBlock::InlineImage { .. }
            | RichBlock::InlinePdf { .. }
            | RichBlock::Table { .. } => {
                if cur_empty {
                    self.editor_doc.blocks.remove(idx);
                    self.push_blocks_undo(old_title, old_blocks);
                    Some((prev_idx, 0))
                } else {
                    None
                }
            }
            RichBlock::CodeBlock { code, .. } => {
                if cur_empty {
                    let join = code.len();
                    self.editor_doc.blocks.remove(idx);
                    self.push_blocks_undo(old_title, old_blocks);
                    Some((prev_idx, join))
                } else {
                    None
                }
            }
            RichBlock::Paragraph { .. }
            | RichBlock::Heading { .. }
            | RichBlock::BulletItem { .. }
            | RichBlock::OrderedItem { .. } => {
                let join = prev_kind.plain_text().len();
                let appended = cur_runs.to_vec();
                if let Some(prev_runs) = Arc::make_mut(&mut self.editor_doc.blocks[prev_idx]).runs_mut() {
                    prev_runs.extend(appended);
                    merge_adjacent_runs(prev_runs);
                }
                self.editor_doc.blocks.remove(idx);
                self.push_blocks_undo(old_title, old_blocks);
                Some((prev_idx, join))
            }
            RichBlock::ChecklistItem { .. } | RichBlock::Blockquote { .. } => {
                let join = prev_kind.plain_text().len();
                let tail = cur.plain_text();
                match Arc::make_mut(&mut self.editor_doc.blocks[prev_idx]) {
                    RichBlock::ChecklistItem { text, .. } | RichBlock::Blockquote { text } => {
                        text.push_str(&tail);
                    }
                    _ => {}
                }
                self.editor_doc.blocks.remove(idx);
                self.push_blocks_undo(old_title, old_blocks);
                Some((prev_idx, join))
            }
        }
    }

    /// Handles Delete at end of block `idx`: merges `idx + 1` into `idx` (or removes empty `idx` / next `HorizontalRule`).
    /// Returns `Some((target_block_idx, cursor_byte_offset))` if the document changed.
    pub fn merge_editor_block_with_next(&mut self, idx: usize) -> Option<(usize, usize)> {
        if idx + 1 >= self.editor_doc.blocks.len() {
            return None;
        }
        let old_title = self.editor_title.clone();
        let old_blocks = self.editor_doc.blocks.clone();
        let cur = self.editor_doc.blocks[idx].clone();
        let next = self.editor_doc.blocks[idx + 1].clone();
        let join = cur.plain_text().len();

        if matches!(next.as_ref(), RichBlock::HorizontalRule) {
            self.editor_doc.blocks.remove(idx + 1);
            self.push_blocks_undo(old_title, old_blocks);
            return Some((idx, join));
        }
        if matches!(cur.as_ref(), RichBlock::Paragraph { .. }) && cur.plain_text().is_empty() {
            self.editor_doc.blocks.remove(idx);
            self.push_blocks_undo(old_title, old_blocks);
            return Some((idx, 0));
        }

        let next_runs = match next.as_ref() {
            RichBlock::Paragraph { runs, .. }
            | RichBlock::Heading { runs, .. }
            | RichBlock::BulletItem { runs, .. }
            | RichBlock::OrderedItem { runs, .. } => runs.clone(),
            RichBlock::ChecklistItem { text, .. } | RichBlock::Blockquote { text } => {
                vec![InlineRun::plain(text.clone())]
            }
            _ => return None,
        };

        match Arc::make_mut(&mut self.editor_doc.blocks[idx]) {
            RichBlock::Paragraph { runs, .. }
            | RichBlock::Heading { runs, .. }
            | RichBlock::BulletItem { runs, .. }
            | RichBlock::OrderedItem { runs, .. } => {
                runs.extend(next_runs);
                merge_adjacent_runs(runs);
            }
            RichBlock::ChecklistItem { text, .. } | RichBlock::Blockquote { text } => {
                text.push_str(&next.plain_text());
            }
            _ => return None,
        }
        self.editor_doc.blocks.remove(idx + 1);
        self.push_blocks_undo(old_title, old_blocks);
        Some((idx, join))
    }

    /// Moves editor block `idx` up (`delta < 0`) or down (`delta > 0`), recording an undo entry.
    pub fn move_editor_block(&mut self, idx: usize, delta: isize) -> Option<usize> {
        let len = self.editor_doc.blocks.len();
        if idx >= len || delta == 0 {
            return None;
        }
        let target = if delta < 0 {
            idx.checked_sub(1)?
        } else if idx + 1 < len {
            idx + 1
        } else {
            return None;
        };
        let old_title = self.editor_title.clone();
        let old_blocks = self.editor_doc.blocks.clone();
        self.editor_doc.blocks.swap(idx, target);
        self.push_blocks_undo(old_title, old_blocks);
        Some(target)
    }

    /// Clones block `idx` right below itself, recording an undo entry.
    pub fn duplicate_editor_block(&mut self, idx: usize) -> Option<usize> {
        let blk = self.editor_doc.blocks.get(idx)?.clone();
        let insert_at = idx + 1;
        let old_title = self.editor_title.clone();
        let old_blocks = self.editor_doc.blocks.clone();
        self.editor_doc.blocks.insert(insert_at, blk);
        self.push_blocks_undo(old_title, old_blocks);
        Some(insert_at)
    }

    /// Splits block `idx` at `byte_offset` on Enter (or unwraps an empty list/quote item back to Paragraph).
    pub fn split_editor_block(&mut self, idx: usize, byte_offset: usize) -> Option<(usize, usize)> {
        let cur = self.editor_doc.blocks.get(idx)?.clone();
        let old_title = self.editor_title.clone();
        let old_blocks = self.editor_doc.blocks.clone();

        match cur.as_ref() {
            RichBlock::BulletItem { runs, .. } | RichBlock::OrderedItem { runs, .. }
                if is_empty_or_single_newline_runs(runs) =>
            {
                self.editor_doc.blocks[idx] = Arc::new(RichBlock::Paragraph {
                    runs: vec![InlineRun::plain("")],
                    align: BlockAlign::Left,
                    indent: 0,
                });
                self.push_blocks_undo(old_title, old_blocks);
                return Some((idx, 0));
            }
            RichBlock::ChecklistItem { text, .. } | RichBlock::Blockquote { text }
                if text.is_empty() || text == "\n" =>
            {
                self.editor_doc.blocks[idx] = Arc::new(RichBlock::Paragraph {
                    runs: vec![InlineRun::plain("")],
                    align: BlockAlign::Left,
                    indent: 0,
                });
                self.push_blocks_undo(old_title, old_blocks);
                return Some((idx, 0));
            }
            RichBlock::Paragraph { runs, align, indent } => {
                let (left, mut right) = split_runs_at_byte(runs, byte_offset);
                strip_leading_newline_runs(&mut right);
                self.editor_doc.blocks[idx] = Arc::new(RichBlock::Paragraph {
                    runs: left,
                    align: *align,
                    indent: *indent,
                });
                self.editor_doc.blocks.insert(
                    idx + 1,
                    Arc::new(RichBlock::Paragraph {
                        runs: right,
                        align: *align,
                        indent: *indent,
                    }),
                );
            }
            RichBlock::Heading { level, runs, align } => {
                let (left, mut right) = split_runs_at_byte(runs, byte_offset);
                strip_leading_newline_runs(&mut right);
                self.editor_doc.blocks[idx] = Arc::new(RichBlock::Heading {
                    level: *level,
                    runs: left,
                    align: *align,
                });
                self.editor_doc.blocks.insert(
                    idx + 1,
                    Arc::new(RichBlock::Paragraph {
                        runs: right,
                        align: BlockAlign::Left,
                        indent: 0,
                    }),
                );
            }
            RichBlock::BulletItem { runs, indent } => {
                let (left, mut right) = split_runs_at_byte(runs, byte_offset);
                strip_leading_newline_runs(&mut right);
                self.editor_doc.blocks[idx] = Arc::new(RichBlock::BulletItem {
                    runs: left,
                    indent: *indent,
                });
                self.editor_doc.blocks.insert(
                    idx + 1,
                    Arc::new(RichBlock::BulletItem {
                        runs: right,
                        indent: *indent,
                    }),
                );
            }
            RichBlock::OrderedItem {
                index,
                runs,
                indent,
            } => {
                let (left, mut right) = split_runs_at_byte(runs, byte_offset);
                strip_leading_newline_runs(&mut right);
                self.editor_doc.blocks[idx] = Arc::new(RichBlock::OrderedItem {
                    index: *index,
                    runs: left,
                    indent: *indent,
                });
                self.editor_doc.blocks.insert(
                    idx + 1,
                    Arc::new(RichBlock::OrderedItem {
                        index: index + 1,
                        runs: right,
                        indent: *indent,
                    }),
                );
            }
            RichBlock::ChecklistItem { checked, text } => {
                let split = clamp_char_boundary(text, byte_offset);
                let left = text[..split].to_owned();
                let right = text[split..]
                    .strip_prefix('\n')
                    .unwrap_or(&text[split..])
                    .to_owned();
                self.editor_doc.blocks[idx] = Arc::new(RichBlock::ChecklistItem {
                    checked: *checked,
                    text: left,
                });
                self.editor_doc.blocks.insert(
                    idx + 1,
                    Arc::new(RichBlock::ChecklistItem {
                        checked: false,
                        text: right,
                    }),
                );
            }
            _ => {
                self.editor_doc.blocks.insert(
                    idx + 1,
                    Arc::new(RichBlock::Paragraph {
                        runs: vec![InlineRun::plain("")],
                        align: BlockAlign::Left,
                        indent: 0,
                    }),
                );
            }
        }
        self.push_blocks_undo(old_title, old_blocks);
        Some((idx + 1, 0))
    }

    /// Converts block `idx` into `kind` (optionally replacing its content with `override_text`),
    /// returning the focused `(block_idx, cursor_byte_offset)` after conversion.
    pub fn convert_editor_block(
        &mut self,
        idx: usize,
        kind: BlockConvertKind,
        override_text: Option<String>,
    ) -> Option<(usize, usize)> {
        let cur = self.editor_doc.blocks.get(idx)?.clone();
        if matches!(
            cur.as_ref(),
            RichBlock::InlinePdf { .. } | RichBlock::InlineImage { .. }
        ) {
            return None;
        }
        let old_title = self.editor_title.clone();
        let old_blocks = self.editor_doc.blocks.clone();

        let runs_for = |cur_blk: &RichBlock, text_opt: Option<&str>| -> Vec<InlineRun> {
            match text_opt {
                Some(t) => vec![InlineRun::plain(t.to_owned())],
                None => cur_blk
                    .runs()
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| vec![InlineRun::plain(cur_blk.plain_text())]),
            }
        };
        let plain_for = |cur_blk: &RichBlock, text_opt: Option<String>| -> String {
            text_opt.unwrap_or_else(|| cur_blk.plain_text())
        };

        let focus_target: (usize, usize);
        match kind {
            BlockConvertKind::Paragraph => {
                let runs = runs_for(cur.as_ref(), override_text.as_deref());
                focus_target = (idx, runs.iter().map(|r| r.text.len()).sum());
                self.editor_doc.blocks[idx] = Arc::new(RichBlock::Paragraph {
                    runs,
                    align: BlockAlign::Left,
                    indent: 0,
                });
            }
            BlockConvertKind::Heading(level) => {
                let runs = runs_for(cur.as_ref(), override_text.as_deref());
                focus_target = (idx, runs.iter().map(|r| r.text.len()).sum());
                self.editor_doc.blocks[idx] = Arc::new(RichBlock::Heading {
                    level: level.clamp(1, 6),
                    runs,
                    align: BlockAlign::Left,
                });
            }
            BlockConvertKind::Bullet => {
                let runs = runs_for(cur.as_ref(), override_text.as_deref());
                focus_target = (idx, runs.iter().map(|r| r.text.len()).sum());
                self.editor_doc.blocks[idx] = Arc::new(RichBlock::BulletItem { runs, indent: 0 });
            }
            BlockConvertKind::Ordered(index) => {
                let runs = runs_for(cur.as_ref(), override_text.as_deref());
                focus_target = (idx, runs.iter().map(|r| r.text.len()).sum());
                self.editor_doc.blocks[idx] = Arc::new(RichBlock::OrderedItem {
                    index: index.max(1),
                    runs,
                    indent: 0,
                });
            }
            BlockConvertKind::Checklist(checked) => {
                let text = plain_for(cur.as_ref(), override_text);
                focus_target = (idx, text.len());
                self.editor_doc.blocks[idx] = Arc::new(RichBlock::ChecklistItem { checked, text });
            }
            BlockConvertKind::Blockquote => {
                let text = plain_for(cur.as_ref(), override_text);
                focus_target = (idx, text.len());
                self.editor_doc.blocks[idx] = Arc::new(RichBlock::Blockquote { text });
            }
            BlockConvertKind::Callout(tag) => {
                let body = plain_for(cur.as_ref(), override_text);
                let text = if body.is_empty() {
                    format!("[!{tag}]\n")
                } else {
                    format!("[!{tag}]\n{body}")
                };
                focus_target = (idx, text.len());
                self.editor_doc.blocks[idx] = Arc::new(RichBlock::Blockquote { text });
            }
            BlockConvertKind::CodeBlock(language) => {
                let code = plain_for(cur.as_ref(), override_text);
                focus_target = (idx, code.len());
                self.editor_doc.blocks[idx] = Arc::new(RichBlock::CodeBlock { language, code });
            }
            BlockConvertKind::Table { rows, cols } => {
                self.editor_doc.blocks[idx] = Arc::new(RichBlock::new_table(rows, cols));
                focus_target = (idx, 0);
            }
            BlockConvertKind::TableWithHeaders(headers) => {
                let cols = headers
                    .len()
                    .clamp(1, crate::rich_table::MAX_TABLE_COLS);
                let mut hdr = headers;
                hdr.truncate(cols);
                self.editor_doc.blocks[idx] = Arc::new(RichBlock::table_from_rows(
                    vec![hdr, vec![String::new(); cols]],
                    vec![BlockAlign::Left; cols],
                ));
                focus_target = (idx, 0);
            }
            BlockConvertKind::HorizontalRule => {
                self.editor_doc.blocks[idx] = Arc::new(RichBlock::HorizontalRule);
                self.editor_doc.blocks.insert(
                    idx + 1,
                    Arc::new(RichBlock::Paragraph {
                        runs: vec![InlineRun::plain("")],
                        align: BlockAlign::Left,
                        indent: 0,
                    }),
                );
                focus_target = (idx + 1, 0);
            }
            BlockConvertKind::Timestamp => {
                let stamp = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
                let end = stamp.len();
                self.editor_doc.blocks[idx] = Arc::new(RichBlock::Paragraph {
                    runs: vec![InlineRun::plain(stamp)],
                    align: BlockAlign::Left,
                    indent: 0,
                });
                focus_target = (idx, end);
            }
        }
        self.push_blocks_undo(old_title, old_blocks);
        Some(focus_target)
    }

    /// Attaches a clickable `url` link style onto `range` in block `idx`, recording an undo entry.
    pub fn apply_link_to_selection(&mut self, idx: usize, range: Range<usize>, url: String) -> bool {
        if range.is_empty() || url.trim().is_empty() {
            return false;
        }
        self.mutate_editor_block(idx, |block| {
            if let Some(runs) = block.runs_mut() {
                apply_style_to_range(runs, range, |s| s.link = Some(url.clone()));
            }
        })
    }

    /// Deletes a multi-block [`crate::rich_selection::RichBlockSelection`], preserving any
    /// unselected prefix/suffix on the anchor block, and returns `(target_block, target_cursor)`.
    pub fn delete_rich_selection(
        &mut self,
        sel: &crate::rich_selection::RichBlockSelection,
    ) -> Option<(usize, usize)> {
        if self.editor_doc.blocks.is_empty() || !sel.is_multi_block() {
            return None;
        }
        let max_idx = self.editor_doc.blocks.len() - 1;
        let (raw_lo, raw_hi) = sel.block_range();
        let lo = raw_lo.min(max_idx);
        let hi = raw_hi.min(max_idx);
        if lo >= hi {
            return None;
        }

        let old_title = self.editor_title.clone();
        let old_blocks = self.editor_doc.blocks.clone();
        let mut target = (lo, 0usize);

        match sel.anchor_byte {
            None => {
                self.editor_doc.blocks.drain(lo..=hi);
            }
            Some(anchor_byte) if sel.head_block > sel.anchor_block && lo == sel.anchor_block => {
                let mut kept_len = None;
                let blk = Arc::make_mut(&mut self.editor_doc.blocks[lo]);
                match blk {
                    RichBlock::Paragraph { runs, .. }
                    | RichBlock::Heading { runs, .. }
                    | RichBlock::BulletItem { runs, .. }
                    | RichBlock::OrderedItem { runs, .. } => {
                        let (mut head, _) = split_runs_at_byte(runs, anchor_byte);
                        let len = head.iter().map(|r| r.text.len()).sum();
                        if head.is_empty() {
                            head.push(InlineRun::plain(""));
                        }
                        *runs = head;
                        kept_len = Some(len);
                    }
                    RichBlock::ChecklistItem { text, .. } | RichBlock::Blockquote { text } => {
                        let cut = clamp_char_boundary(text, anchor_byte);
                        text.truncate(cut);
                        kept_len = Some(text.len());
                    }
                    RichBlock::CodeBlock { code, .. } => {
                        let cut = clamp_char_boundary(code, anchor_byte);
                        code.truncate(cut);
                        kept_len = Some(code.len());
                    }
                    RichBlock::HorizontalRule
                    | RichBlock::InlineImage { .. }
                    | RichBlock::InlinePdf { .. }
                    | RichBlock::Table { .. } => {}
                }
                if let Some(len) = kept_len {
                    self.editor_doc.blocks.drain((lo + 1)..=hi);
                    target = (lo, len);
                } else {
                    self.editor_doc.blocks.drain(lo..=hi);
                }
            }
            Some(anchor_byte) if sel.head_block < sel.anchor_block && hi == sel.anchor_block => {
                let mut trimmed_text = false;
                let blk = Arc::make_mut(&mut self.editor_doc.blocks[hi]);
                match blk {
                    RichBlock::Paragraph { runs, .. }
                    | RichBlock::Heading { runs, .. }
                    | RichBlock::BulletItem { runs, .. }
                    | RichBlock::OrderedItem { runs, .. } => {
                        let (_, mut tail) = split_runs_at_byte(runs, anchor_byte);
                        if tail.is_empty() {
                            tail.push(InlineRun::plain(""));
                        }
                        *runs = tail;
                        trimmed_text = true;
                    }
                    RichBlock::ChecklistItem { text, .. } | RichBlock::Blockquote { text } => {
                        let cut = clamp_char_boundary(text, anchor_byte);
                        *text = text[cut..].to_owned();
                        trimmed_text = true;
                    }
                    RichBlock::CodeBlock { code, .. } => {
                        let cut = clamp_char_boundary(code, anchor_byte);
                        *code = code[cut..].to_owned();
                        trimmed_text = true;
                    }
                    RichBlock::HorizontalRule
                    | RichBlock::InlineImage { .. }
                    | RichBlock::InlinePdf { .. }
                    | RichBlock::Table { .. } => {}
                }
                if trimmed_text {
                    self.editor_doc.blocks.drain(lo..hi);
                    target = (lo, 0);
                } else {
                    self.editor_doc.blocks.drain(lo..=hi);
                }
            }
            Some(_) => {
                self.editor_doc.blocks.drain(lo..=hi);
            }
        }

        if self.editor_doc.blocks.is_empty() {
            self.editor_doc.push_block(RichBlock::Paragraph {
                runs: vec![InlineRun::plain("")],
                align: BlockAlign::Left,
                indent: 0,
            });
        }
        crate::rich_model::renumber_ordered_lists(&mut self.editor_doc.blocks);
        if self.editor_doc.blocks == old_blocks {
            return None;
        }
        self.push_blocks_undo(old_title, old_blocks);
        let max_after = self.editor_doc.blocks.len() - 1;
        Some((target.0.min(max_after), target.1))
    }

    /// Applies a structured [`crate::rich_table::TableAction`] to table block `idx` with undo tracking.
    pub fn apply_table_action(
        &mut self,
        idx: usize,
        action: &crate::rich_table::TableAction,
        cur_cell: Option<(usize, usize)>,
    ) -> Option<Option<(usize, usize)>> {
        if !matches!(self.editor_doc.block(idx), Some(RichBlock::Table { .. })) {
            return None;
        }
        let old_title = self.editor_title.clone();
        let old_blocks = self.editor_doc.blocks.clone();
        let (changed, next_cell) = match Arc::make_mut(&mut self.editor_doc.blocks[idx]) {
            RichBlock::Table { rows, alignments } => {
                crate::rich_table::apply_table_mutation(rows, alignments, action, cur_cell)
            }
            _ => (false, cur_cell),
        };
        if changed {
            self.push_blocks_undo(old_title, old_blocks);
            Some(next_cell)
        } else {
            None
        }
    }

    fn push_blocks_undo(&mut self, old_title: String, old_blocks: Vec<Arc<RichBlock>>) {
        crate::rich_model::renumber_ordered_lists(&mut self.editor_doc.blocks);
        let new_blocks = self.editor_doc.blocks.clone();
        self.editor_undo
            .push_replace_all(old_title.clone(), old_blocks, old_title, new_blocks);
        self.mark_editor_dirty();
    }
}

fn is_empty_or_single_newline_runs(runs: &[InlineRun]) -> bool {
    let mut saw_nl = false;
    for r in runs {
        for b in r.text.bytes() {
            if b == b'\n' && !saw_nl {
                saw_nl = true;
            } else {
                return false;
            }
        }
    }
    true
}

fn strip_leading_newline_runs(runs: &mut Vec<InlineRun>) {
    let remove_first = runs
        .first()
        .is_some_and(|first| first.text == "\n" && runs.len() > 1);
    if remove_first {
        runs.remove(0);
    } else if let Some(first) = runs.first_mut()
        && let Some(rest) = first.text.strip_prefix('\n')
    {
        first.text = rest.to_owned();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich_model::{InlineStyle, RichDocument};

    fn para(s: &str) -> Arc<RichBlock> {
        Arc::new(RichBlock::Paragraph {
            runs: vec![InlineRun::plain(s)],
            align: BlockAlign::Left,
            indent: 0,
        })
    }

    #[test]
    fn remove_editor_block_keeps_paragraph_and_supports_ctrl_z_undo() {
        let mut state = AppState::with_demo_store();
        state.editor_doc = RichDocument {
            blocks: vec![
                para("First"),
                Arc::new(RichBlock::HorizontalRule),
            ],
        };
        state.editor_undo.clear();

        assert!(state.remove_editor_block(1));
        assert_eq!(state.editor_doc.blocks.len(), 1);
        assert!(state.remove_editor_block(0));
        assert_eq!(state.editor_doc.blocks.len(), 1);
        assert_eq!(state.editor_doc.blocks[0].plain_text(), "");

        assert!(state.editor_undo());
        assert_eq!(state.editor_doc.blocks[0].plain_text(), "First");
        assert!(state.editor_undo());
        assert_eq!(state.editor_doc.blocks.len(), 2);
        assert!(matches!(state.editor_doc.blocks[1].as_ref(), RichBlock::HorizontalRule));
    }

    #[test]
    fn merge_prev_and_next_preserve_runs_join_offset_and_undo() {
        let mut state = AppState::with_demo_store();
        let bold = InlineStyle { bold: true, ..Default::default() };
        state.editor_doc = RichDocument {
            blocks: vec![
                para("Hello "),
                Arc::new(RichBlock::BulletItem {
                    runs: vec![InlineRun { text: "Rust".to_owned(), style: bold }],
                    indent: 0,
                }),
                para(" World"),
            ],
        };
        state.editor_undo.clear();

        // Backspace at start of BulletItem unwraps to Paragraph first.
        assert_eq!(state.merge_editor_block_with_prev(1), Some((1, 0)));
        assert!(matches!(state.editor_doc.blocks[1].as_ref(), RichBlock::Paragraph { .. }));

        // Backspace at start of unwrapped Paragraph merges into "Hello " at offset 6.
        assert_eq!(state.merge_editor_block_with_prev(1), Some((0, 6)));
        assert_eq!(state.editor_doc.blocks.len(), 2);
        assert_eq!(state.editor_doc.blocks[0].plain_text(), "Hello Rust");
        assert!(state.editor_doc.blocks[0].runs().unwrap()[1].style.bold);

        // Delete at end of block 0 merges " World" at offset 10.
        assert_eq!(state.merge_editor_block_with_next(0), Some((0, 10)));
        assert_eq!(state.editor_doc.blocks.len(), 1);
        assert_eq!(state.editor_doc.blocks[0].plain_text(), "Hello Rust World");

        // Ctrl+Z undoes cleanly step by step.
        assert!(state.editor_undo());
        assert_eq!(state.editor_doc.blocks.len(), 2);
        assert!(state.editor_undo());
        assert_eq!(state.editor_doc.blocks.len(), 3);
    }

    #[test]
    fn move_duplicate_split_convert_and_link_work_with_undo() {
        let mut state = AppState::with_demo_store();
        let bold = InlineStyle { bold: true, ..Default::default() };
        state.editor_doc = RichDocument {
            blocks: vec![
                Arc::new(RichBlock::Heading {
                    level: 1,
                    runs: vec![InlineRun { text: "TitleHead".to_owned(), style: bold.clone() }],
                    align: BlockAlign::Left,
                }),
                Arc::new(RichBlock::BulletItem {
                    runs: vec![InlineRun::plain("")],
                    indent: 1,
                }),
            ],
        };
        state.editor_undo.clear();

        // Splitting Heading turns tail into Paragraph while keeping bold formatting.
        assert_eq!(state.split_editor_block(0, 5), Some((1, 0)));
        assert_eq!(state.editor_doc.blocks[0].plain_text(), "Title");
        assert_eq!(state.editor_doc.blocks[1].plain_text(), "Head");
        assert!(matches!(state.editor_doc.blocks[1].as_ref(), RichBlock::Paragraph { .. }));
        assert!(state.editor_doc.blocks[1].runs().unwrap()[0].style.bold);

        // Empty BulletItem (now at index 2) unwraps to Paragraph on Enter.
        assert_eq!(state.split_editor_block(2, 0), Some((2, 0)));
        assert!(matches!(state.editor_doc.blocks[2].as_ref(), RichBlock::Paragraph { .. }));

        // Splitting right before a `<br>` newline strips the leading `\n` from the tail block,
        // and a lone `\n` list item unwraps cleanly to a Paragraph on Enter.
        state.editor_doc.blocks.push(Arc::new(RichBlock::Paragraph {
            runs: vec![InlineRun::plain("user\npass")],
            align: BlockAlign::Left,
            indent: 0,
        }));
        let br_idx = state.editor_doc.blocks.len() - 1;
        assert_eq!(state.split_editor_block(br_idx, 4), Some((br_idx + 1, 0)));
        assert_eq!(state.editor_doc.blocks[br_idx].plain_text(), "user");
        assert_eq!(state.editor_doc.blocks[br_idx + 1].plain_text(), "pass");

        state.editor_doc.blocks.push(Arc::new(RichBlock::BulletItem {
            runs: vec![InlineRun::plain("\n")],
            indent: 0,
        }));
        let nl_li = state.editor_doc.blocks.len() - 1;
        assert_eq!(state.split_editor_block(nl_li, 0), Some((nl_li, 0)));
        assert!(matches!(state.editor_doc.blocks[nl_li].as_ref(), RichBlock::Paragraph { .. }));

        // Duplicate, move, apply link, and convert HorizontalRule.
        assert_eq!(state.duplicate_editor_block(1), Some(2));
        assert_eq!(state.editor_doc.blocks[2].plain_text(), "Head");
        assert_eq!(state.move_editor_block(2, -1), Some(1));
        assert!(state.apply_link_to_selection(1, 0..4, "https://example.com".to_owned()));
        assert_eq!(
            state.editor_doc.blocks[1].runs().unwrap()[0].style.link.as_deref(),
            Some("https://example.com")
        );
        assert_eq!(state.convert_editor_block(3, BlockConvertKind::HorizontalRule, None), Some((4, 0)));
        assert!(matches!(state.editor_doc.blocks[3].as_ref(), RichBlock::HorizontalRule));
        assert!(state.editor_undo());
    }

    #[test]
    fn backspace_outdents_and_ordered_lists_renumber_live() {
        let mut state = AppState::with_demo_store();
        state.editor_doc = RichDocument {
            blocks: vec![
                Arc::new(RichBlock::Paragraph {
                    runs: vec![InlineRun::plain("Indented")],
                    align: BlockAlign::Left,
                    indent: 1,
                }),
                Arc::new(RichBlock::OrderedItem {
                    index: 1,
                    runs: vec![InlineRun::plain("One")],
                    indent: 0,
                }),
                Arc::new(RichBlock::OrderedItem {
                    index: 1,
                    runs: vec![InlineRun::plain("Two")],
                    indent: 0,
                }),
                Arc::new(RichBlock::BulletItem {
                    runs: vec![InlineRun::plain("Sub")],
                    indent: 1,
                }),
            ],
        };
        state.editor_undo.clear();

        // Outdent indented paragraph even at idx == 0.
        assert_eq!(state.merge_editor_block_with_prev(0), Some((0, 0)));
        assert!(matches!(
            state.editor_doc.blocks[0].as_ref(),
            RichBlock::Paragraph { indent: 0, .. }
        ));

        // Outdent indented bullet item instead of unwrapping straight to Paragraph.
        assert_eq!(state.merge_editor_block_with_prev(3), Some((3, 0)));
        assert!(matches!(
            state.editor_doc.blocks[3].as_ref(),
            RichBlock::BulletItem { indent: 0, .. }
        ));

        // Ordered items renumbered live when pushing blocks undo and on insert/remove/undo.
        assert!(matches!(
            state.editor_doc.blocks[2].as_ref(),
            RichBlock::OrderedItem { index: 2, .. }
        ));
        let inserted = state.insert_editor_block(
            2,
            RichBlock::OrderedItem {
                index: 1,
                runs: vec![InlineRun::plain("Inserted")],
                indent: 0,
            },
        );
        assert_eq!(inserted, 2);
        assert!(matches!(
            state.editor_doc.blocks[2].as_ref(),
            RichBlock::OrderedItem { index: 2, .. }
        ));
        assert!(matches!(
            state.editor_doc.blocks[3].as_ref(),
            RichBlock::OrderedItem { index: 3, .. }
        ));
        assert!(state.editor_undo());
        assert!(matches!(
            state.editor_doc.blocks[2].as_ref(),
            RichBlock::OrderedItem { index: 2, .. }
        ));
    }

    #[test]
    fn delete_rich_selection_handles_all_partial_anchors_and_single_step_undo() {
        let bold = InlineStyle { bold: true, ..Default::default() };

        // Full document selection removes everything into a single empty paragraph and undoes in 1 step.
        let mut s = AppState::with_demo_store();
        s.editor_doc = RichDocument {
            blocks: vec![para("Alpha"), para("Beta"), para("Gamma")],
        };
        s.editor_undo.clear();
        let all = crate::rich_selection::RichBlockSelection::all(3).unwrap();
        assert_eq!(s.delete_rich_selection(&all), Some((0, 0)));
        assert_eq!(s.editor_doc.blocks.len(), 1);
        assert_eq!(s.editor_doc.blocks[0].plain_text(), "");
        assert!(s.editor_undo());
        assert_eq!(s.editor_doc.blocks.len(), 3);
        assert_eq!(s.editor_doc.blocks[2].plain_text(), "Gamma");

        // Downward partial selection preserves prefix runs and style on anchor block.
        let mut s_down = AppState::with_demo_store();
        s_down.editor_doc = RichDocument {
            blocks: vec![
                Arc::new(RichBlock::Paragraph {
                    runs: vec![
                        InlineRun { text: "Bold".into(), style: bold.clone() },
                        InlineRun::plain("Tail"),
                    ],
                    align: BlockAlign::Left,
                    indent: 0,
                }),
                Arc::new(RichBlock::HorizontalRule),
                para("Last"),
            ],
        };
        s_down.editor_undo.clear();
        let sel_down = crate::rich_selection::RichBlockSelection {
            anchor_block: 0,
            anchor_byte: Some(4),
            head_block: 1,
        };
        assert_eq!(s_down.delete_rich_selection(&sel_down), Some((0, 4)));
        assert_eq!(s_down.editor_doc.blocks.len(), 2);
        assert_eq!(s_down.editor_doc.blocks[0].plain_text(), "Bold");
        assert!(s_down.editor_doc.blocks[0].runs().unwrap()[0].style.bold);
        assert_eq!(s_down.editor_doc.blocks[1].plain_text(), "Last");

        // Upward partial selection preserves suffix runs on anchor block.
        let mut s_up = AppState::with_demo_store();
        s_up.editor_doc = RichDocument {
            blocks: vec![
                para("Drop0"),
                para("Drop1"),
                Arc::new(RichBlock::Paragraph {
                    runs: vec![
                        InlineRun::plain("Prefix"),
                        InlineRun { text: "Kept".into(), style: bold },
                    ],
                    align: BlockAlign::Left,
                    indent: 0,
                }),
            ],
        };
        s_up.editor_undo.clear();
        let sel_up = crate::rich_selection::RichBlockSelection {
            anchor_block: 2,
            anchor_byte: Some(6),
            head_block: 0,
        };
        assert_eq!(s_up.delete_rich_selection(&sel_up), Some((0, 0)));
        assert_eq!(s_up.editor_doc.blocks.len(), 1);
        assert_eq!(s_up.editor_doc.blocks[0].plain_text(), "Kept");
        assert!(s_up.editor_doc.blocks[0].runs().unwrap()[0].style.bold);
    }

    #[test]
    fn apply_table_action_mutates_and_supports_undo() {
        use crate::rich_table::TableAction;
        let mut s = AppState::with_demo_store();
        s.editor_doc = RichDocument {
            blocks: vec![Arc::new(RichBlock::new_table(2, 2))],
        };
        s.editor_undo.clear();
        let next = s.apply_table_action(0, &TableAction::AppendRow, Some((1, 1)));
        assert_eq!(next, Some(Some((2, 0))));
        assert!(matches!(s.editor_doc.block(0), Some(RichBlock::Table { rows, .. }) if rows.len() == 3));
        assert!(s.editor_undo());
        assert!(matches!(s.editor_doc.block(0), Some(RichBlock::Table { rows, .. }) if rows.len() == 2));
    }
}
