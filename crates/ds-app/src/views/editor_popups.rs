//! SiYuan & Memos inspired editor popups: Slash Command Palette (`/`),
//! inline `#tag` suggestions, Block Action Menu, and Floating Selection Toolbar.

use crate::i18n_ui::UiLocaleExt;
use crate::rich_input_rules::{
    BlockConvertKind, filter_slash_commands, filter_tag_suggestions, parse_slash_table_dims,
    resolve_slash_command_kind,
};
use crate::rich_table::{DEFAULT_TABLE_COLS, DEFAULT_TABLE_ROWS};
use crate::theme::DsTheme;
use crate::views::editor_toolbar::EditorToolbarAction;
use crate::views::widgets::{RcArgCb, hint, svg_icon, tool_divider};
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use std::rc::Rc;

/// Floating `/` command palette state owned by [`super::editor_body::EditorUiState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashMenuState {
    pub block_idx: usize,
    pub query: String,
    pub selected: usize,
}

/// Inline `#tag` autocomplete popup state owned by [`super::editor_body::EditorUiState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagSuggestState {
    pub block_idx: usize,
    pub hash_offset: usize,
    pub query: String,
    pub selected: usize,
}

/// Active block-gutter action menu target with window click coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlockActionMenuState {
    pub block_idx: usize,
    pub x: f32,
    pub y: f32,
}

/// Computes viewport-clamped `(left, top)` window coordinates for a floating popup,
/// flipping left/up when overflowing the right/bottom edges.
#[must_use]
pub(crate) fn clamp_popup_position(
    anchor_x: f32,
    anchor_y: f32,
    menu_w: f32,
    menu_h: f32,
    vp_w: f32,
    vp_h: f32,
) -> (f32, f32) {
    const MARGIN: f32 = 8.0;
    let max_x = (vp_w - menu_w - MARGIN).max(MARGIN);
    let max_y = (vp_h - menu_h - MARGIN).max(MARGIN);
    let x = if anchor_x + menu_w + MARGIN <= vp_w {
        anchor_x.max(MARGIN)
    } else if anchor_x - menu_w >= MARGIN {
        anchor_x - menu_w
    } else {
        max_x
    };
    let y = if anchor_y + menu_h + MARGIN <= vp_h {
        anchor_y.max(MARGIN)
    } else if anchor_y - menu_h >= MARGIN {
        anchor_y - menu_h
    } else {
        max_y
    };
    (x.clamp(MARGIN, max_x), y.clamp(MARGIN, max_y))
}

/// Actions dispatched from the left block-gutter menu.
#[derive(Debug, Clone)]
pub enum BlockMenuAction {
    Convert(BlockConvertKind),
    MoveUp,
    MoveDown,
    Duplicate,
    InsertBelow,
    CopyText,
    Delete,
}

/// Renders the `/` Slash Command Palette overlay centered inside the editor pane.
pub(super) fn render_slash_command_menu<T: 'static>(
    menu_state: &SlashMenuState,
    locale: crate::i18n_ui::UiLocale,
    theme: &DsTheme,
    cx: &Context<T>,
    on_apply: impl Fn(&mut T, BlockConvertKind, &mut Context<T>) + 'static,
    on_dismiss: impl Fn(&mut T, &mut Context<T>) + 'static,
) -> AnyElement {
    let items = filter_slash_commands(&menu_state.query);
    let selected = if items.is_empty() {
        0
    } else {
        menu_state.selected % items.len()
    };
    let apply_rc = Rc::new(on_apply);
    let dismiss_rc = Rc::new(on_dismiss);

    let mut list_col = div()
        .id("slash-cmd-list")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .p_1()
        .flex()
        .flex_col()
        .gap_0p5();

    if items.is_empty() {
        list_col = list_col.child(
            div()
                .px_3()
                .py_3()
                .text_size(px(12.5))
                .text_color(theme.muted_subtle)
                .child(locale.pick("No matching block command", "没有匹配的块命令")),
        );
    } else {
        for (i, item) in items.iter().enumerate() {
            let active = i == selected;
            let kind = resolve_slash_command_kind(item, &menu_state.query);
            let hint_str: String = if item.id == "table"
                && let Some((r, c)) = parse_slash_table_dims(&menu_state.query)
            {
                format!("{r}×{c}")
            } else {
                item.hint.to_owned()
            };
            let cb = apply_rc.clone();
            let label = locale.pick(item.en, item.zh);
            list_col = list_col.child(
                div()
                    .id(("slash-opt", i))
                    .h(px(32.0))
                    .px_2p5()
                    .flex_none()
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .bg(if active {
                        theme.primary_soft
                    } else {
                        gpui::transparent_black()
                    })
                    .hover(|s| s.bg(theme.control_hover_bg))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        cb(this, kind.clone(), cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .child(svg_icon(
                                item.icon,
                                15.0,
                                if active {
                                    theme.primary
                                } else {
                                    theme.text_secondary
                                },
                            ))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.0))
                                    .font_weight(if active {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if active { theme.primary } else { theme.text })
                                    .child(label),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px_1p5()
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .bg(theme.control_bg)
                            .text_size(px(11.0))
                            .text_color(theme.muted)
                            .child(hint_str),
                    ),
            );
        }
    }

    let query_pill = if menu_state.query.is_empty() {
        "/".to_owned()
    } else {
        format!("/{}", menu_state.query)
    };
    let card = div()
        .id("slash-command-menu")
        .occlude()
        .w(px(336.0))
        .max_h(px(356.0))
        .rounded(px(10.0))
        .bg(theme.modal_bg)
        .border_1()
        .border_color(theme.border)
        .shadow(theme.modal_shadow())
        .flex()
        .flex_col()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .px_3()
                .py_1p5()
                .border_b_1()
                .border_color(theme.divider)
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.primary)
                        .child(format!(
                            "{}  {query_pill}",
                            locale.pick("Insert block", "插入/转换块")
                        )),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.muted_subtle)
                        .child("↑↓ · Enter · Esc"),
                ),
        )
        .child(list_col);

    div()
        .id("slash-menu-scrim")
        .absolute()
        .inset_0()
        .pt(px(14.0))
        .flex()
        .justify_center()
        .items_start()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| dismiss_rc(this, cx)),
        )
        .child(card)
        .into_any_element()
}

/// Renders the Memos-style inline `#tag` autocomplete overlay.
pub(super) fn render_tag_suggest_menu<T: 'static>(
    tag_state: &TagSuggestState,
    all_tags: &[String],
    locale: crate::i18n_ui::UiLocale,
    theme: &DsTheme,
    cx: &Context<T>,
    on_pick: impl Fn(&mut T, String, &mut Context<T>) + 'static,
    on_dismiss: impl Fn(&mut T, &mut Context<T>) + 'static,
) -> AnyElement {
    let mut matches: Vec<String> = filter_tag_suggestions(all_tags, &tag_state.query, 8)
        .into_iter()
        .map(str::to_owned)
        .collect();
    let trimmed = tag_state.query.trim();
    if !trimmed.is_empty() && !matches.iter().any(|t| t == trimmed) {
        matches.push(trimmed.to_owned());
    }
    let selected = if matches.is_empty() {
        0
    } else {
        tag_state.selected % matches.len()
    };
    let pick_rc = Rc::new(on_pick);
    let dismiss_rc = Rc::new(on_dismiss);

    let mut list_col = div()
        .id("tag-suggest-list")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .p_1()
        .flex()
        .flex_col()
        .gap_0p5();

    if matches.is_empty() {
        list_col = list_col.child(
            div()
                .px_2p5()
                .py_2p5()
                .text_size(px(12.5))
                .text_color(theme.muted_subtle)
                .child(locale.pick("Type tag name after #", "继续输入标签名...")),
        );
    } else {
        for (i, tag) in matches.iter().enumerate() {
            let active = i == selected;
            let is_new = !all_tags.iter().any(|t| t == tag);
            let tag_val = tag.clone();
            let cb = pick_rc.clone();
            list_col = list_col.child(
                div()
                    .id(("tag-sug-opt", i))
                    .h(px(30.0))
                    .px_2p5()
                    .flex_none()
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .bg(if active {
                        theme.primary_soft
                    } else {
                        gpui::transparent_black()
                    })
                    .hover(|s| s.bg(theme.control_hover_bg))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        cb(this, tag_val.clone(), cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .min_w_0()
                            .child(svg_icon(
                                "icons/tag.svg",
                                13.0,
                                if active { theme.primary } else { theme.muted },
                            ))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .font_weight(if active {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if active { theme.primary } else { theme.text })
                                    .child(format!("#{tag}")),
                            ),
                    )
                    .when(is_new, |el| {
                        el.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.primary)
                                .child(locale.pick("Create", "新建")),
                        )
                    }),
            );
        }
    }

    let card = div()
        .id("tag-suggest-menu")
        .occlude()
        .ml(px(28.0))
        .w(px(280.0))
        .max_h(px(268.0))
        .rounded(px(10.0))
        .bg(theme.modal_bg)
        .border_1()
        .border_color(theme.border)
        .shadow(theme.modal_shadow())
        .flex()
        .flex_col()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .px_2p5()
                .py_1p5()
                .border_b_1()
                .border_color(theme.divider)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.primary)
                        .child(locale.pick("Tag autocomplete", "标签自动补全")),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.muted_subtle)
                        .child("Enter · Esc"),
                ),
        )
        .child(list_col);

    div()
        .id("tag-suggest-scrim")
        .absolute()
        .inset_0()
        .pt(px(14.0))
        .flex()
        .justify_start()
        .items_start()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| dismiss_rc(this, cx)),
        )
        .child(card)
        .into_any_element()
}

/// Renders the SiYuan-style left-gutter Block Action Menu (`Turn into`, move, duplicate, delete).
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_block_action_menu<T: 'static>(
    menu_state: BlockActionMenuState,
    editable: bool,
    locale: crate::i18n_ui::UiLocale,
    theme: &DsTheme,
    window: &Window,
    cx: &Context<T>,
    on_action: impl Fn(&mut T, usize, BlockMenuAction, &mut Context<T>) + 'static,
    on_dismiss: impl Fn(&mut T, &mut Context<T>) + 'static,
) -> AnyElement {
    let idx = menu_state.block_idx;
    let act_rc = Rc::new(on_action);
    let dismiss_rc = Rc::new(on_dismiss);
    let vp = window.viewport_size();
    let menu_w = 276.0;
    let menu_h = if editable { 304.0 } else { 52.0 };
    let (x, y) = clamp_popup_position(
        menu_state.x + 10.0,
        menu_state.y + 4.0,
        menu_w,
        menu_h,
        f32::from(vp.width),
        f32::from(vp.height),
    );

    let mut turn_row = div().flex().flex_wrap().gap_1().px_1().pb_1();
    if editable {
        for (i, (label, kind)) in [
            ("P", BlockConvertKind::Paragraph),
            ("H1", BlockConvertKind::Heading(1)),
            ("H2", BlockConvertKind::Heading(2)),
            ("H3", BlockConvertKind::Heading(3)),
            ("•", BlockConvertKind::Bullet),
            ("1.", BlockConvertKind::Ordered(1)),
            ("☐", BlockConvertKind::Checklist(false)),
            (">", BlockConvertKind::Blockquote),
            ("<>", BlockConvertKind::CodeBlock(String::new())),
            (
                "⊞",
                BlockConvertKind::Table {
                    rows: DEFAULT_TABLE_ROWS,
                    cols: DEFAULT_TABLE_COLS,
                },
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let cb = act_rc.clone();
            turn_row = turn_row.child(
                div()
                    .id(("blk-turn", i))
                    .min_w(px(26.0))
                    .h(px(24.0))
                    .px_1p5()
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .bg(theme.control_bg)
                    .hover(|s| s.bg(theme.primary_soft).text_color(theme.primary))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text_secondary)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        cb(this, idx, BlockMenuAction::Convert(kind.clone()), cx);
                    }))
                    .child(label),
            );
        }
    }

    let menu_item = |id: &'static str,
                     icon: &'static str,
                     label: &'static str,
                     shortcut: &'static str,
                     danger: bool,
                     action: BlockMenuAction| {
        let cb = act_rc.clone();
        let fg = if danger { theme.danger } else { theme.text };
        let icon_fg = if danger {
            theme.danger
        } else {
            theme.text_secondary
        };
        let hover_bg = if danger {
            theme.danger_soft
        } else {
            theme.control_hover_bg
        };
        div()
            .id(id)
            .h(px(30.0))
            .px_2()
            .rounded(px(6.0))
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                cb(this, idx, action.clone(), cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(svg_icon(icon, 14.0, icon_fg))
                    .child(div().text_size(px(12.5)).text_color(fg).child(label)),
            )
            .when(!shortcut.is_empty(), |el| {
                el.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.muted_subtle)
                        .child(shortcut),
                )
            })
    };

    let mut card = div()
        .id("block-action-menu")
        .occlude()
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(menu_w))
        .p_1p5()
        .rounded(px(10.0))
        .bg(theme.modal_bg)
        .border_1()
        .border_color(theme.border)
        .shadow(theme.modal_shadow())
        .flex()
        .flex_col()
        .gap_0p5()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .on_scroll(|_, _, cx| cx.stop_propagation());

    if editable {
        card = card
            .child(
                div()
                    .px_1p5()
                    .py_0p5()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted)
                    .child(locale.pick("Turn into", "转换为块类型")),
            )
            .child(turn_row)
            .child(div().h(px(1.0)).my_0p5().bg(theme.divider))
            .child(menu_item(
                "blk-move-up",
                "icons/chevron-up.svg",
                locale.pick("Move up", "上移一段"),
                "Alt+↑",
                false,
                BlockMenuAction::MoveUp,
            ))
            .child(menu_item(
                "blk-move-down",
                "icons/chevron-down.svg",
                locale.pick("Move down", "下移一段"),
                "Alt+↓",
                false,
                BlockMenuAction::MoveDown,
            ))
            .child(menu_item(
                "blk-duplicate",
                "icons/copy.svg",
                locale.pick("Duplicate", "复制副本"),
                "Ctrl+D",
                false,
                BlockMenuAction::Duplicate,
            ))
            .child(menu_item(
                "blk-insert-below",
                "icons/plus.svg",
                locale.pick("Insert paragraph below", "下方插入段落"),
                "",
                false,
                BlockMenuAction::InsertBelow,
            ))
            .child(div().h(px(1.0)).my_0p5().bg(theme.divider));
    }

    card = card.child(menu_item(
        "blk-copy-text",
        "icons/copy.svg",
        locale.pick("Copy block text", "复制此块文本"),
        "",
        false,
        BlockMenuAction::CopyText,
    ));
    if editable {
        card = card.child(menu_item(
            "blk-delete",
            "icons/trash.svg",
            locale.pick("Delete block", "删除此块"),
            "",
            true,
            BlockMenuAction::Delete,
        ));
    }

    div()
        .id("block-action-scrim")
        .occlude()
        .absolute()
        .inset_0()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener({
                let d = dismiss_rc.clone();
                move |this, _, _, cx| {
                    cx.stop_propagation();
                    d(this, cx);
                }
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener({
                let d = dismiss_rc.clone();
                move |this, _, _, cx| {
                    cx.stop_propagation();
                    d(this, cx);
                }
            }),
        )
        .on_scroll(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            dismiss_rc(this, cx);
        }))
        .child(card)
        .into_any_element()
}

/// Renders the contextual floating selection toolbar inspired by SiYuan/Memos.
pub(super) fn render_floating_selection_toolbar<T: 'static>(
    locale: crate::i18n_ui::UiLocale,
    theme: &DsTheme,
    cx: &Context<T>,
    on_action: RcArgCb<T, EditorToolbarAction>,
) -> AnyElement {
    let btn = |id: &'static str, tip: &'static str, action: EditorToolbarAction| {
        let cb = on_action.clone();
        div()
            .id(id)
            .min_w(px(26.0))
            .h(px(26.0))
            .px_1p5()
            .rounded(px(6.0))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.5))
            .text_color(theme.text)
            .hover(|s| s.bg(theme.primary_soft).text_color(theme.primary))
            .tooltip(hint(tip))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                cb(this, action.clone(), cx);
            }))
    };

    let pill = div()
        .id("floating-sel-toolbar")
        .occlude()
        .px_1p5()
        .py_1()
        .rounded(px(10.0))
        .bg(theme.modal_bg)
        .border_1()
        .border_color(theme.border)
        .shadow(theme.modal_shadow())
        .flex()
        .items_center()
        .gap_0p5()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            btn("fsel-bold", locale.pick("Bold  Ctrl+B", "粗体  Ctrl+B"), EditorToolbarAction::ToggleBold)
                .font_weight(FontWeight::BOLD)
                .child("B"),
        )
        .child(
            btn("fsel-italic", locale.pick("Italic  Ctrl+I", "斜体  Ctrl+I"), EditorToolbarAction::ToggleItalic)
                .italic()
                .child("I"),
        )
        .child(
            btn("fsel-under", locale.pick("Underline  Ctrl+U", "下划线  Ctrl+U"), EditorToolbarAction::ToggleUnderline)
                .underline()
                .child("U"),
        )
        .child(
            btn("fsel-strike", locale.pick("Strike  Ctrl+T", "删除线  Ctrl+T"), EditorToolbarAction::ToggleStrike)
                .line_through()
                .child("S"),
        )
        .child(tool_divider(theme))
        .child(
            btn("fsel-code", locale.pick("Inline code  Ctrl+E", "行内代码  Ctrl+E"), EditorToolbarAction::ToggleInlineCode)
                .font_weight(FontWeight::SEMIBOLD)
                .child("<>"),
        )
        .child(
            btn("fsel-hl", locale.pick("Highlight", "高亮"), EditorToolbarAction::ToggleHighlight)
                .font_weight(FontWeight::SEMIBOLD)
                .child("=="),
        )
        .child(
            btn("fsel-link", locale.pick("Link  Ctrl+K", "添加链接  Ctrl+K"), EditorToolbarAction::InsertLinkPrompt)
                .child(svg_icon("icons/link.svg", 14.0, theme.text_secondary)),
        )
        .child(tool_divider(theme))
        .child(
            btn("fsel-clear", locale.pick("Clear formatting", "清除格式"), EditorToolbarAction::ClearFormat)
                .child(svg_icon("icons/eraser.svg", 14.0, theme.text_secondary)),
        )
        .child(
            btn("fsel-copy", locale.pick("Copy plain text", "复制纯文本"), EditorToolbarAction::CopyPlainText)
                .child(svg_icon("icons/copy.svg", 14.0, theme.text_secondary)),
        )
        .child(tool_divider(theme))
        .child(
            btn(
                "fsel-ai",
                crate::ai_i18n::ai_t(locale, crate::ai_i18n::AiText::FloatingAiTooltip),
                EditorToolbarAction::Ai(crate::ai_state::AiAction::OpenRewrite),
            )
            .child(svg_icon("icons/sparkles.svg", 14.0, theme.primary)),
        )
        .child(
            btn(
                "fsel-translate",
                crate::ai_i18n::ai_t(locale, crate::ai_i18n::AiText::MenuTranslate),
                EditorToolbarAction::Ai(crate::ai_state::AiAction::OpenTranslate),
            )
            .child(svg_icon("icons/globe.svg", 14.0, theme.primary)),
        );

    div()
        .absolute()
        .top(px(8.0))
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .child(pill)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::clamp_popup_position;

    #[test]
    fn clamp_popup_position_places_flips_and_clamps_within_viewport() {
        assert_eq!(
            clamp_popup_position(120.0, 200.0, 276.0, 304.0, 1280.0, 800.0),
            (120.0, 200.0)
        );
        // Overflows bottom -> flips above anchor_y.
        assert_eq!(
            clamp_popup_position(120.0, 620.0, 276.0, 304.0, 1280.0, 800.0),
            (120.0, 316.0)
        );
        // Overflows right -> flips left of anchor_x.
        assert_eq!(
            clamp_popup_position(1100.0, 200.0, 276.0, 304.0, 1280.0, 800.0),
            (824.0, 200.0)
        );
        // Tiny viewport clamps safely to MARGIN.
        assert_eq!(
            clamp_popup_position(50.0, 50.0, 276.0, 304.0, 200.0, 200.0),
            (8.0, 8.0)
        );
    }
}
