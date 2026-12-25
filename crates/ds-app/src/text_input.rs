//! Entity-backed GPUI `EntityInputHandler` text field with full CJK/Chinese IME,
//! cursor/selection navigation, clipboard operations, Markdown mode, and rich-run support.

use crate::markdown_edit::MarkdownHistory;
use crate::markdown_syntax::FenceState;
use crate::rich_model::InlineRun;
pub(crate) use crate::text_input_utf16::{clamp_byte_range, clamp_char_boundary};
use crate::theme::ThemeMode;
use gpui::{
    App, Bounds, Context, EventEmitter, FocusHandle, Focusable, FontWeight, Pixels, Point,
    SharedString, WrappedLine, px,
};
use std::ops::Range;
use std::sync::Arc;

/// Events emitted by [`TextInput`] on edits, submission, boundary deletes, or editor delegation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextInputEvent {
    Changed(String),
    Submit(String),
    BackspaceAtStart,
    DeleteAtEnd,
    PasteImage { bytes: Vec<u8>, ext: String },
    /// Emitted when `delegate_editor_shortcuts` is enabled on left mouse-down.
    SelectionStarted { shift: bool },
    /// Emitted when `delegate_editor_shortcuts` is enabled on `Ctrl+C` / `Ctrl+Shift+C`.
    CopyRequested { plain: bool },
    /// Emitted when `delegate_editor_shortcuts` is enabled on second `Ctrl+A` (full block already selected).
    SelectAllBlocks,
    /// Emitted when `delegate_editor_shortcuts` is enabled and `Shift+Up`/`Shift+Down` hits top/bottom edge.
    ExtendSelectionBlock(isize),
    /// Emitted when `delegate_editor_shortcuts` is enabled and plain `Up`/`Down` hits top/bottom edge.
    NavigateBlock(isize),
    /// Emitted when `delegate_editor_shortcuts` is enabled on `Tab` / `Shift+Tab`.
    IndentBlock(i16),
    /// Emitted when `delegate_editor_shortcuts` is enabled on `Alt+Up` / `Alt+Down`.
    MoveBlock(isize),
    /// Emitted when `table_cell_mode` is enabled on `Alt+Left` / `Alt+Right`.
    MoveColumn(isize),
    /// Emitted when pasting TSV/Markdown multi-cell tabular text inside `table_cell_mode`.
    PasteTableText(String),
    /// Emitted when `delegate_editor_shortcuts` is enabled on `Ctrl+D`.
    DuplicateBlock,
    /// Emitted when pasting an HTTP(S) URL onto non-empty selected text.
    PasteUrlOnSelection { range: Range<usize>, url: String },
    /// Emitted when an inline editor popup (`/`, `#tag`) intercepts `Up` / `Down`.
    PopupNavigate(isize),
    /// Emitted when an inline editor popup (`/`, `#tag`) intercepts `Enter` / `Tab`.
    PopupConfirm,
    /// Emitted when `delegate_editor_shortcuts` is enabled on `Escape`.
    ClearSelection,
    /// Emitted when `delegate_editor_shortcuts` and `multi_block_selection` are set on `Backspace` / `Delete`.
    DeleteMultiBlockSelection,
    /// Emitted when `delegate_editor_shortcuts` and `multi_block_selection` are set on `Ctrl+X` / `Cmd+X`.
    CutRequested,
}

/// Cached shaped wrapped line layout entry for hit-testing, selection, and IME bounds.
pub struct LineLayoutEntry {
    pub byte_range: Range<usize>,
    pub line: Arc<WrappedLine>,
    pub y_offset: Pixels,
    pub height: Pixels,
    pub(crate) style: LineStyleKey,
}

/// Per-line highlight inputs that decide whether a shaped line can be reused after an edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct LineStyleKey {
    /// Markdown code fence open before this line.
    pub fence_in: FenceState,
    /// Markdown code fence open after this line.
    pub fence_out: FenceState,
    pub dimmed: bool,
    /// The IME preedit range touches this line.
    pub marked: bool,
}

/// Revision-keyed shaped line cache avoiding `shape_text` on unchanged frames.
#[derive(Clone)]
pub struct ShapedLineCache {
    pub text_rev: u64,
    pub theme_mode: ThemeMode,
    pub font_size_bits: u32,
    pub font_family: Option<String>,
    pub marked_range: Option<Range<usize>>,
    pub wrap_width_bits: Option<u32>,
    pub markdown_mode: bool,
    pub focus_mode: bool,
    pub active_para: Option<(usize, usize)>,
    pub lines: Arc<Vec<LineLayoutEntry>>,
    pub(crate) font_weight: FontWeight,
    pub(crate) line_height: Pixels,
    /// Lines were shaped from the plain text alone (no mask, placeholder, or rich inline runs).
    pub(crate) line_reusable: bool,
}

impl ShapedLineCache {
    /// Returns `true` when an unchanged line shaped for this cache looks the same in a new layout
    /// of equal width.
    pub(crate) fn can_reuse_lines(
        &self,
        input: &TextInput,
        theme_mode: ThemeMode,
        line_height: Pixels,
    ) -> bool {
        self.line_reusable
            && self.theme_mode == theme_mode
            && self.font_size_bits == input.font_size.to_bits()
            && self.font_family == input.font_family
            && self.font_weight == input.font_weight
            && self.markdown_mode == input.markdown_mode
            && self.line_height == line_height
    }

    pub(crate) fn matches_input(
        &self,
        input: &TextInput,
        theme_mode: ThemeMode,
        wrap_width_bits: Option<u32>,
        active_para: Option<(usize, usize)>,
    ) -> bool {
        let eff_marked = input.marked_range.as_ref().filter(|_| !input.text.is_empty());
        self.text_rev == input.text_rev
            && self.theme_mode == theme_mode
            && self.font_size_bits == input.font_size.to_bits()
            && self.font_family == input.font_family
            && self.marked_range.as_ref() == eff_marked
            && self.wrap_width_bits == wrap_width_bits
            && self.markdown_mode == input.markdown_mode
            && self.focus_mode == input.focus_mode
            && self.active_para == active_para
    }
}

/// Shaped lines for the last two wrap widths.
///
/// One layout pass may measure an input at two widths, so a single entry would miss every frame.
#[derive(Clone, Default)]
pub struct LayoutCaches([Option<ShapedLineCache>; 2]);

impl LayoutCaches {
    /// Edits after which an entry that was not refreshed belongs to an abandoned width.
    const MAX_STALE_REVISIONS: u64 = 8;

    pub(crate) fn iter(&self) -> impl Iterator<Item = &ShapedLineCache> {
        self.0.iter().flatten()
    }

    /// Returns the entry for `wrap_width_bits`, or the most recently added one.
    pub(crate) fn closest(&self, wrap_width_bits: Option<u32>) -> Option<&ShapedLineCache> {
        self.iter().find(|c| c.wrap_width_bits == wrap_width_bits).or_else(|| self.iter().next())
    }

    /// Replaces the entry of the same width, or else the older entry.
    pub(crate) fn store(&mut self, cache: ShapedLineCache) {
        let rev = cache.text_rev;
        for slot in &mut self.0 {
            if slot.as_ref().is_some_and(|c| rev.wrapping_sub(c.text_rev) > Self::MAX_STALE_REVISIONS) {
                *slot = None;
            }
        }
        let same_width = |c: &ShapedLineCache| c.wrap_width_bits == cache.wrap_width_bits;
        if self.0[1].as_ref().is_some_and(same_width) {
            self.0[1] = Some(cache);
        } else {
            if !self.0[0].as_ref().is_some_and(same_width) {
                self.0.swap(0, 1);
            }
            self.0[0] = Some(cache);
        }
    }
}

/// Entity-backed single-line or multiline text input implementing [`gpui::EntityInputHandler`].
pub struct TextInput {
    pub focus_handle: FocusHandle,
    pub text: String,
    pub selected_range: Range<usize>,
    pub selection_reversed: bool,
    pub marked_range: Option<Range<usize>>,
    pub placeholder: SharedString,
    pub masked: bool,
    pub multiline: bool,
    pub borderless: bool,
    pub read_only: bool,
    pub soft_wrap: bool,
    pub markdown_mode: bool,
    pub focus_mode: bool,
    pub auto_pair: bool,
    pub search_highlights: Vec<Range<usize>>,
    pub active_search_highlight: Option<Range<usize>>,
    pub md_history: MarkdownHistory,
    pub font_size: f32,
    pub font_family: Option<String>,
    pub font_weight: FontWeight,
    pub min_height: Option<f32>,
    pub styled_runs: Option<Arc<Vec<InlineRun>>>,
    pub is_selecting: bool,
    pub delegate_editor_shortcuts: bool,
    pub table_cell_mode: bool,
    pub local_undo: bool,
    pub multi_block_selection: bool,
    pub popup_active: bool,
    pub pending_click_pos: Option<Point<Pixels>>,
    pub last_bounds: Option<Bounds<Pixels>>,
    pub last_lines: Arc<Vec<LineLayoutEntry>>,
    pub last_line_height: Pixels,
    pub text_rev: u64,
    pub layout_cache: LayoutCaches,
}

impl EventEmitter<TextInputEvent> for TextInput {}

impl Focusable for TextInput {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TextInput {
    /// Creates a new empty [`TextInput`] with its own [`FocusHandle`].
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            text: String::new(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            placeholder: SharedString::default(),
            masked: false,
            multiline: false,
            borderless: false,
            read_only: false,
            soft_wrap: false,
            markdown_mode: false,
            focus_mode: false,
            auto_pair: true,
            search_highlights: Vec::new(),
            active_search_highlight: None,
            md_history: MarkdownHistory::new(),
            font_size: 14.5,
            font_family: None,
            font_weight: FontWeight::NORMAL,
            min_height: None,
            styled_runs: None,
            is_selecting: false,
            delegate_editor_shortcuts: false,
            table_cell_mode: false,
            local_undo: true,
            multi_block_selection: false,
            popup_active: false,
            pending_click_pos: None,
            last_bounds: None,
            last_lines: Arc::new(Vec::new()),
            last_line_height: px(20.0),
            text_rev: 0,
            layout_cache: LayoutCaches::default(),
        }
    }

    #[inline]
    pub fn bump_rev(&mut self) {
        self.text_rev = self.text_rev.wrapping_add(1);
    }

    pub fn set_multiline(&mut self, multiline: bool) {
        if self.multiline != multiline {
            self.multiline = multiline;
            self.bump_rev();
        }
    }

    pub fn set_soft_wrap(&mut self, soft_wrap: bool) {
        if self.soft_wrap != soft_wrap {
            self.soft_wrap = soft_wrap;
            self.bump_rev();
        }
    }

    #[inline]
    #[must_use]
    pub fn should_wrap(&self) -> bool {
        self.multiline || self.soft_wrap
    }

    pub fn set_styled_runs(&mut self, runs: Option<Arc<Vec<InlineRun>>>, cx: &mut Context<Self>) {
        self.styled_runs = runs;
        self.bump_rev();
        cx.notify();
    }

    #[must_use]
    pub fn with_placeholder(mut self, ph: impl Into<SharedString>) -> Self { self.placeholder = ph.into(); self }
    pub fn set_placeholder(&mut self, ph: impl Into<SharedString>, cx: &mut Context<Self>) {
        let next = ph.into();
        if self.placeholder != next { self.placeholder = next; self.bump_rev(); cx.notify(); }
    }
    #[must_use]
    pub fn with_masked(mut self, masked: bool) -> Self { self.masked = masked; self }
    #[must_use]
    pub fn with_multiline(mut self, multiline: bool) -> Self { self.multiline = multiline; self }
    #[must_use]
    pub fn with_soft_wrap(mut self, soft_wrap: bool) -> Self { self.soft_wrap = soft_wrap; self }
    #[must_use]
    pub fn with_borderless(mut self, borderless: bool) -> Self { self.borderless = borderless; self }
    #[must_use]
    pub fn with_markdown_mode(mut self, markdown_mode: bool) -> Self { self.markdown_mode = markdown_mode; self }
    #[must_use]
    pub fn with_focus_mode(mut self, focus_mode: bool) -> Self { self.focus_mode = focus_mode; self }
    #[must_use]
    pub fn with_auto_pair(mut self, auto_pair: bool) -> Self { self.auto_pair = auto_pair; self }
    #[must_use]
    pub fn with_font_size(mut self, font_size: f32) -> Self { self.font_size = font_size; self }
    #[must_use]
    pub fn with_font_family(mut self, family: Option<String>) -> Self { self.font_family = family; self }
    #[must_use]
    pub fn with_font_weight(mut self, weight: FontWeight) -> Self { self.font_weight = weight; self }
    #[must_use]
    pub fn with_min_height(mut self, min_h: f32) -> Self { self.min_height = Some(min_h); self }
    #[must_use]
    pub fn with_delegate_editor_shortcuts(mut self, delegate: bool) -> Self {
        self.delegate_editor_shortcuts = delegate;
        self
    }
    #[must_use]
    pub fn with_local_undo(mut self, local_undo: bool) -> Self {
        self.local_undo = local_undo;
        self
    }

    pub fn set_focus_mode(&mut self, focus_mode: bool, cx: &mut Context<Self>) {
        if self.focus_mode != focus_mode { self.focus_mode = focus_mode; self.bump_rev(); cx.notify(); }
    }
    pub fn set_auto_pair(&mut self, auto_pair: bool, cx: &mut Context<Self>) {
        if self.auto_pair != auto_pair { self.auto_pair = auto_pair; cx.notify(); }
    }
    pub fn set_font_size(&mut self, font_size: f32, cx: &mut Context<Self>) {
        if (self.font_size - font_size).abs() > f32::EPSILON { self.font_size = font_size; self.bump_rev(); cx.notify(); }
    }
    pub fn set_font_family(&mut self, font_family: Option<String>, cx: &mut Context<Self>) {
        if self.font_family != font_family { self.font_family = font_family; self.bump_rev(); cx.notify(); }
    }
    pub fn set_masked(&mut self, masked: bool, cx: &mut Context<Self>) {
        if self.masked != masked { self.masked = masked; self.bump_rev(); cx.notify(); }
    }

    /// Sets search match highlight spans (with optional emphasized active span) and notifies GPUI.
    pub fn set_search_highlights(
        &mut self,
        all: Vec<Range<usize>>,
        active: Option<Range<usize>>,
        cx: &mut Context<Self>,
    ) {
        self.search_highlights = all
            .into_iter()
            .map(|r| clamp_byte_range(&self.text, r))
            .filter(|r| !r.is_empty())
            .collect();
        self.search_highlights.sort_unstable_by_key(|r| (r.start, r.end));
        self.active_search_highlight = active
            .map(|r| clamp_byte_range(&self.text, r))
            .filter(|r| !r.is_empty());
        cx.notify();
    }

    /// Clears search match highlight spans if any were active.
    pub fn clear_search_highlights(&mut self, cx: &mut Context<Self>) {
        if !self.search_highlights.is_empty() || self.active_search_highlight.is_some() {
            self.search_highlights.clear();
            self.active_search_highlight = None;
            cx.notify();
        }
    }

    /// Index into `last_lines` of the line holding `byte`; requires at least one laid-out line.
    pub(crate) fn line_index_for_byte(&self, byte: usize) -> usize {
        self.last_lines
            .partition_point(|e| e.byte_range.end < byte)
            .min(self.last_lines.len() - 1)
    }

    /// Index into `last_lines` of the line at `y`; requires at least one laid-out line.
    pub(crate) fn line_index_for_y(&self, y: Pixels) -> usize {
        self.last_lines
            .partition_point(|e| e.y_offset + e.height <= y)
            .min(self.last_lines.len() - 1)
    }

    /// Returns the measured Y offset relative to the top of this input for `byte_offset`.
    #[must_use]
    pub fn y_offset_for_byte(&self, byte_offset: usize) -> Option<Pixels> {
        if self.last_lines.is_empty() {
            return None;
        }
        let clamped = clamp_char_boundary(&self.text, byte_offset);
        let entry = &self.last_lines[self.line_index_for_byte(clamped)];
        let rel = (clamped - entry.byte_range.start).min(entry.byte_range.len());
        let local_y = entry
            .line
            .position_for_index(rel, self.last_line_height)
            .map_or(px(0.0), |p| p.y);
        Some(entry.y_offset + local_y)
    }

    pub fn set_cursor(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.pending_click_pos = None;
        let clamped = clamp_char_boundary(&self.text, offset);
        let next = clamped..clamped;
        if self.selected_range != next || self.selection_reversed || self.marked_range.is_some() {
            self.selected_range = next;
            self.selection_reversed = false;
            self.marked_range = None;
            cx.notify();
        }
    }

    pub(crate) fn set_selection_range(
        &mut self,
        range: Range<usize>,
        reversed: bool,
        cx: &mut Context<Self>,
    ) {
        self.pending_click_pos = None;
        let next = clamp_byte_range(&self.text, range);
        let next_rev = reversed && !next.is_empty();
        let cleared = self.marked_range.take().is_some();
        if cleared {
            self.bump_rev();
        }
        if self.selected_range != next || self.selection_reversed != next_rev || cleared {
            self.selected_range = next;
            self.selection_reversed = next_rev;
            cx.notify();
        }
    }

    pub(crate) fn set_pending_click(&mut self, pos: Point<Pixels>) {
        self.last_bounds = None;
        self.pending_click_pos = Some(pos);
        self.marked_range = None;
        self.is_selecting = true;
    }

    pub(crate) fn update_drag_selection(&mut self, point: Point<Pixels>, cx: &mut Context<Self>) {
        if self.is_selecting
            && let Some(idx) = self.byte_index_for_point(point)
        {
            self.move_to(idx, true, cx);
        }
    }

    pub(crate) fn stop_selecting(&mut self) {
        self.is_selecting = false;
    }

    /// Returns the selection clamped and ordered to valid UTF-8 character boundaries.
    #[must_use]
    pub fn clamped_selected_range(&self) -> Range<usize> {
        clamp_byte_range(&self.text, self.selected_range.clone())
    }

    /// Returns the currently selected slice safely clamped to valid UTF-8 boundaries.
    #[must_use]
    pub fn selected_text(&self) -> &str {
        &self.text[self.clamped_selected_range()]
    }

    /// Returns the active caret byte offset in `self.text`.
    #[must_use]
    pub fn cursor_offset(&self) -> usize {
        let sel = self.clamped_selected_range();
        if self.selection_reversed { sel.start } else { sel.end }
    }

    /// Replaces text programmatically (clearing history/IME preedit and placing cursor at end).
    pub fn set_text(&mut self, value: impl Into<String>, cx: &mut Context<Self>) {
        let next = normalize_text_for_flags(value.into(), self.multiline, self.soft_wrap);
        self.md_history.clear();
        self.search_highlights.clear();
        self.active_search_highlight = None;
        self.pending_click_pos = None;
        if self.text != next {
            self.text = next;
            let len = self.text.len();
            self.selected_range = len..len;
            self.selection_reversed = false;
            self.marked_range = None;
            self.bump_rev();
            cx.notify();
        }
    }

    /// Replaces text and selection, optionally recording a Markdown undo snapshot, and emits `Changed`.
    pub fn set_text_and_selection(
        &mut self,
        text: impl Into<String>,
        sel: Range<usize>,
        record_undo: bool,
        cx: &mut Context<Self>,
    ) {
        if record_undo {
            self.record_md_undo();
        }
        self.apply_text_and_selection(text.into(), sel, cx);
    }

    #[inline]
    #[must_use]
    pub(crate) fn should_record_local_undo(&self) -> bool {
        (self.markdown_mode || self.local_undo) && !self.masked && !self.read_only
    }

    pub fn record_md_undo(&mut self) { self.md_history.record(self.text.clone(), self.selected_range.clone()); }
    #[must_use]
    pub fn can_md_undo(&self) -> bool { self.md_history.can_undo() }
    #[must_use]
    pub fn can_md_redo(&self) -> bool { self.md_history.can_redo() }

    pub fn md_undo(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((prev, sel)) = self.md_history.undo(&self.text, self.selected_range.clone()) else { return false; };
        self.apply_text_and_selection(prev, sel, cx);
        true
    }

    pub fn md_redo(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((next, sel)) = self.md_history.redo(&self.text, self.selected_range.clone()) else { return false; };
        self.apply_text_and_selection(next, sel, cx);
        true
    }

    fn apply_text_and_selection(&mut self, next: String, sel: Range<usize>, cx: &mut Context<Self>) {
        self.text = normalize_text_for_flags(next, self.multiline, self.soft_wrap);
        let s = clamp_char_boundary(&self.text, sel.start);
        let e = clamp_char_boundary(&self.text, sel.end).max(s);
        self.selected_range = s..e;
        self.selection_reversed = false;
        self.marked_range = None;
        self.pending_click_pos = None;
        self.bump_rev();
        cx.emit(TextInputEvent::Changed(self.text.clone()));
        cx.notify();
    }

    /// Updates text and optional shared rich inline runs without moving cursor unless out of bounds.
    pub fn set_text_and_runs(&mut self, value: impl Into<String>, runs: Option<Arc<Vec<InlineRun>>>, cx: &mut Context<Self>) {
        let next = normalize_text_for_flags(value.into(), self.multiline, self.soft_wrap);
        self.styled_runs = runs;
        self.pending_click_pos = None;
        self.marked_range = None;
        if self.text != next {
            self.text = next;
        }
        self.selected_range = clamp_byte_range(&self.text, self.selected_range.clone());
        self.bump_rev();
        cx.notify();
    }

    /// Clears text, selection, marked range, and Markdown undo history.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.text.clear();
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.pending_click_pos = None;
        self.search_highlights.clear();
        self.active_search_highlight = None;
        self.md_history.clear();
        self.bump_rev();
        cx.notify();
    }

    pub(crate) fn clear_marked_range(&mut self, cx: &mut Context<Self>) -> bool {
        if self.marked_range.take().is_some() {
            self.bump_rev();
            cx.emit(TextInputEvent::Changed(self.text.clone()));
            cx.notify();
            true
        } else {
            false
        }
    }

    pub(crate) fn move_to(&mut self, offset: usize, extend: bool, cx: &mut Context<Self>) {
        self.pending_click_pos = None;
        let (sel_changed, cleared_marked) = apply_cursor_move(
            &self.text,
            &mut self.selected_range,
            &mut self.selection_reversed,
            &mut self.marked_range,
            offset,
            extend,
        );
        if cleared_marked {
            self.bump_rev();
            cx.emit(TextInputEvent::Changed(self.text.clone()));
        }
        if sel_changed || cleared_marked {
            cx.notify();
        }
    }

    pub(crate) fn splice_range(&mut self, range: Range<usize>, replacement: &str, cx: &mut Context<Self>) {
        self.pending_click_pos = None;
        let start = clamp_char_boundary(&self.text, range.start);
        let end = clamp_char_boundary(&self.text, range.end).max(start);
        let clean = if self.multiline {
            replacement.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            replacement.replace(['\r', '\n'], "")
        };
        if self.should_record_local_undo() && self.marked_range.is_none() && !(start == end && clean.is_empty()) {
            self.record_md_undo();
        }
        self.text.replace_range(start..end, &clean);
        let caret = start + clean.len();
        self.selected_range = caret..caret;
        self.selection_reversed = false;
        self.marked_range = None;
        self.bump_rev();
        cx.emit(TextInputEvent::Changed(self.text.clone()));
        cx.notify();
    }
}

pub(crate) fn normalize_text_for_flags(text: String, multiline: bool, soft_wrap: bool) -> String {
    if multiline || soft_wrap {
        if !text.as_bytes().contains(&b'\r') {
            text
        } else {
            text.replace("\r\n", "\n").replace('\r', "\n")
        }
    } else if !text.as_bytes().iter().any(|&b| b == b'\r' || b == b'\n') {
        text
    } else {
        text.replace(['\r', '\n'], "")
    }
}

pub(crate) fn apply_cursor_move(
    text: &str,
    selected_range: &mut Range<usize>,
    selection_reversed: &mut bool,
    marked_range: &mut Option<Range<usize>>,
    offset: usize,
    extend: bool,
) -> (bool, bool) {
    let prev_range = selected_range.clone();
    let prev_rev = *selection_reversed;
    let cleared_marked = marked_range.take().is_some();
    let clamped = clamp_char_boundary(text, offset);
    if extend {
        let sel = clamp_byte_range(text, selected_range.clone());
        let anchor = if *selection_reversed { sel.end } else { sel.start };
        if clamped < anchor {
            *selected_range = clamped..anchor;
            *selection_reversed = true;
        } else {
            *selected_range = anchor..clamped;
            *selection_reversed = false;
        }
    } else {
        *selected_range = clamped..clamped;
        *selection_reversed = false;
    }
    (
        *selected_range != prev_range || *selection_reversed != prev_rev,
        cleared_marked,
    )
}

#[cfg(test)]
mod tests {
    use super::normalize_text_for_flags;

    #[test]
    fn normalize_text_for_flags_strips_single_line_and_normalizes_wrapping() {
        assert_eq!(normalize_text_for_flags("a\r\nb\rc\nd".to_owned(), false, false), "abcd");
        assert_eq!(normalize_text_for_flags("plain".to_owned(), false, false), "plain");
        assert_eq!(normalize_text_for_flags("a\r\nb\rc\nd".to_owned(), false, true), "a\nb\nc\nd");
        assert_eq!(normalize_text_for_flags("a\r\nb\rc\nd".to_owned(), true, false), "a\nb\nc\nd");
    }
}

#[cfg(test)]
mod layout_cache_tests {
    use super::*;

    fn entry(width: u32, text_rev: u64) -> ShapedLineCache {
        ShapedLineCache {
            text_rev,
            theme_mode: ThemeMode::default(),
            font_size_bits: 0,
            font_family: None,
            marked_range: None,
            wrap_width_bits: Some(width),
            markdown_mode: true,
            focus_mode: false,
            active_para: None,
            lines: Arc::default(),
            font_weight: FontWeight::NORMAL,
            line_height: px(0.0),
            line_reusable: true,
        }
    }

    fn widths(caches: &LayoutCaches) -> Vec<(u32, u64)> {
        caches.iter().map(|c| (c.wrap_width_bits.unwrap(), c.text_rev)).collect()
    }

    #[test]
    fn layout_caches_keep_two_widths_and_drop_abandoned_ones() {
        let mut caches = LayoutCaches::default();
        caches.store(entry(100, 1));
        caches.store(entry(200, 1));
        assert_eq!(widths(&caches), [(200, 1), (100, 1)]);
        // Alternating widths refresh their own entries.
        caches.store(entry(100, 2));
        caches.store(entry(200, 2));
        assert_eq!(widths(&caches), [(200, 2), (100, 2)]);
        // A third width evicts the older entry, not the newest.
        caches.store(entry(300, 2));
        assert_eq!(widths(&caches), [(300, 2), (200, 2)]);
        assert_eq!(caches.closest(Some(200)).unwrap().wrap_width_bits, Some(200));
        assert_eq!(caches.closest(Some(999)).unwrap().wrap_width_bits, Some(300));
        caches.store(entry(300, 20));
        assert_eq!(widths(&caches), [(300, 20)]);
    }
}
