//! Editor UI state/callbacks, header & attachment section renderers for [`super::editor`].

use crate::i18n_ui::{UiLocale, UiLocaleExt};
use crate::pdf_cache::PdfInlinePreviewState;
use crate::pdf_render::{format_file_size, is_pdf_attachment_meta};
use crate::rich_input_rules::BlockConvertKind;
use crate::rich_model::RichBlock;
use crate::rich_selection::RichBlockSelection;
use crate::rich_table::{DEFAULT_TABLE_COLS, DEFAULT_TABLE_ROWS, TableAction};
use crate::state::CachedImageEntry;
use crate::text_input::TextInput;
use crate::theme::DsTheme;
use crate::views::editor_block_list::EditorBlockList;
use crate::views::editor_md_chrome::OutlineJumpCb;
use crate::views::editor_popups::{BlockActionMenuState, SlashMenuState, TagSuggestState};
use crate::views::editor_toolbar::{EditorMenu, EditorToolbarAction};
use crate::views::pdf_viewer::{PdfInlineCallbacks, render_inline_pdf_card};
use crate::views::shell_pdf::attachment_matches_pdf_ref;
use crate::views::widgets::{
    ArgCb, ClickCb, RcArgCb, RcClickCb, RcTwoArgCb, RefArgCb, TwoArgCb, format_epoch, hint,
    svg_icon, tabular_numerals, tool_button,
};
use ds_types::id::ObjectId;
use ds_types::models::Note;
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Entity, ExternalPaths, FocusHandle, FontWeight,
    InteractiveElement, IntoElement, ListState, MouseDownEvent, MouseMoveEvent, ParentElement, ScrollHandle, StatefulInteractiveElement, Styled, Window, div,
    px,
};
use std::rc::Rc;
use std::sync::Arc;

/// Focus handles, virtualized `ListState`, and entity-backed inputs owned by the editor pane.
pub struct EditorUiState {
    pub title_input: Entity<TextInput>,
    pub tag_input: Entity<TextInput>,
    pub find_input: Entity<TextInput>,
    pub replace_input: Entity<TextInput>,
    pub unlock_input: Entity<TextInput>,
    pub block_input: Entity<TextInput>,
    pub md_input: Entity<TextInput>,
    pub linked_todo_input: Entity<TextInput>,
    pub block_list: EditorBlockList,
    /// The [`ListState`] of `block_list`.
    pub block_list_state: ListState,
    pub unlock_error: Option<String>,
    pub unlock_show_password: bool,
    pub active_block_idx: usize,
    pub active_table_cell: Option<(usize, usize)>,
    pub rich_selection: Option<RichBlockSelection>,
    pub rich_drag_anchor: Option<usize>,
    /// Where the left button went down in a block's gutter, until it is released.
    pub gutter_press: Option<gpui::Point<gpui::Pixels>>,
    pub slash_menu: Option<SlashMenuState>,
    pub tag_suggest: Option<TagSuggestState>,
    pub block_menu: Option<BlockActionMenuState>,
    pub menu: Option<EditorMenu>,
    pub table_picker_size: (usize, usize),
    pub pending_focus_block_input: bool,
    pub pending_focus_md_input: bool,
    /// Hands the focus to the shell root, away from inputs that are not rendered.
    pub pending_focus_shell: bool,
    pub md_outline_open: bool,
    pub md_sync_scroll: bool,
    pub md_edit_scroll: ScrollHandle,
    pub md_preview_list: EditorBlockList,
    pub md_split_edit_scroll: ScrollHandle,
    pub md_split_preview_list: EditorBlockList,
    pub body_focus: FocusHandle,
    pub hydrating_images: bool,
}

impl EditorUiState {
    /// Allocates IME-enabled [`TextInput`] entities and the virtualized [`ListState`].
    pub fn new(cx: &mut App) -> Self {
        let title_input = cx.new(|cx| {
            TextInput::new(cx)
                .with_placeholder("Untitled Note")
                .with_borderless(true)
                .with_soft_wrap(true)
                .with_local_undo(false)
                .with_font_size(28.0)
                .with_font_weight(FontWeight::BOLD)
        });
        let tag_input = cx.new(|cx| {
            TextInput::new(cx).with_placeholder("Add tag (Enter)").with_font_size(12.0).with_borderless(true)
        });
        let find_input = cx.new(|cx| TextInput::new(cx).with_placeholder("Find in note...").with_min_height(30.0));
        let replace_input = cx.new(|cx| TextInput::new(cx).with_placeholder("Replace with...").with_min_height(30.0));
        let unlock_input = cx.new(|cx| TextInput::new(cx).with_placeholder("Passphrase...").with_masked(true));
        let block_input = cx.new(|cx| {
            TextInput::new(cx)
                .with_borderless(true)
                .with_soft_wrap(true)
                .with_delegate_editor_shortcuts(true)
                .with_local_undo(false)
                .with_font_size(16.0)
        });
        let md_input = cx.new(|cx| {
            TextInput::new(cx)
                .with_placeholder("Write Markdown...")
                .with_multiline(true)
                .with_borderless(true)
                .with_markdown_mode(true)
                .with_font_size(16.0)
                .with_min_height(420.0)
        });
        let linked_todo_input = cx.new(|cx| {
            TextInput::new(cx).with_placeholder("New linked task...").with_min_height(30.0)
        });
        let block_list = EditorBlockList::default();
        let block_list_state = block_list.state.clone();
        Self {
            title_input,
            tag_input,
            find_input,
            replace_input,
            unlock_input,
            block_input,
            md_input,
            linked_todo_input,
            block_list,
            block_list_state,
            unlock_error: None,
            unlock_show_password: false,
            active_block_idx: 0,
            active_table_cell: None,
            rich_selection: None,
            rich_drag_anchor: None,
            gutter_press: None,
            slash_menu: None,
            tag_suggest: None,
            block_menu: None,
            menu: None,
            table_picker_size: (DEFAULT_TABLE_ROWS, DEFAULT_TABLE_COLS),
            pending_focus_block_input: false,
            pending_focus_md_input: false,
            pending_focus_shell: false,
            md_outline_open: false,
            md_sync_scroll: true,
            md_edit_scroll: ScrollHandle::new(),
            md_preview_list: EditorBlockList::default(),
            md_split_edit_scroll: ScrollHandle::new(),
            md_split_preview_list: EditorBlockList::default(),
            body_focus: cx.focus_handle(),
            hydrating_images: false,
        }
    }
}

impl EditorUiState {
    /// Re-measures every block after a font or theme change, keeping scroll positions.
    pub(crate) fn remeasure_blocks(&self) {
        self.block_list_state.remeasure();
        self.md_preview_list.state.remeasure();
        self.md_split_preview_list.state.remeasure();
    }
}

/// Deferred context-menu source resolved lazily only when opening the menu.
#[derive(Clone, Debug)]
pub enum EditorCtxTarget {
    Block(usize),
    TableCell(usize, usize, usize),
    Text(String),
}

pub(crate) type SelectBlockCb<T> =
    Box<dyn Fn(&mut T, usize, Option<(usize, usize)>, &MouseDownEvent, &mut Window, &mut Context<T>)>;
pub(crate) type RcSelectBlockCb<T> =
    Rc<dyn Fn(&mut T, usize, Option<(usize, usize)>, &MouseDownEvent, &mut Window, &mut Context<T>)>;
pub(crate) type DragHoverBlockCb<T> = Box<dyn Fn(&mut T, usize, &MouseMoveEvent, &mut Context<T>)>;
pub(crate) type RcDragHoverBlockCb<T> = Rc<dyn Fn(&mut T, usize, &MouseMoveEvent, &mut Context<T>)>;
pub(crate) type OpenBlockMenuCb<T> = Box<dyn Fn(&mut T, usize, f32, f32, &mut Context<T>)>;
pub(crate) type RcOpenBlockMenuCb<T> = Rc<dyn Fn(&mut T, usize, f32, f32, &mut Context<T>)>;
pub(crate) type EditorCtxCb<T> =
    Box<dyn Fn(&mut T, EditorCtxTarget, Option<String>, f32, f32, &mut Context<T>)>;
pub(crate) type RcEditorCtxCb<T> =
    Rc<dyn Fn(&mut T, EditorCtxTarget, Option<String>, f32, f32, &mut Context<T>)>;
pub(crate) type NotifyCb<T> = Box<dyn Fn(&mut T, &mut Context<T>)>;
pub(crate) type WinArgCb<T, A> = Box<dyn Fn(&mut T, A, &mut Window, &mut Context<T>)>;
pub(crate) type BlankClickCb<T> =
    Box<dyn Fn(&mut T, &gpui::MouseDownEvent, &mut Window, &mut Context<T>)>;
pub(crate) type RcBlankClickCb<T> =
    Rc<dyn Fn(&mut T, &gpui::MouseDownEvent, &mut Window, &mut Context<T>)>;

/// Callback bundle for [`super::editor::render_editor_pane`] to keep argument counts clean.
pub struct EditorCallbacks<T: 'static> {
    pub block_at: fn(&T, usize) -> Option<Arc<RichBlock>>,
    pub is_find_match: fn(&T, usize) -> bool,
    pub cached_image: fn(&mut T, &str) -> Option<CachedImageEntry>,
    pub on_toolbar: ArgCb<T, EditorToolbarAction>,
    pub on_new_note: ClickCb<T>,
    pub on_body_blank_click: BlankClickCb<T>,
    pub on_remove_tag: ArgCb<T, String>,
    pub on_toggle_meta: ClickCb<T>,
    pub on_move_active_note: ClickCb<T>,
    pub on_unlock_submit: ClickCb<T>,
    pub on_toggle_unlock_password: ClickCb<T>,
    pub on_find_nav: ArgCb<T, isize>,
    pub on_replace: ArgCb<T, bool>,
    pub on_toggle_check: ArgCb<T, usize>,
    pub on_select_block: SelectBlockCb<T>,
    pub on_drag_hover_block: DragHoverBlockCb<T>,
    pub on_copy_active: ArgCb<T, bool>,
    pub on_select_all_blocks: NotifyCb<T>,
    pub on_clear_rich_selection: NotifyCb<T>,
    pub on_open_block_menu: OpenBlockMenuCb<T>,
    pub on_apply_slash_cmd: ArgCb<T, BlockConvertKind>,
    pub on_apply_tag_suggest: ArgCb<T, String>,
    pub on_dismiss_editor_popups: NotifyCb<T>,
    pub on_jump_rich_outline: ArgCb<T, usize>,
    pub on_table_action: ArgCb<T, (usize, TableAction)>,
    pub on_remove_block: WinArgCb<T, usize>,
    pub on_delete_rich_selection: WinArgCb<T, bool>,
    pub on_open_image: TwoArgCb<T, String, String>,
    pub on_open_pdf: ArgCb<T, (ObjectId, String, u32)>,
    pub on_pdf_inline_page: ArgCb<T, (ObjectId, u32)>,
    pub on_pdf_inline_toggle: ArgCb<T, ObjectId>,
    pub on_pdf_inline_retry: ArgCb<T, ObjectId>,
    pub on_open_link: ArgCb<T, String>,
    pub on_editor_context_menu: EditorCtxCb<T>,
    pub on_copy_text: ArgCb<T, String>,
    pub on_open_attachment: TwoArgCb<T, ObjectId, String>,
    pub on_save_attachment: TwoArgCb<T, ObjectId, String>,
    pub on_remove_attachment: ArgCb<T, ObjectId>,
    pub on_drop_files: RefArgCb<T, ExternalPaths>,
    pub on_restore_trash: ClickCb<T>,
    pub on_toggle_linked_todo: ArgCb<T, ObjectId>,
    pub on_add_linked_todo: ArgCb<T, ObjectId>,
    pub on_convert_todo_to_note: ArgCb<T, ObjectId>,
    pub on_toggle_md_focus: ClickCb<T>,
    pub on_toggle_md_outline: ClickCb<T>,
    pub on_toggle_md_sync: ClickCb<T>,
    pub on_jump_outline: OutlineJumpCb<T>,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_editor_header<T: 'static>(
    title_input: Entity<TextInput>,
    tag_input: Entity<TextInput>,
    title_focused: bool,
    left_pad: f32,
    note: &Note,
    nb_name: &str,
    metadata_expanded: bool,
    editable: bool,
    locale: UiLocale,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_toggle_meta: RcClickCb<T>,
    on_move_active_note: RcClickCb<T>,
    on_remove_tag: RcArgCb<T, String>,
    on_open_link: RcArgCb<T, String>,
) -> AnyElement {
    let toggle = if metadata_expanded {
        locale.pick("Hide details", "收起详情")
    } else {
        locale.pick("Show details", "展开详情")
    };
    let timestamp = |icon, label, time| {
        div().flex().items_center().gap_1().flex_none()
            .text_size(px(12.0))
            .font_features(tabular_numerals())
            .text_color(theme.muted)
            .child(svg_icon(icon, 14.0, theme.muted))
            .child(format!("{label} {}", format_epoch(time)))
    };
    let mut meta_bar = div()
        .flex()
        .flex_col()
        .gap_2()
        .pb_3()
        .border_b_1()
        .border_color(theme.divider)
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_x_4()
                        .gap_y_1()
                        .flex_wrap()
                        .child(
                            div().id("ed-notebook-name")
                                .max_w(px(212.0)).min_w_0().px_2().py(px(2.0)).rounded(px(5.0)).bg(theme.primary_soft)
                                .border_1().border_color(gpui::transparent_black())
                                .flex().items_center().gap_1()
                                .text_size(px(13.0)).text_color(theme.primary)
                                .font_weight(FontWeight::MEDIUM)
                                .tooltip(hint(if editable {
                                    locale.pick("Click to move note to another notebook", "点击移动笔记到指定笔记本").to_owned()
                                } else {
                                    nb_name.to_owned()
                                }))
                                .child(svg_icon("icons/notebook.svg", 14.0, theme.primary))
                                .child(div().truncate().min_w_0().child(nb_name.to_owned()))
                                .when(editable, |el| {
                                    let mv_cb = on_move_active_note.clone();
                                    el.cursor_pointer()
                                        .hover(|s| s.bg(theme.selected_bg).border_color(theme.primary_border))
                                        .on_click(cx.listener(move |this, ev, w, cx| mv_cb(this, ev, w, cx)))
                                        .child(svg_icon("icons/chevron-down.svg", 12.0, theme.primary))
                                }),
                        )
                        .child(timestamp("icons/clock.svg", locale.pick("Modified", "修改于"), note.mtime))
                        .when(metadata_expanded, |el| {
                            el.child(timestamp("icons/calendar.svg", locale.pick("Created", "创建于"), note.ctime))
                        }),
                )
                .child(
                    tool_button("ed-toggle-meta", toggle, false, theme)
                        .aria_expanded(metadata_expanded)
                        .h(px(24.0))
                        .on_click(cx.listener(move |this, ev, w, cx| on_toggle_meta(this, ev, w, cx)))
                        .child(svg_icon(
                            if metadata_expanded { "icons/chevron-up.svg" } else { "icons/chevron-down.svg" },
                            16.0,
                            theme.muted,
                        )),
                ),
        );

    if metadata_expanded {
        let mut tags_row = div().flex().items_center().gap_2().flex_wrap();
        for (i, tag) in note.tags.iter().enumerate() {
            let tag_del = tag.clone();
            let rm_cb = on_remove_tag.clone();
            tags_row = tags_row.child(
                div().id(("ed-tag-chip", i)).max_w_full().min_w_0()
                    .h(px(24.0)).px_2().rounded(px(6.0)).bg(theme.control_bg)
                    .flex().items_center().gap_1()
                    .text_size(px(12.0)).text_color(theme.text_secondary)
                    .child(svg_icon("icons/tag.svg", 12.0, theme.muted))
                    .child(div().min_w_0().truncate().child(tag.clone()))
                    .when(editable, |el| {
                        el.child(
                            div().id(("ed-tag-rm", i)).size(px(16.0)).flex_none()
                                .flex().items_center().justify_center().rounded(px(4.0))
                                .cursor_pointer().hover(|s| s.bg(theme.control_hover_bg))
                                .tooltip(hint(locale.pick("Remove tag", "移除标签")))
                                .on_click(cx.listener(move |this, _, _, cx| rm_cb(this, tag_del.clone(), cx)))
                                .child(svg_icon("icons/close.svg", 11.0, theme.muted)),
                        )
                    }),
            );
        }
        if editable {
            let tag_focus = tag_input.read(cx).focus_handle.clone();
            tags_row = tags_row.child(
                div().id("ed-add-tag").key_context("LocalUndoInput").w(px(152.0)).h(px(26.0))
                    .flex().items_center().gap_1().px_1().rounded(px(6.0))
                    .border_1().border_color(gpui::transparent_black())
                    .cursor_text().hover(|s| s.bg(theme.input_bg).border_color(theme.divider))
                    .on_mouse_down(gpui::MouseButton::Left, move |_, w, cx| {
                        cx.stop_propagation();
                        tag_focus.focus(w, cx);
                    })
                    .child(svg_icon("icons/plus.svg", 14.0, theme.muted))
                    .child(div().flex_1().min_w_0().child(tag_input)),
            );
        }
        if editable || !note.tags.is_empty() {
            meta_bar = meta_bar.child(tags_row);
        }
        if let Some(src) = note.source_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let url_open = src.to_owned();
            meta_bar = meta_bar.child(
                div().id("ed-source-url")
                    .cursor_pointer().flex().items_center().gap_1().min_w_0()
                    .text_size(px(12.0)).text_color(theme.primary)
                    .hover(|s| s.underline())
                    .tooltip(hint(url_open.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| on_open_link(this, url_open.clone(), cx)))
                    .child(svg_icon("icons/link.svg", 14.0, theme.primary))
                    .child(div().min_w_0().truncate().child(format!("{}  {src}", locale.pick("Source", "来源")))),
            );
        }
    }

    div()
        .w_full()
        .min_w_0()
        .pl(px(left_pad))
        .pr_2()
        .pt_1()
        .pb_3()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div().id("editor-title-box")
                .border_b_1()
                .border_color(if title_focused { theme.primary } else { gpui::transparent_black() })
                .child(title_input),
        )
        .child(meta_bar)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_attachments_section<T: 'static>(
    note: &Note,
    inline_pdf_refs: &[String],
    left_pad: f32,
    max_pdf_width: f32,
    editable: bool,
    locale: UiLocale,
    theme: &DsTheme,
    cx: &mut Context<T>,
    img_rc: RcTwoArgCb<T, String, String>,
    open_att_rc: RcTwoArgCb<T, ObjectId, String>,
    save_att_rc: RcTwoArgCb<T, ObjectId, String>,
    rm_att_rc: RcArgCb<T, ObjectId>,
    pdf_cb: &PdfInlineCallbacks<T>,
    pdf_previews: &[PdfInlinePreviewState],
) -> AnyElement {
    let mut chips = div().flex().flex_wrap().gap_2();
    let mut pdf_cards: Vec<AnyElement> = Vec::new();
    for (i, att) in note.attachments.values().enumerate() {
        let fname = att.filename.clone();
        let fname2 = att.filename.clone();
        let fid = att.file_id.clone();
        let fid2 = att.file_id.clone();
        let fid_pdf = att.file_id.clone();
        let fname_pdf = att.filename.clone();
        let fid_del = att.file_id.clone();
        let ref_id = att.ref_id.clone().unwrap_or_else(|| att.file_id.as_str().to_owned());
        let lower_name = att.filename.to_ascii_lowercase();
        let is_img = att.mime_type == "image"
            || att.mime_type.starts_with("image/")
            || lower_name.ends_with(".png")
            || lower_name.ends_with(".jpg")
            || lower_name.ends_with(".jpeg")
            || lower_name.ends_with(".gif")
            || lower_name.ends_with(".webp")
            || lower_name.ends_with(".bmp");
        let is_pdf = is_pdf_attachment_meta(&att.mime_type, &att.filename, att.pdf_ref.as_deref())
            || inline_pdf_refs
                .iter()
                .any(|r| attachment_matches_pdf_ref(att, r));
        let size_label = format_file_size(att.size);
        let open_att = open_att_rc.clone();
        let save_att = save_att_rc.clone();
        let open_img = img_rc.clone();
        let open_pdf = pdf_cb.on_open_pdf.clone();
        let rm_att = rm_att_rc.clone();
        let chip_icon = if is_pdf {
            "icons/file-pdf.svg"
        } else if is_img {
            "icons/image.svg"
        } else {
            "icons/attach.svg"
        };
        let preview_state = is_pdf
            .then(|| {
                pdf_previews
                    .iter()
                    .find(|p| p.file_id == att.file_id)
            })
            .flatten();
        let pdf_open_page = preview_state.map_or(0, |p| p.current_page);
        chips = chips.child(
            div()
                .id(("ed-att-chip", i))
                .px_2p5()
                .py_1p5()
                .rounded(px(8.0))
                .bg(theme.control_bg)
                .border_1()
                .border_color(if is_pdf { theme.primary_border } else { theme.border })
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .id(("ed-att-open", i))
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if is_pdf {
                                open_pdf(this, (fid_pdf.clone(), fname_pdf.clone(), pdf_open_page), cx);
                            } else if is_img {
                                open_img(this, fname.clone(), ref_id.clone(), cx);
                            } else {
                                open_att(this, fid.clone(), fname.clone(), cx);
                            }
                        }))
                        .child(svg_icon(chip_icon, 13.0, theme.primary))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .text_color(theme.text)
                                .child(format!("{} ({size_label})", att.filename)),
                        )
                        .when(is_pdf, |el| {
                            el.child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(4.0))
                                    .bg(theme.primary_soft)
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.primary)
                                    .child(locale.pick("Preview", "预览")),
                            )
                        }),
                )
                .child(
                    div()
                        .id(("ed-att-save", i))
                        .px_1p5()
                        .py_0p5()
                        .rounded(px(5.0))
                        .bg(theme.card_bg)
                        .cursor_pointer()
                        .text_size(px(12.0))
                        .text_color(theme.primary)
                        .on_click(cx.listener(move |this, _, _, cx| { save_att(this, fid2.clone(), fname2.clone(), cx); }))
                        .child(locale.pick("Save As", "另存为")),
                )
                .when(editable, |el| {
                    el.child(
                        div()
                            .id(("ed-att-del", i))
                            .px_1()
                            .py_0p5()
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.danger_soft))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                rm_att(this, fid_del.clone(), cx);
                            }))
                            .child(svg_icon("icons/close.svg", 10.0, theme.muted)),
                    )
                }),
        );

        if is_pdf {
            let already_inline = inline_pdf_refs
                .iter()
                .any(|r| attachment_matches_pdf_ref(att, r));
            if !already_inline
                && let Some(preview) = preview_state
            {
                pdf_cards.push(render_inline_pdf_card(
                    10_000 + i,
                    preview,
                    max_pdf_width,
                    locale,
                    theme,
                    cx,
                    pdf_cb,
                ));
            }
        }
    }
    let mut section = div()
        .w_full()
        .min_w_0()
        .pl(px(left_pad))
        .pr_2()
        .mt_4()
        .pt_3()
        .border_t_1()
        .border_color(theme.divider)
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted)
                .child(format!(
                    "{} ({})",
                    locale.pick("Attachments", "附件"),
                    note.attachments.len()
                )),
        )
        .child(chips);
    for card in pdf_cards {
        section = section.child(card);
    }
    section.into_any_element()
}

pub(crate) fn centered_editor_row(width: f32, child: impl IntoElement) -> AnyElement {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .justify_center()
        .child(
            div()
                .w_full()
                .min_w_0()
                .max_w(px(width))
                .overflow_x_hidden()
                .child(child),
        )
        .into_any_element()
}
