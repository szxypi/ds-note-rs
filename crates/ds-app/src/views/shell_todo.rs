//! To-Do Center action handling for [`DsNoteShell`].

use crate::i18n_ui::UiLocaleExt;
use crate::rich_model::{BlockAlign, InlineRun, RichBlock};
use crate::state::{AppState, SidebarNav};
use crate::views::shell::DsNoteShell;
use crate::views::shell_files::parse_ymd_epoch;
use crate::views::todo_center::TodoAction;
use ds_types::id::ObjectId;
use ds_types::models::Todo;
use gpui::{Context, WeakEntity};
use std::collections::HashSet;
use std::time::Duration;

impl DsNoteShell {
    /// Updates a To-Do title in memory without blocking on SQLite; returns `true` when changed.
    pub(crate) fn update_todo_title_in_memory(&mut self, tid: &ObjectId, title: String) -> bool {
        update_todo_title_in_memory_state(&mut self.state, &mut self.pending_todo_ids, tid, title)
    }

    /// Updates a To-Do comment in memory without blocking on SQLite; returns `true` when changed.
    pub(crate) fn update_todo_comment_in_memory(
        &mut self,
        tid: &ObjectId,
        comment: String,
    ) -> bool {
        update_todo_comment_in_memory_state(
            &mut self.state,
            &mut self.pending_todo_ids,
            tid,
            comment,
        )
    }

    /// Debounces SQLite persistence (~300ms) for in-memory To-Do title/comment edits.
    pub(crate) fn schedule_todo_save_flush(&mut self, cx: &mut Context<Self>) {
        self.todo_save_debounce_task = Some(cx.spawn(async move |this: WeakEntity<Self>, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(300))
                .await;
            let _ = this.update(cx, |shell, cx| {
                if shell.is_todo_composing(cx) {
                    shell.schedule_todo_save_flush(cx);
                    return;
                }
                if shell.flush_pending_todo_saves() {
                    shell.schedule_auto_sync(cx);
                    cx.notify();
                }
            });
        }));
    }

    /// Persists all pending debounced To-Do edits to SQLite and refreshes `state.todos`.
    pub(crate) fn flush_pending_todo_saves(&mut self) -> bool {
        self.todo_save_debounce_task = None;
        flush_pending_todo_saves_in_state(&mut self.state, &mut self.pending_todo_ids)
    }

    pub(crate) fn handle_todo_action(&mut self, action: TodoAction, cx: &mut Context<Self>) {
        let should_sync = !matches!(
            action,
            TodoAction::SetViewMode(_)
                | TodoAction::SetCompletionFilter(_)
                | TodoAction::SetSort(_)
                | TodoAction::CycleQuickDue
                | TodoAction::ToggleDrawer
                | TodoAction::SelectTodo(_)
                | TodoAction::OpenLinkedNote(_)
        );
        if !matches!(
            action,
            TodoAction::SetViewMode(_)
                | TodoAction::SetCompletionFilter(_)
                | TodoAction::SetSort(_)
                | TodoAction::CycleQuickDue
                | TodoAction::ToggleDrawer
        ) && self.flush_pending_todo_saves()
        {
            self.schedule_auto_sync(cx);
        }
        match action {
            TodoAction::SetViewMode(mode) => self.state.todo_view_mode = mode,
            TodoAction::SetCompletionFilter(f) => self.state.todo_completion_filter = f,
            TodoAction::SetSort(s) => self.state.todo_sort = s,
            TodoAction::CycleQuickDue => {
                self.todo_ui.quick_due_days = match self.todo_ui.quick_due_days {
                    Some(0) => Some(1),
                    Some(1) => Some(7),
                    Some(7) => None,
                    _ => Some(0),
                };
            }
            TodoAction::AddQuickTodo => {
                let title = self.todo_ui.quick_input.read(cx).text.clone();
                let due = self
                    .todo_ui
                    .quick_due_days
                    .map(|d| chrono::Utc::now().timestamp() + d * 86_400);
                self.state.create_todo(&title, due, None);
                self.todo_ui.quick_input.update(cx, |inp, cx| inp.clear(cx));
                let sel = self
                    .state
                    .selected_todo_id
                    .as_ref()
                    .and_then(|id| self.state.todos.iter().find(|t| &t.object_id == id));
                self.todo_ui.sync_selected_todo(sel, cx);
            }
            TodoAction::SelectTodo(id) => {
                self.state.selected_todo_id = Some(id.clone());
                let sel = self.state.todos.iter().find(|t| t.object_id == id);
                self.todo_ui.sync_selected_todo(sel, cx);
            }
            TodoAction::ToggleDone(id) => {
                if let Some(mut t) = self.state.todos.iter().find(|t| t.object_id == id).cloned() {
                    t.done = !t.done;
                    self.state.update_todo(t);
                }
            }
            TodoAction::ToggleStar(id) => {
                if let Some(mut t) = self.state.todos.iter().find(|t| t.object_id == id).cloned() {
                    t.star = !t.star;
                    self.state.update_todo(t);
                }
            }
            TodoAction::ToggleDrawer => self.state.todo_drawer_open = !self.state.todo_drawer_open,
            TodoAction::SetPriority(id, prio) => {
                if let Some(mut t) = self.state.todos.iter().find(|t| t.object_id == id).cloned() {
                    t.priority = prio;
                    self.state.update_todo(t);
                }
            }
            TodoAction::SetDueDays(id, days) => {
                if let Some(mut t) = self.state.todos.iter().find(|t| t.object_id == id).cloned() {
                    t.due_date = days.map(|d| chrono::Utc::now().timestamp() + d * 86_400);
                    self.state.update_todo(t.clone());
                    self.todo_ui.sync_selected_todo(Some(&t), cx);
                }
            }
            TodoAction::ApplyCustomDue(id) => {
                let raw = self.todo_ui.due_date_input.read(cx).text.trim().to_owned();
                if let Some(ts) = parse_custom_due(&raw)
                    && let Some(mut t) = self.state.todos.iter().find(|t| t.object_id == id).cloned()
                {
                    t.due_date = Some(ts);
                    self.state.update_todo(t);
                    self.show_toast(
                        self.state.locale.pick("Due date updated", "已更新截止时间"),
                        false,
                        cx,
                    );
                }
            }
            TodoAction::SetReminder(id, offset) => {
                if let Some(mut t) = self.state.todos.iter().find(|t| t.object_id == id).cloned() {
                    t.reminder_offset = offset;
                    self.state.update_todo(t);
                }
            }
            TodoAction::ToggleSubtask(tid, sub_id) => {
                if let Some(mut t) = self.state.todos.iter().find(|t| t.object_id == tid).cloned() {
                    if let Some(sub) = t.subtasks.iter_mut().find(|s| s.id == sub_id) {
                        sub.done = !sub.done;
                    }
                    self.state.update_todo(t);
                }
            }
            TodoAction::AddSubtask(tid) => {
                let text = self.todo_ui.subtask_input.read(cx).text.clone();
                self.state.add_subtask(&tid, &text);
                self.todo_ui.subtask_input.update(cx, |inp, cx| inp.clear(cx));
            }
            TodoAction::DeleteTodo(tid) => self.state.delete_todo(&tid),
            TodoAction::OpenLinkedNote(nid) => {
                self.cancel_async_note_list_load();
                self.state.select_nav(SidebarNav::AllNotes);
                self.state.open_note(&nid);
                self.sync_editor_inputs_to_active_note(cx);
            }
            TodoAction::ConvertToNote(tid) => {
                if let Some(todo) = self.state.todos.iter().find(|t| t.object_id == tid).cloned() {
                    let nid = convert_todo_to_note_in_state(&mut self.state, &todo);
                    self.cancel_async_note_list_load();
                    self.state.select_nav(SidebarNav::AllNotes);
                    self.sync_editor_inputs_to_active_note(cx);
                    self.show_toast(format!("Created note {nid}"), false, cx);
                }
            }
            TodoAction::LinkTodoToNote(tid, note_id) => {
                if let Some(mut t) = self.state.todos.iter().find(|t| t.object_id == tid).cloned() {
                    t.note_id = note_id;
                    self.state.update_todo(t);
                }
            }
        }
        if should_sync {
            self.schedule_auto_sync(cx);
        }
        cx.notify();
    }
}

fn parse_custom_due(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M") {
        return Some(dt.and_utc().timestamp());
    }
    parse_ymd_epoch(trimmed, true)
}

/// Updates `tid`'s title in `state.todos` and records `tid` in `pending` without writing SQLite.
pub(crate) fn update_todo_title_in_memory_state(
    state: &mut AppState,
    pending: &mut HashSet<ObjectId>,
    tid: &ObjectId,
    title: String,
) -> bool {
    if title.trim().is_empty() {
        return false;
    }
    if let Some(todo) = state.todos.iter_mut().find(|t| &t.object_id == tid) {
        if todo.title == title {
            return false;
        }
        todo.title = title;
        pending.insert(tid.clone());
        state.mark_sidebar_data_dirty();
        return true;
    }
    false
}

/// Updates `tid`'s comment in `state.todos` and records `tid` in `pending` without writing SQLite.
pub(crate) fn update_todo_comment_in_memory_state(
    state: &mut AppState,
    pending: &mut HashSet<ObjectId>,
    tid: &ObjectId,
    comment: String,
) -> bool {
    if let Some(todo) = state.todos.iter_mut().find(|t| &t.object_id == tid) {
        if todo.comment == comment {
            return false;
        }
        todo.comment = comment;
        pending.insert(tid.clone());
        return true;
    }
    false
}

/// Flushes all `pending` To-Do IDs from `state.todos` to `state.note_store` and reloads `state.todos`.
pub(crate) fn flush_pending_todo_saves_in_state(
    state: &mut AppState,
    pending: &mut HashSet<ObjectId>,
) -> bool {
    if pending.is_empty() {
        return false;
    }
    let ids: Vec<ObjectId> = pending.drain().collect();
    let mut saved_any = false;
    for tid in ids {
        if let Some(todo) = state.todos.iter().find(|t| t.object_id == tid).cloned() {
            let _ = state.note_store.save_todo(&todo, true);
            saved_any = true;
        }
    }
    if saved_any {
        state.todos = state.note_store.list_todos().unwrap_or_default();
        state.mark_sidebar_data_dirty();
    }
    saved_any
}

/// Converts a `Todo` into a newly saved note in `state` (`SH-9`).
pub(crate) fn convert_todo_to_note_in_state(state: &mut AppState, todo: &Todo) -> ObjectId {
    let nid = state.create_new_note(false);
    state.editor_title = todo.title.clone();
    if !todo.comment.is_empty() {
        state.editor_doc.push_block(RichBlock::Paragraph {
            runs: vec![InlineRun::plain(todo.comment.clone())],
            align: BlockAlign::Left,
            indent: 0,
        });
    }
    state.editor_markdown = crate::rich_markdown::rich_doc_to_markdown(&state.editor_doc);
    let _ = state.save_active_note();
    nid
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sh9_convert_todo_to_note_syncs_editor_markdown_with_comment() {
        let mut s = AppState::with_demo_store();
        s.create_todo("Buy milk", None, None);
        let mut todo = s.todos.iter().find(|t| t.title == "Buy milk").unwrap().clone();
        todo.comment = "2% organic carton".to_owned();
        let _nid = convert_todo_to_note_in_state(&mut s, &todo);
        assert_eq!(s.editor_title, "Buy milk");
        assert!(s.editor_markdown.contains("2% organic carton"));
    }

    #[test]
    fn debounced_todo_edits_stay_in_memory_until_flush() {
        let mut s = AppState::with_demo_store();
        s.create_todo("Initial task", None, None);
        let tid = s.selected_todo_id.clone().unwrap();
        let mut pending = HashSet::new();

        assert!(!update_todo_title_in_memory_state(
            &mut s,
            &mut pending,
            &tid,
            "   ".to_owned()
        ));
        assert!(pending.is_empty());

        assert!(update_todo_title_in_memory_state(
            &mut s,
            &mut pending,
            &tid,
            "Renamed in memory".to_owned()
        ));
        assert!(update_todo_comment_in_memory_state(
            &mut s,
            &mut pending,
            &tid,
            "Draft remark".to_owned()
        ));
        assert_eq!(pending.len(), 1);
        assert_eq!(
            s.todos.iter().find(|t| t.object_id == tid).unwrap().title,
            "Renamed in memory"
        );
        let stored_before = s
            .note_store
            .list_todos()
            .unwrap()
            .into_iter()
            .find(|t| t.object_id == tid)
            .unwrap();
        assert_eq!(stored_before.title, "Initial task");
        assert_eq!(stored_before.comment, "");

        assert!(flush_pending_todo_saves_in_state(&mut s, &mut pending));
        assert!(pending.is_empty());
        assert!(!flush_pending_todo_saves_in_state(&mut s, &mut pending));
        let stored_after = s
            .note_store
            .list_todos()
            .unwrap()
            .into_iter()
            .find(|t| t.object_id == tid)
            .unwrap();
        assert_eq!(stored_after.title, "Renamed in memory");
        assert_eq!(stored_after.comment, "Draft remark");
    }
}
