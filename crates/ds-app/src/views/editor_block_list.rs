//! Virtualized block list state shared by the rich editor and the Markdown previews.
//!
//! Document edits invalidate only the blocks they change, so measured heights and the scroll
//! position survive typing, splitting, and merging.

use crate::rich_model::RichBlock;
use ds_types::id::ObjectId;
use gpui::{ListAlignment, ListOffset, ListState, Pixels, px};
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::sync::Arc;

/// Items before the first block: the note header, or the split-pane caption.
pub(crate) const LEAD_ITEMS: usize = 1;

/// Height assumed for blocks that have not been laid out yet.
const ESTIMATED_BLOCK_HEIGHT: f32 = 38.0;

#[derive(Default)]
struct Synced {
    note_id: Option<ObjectId>,
    blocks: Vec<Arc<RichBlock>>,
    has_footer: bool,
}

/// [`ListState`] of one pane together with the blocks it was last synchronized to.
pub struct EditorBlockList {
    pub state: ListState,
    synced: RefCell<Synced>,
    /// Viewport width at which every item last received a height estimate.
    ///
    /// `gpui::list` forgets all heights when its width changes.
    estimated_at: Cell<Option<Pixels>>,
}

impl Default for EditorBlockList {
    fn default() -> Self {
        Self {
            state: ListState::new(LEAD_ITEMS, ListAlignment::Top, px(240.0)),
            synced: RefCell::default(),
            estimated_at: Cell::new(None),
        }
    }
}

/// Returns the block range of `old` that an edit replaced, and the length of its replacement in `new`.
fn changed_blocks(old: &[Arc<RichBlock>], new: &[Arc<RichBlock>]) -> (Range<usize>, usize) {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (prefix..old.len() - suffix, new.len() - suffix - prefix)
}

impl EditorBlockList {
    /// Updates the list items to `blocks`, invalidating only the blocks that changed.
    ///
    /// Opening another note scrolls back to the top.
    pub(crate) fn sync(&self, note_id: &ObjectId, blocks: &[Arc<RichBlock>], has_footer: bool) {
        let mut synced = self.synced.borrow_mut();
        let same_note = synced.note_id.as_ref() == Some(note_id);
        if same_note
            && synced.has_footer == has_footer
            && synced.blocks.len() == blocks.len()
            && synced.blocks.iter().zip(blocks).all(|(a, b)| Arc::ptr_eq(a, b))
        {
            return;
        }
        let expected = LEAD_ITEMS + synced.blocks.len() + usize::from(synced.has_footer);
        if same_note && self.state.item_count() == expected {
            let footer = LEAD_ITEMS + synced.blocks.len();
            if synced.has_footer != has_footer {
                self.state.splice(
                    footer..footer + usize::from(synced.has_footer),
                    usize::from(has_footer),
                );
            }
            let (old, new_len) = changed_blocks(&synced.blocks, blocks);
            let items = LEAD_ITEMS + old.start..LEAD_ITEMS + old.end;
            if items.len() != new_len {
                self.state.splice(items, new_len);
                self.estimated_at.set(None);
            } else if new_len > 0 {
                self.state.remeasure_items(items);
            }
        } else {
            self.state.reset_with_uniform_height(
                LEAD_ITEMS + blocks.len() + usize::from(has_footer),
                px(ESTIMATED_BLOCK_HEIGHT),
            );
            self.estimated_at.set(None);
        }
        *synced = Synced { note_id: Some(note_id.clone()), blocks: blocks.to_vec(), has_footer };
    }

    /// Drops all heights and blocks and scrolls to the top, unless already showing `note_id`.
    pub(crate) fn forget_other_notes(&self, note_id: Option<&ObjectId>) {
        let is_current = note_id.is_some() && self.synced.borrow().note_id.as_ref() == note_id;
        if !is_current {
            self.synced.take();
            self.estimated_at.set(None);
            self.state.reset(LEAD_ITEMS);
        }
    }

    /// Scrolls the least distance that brings `block` into view, even if it was never laid out.
    pub(crate) fn reveal_block(&self, block: usize) {
        /// Unmeasured items to look past for a measured one: a split or merge touches at most a few.
        const NEARBY: usize = 8;
        let item = LEAD_ITEMS + block;
        let viewport = self.state.viewport_bounds();
        let scroll = self.state.logical_scroll_top();
        let to_top = || self.state.scroll_to(ListOffset { item_ix: item, offset_in_item: px(0.0) });
        if item <= scroll.item_ix || viewport.size.height <= px(0.0) {
            return to_top();
        }
        let estimate = px(ESTIMATED_BLOCK_HEIGHT);
        let measured = (scroll.item_ix..=item)
            .rev()
            .take(NEARBY)
            .find_map(|ix| self.state.bounds_for_item(ix).map(|b| (ix, b)));
        let (top, bottom) = match measured {
            Some((ix, b)) if ix == item => (b.top(), b.bottom()),
            Some((ix, b)) => {
                let top = b.bottom() + estimate * (item - ix - 1) as f32;
                (top, top + estimate)
            }
            None if item - scroll.item_ix < NEARBY => {
                let top = viewport.top() + estimate * (item - scroll.item_ix) as f32;
                (top, top + estimate)
            }
            None => return to_top(),
        };
        if top >= viewport.bottom() + viewport.size.height {
            to_top();
        } else if bottom > viewport.bottom() {
            self.state.scroll_by((bottom - viewport.bottom()).min(top - viewport.top()));
        }
    }

    /// Scrolls so the point `within` (0..=1) of the way through `block` sits `down` (0..=1) of the
    /// way down the viewport.
    pub(crate) fn scroll_to_block(&self, block: usize, within: f32, down: f32) {
        let viewport = self.state.viewport_bounds().size;
        if self.estimated_at.get() != Some(viewport.width) {
            self.estimated_at.set(Some(viewport.width));
            let _ = self.state.clone().with_uniform_item_height(px(ESTIMATED_BLOCK_HEIGHT));
        }
        let top_of = |item_ix: usize| {
            self.state.scroll_to(ListOffset { item_ix, offset_in_item: px(0.0) });
            -self.state.scroll_px_offset_for_scrollbar().y
        };
        let item = LEAD_ITEMS + block;
        let bottom = top_of(item + 1);
        let top = top_of(item);
        self.state.scroll_by((bottom - top) * within - viewport.height * down);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich_markdown::markdown_to_rich_doc;

    fn blocks(md: &str) -> Vec<Arc<RichBlock>> {
        markdown_to_rich_doc(md).blocks
    }

    #[test]
    fn changed_blocks_isolates_the_edited_range() {
        let base = blocks("# a\n\nb\n\nc\n\nd");
        assert_eq!(changed_blocks(&base, &blocks("# a\n\nb\n\nc\n\nd")), (4..4, 0));
        assert_eq!(changed_blocks(&base, &blocks("# a\n\nb!\n\nc\n\nd")), (1..2, 1));
        assert_eq!(changed_blocks(&base, &blocks("# a\n\nb\n\nx\n\nc\n\nd")), (2..2, 1));
        assert_eq!(changed_blocks(&base, &blocks("# a\n\nd")), (1..3, 0));
        // Repeated blocks must not be counted by both the prefix and the suffix.
        assert_eq!(changed_blocks(&blocks("a\n\na\n\na"), &blocks("a\n\na")), (2..3, 0));
    }

    #[test]
    fn sync_tracks_item_count_and_scroll_position_across_edits() {
        let list = EditorBlockList::default();
        let (n1, n2) = (ObjectId::from("n1"), ObjectId::from("n2"));
        list.sync(&n1, &blocks("a\n\nb\n\nc"), false);
        assert_eq!(list.state.item_count(), 4);
        list.state.scroll_to(ListOffset { item_ix: 3, offset_in_item: px(5.0) });
        list.sync(&n1, &blocks("a\n\nnew\n\nb\n\nc"), true);
        assert_eq!(list.state.item_count(), 6);
        assert_eq!(list.state.logical_scroll_top().item_ix, 4);
        list.sync(&n1, &blocks("a\n\nc"), false);
        assert_eq!(list.state.item_count(), 3);
        list.sync(&n2, &blocks("z"), true);
        assert_eq!(list.state.item_count(), 3);
        assert_eq!(list.state.logical_scroll_top().item_ix, 0);
    }
}
