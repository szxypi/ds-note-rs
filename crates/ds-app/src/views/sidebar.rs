//! Resizable left navigation sidebar virtualized with GPUI `uniform_list`,
//! right-click context menus, stack DnD, and zero Unicode chrome.

use crate::i18n_ui::{UiLocaleExt, tr};
use crate::sidebar_tree::SidebarRow;
use crate::state::{AppState, NewItemKind, SidebarContextTarget, SidebarNav};
use crate::theme::DsTheme;
pub use crate::views::sidebar_parts::{
    DraggedNoteIds, DraggedNotebookId, DraggedStackName, SidebarDropIndicator,
};
use crate::views::sidebar_parts::render_icon_rail;
use crate::views::sidebar_sections::{
    RcRefArgCb, RcReorderNbCb, RcReorderStackCb, RcVoidCb, SidebarRowContext, render_sidebar_row,
};
use crate::views::widgets::{
    ArgCb, ArgRefCb, ClickCb, RcArgCb, RcArgRefCb, RcRefTwoArgCb, RefArgCb, RefTwoArgCb, svg_icon, tool_button,
};
use ds_types::id::ObjectId;
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, StatefulInteractiveElement, Styled, div, px, uniform_list,
};
use std::sync::Arc;

type MouseDownCb<T> = Box<dyn Fn(&mut T, &MouseDownEvent, &mut gpui::Window, &mut Context<T>)>;
type VoidCb<T> = Box<dyn Fn(&mut T, &mut Context<T>)>;
type ReorderNbCb<T> = Box<dyn Fn(&mut T, &DraggedNotebookId, ObjectId, bool, &mut Context<T>)>;
type ReorderStackCb<T> = Box<dyn Fn(&mut T, &DraggedStackName, String, bool, &mut Context<T>)>;

/// Callback bundle for [`render_sidebar`].
pub struct SidebarCallbacks<T: 'static> {
    pub on_select_nav: ArgCb<T, SidebarNav>,
    pub on_toggle_collapse: ClickCb<T>,
    pub on_start_resize: MouseDownCb<T>,
    pub on_toggle_stack: ArgCb<T, String>,
    pub on_toggle_tags_section: VoidCb<T>,
    pub on_toggle_tag_collapse: ArgCb<T, String>,
    pub on_new_item: ArgCb<T, NewItemKind>,
    pub on_context_target: ArgRefCb<T, SidebarContextTarget, MouseDownEvent>,
    pub drop_indicator: Option<SidebarDropIndicator>,
    pub on_drag_hover_sidebar: ArgCb<T, Option<SidebarDropIndicator>>,
    pub on_drop_notebook: RefTwoArgCb<T, DraggedNoteIds, ObjectId>,
    pub on_drop_nb_to_stack: RefTwoArgCb<T, DraggedNotebookId, String>,
    pub on_drop_nb_reorder: ReorderNbCb<T>,
    pub on_drop_nb_unstack: RefArgCb<T, DraggedNotebookId>,
    pub on_drop_stack_reorder: ReorderStackCb<T>,
    pub on_drop_tag: RefTwoArgCb<T, DraggedNoteIds, String>,
    pub on_drop_trash: RefArgCb<T, DraggedNoteIds>,
}

/// Renders the resizable left sidebar (`uniform_list` virtualized) or 60px compact icon rail.
pub fn render_sidebar<T: 'static>(
    state: &AppState,
    rows: Arc<Vec<SidebarRow>>,
    theme: &DsTheme,
    cx: &mut Context<T>,
    cb: SidebarCallbacks<T>,
) -> AnyElement {
    let sel_nav: RcArgCb<T, SidebarNav> = cb.on_select_nav.into();
    if state.sidebar_collapsed {
        return render_icon_rail(
            state,
            theme,
            cx,
            move |this, nav, cx| sel_nav(this, nav, cx),
            cb.on_toggle_collapse,
        );
    }

    let locale = state.locale;
    let ctx_cb: RcArgRefCb<T, SidebarContextTarget, MouseDownEvent> = cb.on_context_target.into();
    let tog_stack: RcArgCb<T, String> = cb.on_toggle_stack.into();
    let tog_tags_section: RcVoidCb<T> = cb.on_toggle_tags_section.into();
    let tog_tag: RcArgCb<T, String> = cb.on_toggle_tag_collapse.into();
    let new_cb: RcArgCb<T, NewItemKind> = cb.on_new_item.into();
    let drag_hover: RcArgCb<T, Option<SidebarDropIndicator>> = cb.on_drag_hover_sidebar.into();
    let drop_nb: RcRefTwoArgCb<T, DraggedNoteIds, ObjectId> = cb.on_drop_notebook.into();
    let drop_nb_stack: RcRefTwoArgCb<T, DraggedNotebookId, String> = cb.on_drop_nb_to_stack.into();
    let drop_nb_reorder: RcReorderNbCb<T> = cb.on_drop_nb_reorder.into();
    let drop_nb_unstack: RcRefArgCb<T, DraggedNotebookId> = cb.on_drop_nb_unstack.into();
    let drop_stack_reorder: RcReorderStackCb<T> = cb.on_drop_stack_reorder.into();
    let drop_tag: RcRefTwoArgCb<T, DraggedNoteIds, String> = cb.on_drop_tag.into();
    let drop_trash: RcRefArgCb<T, DraggedNoteIds> = cb.on_drop_trash.into();

    let effective_drop_indicator = if cx.has_active_drag() {
        cb.drop_indicator
    } else {
        None
    };
    let has_indicator = effective_drop_indicator.is_some();
    let active_nav = state.nav.clone();
    let theme_c = theme.clone();
    let view_entity = cx.entity();
    let row_count = rows.len();
    let drag_hover_list = drag_hover.clone();
    let ve_clear_nb = view_entity.clone();
    let ve_clear_st = view_entity.clone();
    let f_clear_nb = drag_hover.clone();
    let f_clear_st = drag_hover.clone();

    let list = uniform_list("sidebar-uniform-tree", row_count, move |range, _window, _cx| {
        let row_ctx = SidebarRowContext {
            locale,
            active_nav: &active_nav,
            drop_indicator: effective_drop_indicator.as_ref(),
            theme: &theme_c,
            view_entity: &view_entity,
            sel_nav: &sel_nav,
            tog_stack: &tog_stack,
            tog_tags_section: &tog_tags_section,
            tog_tag: &tog_tag,
            new_cb: &new_cb,
            ctx_cb: &ctx_cb,
            drag_hover: &drag_hover_list,
            drop_nb: &drop_nb,
            drop_nb_stack: &drop_nb_stack,
            drop_nb_reorder: &drop_nb_reorder,
            drop_nb_unstack: &drop_nb_unstack,
            drop_stack_reorder: &drop_stack_reorder,
            drop_tag: &drop_tag,
            drop_trash: &drop_trash,
        };
        let mut items = Vec::with_capacity(range.len());
        for idx in range {
            items.push(render_sidebar_row(&rows[idx], &row_ctx));
        }
        items
    })
    .flex_1()
    .min_h_0()
    .pb_2();

    let sidebar_body = div()
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .flex_col()
        .when(has_indicator, |el| {
            el.on_drag_move::<DraggedNotebookId>(move |ev, _, cx| {
                if !ev.bounds.contains(&ev.event.position) {
                    ve_clear_nb.update(cx, |this, cx| f_clear_nb(this, None, cx));
                }
            })
            .on_drag_move::<DraggedStackName>(move |ev, _, cx| {
                if !ev.bounds.contains(&ev.event.position) {
                    ve_clear_st.update(cx, |this, cx| f_clear_st(this, None, cx));
                }
            })
        })
        .child(list)
        .child(
            div()
                .h(px(48.0))
                .pl_5()
                .pr_3()
                .flex_none()
                .border_t_1()
                .border_color(theme.border)
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .child(
                            div()
                                .w(px(8.0))
                                .h(px(8.0))
                                .rounded_full()
                                .flex_none()
                                .bg(if state.offline_demo_mode {
                                    theme.muted_subtle
                                } else {
                                    theme.success
                                }),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text_secondary)
                                .child(if state.offline_demo_mode {
                                    tr(locale, "offline_mode")
                                } else {
                                    tr(locale, "dsm_connected")
                                }),
                        ),
                )
                .child(
                    tool_button("sidebar-collapse-btn", locale.pick("Collapse sidebar", "收起侧栏"), false, theme)
                        .on_click(cx.listener(cb.on_toggle_collapse))
                        .child(svg_icon("icons/chevrons-left.svg", 14.5, theme.text_secondary)),
                ),
        );

    let resize_handle = div()
        .id("sidebar-resize-handle")
        .occlude()
        .absolute()
        .right_0()
        .w(px(5.0))
        .h_full()
        .cursor_col_resize()
        .hover(|s| s.bg(theme.primary_border))
        .on_mouse_down(MouseButton::Left, cx.listener(cb.on_start_resize));

    div()
        .relative()
        .size_full()
        .flex()
        .child(sidebar_body)
        .child(resize_handle)
        .into_any_element()
}
