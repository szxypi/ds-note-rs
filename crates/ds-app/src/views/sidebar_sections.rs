//! Virtualized sidebar row rendering for [`SidebarRow`] items inside `uniform_list`.

use crate::i18n_ui::{UiLocale, UiLocaleExt};
use crate::sidebar_tree::{SIDEBAR_ROW_HEIGHT, SidebarRow};
use crate::state::{NewItemKind, SidebarContextTarget, SidebarNav};
use crate::theme::DsTheme;
use crate::views::sidebar_parts::{
    DraggedNoteIds, DraggedNotebookId, DraggedStackName, NavRowStyle, SidebarDropIndicator,
    count_pill, nav_row, render_notebook_drag_preview, render_stack_drag_preview, section_header,
    section_header_add_btn,
};
use crate::views::widgets::{RcArgCb, RcArgRefCb, RcRefTwoArgCb, hint, svg_icon};
use ds_types::id::ObjectId;
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, ClickEvent, Context, Entity, FontWeight, Hsla,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use std::rc::Rc;

pub(crate) type RcRefArgCb<T, A> = Rc<dyn Fn(&mut T, &A, &mut Context<T>)>;
pub(crate) type RcVoidCb<T> = Rc<dyn Fn(&mut T, &mut Context<T>)>;
pub(crate) type RcReorderNbCb<T> =
    Rc<dyn Fn(&mut T, &DraggedNotebookId, ObjectId, bool, &mut Context<T>)>;
pub(crate) type RcReorderStackCb<T> =
    Rc<dyn Fn(&mut T, &DraggedStackName, String, bool, &mut Context<T>)>;

struct NotebookDragPreviewView {
    title: SharedString,
    theme: DsTheme,
}

impl gpui::Render for NotebookDragPreviewView {
    fn render(&mut self, _window: &mut gpui::Window, _cx: &mut Context<Self>) -> impl IntoElement {
        render_notebook_drag_preview(self.title.as_ref(), &self.theme)
    }
}

struct StackDragPreviewView {
    name: SharedString,
    theme: DsTheme,
}

impl gpui::Render for StackDragPreviewView {
    fn render(&mut self, _window: &mut gpui::Window, _cx: &mut Context<Self>) -> impl IntoElement {
        render_stack_drag_preview(self.name.as_ref(), &self.theme)
    }
}

pub(crate) struct SidebarRowContext<'a, T: 'static> {
    pub locale: UiLocale,
    pub active_nav: &'a SidebarNav,
    pub drop_indicator: Option<&'a SidebarDropIndicator>,
    pub theme: &'a DsTheme,
    pub view_entity: &'a Entity<T>,
    pub sel_nav: &'a RcArgCb<T, SidebarNav>,
    pub tog_stack: &'a RcArgCb<T, String>,
    pub tog_tags_section: &'a RcVoidCb<T>,
    pub tog_tag: &'a RcArgCb<T, String>,
    pub new_cb: &'a RcArgCb<T, NewItemKind>,
    pub ctx_cb: &'a RcArgRefCb<T, SidebarContextTarget, MouseDownEvent>,
    pub drag_hover: &'a RcArgCb<T, Option<SidebarDropIndicator>>,
    pub drop_nb: &'a RcRefTwoArgCb<T, DraggedNoteIds, ObjectId>,
    pub drop_nb_stack: &'a RcRefTwoArgCb<T, DraggedNotebookId, String>,
    pub drop_nb_reorder: &'a RcReorderNbCb<T>,
    pub drop_nb_unstack: &'a RcRefArgCb<T, DraggedNotebookId>,
    pub drop_stack_reorder: &'a RcReorderStackCb<T>,
    pub drop_tag: &'a RcRefTwoArgCb<T, DraggedNoteIds, String>,
    pub drop_trash: &'a RcRefArgCb<T, DraggedNoteIds>,
}

fn wrap_row(
    inner: impl IntoElement,
    top_divider: Option<Hsla>,
    insert_after: Option<bool>,
    primary_color: Hsla,
) -> AnyElement {
    div()
        .w_full()
        .h(px(SIDEBAR_ROW_HEIGHT))
        .px_2()
        .flex()
        .items_center()
        .when_some(top_divider, |el, color| el.border_t_1().border_color(color))
        .when_some(insert_after, |el, after| {
            if after {
                el.border_b_2().border_color(primary_color)
            } else {
                el.border_t_2().border_color(primary_color)
            }
        })
        .child(inner)
        .into_any_element()
}

fn attach_clear_hover<E: InteractiveElement, T: 'static>(
    el: E,
    c: &SidebarRowContext<'_, T>,
) -> E {
    if c.drop_indicator.is_none() {
        return el;
    }
    let ve_nb = c.view_entity.clone();
    let ve_st = c.view_entity.clone();
    let f_nb = c.drag_hover.clone();
    let f_st = c.drag_hover.clone();
    el.on_drag_move::<DraggedNotebookId>(move |ev, _, cx| {
        if ev.bounds.contains(&ev.event.position) {
            ve_nb.update(cx, |this, cx| f_nb(this, None, cx));
        }
    })
    .on_drag_move::<DraggedStackName>(move |ev, _, cx| {
        if ev.bounds.contains(&ev.event.position) {
            ve_st.update(cx, |this, cx| f_st(this, None, cx));
        }
    })
}

pub(crate) fn render_sidebar_row<T: 'static>(
    row: &SidebarRow,
    c: &SidebarRowContext<'_, T>,
) -> AnyElement {
    let theme = c.theme;
    match row {
        SidebarRow::NavItem { id, label, icon_path, count, nav, indent } => {
            let (target, ve, f) = (nav.clone(), c.view_entity.clone(), c.sel_nav.clone());
            let style = match *id {
                "nav-favorites" | "nav-todo-starred" => NavRowStyle {
                    icon_tint: Some(theme.warning),
                    ..Default::default()
                },
                "nav-todo-overdue" => {
                    let has_overdue = count.as_deref().is_some_and(|n| n != "0");
                    NavRowStyle {
                        icon_tint: has_overdue.then_some(theme.danger),
                        badge_danger: has_overdue,
                        ..Default::default()
                    }
                }
                _ => NavRowStyle::default(),
            };
            let item = attach_clear_hover(
                nav_row(
                    *id,
                    label.clone(),
                    icon_path,
                    count.clone(),
                    c.active_nav == nav,
                    *indent,
                    style,
                    theme,
                    move |_, _, cx: &mut App| ve.update(cx, |this, cx| f(this, target.clone(), cx)),
                ),
                c,
            );
            wrap_row(item, None, None, theme.primary)
        }
        SidebarRow::SectionHeader { id, label } => {
            let mut hdr = attach_clear_hover(section_header(id, label.clone(), theme), c);
            let add_action = match *id {
                "nav-sec-smart" => Some(("sidebar-add-smart", NewItemKind::SmartNotebook)),
                _ => None,
            };
            let add_action_present = add_action.is_some();
            let mut btns = div().flex().items_center().gap_1();
            if *id == "nav-sec-smart" {
                let (ve, f) = (c.view_entity.clone(), c.new_cb.clone());
                let hover_bg = theme.sidebar_hover;
                btns = btns.child(
                    div()
                        .id("sidebar-ai-smart")
                        .w(px(24.0))
                        .h(px(24.0))
                        .rounded(px(6.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .tooltip(hint("AI smart notebook / AI 智能记事本"))
                        .on_click(move |_, _, cx: &mut App| {
                            ve.update(cx, |this, cx| f(this, NewItemKind::AiSmartNotebook, cx));
                        })
                        .child(svg_icon("icons/sparkles.svg", 14.0, theme.primary)),
                );
            }
            if let Some((btn_id, kind)) = add_action {
                let (ve, f) = (c.view_entity.clone(), c.new_cb.clone());
                btns = btns.child(section_header_add_btn(btn_id, theme, move |_, _, cx: &mut App| {
                    let k = kind.clone();
                    ve.update(cx, |this, cx| f(this, k, cx));
                }));
            }
            if add_action_present {
                hdr = hdr.child(btns);
            }
            hdr.into_any_element()
        }
        SidebarRow::NotebooksHeader { label } => {
            let (ve_st, ve_nb, ve_hover, ve_unstack, f_st, f_nb, f_hover, f_hover_drop, f_unstack) = (
                c.view_entity.clone(),
                c.view_entity.clone(),
                c.view_entity.clone(),
                c.view_entity.clone(),
                c.new_cb.clone(),
                c.new_cb.clone(),
                c.drag_hover.clone(),
                c.drag_hover.clone(),
                c.drop_nb_unstack.clone(),
            );
            let hover_bg = theme.sidebar_hover;
            let (primary_soft, primary) = (theme.primary_soft, theme.primary);
            let clear_stack_hover = c.drop_indicator.is_some();
            let ve_clear = c.view_entity.clone();
            let f_clear = c.drag_hover.clone();
            section_header("nav-sec-notebooks", label.clone(), theme)
                .rounded(px(8.0))
                .can_drop(|payload, _, _| payload.is::<DraggedNotebookId>())
                .drag_over::<DraggedNotebookId>(move |style, _, _, _| {
                    style.bg(primary_soft).border_1().border_color(primary)
                })
                .on_drag_move::<DraggedNotebookId>(move |ev, _, cx| {
                    if ev.bounds.contains(&ev.event.position) {
                        ve_hover.update(cx, |this, cx| {
                            f_hover(this, Some(SidebarDropIndicator::UnstackedHeader), cx);
                        });
                    }
                })
                .when(clear_stack_hover, |el| {
                    el.on_drag_move::<DraggedStackName>(move |ev, _, cx| {
                        if ev.bounds.contains(&ev.event.position) {
                            ve_clear.update(cx, |this, cx| f_clear(this, None, cx));
                        }
                    })
                })
                .on_drop(move |payload: &DraggedNotebookId, _, cx: &mut App| {
                    ve_unstack.update(cx, |this, cx| {
                        f_hover_drop(this, None, cx);
                        f_unstack(this, payload, cx);
                    });
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .id("sidebar-add-stack")
                                .w(px(24.0))
                                .h(px(24.0))
                                .rounded(px(6.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_click(move |_, _, cx: &mut App| {
                                    ve_st.update(cx, |this, cx| f_st(this, NewItemKind::Stack, cx));
                                })
                                .child(svg_icon("icons/stack.svg", 14.5, theme.muted)),
                        )
                        .child(section_header_add_btn(
                            "sidebar-add-notebook",
                            theme,
                            move |_, _, cx: &mut App| {
                                ve_nb.update(cx, |this, cx| f_nb(this, NewItemKind::Notebook, cx));
                            },
                        )),
                )
                .into_any_element()
        }
        SidebarRow::Stack { stack_idx, name, count, collapsed } => {
            let active = matches!(c.active_nav, SidebarNav::Stack(s) if s == name.as_ref());
            let stack_insert_after = match c.drop_indicator {
                Some(SidebarDropIndicator::StackReorder { target_stack, after })
                    if target_stack == name.as_ref() =>
                {
                    Some(*after)
                }
                _ => None,
            };
            let drop_after = stack_insert_after.unwrap_or(true);
            let (
                s_tog,
                s_tog_btn,
                s_nav,
                s_ctx,
                s_drop,
                s_drop_reorder,
                s_hover_nb,
                s_hover_st,
                s_can_drop,
            ) = (
                name.clone(),
                name.clone(),
                name.clone(),
                name.clone(),
                name.clone(),
                name.clone(),
                name.clone(),
                name.clone(),
                name.to_string(),
            );
            let (
                ve_clk,
                ve_tog,
                ve_ctx,
                ve_drop,
                ve_drop_reorder,
                ve_hover_nb,
                ve_hover_st,
            ) = (
                c.view_entity.clone(),
                c.view_entity.clone(),
                c.view_entity.clone(),
                c.view_entity.clone(),
                c.view_entity.clone(),
                c.view_entity.clone(),
                c.view_entity.clone(),
            );
            let (
                f_sel,
                f_tog,
                f_tog_btn,
                f_ctx,
                f_drop,
                f_drop_reorder,
                f_hover_nb,
                f_hover_st,
                f_hover_drop_nb,
                f_hover_drop_st,
            ) = (
                c.sel_nav.clone(),
                c.tog_stack.clone(),
                c.tog_stack.clone(),
                c.ctx_cb.clone(),
                c.drop_nb_stack.clone(),
                c.drop_stack_reorder.clone(),
                c.drag_hover.clone(),
                c.drag_hover.clone(),
                c.drag_hover.clone(),
                c.drag_hover.clone(),
            );
            let chev = if *collapsed { "icons/chevron-right.svg" } else { "icons/chevron-down.svg" };
            let display_name = if name.trim().is_empty() {
                SharedString::from("未命名分组")
            } else {
                name.clone()
            };
            let hover_bg = if active { theme.sidebar_active } else { theme.sidebar_hover };
            let preview_theme = theme.clone();
            let preview_name = display_name.clone();
            let (primary_soft, primary) = (theme.primary_soft, theme.primary);
            let mut stack_row = div()
                .id(("nav-stack", *stack_idx))
                .w_full()
                .h(px(34.0))
                .pl_2()
                .pr_3()
                .rounded(px(8.0))
                .tooltip(hint(display_name.clone()))
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .cursor_pointer()
                .bg(if stack_insert_after.is_some() {
                    theme.primary_soft
                } else if active {
                    theme.sidebar_active
                } else {
                    gpui::transparent_black()
                })
                .hover(move |s| s.bg(hover_bg))
                .active(|s| s.bg(theme.sidebar_active))
                .on_click(move |ev: &ClickEvent, _, cx: &mut App| {
                    if ev.click_count() >= 2 {
                        ve_clk.update(cx, |this, cx| f_tog(this, s_tog.to_string(), cx));
                    } else {
                        ve_clk.update(cx, |this, cx| f_sel(this, SidebarNav::Stack(s_nav.to_string()), cx));
                    }
                })
                .on_mouse_down(MouseButton::Right, move |ev: &MouseDownEvent, _, cx: &mut App| {
                    ve_ctx.update(cx, |this, cx| f_ctx(this, SidebarContextTarget::Stack(s_ctx.to_string()), ev, cx));
                })
                .on_drag(DraggedStackName(name.to_string()), move |_, _, _, cx| {
                    let t = preview_theme.clone();
                    let label = preview_name.clone();
                    cx.new(|_| StackDragPreviewView { name: label, theme: t })
                })
                .can_drop(move |payload, _, _| {
                    if payload.is::<DraggedNotebookId>() {
                        true
                    } else if let Some(dragged) = payload.downcast_ref::<DraggedStackName>() {
                        dragged.0 != s_can_drop
                    } else {
                        false
                    }
                })
                .drag_over::<DraggedNotebookId>(move |style, _, _, _| {
                    style.bg(primary_soft).border_1().border_color(primary)
                })
                .on_drag_move::<DraggedNotebookId>(move |ev, _, cx| {
                    if ev.bounds.contains(&ev.event.position) {
                        ve_hover_nb.update(cx, |this, cx| {
                            f_hover_nb(this, Some(SidebarDropIndicator::StackGroup(s_hover_nb.to_string())), cx);
                        });
                    }
                })
                .on_drag_move::<DraggedStackName>(move |ev, _, cx| {
                    if ev.bounds.contains(&ev.event.position) {
                        let dragged = ev.drag(cx);
                        let next = if dragged.0 == s_hover_st.as_ref() {
                            None
                        } else {
                            let after = ev.event.position.y > ev.bounds.center().y;
                            Some(SidebarDropIndicator::StackReorder {
                                target_stack: s_hover_st.to_string(),
                                after,
                            })
                        };
                        ve_hover_st.update(cx, |this, cx| f_hover_st(this, next, cx));
                    }
                })
                .on_drop(move |payload: &DraggedNotebookId, _, cx: &mut App| {
                    ve_drop.update(cx, |this, cx| {
                        f_hover_drop_nb(this, None, cx);
                        f_drop(this, payload, s_drop.to_string(), cx);
                    });
                })
                .on_drop(move |payload: &DraggedStackName, _, cx: &mut App| {
                    ve_drop_reorder.update(cx, |this, cx| {
                        f_hover_drop_st(this, None, cx);
                        f_drop_reorder(this, payload, s_drop_reorder.to_string(), drop_after, cx);
                    });
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .id(("nav-stack-chev", *stack_idx))
                                .w(px(20.0))
                                .h(px(20.0))
                                .rounded(px(5.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_none()
                                .hover(|s| s.bg(theme.control_hover_bg))
                                .on_click(move |_, _, cx: &mut App| {
                                    cx.stop_propagation();
                                    ve_tog.update(cx, |this, cx| f_tog_btn(this, s_tog_btn.to_string(), cx));
                                })
                                .child(svg_icon(chev, 13.0, theme.muted)),
                        )
                        .child(svg_icon("icons/stack.svg", 16.0, if active { theme.primary } else { theme.text_secondary }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(14.0))
                                .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                                .text_color(if active { theme.primary } else { theme.text })
                                .child(display_name),
                        ),
                );
            if let Some(pill) = count_pill(count.clone(), active, false, theme) {
                stack_row = stack_row.child(pill);
            }
            wrap_row(stack_row, None, stack_insert_after, theme.primary)
        }
        SidebarRow::Notebook { row_key, object_id, title, count, indent, preset } => {
            let active = matches!(c.active_nav, SidebarNav::Notebook(id) if id == object_id);
            let nb_insert_after = match c.drop_indicator {
                Some(SidebarDropIndicator::Notebook { target_id, after })
                    if target_id == object_id =>
                {
                    Some(*after)
                }
                _ => None,
            };
            let drop_after = nb_insert_after.unwrap_or(true);
            let (nb_id, nb_ctx, nb_drag, nb_can_drop, nb_hover, nb_drop, nb_drop_reorder) = (
                object_id.clone(),
                object_id.clone(),
                object_id.clone(),
                object_id.clone(),
                object_id.clone(),
                object_id.clone(),
                object_id.clone(),
            );
            let (ve_clk, ve_ctx, ve_hover, ve_drop, ve_drop_reorder) = (
                c.view_entity.clone(),
                c.view_entity.clone(),
                c.view_entity.clone(),
                c.view_entity.clone(),
                c.view_entity.clone(),
            );
            let (
                f_sel,
                f_ctx,
                f_hover,
                f_hover_drop_notes,
                f_hover_drop_nb,
                f_drop,
                f_drop_reorder,
            ) = (
                c.sel_nav.clone(),
                c.ctx_cb.clone(),
                c.drag_hover.clone(),
                c.drag_hover.clone(),
                c.drag_hover.clone(),
                c.drop_nb.clone(),
                c.drop_nb_reorder.clone(),
            );
            let preview_theme = theme.clone();
            let (primary_soft, primary) = (theme.primary_soft, theme.primary);
            let clear_stack_hover = c.drop_indicator.is_some();
            let ve_clear = c.view_entity.clone();
            let f_clear = c.drag_hover.clone();
            let item = nav_row(
                ("nav-nb", *row_key),
                title.clone(),
                "icons/notebook.svg",
                Some(count.clone()),
                active,
                *indent,
                NavRowStyle { preset_star: *preset, ..Default::default() },
                theme,
                move |_, _, cx: &mut App| ve_clk.update(cx, |this, cx| f_sel(this, SidebarNav::Notebook(nb_id.clone()), cx)),
            )
            .when(nb_insert_after.is_some(), |el| el.bg(theme.primary_soft))
            .on_mouse_down(MouseButton::Right, move |ev: &MouseDownEvent, _, cx: &mut App| {
                ve_ctx.update(cx, |this, cx| f_ctx(this, SidebarContextTarget::Notebook(nb_ctx.clone()), ev, cx));
            })
            .on_drag(
                DraggedNotebookId { id: nb_drag, title: title.clone() },
                move |payload, _, _, cx| {
                    let t = preview_theme.clone();
                    let label = payload.title.clone();
                    cx.new(|_| NotebookDragPreviewView { title: label, theme: t })
                },
            )
            .can_drop(move |payload, _, _| {
                if let Some(notes) = payload.downcast_ref::<DraggedNoteIds>() {
                    !notes.is_empty()
                } else if let Some(nb) = payload.downcast_ref::<DraggedNotebookId>() {
                    nb.id != nb_can_drop
                } else {
                    false
                }
            })
            .drag_over::<DraggedNoteIds>(move |style, _, _, _| {
                style.bg(primary_soft).border_1().border_color(primary)
            })
            .on_drag_move::<DraggedNotebookId>(move |ev, _, cx| {
                if ev.bounds.contains(&ev.event.position) {
                    let dragged = ev.drag(cx);
                    let next = if dragged.id == nb_hover {
                        None
                    } else {
                        let after = ev.event.position.y > ev.bounds.center().y;
                        Some(SidebarDropIndicator::Notebook {
                            target_id: nb_hover.clone(),
                            after,
                        })
                    };
                    ve_hover.update(cx, |this, cx| f_hover(this, next, cx));
                }
            })
            .when(clear_stack_hover, |el| {
                el.on_drag_move::<DraggedStackName>(move |ev, _, cx| {
                    if ev.bounds.contains(&ev.event.position) {
                        ve_clear.update(cx, |this, cx| f_clear(this, None, cx));
                    }
                })
            })
            .on_drop(move |payload: &DraggedNoteIds, _, cx: &mut App| {
                ve_drop.update(cx, |this, cx| {
                    f_hover_drop_notes(this, None, cx);
                    f_drop(this, payload, nb_drop.clone(), cx);
                });
            })
            .on_drop(move |payload: &DraggedNotebookId, _, cx: &mut App| {
                ve_drop_reorder.update(cx, |this, cx| {
                    f_hover_drop_nb(this, None, cx);
                    f_drop_reorder(this, payload, nb_drop_reorder.clone(), drop_after, cx);
                });
            });
            wrap_row(item, None, nb_insert_after, theme.primary)
        }
        SidebarRow::SmartNotebook { row_key, object_id, title } => {
            let active = matches!(c.active_nav, SidebarNav::SmartNotebook(id) if id == object_id);
            let (sid, sctx) = (object_id.clone(), object_id.clone());
            let (ve_clk, ve_ctx) = (c.view_entity.clone(), c.view_entity.clone());
            let (f_sel, f_ctx) = (c.sel_nav.clone(), c.ctx_cb.clone());
            let item = attach_clear_hover(
                nav_row(
                    ("nav-smart", *row_key),
                    title.clone(),
                    "icons/smart.svg",
                    None,
                    active,
                    0,
                    NavRowStyle::default(),
                    theme,
                    move |_, _, cx: &mut App| ve_clk.update(cx, |this, cx| f_sel(this, SidebarNav::SmartNotebook(sid.clone()), cx)),
                )
                .on_mouse_down(MouseButton::Right, move |ev: &MouseDownEvent, _, cx: &mut App| {
                    ve_ctx.update(cx, |this, cx| f_ctx(this, SidebarContextTarget::SmartNotebook(sctx.clone()), ev, cx));
                }),
                c,
            );
            wrap_row(item, None, None, theme.primary)
        }
        SidebarRow::ArchiveNotebook { row_key, object_id, title, count } => {
            let active = matches!(c.active_nav, SidebarNav::ArchiveNotebook(id) if id == object_id);
            let (nb_id, nb_ctx) = (object_id.clone(), object_id.clone());
            let (ve_clk, ve_ctx) = (c.view_entity.clone(), c.view_entity.clone());
            let (f_sel, f_ctx) = (c.sel_nav.clone(), c.ctx_cb.clone());
            let item = attach_clear_hover(
                nav_row(
                    ("nav-arch", *row_key),
                    title.clone(),
                    "icons/archive.svg",
                    Some(count.clone()),
                    active,
                    0,
                    NavRowStyle::default(),
                    theme,
                    move |_, _, cx: &mut App| ve_clk.update(cx, |this, cx| f_sel(this, SidebarNav::ArchiveNotebook(nb_id.clone()), cx)),
                )
                .on_mouse_down(MouseButton::Right, move |ev: &MouseDownEvent, _, cx: &mut App| {
                    ve_ctx.update(cx, |this, cx| f_ctx(this, SidebarContextTarget::Notebook(nb_ctx.clone()), ev, cx));
                }),
                c,
            );
            wrap_row(item, None, None, theme.primary)
        }
        SidebarRow::JoinedOwner { row_key, owner, label, count } => {
            let active = matches!(c.active_nav, SidebarNav::JoinedOwner(o) if o == owner.as_ref());
            let (own, ve, f_sel) = (owner.clone(), c.view_entity.clone(), c.sel_nav.clone());
            let item = attach_clear_hover(
                nav_row(
                    ("nav-joined", *row_key),
                    label.clone(),
                    "icons/share.svg",
                    Some(count.clone()),
                    active,
                    0,
                    NavRowStyle::default(),
                    theme,
                    move |_, _, cx: &mut App| ve.update(cx, |this, cx| f_sel(this, SidebarNav::JoinedOwner(own.to_string()), cx)),
                ),
                c,
            );
            wrap_row(item, None, None, theme.primary)
        }
        SidebarRow::TagsHeader { label, count, collapsed } => {
            let (ve_tog, ve_add, f_tog, f_add) = (
                c.view_entity.clone(),
                c.view_entity.clone(),
                c.tog_tags_section.clone(),
                c.new_cb.clone(),
            );
            let chev = if *collapsed { "icons/chevron-right.svg" } else { "icons/chevron-down.svg" };
            let tip = if *collapsed {
                c.locale.pick("Expand tags", "展开标签")
            } else {
                c.locale.pick("Collapse tags", "折叠标签")
            };
            let hover_bg = theme.sidebar_hover;
            let mut right = div().flex().items_center().gap_1().flex_none();
            if let Some(pill) = count_pill(count.clone(), false, false, theme) {
                right = right.child(pill);
            }
            right = right.child(section_header_add_btn(
                "sidebar-add-tag",
                theme,
                move |_, _, cx: &mut App| {
                    cx.stop_propagation();
                    ve_add.update(cx, |this, cx| f_add(this, NewItemKind::Tag, cx));
                },
            ));
            let row = div()
                .id("nav-sec-tags")
                .w_full()
                .h(px(28.0))
                .px_2()
                .rounded(px(8.0))
                .flex()
                .items_center()
                .justify_between()
                .gap_1()
                .cursor_pointer()
                .tooltip(hint(tip))
                .hover(move |s| s.bg(hover_bg))
                .active(|s| s.bg(theme.sidebar_active))
                .on_click(move |_, _, cx: &mut App| {
                    ve_tog.update(cx, |this, cx| f_tog(this, cx));
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .w(px(18.0))
                                .h(px(18.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_none()
                                .child(svg_icon(chev, 13.0, theme.muted)),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.muted)
                                .child(label.clone()),
                        ),
                )
                .child(right);
            attach_clear_hover(
                div()
                    .w_full()
                    .h(px(SIDEBAR_ROW_HEIGHT))
                    .px_2()
                    .pt_2()
                    .flex()
                    .items_center()
                    .child(row),
                c,
            )
            .into_any_element()
        }
        SidebarRow::Tag { row_key, full_path, label, count, indent, has_children, collapsed } => {
            let active = matches!(c.active_nav, SidebarNav::Tag(t) if t == full_path.as_ref());
            let (t_nav, t_tog, t_tog_btn, t_ctx, t_drop) = (
                full_path.clone(),
                full_path.clone(),
                full_path.clone(),
                full_path.clone(),
                full_path.clone(),
            );
            let (ve_clk, ve_tog, ve_ctx, ve_drop) = (
                c.view_entity.clone(),
                c.view_entity.clone(),
                c.view_entity.clone(),
                c.view_entity.clone(),
            );
            let (f_sel, f_tog, f_tog_btn, f_ctx, f_drop) = (
                c.sel_nav.clone(),
                c.tog_tag.clone(),
                c.tog_tag.clone(),
                c.ctx_cb.clone(),
                c.drop_tag.clone(),
            );
            let (primary_soft, primary) = (theme.primary_soft, theme.primary);
            let left_pad = (8.0 + (*indent as f32 * 16.0)).min(56.0);
            let icon_color = if active { theme.primary } else { theme.text_secondary };
            let text_color = if active { theme.primary } else { theme.text };
            let hover_bg = if active { theme.sidebar_active } else { theme.sidebar_hover };
            let is_parent = *has_children;
            let chev_slot = if is_parent {
                let chev = if *collapsed { "icons/chevron-right.svg" } else { "icons/chevron-down.svg" };
                let tip = if *collapsed {
                    c.locale.pick("Expand subtags", "展开子标签")
                } else {
                    c.locale.pick("Collapse subtags", "折叠子标签")
                };
                div()
                    .id(("nav-tag-chev", *row_key))
                    .w(px(18.0))
                    .h(px(18.0))
                    .rounded(px(5.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_none()
                    .tooltip(hint(tip))
                    .hover(|s| s.bg(theme.control_hover_bg))
                    .on_click(move |_, _, cx: &mut App| {
                        cx.stop_propagation();
                        ve_tog.update(cx, |this, cx| f_tog_btn(this, t_tog_btn.to_string(), cx));
                    })
                    .child(svg_icon(chev, 12.5, theme.muted))
                    .into_any_element()
            } else {
                div().w(px(18.0)).h(px(18.0)).flex_none().into_any_element()
            };
            let mut tag_row = div()
                .id(("nav-tag", *row_key))
                .w_full()
                .h(px(34.0))
                .pl(px(left_pad))
                .pr_3()
                .rounded(px(8.0))
                .tooltip(hint(label.clone()))
                .tooltip_show_delay(std::time::Duration::from_millis(750))
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .cursor_pointer()
                .bg(if active { theme.sidebar_active } else { gpui::transparent_black() })
                .hover(move |s| s.bg(hover_bg))
                .active(|s| s.bg(theme.sidebar_active))
                .on_click(move |ev: &ClickEvent, _, cx: &mut App| {
                    if is_parent && ev.click_count() >= 2 {
                        ve_clk.update(cx, |this, cx| f_tog(this, t_tog.to_string(), cx));
                    } else {
                        ve_clk.update(cx, |this, cx| f_sel(this, SidebarNav::Tag(t_nav.to_string()), cx));
                    }
                })
                .on_mouse_down(MouseButton::Right, move |ev: &MouseDownEvent, _, cx: &mut App| {
                    ve_ctx.update(cx, |this, cx| f_ctx(this, SidebarContextTarget::Tag(t_ctx.to_string()), ev, cx));
                })
                .can_drop(|payload, _, _| {
                    payload
                        .downcast_ref::<DraggedNoteIds>()
                        .is_some_and(|notes| !notes.is_empty())
                })
                .drag_over::<DraggedNoteIds>(move |style, _, _, _| {
                    style.bg(primary_soft).border_1().border_color(primary)
                })
                .on_drop(move |payload: &DraggedNoteIds, _, cx: &mut App| {
                    ve_drop.update(cx, |this, cx| f_drop(this, payload, t_drop.to_string(), cx));
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .min_w_0()
                        .flex_1()
                        .child(chev_slot)
                        .child(svg_icon("icons/tag.svg", 16.0, icon_color))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .pl_1()
                                .text_size(px(14.0))
                                .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                                .text_color(text_color)
                                .child(label.clone()),
                        ),
                );
            if let Some(pill) = count.clone().and_then(|n| count_pill(n, active, false, theme)) {
                tag_row = tag_row.child(pill);
            }
            let item = attach_clear_hover(tag_row, c);
            wrap_row(item, None, None, theme.primary)
        }
        SidebarRow::RecycleBin { label, count } => {
            let active = *c.active_nav == SidebarNav::RecycleBin;
            let (ve_clk, ve_drop) = (c.view_entity.clone(), c.view_entity.clone());
            let (f_sel, f_drop) = (c.sel_nav.clone(), c.drop_trash.clone());
            let (danger_soft, danger) = (theme.danger_soft, theme.danger);
            let item = attach_clear_hover(
                nav_row(
                    "nav-recycle-bin",
                    label.clone(),
                    "icons/trash.svg",
                    Some(count.clone()),
                    active,
                    0,
                    NavRowStyle {
                        icon_tint: active.then_some(theme.danger),
                        ..Default::default()
                    },
                    theme,
                    move |_, _, cx: &mut App| ve_clk.update(cx, |this, cx| f_sel(this, SidebarNav::RecycleBin, cx)),
                )
                .can_drop(|payload, _, _| {
                    payload
                        .downcast_ref::<DraggedNoteIds>()
                        .is_some_and(|notes| !notes.is_empty())
                })
                .drag_over::<DraggedNoteIds>(move |style, _, _, _| {
                    style.bg(danger_soft).border_1().border_color(danger)
                })
                .on_drop(move |payload: &DraggedNoteIds, _, cx: &mut App| {
                    ve_drop.update(cx, |this, cx| f_drop(this, payload, cx));
                }),
                c,
            );
            wrap_row(item, Some(theme.divider), None, theme.primary)
        }
    }
}
