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
    let is_connected = state.server_info.is_some() && !state.offline_demo_mode;
    let remote_versions = state.version_cache.get(note_id).cloned().unwrap_or_default();
    let local_versions = state
        .local_version_cache
        .get(note_id)
        .cloned()
        .unwrap_or_default();
    let mut body = modal_shell(
        "hist-modal-card",
        640.0,
        locale.pick("Version History", "历史版本"),
        theme,
        cx,
        on_action.clone(),
    );

    if ui.version_history_loading {
        body = body.child(
            div()
                .p_2p5()
                .rounded(px(8.0))
                .bg(theme.control_bg)
                .text_size(px(13.0))
                .text_color(theme.muted)
                .child(locale.pick(
                    "Loading revision history from Synology DSM...",
                    "正在从 Synology DSM 拉取历史版本...",
                )),
        );
    } else if let Some(err) = &ui.version_history_error {
        let nid_retry = nid.clone();
        body = body.child(
            div()
                .p_2p5()
                .rounded(px(8.0))
                .bg(theme.control_bg)
                .border_1()
                .border_color(theme.danger)
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.5))
                        .text_color(theme.danger)
                        .child(format!(
                            "{}: {}",
                            locale.pick("Failed to load server versions", "拉取服务器历史版本失败"),
                            err
                        )),
                )
                .child(
                    ui_button("hist-retry-btn", locale.pick("Retry", "重试"), false, theme)
                        .on_click(cx.listener({
                            let cb = on_action.clone();
                            move |this, _, _, cx| {
                                cb(this, DialogAction::RefreshVersions(nid_retry.clone()), cx);
                            }
                        })),
                ),
        );
    }

    if remote_versions.is_empty() && local_versions.is_empty() && !ui.version_history_loading {
        let msg = if is_connected {
            locale.pick(
                "No revision history recorded for this note yet. Edits saved from now on will automatically create versions.",
                "此笔记暂无历史版本记录（后续编辑并保存后将自动生成历史版本）。",
            )
        } else {
            locale.pick(
                "Not connected to Synology DSM and no local snapshots yet. Saving edits creates local snapshots automatically.",
                "当前未连接 Synology DSM，且此笔记暂无本地快照。编辑保存后会自动生成本地快照，连接 DSM 后可拉取完整服务器历史版本。",
            )
        };
        let nid_ref = nid.clone();
        let mut empty_row = div()
            .p_3()
            .rounded(px(8.0))
            .bg(theme.control_bg)
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .text_size(px(13.0))
                    .text_color(theme.muted)
                    .child(msg),
            );
        if is_connected && ui.version_history_error.is_none() {
            empty_row = empty_row.child(
                ui_button("hist-refresh-empty", locale.pick("Refresh", "刷新"), false, theme)
                    .on_click(cx.listener({
                        let cb = on_action.clone();
                        move |this, _, _, cx| {
                            cb(this, DialogAction::RefreshVersions(nid_ref.clone()), cx);
                        }
                    })),
            );
        }
        body = body.child(empty_row);
        return body;
    }

    if !remote_versions.is_empty() {
        let nid_ref = nid.clone();
        body = body.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text_secondary)
                        .child(locale.pick("Server Versions (Synology DSM)", "服务器历史版本 (Synology DSM)")),
                )
                .child(
                    ui_button("hist-refresh-btn", locale.pick("Refresh", "刷新"), false, theme)
                        .on_click(cx.listener({
                            let cb = on_action.clone();
                            move |this, _, _, cx| {
                                cb(this, DialogAction::RefreshVersions(nid_ref.clone()), cx);
                            }
                        })),
                ),
        );
        let mut list = div()
            .id("hist-ver-list")
            .max_h(px(180.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1p5();
        for (i, v) in remote_versions.iter().enumerate() {
            let ver_key = if v.version.trim().is_empty() {
                v.id.clone()
            } else {
                v.version.clone()
            };
            let (vid, vid_copy, vid_sel, n1, n2) = (
                ver_key.clone(),
                ver_key.clone(),
                ver_key.clone(),
                nid.clone(),
                nid.clone(),
            );
            let active = ui.selected_version_id.as_deref() == Some(ver_key.as_str());
            let author = if v.author.trim().is_empty() {
                locale.pick("Unknown", "未知用户")
            } else {
                v.author.trim()
            };
            let device = extract_version_device(v.commit_msg.as_deref())
                .unwrap_or_else(|| "DSM".to_owned());
            let label = format!(
                "{} · {} · {} ({})",
                format_epoch(v.mtime),
                author,
                device,
                short_version_label(&ver_key)
            );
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
                            .text_size(px(13.0))
                            .text_color(theme.text)
                            .child(label),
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
    }

    if !local_versions.is_empty() {
        body = body.child(
            div()
                .text_size(px(12.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text_secondary)
                .child(locale.pick("Local Pre-Edit Snapshots", "本地修改快照")),
        );
        let mut local_list = div()
            .id("hist-local-list")
            .max_h(px(if remote_versions.is_empty() { 180.0 } else { 130.0 }))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1p5();
        for (i, snap) in local_versions.iter().enumerate() {
            let snap_key = format!("local:{}", snap.id);
            let (sk1, sk2, sk_sel, n1, n2) = (
                snap_key.clone(),
                snap_key.clone(),
                snap_key.clone(),
                nid.clone(),
                nid.clone(),
            );
            let active = ui.selected_version_id.as_deref() == Some(snap_key.as_str());
            let title_disp = if snap.title.trim().is_empty() {
                tr(locale, "untitled_note")
            } else {
                snap.title.trim()
            };
            let label = format!(
                "{} · {} · {}",
                format_epoch(snap.mtime),
                title_disp,
                snap.device
            );
            local_list = local_list.child(
                div()
                    .id(("lver-row", i))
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
                        move |this, _, _, cx| cb(this, DialogAction::SelectVersion(sk_sel.clone()), cx)
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.0))
                            .text_color(theme.text)
                            .child(label),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_1p5()
                            .child(ui_button(("lver-copy", i), locale.pick("Copy New", "存为新笔记"), false, theme).on_click(cx.listener({
                                let cb = on_action.clone();
                                move |this, _, _, cx| cb(this, DialogAction::CopyVersionAsNew(n2.clone(), sk2.clone()), cx)
                            })))
                            .child(ui_button(("lver-res", i), tr(locale, "restore"), true, theme).on_click(cx.listener({
                                let cb = on_action.clone();
                                move |this, _, _, cx| cb(this, DialogAction::RestoreVersion(n1.clone(), sk1.clone()), cx)
                            }))),
                    ),
            );
        }
        body = body.child(local_list);
    }

    if let Some(sel_vid) = &ui.selected_version_id {
        let mut diff_box = div()
            .id("ver-diff-box")
            .max_h(px(150.0))
            .overflow_y_scroll()
            .p_2p5()
            .rounded(px(8.0))
            .bg(theme.input_bg)
            .flex()
            .flex_col()
            .gap_0p5();
        if let Some(raw_snap_id) = sel_vid.strip_prefix("local:") {
            if let Ok(snap_id) = raw_snap_id.parse::<i64>()
                && let Some(snap) = local_versions.iter().find(|v| v.id == snap_id)
            {
                diff_box = append_version_diff_preview(
                    diff_box,
                    state,
                    note_id,
                    &snap.title,
                    &snap.content,
                    snap.encrypt,
                    locale,
                    theme,
                );
            }
        } else if ui.version_preview_loading {
            diff_box = diff_box.child(
                div()
                    .text_size(px(12.5))
                    .text_color(theme.muted)
                    .child(locale.pick("Loading version content...", "正在加载历史版本内容...")),
            );
        } else if let Some(perr) = &ui.version_preview_error {
            diff_box = diff_box.child(
                div()
                    .text_size(px(12.5))
                    .text_color(theme.danger)
                    .child(format!(
                        "{}: {}",
                        locale.pick("Failed to load version content", "加载历史版本内容失败"),
                        perr
                    )),
            );
        } else if let Some(ver_note) = state
            .version_content_cache
            .get(&(nid.clone(), sel_vid.clone()))
        {
            diff_box = append_version_diff_preview(
                diff_box,
                state,
                note_id,
                &ver_note.title,
                &ver_note.content,
                ver_note.encrypt,
                locale,
                theme,
            );
        } else if remote_versions.iter().any(|v| v.version == *sel_vid || v.id == *sel_vid) {
            diff_box = diff_box.child(
                div()
                    .text_size(px(12.5))
                    .text_color(theme.muted)
                    .child(locale.pick(
                        "Click a version row to compare content changes.",
                        "点击版本条目即可对比内容差异。",
                    )),
            );
        }
        body = body.child(diff_box);
    }

    body
}

#[allow(clippy::too_many_arguments)]
fn append_version_diff_preview(
    mut diff_box: Stateful<gpui::Div>,
    state: &AppState,
    note_id: &ObjectId,
    hist_title: &str,
    hist_raw_content: &str,
    hist_encrypted: bool,
    locale: crate::i18n_ui::UiLocale,
    theme: &DsTheme,
) -> Stateful<gpui::Div> {
    let cur_locked = state
        .active_note
        .as_ref()
        .is_some_and(|n| n.encrypt && !state.unlocked_notes.contains_key(&n.object_id));
    let resolved_hist_html = if hist_encrypted && ds_core::crypto::is_salted_ciphertext(hist_raw_content) {
        let Some(pass) = state.unlocked_passphrases.get(note_id) else {
            return diff_box.child(
                div()
                    .text_size(px(12.5))
                    .text_color(theme.muted)
                    .child(locale.pick(
                        "Unlock this encrypted note to preview version differences.",
                        "加密笔记请先解锁后再预览历史版本差异。",
                    )),
            );
        };
        match ds_core::crypto::decrypt_note_html(hist_raw_content, pass) {
            Ok(html) => html,
            Err(_) => {
                return diff_box.child(
                    div()
                        .text_size(px(12.5))
                        .text_color(theme.muted)
                        .child(locale.pick(
                            "Encrypted snapshot uses a different passphrase.",
                            "此加密历史快照与当前解锁密码不匹配，无法预览。",
                        )),
                );
            }
        }
    } else {
        hist_raw_content.to_owned()
    };
    if cur_locked {
        return diff_box.child(
            div()
                .text_size(px(12.5))
                .text_color(theme.muted)
                .child(locale.pick(
                    "Unlock this encrypted note to preview version differences.",
                    "加密笔记请先解锁后再预览历史版本差异。",
                )),
        );
    }

    if hist_title != state.editor_title {
        diff_box = diff_box.child(
            div()
                .text_size(px(12.0))
                .text_color(theme.success)
                .child(format!(
                    "{} {}",
                    locale.pick("Version title:", "历史标题："),
                    hist_title
                )),
        );
    }
    let cur_html = state.editor_doc.to_html();
    let lines = diff_plain_lines(&cur_html, &resolved_hist_html);
    let any_diff = lines.iter().any(|l| l.kind != DiffKind::Equal);
    if !any_diff && hist_title == state.editor_title {
        return diff_box.child(
            div()
                .text_size(px(12.5))
                .text_color(theme.muted)
                .child(locale.pick(
                    "No text differences compared to current note.",
                    "与当前笔记正文相比无文本差异。",
                )),
        );
    }
    for l in lines.into_iter().take(120) {
        let (prefix, col) = match l.kind {
            DiffKind::Equal => ("  ", theme.text_secondary),
            DiffKind::LocalAdded => ("+ ", theme.primary),
            DiffKind::ServerOnly => ("- ", theme.success),
        };
        diff_box = diff_box.child(
            div()
                .text_size(px(12.0))
                .text_color(col)
                .child(format!("{prefix}{}", l.text)),
        );
    }
    diff_box
}

pub(crate) fn extract_version_device(commit_msg: Option<&str>) -> Option<String> {
    let raw = commit_msg?.trim();
    if raw.is_empty() {
        return None;
    }
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|v| {
            v.get("device")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        })
}

pub(crate) fn short_version_label(ver: &str) -> String {
    let trimmed = ver.trim();
    if trimmed.chars().count() > 10 {
        trimmed.chars().take(7).collect()
    } else {
        trimmed.to_owned()
    }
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

    #[test]
    fn extract_version_device_and_short_label_work() {
        assert_eq!(
            super::extract_version_device(Some(r#"{"device":"DS Note RS","listable":true}"#)),
            Some("DS Note RS".to_owned())
        );
        assert_eq!(super::extract_version_device(Some("{}")), None);
        assert_eq!(
            super::short_version_label("abcdef1234567890abcdef1234567890abcdef12"),
            "abcdef1"
        );
        assert_eq!(super::short_version_label("v2"), "v2");
    }
}
