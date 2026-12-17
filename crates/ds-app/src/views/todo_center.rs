//! To-Do / Task Center main view (Day, List, Note-grouped views + Quick Add + Drag-to-Note).

use crate::i18n_ui::UiLocaleExt;
use crate::state::{AppState, TodoCompletionFilter, TodoSort, TodoViewMode};
use crate::text_input::TextInput;
use crate::theme::DsTheme;
use crate::views::todo_drawer::{DraggedTodoId, render_todo_drawer, render_todo_row};
use crate::views::widgets::{pill_badge, svg_icon, ui_button};
use ds_types::id::ObjectId;
use ds_types::models::{Todo, TodoPriority};
use gpui::{
    AnyElement, App, AppContext, ClickEvent, Context, Entity, FocusHandle, FontWeight,
    InteractiveElement, IntoElement, MouseButton, ParentElement, StatefulInteractiveElement,
    Styled, Window, div, px,
};
use std::collections::BTreeMap;

/// Interactive entity-backed inputs for [`render_todo_center`].
pub struct TodoUiState {
    pub focus_handle: FocusHandle,
    pub quick_due_days: Option<i64>,
    pub quick_input: Entity<TextInput>,
    pub title_edit_input: Entity<TextInput>,
    pub due_date_input: Entity<TextInput>,
    pub subtask_input: Entity<TextInput>,
    pub comment_input: Entity<TextInput>,
}

impl TodoUiState {
    /// Allocates IME-enabled [`TextInput`] entities for To-Do inputs.
    pub fn new(cx: &mut App) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            quick_due_days: Some(0),
            quick_input: cx.new(|cx| TextInput::new(cx).with_placeholder("Add a new task and press Enter...")),
            title_edit_input: cx.new(|cx| TextInput::new(cx).with_placeholder("Task title...").with_font_weight(FontWeight::BOLD)),
            due_date_input: cx.new(|cx| TextInput::new(cx).with_placeholder("YYYY-MM-DD HH:MM").with_min_height(30.0)),
            subtask_input: cx.new(|cx| TextInput::new(cx).with_placeholder("Add subtask...").with_min_height(30.0)),
            comment_input: cx.new(|cx| TextInput::new(cx).with_placeholder("Add remarks...").with_multiline(true).with_min_height(54.0)),
        }
    }

    pub fn sync_selected_todo(&self, todo: Option<&Todo>, cx: &mut App) {
        if let Some(t) = todo {
            let title = t.title.clone();
            let comment = t.comment.clone();
            let due_str = t
                .due_date
                .and_then(|ts| chrono::DateTime::from_timestamp(ts, 0))
                .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
                .unwrap_or_default();
            self.title_edit_input.update(cx, |inp, cx| inp.set_text(title, cx));
            self.comment_input.update(cx, |inp, cx| inp.set_text(comment, cx));
            self.due_date_input.update(cx, |inp, cx| inp.set_text(due_str, cx));
        }
    }
}

/// Actions dispatched from the To-Do center into the root shell.
#[derive(Debug, Clone)]
pub enum TodoAction {
    SetViewMode(TodoViewMode),
    SetCompletionFilter(TodoCompletionFilter),
    SetSort(TodoSort),
    CycleQuickDue,
    AddQuickTodo,
    SelectTodo(ObjectId),
    ToggleDone(ObjectId),
    ToggleStar(ObjectId),
    ToggleDrawer,
    SetPriority(ObjectId, TodoPriority),
    SetDueDays(ObjectId, Option<i64>),
    ApplyCustomDue(ObjectId),
    SetReminder(ObjectId, Option<i64>),
    ToggleSubtask(ObjectId, String),
    AddSubtask(ObjectId),
    DeleteTodo(ObjectId),
    OpenLinkedNote(ObjectId),
    ConvertToNote(ObjectId),
    LinkTodoToNote(ObjectId, Option<ObjectId>),
}

/// Renders the To-Do center view (toolbar, task list/buckets, and optional 346px detail drawer).
pub fn render_todo_center<T: 'static>(
    state: &AppState,
    ui: &TodoUiState,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, TodoAction, &mut Context<T>) + Clone + 'static,
) -> AnyElement {
    let locale = state.locale;
    let todos = state.filtered_sorted_todos();

    let header = div()
        .w_full()
        .min_w_0()
        .min_h(px(44.0))
        .px_4()
        .py_1()
        .border_b_1()
        .border_color(theme.divider)
        .bg(theme.topbar_bg)
        .flex()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap_2()
        .flex_none()
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(svg_icon("icons/todo.svg", 16.0, theme.primary))
                .child(div().text_size(px(16.0)).font_weight(FontWeight::BOLD).text_color(theme.text).child(locale.pick("To-Do Center", "待办任务中心")))
                .child(pill_badge(format!("{}", todos.len()), theme.primary, theme.primary_soft)),
        )
        .child(
            div()
                .min_w_0()
                .flex()
                .items_center()
                .flex_wrap()
                .gap_1p5()
                .child(view_mode_btn("todo-mode-day", locale.pick("Day", "按日期"), state.todo_view_mode == TodoViewMode::Day, theme, cx.listener({
                    let cb = on_action.clone();
                    move |this, _, _, cx| cb(this, TodoAction::SetViewMode(TodoViewMode::Day), cx)
                })))
                .child(view_mode_btn("todo-mode-list", locale.pick("List", "列表"), state.todo_view_mode == TodoViewMode::List, theme, cx.listener({
                    let cb = on_action.clone();
                    move |this, _, _, cx| cb(this, TodoAction::SetViewMode(TodoViewMode::List), cx)
                })))
                .child(view_mode_btn("todo-mode-note", locale.pick("Note", "按笔记"), state.todo_view_mode == TodoViewMode::Note, theme, cx.listener({
                    let cb = on_action.clone();
                    move |this, _, _, cx| cb(this, TodoAction::SetViewMode(TodoViewMode::Note), cx)
                })))
                .child(
                    div()
                        .id("todo-filter-cycle")
                        .flex_none()
                        .px_2p5()
                        .py_1()
                        .rounded(px(6.0))
                        .bg(theme.control_bg)
                        .cursor_pointer()
                        .text_size(px(13.0))
                        .text_color(theme.text_secondary)
                        .on_click(cx.listener({
                            let cb = on_action.clone();
                            let next = match state.todo_completion_filter {
                                TodoCompletionFilter::All => TodoCompletionFilter::Active,
                                TodoCompletionFilter::Active => TodoCompletionFilter::Completed,
                                TodoCompletionFilter::Completed => TodoCompletionFilter::All,
                            };
                            move |this, _, _, cx| cb(this, TodoAction::SetCompletionFilter(next), cx)
                        }))
                        .child(match state.todo_completion_filter {
                            TodoCompletionFilter::All => locale.pick("Filter: All", "筛选: 全部"),
                            TodoCompletionFilter::Active => locale.pick("Filter: Active", "筛选: 未完成"),
                            TodoCompletionFilter::Completed => locale.pick("Filter: Done", "筛选: 已完成"),
                        }),
                )
                .child(
                    div()
                        .id("todo-sort-cycle")
                        .flex_none()
                        .px_2p5()
                        .py_1()
                        .rounded(px(6.0))
                        .bg(theme.control_bg)
                        .cursor_pointer()
                        .text_size(px(13.0))
                        .text_color(theme.text_secondary)
                        .on_click(cx.listener({
                            let cb = on_action.clone();
                            let next = match state.todo_sort {
                                TodoSort::DueDate => TodoSort::Priority,
                                TodoSort::Priority => TodoSort::Star,
                                TodoSort::Star => TodoSort::Title,
                                TodoSort::Title => TodoSort::DueDate,
                            };
                            move |this, _, _, cx| cb(this, TodoAction::SetSort(next), cx)
                        }))
                        .child(match state.todo_sort {
                            TodoSort::DueDate => locale.pick("Sort: Due", "排序: 截止时间"),
                            TodoSort::Priority => locale.pick("Sort: Priority", "排序: 优先级"),
                            TodoSort::Star => locale.pick("Sort: Star", "排序: 星标"),
                            TodoSort::Title => locale.pick("Sort: Title", "排序: 标题"),
                        }),
                )
                .child(
                    div()
                        .id("todo-drawer-toggle")
                        .flex_none()
                        .px_2p5()
                        .py_1()
                        .rounded(px(6.0))
                        .bg(if state.todo_drawer_open { theme.primary_soft } else { theme.control_bg })
                        .cursor_pointer()
                        .text_size(px(13.0))
                        .text_color(if state.todo_drawer_open { theme.primary } else { theme.text_secondary })
                        .on_click(cx.listener({
                            let cb = on_action.clone();
                            move |this, _, _, cx| cb(this, TodoAction::ToggleDrawer, cx)
                        }))
                        .child(locale.pick("Inspector", "详情面板")),
                ),
        );

    let quick_due_label = match ui.quick_due_days {
        Some(0) => locale.pick("Today", "今天"),
        Some(1) => locale.pick("Tomorrow", "明天"),
        Some(7) => locale.pick("+7 Days", "7 天内"),
        _ => locale.pick("No Due", "无截止"),
    };

    let quick_bar = div()
        .w_full()
        .min_w_0()
        .px_4()
        .py_2p5()
        .border_b_1()
        .border_color(theme.divider)
        .flex()
        .items_center()
        .gap_2()
        .flex_none()
        .child(div().flex_1().min_w_0().child(ui.quick_input.clone()))
        .child(ui_button("todo-quick-due-btn", quick_due_label, false, theme).on_click(cx.listener({
            let cb = on_action.clone();
            move |this, _, _, cx| cb(this, TodoAction::CycleQuickDue, cx)
        })))
        .child(ui_button("todo-quick-add-btn", locale.pick("Add Task", "添加任务"), true, theme).on_click(cx.listener({
            let cb = on_action.clone();
            move |this, _, _, cx| cb(this, TodoAction::AddQuickTodo, cx)
        })));

    let mut list_scroll = div()
        .id("todo-main-scroll")
        .w_full()
        .min_w_0()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .p_4()
        .flex()
        .flex_col()
        .gap_2p5();

    match state.todo_view_mode {
        TodoViewMode::List => {
            for (idx, todo) in todos.iter().enumerate() {
                list_scroll = list_scroll.child(render_todo_row(
                    idx,
                    todo,
                    state.selected_todo_id.as_ref() == Some(&todo.object_id),
                    locale,
                    theme,
                    cx,
                    on_action.clone(),
                ));
            }
        }
        TodoViewMode::Day => {
            let now = chrono::Utc::now().timestamp();
            let mut buckets: BTreeMap<(u8, &str), Vec<&Todo>> = BTreeMap::new();
            for todo in &todos {
                let key = match todo.due_date.filter(|&d| d > 0) {
                    Some(d) if d < now => (0, locale.pick("Overdue", "已逾期")),
                    Some(d) if d <= now + 86_400 => (1, locale.pick("Today", "今天")),
                    Some(d) if d <= now + 86_400 * 7 => (2, locale.pick("Next 7 Days", "未来 7 天")),
                    Some(_) => (3, locale.pick("Later", "以后")),
                    None => (4, locale.pick("No Due Date", "无截止日期")),
                };
                buckets.entry(key).or_default().push(todo);
            }
            let mut idx = 0usize;
            for ((_, label), group) in buckets {
                list_scroll = list_scroll.child(div().w_full().min_w_0().truncate().text_size(px(13.0)).font_weight(FontWeight::BOLD).text_color(theme.muted).child(format!("{label} ({})", group.len())));
                for todo in group {
                    list_scroll = list_scroll.child(render_todo_row(idx, todo, state.selected_todo_id.as_ref() == Some(&todo.object_id), locale, theme, cx, on_action.clone()));
                    idx += 1;
                }
            }
        }
        TodoViewMode::Note => {
            let summary_titles: std::collections::HashMap<&ObjectId, &str> = state
                .note_summaries
                .iter()
                .map(|s| (&s.object_id, s.title.as_str()))
                .collect();
            let mut missing_titles: std::collections::HashMap<&ObjectId, Option<String>> =
                std::collections::HashMap::new();
            let mut by_note: BTreeMap<(Option<String>, String), Vec<&Todo>> = BTreeMap::new();
            for todo in &todos {
                let title = todo
                    .note_id
                    .as_ref()
                    .and_then(|nid| {
                        if let Some(t) = summary_titles.get(nid) {
                            Some((*t).to_owned())
                        } else {
                            missing_titles
                                .entry(nid)
                                .or_insert_with(|| {
                                    state.note_store.get_note(nid).ok().map(|n| n.title)
                                })
                                .clone()
                        }
                    })
                    .unwrap_or_else(|| locale.pick("Independent Tasks", "独立任务").to_owned());
                by_note
                    .entry((todo.note_id.as_ref().map(|i| i.as_str().to_owned()), title))
                    .or_default()
                    .push(todo);
            }
            let mut idx = 0usize;
            for (g_idx, ((nid_opt, group_title), group)) in by_note.into_iter().enumerate() {
                let drop_target = nid_opt.map(ObjectId::from);
                list_scroll = list_scroll.child(
                    div()
                        .id(("todo-note-group", g_idx))
                        .w_full()
                        .min_w_0()
                        .truncate()
                        .px_2()
                        .py_1()
                        .rounded(px(6.0))
                        .text_size(px(13.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.primary)
                        .on_drop(cx.listener({
                            let cb = on_action.clone();
                            move |this, payload: &DraggedTodoId, _, cx| {
                                cb(this, TodoAction::LinkTodoToNote(payload.0.clone(), drop_target.clone()), cx);
                            }
                        }))
                        .child(format!("{group_title} ({})", group.len())),
                );
                for todo in group {
                    list_scroll = list_scroll.child(render_todo_row(idx, todo, state.selected_todo_id.as_ref() == Some(&todo.object_id), locale, theme, cx, on_action.clone()));
                    idx += 1;
                }
            }
        }
    }

    let main_col = div()
        .flex_1()
        .min_w_0()
        .h_full()
        .overflow_hidden()
        .bg(theme.editor_bg)
        .flex()
        .flex_col()
        .child(header)
        .child(quick_bar)
        .child(list_scroll);
    let fh = ui.focus_handle.clone();
    let mut shell = div()
        .key_context("TodoList")
        .track_focus(&ui.focus_handle)
        .on_mouse_down(MouseButton::Left, move |_, w, cx| {
            fh.focus(w, cx);
        })
        .flex_1()
        .min_w_0()
        .h_full()
        .overflow_hidden()
        .flex()
        .child(main_col);

    if state.todo_drawer_open
        && let Some(selected_id) = &state.selected_todo_id
        && let Some(selected) = state.todos.iter().find(|t| &t.object_id == selected_id)
    {
        shell = shell.child(render_todo_drawer(selected, ui, locale, theme, cx, on_action));
    }

    shell.into_any_element()
}

fn view_mode_btn(
    id: &'static str,
    label: &str,
    active: bool,
    theme: &DsTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .px_2p5()
        .py_1()
        .rounded(px(6.0))
        .bg(if active { theme.primary } else { theme.control_bg })
        .text_size(px(13.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if active { theme.primary_fg } else { theme.text_secondary })
        .cursor_pointer()
        .on_click(on_click)
        .child(label.to_owned())
}
