//! GPUI `EntityInputHandler`, `Render`, visual-line hit-testing, and UTF-16 CJK tests for [`TextInput`].

use crate::markdown_edit::try_markdown_auto_pair;
use crate::text_input::{TextInput, TextInputEvent};
use crate::text_input_elem::TextElement;
use crate::text_input_utf16::{
    byte_to_utf16, clamp_byte_range, clamp_char_boundary, next_word_boundary, prev_word_boundary,
    utf16_to_byte,
};
use crate::theme::DsTheme;
use gpui::{
    Bounds, Context, EntityInputHandler, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Render, Styled,
    UTF16Selection, Window, div, px,
};
use std::ops::Range;

impl TextInput {
    pub(crate) fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        cx.stop_propagation();
        self.pending_click_pos = None;
        self.is_selecting = true;
        let had_marked = self.clear_marked_range(cx);
        if event.click_count >= 3 {
            self.selected_range = 0..self.text.len();
            self.selection_reversed = false;
            cx.notify();
        } else if let Some(idx) = self.byte_index_for_point(event.position) {
            if event.click_count == 2 {
                let s = prev_word_boundary(&self.text, idx);
                let e = next_word_boundary(&self.text, idx);
                self.selected_range = s..e;
                self.selection_reversed = false;
                cx.notify();
            } else {
                self.move_to(idx, event.modifiers.shift, cx);
            }
        }
        if had_marked {
            window.notify_text_input_changed(&self.focus_handle);
        } else {
            window.notify_text_selection_changed(&self.focus_handle);
        }
        window.invalidate_character_coordinates();
        if self.delegate_editor_shortcuts {
            cx.emit(TextInputEvent::SelectionStarted {
                shift: event.modifiers.shift,
            });
        }
    }

    pub(crate) fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            if event.pressed_button != Some(MouseButton::Left) {
                self.is_selecting = false;
                return;
            }
            if let Some(idx) = self.byte_index_for_point(event.position) {
                let prev_sel = self.selected_range.clone();
                let prev_rev = self.selection_reversed;
                self.move_to(idx, true, cx);
                if self.selected_range != prev_sel || self.selection_reversed != prev_rev {
                    window.notify_text_selection_changed(&self.focus_handle);
                }
            }
        }
    }

    pub(crate) fn on_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.stop_selecting();
    }

    pub(crate) fn move_vertical(&mut self, delta: isize, extend: bool, cx: &mut Context<Self>) {
        if self.last_lines.is_empty() || delta == 0 {
            return;
        }
        let lh = self.last_line_height.max(px(1.0));
        let cur = self.cursor_offset();
        let line_idx = self
            .last_lines
            .iter()
            .position(|e| cur >= e.byte_range.start && cur <= e.byte_range.end)
            .unwrap_or(self.last_lines.len() - 1);
        let cur_entry = &self.last_lines[line_idx];
        let cur_rel = cur
            .saturating_sub(cur_entry.byte_range.start)
            .min(cur_entry.byte_range.len());
        let pos = cur_entry.line.position_for_index(cur_rel, lh).unwrap_or_default();
        let cur_rows = cur_entry.line.wrap_boundaries().len() + 1;
        let cur_row = (((f32::from(pos.y) / f32::from(lh)) + 0.25) as usize).min(cur_rows - 1);

        let (target_idx, target_row) = if delta < 0 {
            if cur_row > 0 {
                (line_idx, cur_row - 1)
            } else if line_idx > 0 {
                let prev_rows = self.last_lines[line_idx - 1].line.wrap_boundaries().len();
                (line_idx - 1, prev_rows)
            } else {
                if self.delegate_editor_shortcuts {
                    if extend {
                        cx.emit(TextInputEvent::ExtendSelectionBlock(-1));
                    } else {
                        cx.emit(TextInputEvent::NavigateBlock(-1));
                    }
                }
                return;
            }
        } else if cur_row + 1 < cur_rows {
            (line_idx, cur_row + 1)
        } else if line_idx + 1 < self.last_lines.len() {
            (line_idx + 1, 0)
        } else {
            if self.delegate_editor_shortcuts {
                if extend {
                    cx.emit(TextInputEvent::ExtendSelectionBlock(1));
                } else {
                    cx.emit(TextInputEvent::NavigateBlock(1));
                }
            }
            return;
        };

        let target_entry = &self.last_lines[target_idx];
        let target_y = lh * (target_row as f32 + 0.5);
        let rel = target_entry
            .line
            .closest_index_for_position(Point::new(pos.x, target_y), lh)
            .unwrap_or_else(|e| e)
            .min(target_entry.byte_range.len());
        self.move_to(target_entry.byte_range.start + rel, extend, cx);
    }

    pub(crate) fn byte_index_for_point(&self, point: Point<Pixels>) -> Option<usize> {
        let bounds = self.last_bounds?;
        if self.last_lines.is_empty() {
            return Some(0);
        }
        let lh = self.last_line_height.max(px(1.0));
        let rel_y = (point.y - bounds.top()).max(px(0.0));
        let line_idx = self
            .last_lines
            .iter()
            .position(|e| rel_y < e.y_offset + e.height)
            .unwrap_or(self.last_lines.len() - 1);
        let entry = &self.last_lines[line_idx];
        let rel_x = (point.x - bounds.left()).max(px(0.0));
        let local_y = (rel_y - entry.y_offset)
            .max(px(0.0))
            .min((entry.height - px(0.5)).max(px(0.0)));
        let char_idx = entry
            .line
            .closest_index_for_position(Point::new(rel_x, local_y), lh)
            .unwrap_or_else(|e| e);
        if self.masked {
            let char_count = char_idx / "•".len();
            let real_byte = self
                .text
                .char_indices()
                .nth(char_count)
                .map_or(self.text.len(), |(i, _)| i);
            Some(real_byte)
        } else {
            let clamped = char_idx.min(entry.byte_range.len());
            Some(clamp_char_boundary(&self.text, entry.byte_range.start + clamped))
        }
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let a = utf16_to_byte(&self.text, range_utf16.start);
        let b = utf16_to_byte(&self.text, range_utf16.end);
        let (s, e) = (a.min(b), a.max(b));
        adjusted_range.replace(byte_to_utf16(&self.text, s)..byte_to_utf16(&self.text, e));
        Some(self.text[s..e].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let sel = self.clamped_selected_range();
        Some(UTF16Selection {
            range: byte_to_utf16(&self.text, sel.start)..byte_to_utf16(&self.text, sel.end),
            reversed: self.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let a = utf16_to_byte(&self.text, range_utf16.start);
        let b = utf16_to_byte(&self.text, range_utf16.end);
        let next = a.min(b)..a.max(b);
        self.pending_click_pos = None;
        if self.selected_range != next || self.selection_reversed {
            self.selected_range = next;
            self.selection_reversed = false;
            window.notify_text_selection_changed(&self.focus_handle);
            window.invalidate_character_coordinates();
            cx.notify();
        }
    }

    fn text_length_utf16(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<usize> {
        Some(self.text.encode_utf16().count())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range.as_ref().and_then(|r| {
            let clamped = clamp_byte_range(&self.text, r.clone());
            (!clamped.is_empty())
                .then(|| byte_to_utf16(&self.text, clamped.start)..byte_to_utf16(&self.text, clamped.end))
        })
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.marked_range.take().is_some() {
            self.bump_rev();
            window.notify_text_input_changed(&self.focus_handle);
            window.invalidate_character_coordinates();
            cx.emit(TextInputEvent::Changed(self.text.clone()));
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        self.pending_click_pos = None;
        if self.markdown_mode
            && self.auto_pair
            && self.marked_range.is_none()
            && range_utf16.is_none()
        {
            let mut chars = text.chars();
            if let (Some(ch), None) = (chars.next(), chars.next())
                && let Some((next, next_sel)) =
                    try_markdown_auto_pair(&self.text, self.clamped_selected_range(), ch)
            {
                let record = next != self.text;
                self.set_text_and_selection(next, next_sel, record, cx);
                window.notify_text_input_changed(&self.focus_handle);
                window.invalidate_character_coordinates();
                return;
            }
        }
        let range = resolve_replacement_byte_range(
            &self.text,
            &self.selected_range,
            self.marked_range.as_ref(),
            range_utf16,
        );
        self.splice_range(range, text, cx);
        window.notify_text_input_changed(&self.focus_handle);
        window.invalidate_character_coordinates();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        self.pending_click_pos = None;
        let has_clean_text = if self.multiline {
            !new_text.replace("\r\n", "\n").replace('\r', "\n").is_empty()
        } else {
            !new_text.replace(['\r', '\n'], "").is_empty()
        };
        if self.should_record_local_undo() && self.marked_range.is_none() && has_clean_text {
            self.record_md_undo();
        }
        apply_replace_and_mark(
            &mut self.text,
            &mut self.selected_range,
            &mut self.selection_reversed,
            &mut self.marked_range,
            self.multiline,
            range_utf16,
            new_text,
            new_selected_range_utf16,
        );
        self.bump_rev();
        window.notify_text_input_changed(&self.focus_handle);
        window.invalidate_character_coordinates();
        cx.emit(TextInputEvent::Changed(self.text.clone()));
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let raw_s = utf16_to_byte(&self.text, range_utf16.start);
        let raw_e = utf16_to_byte(&self.text, range_utf16.end);
        let (raw_s, raw_e) = (raw_s.min(raw_e), raw_s.max(raw_e));
        let (byte_start, byte_end) = if self.masked && !self.text.is_empty() {
            let dot = "•".len();
            let s = self.text[..clamp_char_boundary(&self.text, raw_s)].chars().count() * dot;
            let e = self.text[..clamp_char_boundary(&self.text, raw_e)].chars().count() * dot;
            (s, e)
        } else {
            (raw_s, raw_e)
        };
        let lh = self.last_line_height.max(px(1.0));
        for entry in self.last_lines.iter() {
            if byte_start >= entry.byte_range.start && byte_start <= entry.byte_range.end {
                let rel_s = byte_start
                    .saturating_sub(entry.byte_range.start)
                    .min(entry.byte_range.len());
                let rel_e = byte_end
                    .min(entry.byte_range.end)
                    .saturating_sub(entry.byte_range.start);
                let p1 = entry.line.position_for_index(rel_s, lh).unwrap_or_default();
                let p2 = entry.line.position_for_index(rel_e, lh).unwrap_or(p1);
                let origin_y = element_bounds.top() + entry.y_offset;
                let x2 = if (p2.y - p1.y).abs() < px(0.5) {
                    p2.x.max(p1.x + px(2.0))
                } else {
                    p1.x + px(2.0)
                };
                return Some(Bounds::from_corners(
                    Point::new(element_bounds.left() + p1.x, origin_y + p1.y),
                    Point::new(element_bounds.left() + x2, origin_y + p1.y + lh),
                ));
            }
        }
        if let Some(last) = self.last_lines.last() {
            let rel_end = last.byte_range.len();
            let p = last.line.position_for_index(rel_end, lh).unwrap_or_default();
            let origin_y = element_bounds.top() + last.y_offset;
            return Some(Bounds::from_corners(
                Point::new(element_bounds.left() + p.x, origin_y + p.y),
                Point::new(element_bounds.left() + p.x + px(2.0), origin_y + p.y + lh),
            ));
        }
        Some(Bounds::from_corners(
            element_bounds.origin,
            Point::new(element_bounds.left() + px(2.0), element_bounds.top() + lh),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let byte_idx = self.byte_index_for_point(point)?;
        Some(byte_to_utf16(&self.text, byte_idx))
    }

    fn accepts_text_input(&self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        #[cfg(target_os = "windows")]
        {
            !self.read_only && !self.masked
        }
        #[cfg(not(target_os = "windows"))]
        {
            !self.read_only
        }
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.try_global::<DsTheme>().cloned().unwrap_or_default();
        let focused = window.is_window_active() && self.focus_handle.is_focused(window);
        let mut container = div()
            .key_context("TextInput")
            .track_focus(&self.focus_handle)
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .cursor_text()
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up));

        if !self.borderless {
            let h = self.min_height.unwrap_or(if self.multiline { 56.0 } else { 36.0 });
            container = container
                .min_h(px(h))
                .px_3()
                .py_1p5()
                .rounded(px(8.0))
                .bg(if focused { theme.input_focus_bg } else { theme.input_bg })
                .border_1()
                .border_color(if focused { theme.primary } else { theme.border })
                .flex()
                .items_center();
        } else if let Some(h) = self.min_height {
            container = container.min_h(px(h));
        }

        container.child(TextElement::new(cx.entity()))
    }
}

pub(crate) fn resolve_replacement_byte_range(
    text: &str,
    selected_range: &Range<usize>,
    marked_range: Option<&Range<usize>>,
    range_utf16: Option<Range<usize>>,
) -> Range<usize> {
    range_utf16
        .map(|r| {
            let s = utf16_to_byte(text, r.start);
            let e = utf16_to_byte(text, r.end);
            s.min(e)..s.max(e)
        })
        .or_else(|| {
            marked_range
                .map(|r| clamp_byte_range(text, r.clone()))
                .filter(|r| !r.is_empty())
        })
        .unwrap_or_else(|| clamp_byte_range(text, selected_range.clone()))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_replace_and_mark(
    text: &mut String,
    selected_range: &mut Range<usize>,
    selection_reversed: &mut bool,
    marked_range: &mut Option<Range<usize>>,
    multiline: bool,
    range_utf16: Option<Range<usize>>,
    new_text: &str,
    new_selected_range_utf16: Option<Range<usize>>,
) {
    let clamped = resolve_replacement_byte_range(
        text,
        selected_range,
        marked_range.as_ref(),
        range_utf16,
    );
    let (start, end) = (clamped.start, clamped.end);
    let clean = if multiline {
        new_text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        new_text.replace(['\r', '\n'], "")
    };
    text.replace_range(start..end, &clean);
    if clean.is_empty() {
        *marked_range = None;
        *selected_range = start..start;
    } else {
        *marked_range = Some(start..start + clean.len());
        *selected_range = new_selected_range_utf16.map_or_else(
            || (start + clean.len())..(start + clean.len()),
            |r| {
                let s = start + utf16_to_byte(&clean, r.start);
                let e = start + utf16_to_byte(&clean, r.end);
                s.min(e)..s.max(e)
            },
        );
    }
    *selection_reversed = false;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text_input::apply_cursor_move;
    use crate::text_input_utf16::{next_char_boundary, prev_char_boundary};

    #[test]
    fn utf16_and_utf8_cjk_conversions_are_exact() {
        let s = "Hello中文!";
        assert_eq!(byte_to_utf16(s, 5), 5);
        assert_eq!(byte_to_utf16(s, 8), 6);
        assert_eq!(byte_to_utf16(s, 11), 7);
        assert_eq!(utf16_to_byte(s, 6), 8);
        assert_eq!(utf16_to_byte(s, 7), 11);
        assert_eq!(prev_char_boundary(s, 8), 5);
        assert_eq!(next_char_boundary(s, 5), 8);
    }

    #[test]
    fn emoji_surrogate_pair_utf16_round_trips() {
        let s = "A📝B";
        assert_eq!(byte_to_utf16(s, 1), 1);
        assert_eq!(byte_to_utf16(s, 5), 3);
        assert_eq!(utf16_to_byte(s, 3), 5);
        assert_eq!(utf16_to_byte(s, 4), 6);
    }

    #[test]
    fn mid_string_ime_preedit_and_commit_stays_at_chosen_cursor() {
        let mut text = "你好世界".to_owned();
        let mut sel = 6..6;
        let mut rev = false;
        let mut marked = None;

        apply_replace_and_mark(&mut text, &mut sel, &mut rev, &mut marked, false, None, "ce", None);
        assert_eq!(text, "你好ce世界");
        assert_eq!(marked, Some(6..8));
        assert_eq!(sel, 8..8);

        apply_replace_and_mark(&mut text, &mut sel, &mut rev, &mut marked, false, None, "ceshi", None);
        assert_eq!(text, "你好ceshi世界");
        assert_eq!(marked, Some(6..11));
        assert_eq!(sel, 11..11);

        let r = resolve_replacement_byte_range(&text, &sel, marked.as_ref(), None);
        text.replace_range(r.clone(), "测试");
        let caret = r.start + "测试".len();
        sel = caret..caret;
        marked = None;
        assert_eq!(text, "你好测试世界");
        assert_eq!(sel, 12..12);
        assert_eq!(marked, None);
    }

    #[test]
    fn partial_commit_plus_remaining_comp_keeps_mid_string_position() {
        let mut text = "ab".to_owned();
        let mut sel = 1..1;
        let mut rev = false;
        let mut marked = None;

        apply_replace_and_mark(&mut text, &mut sel, &mut rev, &mut marked, false, None, "nihao", None);
        let r = resolve_replacement_byte_range(&text, &sel, marked.as_ref(), None);
        text.replace_range(r.clone(), "你");
        let caret = r.start + "你".len();
        sel = caret..caret;
        marked = None;

        apply_replace_and_mark(&mut text, &mut sel, &mut rev, &mut marked, false, None, "hao", None);
        assert_eq!(text, "a你haob");
        assert_eq!(marked, Some(4..7));
        assert_eq!(sel, 7..7);

        let r2 = resolve_replacement_byte_range(&text, &sel, marked.as_ref(), None);
        text.replace_range(r2.clone(), "好");
        let caret2 = r2.start + "好".len();
        sel = caret2..caret2;
        marked = None;
        assert_eq!(text, "a你好b");
        assert_eq!(sel, 7..7);
        assert_eq!(marked, None);
    }

    #[test]
    fn cancel_composition_restores_initial_cursor_without_jumping_to_end() {
        let mut text = "前缀后缀".to_owned();
        let mut sel = 6..6;
        let mut rev = false;
        let mut marked = None;

        apply_replace_and_mark(&mut text, &mut sel, &mut rev, &mut marked, false, None, "pinyin", None);
        apply_replace_and_mark(&mut text, &mut sel, &mut rev, &mut marked, false, None, "", None);
        assert_eq!(text, "前缀后缀");
        assert_eq!(marked, None);
        assert_eq!(sel, 6..6);
    }

    #[test]
    fn cursor_move_clears_stale_marked_range_before_new_ime_composition() {
        let mut text = "hello world".to_owned();
        let mut sel = 11..11;
        let mut rev = false;
        let mut marked = Some(8..11);

        let (_, cleared) = apply_cursor_move(&text, &mut sel, &mut rev, &mut marked, 2, false);
        assert!(cleared);
        assert_eq!(marked, None);
        assert_eq!(sel, 2..2);

        apply_replace_and_mark(&mut text, &mut sel, &mut rev, &mut marked, false, None, "中", None);
        assert_eq!(text, "he中llo world");
        assert_eq!(marked, Some(2..5));
        assert_eq!(sel, 5..5);
    }
}
