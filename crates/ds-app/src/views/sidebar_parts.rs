//! Sidebar helper subcomponents: 60px icon rail, section headers, drag payloads, and nav rows.

use crate::i18n_ui::{UiLocale, UiLocaleExt, tr};
use crate::sidebar_tree::SIDEBAR_ROW_HEIGHT;
use crate::state::{AppState, SidebarNav};
use crate::theme::DsTheme;
use crate::views::widgets::{hint, svg_icon, tabular_numerals, tool_button};
use ds_types::id::ObjectId;
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, ClickEvent, Context, Div, ElementId, FontWeight, Hsla,
    InteractiveElement, IntoElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, px,
};
use std::sync::Arc;

/// Drag payload emitted when dragging selected note(s) from the note list onto sidebar targets.
#[derive(Clone, Debug)]
pub enum DraggedNoteIds {
    Single(ObjectId),
    Batch(Arc<Vec<ObjectId>>),
}

impl DraggedNoteIds {
    /// Returns the dragged note IDs as a slice regardless of single/batch representation.
    #[must_use]
    pub fn as_slice(&self) -> &[ObjectId] {
        match self {
            Self::Single(id) => std::slice::from_ref(id),
            Self::Batch(ids) => ids.as_slice(),
        }
    }

    /// Number of dragged notes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.as_slice().len()
    }

    /// Returns `true` when the payload contains no note IDs.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.as_slice().is_empty()
    }
}

/// Drag payload emitted when dragging a notebook across stacks or notebook order slots.
#[derive(Clone, Debug)]
pub struct DraggedNotebookId {
    pub id: ObjectId,
    pub title: SharedString,
}

/// Drag payload emitted when dragging a notebook stack to reorder stacks in the sidebar.
#[derive(Clone, Debug)]
pub struct DraggedStackName(pub String);

/// Visual drop target indicator tracked while dragging notebooks or stacks in the sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SidebarDropIndicator {
    Notebook { target_id: ObjectId, after: bool },
    StackReorder { target_stack: String, after: bool },
    StackGroup(String),
    UnstackedHeader,
}

fn render_sidebar_drag_pill(icon_path: &'static str, label: &str, theme: &DsTheme) -> Div {
    div()
        .px_2p5()
        .py_1p5()
        .max_w(px(220.0))
        .rounded(px(8.0))
        .bg(theme.primary)
        .text_color(theme.primary_fg)
        .text_size(px(13.0))
        .font_weight(FontWeight::SEMIBOLD)
        .shadow(theme.card_shadow())
        .flex()
        .items_center()
        .gap_1p5()
        .child(svg_icon(icon_path, 14.0, theme.primary_fg))
        .child(div().min_w_0().truncate().child(label.to_owned()))
}

/// Renders a dragged preview pill while dragging a notebook.
pub fn render_notebook_drag_preview(title: &str, theme: &DsTheme) -> Div {
    render_sidebar_drag_pill("icons/notebook.svg", title, theme)
}

/// Renders a dragged preview pill while dragging a notebook stack.
pub fn render_stack_drag_preview(name: &str, theme: &DsTheme) -> Div {
    render_sidebar_drag_pill("icons/stack.svg", name, theme)
}

/// Renders a dragged preview pill while dragging notes.
pub fn render_drag_preview(count: usize, locale: UiLocale, theme: &DsTheme) -> Div {
    let label = if locale.is_cjk_zh() {
        format!("移动 {count} 篇笔记")
    } else if count == 1 {
        "Move 1 note".to_owned()
    } else {
        format!("Move {count} notes")
    };
    div()
        .px_3()
        .py_1p5()
        .rounded(px(8.0))
        .bg(theme.primary)
        .text_color(theme.primary_fg)
        .text_size(px(13.0))
        .font_weight(FontWeight::SEMIBOLD)
        .shadow(theme.card_shadow())
        .child(label)
}

/// Renders the compact icon rail when the sidebar is collapsed.
pub fn render_icon_rail<T: 'static>(
    state: &AppState,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_select_nav: impl Fn(&mut T, SidebarNav, &mut Context<T>) + Clone + 'static,
    on_toggle_collapse: impl Fn(&mut T, &ClickEvent, &mut gpui::Window, &mut Context<T>) + 'static,
) -> AnyElement {
    let loc = state.locale;
    let items = [
        ("rail-fav", "icons/star.svg", tr(loc, "favorites"), SidebarNav::Favorites),
        ("rail-todo", "icons/todo.svg", tr(loc, "all_tasks"), SidebarNav::TodoAll),
        ("rail-all", "icons/note.svg", tr(loc, "all_notes"), SidebarNav::AllNotes),
        ("rail-shared", "icons/share.svg", tr(loc, "shared_notes"), SidebarNav::SharedNotes),
        ("rail-trash", "icons/trash.svg", tr(loc, "recycle_bin"), SidebarNav::RecycleBin),
    ];
    let mut col = div()
        .size_full()
        .py_2()
        .flex()
        .flex_col()
        .items_center()
        .gap_1();

    for (id, icon, label, nav) in items {
        let active = state.nav == nav;
        let cb = on_select_nav.clone();
        col = col.child(
            tool_button(id, label, active, theme)
                .size(px(36.0))
                .on_click(cx.listener(move |this, _, _, cx| cb(this, nav.clone(), cx)))
                .child(svg_icon(icon, 16.0, if active { theme.primary } else { theme.text_secondary })),
        );
    }

    col.child(div().flex_1())
        .child(
            tool_button("sidebar-expand-btn", loc.pick("Expand sidebar", "展开侧栏"), false, theme)
                .on_click(cx.listener(on_toggle_collapse))
                .child(svg_icon("icons/chevrons-right.svg", 16.0, theme.text_secondary)),
        )
        .into_any_element()
}

/// Optional semantic styling overrides for [`nav_row`].
#[derive(Clone, Copy, Debug, Default)]
pub struct NavRowStyle {
    pub icon_tint: Option<Hsla>,
    pub badge_danger: bool,
    pub preset_star: bool,
}

/// Keep ordinary counts quiet and reserve a tinted badge for overdue tasks.
pub fn count_pill(count: SharedString, active: bool, danger: bool, theme: &DsTheme) -> Option<Div> {
    if count.as_ref() == "0" {
        return None;
    }
    let fg = if danger { theme.danger } else if active { theme.primary } else { theme.muted };
    Some(
        div()
            .flex_none()
            .when(danger, |el| el.px_1p5().rounded(px(6.0)).bg(theme.danger_soft))
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .font_features(tabular_numerals())
            .text_color(fg)
            .child(count),
    )
}

/// The extra space above the label separates adjacent navigation groups.
pub fn section_header(
    id: &'static str,
    title: impl Into<SharedString>,
    theme: &DsTheme,
) -> Stateful<Div> {
    div()
        .id(id)
        .w_full()
        .h(px(SIDEBAR_ROW_HEIGHT))
        .px_5()
        .pt_2()
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted)
                .child(title.into()),
        )
}

/// Renders a compact `+` quick-create button aligned inside a section header.
pub fn section_header_add_btn(
    id: &'static str,
    theme: &DsTheme,
    on_click: impl Fn(&ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let hover_bg = theme.sidebar_hover;
    div()
        .id(id)
        .w(px(24.0))
        .h(px(24.0))
        .rounded(px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(on_click)
        .child(svg_icon("icons/plus.svg", 14.5, theme.muted))
}

#[allow(clippy::too_many_arguments)]
pub fn nav_row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon_path: &'static str,
    count: Option<SharedString>,
    active: bool,
    indent: usize,
    style: NavRowStyle,
    theme: &DsTheme,
    on_click: impl Fn(&ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let left_pad = 12.0 + (indent as f32 * 16.0).min(56.0);
    let label = label.into();
    let icon_color = style.icon_tint.unwrap_or(if active {
        theme.primary
    } else {
        theme.text_secondary
    });
    let text_color = if active { theme.primary } else { theme.text };
    let hover_bg = if active {
        theme.sidebar_active
    } else {
        theme.sidebar_hover
    };

    let mut row = div()
        .id(id)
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
        .bg(if active {
            theme.sidebar_active
        } else {
            gpui::transparent_black()
        })
        .hover(move |s| s.bg(hover_bg))
        .on_click(on_click)
        .active(|s| s.bg(theme.sidebar_active))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .flex_1()
                .child(svg_icon(icon_path, 16.0, icon_color))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(14.0))
                                .font_weight(if active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(text_color)
                                .child(label),
                        )
                        .when(style.preset_star, |el| {
                            el.child(svg_icon("icons/star.svg", 12.5, theme.warning))
                        }),
                ),
        );

    if let Some(pill) = count.and_then(|n| count_pill(n, active, style.badge_danger, theme)) {
        row = row.child(pill);
    }
    row
}
