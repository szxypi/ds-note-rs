//! Right-hand linked To-Do drawer inside the Note Editor pane (`UI-17`, `UI-19`).

use crate::i18n_ui::UiLocaleExt;
use crate::state::AppState;
use crate::text_input::TextInput;
use crate::theme::DsTheme;
use crate::views::widgets::{ArgCb, RcArgCb, svg_icon, tool_button, ui_button};
use ds_types::id::ObjectId;
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};

/// Renders the collapsible 270px linked To-Do drawer on the right edge of the editor.
#[allow(clippy::too_many_arguments)]
pub fn render_note_todo_drawer<T: 'static>(
    note_id: &ObjectId,
    state: &AppState,
    input: &Entity<TextInput>,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_close: impl Fn(&mut T, &mut Context<T>) + 'static,
    on_toggle_todo: RcArgCb<T, ObjectId>,
    on_add_linked_todo: ArgCb<T, ObjectId>,
    on_convert_to_note: RcArgCb<T, ObjectId>,
) -> AnyElement {
    let locale = state.locale;
    let linked: Vec<_> = state
        .todos
        .iter()
        .filter(|t| t.note_id.as_ref() == Some(note_id))
        .collect();

    let mut list = div()
        .id("note-linked-todo-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap_1p5();

    if linked.is_empty() {
        list = list.child(
            div()
                .p_3()
                .rounded(px(8.0))
                .bg(theme.control_bg)
                .text_size(px(13.0))
                .text_color(theme.muted)
                .child(locale.pick("No tasks linked to this note.", "暂无关联到此笔记的任务。")),
        );
    } else {
        for (i, todo) in linked.iter().enumerate() {
            let tid = todo.object_id.clone();
            let tid_conv = todo.object_id.clone();
            let tog = on_toggle_todo.clone();
            let conv = on_convert_to_note.clone();
            list = list.child(
                div()
                    .id(("ed-linked-td", i))
                    .p_2()
                    .rounded(px(8.0))
                    .bg(theme.card_bg)
                    .border_1()
                    .border_color(theme.border)
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id(("ed-linked-chk", i))
                            .w(px(16.0))
                            .h(px(16.0))
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(if todo.done { theme.primary } else { theme.control_border })
                            .bg(if todo.done { theme.primary } else { theme.editor_bg })
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| tog(this, tid.clone(), cx)))
                            .when(todo.done, |el| el.child(svg_icon("icons/check.svg", 11.0, theme.primary_fg))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.0))
                            .text_color(if todo.done { theme.muted } else { theme.text })
                            .when(todo.done, |el| el.line_through())
                            .child(todo.title.clone()),
                    )
                    .child(
                        div()
                            .id(("ed-td-to-note", i))
                            .px_1p5()
                            .py_0p5()
                            .rounded(px(4.0))
                            .bg(theme.control_bg)
                            .cursor_pointer()
                            .text_size(px(12.0))
                            .text_color(theme.primary)
                            .hover(|s| s.bg(theme.control_hover_bg))
                            .on_click(cx.listener(move |this, _, _, cx| conv(this, tid_conv.clone(), cx)))
                            .child(locale.pick("Note", "转笔记")),
                    ),
            );
        }
    }

    let nid_add = note_id.clone();
    div()
        .w_full()
        .h_full()
        .bg(theme.sidebar_bg)
        .border_l_1()
        .border_color(theme.border)
        .p_3()
        .flex()
        .flex_col()
        .gap_2p5()
        .flex_none()
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(svg_icon("icons/todo.svg", 14.0, theme.primary))
                .child(
                    div()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.text)
                        .child(locale.pick("Linked To-Dos", "关联待办")),
                )
                .child(div().flex_1())
                .child(
                    tool_button("close-linked-todos", locale.pick("Close linked tasks", "收起关联待办"), false, theme)
                        .size(px(24.0))
                        .on_click(cx.listener(move |this, _, _, cx| on_close(this, cx)))
                        .child(svg_icon("icons/close.svg", 14.0, theme.text_secondary)),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(div().flex_1().min_w_0().child(input.clone()))
                .child(
                    ui_button("ed-add-linked-td", "+", true, theme).on_click(cx.listener(
                        move |this, _, _, cx| on_add_linked_todo(this, nid_add.clone(), cx),
                    )),
                ),
        )
        .child(list)
        .into_any_element()
}
