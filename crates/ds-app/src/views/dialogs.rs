//! Modal dialogs: 3-way Conflict with plain-text line diff, Encrypt/Decrypt, Copy/Move,
//! InsertLink, Rename, plus delegation to `dialogs_extra` and `dialogs_share_info`.

use crate::ai_state::{AiAction, AiUiState};
use crate::i18n_ui::{UiLocaleExt, tr};
use crate::state::{ActiveModal, AppState, NewItemKind, RenameKind};
use crate::text_input::TextInput;
use crate::theme::DsTheme;
use crate::views::dialogs_conflict::render_conflict_card;
use crate::views::dialogs_extra::{
    modal_shell, render_history_card, render_new_item_card, render_nsx_card,
};
use crate::views::dialogs_share_info::{render_info_card, render_share_card};
use crate::views::widgets::{pill_badge, svg_icon, ui_button};
use ds_types::id::ObjectId;
use ds_types::models::{Notebook, PermissionLevel};
use ds_types::sync_types::{ConflictInfo, ConflictResolution};
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, ClickEvent, Context, Entity, FontFeatures, FontWeight,
    InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div, px,
};
use std::ops::Range;
use std::sync::Arc;

/// Ephemeral entity-backed inputs and state for modal dialogs.
pub struct DialogUiState {
    pub input: Entity<TextInput>,
    pub secondary_input: Entity<TextInput>,
    pub extra_input: Entity<TextInput>,
    pub error_message: Option<String>,
    pub selected_target_nb: Option<ObjectId>,
    pub copy_move_is_move: bool,
    pub public_share_rw: bool,
    pub share_target_is_group: bool,
    pub nsx_include_todos: bool,
    pub selected_version_id: Option<String>,
    pub version_history_loading: bool,
    pub version_history_error: Option<String>,
    pub version_preview_loading: bool,
    pub version_preview_error: Option<String>,
}

impl DialogUiState {
    /// Initializes dialog state with IME-enabled [`TextInput`] entities.
    pub fn new(cx: &mut App) -> Self {
        Self {
            input: cx.new(TextInput::new),
            secondary_input: cx.new(TextInput::new),
            extra_input: cx.new(TextInput::new),
            error_message: None,
            selected_target_nb: None,
            copy_move_is_move: true,
            public_share_rw: false,
            share_target_is_group: false,
            nsx_include_todos: true,
            selected_version_id: None,
            version_history_loading: false,
            version_history_error: None,
            version_preview_loading: false,
            version_preview_error: None,
        }
    }

    pub fn prepare_input(&mut self, placeholder: &str, masked: bool, value: &str, cx: &mut App) {
        self.error_message = None;
        let ph = placeholder.to_owned();
        let val = value.to_owned();
        self.input.update(cx, |inp, cx| {
            inp.placeholder = ph.into();
            inp.masked = masked;
            inp.set_text(val, cx);
        });
    }

    pub fn prepare_secondary(&mut self, placeholder: &str, value: &str, cx: &mut App) {
        self.prepare_secondary_masked(placeholder, false, value, cx);
    }

    #[allow(dead_code)]
    pub fn prepare_secondary_masked(
        &mut self,
        placeholder: &str,
        masked: bool,
        value: &str,
        cx: &mut App,
    ) {
        let ph = placeholder.to_owned();
        let val = value.to_owned();
        self.secondary_input.update(cx, |inp, cx| {
            inp.placeholder = ph.into();
            inp.set_masked(masked, cx);
            inp.set_text(val, cx);
        });
    }

    #[allow(dead_code)]
    pub fn clear_sensitive_inputs(&mut self, cx: &mut App) {
        self.error_message = None;
        self.input.update(cx, |inp, cx| {
            inp.clear(cx);
            inp.set_masked(false, cx);
        });
        self.secondary_input.update(cx, |inp, cx| {
            inp.clear(cx);
            inp.set_masked(false, cx);
        });
    }

    pub fn prepare_extra(&mut self, placeholder: &str, value: &str, cx: &mut App) {
        let ph = placeholder.to_owned();
        let val = value.to_owned();
        self.extra_input.update(cx, |inp, cx| {
            inp.placeholder = ph.into();
            inp.masked = false;
            inp.set_text(val, cx);
        });
    }
}

/// Actions dispatched from modal dialogs.
#[derive(Debug, Clone)]
pub enum DialogAction {
    Close,
    ResolveConflict(ConflictInfo, ConflictResolution),
    ResolveAllConflicts(ConflictResolution),
    ConfirmEncrypt(ObjectId),
    ConfirmDecrypt(ObjectId),
    ConfirmNewEncryptedNote,
    SelectTargetNotebook(ObjectId),
    SetCopyMoveMode(bool),
    ConfirmCopyMove { note_ids: Vec<ObjectId>, is_move: bool },
    ConfirmCopyMoveTo { note_ids: Vec<ObjectId>, target_nb: ObjectId, is_move: bool },
    TogglePublicShareRw(ObjectId),
    CopyShareLink(ObjectId),
    ToggleShareTargetGroup,
    AddShareAcl(ObjectId, PermissionLevel),
    RemoveShareAcl(ObjectId, String, bool),
    SaveNoteInfo(ObjectId),
    OpenHistoryFromInfo(ObjectId),
    RefreshVersions(ObjectId),
    SelectVersion(String),
    RestoreVersion(ObjectId, String),
    CopyVersionAsNew(ObjectId, String),
    ToggleNsxTodos,
    PickNsxPath(bool),
    ConfirmNsxTransfer(bool),
    ConfirmNewItem(NewItemKind),
    ConfirmRenameItem(RenameKind),
    PickNoteLink(String, String),
    ConfirmInsertLink { block_idx: usize, range: Range<usize> },
    Ai(AiAction),
}

/// Renders the currently active modal dialog (other than Login, Settings, or ImageViewer).
pub fn render_dialog_modal<T: 'static>(
    modal: &ActiveModal,
    state: &AppState,
    ui: &DialogUiState,
    ai: &AiUiState,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, DialogAction, &mut Context<T>) + Clone + 'static,
) -> Option<AnyElement> {
    let locale = state.locale;
    let on_scrim = on_action.clone();

    let card = match modal {
        ActiveModal::Conflict(info) => render_conflict_card(info, state, ai, theme, cx, on_action),
        ActiveModal::Encrypt(note_id) | ActiveModal::Decrypt(note_id) => {
            let is_enc = matches!(modal, ActiveModal::Encrypt(_));
            let nid = note_id.clone();
            modal_shell(
                "enc-modal-card",
                400.0,
                if is_enc { tr(locale, "encrypt") } else { tr(locale, "decrypt") },
                theme,
                cx,
                on_action.clone(),
            )
            .child(div().text_size(px(13.5)).text_color(theme.text_secondary).child(if is_enc {
                locale.pick("Set a passphrase for AES-256 note encryption:", "设置 AES-256 加密密码：")
            } else {
                locale.pick("Enter passphrase to permanently decrypt this note:", "输入密码以永久解密此笔记：")
            }))
            .child(ui.input.clone())
            .when_some(ui.error_message.clone(), |el, err| {
                el.child(div().text_size(px(12.5)).text_color(theme.danger).child(err))
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(ui_button("enc-cancel", tr(locale, "cancel"), false, theme).on_click(cx.listener({
                        let cb = on_action.clone();
                        move |this, _, _, cx| cb(this, DialogAction::Close, cx)
                    })))
                    .child(ui_button("enc-confirm", if is_enc { tr(locale, "encrypt") } else { tr(locale, "decrypt") }, true, theme).on_click(cx.listener({
                        let cb = on_action;
                        move |this, _, _, cx| {
                            let act = if is_enc {
                                DialogAction::ConfirmEncrypt(nid.clone())
                            } else {
                                DialogAction::ConfirmDecrypt(nid.clone())
                            };
                            cb(this, act, cx);
                        }
                    }))),
            )
        }
        ActiveModal::NewEncryptedNote => modal_shell(
            "new-enc-modal-card",
            400.0,
            locale.pick("New Encrypted Note", "新建加密笔记"),
            theme,
            cx,
            on_action.clone(),
        )
        .child(div().text_size(px(13.5)).text_color(theme.text_secondary).child(locale.pick(
            "Enter a passphrase for the new AES-256 encrypted note:",
            "请为新加密笔记设置密码：",
        )))
        .child(ui.input.clone())
        .when_some(ui.error_message.clone(), |el, err| {
            el.child(div().text_size(px(12.5)).text_color(theme.danger).child(err))
        })
        .child(
            div()
                .flex()
                .justify_end()
                .gap_2()
                .child(ui_button("nenc-cancel", tr(locale, "cancel"), false, theme).on_click(cx.listener({
                    let cb = on_action.clone();
                    move |this, _, _, cx| cb(this, DialogAction::Close, cx)
                })))
                .child(ui_button("nenc-ok", locale.pick("Create", "创建"), true, theme).on_click(cx.listener(move |this, _, _, cx| {
                    on_action(this, DialogAction::ConfirmNewEncryptedNote, cx);
                }))),
        ),
        ActiveModal::CopyMove { note_ids, .. } => {
            render_copy_move_card(note_ids, state, ui, theme, cx, on_action)
        }
        ActiveModal::Share(note_id) => render_share_card(note_id, state, ui, theme, cx, on_action),
        ActiveModal::NoteInfo(note_id) => render_info_card(note_id, state, ui, theme, cx, on_action),
        ActiveModal::VersionHistory(note_id) => {
            render_history_card(note_id, state, ui, theme, cx, on_action)
        }
        ActiveModal::NsxTransfer { is_export } => {
            render_nsx_card(*is_export, state, ui, theme, cx, on_action)
        }
        ActiveModal::NewItem(kind) => render_new_item_card(kind, state, ui, theme, cx, on_action),
        ActiveModal::RenameItem { kind, .. } => {
            let k = kind.clone();
            modal_shell("rename-item-card", 380.0, locale.pick("Rename", "重命名"), theme, cx, on_action.clone())
                .child(ui.input.clone())
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(ui_button("rn-cancel", tr(locale, "cancel"), false, theme).on_click(cx.listener({
                            let cb = on_action.clone();
                            move |this, _, _, cx| cb(this, DialogAction::Close, cx)
                        })))
                        .child(ui_button("rn-ok", tr(locale, "save"), true, theme).on_click(cx.listener(move |this, _, _, cx| {
                            on_action(this, DialogAction::ConfirmRenameItem(k.clone()), cx);
                        }))),
                )
        }
        ActiveModal::InsertLink { block_idx, range } => {
            render_insert_link_card(*block_idx, range.clone(), state, ui, theme, cx, on_action)
        }
        _ => return None,
    };

    Some(
        div()
            .id("dialog-modal-scrim")
            .occlude()
            .absolute()
            .inset_0()
            .p_4()
            .bg(theme.modal_scrim)
            .flex()
            .items_center()
            .justify_center()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| on_scrim(this, DialogAction::Close, cx)))
            .child(card)
            .into_any_element(),
    )
}

pub(crate) fn shared_parent_notebook(state: &AppState, note_ids: &[ObjectId]) -> Option<ObjectId> {
    let mut shared: Option<ObjectId> = None;
    for id in note_ids {
        let parent = state
            .active_note
            .as_ref()
            .filter(|n| &n.object_id == id)
            .map(|n| n.parent_id.clone())
            .or_else(|| {
                state
                    .note_summaries
                    .iter()
                    .find(|n| &n.object_id == id)
                    .map(|n| n.parent_id.clone())
            })
            .or_else(|| state.note_store.get_note(id).ok().map(|n| n.parent_id))?;
        match &shared {
            None => shared = Some(parent),
            Some(prev) if prev != &parent => return None,
            Some(_) => {}
        }
    }
    shared
}

pub(crate) fn filter_writable_notebooks<'a>(
    state: &'a AppState,
    query: &str,
) -> (Vec<(String, Vec<&'a Notebook>)>, Vec<&'a Notebook>) {
    let (stacks, unstacked) = state.writable_notebooks_grouped();
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return (stacks, unstacked);
    }
    let filtered_stacks = stacks
        .into_iter()
        .filter_map(|(stack, nbs)| {
            if stack.to_lowercase().contains(&q) {
                Some((stack, nbs))
            } else {
                let matched: Vec<&Notebook> = nbs
                    .into_iter()
                    .filter(|nb| state.notebook_display_title(nb).to_lowercase().contains(&q))
                    .collect();
                (!matched.is_empty()).then_some((stack, matched))
            }
        })
        .collect();
    let filtered_unstacked = unstacked
        .into_iter()
        .filter(|nb| state.notebook_display_title(nb).to_lowercase().contains(&q))
        .collect();
    (filtered_stacks, filtered_unstacked)
}

fn copy_move_subtitle(state: &AppState, note_ids: &[ObjectId]) -> String {
    let locale = state.locale;
    if note_ids.len() == 1 {
        let id = &note_ids[0];
        let raw_title = state
            .active_note
            .as_ref()
            .filter(|n| &n.object_id == id)
            .map(|n| n.title.clone())
            .or_else(|| {
                state
                    .note_summaries
                    .iter()
                    .find(|n| &n.object_id == id)
                    .map(|n| n.title.clone())
            })
            .or_else(|| state.note_store.get_note(id).ok().map(|n| n.title))
            .unwrap_or_default();
        let trimmed = raw_title.trim();
        if trimmed.is_empty() {
            tr(locale, "untitled_note").to_owned()
        } else {
            trimmed.to_owned()
        }
    } else if note_ids.len() > 1 {
        if locale.is_cjk_zh() {
            format!("已选择 {} 篇笔记", note_ids.len())
        } else {
            format!("{} notes selected", note_ids.len())
        }
    } else {
        String::new()
    }
}

#[allow(clippy::too_many_arguments)]
fn render_copy_move_row<T: 'static>(
    row_idx: usize,
    nb: &Notebook,
    indented: bool,
    state: &AppState,
    ui: &DialogUiState,
    current_nb: Option<&ObjectId>,
    ids: &[ObjectId],
    mv: bool,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, DialogAction, &mut Context<T>) + Clone + 'static,
) -> gpui::Stateful<gpui::Div> {
    let locale = state.locale;
    let nb_id = nb.object_id.clone();
    let selected = ui.selected_target_nb.as_ref() == Some(&nb_id);
    let is_current = current_nb == Some(&nb_id);
    let is_current_noop = mv && is_current;
    let can_confirm_row = !is_current_noop;
    let display_title = state.notebook_display_title(nb);
    let hover_bg = theme.control_hover_bg;

    let mut row = div()
        .id(("cm-nb", row_idx))
        .when(indented, |el| el.ml_4())
        .px_3()
        .py_1p5()
        .rounded(px(7.0))
        .bg(if selected { theme.selected_bg } else { theme.control_bg })
        .border_1()
        .border_color(if selected && !is_current_noop {
            theme.primary
        } else if selected {
            theme.border
        } else {
            theme.divider
        })
        .flex()
        .items_center()
        .gap_2()
        .on_click(cx.listener({
            let cb = on_action;
            let target = nb_id;
            let ids_dbl = ids.to_vec();
            move |this, ev: &ClickEvent, _, cx| {
                cb(this, DialogAction::SelectTargetNotebook(target.clone()), cx);
                if ev.click_count() >= 2 && can_confirm_row {
                    cb(
                        this,
                        DialogAction::ConfirmCopyMoveTo {
                            note_ids: ids_dbl.clone(),
                            target_nb: target.clone(),
                            is_move: mv,
                        },
                        cx,
                    );
                }
            }
        }))
        .child(svg_icon(
            "icons/notebook.svg",
            14.0,
            if is_current_noop {
                theme.muted
            } else if selected {
                theme.primary
            } else {
                theme.text_secondary
            },
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(13.5))
                .text_color(if is_current_noop { theme.muted } else { theme.text })
                .child(display_title),
        )
        .when(nb.preset, |el| {
            el.child(svg_icon("icons/star.svg", 12.5, theme.warning))
        })
        .when(is_current, |el| {
            el.child(pill_badge(
                locale.pick("Current", "当前"),
                if is_current_noop { theme.muted } else { theme.primary },
                if is_current_noop { theme.divider } else { theme.primary_soft },
            ))
        })
        .child(
            div()
                .flex_none()
                .text_size(px(12.0))
                .font_features(FontFeatures(Arc::new(vec![("tnum".to_owned(), 1)])))
                .text_color(theme.muted)
                .child(nb.items.to_string()),
        );

    row = if is_current_noop {
        row.cursor_default()
    } else {
        row.cursor_pointer().hover(move |s| {
            if selected {
                s
            } else {
                s.bg(hover_bg)
            }
        })
    };
    row
}

fn render_copy_move_card<T: 'static>(
    note_ids: &[ObjectId],
    state: &AppState,
    ui: &DialogUiState,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, DialogAction, &mut Context<T>) + Clone + 'static,
) -> gpui::Stateful<gpui::Div> {
    let locale = state.locale;
    let ids = note_ids.to_vec();
    let mv = ui.copy_move_is_move;
    let subtitle = copy_move_subtitle(state, note_ids);
    let current_nb = shared_parent_notebook(state, note_ids);
    let filter_query = ui.input.read(cx).text.clone();
    let (stacks, unstacked) = filter_writable_notebooks(state, &filter_query);

    let mut nb_list = div()
        .id("cm-nb-scroll")
        .flex()
        .flex_col()
        .gap_1()
        .max_h(px(260.0))
        .overflow_y_scroll();

    if stacks.is_empty() && unstacked.is_empty() {
        nb_list = nb_list.child(
            div()
                .py_6()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.0))
                .text_color(theme.muted)
                .child(locale.pick("No matching notebooks", "没有匹配的笔记本")),
        );
    } else {
        let mut row_idx = 0usize;
        for (stack_idx, (stack_name, nbs)) in stacks.into_iter().enumerate() {
            nb_list = nb_list.child(
                div()
                    .id(("cm-stack", stack_idx))
                    .px_2()
                    .pt_1p5()
                    .pb_0p5()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted)
                    .child(svg_icon("icons/stack.svg", 13.0, theme.muted))
                    .child(div().min_w_0().truncate().child(stack_name)),
            );
            for nb in nbs {
                nb_list = nb_list.child(render_copy_move_row(
                    row_idx,
                    nb,
                    true,
                    state,
                    ui,
                    current_nb.as_ref(),
                    &ids,
                    mv,
                    theme,
                    cx,
                    on_action.clone(),
                ));
                row_idx += 1;
            }
        }
        for nb in unstacked {
            nb_list = nb_list.child(render_copy_move_row(
                row_idx,
                nb,
                false,
                state,
                ui,
                current_nb.as_ref(),
                &ids,
                mv,
                theme,
                cx,
                on_action.clone(),
            ));
            row_idx += 1;
        }
    }

    let selected_is_current_noop = mv
        && ui
            .selected_target_nb
            .as_ref()
            .is_some_and(|sel| current_nb.as_ref() == Some(sel));
    let can_confirm = ui.selected_target_nb.is_some() && !selected_is_current_noop;
    let ok_label = if mv {
        locale.pick("Move", "移动")
    } else {
        locale.pick("Copy", "复制")
    };
    let seg_hover = theme.control_hover_bg;

    let segmented_toggle = div()
        .p(px(3.0))
        .rounded(px(8.0))
        .bg(theme.control_bg)
        .border_1()
        .border_color(theme.divider)
        .flex()
        .gap_1()
        .child(
            div()
                .id("cm-mode-move")
                .flex_1()
                .h(px(28.0))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .gap_1p5()
                .cursor_pointer()
                .text_size(px(13.0))
                .font_weight(if mv { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                .text_color(if mv { theme.primary } else { theme.text_secondary })
                .when(mv, |el| {
                    el.bg(theme.card_bg)
                        .border_1()
                        .border_color(theme.primary_border)
                })
                .when(!mv, |el| el.hover(move |s| s.bg(seg_hover)))
                .on_click(cx.listener({
                    let cb = on_action.clone();
                    move |this, _, _, cx| cb(this, DialogAction::SetCopyMoveMode(true), cx)
                }))
                .child(svg_icon(
                    "icons/move.svg",
                    13.0,
                    if mv { theme.primary } else { theme.text_secondary },
                ))
                .child(locale.pick("Move", "移动")),
        )
        .child(
            div()
                .id("cm-mode-copy")
                .flex_1()
                .h(px(28.0))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .gap_1p5()
                .cursor_pointer()
                .text_size(px(13.0))
                .font_weight(if !mv { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                .text_color(if !mv { theme.primary } else { theme.text_secondary })
                .when(!mv, |el| {
                    el.bg(theme.card_bg)
                        .border_1()
                        .border_color(theme.primary_border)
                })
                .when(mv, |el| el.hover(move |s| s.bg(seg_hover)))
                .on_click(cx.listener({
                    let cb = on_action.clone();
                    move |this, _, _, cx| cb(this, DialogAction::SetCopyMoveMode(false), cx)
                }))
                .child(svg_icon(
                    "icons/copy.svg",
                    13.0,
                    if !mv { theme.primary } else { theme.text_secondary },
                ))
                .child(locale.pick("Copy", "复制")),
        );

    let confirm_btn = if can_confirm {
        ui_button("cm-ok", ok_label, true, theme).on_click(cx.listener({
            let cb = on_action.clone();
            let ids_ok = ids.clone();
            move |this, _, _, cx| {
                cb(
                    this,
                    DialogAction::ConfirmCopyMove {
                        note_ids: ids_ok.clone(),
                        is_move: mv,
                    },
                    cx,
                );
            }
        }))
    } else {
        div()
            .id("cm-ok")
            .h(px(32.0))
            .px_3()
            .rounded(px(7.0))
            .bg(theme.control_bg)
            .border_1()
            .border_color(theme.border)
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .cursor_default()
            .text_size(px(13.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.muted)
            .child(ok_label)
    };

    modal_shell("copymove-modal-card", 440.0, tr(locale, "move_copy"), theme, cx, on_action.clone())
        .when(!subtitle.is_empty(), |el| {
            el.child(
                div()
                    .text_size(px(12.5))
                    .text_color(theme.muted)
                    .truncate()
                    .child(subtitle),
            )
        })
        .child(segmented_toggle)
        .child(ui.input.clone())
        .child(nb_list)
        .when(selected_is_current_noop, |el| {
            el.child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.muted)
                    .child(locale.pick(
                        "Notes are already in this notebook; select another notebook to move",
                        "笔记已在该笔记本中，请选择其他目标笔记本",
                    )),
            )
        })
        .child(
            div()
                .flex()
                .justify_end()
                .gap_2()
                .child(ui_button("cm-cancel", tr(locale, "cancel"), false, theme).on_click(cx.listener({
                    let cb = on_action;
                    move |this, _, _, cx| cb(this, DialogAction::Close, cx)
                })))
                .child(confirm_btn),
        )
}

fn render_insert_link_card<T: 'static>(
    block_idx: usize,
    range: Range<usize>,
    state: &AppState,
    ui: &DialogUiState,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, DialogAction, &mut Context<T>) + Clone + 'static,
) -> gpui::Stateful<gpui::Div> {
    let locale = state.locale;
    let mut note_picker = div().id("link-note-picker").max_h(px(140.0)).overflow_y_scroll().flex().flex_col().gap_1();
    for (i, n) in state.note_summaries.iter().take(30).enumerate() {
        let url = format!("notestation://local/self/{}", n.object_id);
        let title = n.title.clone();
        note_picker = note_picker.child(
            div()
                .id(("link-pick-note", i))
                .px_2p5()
                .py_1()
                .rounded(px(6.0))
                .bg(theme.control_bg)
                .cursor_pointer()
                .text_size(px(13.0))
                .text_color(theme.text)
                .hover(|s| s.bg(theme.control_hover_bg))
                .on_click(cx.listener({
                    let cb = on_action.clone();
                    move |this, _, _, cx| cb(this, DialogAction::PickNoteLink(url.clone(), title.clone()), cx)
                }))
                .child(n.title.clone()),
        );
    }

    modal_shell("insert-link-card", 440.0, locale.pick("Insert Link", "插入链接"), theme, cx, on_action.clone())
        .child(div().text_size(px(12.5)).text_color(theme.muted).child(locale.pick("URL (https:// or notestation://)", "链接地址 (https:// 或 notestation://)")))
        .child(ui.input.clone())
        .child(div().text_size(px(12.5)).text_color(theme.muted).child(locale.pick("Display Text", "显示文本")))
        .child(ui.secondary_input.clone())
        .child(div().text_size(px(12.5)).text_color(theme.muted).child(locale.pick("Or link to a note:", "或选择一篇笔记：")))
        .child(note_picker)
        .child(
            div()
                .flex()
                .justify_end()
                .gap_2()
                .child(ui_button("lnk-cancel", tr(locale, "cancel"), false, theme).on_click(cx.listener({
                    let cb = on_action.clone();
                    move |this, _, _, cx| cb(this, DialogAction::Close, cx)
                })))
                .child(ui_button("lnk-ok", tr(locale, "save"), true, theme).on_click(cx.listener(move |this, _, _, cx| {
                    on_action(this, DialogAction::ConfirmInsertLink { block_idx, range: range.clone() }, cx);
                }))),
        )
}

#[cfg(test)]
mod tests {
    use super::{filter_writable_notebooks, shared_parent_notebook};
    use crate::state::{AppState, SidebarNav};
    use ds_types::id::ObjectId;

    #[test]
    fn filter_writable_notebooks_matches_title_and_stack_case_insensitively() {
        let mut s = AppState::with_demo_store();
        assert!(s.create_stack("WorkStack", Some("SprintNotes")));
        s.create_notebook("PersonalAlpha", None);

        let (all_stacks, all_unstacked) = filter_writable_notebooks(&s, "");
        assert!(all_stacks.iter().any(|(st, _)| st == "WorkStack"));
        assert!(all_unstacked.iter().any(|nb| nb.title == "PersonalAlpha"));

        let (stack_hit, unstacked_miss) = filter_writable_notebooks(&s, "workstack");
        assert_eq!(stack_hit.len(), 1);
        assert_eq!(stack_hit[0].0, "WorkStack");
        assert!(stack_hit[0].1.iter().any(|nb| nb.title == "SprintNotes"));
        assert!(unstacked_miss.is_empty());

        let (title_hit, _) = filter_writable_notebooks(&s, "sprint");
        assert_eq!(title_hit.len(), 1);
        assert_eq!(title_hit[0].1[0].title, "SprintNotes");

        let (none_stacks, none_unstacked) = filter_writable_notebooks(&s, "zzz-no-match");
        assert!(none_stacks.is_empty());
        assert!(none_unstacked.is_empty());
    }

    #[test]
    fn shared_parent_notebook_requires_all_notes_to_share_same_parent() {
        let mut s = AppState::with_demo_store();
        s.create_notebook("NB-One", None);
        let nb1 = match &s.nav {
            SidebarNav::Notebook(id) => id.clone(),
            other => panic!("expected Notebook nav, got {other:?}"),
        };
        let n1 = s.create_new_note(false);
        let n2 = s.create_new_note(false);

        s.create_notebook("NB-Two", None);
        assert!(matches!(s.nav, SidebarNav::Notebook(_)));
        let n3 = s.create_new_note(false);

        assert_eq!(shared_parent_notebook(&s, &[]), None);
        assert_eq!(shared_parent_notebook(&s, std::slice::from_ref(&n1)), Some(nb1.clone()));
        assert_eq!(shared_parent_notebook(&s, &[n1.clone(), n2]), Some(nb1));
        assert_eq!(shared_parent_notebook(&s, &[n1, n3]), None);
        assert_eq!(shared_parent_notebook(&s, &[ObjectId::from("missing")]), None);
    }
}
