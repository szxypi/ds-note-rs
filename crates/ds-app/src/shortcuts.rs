//! GPUI action definitions and global keyboard shortcut bindings.

use gpui::{App, Global, KeyBinding, actions};

actions!(
    ds_note,
    [
        /// Create a new note in the active notebook.
        NewNote,
        /// Force-save the active note immediately.
        SaveNote,
        /// Open or focus the in-note Find & Replace bar.
        FindInNote,
        /// Focus the global note/todo search bar.
        FocusGlobalSearch,
        /// Focus the editable note title field.
        FocusNoteTitle,
        /// Focus the note tag input field.
        FocusNoteTag,
        /// Soft-delete or permanently delete selected note(s) or task.
        DeleteSelection,
        /// Toggle native fullscreen window mode.
        ToggleFullscreen,
        /// Dismiss active modal/popover/find bar or exit fullscreen.
        DismissOrEscape,
        /// Trigger manual synchronization.
        TriggerSync,
        /// Toggle Bold formatting on active inline style or block.
        FormatBold,
        /// Toggle Italic formatting.
        FormatItalic,
        /// Toggle Underline formatting.
        FormatUnderline,
        /// Toggle Strikethrough formatting.
        FormatStrikethrough,
        /// Toggle Bullet List block.
        FormatBulletList,
        /// Toggle Ordered List block.
        FormatOrderedList,
        /// Toggle Interactive Checklist block.
        FormatChecklist,
        /// Toggle Code Block.
        FormatCodeBlock,
        /// Toggle Inline Code formatting.
        FormatInlineCode,
        /// Toggle Blockquote formatting.
        FormatBlockquote,
        /// Toggle Highlight formatting.
        FormatHighlight,
        /// Insert or edit Link.
        FormatLink,
        /// Insert Markdown/Rich Table.
        FormatTable,
        /// Convert active line/block to Paragraph.
        Heading0,
        /// Convert active line/block to Heading 1.
        Heading1,
        /// Convert active line/block to Heading 2.
        Heading2,
        /// Convert active line/block to Heading 3.
        Heading3,
        /// Insert Horizontal Rule.
        InsertHorizontalRule,
        /// Cycle through editor modes (Rich -> MD Edit -> MD Preview -> Split).
        CycleEditorMode,
        /// Undo last editor document revision.
        EditorUndo,
        /// Redo last undone editor revision.
        EditorRedo,
        /// Toggle To-Do center detail drawer.
        ToggleTodoDrawer,
        /// Open the Move/Copy to Notebook modal for the active or selected note(s).
        MoveNoteToNotebook,
        /// Open settings modal.
        OpenSettings,
        /// Quit application explicitly.
        QuitApplication,
    ]
);

struct KeyBindingsRegistered;
impl Global for KeyBindingsRegistered {}

const LOCAL_UNDO_SUPPRESS_CTX: &str =
    "(LocalUndoInput > TextInput) || LocalUndoInput || (TextInput && !EditorBody)";

/// Builds Note Station desktop keyboard shortcut bindings for the target OS (`cmd-*` on macOS, `ctrl-*` otherwise).
#[must_use]
pub fn key_bindings_for_os(is_macos: bool) -> Vec<KeyBinding> {
    if is_macos {
        return vec![
            KeyBinding::new("cmd-n", NewNote, None),
            KeyBinding::new("cmd-s", SaveNote, None),
            KeyBinding::new("cmd-enter", SaveNote, None),
            KeyBinding::new("cmd-f", FindInNote, None),
            KeyBinding::new("cmd-shift-f", FocusGlobalSearch, None),
            KeyBinding::new("f2", FocusNoteTitle, None),
            KeyBinding::new("f3", FocusNoteTag, None),
            KeyBinding::new("delete", DeleteSelection, Some("NoteList && !TextInput")),
            KeyBinding::new("backspace", DeleteSelection, Some("NoteList && !TextInput")),
            KeyBinding::new("cmd-backspace", DeleteSelection, Some("NoteList && !TextInput")),
            KeyBinding::new("delete", DeleteSelection, Some("TodoList && !TextInput")),
            KeyBinding::new("backspace", DeleteSelection, Some("TodoList && !TextInput")),
            KeyBinding::new("cmd-backspace", DeleteSelection, Some("TodoList && !TextInput")),
            KeyBinding::new("f11", ToggleFullscreen, None),
            KeyBinding::new("escape", DismissOrEscape, None),
            KeyBinding::new("f5", TriggerSync, None),
            KeyBinding::new("cmd-b", FormatBold, Some("EditorBody")),
            KeyBinding::new("cmd-i", FormatItalic, Some("EditorBody")),
            KeyBinding::new("cmd-u", FormatUnderline, Some("EditorBody")),
            KeyBinding::new("cmd-t", FormatStrikethrough, Some("EditorBody")),
            KeyBinding::new("cmd-shift-b", FormatBulletList, Some("EditorBody")),
            KeyBinding::new("cmd-shift-o", FormatOrderedList, Some("EditorBody")),
            KeyBinding::new("cmd-shift-c", FormatChecklist, Some("EditorBody")),
            KeyBinding::new("cmd-shift-k", FormatCodeBlock, Some("EditorBody")),
            KeyBinding::new("cmd-e", FormatInlineCode, Some("EditorBody")),
            KeyBinding::new("cmd-shift-q", FormatBlockquote, Some("EditorBody")),
            KeyBinding::new("cmd-shift-h", FormatHighlight, Some("EditorBody")),
            KeyBinding::new("cmd-k", FormatLink, Some("EditorBody")),
            KeyBinding::new("cmd-shift-t", FormatTable, Some("EditorBody")),
            KeyBinding::new("cmd-0", Heading0, Some("EditorBody")),
            KeyBinding::new("cmd-1", Heading1, Some("EditorBody")),
            KeyBinding::new("cmd-2", Heading2, Some("EditorBody")),
            KeyBinding::new("cmd-3", Heading3, Some("EditorBody")),
            KeyBinding::new("cmd-shift--", InsertHorizontalRule, Some("EditorBody")),
            KeyBinding::new("cmd-/", CycleEditorMode, None),
            KeyBinding::new("cmd-z", EditorUndo, None),
            KeyBinding::new("cmd-z", gpui::NoAction, Some(LOCAL_UNDO_SUPPRESS_CTX)),
            KeyBinding::new("cmd-shift-z", EditorRedo, None),
            KeyBinding::new("cmd-shift-z", gpui::NoAction, Some(LOCAL_UNDO_SUPPRESS_CTX)),
            KeyBinding::new("cmd-y", EditorRedo, None),
            KeyBinding::new("cmd-y", gpui::NoAction, Some(LOCAL_UNDO_SUPPRESS_CTX)),
            KeyBinding::new("cmd-shift-j", ToggleTodoDrawer, None),
            KeyBinding::new("cmd-shift-m", MoveNoteToNotebook, None),
            KeyBinding::new("cmd-,", OpenSettings, None),
            KeyBinding::new("cmd-q", QuitApplication, None),
        ];
    }

    vec![
        KeyBinding::new("ctrl-n", NewNote, None),
        KeyBinding::new("ctrl-s", SaveNote, None),
        KeyBinding::new("ctrl-enter", SaveNote, None),
        KeyBinding::new("ctrl-f", FindInNote, None),
        KeyBinding::new("ctrl-shift-f", FocusGlobalSearch, None),
        KeyBinding::new("f2", FocusNoteTitle, None),
        KeyBinding::new("f3", FocusNoteTag, None),
        KeyBinding::new("delete", DeleteSelection, Some("NoteList && !TextInput")),
        KeyBinding::new("delete", DeleteSelection, Some("TodoList && !TextInput")),
        KeyBinding::new("f11", ToggleFullscreen, None),
        KeyBinding::new("escape", DismissOrEscape, None),
        KeyBinding::new("f5", TriggerSync, None),
        KeyBinding::new("ctrl-b", FormatBold, Some("EditorBody")),
        KeyBinding::new("ctrl-i", FormatItalic, Some("EditorBody")),
        KeyBinding::new("ctrl-u", FormatUnderline, Some("EditorBody")),
        KeyBinding::new("ctrl-t", FormatStrikethrough, Some("EditorBody")),
        KeyBinding::new("ctrl-shift-b", FormatBulletList, Some("EditorBody")),
        KeyBinding::new("ctrl-shift-o", FormatOrderedList, Some("EditorBody")),
        KeyBinding::new("ctrl-shift-c", FormatChecklist, Some("EditorBody")),
        KeyBinding::new("ctrl-shift-k", FormatCodeBlock, Some("EditorBody")),
        KeyBinding::new("ctrl-e", FormatInlineCode, Some("EditorBody")),
        KeyBinding::new("ctrl-shift-q", FormatBlockquote, Some("EditorBody")),
        KeyBinding::new("ctrl-shift-h", FormatHighlight, Some("EditorBody")),
        KeyBinding::new("ctrl-k", FormatLink, Some("EditorBody")),
        KeyBinding::new("ctrl-shift-t", FormatTable, Some("EditorBody")),
        KeyBinding::new("ctrl-0", Heading0, Some("EditorBody")),
        KeyBinding::new("ctrl-1", Heading1, Some("EditorBody")),
        KeyBinding::new("ctrl-2", Heading2, Some("EditorBody")),
        KeyBinding::new("ctrl-3", Heading3, Some("EditorBody")),
        KeyBinding::new("ctrl-shift--", InsertHorizontalRule, Some("EditorBody")),
        KeyBinding::new("ctrl-/", CycleEditorMode, None),
        KeyBinding::new("ctrl-z", EditorUndo, None),
        KeyBinding::new("ctrl-z", gpui::NoAction, Some(LOCAL_UNDO_SUPPRESS_CTX)),
        KeyBinding::new("ctrl-y", EditorRedo, None),
        KeyBinding::new("ctrl-y", gpui::NoAction, Some(LOCAL_UNDO_SUPPRESS_CTX)),
        KeyBinding::new("ctrl-shift-z", EditorRedo, None),
        KeyBinding::new("ctrl-shift-z", gpui::NoAction, Some(LOCAL_UNDO_SUPPRESS_CTX)),
        KeyBinding::new("ctrl-shift-j", ToggleTodoDrawer, None),
        KeyBinding::new("ctrl-shift-m", MoveNoteToNotebook, None),
        KeyBinding::new("ctrl-,", OpenSettings, None),
        KeyBinding::new("ctrl-q", QuitApplication, None),
    ]
}

/// Builds the default Note Station desktop keyboard shortcut bindings.
#[must_use]
pub fn default_key_bindings() -> Vec<KeyBinding> {
    key_bindings_for_os(cfg!(target_os = "macos"))
}

/// Registers all Note Station desktop keyboard shortcuts once on `cx`.
pub fn register_key_bindings(cx: &mut App) {
    if cx.has_global::<KeyBindingsRegistered>() {
        return;
    }
    cx.set_global(KeyBindingsRegistered);
    cx.bind_keys(default_key_bindings());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_are_distinct_and_cloneable() {
        use gpui::Action;
        assert_ne!(NewNote.name(), SaveNote.name());
        assert_ne!(FindInNote.name(), FocusGlobalSearch.name());
        assert_ne!(FormatBold.name(), FormatCodeBlock.name());
        assert_ne!(MoveNoteToNotebook.name(), NewNote.name());
    }

    #[test]
    fn move_note_to_notebook_binding_resolves_ctrl_or_cmd_shift_m() {
        use gpui::Action;
        let km_win = gpui::Keymap::new(key_bindings_for_os(false));
        let ks_win = gpui::Keystroke::parse("ctrl-shift-m").expect("parse ctrl-shift-m");
        let (bindings, _) = km_win.bindings_for_input(&[ks_win], &[]);
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].action().name(), MoveNoteToNotebook.name());

        let km_mac = gpui::Keymap::new(key_bindings_for_os(true));
        let ks_mac = gpui::Keystroke::parse("cmd-shift-m").expect("parse cmd-shift-m");
        let (mac_bindings, _) = km_mac.bindings_for_input(&[ks_mac], &[]);
        assert_eq!(mac_bindings.len(), 1);
        assert_eq!(mac_bindings[0].action().name(), MoveNoteToNotebook.name());
    }

    #[test]
    fn delete_key_bindings_respect_note_and_todo_list_text_input_guards() {
        use gpui::Action;
        let km_win = gpui::Keymap::new(key_bindings_for_os(false));
        let del = gpui::Keystroke::parse("delete").expect("parse delete keystroke");

        for pane in ["TodoList", "NoteList"] {
            let input_ctx = [
                gpui::KeyContext::parse(pane).unwrap(),
                gpui::KeyContext::parse("TextInput").unwrap(),
            ];
            let (input_bindings, _) = km_win.bindings_for_input(std::slice::from_ref(&del), &input_ctx);
            assert!(
                input_bindings.is_empty(),
                "Delete inside {pane} > TextInput must not fire DeleteSelection, got: {input_bindings:?}"
            );

            let list_ctx = [gpui::KeyContext::parse(pane).unwrap()];
            let (list_bindings, _) = km_win.bindings_for_input(std::slice::from_ref(&del), &list_ctx);
            assert_eq!(list_bindings.len(), 1);
            assert_eq!(list_bindings[0].action().name(), DeleteSelection.name());
        }

        let km_mac = gpui::Keymap::new(key_bindings_for_os(true));
        for key in ["delete", "backspace", "cmd-backspace"] {
            let ks = gpui::Keystroke::parse(key).unwrap();
            for pane in ["NoteList", "TodoList"] {
                let list_ctx = [gpui::KeyContext::parse(pane).unwrap()];
                let (b, _) = km_mac.bindings_for_input(std::slice::from_ref(&ks), &list_ctx);
                assert_eq!(b.len(), 1, "{key} should fire DeleteSelection on macOS {pane}");
                assert_eq!(b[0].action().name(), DeleteSelection.name());

                let input_ctx = [
                    gpui::KeyContext::parse(pane).unwrap(),
                    gpui::KeyContext::parse("TextInput").unwrap(),
                ];
                let (bi, _) = km_mac.bindings_for_input(std::slice::from_ref(&ks), &input_ctx);
                assert!(
                    bi.is_empty(),
                    "{key} inside {pane} > TextInput must not fire DeleteSelection on macOS"
                );
            }
        }
    }

    #[test]
    fn undo_and_redo_bindings_resolve_across_windows_and_macos() {
        use gpui::Action;
        let editor_ctx = [gpui::KeyContext::parse("EditorBody").unwrap()];
        let editor_input_ctx = [
            gpui::KeyContext::parse("EditorBody").unwrap(),
            gpui::KeyContext::parse("TextInput").unwrap(),
        ];
        let tag_ctx = [
            gpui::KeyContext::parse("EditorBody").unwrap(),
            gpui::KeyContext::parse("LocalUndoInput").unwrap(),
            gpui::KeyContext::parse("TextInput").unwrap(),
        ];
        let standalone_input_ctx = [gpui::KeyContext::parse("TextInput").unwrap()];

        let km_win = gpui::Keymap::new(key_bindings_for_os(false));
        let ctrl_z = gpui::Keystroke::parse("ctrl-z").unwrap();
        let ctrl_y = gpui::Keystroke::parse("ctrl-y").unwrap();
        let ctrl_shift_z = gpui::Keystroke::parse("ctrl-shift-z").unwrap();

        for ctx in [&editor_ctx[..], &editor_input_ctx[..], &[]] {
            let (u, _) = km_win.bindings_for_input(std::slice::from_ref(&ctrl_z), ctx);
            assert_eq!(u.len(), 1);
            assert_eq!(u[0].action().name(), EditorUndo.name());

            for redo_ks in [&ctrl_y, &ctrl_shift_z] {
                let (r, _) = km_win.bindings_for_input(std::slice::from_ref(redo_ks), ctx);
                assert_eq!(r.len(), 1);
                assert_eq!(r[0].action().name(), EditorRedo.name());
            }
        }
        for blocked in [&tag_ctx[..], &standalone_input_ctx[..]] {
            assert!(km_win.bindings_for_input(std::slice::from_ref(&ctrl_z), blocked).0.is_empty());
            assert!(km_win.bindings_for_input(std::slice::from_ref(&ctrl_y), blocked).0.is_empty());
            assert!(km_win.bindings_for_input(std::slice::from_ref(&ctrl_shift_z), blocked).0.is_empty());
        }

        let km_mac = gpui::Keymap::new(key_bindings_for_os(true));
        let cmd_z = gpui::Keystroke::parse("cmd-z").unwrap();
        let cmd_y = gpui::Keystroke::parse("cmd-y").unwrap();
        let cmd_shift_z = gpui::Keystroke::parse("cmd-shift-z").unwrap();

        for ctx in [&editor_ctx[..], &editor_input_ctx[..], &[]] {
            let (u, _) = km_mac.bindings_for_input(std::slice::from_ref(&cmd_z), ctx);
            assert_eq!(u.len(), 1);
            assert_eq!(u[0].action().name(), EditorUndo.name());

            for redo_ks in [&cmd_shift_z, &cmd_y] {
                let (r, _) = km_mac.bindings_for_input(std::slice::from_ref(redo_ks), ctx);
                assert_eq!(r.len(), 1);
                assert_eq!(r[0].action().name(), EditorRedo.name());
            }
        }
        for blocked in [&tag_ctx[..], &standalone_input_ctx[..]] {
            assert!(km_mac.bindings_for_input(std::slice::from_ref(&cmd_z), blocked).0.is_empty());
            assert!(km_mac.bindings_for_input(std::slice::from_ref(&cmd_shift_z), blocked).0.is_empty());
            assert!(km_mac.bindings_for_input(std::slice::from_ref(&cmd_y), blocked).0.is_empty());
        }
    }
}
