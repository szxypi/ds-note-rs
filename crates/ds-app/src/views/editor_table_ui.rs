//! Notion/Typora/SiYuan-inspired visual table size picker popover and contextual table toolbar.

use crate::i18n_ui::{UiLocale, UiLocaleExt};
use crate::rich_model::BlockAlign;
use crate::rich_table::{MAX_TABLE_COLS, MAX_TABLE_ROWS, TableAction};
use crate::state::AppState;
use crate::theme::DsTheme;
use crate::views::editor_toolbar::{EditorToolbarAction, menu_panel};
use crate::views::widgets::{RcArgCb, svg_icon, tabular_numerals, tool_button, tool_divider};
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Stateful, StatefulInteractiveElement, Styled, div, px,
};

const PICKER_GRID_ROWS: usize = 6;
const PICKER_GRID_COLS: usize = 8;

/// Renders the toolbar popover for visual grid table insertion, quick presets, and custom size stepper.
pub(crate) fn render_table_picker_popover<T: 'static>(
    state: &AppState,
    picker_size: (usize, usize),
    theme: &DsTheme,
    cx: &Context<T>,
    on_action: RcArgCb<T, EditorToolbarAction>,
) -> AnyElement {
    let loc = state.locale;
    let cur_rows = picker_size.0.clamp(1, 20);
    let cur_cols = picker_size.1.clamp(1, 12);
    let mut hdr_tint = theme.primary;
    hdr_tint.a = 0.26;
    let mut cell_tint = theme.primary_soft;
    cell_tint.a = cell_tint.a.max(0.45);

    let mut grid = div().flex().flex_col().gap_1();
    for r in 1..=PICKER_GRID_ROWS {
        let mut row_el = div().flex().items_center().gap_1();
        for c in 1..=PICKER_GRID_COLS {
            let selected = r <= cur_rows && c <= cur_cols;
            let bg = if selected {
                if r == 1 { hdr_tint } else { cell_tint }
            } else {
                theme.control_bg
            };
            let hover_cb = on_action.clone();
            let click_cb = on_action.clone();
            row_el = row_el.child(
                div()
                    .id(("tbl-pick-cell", r * 16 + c))
                    .w(px(26.0))
                    .h(px(20.0))
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(if selected { theme.primary } else { theme.border })
                    .bg(bg)
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if *hovered {
                            hover_cb(this, EditorToolbarAction::PreviewTableSize { rows: r, cols: c }, cx);
                        }
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        click_cb(this, EditorToolbarAction::InsertTableSized { rows: r, cols: c }, cx);
                    })),
            );
        }
        grid = grid.child(row_el);
    }

    let mut presets = div().flex().items_center().gap_1();
    for &(pr, pc) in &[(2usize, 2usize), (3, 3), (4, 3), (5, 4)] {
        let cb = on_action.clone();
        presets = presets.child(
            div()
                .id(("tbl-preset", pr * 10 + pc))
                .flex_1()
                .h(px(24.0))
                .rounded(px(5.0))
                .bg(theme.control_bg)
                .border_1()
                .border_color(theme.border)
                .hover(|s| s.bg(theme.primary_soft).border_color(theme.primary))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .font_features(tabular_numerals())
                .text_color(theme.text)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    cb(this, EditorToolbarAction::InsertTableSized { rows: pr, cols: pc }, cx);
                }))
                .child(format!("{pr}×{pc}")),
        );
    }

    let step_btn = |id: &'static str, label: &'static str, d_rows: isize, d_cols: isize, enabled: bool| {
        let cb = on_action.clone();
        div()
            .id(id)
            .w(px(22.0))
            .h(px(22.0))
            .rounded(px(4.0))
            .bg(theme.control_bg)
            .border_1()
            .border_color(theme.border)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.text)
            .when(enabled, |el| {
                el.cursor_pointer()
                    .hover(|s| s.bg(theme.control_hover_bg).border_color(theme.primary))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        cb(this, EditorToolbarAction::AdjustTablePickerSize { d_rows, d_cols }, cx);
                    }))
            })
            .when(!enabled, |el| el.opacity(0.4).cursor_default())
            .child(label)
    };
    let insert_cb = on_action.clone();

    menu_panel("editor-table-popover", theme)
        .top(px(100.0))
        .right(px(96.0))
        .w(px(278.0))
        .p_2p5()
        .gap_2()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text)
                        .child(loc.pick("Insert Table", "插入表格")),
                )
                .child(
                    div()
                        .px_2()
                        .py(px(1.5))
                        .rounded(px(5.0))
                        .bg(theme.primary_soft)
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .font_features(tabular_numerals())
                        .text_color(theme.primary)
                        .child(format!("{cur_rows} × {cur_cols}")),
                ),
        )
        .child(grid)
        .child(presets)
        .child(div().h(px(1.0)).bg(theme.divider))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_1p5()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(div().text_size(px(11.5)).text_color(theme.muted).child(loc.pick("R", "行")))
                        .child(step_btn("tbl-r-dec", "−", -1, 0, cur_rows > 1))
                        .child(
                            div()
                                .w(px(20.0))
                                .text_center()
                                .text_size(px(12.0))
                                .font_features(tabular_numerals())
                                .text_color(theme.text)
                                .child(cur_rows.to_string()),
                        )
                        .child(step_btn("tbl-r-inc", "+", 1, 0, cur_rows < 20)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(div().text_size(px(11.5)).text_color(theme.muted).child(loc.pick("C", "列")))
                        .child(step_btn("tbl-c-dec", "−", 0, -1, cur_cols > 1))
                        .child(
                            div()
                                .w(px(20.0))
                                .text_center()
                                .text_size(px(12.0))
                                .font_features(tabular_numerals())
                                .text_color(theme.text)
                                .child(cur_cols.to_string()),
                        )
                        .child(step_btn("tbl-c-inc", "+", 0, 1, cur_cols < 12)),
                )
                .child(
                    div()
                        .id("tbl-custom-insert")
                        .h(px(24.0))
                        .px_2p5()
                        .rounded(px(5.0))
                        .bg(theme.primary)
                        .text_color(theme.primary_fg)
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            insert_cb(
                                this,
                                EditorToolbarAction::InsertTableSized {
                                    rows: cur_rows,
                                    cols: cur_cols,
                                },
                                cx,
                            );
                        }))
                        .child(loc.pick("Insert", "插入")),
                ),
        )
        .child(
            div()
                .text_size(px(11.0))
                .text_color(theme.muted_subtle)
                .child(loc.pick("Tip: /table 4x3 or | A | B | ", "提示：支持 /table 4x3 或 | A | B | ")),
        )
        .into_any_element()
}

/// Renders the contextual floating/attached toolbar above an active RichText table.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_table_toolbar<T: 'static>(
    idx: usize,
    row_count: usize,
    col_count: usize,
    active_cell: Option<(usize, usize)>,
    alignments: &[BlockAlign],
    locale: UiLocale,
    theme: &DsTheme,
    cx: &Context<T>,
    on_table_action: impl Fn(&mut T, usize, TableAction, &mut Context<T>) + Clone + 'static,
) -> Stateful<Div> {
    let (r, c) = active_cell.unwrap_or((0, 0));
    let cur_align = alignments.get(c).copied().unwrap_or(BlockAlign::Left);
    let badge = if let Some((ar, ac)) = active_cell {
        format!("{}{} · {}{}", locale.pick("R", "行"), ar + 1, locale.pick("C", "列"), ac + 1)
    } else {
        format!("{row_count} × {col_count}")
    };

    let act_btn = |key: &'static str,
                   icon_path: &'static str,
                   tip: &'static str,
                   active: bool,
                   enabled: bool,
                   danger: bool,
                   action: TableAction| {
        let cb = on_table_action.clone();
        let fg = if danger {
            theme.danger
        } else if active {
            theme.primary
        } else {
            theme.text_secondary
        };
        tool_button(("tbl-tb", idx * 32 + stable_btn_slot(key)), tip, active, theme)
            .size(px(24.0))
            .min_w(px(24.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(enabled, |el| {
                el.on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    cb(this, idx, action.clone(), cx);
                }))
            })
            .when(!enabled, |el| el.opacity(0.35).cursor_default())
            .child(svg_icon(icon_path, 14.0, fg))
    };

    div()
        .id(("ed-tbl-toolbar", idx))
        .w_full()
        .min_w_0()
        .mb_1()
        .px_1p5()
        .py_1()
        .rounded(px(7.0))
        .bg(theme.card_bg)
        .border_1()
        .border_color(theme.border)
        .shadow(theme.card_shadow())
        .flex()
        .flex_wrap()
        .items_center()
        .gap_0p5()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .px_1p5()
                .py(px(2.0))
                .rounded(px(4.0))
                .bg(theme.control_bg)
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .font_features(tabular_numerals())
                .text_color(theme.text_secondary)
                .child(badge),
        )
        .child(tool_divider(theme))
        .child(act_btn(
            "r-above",
            "icons/table-row-above.svg",
            locale.pick("Insert row above", "上方插入行"),
            false,
            row_count < MAX_TABLE_ROWS,
            false,
            TableAction::InsertRowAbove(r),
        ))
        .child(act_btn(
            "r-below",
            "icons/table-row-below.svg",
            locale.pick("Insert row below", "下方插入行"),
            false,
            row_count < MAX_TABLE_ROWS,
            false,
            TableAction::InsertRowBelow(r),
        ))
        .child(act_btn(
            "r-up",
            "icons/chevron-up.svg",
            locale.pick("Move row up  Alt+↑", "上移一行  Alt+↑"),
            false,
            r > 0,
            false,
            TableAction::MoveRowUp(r),
        ))
        .child(act_btn(
            "r-down",
            "icons/chevron-down.svg",
            locale.pick("Move row down  Alt+↓", "下移一行  Alt+↓"),
            false,
            r + 1 < row_count,
            false,
            TableAction::MoveRowDown(r),
        ))
        .child(act_btn(
            "r-del",
            "icons/table-row-delete.svg",
            locale.pick("Delete row", "删除当前行"),
            false,
            row_count > 1,
            row_count > 1,
            TableAction::DeleteRow(r),
        ))
        .child(tool_divider(theme))
        .child(act_btn(
            "c-left",
            "icons/table-col-left.svg",
            locale.pick("Insert column left", "左侧插入列"),
            false,
            col_count < MAX_TABLE_COLS,
            false,
            TableAction::InsertColLeft(c),
        ))
        .child(act_btn(
            "c-right",
            "icons/table-col-right.svg",
            locale.pick("Insert column right", "右侧插入列"),
            false,
            col_count < MAX_TABLE_COLS,
            false,
            TableAction::InsertColRight(c),
        ))
        .child(act_btn(
            "c-left-mv",
            "icons/chevron-left.svg",
            locale.pick("Move column left  Alt+←", "左移一列  Alt+←"),
            false,
            c > 0,
            false,
            TableAction::MoveColLeft(c),
        ))
        .child(act_btn(
            "c-right-mv",
            "icons/chevron-right.svg",
            locale.pick("Move column right  Alt+→", "右移一列  Alt+→"),
            false,
            c + 1 < col_count,
            false,
            TableAction::MoveColRight(c),
        ))
        .child(act_btn(
            "c-del",
            "icons/table-col-delete.svg",
            locale.pick("Delete column", "删除当前列"),
            false,
            col_count > 1,
            col_count > 1,
            TableAction::DeleteCol(c),
        ))
        .child(tool_divider(theme))
        .child(act_btn(
            "al-l",
            "icons/align-left.svg",
            locale.pick("Align column left", "列左对齐"),
            cur_align == BlockAlign::Left,
            true,
            false,
            TableAction::SetColAlign(c, BlockAlign::Left),
        ))
        .child(act_btn(
            "al-c",
            "icons/align-center.svg",
            locale.pick("Align column center", "列居中对齐"),
            cur_align == BlockAlign::Center,
            true,
            false,
            TableAction::SetColAlign(c, BlockAlign::Center),
        ))
        .child(act_btn(
            "al-r",
            "icons/align-right.svg",
            locale.pick("Align column right", "列右对齐"),
            cur_align == BlockAlign::Right,
            true,
            false,
            TableAction::SetColAlign(c, BlockAlign::Right),
        ))
        .child(tool_divider(theme))
        .child(act_btn(
            "sort-asc",
            "icons/sort.svg",
            locale.pick("Sort column A→Z", "按当前列升序排序"),
            false,
            row_count > 2,
            false,
            TableAction::SortByCol { col: c, ascending: true },
        ))
        .child(act_btn(
            "transpose",
            "icons/table-transpose.svg",
            locale.pick("Transpose rows & columns", "行列转置"),
            false,
            row_count > 1 || col_count > 1,
            false,
            TableAction::Transpose,
        ))
        .child(act_btn(
            "copy-md",
            "icons/copy.svg",
            locale.pick("Copy as Markdown table", "复制为 Markdown 表格"),
            false,
            true,
            false,
            TableAction::CopyAsMarkdown,
        ))
        .child(act_btn(
            "del-tbl",
            "icons/trash.svg",
            locale.pick("Delete table", "删除整张表格"),
            false,
            true,
            true,
            TableAction::DeleteTable,
        ))
}

const fn stable_btn_slot(key: &str) -> usize {
    match key.as_bytes() {
        b"r-above" => 1,
        b"r-below" => 2,
        b"r-up" => 3,
        b"r-down" => 4,
        b"r-del" => 5,
        b"c-left" => 6,
        b"c-right" => 7,
        b"c-left-mv" => 8,
        b"c-right-mv" => 9,
        b"c-del" => 10,
        b"al-l" => 11,
        b"al-c" => 12,
        b"al-r" => 13,
        b"sort-asc" => 14,
        b"transpose" => 15,
        b"copy-md" => 16,
        b"del-tbl" => 17,
        _ => 30,
    }
}
