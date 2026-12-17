//! Helper modals: Version History with diff/copy-as-new, NSX Transfer with file picker,
//! New Item, and shared `modal_shell`.

use crate::i18n_ui::{UiLocaleExt, tr};
use crate::state::{AppState, NewItemKind};
use crate::theme::DsTheme;
use crate::views::dialogs::{DialogAction, DialogUiState};
use crate::views::widgets::{close_icon_button, format_epoch, toggle_switch, ui_button};
use ds_sync::conflict::{DiffKind, diff_plain_lines};
use ds_types::id::ObjectId;
use gpui::{
    Context, FontWeight, InteractiveElement, MouseButton, ParentElement, Stateful,
    StatefulInteractiveElement, Styled, div, px,
};

pub fn render_history_card<T: 'static>(
    note_id: &ObjectId,
    state: &AppState,
    ui: &DialogUiState,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, DialogAction, &mut Context<T>) + Clone + 'static,
) -> Stateful<gpui::Div> {
    let locale = state.locale;
    let nid = note_id.clone();
    let versions = state.version_cache.get(note_id).cloned().unwrap_or_default();
    let mut body = modal_shell(
        "hist-modal-card",
        560.0,
        locale.pick("Version History", "历史版本"),
        theme,
        cx,
        on_action.clone(),
    );

    if versions.is_empty() {
        body = body.child(
            div()
                .p_3()
                .rounded(px(8.0))
                .bg(theme.control_bg)
                .text_size(px(13.5))
                .text_color(theme.muted)
                .child(locale.pick(
                    "Local snapshot — connect to Synology DSM to fetch full server revision history.",
                    "当前为本地快照 — 连接 Synology DSM 后可拉取完整服务器历史版本。",
                )),
        );
    } else {
        let mut list = div()
            .id("hist-ver-list")
            .max_h(px(220.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1p5();
        for (i, v) in versions.iter().enumerate() {
            let (vid, vid_copy, vid_sel, n1, n2) = (
                v.id.clone(),
                v.id.clone(),
                v.id.clone(),
                nid.clone(),
                nid.clone(),
            );
            let active = ui.selected_version_id.as_deref() == Some(v.id.as_str());
            list = list.child(
                div()
                    .id(("ver-row", i))
                    .p_2p5()
                    .rounded(px(8.0))
                    .bg(if active { theme.selected_bg } else { theme.control_bg })
                    .border_1()
                    .border_color(if active { theme.primary } else { theme.divider })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .cursor_pointer()
                    .on_click(cx.listener({
                        let cb = on_action.clone();
                        move |this, _, _, cx| cb(this, DialogAction::SelectVersion(vid_sel.clone()), cx)
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.5))
                            .text_color(theme.text)
                            .child(format!("v{} · {} · {}", v.version, v.author, format_epoch(v.mtime))),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_1p5()
                            .child(ui_button(("ver-copy", i), locale.pick("Copy New", "存为新笔记"), false, theme).on_click(cx.listener({
                                let cb = on_action.clone();
                                move |this, _, _, cx| cb(this, DialogAction::CopyVersionAsNew(n2.clone(), vid_copy.clone()), cx)
                            })))
                            .child(ui_button(("ver-res", i), tr(locale, "restore"), true, theme).on_click(cx.listener({
                                let cb = on_action.clone();
                                move |this, _, _, cx| cb(this, DialogAction::RestoreVersion(n1.clone(), vid.clone()), cx)
                            }))),
                    ),
            );
        }
        body = body.child(list);

        if let Some(sel_vid) = &ui.selected_version_id
            && let Some(ver) = versions.iter().find(|v| &v.id == sel_vid)
        {
            let cur_html = state.editor_doc.to_html();
            let ver_preview = ver.commit_msg.as_deref().unwrap_or("");
            let lines = diff_plain_lines(&cur_html, ver_preview);
            let mut diff_box = div()
                .id("ver-diff-box")
                .max_h(px(120.0))
                .overflow_y_scroll()
                .p_2()
                .rounded(px(8.0))
                .bg(theme.input_bg)
                .flex()
                .flex_col()
                .gap_0p5();
            for l in lines.into_iter().take(20) {
                let col = match l.kind {
                    DiffKind::Equal => theme.text_secondary,
                    DiffKind::LocalAdded => theme.primary,
                    DiffKind::ServerOnly => theme.success,
                };
                diff_box = diff_box.child(div().text_size(px(12.5)).text_color(col).child(l.text));
            }
            body = body.child(diff_box);
        }
    }
    body
}

pub fn render_nsx_card<T: 'static>(
    is_export: bool,
    state: &AppState,
    ui: &DialogUiState,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, DialogAction, &mut Context<T>) + Clone + 'static,
) -> Stateful<gpui::Div> {
    let locale = state.locale;
    let mut card = modal_shell(
        "nsx-modal-card",
        460.0,
        if is_export {
            tr(locale, "export_nsx")
        } else {
            tr(locale, "import_nsx")
        },
        theme,
        cx,
        on_action.clone(),
    )
    .child(
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().flex_1().min_w_0().child(ui.input.clone()))
            .child(ui_button("nsx-browse-btn", locale.pick("Browse...", "浏览..."), false, theme).on_click(cx.listener({
                let cb = on_action.clone();
                move |this, _, _, cx| cb(this, DialogAction::PickNsxPath(is_export), cx)
            }))),
    );

    if is_export {
        if nsx_secondary_input_masked(true) && !ui.secondary_input.read(cx).masked {
            ui.secondary_input.update(cx, |inp, cx| inp.set_masked(true, cx));
        }
        card = card
            .child(
                div()
                    .id("nsx-todos-toggle")
                    .flex()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .on_click(cx.listener({
                        let cb = on_action.clone();
                        move |this, _, _, cx| cb(this, DialogAction::ToggleNsxTodos, cx)
                    }))
                    .child(div().text_size(px(13.5)).text_color(theme.text_secondary).child(locale.pick("Include To-Do tasks", "包含待办任务")))
                    .child(toggle_switch(ui.nsx_include_todos, theme)),
            )
            .child(div().text_size(px(12.5)).text_color(theme.muted).child(locale.pick(
                "Passphrase for locked encrypted notes (optional):",
                "未解锁加密笔记的解密密码（可选）：",
            )))
            .child(ui.secondary_input.clone());
    }

    card.child(
        div()
            .flex()
            .justify_end()
            .gap_2()
            .child(ui_button("nsx-cancel", tr(locale, "cancel"), false, theme).on_click(cx.listener({
                let cb = on_action.clone();
                move |this, _, _, cx| cb(this, DialogAction::Close, cx)
            })))
            .child(ui_button("nsx-go", if is_export { tr(locale, "export_nsx") } else { tr(locale, "import_nsx") }, true, theme).on_click(cx.listener(move |this, _, _, cx| {
                on_action(this, DialogAction::ConfirmNsxTransfer(is_export), cx);
            }))),
    )
}

pub fn render_new_item_card<T: 'static>(
    kind: &NewItemKind,
    state: &AppState,
    ui: &DialogUiState,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, DialogAction, &mut Context<T>) + Clone + 'static,
) -> Stateful<gpui::Div> {
    let locale = state.locale;
    let k = kind.clone();
    let title = match kind {
        NewItemKind::Notebook => tr(locale, "new_notebook").to_owned(),
        NewItemKind::Stack => locale.pick("New Notebook Stack", "新建记事本组").to_owned(),
        NewItemKind::NotebookInStack(stack) => {
            if locale.is_cjk_zh() {
                format!("在「{stack}」中新建记事本")
            } else {
                format!("New Notebook in \"{stack}\"")
            }
        }
        NewItemKind::StackWithNotebook(_) => {
            locale.pick("Move to New Stack", "移入新建记事本组").to_owned()
        }
        NewItemKind::Tag => locale.pick("New Tag", "新建标签").to_owned(),
        NewItemKind::SmartNotebook | NewItemKind::AiSmartNotebook => {
            locale.pick("New Smart Notebook", "新建智能记事本").to_owned()
        }
    };
    let mut card = modal_shell("new-item-card", 380.0, &title, theme, cx, on_action.clone());
    if matches!(kind, NewItemKind::Stack) {
        card = card
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(theme.muted)
                            .child(locale.pick("Stack name", "记事本组名称")),
                    )
                    .child(ui.input.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(theme.muted)
                            .child(locale.pick("First notebook (optional)", "首个记事本名称（选填）")),
                    )
                    .child(ui.secondary_input.clone()),
            );
    } else {
        card = card.child(ui.input.clone());
    }
    if matches!(kind, NewItemKind::SmartNotebook) {
        card = card.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .p_2()
                .rounded(px(8.0))
                .bg(theme.primary_soft)
                .child(div().text_size(px(12.5)).text_color(theme.primary).child(locale.pick(
                    "Describe the notes you want in plain language",
                    "用自然语言描述想要筛选的笔记",
                )))
                .child(ui_button("ni-ai-smart", locale.pick("AI Build…", "AI 生成…"), false, theme).on_click(cx.listener({
                    let cb = on_action.clone();
                    move |this, _, _, cx| cb(this, DialogAction::Ai(crate::ai_state::AiAction::OpenSmartQuery), cx)
                }))),
        );
    }
    card.child(
        div()
            .flex()
            .justify_end()
            .gap_2()
            .child(ui_button("ni-cancel", tr(locale, "cancel"), false, theme).on_click(cx.listener({
                let cb = on_action.clone();
                move |this, _, _, cx| cb(this, DialogAction::Close, cx)
            })))
            .child(ui_button("ni-ok", locale.pick("Create", "创建"), true, theme).on_click(cx.listener(move |this, _, _, cx| {
                on_action(this, DialogAction::ConfirmNewItem(k.clone()), cx);
            }))),
    )
}

pub fn modal_shell<T: 'static>(
    id: &'static str,
    width: f32,
    title: &str,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, DialogAction, &mut Context<T>) + 'static,
) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .occlude()
        .w(px(width))
        .max_w_full()
        .max_h_full()
        .overflow_y_scroll()
        .p_5()
        .rounded(px(12.0))
        .bg(theme.modal_bg)
        .border_1()
        .border_color(theme.border)
        .shadow(theme.modal_shadow())
        .flex()
        .flex_col()
        .gap_3()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(div().text_size(px(17.0)).font_weight(FontWeight::BOLD).text_color(theme.text).child(title.to_owned()))
                .child(close_icon_button("dlg-x-close", theme, cx.listener(move |this, _, _, cx| {
                    on_action(this, DialogAction::Close, cx);
                }))),
        )
}

pub(crate) fn nsx_secondary_input_masked(is_export: bool) -> bool {
    is_export
}

#[cfg(test)]
mod tests {
    use super::nsx_secondary_input_masked;

    #[test]
    fn nsx_import_does_not_mask_secondary_input() {
        assert!(!nsx_secondary_input_masked(false));
    }

    #[test]
    fn nsx_export_masks_secondary_passphrase_input() {
        assert!(nsx_secondary_input_masked(true));
    }
}
