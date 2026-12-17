//! O(1) structural-sharing delta undo/redo history with 500ms same-block coalescing.

use crate::rich_model::{RichBlock, RichDocument};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Bounded delta edit command stored in [`UndoStack`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditCommand {
    ModifyBlock {
        idx: usize,
        old: Arc<RichBlock>,
        new: Arc<RichBlock>,
    },
    InsertBlock {
        idx: usize,
        block: Arc<RichBlock>,
    },
    RemoveBlock {
        idx: usize,
        block: Arc<RichBlock>,
    },
    ChangeTitle {
        old: String,
        new: String,
    },
    ReplaceAll {
        old_title: String,
        old_blocks: Vec<Arc<RichBlock>>,
        new_title: String,
        new_blocks: Vec<Arc<RichBlock>>,
    },
}

/// Affected target restored by an undo/redo step so UI focus and scroll stay localized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UndoTarget {
    Title,
    Block(usize),
    Document,
}

/// Bounded delta undo/redo stack for note title and `Arc<RichBlock>` document edits.
#[derive(Debug, Clone, Default)]
pub struct UndoStack {
    undo: VecDeque<EditCommand>,
    redo: VecDeque<EditCommand>,
    last_edit_at: Option<Instant>,
}

impl UndoStack {
    /// Maximum number of undo entries retained.
    pub const MAX_HISTORY: usize = 128;

    /// Window within which consecutive edits to the same block/title coalesce into one entry.
    pub const COALESCE_WINDOW: Duration = Duration::from_millis(500);

    /// Records a delta command using the current monotonic timestamp.
    pub fn push_command(&mut self, cmd: EditCommand) {
        self.push_command_at(cmd, Instant::now());
    }

    /// Records a delta command with an explicit timestamp (supports deterministic coalescing tests).
    pub fn push_command_at(&mut self, cmd: EditCommand, now: Instant) {
        match &cmd {
            EditCommand::ModifyBlock { old, new, .. } if Arc::ptr_eq(old, new) || old == new => {
                return;
            }
            EditCommand::ChangeTitle { old, new } if old == new => return,
            EditCommand::ReplaceAll {
                old_title,
                old_blocks,
                new_title,
                new_blocks,
            } if old_title == new_title && old_blocks == new_blocks => return,
            _ => {}
        }

        self.redo.clear();

        if self
            .last_edit_at
            .is_some_and(|prev| now.saturating_duration_since(prev) <= Self::COALESCE_WINDOW)
        {
            match (self.undo.back_mut(), &cmd) {
                (
                    Some(EditCommand::ModifyBlock {
                        idx: prev_idx,
                        old: prev_old,
                        new: prev_new,
                    }),
                    EditCommand::ModifyBlock { idx, new, .. },
                ) if *prev_idx == *idx => {
                    *prev_new = Arc::clone(new);
                    if Arc::ptr_eq(prev_old, prev_new) || prev_old == prev_new {
                        self.undo.pop_back();
                        self.last_edit_at = None;
                    } else {
                        self.last_edit_at = Some(now);
                    }
                    return;
                }
                (
                    Some(EditCommand::ChangeTitle {
                        old: prev_old,
                        new: prev_new,
                    }),
                    EditCommand::ChangeTitle { new, .. },
                ) => {
                    *prev_new = new.clone();
                    if prev_old == prev_new {
                        self.undo.pop_back();
                        self.last_edit_at = None;
                    } else {
                        self.last_edit_at = Some(now);
                    }
                    return;
                }
                _ => {}
            }
        }

        if self.undo.len() >= Self::MAX_HISTORY {
            self.undo.pop_front();
        }
        self.undo.push_back(cmd);
        self.last_edit_at = Some(now);
    }

    /// Records a single-block modification.
    pub fn push_modify_block(
        &mut self,
        idx: usize,
        old: Arc<RichBlock>,
        new: Arc<RichBlock>,
    ) {
        self.push_command(EditCommand::ModifyBlock { idx, old, new });
    }

    /// Records a single-block insertion.
    pub fn push_insert_block(&mut self, idx: usize, block: Arc<RichBlock>) {
        self.push_command(EditCommand::InsertBlock { idx, block });
    }

    /// Records a single-block removal.
    pub fn push_remove_block(&mut self, idx: usize, block: Arc<RichBlock>) {
        self.push_command(EditCommand::RemoveBlock { idx, block });
    }

    /// Records a note title change.
    pub fn push_title_change(&mut self, old: String, new: String) {
        self.push_command(EditCommand::ChangeTitle { old, new });
    }

    /// Records a multi-block or full-document replacement.
    pub fn push_replace_all(
        &mut self,
        old_title: String,
        old_blocks: Vec<Arc<RichBlock>>,
        new_title: String,
        new_blocks: Vec<Arc<RichBlock>>,
    ) {
        self.push_command(EditCommand::ReplaceAll {
            old_title,
            old_blocks,
            new_title,
            new_blocks,
        });
    }

    /// Steps backward in-place in O(1), pushing the command onto redo and returning the target.
    pub fn undo_with_target(
        &mut self,
        title: &mut String,
        doc: &mut RichDocument,
    ) -> Option<UndoTarget> {
        let cmd = self.undo.pop_back()?;
        self.last_edit_at = None;
        let target = match &cmd {
            EditCommand::ModifyBlock { idx, old, .. } => {
                if let Some(slot) = doc.blocks.get_mut(*idx) {
                    *slot = Arc::clone(old);
                }
                UndoTarget::Block(*idx)
            }
            EditCommand::InsertBlock { idx, .. } => {
                if *idx < doc.blocks.len() {
                    doc.blocks.remove(*idx);
                }
                UndoTarget::Block(idx.saturating_sub(1))
            }
            EditCommand::RemoveBlock { idx, block } => {
                let at = (*idx).min(doc.blocks.len());
                doc.blocks.insert(at, Arc::clone(block));
                UndoTarget::Block(*idx)
            }
            EditCommand::ChangeTitle { old, .. } => {
                *title = old.clone();
                UndoTarget::Title
            }
            EditCommand::ReplaceAll {
                old_title,
                old_blocks,
                ..
            } => {
                *title = old_title.clone();
                doc.blocks = old_blocks.clone();
                UndoTarget::Document
            }
        };
        self.redo.push_back(cmd);
        Some(target)
    }

    /// Steps backward in-place in O(1), pushing the command onto redo.
    pub fn undo(&mut self, title: &mut String, doc: &mut RichDocument) -> bool {
        self.undo_with_target(title, doc).is_some()
    }

    /// Steps forward in-place in O(1), pushing the command onto undo and returning the target.
    pub fn redo_with_target(
        &mut self,
        title: &mut String,
        doc: &mut RichDocument,
    ) -> Option<UndoTarget> {
        let cmd = self.redo.pop_back()?;
        self.last_edit_at = None;
        let target = match &cmd {
            EditCommand::ModifyBlock { idx, new, .. } => {
                if let Some(slot) = doc.blocks.get_mut(*idx) {
                    *slot = Arc::clone(new);
                }
                UndoTarget::Block(*idx)
            }
            EditCommand::InsertBlock { idx, block } => {
                let at = (*idx).min(doc.blocks.len());
                doc.blocks.insert(at, Arc::clone(block));
                UndoTarget::Block(*idx)
            }
            EditCommand::RemoveBlock { idx, .. } => {
                if *idx < doc.blocks.len() {
                    doc.blocks.remove(*idx);
                }
                UndoTarget::Block(idx.saturating_sub(1))
            }
            EditCommand::ChangeTitle { new, .. } => {
                *title = new.clone();
                UndoTarget::Title
            }
            EditCommand::ReplaceAll {
                new_title,
                new_blocks,
                ..
            } => {
                *title = new_title.clone();
                doc.blocks = new_blocks.clone();
                UndoTarget::Document
            }
        };
        self.undo.push_back(cmd);
        Some(target)
    }

    /// Steps forward in-place in O(1), pushing the command onto undo.
    pub fn redo(&mut self, title: &mut String, doc: &mut RichDocument) -> bool {
        self.redo_with_target(title, doc).is_some()
    }

    #[must_use]
    pub fn peek_undo_is_title(&self) -> bool {
        matches!(self.undo.back(), Some(EditCommand::ChangeTitle { .. }))
    }

    #[must_use]
    pub fn peek_redo_is_title(&self) -> bool {
        matches!(self.redo.back(), Some(EditCommand::ChangeTitle { .. }))
    }

    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.last_edit_at = None;
    }

    #[must_use]
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    #[must_use]
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    #[must_use]
    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich_model::InlineRun;

    #[test]
    fn delta_undo_redo_and_500ms_coalescing() {
        let mut stack = UndoStack::default();
        let mut title = "Initial".to_owned();
        let mut doc = RichDocument::empty();
        let t0 = Instant::now();

        let b0 = doc.blocks[0].clone();
        let b1 = Arc::new(RichBlock::Paragraph {
            runs: vec![InlineRun::plain("H")],
            align: Default::default(),
            indent: 0,
        });
        let b2 = Arc::new(RichBlock::Paragraph {
            runs: vec![InlineRun::plain("He")],
            align: Default::default(),
            indent: 0,
        });
        let b3 = Arc::new(RichBlock::Paragraph {
            runs: vec![InlineRun::plain("Hello")],
            align: Default::default(),
            indent: 0,
        });

        doc.blocks[0] = b1.clone();
        stack.push_command_at(
            EditCommand::ModifyBlock {
                idx: 0,
                old: b0.clone(),
                new: b1.clone(),
            },
            t0,
        );
        doc.blocks[0] = b2.clone();
        stack.push_command_at(
            EditCommand::ModifyBlock {
                idx: 0,
                old: b1,
                new: b2.clone(),
            },
            t0 + Duration::from_millis(120),
        );
        assert_eq!(stack.undo_len(), 1);

        // Edit after > 500ms creates a separate undo step.
        doc.blocks[0] = b3.clone();
        stack.push_command_at(
            EditCommand::ModifyBlock {
                idx: 0,
                old: b2.clone(),
                new: b3.clone(),
            },
            t0 + Duration::from_millis(700),
        );
        assert_eq!(stack.undo_len(), 2);

        assert!(stack.undo(&mut title, &mut doc));
        assert_eq!(doc.blocks[0], b2);
        assert!(stack.undo(&mut title, &mut doc));
        assert_eq!(doc.blocks[0], b0);
        assert!(!stack.undo(&mut title, &mut doc));
        assert!(stack.redo(&mut title, &mut doc));
        assert_eq!(doc.blocks[0], b2);
        assert!(stack.redo(&mut title, &mut doc));
        assert_eq!(doc.blocks[0], b3);
    }

    #[test]
    fn insert_remove_and_title_delta_round_trip() {
        let mut stack = UndoStack::default();
        let mut title = "A".to_owned();
        let mut doc = RichDocument::empty();

        stack.push_title_change(title.clone(), "B".to_owned());
        title = "B".to_owned();

        let hr = Arc::new(RichBlock::HorizontalRule);
        doc.blocks.insert(1, hr.clone());
        stack.push_insert_block(1, hr);
        assert_eq!(doc.blocks.len(), 2);

        assert!(stack.undo(&mut title, &mut doc));
        assert_eq!(doc.blocks.len(), 1);
        assert!(stack.undo(&mut title, &mut doc));
        assert_eq!(title, "A");

        assert!(stack.redo(&mut title, &mut doc));
        assert_eq!(title, "B");
        assert!(stack.redo(&mut title, &mut doc));
        assert_eq!(doc.blocks.len(), 2);
    }

    #[test]
    fn coalescing_back_to_original_drops_noop_and_targets_stay_accurate() {
        let mut stack = UndoStack::default();
        let mut doc = RichDocument::empty();
        let t0 = Instant::now();

        let b0 = doc.blocks[0].clone();
        let b1 = Arc::new(RichBlock::Paragraph {
            runs: vec![InlineRun::plain("X")],
            align: Default::default(),
            indent: 0,
        });
        stack.push_command_at(
            EditCommand::ModifyBlock {
                idx: 0,
                old: b0.clone(),
                new: b1.clone(),
            },
            t0,
        );
        stack.push_command_at(
            EditCommand::ModifyBlock {
                idx: 0,
                old: b1,
                new: b0,
            },
            t0 + Duration::from_millis(50),
        );
        assert!(!stack.can_undo());

        stack.push_command_at(
            EditCommand::ChangeTitle {
                old: "Initial".to_owned(),
                new: "Init".to_owned(),
            },
            t0,
        );
        stack.push_command_at(
            EditCommand::ChangeTitle {
                old: "Init".to_owned(),
                new: "Initial".to_owned(),
            },
            t0 + Duration::from_millis(80),
        );
        assert!(!stack.can_undo());

        stack.push_title_change("Initial".to_owned(), "Edited".to_owned());
        let mut title = "Edited".to_owned();
        assert!(stack.peek_undo_is_title());
        assert_eq!(stack.undo_with_target(&mut title, &mut doc), Some(UndoTarget::Title));
        assert_eq!(title, "Initial");
        assert!(stack.peek_redo_is_title());
        assert_eq!(stack.redo_with_target(&mut title, &mut doc), Some(UndoTarget::Title));
        assert_eq!(title, "Edited");

        let p2 = Arc::new(RichBlock::Paragraph {
            runs: vec![InlineRun::plain("Second")],
            align: Default::default(),
            indent: 0,
        });
        doc.blocks.push(p2.clone());
        stack.push_insert_block(1, p2);
        assert_eq!(
            stack.undo_with_target(&mut title, &mut doc),
            Some(UndoTarget::Block(0))
        );
        assert_eq!(
            stack.redo_with_target(&mut title, &mut doc),
            Some(UndoTarget::Block(1))
        );
    }
}
