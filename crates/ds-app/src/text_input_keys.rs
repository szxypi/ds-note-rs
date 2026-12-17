//! Keyboard event handling for [`TextInput`] (clipboard, Markdown smart keys, undo/redo, navigation).

use crate::markdown_edit::{
    indent_markdown_lines, smart_markdown_enter, smart_markdown_table_tab,
    try_markdown_pair_backspace,
};
use crate::text_input::{TextInput, TextInputEvent};
use crate::text_input_utf16::{
    next_char_boundary, next_word_boundary, prev_char_boundary, prev_word_boundary,
};
use gpui::{ClipboardEntry, ClipboardItem, Context, KeyDownEvent, Window};

/// Returns `true` for non-mutating navigation, selection, and copy shortcuts allowed in read-only inputs.
#[must_use]
pub(crate) fn is_readonly_allowed_key(key: &str, ctrl: bool, alt: bool, can_wrap: bool) -> bool {
    if alt {
        return false;
    }
    if ctrl {
        return matches!(key, "a" | "c" | "left" | "right");
    }
    matches!(key, "left" | "right" | "home" | "end")
        || (can_wrap && matches!(key, "up" | "down"))
}

impl TextInput {
    pub(crate) fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        let ctrl = mods.control || mods.platform;
        if key == "escape" && !mods.alt && !ctrl && self.clear_marked_range(cx) {
            window.notify_text_input_changed(&self.focus_handle);
            window.invalidate_character_coordinates();
            cx.stop_propagation();
            return;
        }
        if key == "escape" && self.delegate_editor_shortcuts && !mods.alt && !ctrl {
            let had_sel = !self.selected_range.is_empty();
            if had_sel {
                let cur = self.cursor_offset();
                self.selected_range = cur..cur;
                self.selection_reversed = false;
                window.notify_text_selection_changed(&self.focus_handle);
                window.invalidate_character_coordinates();
                cx.notify();
            }
            if had_sel || self.popup_active || self.multi_block_selection || self.table_cell_mode {
                cx.stop_propagation();
            }
            cx.emit(TextInputEvent::ClearSelection);
            return;
        }
        if self.read_only && !is_readonly_allowed_key(key, ctrl, mods.alt, self.should_wrap()) {
            return;
        }

        if ctrl && !mods.alt {
            self.handle_ctrl_key(key, mods.shift, mods.platform, window, cx);
            return;
        }
        if mods.alt && !ctrl && self.delegate_editor_shortcuts && !self.read_only {
            match key {
                "up" => {
                    cx.emit(TextInputEvent::MoveBlock(-1));
                    cx.stop_propagation();
                    return;
                }
                "down" => {
                    cx.emit(TextInputEvent::MoveBlock(1));
                    cx.stop_propagation();
                    return;
                }
                "left" if self.table_cell_mode => {
                    cx.emit(TextInputEvent::MoveColumn(-1));
                    cx.stop_propagation();
                    return;
                }
                "right" if self.table_cell_mode => {
                    cx.emit(TextInputEvent::MoveColumn(1));
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }
        if mods.alt {
            return;
        }
        if self.delegate_editor_shortcuts && self.popup_active {
            match key {
                "up" => {
                    cx.emit(TextInputEvent::PopupNavigate(-1));
                    cx.stop_propagation();
                    return;
                }
                "down" => {
                    cx.emit(TextInputEvent::PopupNavigate(1));
                    cx.stop_propagation();
                    return;
                }
                "enter" | "tab" => {
                    cx.emit(TextInputEvent::PopupConfirm);
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }

        match key {
            "tab" if self.markdown_mode => {
                let sel = self.clamped_selected_range();
                let (next, next_sel) = smart_markdown_table_tab(&self.text, sel.clone(), mods.shift)
                    .unwrap_or_else(|| indent_markdown_lines(&self.text, sel, mods.shift));
                self.set_text_and_selection(next, next_sel, true, cx);
                window.notify_text_input_changed(&self.focus_handle);
                window.invalidate_character_coordinates();
                cx.stop_propagation();
            }
            "tab"
                if self.delegate_editor_shortcuts
                    && !self.read_only
                    && (!self.multiline || self.table_cell_mode) =>
            {
                cx.emit(TextInputEvent::IndentBlock(if mods.shift { -1 } else { 1 }));
                cx.stop_propagation();
            }
            "backspace" => {
                if self.delegate_editor_shortcuts && self.multi_block_selection {
                    cx.emit(TextInputEvent::DeleteMultiBlockSelection);
                    cx.stop_propagation();
                    return;
                }
                let sel = self.clamped_selected_range();
                if !sel.is_empty() {
                    self.splice_range(sel, "", cx);
                } else if self.markdown_mode
                    && self.auto_pair
                    && let Some((next, cursor)) =
                        try_markdown_pair_backspace(&self.text, self.cursor_offset())
                {
                    self.set_text_and_selection(next, cursor..cursor, true, cx);
                } else if self.cursor_offset() > 0 {
                    let cur = self.cursor_offset();
                    let prev = prev_char_boundary(&self.text, cur);
                    self.splice_range(prev..cur, "", cx);
                } else {
                    self.clear_marked_range(cx);
                    cx.emit(TextInputEvent::BackspaceAtStart);
                }
                window.notify_text_input_changed(&self.focus_handle);
                window.invalidate_character_coordinates();
                cx.stop_propagation();
            }
            "delete" => {
                if self.delegate_editor_shortcuts && self.multi_block_selection {
                    cx.emit(TextInputEvent::DeleteMultiBlockSelection);
                    cx.stop_propagation();
                    return;
                }
                let sel = self.clamped_selected_range();
                if !sel.is_empty() {
                    self.splice_range(sel, "", cx);
                } else if self.cursor_offset() < self.text.len() {
                    let cur = self.cursor_offset();
                    let next = next_char_boundary(&self.text, cur);
                    self.splice_range(cur..next, "", cx);
                } else {
                    self.clear_marked_range(cx);
                    cx.emit(TextInputEvent::DeleteAtEnd);
                }
                window.notify_text_input_changed(&self.focus_handle);
                window.invalidate_character_coordinates();
                cx.stop_propagation();
            }
            "left" => {
                let sel = self.clamped_selected_range();
                let next = if !mods.shift && !sel.is_empty() {
                    sel.start
                } else {
                    prev_char_boundary(&self.text, self.cursor_offset())
                };
                self.move_to(next, mods.shift, cx);
                window.notify_text_selection_changed(&self.focus_handle);
                window.invalidate_character_coordinates();
                cx.stop_propagation();
            }
            "right" => {
                let sel = self.clamped_selected_range();
                let next = if !mods.shift && !sel.is_empty() {
                    sel.end
                } else {
                    next_char_boundary(&self.text, self.cursor_offset())
                };
                self.move_to(next, mods.shift, cx);
                window.notify_text_selection_changed(&self.focus_handle);
                window.invalidate_character_coordinates();
                cx.stop_propagation();
            }
            "home" => {
                let cur = self.cursor_offset();
                let line_start = self.text[..cur].rfind('\n').map_or(0, |i| i + 1);
                self.move_to(line_start, mods.shift, cx);
                window.notify_text_selection_changed(&self.focus_handle);
                window.invalidate_character_coordinates();
                cx.stop_propagation();
            }
            "end" => {
                let cur = self.cursor_offset();
                let line_end = self.text[cur..]
                    .find('\n')
                    .map_or(self.text.len(), |i| cur + i);
                self.move_to(line_end, mods.shift, cx);
                window.notify_text_selection_changed(&self.focus_handle);
                window.invalidate_character_coordinates();
                cx.stop_propagation();
            }
            "up" if self.should_wrap() => {
                self.move_vertical(-1, mods.shift, cx);
                window.notify_text_selection_changed(&self.focus_handle);
                window.invalidate_character_coordinates();
                cx.stop_propagation();
            }
            "down" if self.should_wrap() => {
                self.move_vertical(1, mods.shift, cx);
                window.notify_text_selection_changed(&self.focus_handle);
                window.invalidate_character_coordinates();
                cx.stop_propagation();
            }
            "enter" => {
                let had_marked = self.clear_marked_range(cx);
                let sel = self.clamped_selected_range();
                if self.markdown_mode {
                    let (next, cursor) = smart_markdown_enter(&self.text, sel);
                    self.set_text_and_selection(next, cursor..cursor, true, cx);
                    window.notify_text_input_changed(&self.focus_handle);
                    window.invalidate_character_coordinates();
                    cx.stop_propagation();
                } else if self.table_cell_mode {
                    if mods.shift {
                        self.splice_range(sel, "\n", cx);
                        window.notify_text_input_changed(&self.focus_handle);
                        window.invalidate_character_coordinates();
                    } else {
                        if had_marked {
                            window.notify_text_input_changed(&self.focus_handle);
                            window.invalidate_character_coordinates();
                        }
                        cx.emit(TextInputEvent::Submit(self.text.clone()));
                    }
                    cx.stop_propagation();
                } else if self.multiline {
                    self.splice_range(sel, "\n", cx);
                    window.notify_text_input_changed(&self.focus_handle);
                    window.invalidate_character_coordinates();
                    cx.stop_propagation();
                } else {
                    if had_marked {
                        window.notify_text_input_changed(&self.focus_handle);
                        window.invalidate_character_coordinates();
                    }
                    cx.emit(TextInputEvent::Submit(self.text.clone()));
                    cx.stop_propagation();
                }
            }
            _ => {}
        }
    }

    fn handle_ctrl_key(
        &mut self,
        key: &str,
        shift: bool,
        platform: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match key {
            "a" => {
                let had_marked = self.clear_marked_range(cx);
                if self.delegate_editor_shortcuts
                    && (self.text.is_empty() || self.selected_range == (0..self.text.len()))
                {
                    if had_marked {
                        window.notify_text_input_changed(&self.focus_handle);
                        window.invalidate_character_coordinates();
                    }
                    cx.emit(TextInputEvent::SelectAllBlocks);
                    cx.stop_propagation();
                    return;
                }
                let next = 0..self.text.len();
                let sel_changed = self.selected_range != next || self.selection_reversed;
                if sel_changed {
                    self.selected_range = next;
                    self.selection_reversed = false;
                    cx.notify();
                }
                if had_marked {
                    window.notify_text_input_changed(&self.focus_handle);
                    window.invalidate_character_coordinates();
                } else if sel_changed {
                    window.notify_text_selection_changed(&self.focus_handle);
                    window.invalidate_character_coordinates();
                }
                cx.stop_propagation();
            }
            "c" => {
                if self.delegate_editor_shortcuts {
                    cx.emit(TextInputEvent::CopyRequested { plain: shift });
                    cx.stop_propagation();
                    return;
                }
                let sel = self.clamped_selected_range();
                let slice = if sel.is_empty() { &self.text } else { &self.text[sel] };
                if !self.masked && !slice.is_empty() {
                    let out = if shift {
                        crate::plain_text::strip_formatting_to_plain_text(slice)
                    } else {
                        slice.to_owned()
                    };
                    if !out.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(out));
                    }
                }
                cx.stop_propagation();
            }
            "x" if !self.read_only => {
                if self.delegate_editor_shortcuts && self.multi_block_selection {
                    cx.emit(TextInputEvent::CutRequested);
                    cx.stop_propagation();
                    return;
                }
                let sel = self.clamped_selected_range();
                if !self.masked && !sel.is_empty() {
                    let cut = self.text[sel.clone()].to_owned();
                    cx.write_to_clipboard(ClipboardItem::new_string(cut));
                    self.splice_range(sel, "", cx);
                    window.notify_text_input_changed(&self.focus_handle);
                }
                cx.stop_propagation();
            }
            "v" if !self.read_only => {
                if let Some(item) = cx.read_from_clipboard() {
                    if let Some(pasted) = item.text().filter(|t| !t.is_empty()) {
                        let sel = self.clamped_selected_range();
                        if self.marked_range.is_none()
                            && !sel.is_empty()
                            && crate::rich_input_rules::is_http_url(&pasted)
                        {
                            let clean_url = pasted.trim().to_owned();
                            if self.delegate_editor_shortcuts {
                                cx.emit(TextInputEvent::PasteUrlOnSelection {
                                    range: sel,
                                    url: clean_url,
                                });
                                cx.stop_propagation();
                                return;
                            } else if self.markdown_mode {
                                let md = format!("[{}]({})", &self.text[sel.clone()], clean_url);
                                self.splice_range(sel, &md, cx);
                                window.notify_text_input_changed(&self.focus_handle);
                                cx.stop_propagation();
                                return;
                            }
                        }
                        if self.delegate_editor_shortcuts
                            && self.table_cell_mode
                            && self.marked_range.is_none()
                            && crate::rich_table::is_tabular_paste(&pasted)
                        {
                            cx.emit(TextInputEvent::PasteTableText(pasted));
                            cx.stop_propagation();
                            return;
                        }
                        let range = self
                            .marked_range
                            .clone()
                            .unwrap_or_else(|| self.selected_range.clone());
                        self.splice_range(range, &pasted, cx);
                        window.notify_text_input_changed(&self.focus_handle);
                    } else if !self.masked
                        && let Some(img) = item.entries.iter().find_map(|e| match e {
                            ClipboardEntry::Image(img) => Some(img),
                            _ => None,
                        })
                    {
                        cx.emit(TextInputEvent::PasteImage {
                            bytes: img.bytes.clone(),
                            ext: img.format.extension().to_owned(),
                        });
                    }
                }
                cx.stop_propagation();
            }
            "d" if self.delegate_editor_shortcuts && !self.read_only => {
                cx.emit(TextInputEvent::DuplicateBlock);
                cx.stop_propagation();
            }
            "z" if !self.read_only && (self.markdown_mode || self.local_undo) => {
                let changed = if shift { self.md_redo(cx) } else { self.md_undo(cx) };
                if changed {
                    window.notify_text_input_changed(&self.focus_handle);
                }
                cx.stop_propagation();
            }
            "y" if !self.read_only && (self.markdown_mode || self.local_undo) => {
                if self.md_redo(cx) {
                    window.notify_text_input_changed(&self.focus_handle);
                }
                cx.stop_propagation();
            }
            "u" if !self.read_only && !self.markdown_mode && !self.delegate_editor_shortcuts && !platform => {
                self.splice_range(0..self.text.len(), "", cx);
                window.notify_text_input_changed(&self.focus_handle);
                cx.stop_propagation();
            }
            "backspace" if !self.read_only => {
                if self.delegate_editor_shortcuts && self.multi_block_selection {
                    cx.emit(TextInputEvent::DeleteMultiBlockSelection);
                    cx.stop_propagation();
                    return;
                }
                let sel = self.clamped_selected_range();
                if !sel.is_empty() {
                    self.splice_range(sel, "", cx);
                } else if self.cursor_offset() > 0 {
                    let cur = self.cursor_offset();
                    let prev = prev_word_boundary(&self.text, cur);
                    self.splice_range(prev..cur, "", cx);
                } else {
                    self.marked_range = None;
                    cx.emit(TextInputEvent::BackspaceAtStart);
                }
                window.notify_text_input_changed(&self.focus_handle);
                cx.stop_propagation();
            }
            "delete" if !self.read_only => {
                if self.delegate_editor_shortcuts && self.multi_block_selection {
                    cx.emit(TextInputEvent::DeleteMultiBlockSelection);
                    cx.stop_propagation();
                    return;
                }
                let sel = self.clamped_selected_range();
                if !sel.is_empty() {
                    self.splice_range(sel, "", cx);
                } else if self.cursor_offset() < self.text.len() {
                    let cur = self.cursor_offset();
                    let next = next_word_boundary(&self.text, cur);
                    self.splice_range(cur..next, "", cx);
                } else {
                    self.marked_range = None;
                    cx.emit(TextInputEvent::DeleteAtEnd);
                }
                window.notify_text_input_changed(&self.focus_handle);
                cx.stop_propagation();
            }
            "left" => {
                let next = prev_word_boundary(&self.text, self.cursor_offset());
                self.move_to(next, shift, cx);
                window.notify_text_selection_changed(&self.focus_handle);
                window.invalidate_character_coordinates();
                cx.stop_propagation();
            }
            "right" => {
                let next = next_word_boundary(&self.text, self.cursor_offset());
                self.move_to(next, shift, cx);
                window.notify_text_selection_changed(&self.focus_handle);
                window.invalidate_character_coordinates();
                cx.stop_propagation();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_readonly_allowed_key;

    #[test]
    fn readonly_allows_copy_select_and_navigation_only() {
        assert!(is_readonly_allowed_key("c", true, false, false));
        assert!(is_readonly_allowed_key("a", true, false, false));
        assert!(is_readonly_allowed_key("left", true, false, false));
        assert!(is_readonly_allowed_key("right", true, false, false));
        assert!(is_readonly_allowed_key("left", false, false, false));
        assert!(is_readonly_allowed_key("right", false, false, false));
        assert!(is_readonly_allowed_key("home", false, false, false));
        assert!(is_readonly_allowed_key("end", false, false, false));
        assert!(!is_readonly_allowed_key("up", false, false, false));
        assert!(is_readonly_allowed_key("up", false, false, true));
        assert!(is_readonly_allowed_key("down", false, false, true));

        assert!(!is_readonly_allowed_key("v", true, false, true));
        assert!(!is_readonly_allowed_key("x", true, false, true));
        assert!(!is_readonly_allowed_key("z", true, false, true));
        assert!(!is_readonly_allowed_key("y", true, false, true));
        assert!(!is_readonly_allowed_key("backspace", false, false, true));
        assert!(!is_readonly_allowed_key("delete", false, false, true));
        assert!(!is_readonly_allowed_key("enter", false, false, true));
        assert!(!is_readonly_allowed_key("tab", false, false, true));
        assert!(!is_readonly_allowed_key("c", true, true, true));
    }
}
