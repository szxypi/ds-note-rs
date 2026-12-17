//! Share (public link + ACLs) and editable Note Information modal cards.

use crate::i18n_ui::{UiLocaleExt, tr};
use crate::state::AppState;
use crate::theme::{DsTheme, mono_font};
use crate::views::dialogs::{DialogAction, DialogUiState};
use crate::views::dialogs_extra::modal_shell;
use crate::views::widgets::{format_epoch, pill_badge, svg_icon, ui_button};
use ds_types::id::ObjectId;
use ds_types::models::PermissionLevel;
use gpui::{
    Context, InteractiveElement, ParentElement, Stateful, StatefulInteractiveElement, Styled, div,
    px,
};

pub fn render_share_card<T: 'static>(
    note_id: &ObjectId,
    state: &AppState,
    ui: &DialogUiState,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, DialogAction, &mut Context<T>) + Clone + 'static,
) -> Stateful<gpui::Div> {
    let locale = state.locale;
    let nid = note_id.clone();
    let share_info = state.share_cache.get(note_id);
    let link = share_info
        .and_then(|s| s.public_link.clone())
        .unwrap_or_else(|| {
            let base = state
                .server_info
                .as_ref()
                .map(|s| s.host.trim_end_matches('/'))
                .unwrap_or("https://nas.local");
            format!("{base}/note/share/{note_id}")
        });
    let is_rw = share_info
        .map(|s| s.public_perm == PermissionLevel::Rw)
        .unwrap_or(ui.public_share_rw);

    let mut card = modal_shell(
        "share-modal-card",
        470.0,
        locale.pick("Share Note & Permissions", "共享笔记与权限"),
        theme,
        cx,
        on_action.clone(),
    )
    .child(
        div()
            .p_2p5()
            .rounded(px(8.0))
            .bg(theme.input_bg)
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(div().flex_1().min_w_0().truncate().font(mono_font()).text_size(px(12.5)).text_color(theme.primary).child(link))
            .child(ui_button("share-copy-btn", tr(locale, "copy_link"), false, theme).on_click(cx.listener({
                let cb = on_action.clone();
                let id = nid.clone();
                move |this, _, _, cx| cb(this, DialogAction::CopyShareLink(id.clone()), cx)
            }))),
    )
    .child(
        div()
            .id("share-perm-toggle")
            .p_3()
            .rounded(px(8.0))
            .bg(theme.control_bg)
            .flex()
            .items_center()
            .justify_between()
            .cursor_pointer()
            .on_click(cx.listener({
                let cb = on_action.clone();
                let id = nid.clone();
                move |this, _, _, cx| cb(this, DialogAction::TogglePublicShareRw(id.clone()), cx)
            }))
            .child(div().text_size(px(13.5)).text_color(theme.text).child(locale.pick("Public Link Access", "公开链接权限")))
            .child(pill_badge(
                if is_rw {
                    locale.pick("Read & Write", "可读写")
                } else {
                    locale.pick("Read Only", "只读")
                },
                theme.primary,
                theme.primary_soft,
            )),
    )
    .child(
        div()
            .text_size(px(12.5))
            .text_color(theme.muted)
            .child(locale.pick("DSM User / Group ACL", "DSM 用户 / 群组权限")),
    )
    .child(
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .id("share-target-kind-toggle")
                    .cursor_pointer()
                    .on_click(cx.listener({
                        let cb = on_action.clone();
                        move |this, _, _, cx| cb(this, DialogAction::ToggleShareTargetGroup, cx)
                    }))
                    .child(pill_badge(
                        if ui.share_target_is_group {
                            locale.pick("Group", "群组")
                        } else {
                            locale.pick("User", "用户")
                        },
                        theme.primary,
                        theme.primary_soft,
                    )),
            )
            .child(div().flex_1().min_w_0().child(ui.secondary_input.clone()))
            .child(ui_button("share-acl-ro", "RO", false, theme).on_click(cx.listener({
                let cb = on_action.clone();
                let id = nid.clone();
                move |this, _, _, cx| cb(this, DialogAction::AddShareAcl(id.clone(), PermissionLevel::Ro), cx)
            })))
            .child(ui_button("share-acl-rw", "RW", true, theme).on_click(cx.listener({
                let cb = on_action.clone();
                let id = nid.clone();
                move |this, _, _, cx| cb(this, DialogAction::AddShareAcl(id.clone(), PermissionLevel::Rw), cx)
            }))),
    );

    if let Some(entries) = share_info.map(|s| &s.entries)
        && !entries.is_empty()
    {
        let mut acl_list = div().flex().flex_col().gap_1();
        for (i, entry) in entries.iter().enumerate() {
            let tid = entry.target_id.clone();
            let is_group = entry.is_group;
            let id = nid.clone();
            acl_list = acl_list.child(
                div()
                    .id(("share-acl-row", i))
                    .px_2p5()
                    .py_1p5()
                    .rounded(px(6.0))
                    .bg(theme.control_bg)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_size(px(13.0)).text_color(theme.text).child(format!(
                        "{}{} ({})",
                        if is_group {
                            locale.pick("[Group] ", "[群组] ")
                        } else {
                            ""
                        },
                        entry.name,
                        if entry.perm == PermissionLevel::Rw { "RW" } else { "RO" }
                    )))
                    .child(
                        div()
                            .id(("share-acl-rm", i))
                            .cursor_pointer()
                            .on_click(cx.listener({
                                let cb = on_action.clone();
                                move |this, _, _, cx| cb(this, DialogAction::RemoveShareAcl(id.clone(), tid.clone(), is_group), cx)
                            }))
                            .child(svg_icon("icons/close.svg", 12.0, theme.muted)),
                    ),
            );
        }
        card = card.child(acl_list);
    }

    card
}

pub fn render_info_card<T: 'static>(
    note_id: &ObjectId,
    state: &AppState,
    ui: &DialogUiState,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, DialogAction, &mut Context<T>) + Clone + 'static,
) -> Stateful<gpui::Div> {
    let locale = state.locale;
    let note = state.note_store.get_note(note_id).ok();
    let mut body = modal_shell(
        "info-modal-card",
        460.0,
        locale.pick("Note Information", "笔记属性"),
        theme,
        cx,
        on_action.clone(),
    );
    if let Some(n) = note {
        let gps = match (n.latitude, n.longitude) {
            (Some(lat), Some(lng)) => format!("{lat:.4}, {lng:.4}"),
            _ => "—".to_owned(),
        };
        let nid_save = n.object_id.clone();
        let nid_hist = n.object_id.clone();
        body = body
            .child(info_line(locale.pick("Title", "标题"), &n.title, theme))
            .child(info_line("Object ID", n.object_id.as_str(), theme))
            .child(info_line(locale.pick("Created", "创建时间"), &format_epoch(n.ctime), theme))
            .child(info_line(locale.pick("Modified", "修改时间"), &format_epoch(n.mtime), theme))
            .child(info_line(locale.pick("Version", "版本"), &n.ver, theme))
            .child(info_line("GPS", &gps, theme))
            .child(div().text_size(px(12.5)).text_color(theme.muted).child(locale.pick("Source URL", "来源网址")))
            .child(ui.secondary_input.clone())
            .child(div().text_size(px(12.5)).text_color(theme.muted).child(locale.pick("Location", "位置")))
            .child(ui.extra_input.clone())
            .child(
                div()
                    .pt_1()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(ui_button("info-open-hist", locale.pick("Version History", "历史版本"), false, theme).on_click(cx.listener({
                        let cb = on_action.clone();
                        move |this, _, _, cx| cb(this, DialogAction::OpenHistoryFromInfo(nid_hist.clone()), cx)
                    })))
                    .child(ui_button("info-save-btn", tr(locale, "save"), true, theme).on_click(cx.listener(move |this, _, _, cx| {
                        on_action(this, DialogAction::SaveNoteInfo(nid_save.clone()), cx);
                    }))),
            );
    }
    body
}

fn info_line(label: &str, val: &str, theme: &DsTheme) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .py_1()
        .border_b_1()
        .border_color(theme.divider)
        .child(div().text_size(px(13.0)).text_color(theme.muted).child(label.to_owned()))
        .child(div().text_size(px(13.5)).text_color(theme.text).truncate().child(val.to_owned()))
}
