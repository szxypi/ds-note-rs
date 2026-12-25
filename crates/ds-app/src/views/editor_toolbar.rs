//! Editor top action bar delegating formatting controls to `editor_fmt`.

use crate::ai_i18n::{AiText, ai_t};
use crate::ai_state::AiAction;
use crate::i18n_ui::{UiLocaleExt, tr};
use crate::rich_model::BlockAlign;
use crate::state::{AppState, EditorMode, SidebarNav};
use crate::theme::DsTheme;
pub use crate::views::editor_fmt_actions::apply_formatting_action;
use crate::views::editor_fmt::{render_font_menu_popover, render_format_bar};
use crate::views::editor_table_ui::render_table_picker_popover;
use crate::views::widgets::{RcArgCb, menu_trigger_button, svg_icon, tool_button, tool_divider};
use gpui::prelude::FluentBuilder;
use ds_types::id::ObjectId;
use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, StatefulInteractiveElement, Styled, div, px,
};

/// Actions emitted by the editor toolbar into the root shell.
#[derive(Debug, Clone)]
pub enum EditorToolbarAction {
    SaveNow,
    ToggleFavorite(ObjectId),
    OpenCopyMove(ObjectId, bool),
    OpenInfo(ObjectId),
    OpenVersionHistory(ObjectId),
    ToggleEncrypt(ObjectId),
    LockNote(ObjectId),
    OpenShare(ObjectId),
    ToggleNoteTodos,
    CopyPlainText,
    ExportMarkdown(ObjectId),
    ExportHtml(ObjectId),
    PrintNote(ObjectId),
    OpenInWindow(ObjectId),
    DeleteOrRestore(ObjectId),
    Undo,
    Redo,
    SetHeading(u8),
    SetAlign(BlockAlign),
    ChangeIndent(i16),
    ToggleBold,
    ToggleItalic,
    ToggleUnderline,
    ToggleStrike,
    ToggleSub,
    ToggleSup,
    ToggleInlineCode,
    ToggleBlockquote,
    ToggleHighlight,
    ClearFormat,
    InsertChecklist,
    InsertBullet,
    InsertOrdered,
    InsertTable,
    PreviewTableSize { rows: usize, cols: usize },
    AdjustTablePickerSize { d_rows: isize, d_cols: isize },
    InsertTableSized { rows: usize, cols: usize },
    InsertCodeBlock,
    InsertHr,
    InsertLinkPrompt,
    AttachFilePicker,
    ToggleFindBar,
    ToggleZen,
    SetFontFamily(Option<String>),
    OpenCustomFontSettings,
    ToggleMenu(EditorMenu),
    SetFontSize(u8),
    AdjustFontSize(i8),
    SetEditorMode(EditorMode),
    Ai(AiAction),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EditorMenu {
    Actions,
    Format,
    Font,
    Table,
    Ai,
}

#[derive(Clone, Copy)]
pub(super) struct ToolbarState {
    pub width: f32,
    pub menu: Option<EditorMenu>,
    pub undo_redo: (bool, bool),
    pub active_block: usize,
    pub active_table_cell: Option<(usize, usize)>,
    pub table_picker_size: (usize, usize),
    pub editable: bool,
}

/// Width of one icon button and the gap beside it.
const TOOL_BUTTON_SLOT: f32 = 36.0;

/// Whether an editor bar `width` wide has room for the Zen button.
///
/// The thresholds are the summed widths of the other bar items in each layout.
fn zen_fits_in_bar(width: f32, zh: bool, lock_button: bool) -> bool {
    let lock = if lock_button { TOOL_BUTTON_SLOT } else { 0.0 };
    let compact = width < if zh { 600.0 } else { 650.0 };
    let needed = match (compact, zh) {
        // The save button gains its label at 520px.
        (true, true) => if width < 520.0 { 448.0 } else { 492.0 },
        (true, false) => if width < 520.0 { 492.0 } else { 532.0 },
        (false, true) => 636.0 + lock,
        // Operation buttons gain their labels at 1080px.
        (false, false) => lock + if width < 1080.0 { 688.0 } else { 1080.0 },
    };
    width >= needed
}

/// The overlay is painted after the scrollable editor to keep every command reachable.
pub(super) fn render_editor_toolbar<T: 'static>(
    state: &AppState,
    ui: ToolbarState,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: RcArgCb<T, EditorToolbarAction>,
) -> (AnyElement, Option<AnyElement>) {
    use EditorToolbarAction as Action;
    let Some(note) = &state.active_note else {
        return (div().into_any_element(), None);
    };
    let loc = state.locale;
    let id = &note.object_id;
    let favorite = state.is_note_favorite(id);
    let dirty = state.editor_dirty;
    let can_read = !note.encrypt || state.unlocked_notes.contains_key(id);
    let open_window = loc.pick("Open in new window", "在新窗口打开");
    let compact = ui.width < if loc.is_cjk_zh() { 600.0 } else { 650.0 };
    let wide = ui.width >= 900.0;
    let zen_label = loc.pick("Zen mode (double-click blank area)", "禅模式（双击空白处）");
    let lock_button = note.encrypt && can_read && !compact;
    let all_fit = zen_fits_in_bar(ui.width, loc.is_cjk_zh(), lock_button);
    // Where the bar is one button short, Share moves to the menu and Zen keeps its place.
    let zen_in_bar = all_fit
        || (!compact && zen_fits_in_bar(ui.width + TOOL_BUTTON_SLOT, loc.is_cjk_zh(), lock_button));
    let share_in_bar = !compact && (all_fit || !zen_in_bar || !can_read);
    let save_label = if dirty { loc.pick("Save", "保存") } else { loc.pick("Saved", "已保存") };
    let click = |action: Action| {
        let cb = on_action.clone();
        cx.listener(move |this, _, _, cx| cb(this, action.clone(), cx))
    };
    let icon = |key, path, label: &'static str, active, action| {
        tool_button(key, label, active, theme)
            .on_click(click(action))
            .child(svg_icon(path, 16.0, if active { theme.primary } else { theme.text_secondary }))
    };

    let mut bar = div()
        .id("note-actions")
        .flex_none()
        .h(px(60.0))
        .px_3()
        .border_b_1()
        .border_color(theme.divider)
        .flex()
        .items_center()
        .gap_1()
        .child(
            tool_button(
                "ed-fav-btn",
                if favorite { loc.pick("Remove from favorites", "取消收藏") } else { loc.pick("Add to favorites", "添加到收藏") },
                false, theme,
            )
            .on_click(click(Action::ToggleFavorite(id.clone())))
            .child(svg_icon("icons/star.svg", 18.0, if favorite { theme.warning } else { theme.text_secondary })),
        )
        .child(
            tool_button("ed-save-status", loc.pick("Save  Ctrl+S", "保存  Ctrl+S"), dirty, theme)
                .on_click(click(Action::SaveNow))
                .text_color(if dirty { theme.primary } else { theme.muted })
                .child(svg_icon(if dirty { "icons/note.svg" } else { "icons/check.svg" },
                    15.0, if dirty { theme.primary } else { theme.success }))
                .when(ui.width >= 520.0, |el| el.px_2().child(save_label)),
        );

    let operations = [
        ("ed-copy-btn", "icons/copy.svg", loc.pick("Copy to", "复制到"), Action::OpenCopyMove(id.clone(), false)),
        ("ed-move-btn", "icons/move.svg", loc.pick("Move to", "移动到"), Action::OpenCopyMove(id.clone(), true)),
        ("ed-info-btn", "icons/info.svg", loc.pick("Info", "信息"), Action::OpenInfo(id.clone())),
        ("ed-history-btn", "icons/history.svg", loc.pick("History", "历史版本"), Action::OpenVersionHistory(id.clone())),
    ];
    if wide {
        bar = bar.child(tool_divider(theme));
        for (key, path, label, action) in &operations {
            bar = bar.child(
                icon(*key, *path, label, false, action.clone())
                    .when(ui.width >= 1080.0, |el| el.px_2().child(*label)),
            );
        }
    }

    let mut modes = div()
        .flex_none().flex().items_center()
        .p(px(3.0)).gap_0p5().rounded(px(8.0)).bg(theme.control_bg);
    for (key, mode, label) in [
        ("ed-mode-rich", EditorMode::RichText, loc.pick("Rich text", "富文本")),
        ("ed-mode-md", EditorMode::MarkdownEdit, if compact { "MD" } else { loc.pick("Markdown", "MD 编辑") }),
        ("ed-mode-prev", EditorMode::MarkdownPreview, loc.pick("Preview", "预览")),
        ("ed-mode-split", EditorMode::MarkdownSplit, loc.pick("Split", "分屏")),
    ] {
        let selected = mode == state.editor_mode;
        modes = modes.child(
            div().id(key).aria_selected(selected)
                .flex().flex_none().items_center().justify_center().cursor_pointer()
                .h(px(28.0)).px(px(if compact { 8.0 } else { 12.0 }))
                .rounded(px(6.0)).text_size(px(13.0))
                .when(selected, |el| {
                    el.bg(theme.card_bg).shadow(theme.card_shadow())
                        .text_color(theme.primary).font_weight(FontWeight::SEMIBOLD)
                })
                .when(!selected, |el| el.text_color(theme.text_secondary).hover(|s| s.bg(theme.control_hover_bg)))
                .on_click(click(Action::SetEditorMode(mode)))
                .child(label),
        );
    }

    let additional = [
        ("ed-todo-btn", "icons/todo.svg", loc.pick("Linked tasks", "关联待办"), state.note_todo_drawer_open, Action::ToggleNoteTodos),
        ("ed-share-btn", "icons/share.svg", loc.pick("Share", "共享笔记"), false, Action::OpenShare(id.clone())),
    ];
    bar = bar.child(div().flex_1()).child(modes).child(tool_divider(theme));
    if can_read && zen_in_bar {
        bar = bar.child(icon("ed-zen-btn", "icons/zen.svg", zen_label, false, Action::ToggleZen));
    }
    bar = bar.child(icon("ed-find-btn", "icons/search.svg", loc.pick("Find  Ctrl+F", "查找  Ctrl+F"),
            state.find_in_note_open, Action::ToggleFindBar))
        .child(
            menu_trigger_button("ed-ai-btn", loc.pick("AI assistant", "AI 助手"), ui.menu == Some(EditorMenu::Ai), theme)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(click(Action::ToggleMenu(EditorMenu::Ai)))
                .child(svg_icon(
                    "icons/sparkles.svg",
                    16.0,
                    if ui.menu == Some(EditorMenu::Ai) { theme.primary } else { theme.text_secondary },
                )),
        );
    if !compact {
        for (key, path, label, active, action) in
            additional.iter().filter(|item| share_in_bar || item.0 != "ed-share-btn")
        {
            bar = bar.child(icon(*key, *path, label, *active, action.clone()));
        }
    }
    if wide && can_read {
        bar = bar.child(icon("ed-popout-btn", "icons/external.svg", open_window, false, Action::OpenInWindow(id.clone())));
    }
    if note.encrypt && can_read && !compact {
        bar = bar.child(icon(
            "ed-lock-now-bar-btn",
            "icons/lock.svg",
            loc.pick("Lock note now", "立即锁定加密笔记"),
            false,
            Action::LockNote(id.clone()),
        ));
    }
    bar = bar.child(
        menu_trigger_button("ed-more-btn", loc.pick("More actions", "更多操作"), ui.menu == Some(EditorMenu::Actions), theme)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(click(Action::ToggleMenu(EditorMenu::Actions)))
            .child(svg_icon(
                "icons/more.svg",
                16.0,
                if ui.menu == Some(EditorMenu::Actions) { theme.primary } else { theme.text_secondary },
            )),
    );

    let mut toolbar = div().flex().flex_none().flex_col().child(bar);
    let mut overlay = None;
    if ui.menu == Some(EditorMenu::Actions) {
        let restore = state.nav == SidebarNav::RecycleBin;
        let mut menu = menu_panel("note-actions-menu", theme)
            .top(px(50.0)).right(px(12.0)).w(px(224.0)).max_h(gpui::relative(0.84));
        let item = |key: &'static str, path, label: &'static str, action: Action| {
            let danger = matches!(action, Action::DeleteOrRestore(_)) && !restore;
            let cb = on_action.clone();
            div().id(key).h(px(32.0)).flex_none().px_2().rounded(px(6.0))
                .flex().items_center().gap_2().cursor_pointer()
                .text_size(px(13.0)).text_color(if danger { theme.danger } else { theme.text })
                .hover(|s| s.bg(if danger { theme.danger_soft } else { theme.control_hover_bg }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    cb(this, action.clone(), cx);
                }))
                .child(svg_icon(path, 16.0, if danger { theme.danger } else { theme.text_secondary }))
                .child(label)
        };
        if !wide {
            for (key, path, label, action) in operations {
                menu = menu.child(item(key, path, label, action));
            }
        }
        if can_read && !zen_in_bar {
            menu = menu.child(item("ed-zen-menu-item", "icons/zen.svg", zen_label, Action::ToggleZen));
        }
        for (key, path, label, _, action) in additional {
            if compact || (!share_in_bar && key == "ed-share-btn") {
                menu = menu.child(item(key, path, label, action));
            }
        }
        let divider = || div().h(px(1.0)).my_1().flex_none().bg(theme.divider);
        let lock = if note.encrypt { tr(loc, "decrypt") } else { tr(loc, "encrypt") };
        menu = menu
            .when(note.encrypt && can_read, |el| {
                el.child(item(
                    "ed-lock-now-btn",
                    "icons/lock.svg",
                    loc.pick("Lock now", "立即锁定"),
                    Action::LockNote(id.clone()),
                ))
            })
            .child(item("ed-enc-btn", "icons/lock.svg", lock, Action::ToggleEncrypt(id.clone())))
            .when(!wide && can_read, |el| {
                el.child(item("ed-popout-btn", "icons/external.svg", open_window, Action::OpenInWindow(id.clone())))
            })
            .child(divider())
            .child(item("ed-copy-plain-btn", "icons/copy.svg", loc.pick("Copy plain text", "复制纯文本"), Action::CopyPlainText))
            .child(item("ed-md-btn", "icons/export.svg", loc.pick("Export Markdown", "导出 Markdown"), Action::ExportMarkdown(id.clone())))
            .child(item("ed-html-btn", "icons/export.svg", loc.pick("Export HTML", "导出 HTML"), Action::ExportHtml(id.clone())))
            .child(item("ed-print-btn", "icons/print.svg", loc.pick("Print", "打印"), Action::PrintNote(id.clone())))
            .child(divider())
            .child(item("ed-del-btn", if restore { "icons/restore.svg" } else { "icons/trash.svg" },
                if restore { loc.pick("Restore", "还原笔记") } else { loc.pick("Move to recycle bin", "移入回收站") },
                Action::DeleteOrRestore(id.clone())));
        overlay = Some(menu.into_any_element());
    }
    if ui.menu == Some(EditorMenu::Ai) {
        overlay = Some(render_ai_menu(state, note.encrypt, theme, cx, on_action.clone()));
    }
    if ui.editable && state.editor_mode != EditorMode::MarkdownPreview {
        let (strip, extra) = render_format_bar(state, ui, theme, cx, on_action.clone());
        toolbar = toolbar.child(strip);
        if ui.menu == Some(EditorMenu::Font) {
            overlay = Some(render_font_menu_popover(state, theme, cx, on_action.clone()));
        } else if ui.menu == Some(EditorMenu::Table) {
            overlay = Some(render_table_picker_popover(
                state,
                ui.table_picker_size,
                theme,
                cx,
                on_action.clone(),
            ));
        } else if ui.menu == Some(EditorMenu::Format) {
            overlay = extra;
        }
    }
    let overlay = overlay.zip(ui.menu).map(|(panel, menu)| {
        div().id("editor-menu-scrim").absolute().inset_0().occlude()
            .on_mouse_down_out(cx.listener({
                let cb = on_action.clone();
                move |this, _, _, cx| cb(this, Action::ToggleMenu(menu), cx)
            }))
            .on_click(click(Action::ToggleMenu(menu)))
            .child(panel)
            .into_any_element()
    });
    (toolbar.into_any_element(), overlay)
}

fn render_ai_menu<T: 'static>(
    state: &AppState,
    encrypted: bool,
    theme: &DsTheme,
    cx: &Context<T>,
    on_action: RcArgCb<T, EditorToolbarAction>,
) -> AnyElement {
    let loc = state.locale;
    let mut menu = menu_panel("editor-ai-menu", theme).top(px(50.0)).right(px(12.0)).w(px(248.0));
    if encrypted {
        return menu
            .child(
                div().p_2().rounded(px(6.0)).bg(theme.warning_soft).flex().items_start().gap_2()
                    .child(svg_icon("icons/lock.svg", 14.0, theme.warning))
                    .child(div().flex_1().text_size(px(12.5)).text_color(theme.warning).child(
                        ai_t(loc, AiText::EncryptedNoteBanner),
                    )),
            )
            .into_any_element();
    }
    let items = [
        ("ed-ai-rewrite", "icons/sparkles.svg", ai_t(loc, AiText::MenuRewrite), AiAction::OpenRewrite),
        ("ed-ai-translate", "icons/globe.svg", ai_t(loc, AiText::MenuTranslate), AiAction::OpenTranslate),
        ("ed-ai-title", "icons/type.svg", ai_t(loc, AiText::MenuTitleSummary), AiAction::OpenTitleSummary),
        ("ed-ai-todos", "icons/todo.svg", ai_t(loc, AiText::MenuExtractTodos), AiAction::OpenExtractTodos),
        ("ed-ai-tags", "icons/tag.svg", ai_t(loc, AiText::MenuAutoTag), AiAction::OpenAutoTag),
    ];
    for (key, path, label, action) in items {
        let cb = on_action.clone();
        menu = menu.child(
            div().id(key).h(px(32.0)).flex_none().px_2().rounded(px(6.0))
                .flex().items_center().gap_2().cursor_pointer()
                .text_size(px(13.0)).text_color(theme.text)
                .hover(|s| s.bg(theme.control_hover_bg))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    cb(this, EditorToolbarAction::Ai(action.clone()), cx);
                }))
                .child(svg_icon(path, 15.0, theme.primary))
                .child(label),
        );
    }
    menu.into_any_element()
}

pub(super) fn menu_panel(id: &'static str, theme: &DsTheme) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .absolute()
        .max_h(gpui::relative(0.70))
        .overflow_y_scroll()
        .p_1p5()
        .rounded(px(10.0))
        .bg(theme.modal_bg)
        .border_1()
        .border_color(theme.border)
        .shadow(theme.modal_shadow())
        .flex()
        .flex_col()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}
