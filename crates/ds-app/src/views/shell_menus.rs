//! Viewport-clamped note list and sidebar context menus with scrim dismissal for [`DsNoteShell`].

use crate::i18n_ui::{UiLocaleExt, tr};
use crate::rich_model::{BlockAlign, RichBlock};
use crate::rich_table::{MAX_TABLE_COLS, MAX_TABLE_ROWS, TableAction};
use crate::state::{ActiveModal, EditorMode, NewItemKind, RenameKind, SidebarContextTarget, SidebarNav};
use crate::theme::DsTheme;
use crate::views::editor_body::EditorCtxTarget;
use crate::views::shell::{DsNoteShell, EditorContextMenu, NoteContextMenu, SidebarContextMenu};
use crate::views::widgets::svg_icon;
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, InteractiveElement, IntoElement,
    MouseButton, ParentElement, StatefulInteractiveElement, Styled, Window, div, px,
};

impl DsNoteShell {
    pub(crate) fn render_context_menu(
        &self,
        ctx: &NoteContextMenu,
        theme: &DsTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let locale = self.state.locale;
        let vp = window.viewport_size();
        let in_trash = self.state.nav == SidebarNav::RecycleBin;
        let menu_w = 220.0;
        let multi_sel = !in_trash
            && self.state.selected_note_ids.len() > 1
            && self.state.selected_note_ids.contains(&ctx.note_id);
        let menu_h = if in_trash { 96.0 } else if multi_sel { 336.0 } else { 268.0 };
        let (x, y) = crate::views::editor_popups::clamp_popup_position(
            ctx.x,
            ctx.y,
            menu_w,
            menu_h,
            f32::from(vp.width),
            f32::from(vp.height),
        );

        let nid = ctx.note_id.clone();
        let is_fav = self.state.is_note_favorite(&nid);
        let is_enc = self
            .state
            .note_store
            .get_note(&nid)
            .is_ok_and(|n| n.encrypt);

        let mut menu = div()
            .id("note-context-menu")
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

        if in_trash {
            let nid_res = nid.clone();
            let nid_del = nid;
            menu = menu
                .child(ctx_item("ctx-restore", "icons/restore.svg", tr(locale, "restore"), false, theme, cx.listener(move |this, _, _, cx| {
                    this.state.selected_note_ids = vec![nid_res.clone()];
                    this.state.restore_selected_notes();
                    this.sync_editor_inputs_to_active_note(cx);
                    this.schedule_auto_sync(cx);
                    this.context_menu = None;
                    cx.notify();
                })))
                .child(ctx_divider(theme))
                .child(ctx_item("ctx-del-perm", "icons/trash.svg", locale.pick("Delete Permanently", "彻底删除"), true, theme, cx.listener(move |this, _, _, cx| {
                    this.state.selected_note_ids = vec![nid_del.clone()];
                    this.evict_pdf_for_notes(std::slice::from_ref(&nid_del), cx);
                    this.state.delete_selected_notes();
                    crate::views::note_popout::close_popouts_for_note(nid_del.as_str(), cx);
                    this.sync_editor_inputs_to_active_note(cx);
                    this.schedule_auto_sync(cx);
                    this.context_menu = None;
                    cx.notify();
                })));
        } else {
            let target_ids = if self.state.selected_note_ids.contains(&nid)
                && self.state.selected_note_ids.len() > 1
            {
                self.state.selected_note_ids.clone()
            } else {
                vec![nid.clone()]
            };
            let move_label = if target_ids.len() > 1 {
                if locale.is_cjk_zh() {
                    format!("移动到笔记本... ({})", target_ids.len())
                } else {
                    format!("Move to Notebook... ({})", target_ids.len())
                }
            } else {
                locale.pick("Move to Notebook...", "移动到笔记本...").to_owned()
            };
            let copy_label = if target_ids.len() > 1 {
                if locale.is_cjk_zh() {
                    format!("复制到笔记本... ({})", target_ids.len())
                } else {
                    format!("Copy to Notebook... ({})", target_ids.len())
                }
            } else {
                locale.pick("Copy to Notebook...", "复制到笔记本...").to_owned()
            };
            let t_ai = target_ids.clone();
            let t_ai_batch = target_ids.clone();
            let (n_fav, t_mv, t_cp, n_enc, n_sh, n_inf, n_del) = (
                nid.clone(),
                target_ids.clone(),
                target_ids,
                nid.clone(),
                nid.clone(),
                nid.clone(),
                nid,
            );
            menu = menu
                .child(ctx_item("ctx-fav", "icons/star.svg", if is_fav { tr(locale, "unpin_fav") } else { tr(locale, "pin_fav") }, false, theme, cx.listener(move |this, _, _, cx| {
                    this.state.toggle_note_favorite(&n_fav);
                    this.schedule_auto_sync(cx);
                    this.context_menu = None;
                    cx.notify();
                })))
                .child(ctx_item("ctx-move", "icons/move.svg", &move_label, false, theme, cx.listener(move |this, _, _, cx| {
                    this.open_copy_move_modal(t_mv.clone(), true, cx);
                    this.context_menu = None;
                    cx.notify();
                })))
                .child(ctx_item("ctx-copy", "icons/copy.svg", &copy_label, false, theme, cx.listener(move |this, _, _, cx| {
                    this.open_copy_move_modal(t_cp.clone(), false, cx);
                    this.context_menu = None;
                    cx.notify();
                })))
                .when(multi_sel, |el| {
                    let batch_label = format!(
                        "{} ({})",
                        crate::ai_i18n::ai_t(locale, crate::ai_i18n::AiText::BatchAiBtn),
                        t_ai_batch.len()
                    );
                    let synth_label = if locale.is_cjk_zh() {
                        format!("AI 汇总为新笔记 ({})", t_ai.len())
                    } else {
                        format!("AI Synthesize ({})", t_ai.len())
                    };
                    el.child(ctx_item("ctx-ai-batch", "icons/layers.svg", &batch_label, false, theme, cx.listener(move |this, _, _, cx| {
                        this.context_menu = None;
                        this.handle_ai_action(
                            crate::ai_state::AiAction::OpenBatch(crate::ai_state::BatchAiScope::Selected(t_ai_batch.clone())),
                            cx,
                        );
                    })))
                    .child(ctx_item("ctx-ai-synth", "icons/sparkles.svg", &synth_label, false, theme, cx.listener(move |this, _, _, cx| {
                        this.context_menu = None;
                        this.handle_ai_action(crate::ai_state::AiAction::OpenSynthesize(t_ai.clone()), cx);
                    })))
                })
                .child(ctx_item("ctx-enc", "icons/lock.svg", if is_enc { tr(locale, "decrypt") } else { tr(locale, "encrypt") }, false, theme, cx.listener(move |this, _, _, cx| {
                    this.dialog_ui.prepare_input(this.state.locale.pick("Passphrase...", "输入密码..."), true, "", cx);
                    this.state.active_modal = Some(if is_enc { ActiveModal::Decrypt(n_enc.clone()) } else { ActiveModal::Encrypt(n_enc.clone()) });
                    this.context_menu = None;
                    cx.notify();
                })))
                .child(ctx_item("ctx-share", "icons/share.svg", locale.pick("Share...", "共享..."), false, theme, cx.listener(move |this, _, _, cx| {
                    this.dialog_ui.prepare_secondary(
                        this.state.locale.pick("Username or group...", "输入用户名或群组..."),
                        "",
                        cx,
                    );
                    this.state.active_modal = Some(ActiveModal::Share(n_sh.clone()));
                    this.sync_share_settings(n_sh.clone(), false, cx);
                    this.context_menu = None;
                    cx.notify();
                })))
                .child(ctx_item("ctx-info", "icons/info.svg", locale.pick("Properties", "属性"), false, theme, cx.listener(move |this, _, _, cx| {
                    this.open_note_info_modal(n_inf.clone(), cx);
                    this.context_menu = None;
                    cx.notify();
                })))
                .child(ctx_divider(theme))
                .child(ctx_item("ctx-del", "icons/trash.svg", tr(locale, "delete"), true, theme, cx.listener(move |this, _, _, cx| {
                    this.state.selected_note_ids = vec![n_del.clone()];
                    this.evict_pdf_for_notes(std::slice::from_ref(&n_del), cx);
                    this.state.delete_selected_notes();
                    crate::views::note_popout::close_popouts_for_note(n_del.as_str(), cx);
                    this.sync_editor_inputs_to_active_note(cx);
                    this.schedule_auto_sync(cx);
                    this.context_menu = None;
                    cx.notify();
                })));
        }

        div()
            .id("ctx-menu-scrim")
            .occlude()
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.context_menu = None;
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.context_menu = None;
                    cx.notify();
                }),
            )
            .on_scroll(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.context_menu = None;
                cx.notify();
            }))
            .child(menu)
            .into_any_element()
    }

    pub(crate) fn render_sidebar_context_menu(
        &self,
        ctx: &SidebarContextMenu,
        theme: &DsTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let locale = self.state.locale;
        let vp = window.viewport_size();
        let menu_w = 208.0;
        let menu_h = match &ctx.target {
            SidebarContextTarget::Notebook(nb_id) => {
                let nb = self.state.notebooks.iter().find(|n| n.object_id == *nb_id);
                let has_stack = nb.and_then(|n| n.stack.as_ref()).is_some();
                let is_arch = nb.is_some_and(|n| n.archive);
                let is_preset = nb.is_some_and(|n| n.preset);
                let n_items = 4 + usize::from(has_stack) + usize::from(!is_arch) * 2 + usize::from(!is_preset);
                if is_preset {
                    34.0 * n_items as f32 + 12.0
                } else {
                    34.0 * n_items as f32 + 23.0
                }
            }
            SidebarContextTarget::Stack(_) => 125.0,
            SidebarContextTarget::Tag(_) => 94.0,
            SidebarContextTarget::SmartNotebook(_) => 50.0,
        };
        let (x, y) = crate::views::editor_popups::clamp_popup_position(
            ctx.x,
            ctx.y,
            menu_w,
            menu_h,
            f32::from(vp.width),
            f32::from(vp.height),
        );

        let mut menu = div()
            .id("sidebar-context-menu")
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

        match &ctx.target {
            SidebarContextTarget::Notebook(nb_id) => {
                let (id1, id2, id3, id4, id5, id6, id7, id8) = (
                    nb_id.clone(),
                    nb_id.clone(),
                    nb_id.clone(),
                    nb_id.clone(),
                    nb_id.clone(),
                    nb_id.clone(),
                    nb_id.clone(),
                    nb_id.clone(),
                );
                let nb = self.state.notebooks.iter().find(|n| n.object_id == *nb_id);
                let cur_title = nb.map(|n| n.title.clone()).unwrap_or_default();
                let is_arch = nb.is_some_and(|n| n.archive);
                let is_preset = nb.is_some_and(|n| n.preset);
                let cur_stack = nb.and_then(|n| n.stack.clone());
                menu = menu
                    .child(ctx_item("sb-rn-nb", "icons/note.svg", locale.pick("Rename", "重命名"), false, theme, cx.listener(move |this, _, _, cx| {
                        this.dialog_ui.prepare_input("", false, &cur_title, cx);
                        this.state.active_modal = Some(ActiveModal::RenameItem {
                            kind: RenameKind::Notebook(id1.clone()),
                            current: cur_title.clone(),
                        });
                        this.sidebar_context_menu = None;
                        cx.notify();
                    })))
                    .child(ctx_item("sb-preset-nb", "icons/star.svg", locale.pick("Set Default", "设为默认"), false, theme, cx.listener(move |this, _, _, cx| {
                        this.state.set_notebook_preset(&id2);
                        this.schedule_auto_sync(cx);
                        this.sidebar_context_menu = None;
                        cx.notify();
                    })))
                    .child(ctx_item("sb-mv-new-st", "icons/stack.svg", locale.pick("Move to New Stack...", "移入新建记事本组..."), false, theme, cx.listener(move |this, _, _, cx| {
                        this.dialog_ui.prepare_input(
                            this.state.locale.pick("New stack name...", "输入新记事本组名称..."),
                            false,
                            "",
                            cx,
                        );
                        this.state.active_modal = Some(ActiveModal::NewItem(NewItemKind::StackWithNotebook(id5.clone())));
                        this.sidebar_context_menu = None;
                        cx.notify();
                    })));
                if cur_stack.is_some() {
                    menu = menu.child(ctx_item("sb-rm-st", "icons/outdent.svg", locale.pick("Remove from Stack", "移出记事本组"), false, theme, cx.listener(move |this, _, _, cx| {
                        this.state.set_notebook_stack(&id6, None);
                        this.schedule_auto_sync(cx);
                        this.sidebar_context_menu = None;
                        cx.notify();
                    })));
                }
                if !is_arch {
                    menu = menu
                        .child(ctx_item(
                            "sb-web-clip-nb",
                            "icons/globe.svg",
                            locale.pick("Clip Web Page Here...", "整理网页到此记事本..."),
                            false,
                            theme,
                            cx.listener(move |this, _, w, cx| {
                                this.sidebar_context_menu = None;
                                this.open_web_clip_modal(
                                    Some(crate::web_clip_state::WebClipDestination::Notebook(
                                        id8.clone(),
                                    )),
                                    w,
                                    cx,
                                );
                            }),
                        ))
                        .child(ctx_item(
                            "sb-ai-batch-nb",
                            "icons/sparkles.svg",
                            crate::ai_i18n::ai_t(locale, crate::ai_i18n::AiText::BatchMenuNotebook),
                            false,
                            theme,
                            cx.listener(move |this, _, _, cx| {
                                this.sidebar_context_menu = None;
                                this.handle_ai_action(
                                    crate::ai_state::AiAction::OpenBatch(
                                        crate::ai_state::BatchAiScope::Notebook(id7.clone()),
                                    ),
                                    cx,
                                );
                            }),
                        ));
                }
                menu = menu
                    .child(ctx_item("sb-arch-nb", "icons/archive.svg", if is_arch { locale.pick("Unarchive", "取消归档") } else { locale.pick("Archive", "归档") }, false, theme, cx.listener(move |this, _, _, cx| {
                        this.state.toggle_notebook_archive(&id3);
                        this.schedule_auto_sync(cx);
                        this.sidebar_context_menu = None;
                        cx.notify();
                    })));
                if !is_preset {
                    menu = menu
                        .child(ctx_divider(theme))
                        .child(ctx_item("sb-del-nb", "icons/trash.svg", tr(locale, "delete"), true, theme, cx.listener(move |this, _, _, cx| {
                            for nid in this.state.delete_notebook(&id4) {
                                crate::views::note_popout::close_popouts_for_note(nid.as_str(), cx);
                            }
                            this.sync_editor_inputs_to_active_note(cx);
                            this.schedule_auto_sync(cx);
                            this.sidebar_context_menu = None;
                            cx.notify();
                        })));
                }
            }
            SidebarContextTarget::Stack(name) => {
                let (s1, s2, s3) = (name.clone(), name.clone(), name.clone());
                menu = menu
                    .child(ctx_item("sb-new-nb-st", "icons/plus.svg", locale.pick("New Notebook in Stack", "在此组新建记事本"), false, theme, cx.listener(move |this, _, _, cx| {
                        this.dialog_ui.prepare_input(
                            this.state.locale.pick("Notebook name...", "输入记事本名称..."),
                            false,
                            "",
                            cx,
                        );
                        this.state.active_modal = Some(ActiveModal::NewItem(NewItemKind::NotebookInStack(s3.clone())));
                        this.sidebar_context_menu = None;
                        cx.notify();
                    })))
                    .child(ctx_item("sb-rn-st", "icons/note.svg", locale.pick("Rename Stack", "重命名记事本组"), false, theme, cx.listener(move |this, _, _, cx| {
                        this.dialog_ui.prepare_input("", false, &s1, cx);
                        this.state.active_modal = Some(ActiveModal::RenameItem {
                            kind: RenameKind::Stack(s1.clone()),
                            current: s1.clone(),
                        });
                        this.sidebar_context_menu = None;
                        cx.notify();
                    })))
                    .child(ctx_divider(theme))
                    .child(ctx_item("sb-del-st", "icons/trash.svg", locale.pick("Ungroup Stack", "解散记事本组"), true, theme, cx.listener(move |this, _, _, cx| {
                        this.state.delete_stack(&s2);
                        this.schedule_auto_sync(cx);
                        this.sidebar_context_menu = None;
                        cx.notify();
                    })));
            }
            SidebarContextTarget::Tag(tag) => {
                let (t1, t2) = (tag.clone(), tag.clone());
                menu = menu
                    .child(ctx_item("sb-rn-tag", "icons/tag.svg", locale.pick("Rename Tag", "重命名标签"), false, theme, cx.listener(move |this, _, _, cx| {
                        this.dialog_ui.prepare_input("", false, &t1, cx);
                        this.state.active_modal = Some(ActiveModal::RenameItem {
                            kind: RenameKind::Tag(t1.clone()),
                            current: t1.clone(),
                        });
                        this.sidebar_context_menu = None;
                        cx.notify();
                    })))
                    .child(ctx_divider(theme))
                    .child(ctx_item("sb-del-tag", "icons/trash.svg", tr(locale, "delete"), true, theme, cx.listener(move |this, _, _, cx| {
                        this.state.delete_tag(&t2);
                        this.schedule_auto_sync(cx);
                        this.sidebar_context_menu = None;
                        cx.notify();
                    })));
            }
            SidebarContextTarget::SmartNotebook(id) => {
                let sid = id.clone();
                menu = menu.child(ctx_item("sb-del-sm", "icons/trash.svg", tr(locale, "delete"), true, theme, cx.listener(move |this, _, _, cx| {
                    this.state.delete_smart_notebook(&sid);
                    this.schedule_auto_sync(cx);
                    this.sidebar_context_menu = None;
                    cx.notify();
                })));
            }
        }

        div()
            .id("sb-ctx-menu-scrim")
            .occlude()
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.sidebar_context_menu = None;
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.sidebar_context_menu = None;
                    cx.notify();
                }),
            )
            .on_scroll(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.sidebar_context_menu = None;
                cx.notify();
            }))
            .child(menu)
            .into_any_element()
    }

    pub(crate) fn copy_text_with_toast(&mut self, text: String, cx: &mut Context<Self>) {
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.show_toast(
                self.state
                    .locale
                    .pick("Copied to clipboard", "已复制到剪贴板"),
                false,
                cx,
            );
        }
    }

    pub(crate) fn copy_plain_text_with_toast(&mut self, text: &str, cx: &mut Context<Self>) {
        let clean = crate::plain_text::strip_formatting_to_plain_text(text);
        if !clean.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(clean));
            self.show_toast(
                self.state
                    .locale
                    .pick("Copied plain text", "已复制无格式文本"),
                false,
                cx,
            );
        }
    }

    pub(crate) fn active_selected_text(&self, cx: &App) -> Option<String> {
        if let Some(sel) = self
            .editor_ui
            .rich_selection
            .as_ref()
            .filter(|s| s.is_multi_block())
        {
            let txt = sel.extract_text(&self.state.editor_doc);
            if !txt.is_empty() {
                return Some(txt);
            }
        }
        for entity in [
            &self.editor_ui.block_input,
            &self.editor_ui.md_input,
            &self.editor_ui.title_input,
        ] {
            let inp = entity.read(cx);
            let sel = inp.selected_text();
            if !inp.masked && !sel.is_empty() {
                return Some(sel.to_owned());
            }
        }
        None
    }

    pub(crate) fn has_copyable_note_content(&self) -> bool {
        if matches!(
            self.state.editor_mode,
            EditorMode::MarkdownEdit | EditorMode::MarkdownSplit
        ) {
            !self.state.editor_markdown.trim().is_empty()
        } else {
            self.state.editor_doc.has_non_empty_text()
        }
    }

    pub(crate) fn active_note_copy_text(&self) -> String {
        if matches!(
            self.state.editor_mode,
            EditorMode::MarkdownEdit | EditorMode::MarkdownSplit
        ) {
            self.state.editor_markdown.clone()
        } else {
            self.state.editor_doc.plain_text()
        }
    }

    pub(crate) fn open_editor_context_menu(
        &mut self,
        target: EditorCtxTarget,
        link_url: Option<String>,
        x: f32,
        y: f32,
        cx: &mut Context<Self>,
    ) {
        let mut table_target = None;
        let text = match target {
            EditorCtxTarget::Block(idx) => self
                .state
                .editor_doc
                .block(idx)
                .map(RichBlock::plain_text)
                .unwrap_or_default(),
            EditorCtxTarget::TableCell(idx, r, c) => {
                table_target = Some((idx, r, c));
                self.state
                    .editor_doc
                    .block(idx)
                    .and_then(|b| match b {
                        RichBlock::Table { rows, .. } => {
                            rows.get(r).and_then(|row| row.get(c)).cloned()
                        }
                        _ => None,
                    })
                    .unwrap_or_default()
            }
            EditorCtxTarget::Text(s) => s,
        };
        let selected_text = self.active_selected_text(cx);
        self.context_menu = None;
        self.sidebar_context_menu = None;
        self.editor_ui.block_menu = None;
        self.editor_ui.slash_menu = None;
        self.editor_ui.tag_suggest = None;
        self.sync_popup_active_flag(cx);
        self.editor_context_menu = Some(EditorContextMenu {
            text,
            selected_text,
            link_url,
            table_target,
            x,
            y,
        });
        cx.notify();
    }

    pub(crate) fn render_editor_context_menu(
        &self,
        ctx: &EditorContextMenu,
        theme: &DsTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let locale = self.state.locale;
        let vp = window.viewport_size();
        let has_sel = ctx.selected_text.is_some();
        let has_blk =
            !ctx.text.trim().is_empty() && ctx.selected_text.as_deref() != Some(ctx.text.as_str());
        let has_link = ctx.link_url.is_some();
        let editable_table = ctx.table_target.and_then(|(idx, r, c)| {
            (self.state.is_active_note_editable() && self.state.editor_mode == EditorMode::RichText)
                .then_some(())
                .and_then(|()| match self.state.editor_doc.block(idx) {
                    Some(RichBlock::Table { rows, alignments }) => {
                        let rc = rows.len();
                        let cc = rows.first().map_or(1, Vec::len);
                        let al = alignments.get(c).copied().unwrap_or(BlockAlign::Left);
                        Some((idx, r, c, rc, cc, al))
                    }
                    _ => None,
                })
        });
        let has_all = self.has_copyable_note_content();
        let table_items = if let Some((_, _, _, rc, cc, _)) = editable_table {
            11 + usize::from(rc > 1) + usize::from(cc > 1) + usize::from(rc > 2) * 2
        } else {
            0
        };
        let item_count = usize::from(has_sel) * 2
            + usize::from(has_blk) * 2
            + usize::from(has_link)
            + usize::from(has_all) * 2
            + table_items;
        let divider_count = usize::from(has_all && (has_sel || has_blk || has_link))
            + if editable_table.is_some() { 5 } else { 0 };
        let menu_w = if editable_table.is_some() { 244.0 } else { 228.0 };
        let max_h = (f32::from(vp.height) - 16.0).max(200.0);
        let menu_h = ((item_count as f32) * 32.5 + (divider_count as f32) * 9.0 + 16.0).min(max_h);
        let (x, y) = crate::views::editor_popups::clamp_popup_position(
            ctx.x,
            ctx.y,
            menu_w,
            menu_h,
            f32::from(vp.width),
            f32::from(vp.height),
        );

        let mut menu = div()
            .id("editor-context-menu")
            .occlude()
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(menu_w))
            .max_h(px(max_h))
            .overflow_y_scroll()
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

        if let Some((idx, r, c, rc, cc, cur_align)) = editable_table {
            let tbl_item = |id: &'static str, icon: &'static str, label: &'static str, danger: bool, act: TableAction| {
                ctx_item(
                    id,
                    icon,
                    label,
                    danger,
                    theme,
                    cx.listener(move |this, _, _, cx| {
                        this.editor_context_menu = None;
                        this.editor_ui.active_block_idx = idx;
                        this.editor_ui.active_table_cell = Some((r, c));
                        this.handle_table_action(idx, act.clone(), cx);
                    }),
                )
            };
            let align_pill = |id: &'static str, icon: &'static str, align: BlockAlign| {
                let active = cur_align == align;
                div()
                    .id(id)
                    .flex_1()
                    .h(px(26.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .border_1()
                    .border_color(if active { theme.primary } else { theme.border })
                    .bg(if active { theme.primary_soft } else { theme.control_bg })
                    .hover(|s| s.bg(theme.control_hover_bg))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.editor_context_menu = None;
                        this.editor_ui.active_block_idx = idx;
                        this.editor_ui.active_table_cell = Some((r, c));
                        this.handle_table_action(idx, TableAction::SetColAlign(c, align), cx);
                    }))
                    .child(svg_icon(
                        icon,
                        14.0,
                        if active { theme.primary } else { theme.text_secondary },
                    ))
            };
            menu = menu
                .when(rc < MAX_TABLE_ROWS, |el| {
                    el.child(tbl_item("ed-ctx-r-above", "icons/table-row-above.svg", locale.pick("Insert Row Above", "上方插入行"), false, TableAction::InsertRowAbove(r)))
                        .child(tbl_item("ed-ctx-r-below", "icons/table-row-below.svg", locale.pick("Insert Row Below", "下方插入行"), false, TableAction::InsertRowBelow(r)))
                        .child(tbl_item("ed-ctx-r-dup", "icons/copy.svg", locale.pick("Duplicate Row", "复制当前行"), false, TableAction::DuplicateRow(r)))
                })
                .when(rc > 1, |el| {
                    el.child(tbl_item("ed-ctx-r-del", "icons/table-row-delete.svg", locale.pick("Delete Row", "删除当前行"), true, TableAction::DeleteRow(r)))
                })
                .child(ctx_divider(theme))
                .when(cc < MAX_TABLE_COLS, |el| {
                    el.child(tbl_item("ed-ctx-c-left", "icons/table-col-left.svg", locale.pick("Insert Column Left", "左侧插入列"), false, TableAction::InsertColLeft(c)))
                        .child(tbl_item("ed-ctx-c-right", "icons/table-col-right.svg", locale.pick("Insert Column Right", "右侧插入列"), false, TableAction::InsertColRight(c)))
                        .child(tbl_item("ed-ctx-c-dup", "icons/copy.svg", locale.pick("Duplicate Column", "复制当前列"), false, TableAction::DuplicateCol(c)))
                })
                .when(cc > 1, |el| {
                    el.child(tbl_item("ed-ctx-c-del", "icons/table-col-delete.svg", locale.pick("Delete Column", "删除当前列"), true, TableAction::DeleteCol(c)))
                })
                .child(ctx_divider(theme))
                .child(
                    div()
                        .flex_none()
                        .px_1()
                        .py_0p5()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(align_pill("ed-ctx-al-l", "icons/align-left.svg", BlockAlign::Left))
                        .child(align_pill("ed-ctx-al-c", "icons/align-center.svg", BlockAlign::Center))
                        .child(align_pill("ed-ctx-al-r", "icons/align-right.svg", BlockAlign::Right)),
                )
                .when(rc > 2, |el| {
                    el.child(tbl_item("ed-ctx-sort-asc", "icons/sort.svg", locale.pick("Sort Column A→Z", "按此列升序排序"), false, TableAction::SortByCol { col: c, ascending: true }))
                        .child(tbl_item("ed-ctx-sort-desc", "icons/sort.svg", locale.pick("Sort Column Z→A", "按此列降序排序"), false, TableAction::SortByCol { col: c, ascending: false }))
                })
                .child(tbl_item("ed-ctx-transpose", "icons/table-transpose.svg", locale.pick("Transpose Table", "行列转置"), false, TableAction::Transpose))
                .child(tbl_item("ed-ctx-clear-cell", "icons/eraser.svg", locale.pick("Clear Cell", "清空单元格"), false, TableAction::ClearCell(r, c)))
                .child(ctx_divider(theme))
                .child(tbl_item("ed-ctx-copy-md", "icons/export.svg", locale.pick("Copy Table as Markdown", "复制为 Markdown 表格"), false, TableAction::CopyAsMarkdown))
                .child(tbl_item("ed-ctx-para-below", "icons/plus.svg", locale.pick("Insert Paragraph Below", "在下方插入段落"), false, TableAction::InsertParagraphBelow))
                .child(tbl_item("ed-ctx-del-tbl", "icons/trash.svg", locale.pick("Delete Table", "删除整张表格"), true, TableAction::DeleteTable))
                .child(ctx_divider(theme));
        }

        let mut has_prior = false;
        if let Some(sel) = &ctx.selected_text {
            has_prior = true;
            let s = sel.clone();
            let s_plain = sel.clone();
            menu = menu
                .child(ctx_item(
                    "ed-ctx-copy-sel",
                    "icons/copy.svg",
                    locale.pick("Copy Selection", "复制选中内容"),
                    false,
                    theme,
                    cx.listener(move |this, _, _, cx| {
                        this.editor_context_menu = None;
                        this.copy_text_with_toast(s.clone(), cx);
                    }),
                ))
                .child(ctx_item(
                    "ed-ctx-copy-sel-plain",
                    "icons/copy.svg",
                    locale.pick("Copy as Plain Text", "复制为无格式文本"),
                    false,
                    theme,
                    cx.listener(move |this, _, _, cx| {
                        this.editor_context_menu = None;
                        this.copy_plain_text_with_toast(&s_plain, cx);
                    }),
                ));
        }
        if !ctx.text.trim().is_empty()
            && ctx.selected_text.as_deref() != Some(ctx.text.as_str())
        {
            has_prior = true;
            let blk = ctx.text.clone();
            let blk_plain = ctx.text.clone();
            menu = menu
                .child(ctx_item(
                    "ed-ctx-copy-blk",
                    "icons/copy.svg",
                    locale.pick("Copy Block Text", "复制此段内容"),
                    false,
                    theme,
                    cx.listener(move |this, _, _, cx| {
                        this.editor_context_menu = None;
                        this.copy_text_with_toast(blk.clone(), cx);
                    }),
                ))
                .child(ctx_item(
                    "ed-ctx-copy-blk-plain",
                    "icons/copy.svg",
                    locale.pick("Copy Block (Plain Text)", "复制此段（无格式）"),
                    false,
                    theme,
                    cx.listener(move |this, _, _, cx| {
                        this.editor_context_menu = None;
                        this.copy_plain_text_with_toast(&blk_plain, cx);
                    }),
                ));
        }
        if let Some(url) = &ctx.link_url {
            has_prior = true;
            let u = url.clone();
            menu = menu.child(ctx_item(
                "ed-ctx-copy-link",
                "icons/link.svg",
                locale.pick("Copy Link URL", "复制链接地址"),
                false,
                theme,
                cx.listener(move |this, _, _, cx| {
                    this.editor_context_menu = None;
                    this.copy_text_with_toast(u.clone(), cx);
                }),
            ));
        }
        if self.has_copyable_note_content() {
            if has_prior {
                menu = menu.child(ctx_divider(theme));
            }
            menu = menu
                .child(ctx_item(
                    "ed-ctx-copy-all",
                    "icons/note.svg",
                    locale.pick("Copy Full Note", "复制全文内容"),
                    false,
                    theme,
                    cx.listener(move |this, _, _, cx| {
                        this.editor_context_menu = None;
                        let full = this.active_note_copy_text();
                        this.copy_text_with_toast(full, cx);
                    }),
                ))
                .child(ctx_item(
                    "ed-ctx-copy-all-plain",
                    "icons/copy.svg",
                    locale.pick("Copy Full Note (Plain Text)", "复制全文（无格式文本）"),
                    false,
                    theme,
                    cx.listener(move |this, _, _, cx| {
                        this.editor_context_menu = None;
                        let full = this.active_note_copy_text();
                        this.copy_plain_text_with_toast(&full, cx);
                    }),
                ));
        }

        div()
            .id("ed-ctx-menu-scrim")
            .occlude()
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.editor_context_menu = None;
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.editor_context_menu = None;
                    cx.notify();
                }),
            )
            .on_scroll(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.editor_context_menu = None;
                cx.notify();
            }))
            .child(menu)
            .into_any_element()
    }
}

fn ctx_divider(theme: &DsTheme) -> gpui::Div {
    div().h(px(1.0)).my_1().flex_none().bg(theme.divider)
}

fn ctx_item(
    id: &'static str,
    icon_path: &'static str,
    label: &str,
    danger: bool,
    theme: &DsTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let fg = if danger { theme.danger } else { theme.text };
    let icon_fg = if danger { theme.danger } else { theme.text_secondary };
    let hover_bg = if danger { theme.danger_soft } else { theme.control_hover_bg };
    div()
        .id(id)
        .h(px(32.0))
        .flex_none()
        .px_2()
        .rounded(px(6.0))
        .flex()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .text_size(px(13.0))
        .text_color(fg)
        .hover(move |s| s.bg(hover_bg))
        .on_click(on_click)
        .child(svg_icon(icon_path, 15.0, icon_fg))
        .child(label.to_owned())
}
