//! Middle Note List pane: Virtualized `uniform_list` Snippet view & Card view,
//! `Shift+Click` range select, sort dropdown with outside-click dismiss, and resize handle.

use crate::ai_i18n::{AiText, ai_t, ai_t_selected_notes_count};
use crate::i18n_ui::{UiLocaleExt, tr};
use crate::note_list_cache::{CARD_GRID_ROW_HEIGHT, CardGridRow};
#[cfg(test)]
use crate::note_list_cache::{build_card_grid_rows, card_columns_for_width};
use crate::state::{AppState, NoteListMode, SidebarNav};
use crate::text_input::TextInput;
use crate::theme::DsTheme;
use crate::views::note_list_parts::{
    render_advanced_search_panel, render_note_card, render_note_snippet, render_note_title_row,
    render_sort_popover, render_view_mode_popover,
};
use crate::views::widgets::{
    ArgCb, ArgRefCb, ClickCb, RcArgRefCb, TwoArgCb, menu_trigger_button, svg_icon,
    tabular_numerals, tool_button,
};
use ds_types::id::ObjectId;
use ds_types::models::{NoteSortBy, SortDirection};
#[cfg(test)]
use ds_types::models::NoteSummary;
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, ListAlignment, ListOffset, ListSizingBehavior, ListState, MouseButton,
    MouseDownEvent, ParentElement, StatefulInteractiveElement, Styled, UniformListScrollHandle,
    Window, div, list, point, px, uniform_list,
};
use std::cell::Cell;
use std::collections::HashSet;
use std::sync::Arc;

/// Local UI state for the note list toolbar, view/sort menus, range select, and advanced search.
pub struct NoteListUiState {
    pub focus_handle: FocusHandle,
    pub view_menu_open: bool,
    pub sort_menu_open: bool,
    pub selection_mode: bool,
    pub anchor_note_id: Option<ObjectId>,
    pub snippet_scroll: UniformListScrollHandle,
    pub title_scroll: UniformListScrollHandle,
    pub card_list_state: ListState,
    pub card_list_version: Cell<u64>,
    pub adv_title_input: Entity<TextInput>,
    pub adv_tags_input: Entity<TextInput>,
    pub adv_date_from_input: Entity<TextInput>,
    pub adv_date_to_input: Entity<TextInput>,
    pub adv_notebook_id: Option<ObjectId>,
    pub smart_name_input: Entity<TextInput>,
}

impl NoteListUiState {
    /// Creates list UI state with IME-enabled [`TextInput`] entities.
    pub fn new(cx: &mut App) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            view_menu_open: false,
            sort_menu_open: false,
            selection_mode: false,
            anchor_note_id: None,
            snippet_scroll: UniformListScrollHandle::new(),
            title_scroll: UniformListScrollHandle::new(),
            card_list_state: ListState::new(0, ListAlignment::Top, px(240.0)),
            card_list_version: Cell::new(0),
            adv_title_input: cx.new(|cx| TextInput::new(cx).with_placeholder("Title contains...")),
            adv_tags_input: cx.new(|cx| TextInput::new(cx).with_placeholder("Tags (comma-separated)...")),
            adv_date_from_input: cx.new(|cx| TextInput::new(cx).with_placeholder("From YYYY-MM-DD")),
            adv_date_to_input: cx.new(|cx| TextInput::new(cx).with_placeholder("To YYYY-MM-DD")),
            adv_notebook_id: None,
            smart_name_input: cx.new(|cx| TextInput::new(cx).with_placeholder("Smart notebook name...")),
        }
    }

    /// Resets Snippet, Title, and Card list scroll offsets to the top after navigation or sort changes.
    pub fn reset_scroll(&self) {
        for handle in [&self.snippet_scroll, &self.title_scroll] {
            let mut state = handle.0.borrow_mut();
            state.deferred_scroll_to_item = None;
            state.base_handle.set_offset(point(px(0.0), px(0.0)));
        }
        self.card_list_state.scroll_to(ListOffset {
            item_ix: 0,
            offset_in_item: px(0.0),
        });
    }
}

#[inline]
fn is_note_selected(
    id: &ObjectId,
    selected_ids: &[ObjectId],
    selected_set: Option<&HashSet<ObjectId>>,
) -> bool {
    if let Some(set) = selected_set {
        set.contains(id)
    } else {
        selected_ids.contains(id)
    }
}

/// Callback bundle for [`render_note_list`].
type SelectNoteCb<T> = Box<dyn Fn(&mut T, ObjectId, bool, bool, &mut Context<T>)>;
type RcSelectNoteCb<T> = std::rc::Rc<dyn Fn(&mut T, ObjectId, bool, bool, &mut Context<T>)>;
type MouseDownCb<T> = Box<dyn Fn(&mut T, &MouseDownEvent, &mut Window, &mut Context<T>)>;
type VoidCb<T> = Box<dyn Fn(&mut T, &mut Context<T>)>;

/// Callback bundle for [`render_note_list`].
pub struct NoteListCallbacks<T: 'static> {
    pub on_select_note: SelectNoteCb<T>,
    pub on_context_note: ArgRefCb<T, ObjectId, MouseDownEvent>,
    pub on_toggle_view_menu: ClickCb<T>,
    pub on_dismiss_view_menu: ClickCb<T>,
    pub on_set_view_mode: ArgCb<T, NoteListMode>,
    pub on_toggle_sort_menu: ClickCb<T>,
    pub on_dismiss_sort_menu: ClickCb<T>,
    pub on_set_sort: TwoArgCb<T, NoteSortBy, SortDirection>,
    pub on_toggle_subtags: ClickCb<T>,
    pub on_empty_trash: ClickCb<T>,
    pub on_apply_adv_search: VoidCb<T>,
    pub on_clear_adv_search: VoidCb<T>,
    pub on_select_adv_notebook: ArgCb<T, Option<ObjectId>>,
    pub on_toggle_intersect_tags: ClickCb<T>,
    pub on_toggle_adv_archive: ClickCb<T>,
    pub on_save_smart: ClickCb<T>,
    pub on_move_selected_notes: ClickCb<T>,
    pub on_ai_synthesize: ClickCb<T>,
    pub on_toggle_selection_mode: ClickCb<T>,
    pub on_select_all_visible: ClickCb<T>,
    pub on_ai_batch_list: ClickCb<T>,
    pub on_ai_batch_selected: ClickCb<T>,
    pub on_clear_selection: ClickCb<T>,
    pub on_start_resize: MouseDownCb<T>,
}

/// Renders the middle Note List column (`Snippet` virtualized via `uniform_list`, compact
/// `Title` list via `uniform_list`, or variable-height `Card` grid via `list`).
pub fn render_note_list<T: 'static>(
    state: &mut AppState,
    ui: &NoteListUiState,
    list_width: f32,
    theme: &DsTheme,
    cx: &mut Context<T>,
    cb: NoteListCallbacks<T>,
) -> AnyElement {
    let locale = state.locale;
    let in_trash = state.nav == SidebarNav::RecycleBin;
    let is_title_mode = state.list_mode == NoteListMode::Title;
    let active_mode_icon = match state.list_mode {
        NoteListMode::Snippet => "icons/list.svg",
        NoteListMode::Title => "icons/list-compact.svg",
        NoteListMode::Card => "icons/grid.svg",
    };
    let on_toggle_sel_rc = std::rc::Rc::new(cb.on_toggle_selection_mode);
    let on_toggle_sel_top = on_toggle_sel_rc.clone();
    let toolbar = div()
        .h(px(60.0))
        .pl(px(if is_title_mode { 12.0 } else { 20.0 }))
        .pr(px(if is_title_mode { 8.0 } else { 12.0 }))
        .border_b_1()
        .border_color(theme.divider)
        .flex()
        .items_center()
        .gap_1()
        .flex_none()
        .child(
            div().flex_1().min_w_0().flex().items_center().gap_1p5()
                .child(div().min_w_0().truncate().text_size(px(if is_title_mode { 15.5 } else { 17.0 }))
                    .font_weight(FontWeight::SEMIBOLD).text_color(theme.text).child(nav_heading(state)))
                .child(
                    div()
                        .flex_none()
                        .px_1p5()
                        .py(px(1.0))
                        .rounded(px(5.0))
                        .bg(theme.control_bg)
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .font_features(tabular_numerals())
                        .text_color(theme.muted)
                        .child(state.note_summaries.len().to_string()),
                ),
        )
        .when(!in_trash, |el| {
            el.child(
                tool_button(
                    "note-list-multiselect-btn",
                    ai_t(locale, AiText::MultiSelectToggleTooltip),
                    ui.selection_mode,
                    theme,
                )
                .on_click(cx.listener(move |this, ev, w, cx| on_toggle_sel_top(this, ev, w, cx)))
                .child(svg_icon(
                    "icons/check-square.svg",
                    16.0,
                    if ui.selection_mode { theme.primary } else { theme.text_secondary },
                )),
            )
        })
        .when(!in_trash && !state.note_summaries.is_empty(), |el| {
            el.child(
                tool_button(
                    "note-list-ai-batch-btn",
                    ai_t(locale, AiText::BatchListTooltip),
                    false,
                    theme,
                )
                .on_click(cx.listener(cb.on_ai_batch_list))
                .child(svg_icon("icons/sparkles.svg", 16.0, theme.primary)),
            )
        })
        .child(
            menu_trigger_button("note-list-mode-btn", tr(locale, "view_mode"), ui.view_menu_open, theme)
                .on_click(cx.listener(cb.on_toggle_view_menu))
                .child(svg_icon(active_mode_icon, 16.0, if ui.view_menu_open { theme.primary } else { theme.text_secondary })),
        )
        .child(
            menu_trigger_button("note-list-sort-btn", tr(locale, "sort_label"), ui.sort_menu_open, theme)
                .on_click(cx.listener(cb.on_toggle_sort_menu))
                .child(svg_icon("icons/sort.svg", 16.0, if ui.sort_menu_open { theme.primary } else { theme.text_secondary })),
        );

    let fh_left = ui.focus_handle.clone();
    let fh_right = ui.focus_handle.clone();
    let mut container = div()
        .relative()
        .key_context("NoteList")
        .track_focus(&ui.focus_handle)
        .on_mouse_down(MouseButton::Left, move |_, w, cx| {
            fh_left.focus(w, cx);
        })
        .on_mouse_down(MouseButton::Right, move |_, w, cx| {
            fh_right.focus(w, cx);
        })
        .w_full()
        .h_full()
        .bg(theme.list_bg)
        .flex()
        .flex_col()
        .flex_none()
        .child(toolbar);

    let selection_active = ui.selection_mode && !in_trash;
    if !in_trash && (ui.selection_mode || state.selected_note_ids.len() > 1) {
        let count = state.selected_note_ids.len();
        let selected_label = ai_t_selected_notes_count(locale, count);
        let mut hover_move = theme.primary_soft;
        hover_move.a = (hover_move.a * 1.6).min(0.32);
        let hover_clear = theme.control_hover_bg;
        let has_selection = count > 0;
        let batch_btn = |id: &'static str| {
            div()
                .id(id)
                .px_2()
                .py_1()
                .rounded(px(6.0))
                .text_size(px(12.0))
                .cursor_pointer()
        };
        let mut bar_actions = div().flex().items_center().flex_wrap().gap_1p5();
        bar_actions = bar_actions.child(
            batch_btn("batch-select-all-btn")
                .border_1()
                .border_color(theme.border)
                .bg(theme.control_bg)
                .text_color(theme.text_secondary)
                .hover(move |s| s.bg(hover_clear))
                .on_click(cx.listener(cb.on_select_all_visible))
                .child(ai_t(locale, AiText::SelectAllVisible)),
        );
        if has_selection {
            bar_actions = bar_actions.child(
                batch_btn("batch-ai-process-btn")
                    .bg(theme.primary)
                    .text_color(theme.primary_fg)
                    .font_weight(FontWeight::SEMIBOLD)
                    .flex()
                    .items_center()
                    .gap_1()
                    .on_click(cx.listener(cb.on_ai_batch_selected))
                    .child(svg_icon("icons/layers.svg", 12.0, theme.primary_fg))
                    .child(ai_t(locale, AiText::BatchAiBtn)),
            );
            if count > 1 {
                bar_actions = bar_actions.child(
                    batch_btn("batch-ai-synth-btn")
                        .border_1()
                        .border_color(theme.primary_border)
                        .text_color(theme.primary)
                        .font_weight(FontWeight::MEDIUM)
                        .flex()
                        .items_center()
                        .gap_1()
                        .hover(move |s| s.bg(hover_move))
                        .on_click(cx.listener(cb.on_ai_synthesize))
                        .child(svg_icon("icons/sparkles.svg", 12.0, theme.primary))
                        .child(locale.pick("AI Synthesize", "AI 汇总")),
                );
            }
            bar_actions = bar_actions
                .child(
                    batch_btn("batch-move-notes-btn")
                        .bg(theme.primary_soft)
                        .border_1()
                        .border_color(theme.primary_border)
                        .text_color(theme.primary)
                        .font_weight(FontWeight::MEDIUM)
                        .hover(move |s| s.bg(hover_move))
                        .on_click(cx.listener(cb.on_move_selected_notes))
                        .child(locale.pick("Move to...", "移动")),
                )
                .child(
                    batch_btn("batch-clear-selection-btn")
                        .text_color(theme.muted)
                        .hover(move |s| s.bg(hover_clear))
                        .on_click(cx.listener(cb.on_clear_selection))
                        .child(ai_t(locale, AiText::DeselectAllShort)),
                );
        }
        if selection_active {
            let toggle_done = on_toggle_sel_rc.clone();
            bar_actions = bar_actions.child(
                batch_btn("batch-done-selection-btn")
                    .text_color(theme.text)
                    .font_weight(FontWeight::MEDIUM)
                    .hover(move |s| s.bg(hover_clear))
                    .on_click(cx.listener(move |this, ev, w, cx| toggle_done(this, ev, w, cx)))
                    .child(ai_t(locale, AiText::DoneSelection)),
            );
        }
        container = container.child(
            div()
                .id("note-list-batch-bar")
                .px(px(if is_title_mode { 8.0 } else { 12.0 }))
                .py_1p5()
                .bg(theme.topbar_bg)
                .border_b_1()
                .border_color(theme.divider)
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_1p5()
                .flex_none()
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text_secondary)
                        .child(selected_label),
                )
                .child(bar_actions),
        );
    }

    if state.nav == SidebarNav::RecycleBin && !state.note_summaries.is_empty() {
        container = container.child(
            div()
                .px(px(if is_title_mode { 8.0 } else { 12.0 }))
                .py_1p5()
                .bg(theme.danger_soft)
                .border_b_1()
                .border_color(theme.divider)
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_1p5()
                .child(div().text_size(px(12.5)).text_color(theme.danger).child(locale.pick("Notes in Recycle Bin are read-only", "回收站中的笔记为只读")))
                .child(
                    div()
                        .id("empty-trash-btn")
                        .px_2()
                        .py_0p5()
                        .rounded(px(5.0))
                        .bg(theme.danger)
                        .text_color(theme.primary_fg)
                        .text_size(px(12.0))
                        .cursor_pointer()
                        .on_click(cx.listener(cb.on_empty_trash))
                        .child(tr(locale, "empty_trash")),
                ),
        );
    }

    if state.advanced_search_open {
        let sel_nb = std::rc::Rc::new(cb.on_select_adv_notebook);
        container = container.child(render_advanced_search_panel(
            state,
            ui,
            theme,
            cx,
            cb.on_apply_adv_search,
            cb.on_clear_adv_search,
            move |this, nb, cx| sel_nb(this, nb, cx),
            cb.on_toggle_intersect_tags,
            cb.on_toggle_adv_archive,
            cb.on_save_smart,
        ));
    }

    let sel_rc: RcSelectNoteCb<T> = cb.on_select_note.into();
    let ctx_rc: RcArgRefCb<T, ObjectId, MouseDownEvent> = cb.on_context_note.into();

    if state.note_summaries.is_empty() {
        let (icon, message) = if state.search_query.keyword.trim().is_empty() {
            ("icons/note.svg", locale.pick("No notes in this view", "当前视图下暂无笔记"))
        } else {
            ("icons/search.svg", locale.pick("No matching notes", "没有匹配的笔记"))
        };
        container = container.child(
            div()
                .flex_1()
                .p_6()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .child(svg_icon(icon, 32.0, theme.muted_subtle))
                .child(div().text_size(px(15.0)).text_color(theme.muted).child(message)),
        );
    } else if state.list_mode == NoteListMode::Card {
        let (cached_items, cols, rows, rows_version) = state.ensure_card_grid_rows(list_width);
        if ui.card_list_version.get() != rows_version || ui.card_list_state.item_count() != rows.len() {
            ui.card_list_state
                .reset_with_uniform_height(rows.len(), px(CARD_GRID_ROW_HEIGHT));
            ui.card_list_version.set(rows_version);
        }
        let selected_ids = Arc::new(state.selected_note_ids.clone());
        let selected_set = (selected_ids.len() > 2)
            .then(|| Arc::new(selected_ids.iter().cloned().collect::<HashSet<_>>()));
        let theme_c = theme.clone();
        let view_entity = cx.entity();
        let list_el = list(ui.card_list_state.clone(), move |row_idx, _window, cx| {
            match &rows[row_idx] {
                CardGridRow::MonthHeader { display, .. } => div()
                    .id(("note-card-month", row_idx))
                    .w_full()
                    .px_2()
                    .pt(px(if row_idx == 0 { 8.0 } else { 14.0 }))
                    .pb_1()
                    .child(
                        div()
                            .w_full()
                            .px_3p5()
                            .py_1p5()
                            .rounded(px(6.0))
                            .bg(theme_c.topbar_bg)
                            .border_1()
                            .border_color(theme_c.divider)
                            .text_size(px(12.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme_c.muted)
                            .child(display.clone()),
                    )
                    .into_any_element(),
                CardGridRow::CardRow { note_indices } => {
                    let mut row = div()
                        .id(("note-card-row", row_idx))
                        .w_full()
                        .h(px(CARD_GRID_ROW_HEIGHT))
                        .px_2()
                        .py_1()
                        .flex()
                        .items_stretch()
                        .gap_2();
                    for &note_idx in note_indices {
                        let item = &cached_items[note_idx];
                        let is_selected = is_note_selected(
                            &item.object_id,
                            &selected_ids,
                            selected_set.as_deref(),
                        );
                        let sel = sel_rc.clone();
                        let ctx_c = ctx_rc.clone();
                        let ve1 = view_entity.clone();
                        let ve2 = view_entity.clone();
                        row = row.child(render_note_card(
                            note_idx,
                            item,
                            is_selected,
                            selection_active,
                            &selected_ids,
                            locale,
                            &theme_c,
                            cx,
                            move |id, ctrl, shift, cx| {
                                ve1.update(cx, |this, cx| sel(this, id, ctrl, shift, cx));
                            },
                            move |id, ev, cx| {
                                ve2.update(cx, |this, cx| ctx_c(this, id, ev, cx));
                            },
                        ));
                    }
                    for _ in note_indices.len()..cols {
                        row = row.child(div().flex_1().min_w(px(144.0)));
                    }
                    row.into_any_element()
                }
            }
        })
        .with_sizing_behavior(ListSizingBehavior::Auto)
        .flex_1()
        .w_full()
        .min_h_0();
        container = container.child(list_el);
    } else if state.list_mode == NoteListMode::Title {
        let pool = state.ensure_note_list_snippet_pool();
        let selected_ids = Arc::new(state.selected_note_ids.clone());
        let selected_set = (selected_ids.len() > 2)
            .then(|| Arc::new(selected_ids.iter().cloned().collect::<HashSet<_>>()));
        let theme_c = theme.clone();
        let view_entity = cx.entity();
        let list_el = uniform_list("note-title-uniform", pool.len(), move |range, _window, cx| {
            let mut items = Vec::with_capacity(range.len());
            for row_idx in range {
                let item = pool.get(row_idx);
                let is_selected = is_note_selected(
                    &item.object_id,
                    &selected_ids,
                    selected_set.as_deref(),
                );
                let sel = sel_rc.clone();
                let ctx_c = ctx_rc.clone();
                let ve1 = view_entity.clone();
                let ve2 = view_entity.clone();
                items.push(render_note_title_row(
                    row_idx,
                    item,
                    is_selected,
                    selection_active,
                    &selected_ids,
                    locale,
                    &theme_c,
                    cx,
                    move |id, ctrl, shift, cx| {
                        ve1.update(cx, |this, cx| sel(this, id, ctrl, shift, cx));
                    },
                    move |id, ev, cx| {
                        ve2.update(cx, |this, cx| ctx_c(this, id, ev, cx));
                    },
                ));
            }
            items
        })
        .track_scroll(&ui.title_scroll)
        .with_sizing_behavior(ListSizingBehavior::Auto)
        .flex_1()
        .min_h_0();
        container = container.child(list_el);
    } else {
        let pool = state.ensure_note_list_snippet_pool();
        let selected_ids = Arc::new(state.selected_note_ids.clone());
        let selected_set = (selected_ids.len() > 2)
            .then(|| Arc::new(selected_ids.iter().cloned().collect::<HashSet<_>>()));
        let theme_c = theme.clone();
        let view_entity = cx.entity();
        let list_el = uniform_list("note-list-uniform", pool.len(), move |range, _window, cx| {
            let mut items = Vec::with_capacity(range.len());
            for row_idx in range {
                let item = pool.get(row_idx);
                let is_selected = is_note_selected(
                    &item.object_id,
                    &selected_ids,
                    selected_set.as_deref(),
                );
                let sel = sel_rc.clone();
                let ctx_c = ctx_rc.clone();
                let ve1 = view_entity.clone();
                let ve2 = view_entity.clone();
                items.push(render_note_snippet(
                    row_idx,
                    item,
                    is_selected,
                    selection_active,
                    &selected_ids,
                    locale,
                    &theme_c,
                    cx,
                    move |id, ctrl, shift, cx| {
                        ve1.update(cx, |this, cx| sel(this, id, ctrl, shift, cx));
                    },
                    move |id, ev, cx| {
                        ve2.update(cx, |this, cx| ctx_c(this, id, ev, cx));
                    },
                ));
            }
            items
        })
        .track_scroll(&ui.snippet_scroll)
        .with_sizing_behavior(ListSizingBehavior::Auto)
        .flex_1()
        .min_h_0();
        container = container.child(list_el);
    }

    if ui.view_menu_open {
        let set_mode = std::rc::Rc::new(cb.on_set_view_mode);
        container = container
            .child(
                div()
                    .id("view-mode-popover-scrim")
                    .occlude()
                    .absolute()
                    .inset_0()
                    .on_click(cx.listener(cb.on_dismiss_view_menu)),
            )
            .child(render_view_mode_popover(
                state,
                list_width,
                theme,
                cx,
                move |this, mode, cx| set_mode(this, mode, cx),
            ));
    }

    if ui.sort_menu_open {
        let set_sort = std::rc::Rc::new(cb.on_set_sort);
        container = container
            .child(
                div()
                    .id("sort-popover-scrim")
                    .occlude()
                    .absolute()
                    .inset_0()
                    .on_click(cx.listener(cb.on_dismiss_sort_menu)),
            )
            .child(render_sort_popover(
                state,
                list_width,
                theme,
                cx,
                move |this, by, dir, cx| set_sort(this, by, dir, cx),
                cb.on_toggle_subtags,
            ));
    }

    let resize_handle = div()
        .id("note-list-resize-handle")
        .occlude()
        .absolute()
        .right_0()
        .w(px(5.0))
        .h_full()
        .cursor_col_resize()
        .hover(|s| s.bg(theme.primary_border))
        .on_mouse_down(MouseButton::Left, cx.listener(cb.on_start_resize));

    container
        .border_r_1()
        .border_color(theme.border)
        .child(resize_handle)
        .into_any_element()
}

pub(crate) fn nav_heading(state: &AppState) -> String {
    match &state.nav {
        SidebarNav::Favorites => tr(state.locale, "favorites").to_owned(),
        SidebarNav::AllNotes => tr(state.locale, "all_notes").to_owned(),
        SidebarNav::SharedNotes => tr(state.locale, "shared_notes").to_owned(),
        SidebarNav::Notebook(id) | SidebarNav::ArchiveNotebook(id) => state
            .notebooks
            .iter()
            .find(|n| &n.object_id == id)
            .map(|n| {
                let t = n.title.trim();
                if !t.is_empty() {
                    t.to_owned()
                } else if n.preset {
                    state.locale.pick("My Notebook", "我的记事本").to_owned()
                } else {
                    state.locale.pick("Untitled Notebook", "未命名记事本").to_owned()
                }
            })
            .unwrap_or_else(|| state.locale.pick("Notebook", "笔记本").to_owned()),
        SidebarNav::Stack(name) => name.to_string(),
        SidebarNav::SmartNotebook(id) => state
            .smart_notebooks
            .iter()
            .find(|s| &s.object_id == id)
            .map(|s| s.title.clone())
            .unwrap_or_else(|| tr(state.locale, "smart_notebooks").to_owned()),
        SidebarNav::JoinedOwner(owner) => format!("@{owner}"),
        SidebarNav::Tag(tag) => format!("#{tag}"),
        SidebarNav::RecycleBin => tr(state.locale, "recycle_bin").to_owned(),
        _ => tr(state.locale, "notes_sec").to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::widgets::format_month_group;

    fn sample_summary(id: &str, ctime: i64, mtime: i64) -> NoteSummary {
        NoteSummary {
            object_id: ObjectId::from(id),
            parent_id: ObjectId::from("nb1"),
            title: id.to_owned(),
            brief: String::new(),
            ctime,
            mtime,
            tags: Vec::new(),
            attachment_count: 0,
            encrypt: false,
            archive: false,
            recycle: false,
            thumb_path: None,
        }
    }

    #[test]
    fn card_columns_for_width_clamps_to_at_least_one() {
        assert_eq!(card_columns_for_width(120.0), 1);
        assert_eq!(card_columns_for_width(260.0), 1);
        assert_eq!(card_columns_for_width(312.0), 2);
        assert_eq!(card_columns_for_width(480.0), 3);
    }

    #[test]
    fn build_card_grid_rows_chunks_by_month_and_respects_sort_direction() {
        let jan1 = 1_704_153_600; // 2024-01-02
        let jan2 = 1_704_240_000; // 2024-01-03
        let jan3 = 1_704_326_400; // 2024-01-04
        let feb1 = 1_706_832_000; // 2024-02-02
        let summaries = vec![
            sample_summary("n0", jan1, jan1),
            sample_summary("n1", jan2, jan2),
            sample_summary("n2", jan3, jan3),
            sample_summary("n3", feb1, feb1),
        ];

        let (cols, desc_rows) =
            build_card_grid_rows(&summaries, NoteSortBy::Mtime, SortDirection::Desc, 320.0);
        assert_eq!(cols, 2);
        assert_eq!(
            desc_rows,
            vec![
                CardGridRow::MonthHeader {
                    label: format_month_group(feb1).into(),
                    count: 1,
                    display: format!("{} (1)", format_month_group(feb1)).into(),
                },
                CardGridRow::CardRow {
                    note_indices: vec![3],
                },
                CardGridRow::MonthHeader {
                    label: format_month_group(jan1).into(),
                    count: 3,
                    display: format!("{} (3)", format_month_group(jan1)).into(),
                },
                CardGridRow::CardRow {
                    note_indices: vec![0, 1],
                },
                CardGridRow::CardRow {
                    note_indices: vec![2],
                },
            ]
        );

        let (_, asc_rows) =
            build_card_grid_rows(&summaries, NoteSortBy::Ctime, SortDirection::Asc, 320.0);
        assert_eq!(
            asc_rows[0],
            CardGridRow::MonthHeader {
                label: format_month_group(jan1).into(),
                count: 3,
                display: format!("{} (3)", format_month_group(jan1)).into(),
            }
        );
        assert_eq!(
            asc_rows[3],
            CardGridRow::MonthHeader {
                label: format_month_group(feb1).into(),
                count: 1,
                display: format!("{} (1)", format_month_group(feb1)).into(),
            }
        );

        let (_, empty_rows) =
            build_card_grid_rows(&[], NoteSortBy::Mtime, SortDirection::Desc, 320.0);
        assert!(empty_rows.is_empty());
    }
}
