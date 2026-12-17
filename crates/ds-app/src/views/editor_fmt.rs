//! Single-line format controls and their overflow and font menus.

use crate::i18n_ui::UiLocaleExt;
use crate::rich_model::{BlockAlign, RichBlock};
use crate::state::{AppState, EditorMode};
use crate::theme::{
    DsTheme, EDITOR_FONT_PRESETS, editor_font_display_label, is_preset_editor_font,
    resolve_editor_font,
};
use crate::views::editor_toolbar::{EditorMenu, EditorToolbarAction as Action, ToolbarState, menu_panel};
use crate::views::widgets::{RcArgCb, menu_trigger_button, svg_icon, tool_button, tool_divider};
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, Div, FontFeatures, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, div, px,
};
use std::sync::Arc;

const KEY_WIDTH: f32 = 28.0;
const SEPARATOR_WIDTH: f32 = 9.0;
const MORE_WIDTH: f32 = 60.0;

struct FormatGroup {
    title: &'static str,
    priority: u8,
    width: f32,
    buttons: Div,
    inline: bool,
}

impl FormatGroup {
    fn new(title: &'static str, priority: u8, buttons: Vec<Stateful<Div>>) -> Self {
        Self {
            title,
            priority,
            width: buttons.len() as f32 * KEY_WIDTH,
            buttons: div().flex().flex_none().items_center().children(buttons),
            inline: false,
        }
    }

    fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }
}

/// Allocate whole groups by frequency, then draw them in their original reading order.
fn fit_groups(groups: &mut [FormatGroup], width: f32) -> bool {
    let available = width - 24.0;
    let total: f32 = groups.iter().map(|g| g.width + SEPARATOR_WIDTH).sum();
    let overflow = total - SEPARATOR_WIDTH > available;
    let mut room = if overflow { available - MORE_WIDTH } else { available + SEPARATOR_WIDTH };
    let mut ranked: Vec<_> = groups.iter_mut().collect();
    ranked.sort_by_key(|group| group.priority);
    for group in ranked {
        let required = group.width + SEPARATOR_WIDTH;
        group.inline = required <= room;
        if group.inline {
            room -= required;
        }
    }
    overflow
}

pub(super) fn render_format_bar<T: 'static>(
    state: &AppState,
    ui: ToolbarState,
    theme: &DsTheme,
    cx: &Context<T>,
    on_action: RcArgCb<T, Action>,
) -> (AnyElement, Option<AnyElement>) {
    let loc = state.locale;
    let is_md = matches!(state.editor_mode, EditorMode::MarkdownEdit | EditorMode::MarkdownSplit);
    let block = state.editor_doc.block(ui.active_block);
    let font_label = editor_font_display_label(state.settings.editor_font_family.as_deref(), loc);
    let click = |action: Action| {
        let cb = on_action.clone();
        cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            cb(this, action.clone(), cx);
        })
    };
    let button = |id, label: &'static str, action: Action| {
        let active = match (&action, block) {
            (Action::SetHeading(level), Some(RichBlock::Heading { level: current, .. })) if !is_md => level == current,
            (Action::SetAlign(al), Some(RichBlock::Table { alignments, .. })) if !is_md => {
                ui.active_table_cell.is_some_and(|(_, col)| {
                    alignments.get(col).copied().unwrap_or(BlockAlign::Left) == *al
                })
            }
            (Action::ToggleMenu(menu), _) => ui.menu == Some(*menu),
            _ => false,
        };
        let enabled = match action {
            Action::Undo => ui.undo_redo.0,
            Action::Redo => ui.undo_redo.1,
            _ => true,
        };
        tool_button(id, label, active, theme)
            .min_w(px(KEY_WIDTH)).size(px(KEY_WIDTH))
            .font_weight(FontWeight::SEMIBOLD)
            .when(enabled, |el| {
                el.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(click(action))
            })
            .when(!enabled, |el| el.opacity(0.4).cursor_default())
    };
    let icon = |id, path, label, action| {
        button(id, label, action).child(svg_icon(path, 16.0, theme.text_secondary))
    };

    let mut groups = vec![
        FormatGroup::new(loc.pick("History", "撤销"), 0, vec![
            icon("fmt-undo", "icons/undo.svg", loc.pick("Undo  Ctrl+Z", "撤销  Ctrl+Z"), Action::Undo),
            icon("fmt-redo", "icons/redo.svg", loc.pick("Redo  Ctrl+Y", "重做  Ctrl+Y"), Action::Redo),
        ]),
        FormatGroup::new(loc.pick("Font", "字体"), 1, vec![
            menu_trigger_button("fmt-font-family", loc.pick("Font family", "正文字体"), ui.menu == Some(EditorMenu::Font), theme)
                .h(px(KEY_WIDTH)).min_w(px(116.0)).w(px(116.0)).px_1().justify_between().font_weight(FontWeight::NORMAL)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(click(Action::ToggleMenu(EditorMenu::Font)))
                .child(div().min_w_0().truncate().child(font_label))
                .child(svg_icon("icons/chevron-down.svg", 14.0, theme.muted)),
        ]).width(116.0),
        FormatGroup::new(loc.pick("Size", "字号"), 4, vec![
            button("fmt-font-dec", loc.pick("Smaller text", "减小字号"), Action::AdjustFontSize(-1)).child("A-"),
            div().id("fmt-font-size-lbl").w(px(40.0)).text_center().text_size(px(12.0))
                .font_features(FontFeatures(Arc::new(vec![("tnum".to_owned(), 1)])))
                .text_color(theme.text_secondary).child(format!("{}px", state.settings.font_size.clamp(12, 32))),
            button("fmt-font-inc", loc.pick("Larger text", "增大字号"), Action::AdjustFontSize(1)).child("A+"),
        ]).width(96.0),
        FormatGroup::new(loc.pick("Style", "标题"), 5, vec![
            button("fmt-p", loc.pick("Paragraph  Ctrl+0", "正文  Ctrl+0"), Action::SetHeading(0)).child("P"),
            button("fmt-h1", loc.pick("Heading 1  Ctrl+1", "一级标题  Ctrl+1"), Action::SetHeading(1)).child("H1"),
            button("fmt-h2", loc.pick("Heading 2  Ctrl+2", "二级标题  Ctrl+2"), Action::SetHeading(2)).child("H2"),
            button("fmt-h3", loc.pick("Heading 3  Ctrl+3", "三级标题  Ctrl+3"), Action::SetHeading(3)).child("H3"),
        ]),
        FormatGroup::new(loc.pick("Text", "文本"), 2, vec![
            button("fmt-bold", loc.pick("Bold  Ctrl+B", "粗体  Ctrl+B"), Action::ToggleBold).font_weight(FontWeight::BOLD).child("B"),
            button("fmt-italic", loc.pick("Italic  Ctrl+I", "斜体  Ctrl+I"), Action::ToggleItalic).italic().child("I"),
            button("fmt-under", loc.pick("Underline  Ctrl+U", "下划线  Ctrl+U"), Action::ToggleUnderline).underline().child("U"),
            button("fmt-strike", loc.pick("Strike  Ctrl+T", "删除线  Ctrl+T"), Action::ToggleStrike).line_through().child("S"),
        ]),
        FormatGroup::new(loc.pick("Character", "字符"), 9, vec![
            button("fmt-sub", loc.pick("Subscript", "下标"), Action::ToggleSub).child("x₂"),
            button("fmt-sup", loc.pick("Superscript", "上标"), Action::ToggleSup).child("x²"),
            icon("fmt-clear", "icons/eraser.svg", loc.pick("Clear formatting", "清除格式"), Action::ClearFormat),
        ]),
        FormatGroup::new(loc.pick("Paragraph", "段落"), 8, vec![
            icon("fmt-al", "icons/align-left.svg", loc.pick("Align left", "左对齐"), Action::SetAlign(BlockAlign::Left)),
            icon("fmt-ac", "icons/align-center.svg", loc.pick("Align center", "居中对齐"), Action::SetAlign(BlockAlign::Center)),
            icon("fmt-ar", "icons/align-right.svg", loc.pick("Align right", "右对齐"), Action::SetAlign(BlockAlign::Right)),
            icon("fmt-ind-inc", "icons/indent.svg", loc.pick("Increase indent", "增加缩进"), Action::ChangeIndent(1)),
            icon("fmt-ind-dec", "icons/outdent.svg", loc.pick("Decrease indent", "减少缩进"), Action::ChangeIndent(-1)),
        ]),
        FormatGroup::new(loc.pick("Lists", "列表"), 6, vec![
            icon("fmt-bullet", "icons/list.svg", loc.pick("Bulleted list", "无序列表"), Action::InsertBullet),
            icon("fmt-ordered", "icons/ordered.svg", loc.pick("Numbered list", "有序列表"), Action::InsertOrdered),
            icon("fmt-check", "icons/todo.svg", loc.pick("Checklist", "任务清单"), Action::InsertChecklist),
        ]),
        FormatGroup::new(loc.pick("Insert", "插入"), 7, vec![
            icon(
                "fmt-table",
                "icons/table.svg",
                loc.pick("Insert table  Ctrl+Shift+T", "插入表格  Ctrl+Shift+T"),
                Action::ToggleMenu(EditorMenu::Table),
            ),
            icon("fmt-code", "icons/code.svg", loc.pick("Code block", "代码块"), Action::InsertCodeBlock),
            icon("fmt-hr", "icons/rule.svg", loc.pick("Horizontal rule", "水平分隔线"), Action::InsertHr),
        ]),
        FormatGroup::new(loc.pick("Links", "链接"), 3, vec![
            icon("fmt-link", "icons/link.svg", loc.pick("Link  Ctrl+K", "插入链接  Ctrl+K"), Action::InsertLinkPrompt),
            icon("fmt-attach", "icons/attach.svg", loc.pick("Attach file", "添加附件"), Action::AttachFilePicker),
        ]),
        FormatGroup::new(loc.pick("Mark", "标注"), 10, vec![
            button("fmt-inline-code", loc.pick("Inline code  Ctrl+E", "行内代码  Ctrl+E"), Action::ToggleInlineCode).child("<>"),
            icon("fmt-quote", "icons/quote.svg", loc.pick("Quote", "引用"), Action::ToggleBlockquote),
            button("fmt-highlight", loc.pick("Highlight", "高亮"), Action::ToggleHighlight).child("=="),
        ]),
    ];
    let overflow = fit_groups(&mut groups, ui.width);
    let mut strip = div().id("editor-fmt-bar")
        .h(px(44.0)).px_3().flex_none().flex().items_center()
        .bg(theme.list_bg).border_b_1().border_color(theme.divider);
    let show_panel = overflow && ui.menu == Some(EditorMenu::Format);
    let mut panel = show_panel.then(|| {
        menu_panel("extra-format-menu", theme).w(px(260.0)).top(px(100.0)).right(px(12.0))
    });
    let mut first = true;
    for group in groups {
        if group.inline {
            if !first {
                strip = strip.child(tool_divider(theme));
            }
            first = false;
            strip = strip.child(group.buttons);
        } else if let Some(menu) = panel.as_mut() {
            menu.extend([div().flex().flex_none().items_center().justify_between().h(px(36.0)).px_2()
                .child(div().text_size(px(12.0)).text_color(theme.muted).child(group.title))
                .child(group.buttons).into_any_element()]);
        }
    }
    if overflow {
        strip = strip.child(div().flex_1()).child(tool_divider(theme)).child(
            menu_trigger_button("fmt-more", loc.pick("More formatting", "更多格式"), show_panel, theme)
                .w(px(MORE_WIDTH)).gap_1()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(click(Action::ToggleMenu(EditorMenu::Format)))
                .child(loc.pick("More", "更多"))
                .child(svg_icon("icons/chevron-down.svg", 14.0, theme.muted)),
        );
    }
    (strip.into_any_element(), panel.map(IntoElement::into_any_element))
}

pub(super) fn render_font_menu_popover<T: 'static>(
    state: &AppState,
    theme: &DsTheme,
    cx: &Context<T>,
    on_action: RcArgCb<T, Action>,
) -> AnyElement {
    let locale = state.locale;
    let active = state.settings.editor_font_family.as_deref();
    let mut menu = menu_panel("editor-font-popover", theme)
        .top(px(100.0))
        .left(px(76.0))
        .w(px(236.0))
        .max_h(px(360.0))
        .overflow_y_scroll()
        .on_scroll(|_, _, cx| cx.stop_propagation());
    let default: (Option<String>, SharedString) =
        (None, locale.pick("Default", "默认字体").into());
    let presets = EDITOR_FONT_PRESETS
        .iter()
        .map(|&(id, zh, en)| (Some(id.to_owned()), SharedString::from(locale.pick(en, zh))));
    let custom_opt: Option<(Option<String>, SharedString)> = active
        .filter(|f| !f.trim().is_empty() && !is_preset_editor_font(f))
        .map(|f| {
            (
                Some(f.trim().to_owned()),
                SharedString::from(format!("{}: {}", locale.pick("Custom", "自定义"), f.trim())),
            )
        });
    for (i, (family, label)) in std::iter::once(default)
        .chain(presets)
        .chain(custom_opt)
        .enumerate()
    {
        let selected = match (active, family.as_deref()) {
            (None, None) => true,
            (Some(a), Some(f)) => a.eq_ignore_ascii_case(f),
            _ => false,
        };
        let font_for_preview = resolve_editor_font(theme.reading_family(family.as_deref()));
        let cb = on_action.clone();
        menu = menu.child(
            div()
                .id(("font-opt", i))
                .h(px(32.0))
                .px_2()
                .flex_none()
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_between()
                .cursor_pointer()
                .when(selected, |el| el.bg(theme.primary_soft))
                .hover(|s| s.bg(theme.control_hover_bg))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    cb(this, Action::SetFontFamily(family.clone()), cx);
                }))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font(font_for_preview)
                        .text_size(px(14.0))
                        .text_color(if selected { theme.primary } else { theme.text })
                        .child(label),
                )
                .when(selected, |el| el.child(svg_icon("icons/check.svg", 14.0, theme.primary))),
        );
    }
    let cb_custom = on_action;
    menu = menu
        .child(div().h(px(1.0)).my_1().bg(theme.divider).flex_none())
        .child(
            div()
                .id("font-opt-custom-settings")
                .h(px(32.0))
                .px_2()
                .flex_none()
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_between()
                .cursor_pointer()
                .hover(|s| s.bg(theme.control_hover_bg))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    cb_custom(this, Action::OpenCustomFontSettings, cx);
                }))
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(theme.primary)
                        .child(locale.pick("Custom font...", "自定义字体...")),
                )
                .child(svg_icon("icons/sliders.svg", 13.0, theme.primary)),
        );
    menu.into_any_element()
}
