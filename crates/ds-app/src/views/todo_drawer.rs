//! To-Do row renderer (with drag-to-note) and 346px detail inspector drawer
//! with inline title editing, reminder selector, custom due date, and note conversion.

use crate::i18n_ui::{UiLocale, UiLocaleExt, tr};
use crate::theme::DsTheme;
use crate::views::todo_center::{TodoAction, TodoUiState};
use crate::views::widgets::{format_short_date, pill_badge, svg_icon, ui_button};
use ds_types::id::ObjectId;
use ds_types::models::{Todo, TodoPriority};
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};

/// Drag payload for dragging a task onto a note group in `TodoViewMode::Note`.
#[derive(Clone, Debug)]
pub struct DraggedTodoId(pub ObjectId);

struct EmptyTodoDrag;
impl gpui::Render for EmptyTodoDrag {
    fn render(&mut self, _window: &mut gpui::Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

pub fn render_todo_row<T: 'static>(
    idx: usize,
    todo: &Todo,
    selected: bool,
    locale: UiLocale,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, TodoAction, &mut Context<T>) + Clone + 'static,
) -> AnyElement {
    let (id_sel, id_done, id_star, id_drag) = (
        todo.object_id.clone(),
        todo.object_id.clone(),
        todo.object_id.clone(),
        todo.object_id.clone(),
    );
    let prio_label = match todo.priority {
        TodoPriority::None => None,
        TodoPriority::Low => Some((locale.pick("Low", "低"), theme.muted)),
        TodoPriority::Medium => Some((locale.pick("Med", "中"), theme.warning)),
        TodoPriority::High => Some((locale.pick("High", "高"), theme.danger)),
    };

    div()
        .id(("todo-row", idx))
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .px_3()
        .py_2()
        .rounded(px(8.0))
        .bg(if selected { theme.selected_bg } else { theme.card_bg })
        .border_1()
        .border_color(if selected { theme.primary } else { theme.border })
        .flex()
        .items_center()
        .gap_2p5()
        .cursor_pointer()
        .hover(|s| s.bg(theme.card_hover_bg))
        .on_drag(DraggedTodoId(id_drag), |_, _, _, cx| cx.new(|_| EmptyTodoDrag))
        .on_click(cx.listener({
            let cb = on_action.clone();
            move |this, _, _, cx| cb(this, TodoAction::SelectTodo(id_sel.clone()), cx)
        }))
        .child(
            div()
                .id(("todo-chk", idx))
                .flex_none()
                .w(px(17.0))
                .h(px(17.0))
                .rounded(px(4.0))
                .border_1()
                .border_color(if todo.done { theme.primary } else { theme.control_border })
                .bg(if todo.done { theme.primary } else { theme.editor_bg })
                .flex()
                .items_center()
                .justify_center()
                .on_click(cx.listener({
                    let cb = on_action.clone();
                    move |this, _, _, cx| {
                        cx.stop_propagation();
                        cb(this, TodoAction::ToggleDone(id_done.clone()), cx);
                    }
                }))
                .when(todo.done, |el| el.child(svg_icon("icons/check.svg", 11.0, theme.primary_fg))),
        )
        .child(
            div()
                .id(("todo-star", idx))
                .flex_none()
                .w(px(18.0))
                .h(px(18.0))
                .flex()
                .items_center()
                .justify_center()
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    on_action(this, TodoAction::ToggleStar(id_star.clone()), cx);
                }))
                .child(svg_icon(
                    "icons/star.svg",
                    13.5,
                    if todo.star { theme.warning } else { theme.muted_subtle },
                )),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(14.0))
                .text_color(if todo.done { theme.muted } else { theme.text })
                .when(todo.done, |el| el.line_through())
                .child(todo.title.clone()),
        )
        .when_some(prio_label, |el, (lbl, col)| el.child(pill_badge(lbl, col, theme.control_bg)))
        .when_some(todo.due_date.filter(|&d| d > 0), |el, due| el.child(div().flex_none().text_size(px(12.0)).text_color(theme.muted).child(format_short_date(due))))
        .into_any_element()
}

pub fn render_todo_drawer<T: 'static>(
    todo: &Todo,
    ui: &TodoUiState,
    locale: UiLocale,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, TodoAction, &mut Context<T>) + Clone + 'static,
) -> AnyElement {
    let tid = todo.object_id.clone();

    let mut drawer = div()
        .id("todo-inspector-drawer")
        .w(px(346.0))
        .h_full()
        .overflow_y_scroll()
        .bg(theme.sidebar_bg)
        .border_l_1()
        .border_color(theme.border)
        .p_4()
        .flex()
        .flex_col()
        .gap_3()
        .flex_none()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(div().flex_1().min_w_0().child(ui.title_edit_input.clone()))
                .child(
                    div()
                        .id("todo-del-btn")
                        .px_2()
                        .py_1()
                        .rounded(px(6.0))
                        .bg(theme.danger_soft)
                        .text_size(px(12.5))
                        .text_color(theme.danger)
                        .cursor_pointer()
                        .on_click(cx.listener({
                            let cb = on_action.clone();
                            let id = tid.clone();
                            move |this, _, _, cx| cb(this, TodoAction::DeleteTodo(id.clone()), cx)
                        }))
                        .child(tr(locale, "delete")),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_size(px(12.5)).text_color(theme.muted).child(locale.pick("Priority", "优先级")))
                .child(div().flex().flex_wrap().gap_1p5().children([
                    prio_pill("p-none", locale.pick("None", "无"), todo.priority == TodoPriority::None, tid.clone(), TodoPriority::None, theme, cx, on_action.clone()),
                    prio_pill("p-low", locale.pick("Low", "低"), todo.priority == TodoPriority::Low, tid.clone(), TodoPriority::Low, theme, cx, on_action.clone()),
                    prio_pill("p-med", locale.pick("Medium", "中"), todo.priority == TodoPriority::Medium, tid.clone(), TodoPriority::Medium, theme, cx, on_action.clone()),
                    prio_pill("p-high", locale.pick("High", "高"), todo.priority == TodoPriority::High, tid.clone(), TodoPriority::High, theme, cx, on_action.clone()),
                ])),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(div().text_size(px(12.5)).text_color(theme.muted).child(locale.pick("Due Date", "截止日期")))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_1p5()
                        .child(due_pill("d-today", locale.pick("Today", "今天"), tid.clone(), Some(0), theme, cx, on_action.clone()))
                        .child(due_pill("d-tom", locale.pick("Tomorrow", "明天"), tid.clone(), Some(1), theme, cx, on_action.clone()))
                        .child(due_pill("d-week", locale.pick("+7 Days", "+7 天"), tid.clone(), Some(7), theme, cx, on_action.clone()))
                        .child(due_pill("d-clear", locale.pick("Clear", "清除"), tid.clone(), None, theme, cx, on_action.clone())),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(div().flex_1().min_w_0().child(ui.due_date_input.clone()))
                        .child(ui_button("todo-due-apply", tr(locale, "save"), false, theme).on_click(cx.listener({
                            let cb = on_action.clone();
                            let id = tid.clone();
                            move |this, _, _, cx| cb(this, TodoAction::ApplyCustomDue(id.clone()), cx)
                        }))),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_size(px(12.5)).text_color(theme.muted).child(locale.pick("Reminder", "提醒")))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_1p5()
                        .child(rem_pill("r-none", locale.pick("Off", "无"), todo.reminder_offset.is_none(), tid.clone(), None, theme, cx, on_action.clone()))
                        .child(rem_pill("r-0", locale.pick("At due", "准时"), todo.reminder_offset == Some(0), tid.clone(), Some(0), theme, cx, on_action.clone()))
                        .child(rem_pill("r-15m", "-15m", todo.reminder_offset == Some(900), tid.clone(), Some(900), theme, cx, on_action.clone()))
                        .child(rem_pill("r-1h", "-1h", todo.reminder_offset == Some(3600), tid.clone(), Some(3600), theme, cx, on_action.clone()))
                        .child(rem_pill("r-1d", "-1d", todo.reminder_offset == Some(86_400), tid.clone(), Some(86_400), theme, cx, on_action.clone())),
                ),
        );

    drawer = drawer.child(
        div()
            .flex()
            .gap_1p5()
            .when_some(todo.note_id.clone(), |el, nid| {
                let cb = on_action.clone();
                el.child(ui_button("todo-open-note", locale.pick("Open Note", "打开关联笔记"), false, theme).on_click(cx.listener(move |this, _, _, cx| {
                    cb(this, TodoAction::OpenLinkedNote(nid.clone()), cx);
                })))
            })
            .child(ui_button("todo-to-note", locale.pick("Create Note", "转为笔记"), false, theme).on_click(cx.listener({
                let cb = on_action.clone();
                let id = tid.clone();
                move |this, _, _, cx| cb(this, TodoAction::ConvertToNote(id.clone()), cx)
            }))),
    );

    let mut sub_section = div()
        .flex()
        .flex_col()
        .gap_1p5()
        .child(div().text_size(px(12.5)).text_color(theme.muted).child(format!("{} ({})", locale.pick("Subtasks", "子任务"), todo.subtasks.len())));
    for (i, sub) in todo.subtasks.iter().enumerate() {
        let (sub_id, tid_sub) = (sub.id.clone(), tid.clone());
        sub_section = sub_section.child(
            div()
                .id(("subtask-item", i))
                .w_full()
                .min_w_0()
                .px_2()
                .py_1()
                .rounded(px(6.0))
                .bg(theme.card_bg)
                .flex()
                .items_center()
                .gap_2()
                .cursor_pointer()
                .on_click(cx.listener({
                    let cb = on_action.clone();
                    move |this, _, _, cx| cb(this, TodoAction::ToggleSubtask(tid_sub.clone(), sub_id.clone()), cx)
                }))
                .child(svg_icon(
                    if sub.done { "icons/check.svg" } else { "icons/todo.svg" },
                    12.0,
                    if sub.done { theme.primary } else { theme.muted_subtle },
                ))
                .child(div().flex_1().min_w_0().truncate().text_size(px(13.0)).text_color(if sub.done { theme.muted } else { theme.text }).when(sub.done, |el| el.line_through()).child(sub.title.clone())),
        );
    }
    sub_section = sub_section.child(
        div()
            .flex()
            .gap_1p5()
            .child(div().flex_1().min_w_0().child(ui.subtask_input.clone()))
            .child(ui_button("todo-add-sub-btn", "+", false, theme).on_click(cx.listener({
                let cb = on_action;
                let id = tid;
                move |this, _, _, cx| cb(this, TodoAction::AddSubtask(id.clone()), cx)
            }))),
    );

    drawer
        .child(sub_section)
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_size(px(12.5)).text_color(theme.muted).child(locale.pick("Remarks", "备注")))
                .child(ui.comment_input.clone()),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn prio_pill<T: 'static>(
    id: &'static str,
    label: &'static str,
    active: bool,
    tid: ObjectId,
    prio: TodoPriority,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, TodoAction, &mut Context<T>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px_2()
        .py_1()
        .rounded(px(6.0))
        .bg(if active { theme.primary_soft } else { theme.card_bg })
        .border_1()
        .border_color(if active { theme.primary } else { theme.border })
        .cursor_pointer()
        .text_size(px(12.5))
        .text_color(if active { theme.primary } else { theme.text })
        .on_click(cx.listener(move |this, _, _, cx| on_action(this, TodoAction::SetPriority(tid.clone(), prio), cx)))
        .child(label)
}

fn due_pill<T: 'static>(
    id: &'static str,
    label: &'static str,
    tid: ObjectId,
    days: Option<i64>,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, TodoAction, &mut Context<T>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px_2()
        .py_1()
        .rounded(px(6.0))
        .bg(theme.card_bg)
        .border_1()
        .border_color(theme.border)
        .cursor_pointer()
        .text_size(px(12.5))
        .text_color(theme.text_secondary)
        .on_click(cx.listener(move |this, _, _, cx| on_action(this, TodoAction::SetDueDays(tid.clone(), days), cx)))
        .child(label)
}

#[allow(clippy::too_many_arguments)]
fn rem_pill<T: 'static>(
    id: &'static str,
    label: &'static str,
    active: bool,
    tid: ObjectId,
    offset: Option<i64>,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, TodoAction, &mut Context<T>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px_2()
        .py_1()
        .rounded(px(6.0))
        .bg(if active { theme.primary_soft } else { theme.card_bg })
        .border_1()
        .border_color(if active { theme.primary } else { theme.border })
        .cursor_pointer()
        .text_size(px(12.5))
        .text_color(if active { theme.primary } else { theme.text_secondary })
        .on_click(cx.listener(move |this, _, _, cx| on_action(this, TodoAction::SetReminder(tid.clone(), offset), cx)))
        .child(label)
}
