//! Note list subcomponents: Advanced Search (with date/notebook filters), Sort menu,
//! virtualized Snippet rows, and Card tiles.

use crate::i18n_ui::{UiLocale, UiLocaleExt, tr};
use crate::note_list_cache::{CachedNoteListItem, SNIPPET_ROW_HEIGHT, TITLE_ROW_HEIGHT};
use crate::state::{AppState, NoteListMode};
use crate::theme::DsTheme;
use crate::views::note_list::NoteListUiState;
use crate::views::note_list_virtual::{CachedNoteText, NoteTextLayoutCache};
use crate::views::sidebar_parts::{DraggedNoteIds, render_drag_preview};
use crate::views::widgets::{hint, svg_icon, tabular_numerals, toggle_switch, ui_button};
use ds_types::id::ObjectId;
use ds_types::models::{NoteSortBy, SortDirection};
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, ClickEvent, Context, Div, FontWeight,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use std::sync::Arc;

struct DragPreviewView {
    count: usize,
    locale: UiLocale,
    theme: DsTheme,
}

impl gpui::Render for DragPreviewView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        render_drag_preview(self.count, self.locale, &self.theme)
    }
}

/// Renders the view-mode selector popover (`Snippet`, `Titles only`, `Card`).
pub fn render_view_mode_popover<T: 'static>(
    state: &AppState,
    list_width: f32,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_set_mode: impl Fn(&mut T, NoteListMode, &mut Context<T>) + Clone + 'static,
) -> AnyElement {
    let locale = state.locale;
    let mode_options = [
        (
            "view-mode-snippet",
            "icons/list.svg",
            tr(locale, "snippet_mode"),
            NoteListMode::Snippet,
        ),
        (
            "view-mode-title",
            "icons/list-compact.svg",
            tr(locale, "title_mode"),
            NoteListMode::Title,
        ),
        (
            "view-mode-card",
            "icons/grid.svg",
            tr(locale, "card_mode"),
            NoteListMode::Card,
        ),
    ];
    let mut menu = div()
        .id("view-mode-popover")
        .absolute()
        .top(px(50.0))
        .occlude()
        .right(px(8.0))
        .w(px((list_width - 16.0).clamp(140.0, 176.0)))
        .p_1p5()
        .rounded(px(9.0))
        .bg(theme.modal_bg)
        .border_1()
        .border_color(theme.border)
        .shadow(theme.modal_shadow())
        .flex()
        .flex_col()
        .gap_0p5()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
    for (id, icon, label, mode) in mode_options {
        let active = state.list_mode == mode;
        let fg = if active { theme.primary } else { theme.text };
        menu = menu.child(
            div()
                .id(id)
                .px_2p5()
                .py_2()
                .rounded(px(6.0))
                .cursor_pointer()
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(13.5))
                .text_color(fg)
                .bg(if active {
                    theme.primary_soft
                } else {
                    gpui::transparent_black()
                })
                .hover(|s| s.bg(theme.control_hover_bg))
                .on_click(cx.listener({
                    let cb = on_set_mode.clone();
                    move |this, _, _, cx| cb(this, mode, cx)
                }))
                .child(svg_icon(
                    icon,
                    14.0,
                    if active {
                        theme.primary
                    } else {
                        theme.text_secondary
                    },
                ))
                .child(div().flex_1().min_w_0().truncate().child(label))
                .when(active, |el| el.child(svg_icon("icons/check.svg", 12.0, theme.primary))),
        );
    }
    menu.into_any_element()
}

pub fn render_sort_popover<T: 'static>(
    state: &AppState,
    list_width: f32,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_set_sort: impl Fn(&mut T, NoteSortBy, SortDirection, &mut Context<T>) + Clone + 'static,
    on_toggle_subtags: impl Fn(&mut T, &ClickEvent, &mut Window, &mut Context<T>) + 'static,
) -> AnyElement {
    let locale = state.locale;
    let sort_options = [
        ("sort-mtime-desc", locale.pick("Modified (Newest)", "按修改时间 (最新)"), NoteSortBy::Mtime, SortDirection::Desc),
        ("sort-mtime-asc", locale.pick("Modified (Oldest)", "按修改时间 (最早)"), NoteSortBy::Mtime, SortDirection::Asc),
        ("sort-ctime-desc", locale.pick("Created (Newest)", "按创建时间 (最新)"), NoteSortBy::Ctime, SortDirection::Desc),
        ("sort-ctime-asc", locale.pick("Created (Oldest)", "按创建时间 (最早)"), NoteSortBy::Ctime, SortDirection::Asc),
        ("sort-title-asc", locale.pick("Title (A to Z)", "按标题 (A → Z)"), NoteSortBy::Title, SortDirection::Asc),
        ("sort-title-desc", locale.pick("Title (Z to A)", "按标题 (Z → A)"), NoteSortBy::Title, SortDirection::Desc),
    ];
    let mut menu = div()
        .id("sort-dropdown-popover")
        .absolute()
        .top(px(50.0))
        .occlude()
        .right(px(8.0))
        .w(px((list_width - 16.0).clamp(144.0, 220.0)))
        .p_1p5()
        .rounded(px(9.0))
        .bg(theme.modal_bg)
        .border_1()
        .border_color(theme.border)
        .shadow(theme.modal_shadow())
        .flex()
        .flex_col()
        .gap_0p5()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
    for (id, label, by, dir) in sort_options {
        let active = state.sort_by == by && state.sort_dir == dir;
        menu = menu.child(
            div()
                .id(id)
                .px_2p5()
                .py_2()
                .rounded(px(6.0))
                .cursor_pointer()
                .text_size(px(13.5))
                .text_color(if active { theme.primary } else { theme.text })
                .bg(if active { theme.primary_soft } else { gpui::transparent_black() })
                .hover(|s| s.bg(theme.control_hover_bg))
                .on_click(cx.listener({
                    let cb = on_set_sort.clone();
                    move |this, _, _, cx| cb(this, by, dir, cx)
                }))
                .child(div().min_w_0().truncate().child(label)),
        );
    }
    menu.child(
        div()
            .id("sort-subtags-toggle")
            .mt_1()
            .pt_1()
            .border_t_1()
            .border_color(theme.divider)
            .px_2p5()
            .py_1p5()
            .flex()
            .items_center()
            .justify_between()
            .cursor_pointer()
            .text_size(px(13.0))
            .text_color(theme.text_secondary)
            .on_click(cx.listener(on_toggle_subtags))
            .child(tr(locale, "include_subtags"))
            .when(state.include_subtags, |el| {
                el.child(svg_icon("icons/check.svg", 12.0, theme.primary))
            }),
    )
    .into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub fn render_advanced_search_panel<T: 'static>(
    state: &AppState,
    ui: &NoteListUiState,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_apply: impl Fn(&mut T, &mut Context<T>) + 'static,
    on_clear: impl Fn(&mut T, &mut Context<T>) + 'static,
    on_select_nb: impl Fn(&mut T, Option<ObjectId>, &mut Context<T>) + Clone + 'static,
    on_toggle_intersect: impl Fn(&mut T, &ClickEvent, &mut Window, &mut Context<T>) + 'static,
    on_toggle_archive: impl Fn(&mut T, &ClickEvent, &mut Window, &mut Context<T>) + 'static,
    on_save_smart: impl Fn(&mut T, &ClickEvent, &mut Window, &mut Context<T>) + 'static,
) -> AnyElement {
    let locale = state.locale;
    let mut nb_pills = div().flex().flex_wrap().gap_1().child(
        ui_button("adv-nb-all", locale.pick("All NBs", "全部笔记本"), ui.adv_notebook_id.is_none(), theme)
            .on_click(cx.listener({
                let cb = on_select_nb.clone();
                move |this, _, _, cx| cb(this, None, cx)
            })),
    );
    for (i, nb) in state.notebooks.iter().take(6).enumerate() {
        let id = nb.object_id.clone();
        let active = ui.adv_notebook_id.as_ref() == Some(&id);
        nb_pills = nb_pills.child(
            ui_button(("adv-nb", i), nb.title.clone(), active, theme).on_click(cx.listener({
                let cb = on_select_nb.clone();
                move |this, _, _, cx| cb(this, Some(id.clone()), cx)
            })),
        );
    }

    div()
        .id("advanced-search-panel")
        .flex_none()
        .max_h(gpui::relative(0.75))
        .bg(theme.sidebar_bg)
        .border_b_1()
        .border_color(theme.border)
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(
            div()
                .flex_none()
                .px_3()
                .pt_3()
                .pb_2()
                .border_b_1()
                .border_color(theme.divider)
                .text_size(px(13.0))
                .font_weight(FontWeight::BOLD)
                .text_color(theme.primary)
                .child(locale.pick("Advanced Search", "高级筛选")),
        )
        .child(
            div()
                .id("advanced-search-fields")
                .min_h_0()
                .flex_shrink(1.0)
                .overflow_y_scroll()
                .px_3()
                .pt_2()
                .pb_2()
                .flex()
                .flex_col()
                .gap_2()
                .child(ui.adv_title_input.clone())
                .child(ui.adv_tags_input.clone())
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_1p5()
                        .child(div().flex_1().min_w(px(160.0)).child(ui.adv_date_from_input.clone()))
                        .child(div().flex_1().min_w(px(160.0)).child(ui.adv_date_to_input.clone())),
                )
                .child(nb_pills)
                .child(adv_toggle_row("adv-intersect-row", locale.pick("Intersect tags (AND)", "标签交集 (AND)"), state.search_query.intersect_tags, theme).on_click(cx.listener(on_toggle_intersect)))
                .child(adv_toggle_row("adv-archive-row", locale.pick("Include Archive Notebooks", "包含归档笔记本"), state.search_query.include_archive, theme).on_click(cx.listener(on_toggle_archive)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .flex_wrap()
                        .child(div().flex_1().min_w(px(168.0)).child(ui.smart_name_input.clone()))
                        .child(ui_button("adv-save-smart-btn", locale.pick("Save Smart", "存为智能笔记本"), false, theme).on_click(cx.listener(on_save_smart))),
                ),
        )
        .child(
            div()
                .flex_none()
                .px_3()
                .py_2()
                .border_t_1()
                .border_color(theme.divider)
                .bg(theme.sidebar_bg)
                .flex()
                .items_center()
                .gap_2()
                .child(
                    ui_button("adv-apply-btn", locale.pick("Apply Filter", "应用筛选"), true, theme)
                        .on_click(cx.listener(move |this, _, _, cx| on_apply(this, cx))),
                )
                .child(
                    ui_button("adv-clear-btn", locale.pick("Clear Filters", "清除筛选"), false, theme)
                        .on_click(cx.listener(move |this, _, _, cx| on_clear(this, cx))),
                ),
        )
        .into_any_element()
}

fn selection_checkbox(checked: bool, theme: &DsTheme) -> Div {
    div()
        .size(px(16.0))
        .flex_none()
        .rounded(px(4.0))
        .border_1()
        .border_color(if checked { theme.primary } else { theme.control_border })
        .bg(if checked { theme.primary } else { theme.card_bg })
        .flex()
        .items_center()
        .justify_center()
        .when(checked, |el| el.child(svg_icon("icons/check.svg", 11.0, theme.primary_fg)))
}

const SLOT_TITLE: u64 = 0;
const SLOT_PREVIEW: u64 = 1;
const SLOT_TAG: u64 = 2;

#[allow(clippy::too_many_arguments)]
pub fn render_note_card(
    card_idx: usize,
    item: &CachedNoteListItem,
    selected: bool,
    selection_mode: bool,
    selected_ids: &Arc<Vec<ObjectId>>,
    list_revision: u64,
    list_width: f32,
    cols: usize,
    text_cache: &NoteTextLayoutCache,
    locale: UiLocale,
    theme: &DsTheme,
    _cx: &mut App,
    on_select: impl Fn(ObjectId, bool, bool, &mut App) + 'static,
    on_context: impl Fn(ObjectId, &MouseDownEvent, &mut App) + 'static,
) -> AnyElement {
    let note_id = item.object_id.clone();
    let cols_f = cols.max(1) as f32;
    let card_inner_w =
        (((list_width - 16.0 - (cols.saturating_sub(1) as f32) * 8.0) / cols_f) - 26.0).max(16.0);

    attach_note_interactions(
        style_card_surface(
            div()
                .id(("note-card", card_idx))
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_hidden()
                .p_3(),
            selected,
            theme,
        )
        .flex()
        .flex_col()
        .gap_2(),
        note_id,
        selected,
        selection_mode,
        selected_ids,
        locale,
        theme,
        on_select,
        on_context,
    )
    .child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .when(selection_mode, |el| el.child(selection_checkbox(selected, theme)))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_features(tabular_numerals())
                            .text_color(theme.muted_subtle)
                            .child(item.mtime_date.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .when_some(item.attachment_count_label.clone(), |el, count| {
                        el.child(attachment_chip(count, theme))
                    })
                    .when(item.encrypt, |el| el.child(svg_icon("icons/lock.svg", 13.0, theme.warning))),
            ),
    )
    .child(note_title_el(
        card_idx,
        item,
        selected,
        list_revision,
        card_inner_w,
        text_cache,
        theme,
    ))
    .child(note_preview_el(
        card_idx,
        item,
        list_revision,
        text_cache,
        locale,
        theme,
    ))
    .into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub fn render_note_snippet(
    row_idx: usize,
    item: &CachedNoteListItem,
    selected: bool,
    selection_mode: bool,
    selected_ids: &Arc<Vec<ObjectId>>,
    list_revision: u64,
    list_width: f32,
    text_cache: &NoteTextLayoutCache,
    locale: UiLocale,
    theme: &DsTheme,
    _cx: &mut App,
    on_select: impl Fn(ObjectId, bool, bool, &mut App) + 'static,
    on_context: impl Fn(ObjectId, &MouseDownEvent, &mut App) + 'static,
) -> AnyElement {
    let note_id = item.object_id.clone();
    let title_avail_w = (list_width
        - 43.0
        - if selection_mode { 24.0 } else { 0.0 }
        - if item.encrypt { 22.0 } else { 0.0 })
    .max(16.0);

    let mut meta = div()
        .h(px(16.0))
        .flex_none()
        .flex()
        .items_center()
        .gap_2()
        .text_size(px(12.0))
        .line_height(px(16.0))
        .text_color(theme.muted)
        .child(
            div()
                .flex_none()
                .font_features(tabular_numerals())
                .child(item.sort_date.clone()),
        );
    if let Some(tag) = item.first_tag.clone() {
        let tag_slot = ((row_idx as u64) << 2) | SLOT_TAG;
        meta = meta.child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .gap_1()
                .items_center()
                .child(svg_icon("icons/tag.svg", 12.0, theme.muted))
                .child(
                    div().flex_1().min_w_0().child(CachedNoteText::new(
                        text_cache.clone(),
                        list_revision,
                        tag_slot,
                        tag,
                        12.0,
                        16.0,
                        FontWeight::NORMAL,
                        theme.muted,
                        1,
                    )),
                ),
        );
    } else {
        meta = meta.child(div().flex_1());
    }
    let selected_border = {
        let mut b = theme.primary_border;
        b.a = b.a.min(0.65);
        b
    };
    let card = attach_note_interactions(
        div()
            .id(("note-snippet", row_idx))
            .size_full()
            .flex()
            .flex_col()
            .justify_center()
            .px_3()
            .gap_1()
            .rounded(px(8.0))
            .border_1()
            .border_color(if selected {
                selected_border
            } else {
                gpui::transparent_black()
            })
            .when(selected, |el| el.bg(theme.selected_bg))
            .when(!selected, |el| el.hover(|s| s.bg(theme.card_hover_bg))),
        note_id,
        selected,
        selection_mode,
        selected_ids,
        locale,
        theme,
        on_select,
        on_context,
    )
    .child(
        div()
            .flex()
            .h(px(22.0))
            .flex_none()
            .items_center()
            .gap_2()
            .when(selection_mode, |el| el.child(selection_checkbox(selected, theme)))
            .child(div().flex_1().min_w_0().child(note_title_el(
                row_idx,
                item,
                selected,
                list_revision,
                title_avail_w,
                text_cache,
                theme,
            )))
            .when(item.encrypt, |el| el.child(svg_icon("icons/lock.svg", 14.0, theme.warning))),
    )
    .child(note_preview_el(
        row_idx,
        item,
        list_revision,
        text_cache,
        locale,
        theme,
    ))
    .child(
        meta.when_some(item.attachment_count_label.clone(), |el, count| {
            el.child(attachment_chip(count, theme))
        }),
    );

    div()
        .w_full()
        .h(px(SNIPPET_ROW_HEIGHT))
        .flex()
        .flex_col()
        .child(div().flex_1().min_h_0().px_2().py_1().child(card))
        .child(
            div()
                .flex_none()
                .h(px(1.0))
                .mx(px(20.0))
                .when(!selected, |el| el.bg(theme.divider)),
        )
        .into_any_element()
}

/// Renders a compact single-line Title-only row (`TITLE_ROW_HEIGHT`) for narrow list widths.
#[allow(clippy::too_many_arguments)]
pub fn render_note_title_row(
    row_idx: usize,
    item: &CachedNoteListItem,
    selected: bool,
    selection_mode: bool,
    selected_ids: &Arc<Vec<ObjectId>>,
    list_revision: u64,
    list_width: f32,
    text_cache: &NoteTextLayoutCache,
    locale: UiLocale,
    theme: &DsTheme,
    _cx: &mut App,
    on_select: impl Fn(ObjectId, bool, bool, &mut App) + 'static,
    on_context: impl Fn(ObjectId, &MouseDownEvent, &mut App) + 'static,
) -> AnyElement {
    let note_id = item.object_id.clone();
    let mut selected_border = theme.primary_border;
    selected_border.a = selected_border.a.min(0.65);
    let title = item.title.clone();
    let title_avail_w =
        (list_width - 35.0 - if selection_mode { 24.0 } else { 0.0 }).max(16.0);
    let title_slot = ((row_idx as u64) << 2) | SLOT_TITLE;
    let weight = if selected {
        FontWeight::SEMIBOLD
    } else {
        FontWeight::MEDIUM
    };
    let color = if selected { theme.primary } else { theme.text };
    let needs_tooltip =
        title_needs_tooltip(item, list_revision, title_slot, title_avail_w, 13.5, weight, text_cache);
    let title_text = CachedNoteText::new(
        text_cache.clone(),
        list_revision,
        title_slot,
        title.clone(),
        13.5,
        20.0,
        weight,
        color,
        1,
    );
    let title_node = if needs_tooltip {
        div()
            .id(("note-title-row-label", row_idx))
            .flex_1()
            .min_w_0()
            .tooltip(hint(title))
            .tooltip_show_delay(std::time::Duration::from_millis(750))
            .child(title_text)
            .into_any_element()
    } else {
        div().flex_1().min_w_0().child(title_text).into_any_element()
    };

    let row_card = attach_note_interactions(
        div()
            .id(("note-title-row", row_idx))
            .size_full()
            .flex()
            .items_center()
            .gap_2()
            .px_2p5()
            .rounded(px(6.0))
            .border_1()
            .border_color(if selected {
                selected_border
            } else {
                gpui::transparent_black()
            })
            .when(selected, |el| el.bg(theme.selected_bg))
            .when(!selected, |el| el.hover(|s| s.bg(theme.card_hover_bg))),
        note_id,
        selected,
        selection_mode,
        selected_ids,
        locale,
        theme,
        on_select,
        on_context,
    )
    .when(selection_mode, |el| el.child(selection_checkbox(selected, theme)))
    .child(title_node);

    div()
        .w_full()
        .h(px(TITLE_ROW_HEIGHT))
        .flex()
        .flex_col()
        .child(div().flex_1().min_h_0().px_1p5().py_0p5().child(row_card))
        .child(
            div()
                .flex_none()
                .h(px(1.0))
                .mx(px(12.0))
                .when(!selected, |el| el.bg(theme.divider)),
        )
        .into_any_element()
}

fn adv_toggle_row(id: &'static str, label: &'static str, checked: bool, theme: &DsTheme) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_between()
        .cursor_pointer()
        .text_size(px(13.5))
        .text_color(theme.text_secondary)
        .child(label)
        .child(toggle_switch(checked, theme))
}

fn style_card_surface<E: Styled + InteractiveElement>(el: E, selected: bool, theme: &DsTheme) -> E {
    let base = el.rounded(px(8.0)).border_1();
    if selected {
        base.bg(theme.selected_bg)
            .border_color(theme.primary_border)
            .shadow(theme.card_shadow())
    } else {
        let (hover_bg, hover_border) = (theme.card_hover_bg, theme.border);
        base.bg(theme.card_bg)
            .border_color(theme.divider)
            .hover(move |s| s.bg(hover_bg).border_color(hover_border))
    }
}

fn title_needs_tooltip(
    item: &CachedNoteListItem,
    list_revision: u64,
    slot_key: u64,
    avail_w: f32,
    font_size: f32,
    weight: FontWeight,
    text_cache: &NoteTextLayoutCache,
) -> bool {
    let width_px = avail_w.round().clamp(1.0, f32::from(u16::MAX)) as u16;
    if let Some(trunc) =
        text_cache.is_truncated(list_revision, slot_key, width_px, font_size, weight)
    {
        return trunc;
    }
    let approx_max_units = ((avail_w / (font_size * 0.52)).floor() as usize).max(8);
    usize::from(item.title_display_units) > approx_max_units
}

#[allow(clippy::too_many_arguments)]
fn note_title_el(
    idx: usize,
    item: &CachedNoteListItem,
    selected: bool,
    list_revision: u64,
    avail_w: f32,
    text_cache: &NoteTextLayoutCache,
    theme: &DsTheme,
) -> AnyElement {
    let title = item.title.clone();
    let slot_key = ((idx as u64) << 2) | SLOT_TITLE;
    let color = if selected { theme.primary } else { theme.text };
    let needs_tooltip = title_needs_tooltip(
        item,
        list_revision,
        slot_key,
        avail_w,
        15.0,
        FontWeight::SEMIBOLD,
        text_cache,
    );
    let text_el = CachedNoteText::new(
        text_cache.clone(),
        list_revision,
        slot_key,
        title.clone(),
        15.0,
        22.0,
        FontWeight::SEMIBOLD,
        color,
        1,
    );
    if needs_tooltip {
        div()
            .id(("note-row-title", idx))
            .w_full()
            .min_w_0()
            .tooltip(hint(title))
            .tooltip_show_delay(std::time::Duration::from_millis(750))
            .child(text_el)
            .into_any_element()
    } else {
        text_el.into_any_element()
    }
}

fn note_preview_el(
    idx: usize,
    item: &CachedNoteListItem,
    list_revision: u64,
    text_cache: &NoteTextLayoutCache,
    locale: UiLocale,
    theme: &DsTheme,
) -> AnyElement {
    const LINE_HEIGHT: f32 = 20.0;
    if item.encrypt {
        return div()
            .min_w_0()
            .w_full()
            .flex_none()
            .h(px(2.0 * LINE_HEIGHT))
            .flex()
            .items_center()
            .gap_1p5()
            .text_size(px(12.5))
            .text_color(theme.muted_subtle)
            .child(svg_icon("icons/lock.svg", 12.0, theme.muted_subtle))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(locale.pick("Encrypted note — click to unlock", "已加密笔记，点击输入密码解锁")),
            )
            .into_any_element();
    }
    let slot_key = ((idx as u64) << 2) | SLOT_PREVIEW;
    CachedNoteText::new(
        text_cache.clone(),
        list_revision,
        slot_key,
        item.preview.clone(),
        13.0,
        LINE_HEIGHT,
        FontWeight::NORMAL,
        theme.text_secondary,
        2,
    )
    .into_any_element()
}

fn attachment_chip(count_label: SharedString, theme: &DsTheme) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap_1()
        .child(svg_icon("icons/attach.svg", 12.0, theme.muted))
        .child(
            div()
                .text_size(px(11.5))
                .font_features(tabular_numerals())
                .text_color(theme.muted)
                .child(count_label),
        )
}

#[allow(clippy::too_many_arguments)]
fn attach_note_interactions<E: InteractiveElement + StatefulInteractiveElement + Styled>(
    el: E,
    note_id: ObjectId,
    selected: bool,
    selection_mode: bool,
    selected_ids: &Arc<Vec<ObjectId>>,
    locale: UiLocale,
    theme: &DsTheme,
    on_select: impl Fn(ObjectId, bool, bool, &mut App) + 'static,
    on_context: impl Fn(ObjectId, &MouseDownEvent, &mut App) + 'static,
) -> E {
    let drag_ids = drag_payload_for(selected, selected_ids, &note_id);
    let count = drag_ids.len();
    let preview_theme = theme.clone();
    // Defer collapsing an active multi-selection until click so dragging any selected note moves the whole batch.
    let defer_collapse = !selection_mode && selected && selected_ids.len() > 1;
    let on_select = std::rc::Rc::new(on_select);
    let on_select_down = on_select.clone();
    let id_down = note_id.clone();
    let id_click = note_id.clone();
    let id_ctx = note_id;

    let mut el = el
        .cursor_pointer()
        .on_drag(drag_ids, move |_, _, _, cx| {
            let t = preview_theme.clone();
            cx.new(|_| DragPreviewView { count, locale, theme: t })
        })
        .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, _, cx| {
            let ctrl = ev.modifiers.control || selection_mode;
            let has_mod = ctrl || ev.modifiers.shift;
            if !defer_collapse || has_mod {
                on_select_down(id_down.clone(), ctrl, ev.modifiers.shift, cx);
            }
        });
    if defer_collapse {
        el = el.on_click(move |ev: &ClickEvent, _, cx| {
            let mods = match ev {
                ClickEvent::Mouse(m) => m.down.modifiers,
                _ => ev.modifiers(),
            };
            if !mods.control && !mods.shift {
                on_select(id_click.clone(), false, false, cx);
            }
        });
    }
    el.on_mouse_down(MouseButton::Right, move |ev: &MouseDownEvent, _, cx| {
        on_context(id_ctx.clone(), ev, cx);
    })
}

fn drag_payload_for(selected: bool, selected_ids: &Arc<Vec<ObjectId>>, hovered_id: &ObjectId) -> DraggedNoteIds {
    if selected && selected_ids.len() > 1 {
        DraggedNoteIds::Batch(Arc::clone(selected_ids))
    } else {
        DraggedNoteIds::Single(hovered_id.clone())
    }
}
