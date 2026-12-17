//! Standalone pop-out window view for reading a single note (`UI-17` Open-in-Window).

use crate::i18n_ui::{UiLocale, UiLocaleExt};
use crate::state::{AppState, CachedImageEntry};
use crate::plain_text::strip_formatting_to_plain_text;
use crate::rich_model::{RichBlock, RichDocument};
use crate::text_input::TextInput;
use crate::theme::{DsTheme, resolve_editor_font, ui_font};
use crate::views::editor_blocks::{RichBlockStyle, load_block_input, render_rich_block};
use crate::views::editor_body::{EditorCtxTarget, centered_editor_row};
use crate::views::widgets::format_epoch;
use ds_types::id::ObjectId;
use ds_types::models::Note;
use gpui::{
    AnyWindowHandle, App, AppContext, ClipboardItem, Context, FontWeight, Global,
    InteractiveElement, IntoElement, ParentElement, Render, StatefulInteractiveElement, Styled,
    TaskExt, Window, WindowBackgroundAppearance, WindowBounds, WindowOptions, div, px, size,
};
use std::collections::{HashMap, HashSet};

#[cfg(test)]
pub(crate) fn is_popout_external_url_allowed(url: &str) -> bool {
    crate::rich_html_write::normalize_external_url(url).is_some()
}

pub(crate) fn collect_popout_image_keys(note: &Note, doc: &RichDocument) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut push_key = |key: &str| {
        if !key.is_empty() && seen.insert(key.to_owned()) {
            out.push(key.to_owned());
        }
    };
    for block in &doc.blocks {
        if let RichBlock::InlineImage { ref_id, .. } = block.as_ref() {
            push_key(ref_id);
        }
    }
    for att in note.attachments.values() {
        let key = att
            .ref_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                att.remote_file_id
                    .as_ref()
                    .map(ObjectId::as_str)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or(att.file_id.as_str());
        push_key(key);
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PopoutEntry<H> {
    note_id: String,
    is_encrypted: bool,
    handle: H,
}

#[derive(Debug)]
struct PopoutTracker<H> {
    entries: Vec<PopoutEntry<H>>,
}

impl<H> Default for PopoutTracker<H> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
}

impl<H> PopoutTracker<H> {
    fn register(&mut self, note_id: String, is_encrypted: bool, handle: H) {
        self.entries.push(PopoutEntry {
            note_id,
            is_encrypted,
            handle,
        });
    }

    fn retain_handles(&mut self, mut keep: impl FnMut(&H) -> bool) {
        self.entries.retain(|entry| keep(&entry.handle));
    }

    fn take_matching(&mut self, mut pred: impl FnMut(&PopoutEntry<H>) -> bool) -> Vec<H> {
        let mut taken = Vec::new();
        let mut kept = Vec::with_capacity(self.entries.len());
        for entry in self.entries.drain(..) {
            if pred(&entry) {
                taken.push(entry.handle);
            } else {
                kept.push(entry);
            }
        }
        self.entries = kept;
        taken
    }

    fn take_for_note(&mut self, note_id: &str) -> Vec<H> {
        self.take_matching(|e| e.note_id == note_id)
    }

    fn take_encrypted(&mut self) -> Vec<H> {
        self.take_matching(|e| e.is_encrypted)
    }

    fn take_all(&mut self) -> Vec<H> {
        self.take_matching(|_| true)
    }
}

/// Global registry tracking open [`NotePopoutWindow`] handles for lock/delete/unlink cleanup.
#[derive(Default)]
pub struct PopoutWindowRegistry {
    tracker: PopoutTracker<AnyWindowHandle>,
}

impl Global for PopoutWindowRegistry {}

fn close_popout_handles(
    cx: &mut App,
    take: impl FnOnce(&mut PopoutTracker<AnyWindowHandle>) -> Vec<AnyWindowHandle>,
) {
    if cx.try_global::<PopoutWindowRegistry>().is_none() {
        return;
    }
    let handles = take(&mut cx.global_mut::<PopoutWindowRegistry>().tracker);
    for handle in handles {
        let _ = handle.update(cx, |_, window, _| {
            window.remove_window();
        });
    }
}

/// Closes any open popout windows displaying `note_id`.
#[allow(dead_code)]
pub fn close_popouts_for_note(note_id: &str, cx: &mut App) {
    close_popout_handles(cx, |tracker| tracker.take_for_note(note_id));
}

/// Closes all open popout windows that display encrypted notes.
#[allow(dead_code)]
pub fn close_encrypted_popouts(cx: &mut App) {
    close_popout_handles(cx, PopoutTracker::take_encrypted);
}

/// Closes all open popout windows.
#[allow(dead_code)]
pub fn close_all_popouts(cx: &mut App) {
    close_popout_handles(cx, PopoutTracker::take_all);
}

/// Standalone read-only window showing a single note.
pub struct NotePopoutWindow {
    #[allow(dead_code)]
    note_id: String,
    #[allow(dead_code)]
    is_encrypted: bool,
    title: String,
    modified: i64,
    doc: RichDocument,
    images: HashMap<String, Option<CachedImageEntry>>,
    dummy_input: gpui::Entity<TextInput>,
    active_block_idx: Option<usize>,
    active_table_cell: Option<(usize, usize)>,
    font_size: u8,
    font_family: Option<String>,
    locale: UiLocale,
    _subscriptions: Vec<gpui::Subscription>,
}

impl NotePopoutWindow {
    /// Open a read-only snapshot of the active note, including unsaved edits.
    pub fn open(id: &ObjectId, state: &mut AppState, cx: &mut App) {
        state.flush_markdown_to_doc();
        let Some(note) = state.active_note.as_ref().filter(|note| &note.object_id == id) else {
            return;
        };
        if note.encrypt && !state.unlocked_notes.contains_key(id) {
            return;
        }
        let note_id = id.as_str().to_owned();
        let is_encrypted = note.encrypt;
        let title = state.editor_title.clone();
        let modified = note.mtime;
        let doc = state.editor_doc.clone();
        let refs = collect_popout_image_keys(note, &doc);
        let images = refs.into_iter().map(|id| {
            let image = state.cached_image_with_dims(&id);
            (id, image)
        }).collect();
        let font_size = state.settings.font_size.clamp(12, 32);
        let font_family = state.settings.editor_font_family.clone();
        let locale = state.locale;
        let bounds = gpui::Bounds::centered(None, size(px(760.0), px(620.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_background: WindowBackgroundAppearance::Opaque,
                focus: true,
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some(title.clone().into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| {
                let handle = window.window_handle();
                let live_ids: HashSet<_> = cx.windows().into_iter().map(|w| w.window_id()).collect();
                if cx.try_global::<PopoutWindowRegistry>().is_none() {
                    cx.set_global(PopoutWindowRegistry::default());
                }
                let reg = cx.global_mut::<PopoutWindowRegistry>();
                reg.tracker.retain_handles(|h| live_ids.contains(&h.window_id()));
                reg.tracker.register(note_id.clone(), is_encrypted, handle);
                cx.new(|cx| {
                    let dummy_input = cx.new(|cx| {
                        let mut inp = TextInput::new(cx).with_borderless(true).with_soft_wrap(true);
                        inp.read_only = true;
                        inp
                    });
                    let dummy_fh = dummy_input.read(cx).focus_handle.clone();
                    let subscriptions = vec![
                        cx.observe_global::<DsTheme>(|_: &mut Self, cx| cx.notify()),
                        cx.observe_window_activation(window, |this: &mut Self, win, cx| {
                            if !win.is_window_active() {
                                this.clear_active_block(win, cx);
                            }
                            cx.notify();
                        }),
                        cx.on_blur(&dummy_fh, window, |this: &mut Self, _win, cx| {
                            this.clear_active_block_state(cx);
                        }),
                    ];
                    Self {
                        note_id,
                        is_encrypted,
                        title,
                        modified,
                        doc,
                        images,
                        dummy_input,
                        active_block_idx: None,
                        active_table_cell: None,
                        font_size,
                        font_family,
                        locale,
                        _subscriptions: subscriptions,
                    }
                })
            },
        )
        .detach_and_log_err(cx);
    }

    fn clear_active_block_state(&mut self, cx: &mut Context<Self>) -> bool {
        let had_active =
            self.active_block_idx.take().is_some() || self.active_table_cell.take().is_some();
        let input_changed = self.dummy_input.update(cx, |inp, cx| {
            inp.stop_selecting();
            inp.pending_click_pos = None;
            inp.last_bounds = None;
            let sel_changed = !inp.selected_range.is_empty() || inp.selection_reversed;
            if sel_changed {
                let cur = inp.cursor_offset();
                inp.selected_range = cur..cur;
                inp.selection_reversed = false;
                cx.notify();
            }
            sel_changed
        });
        if had_active || input_changed {
            cx.notify();
            true
        } else {
            false
        }
    }

    fn clear_active_block(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let had_focus = self.dummy_input.read(cx).focus_handle.is_focused(window);
        if had_focus {
            window.blur(cx);
        }
        if !self.clear_active_block_state(cx) && had_focus {
            cx.notify();
        }
    }
}

impl Render for NotePopoutWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = DsTheme::shared(cx.global::<DsTheme>().mode);
        let theme = palette.as_ref();
        let locale = self.locale;
        let focused =
            window.is_window_active() && self.dummy_input.read(cx).focus_handle.is_focused(window);
        let mut col = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .px_2()
                    .font(resolve_editor_font(theme.reading_family(None)))
                    .text_size(px(28.0))
                    .line_height(gpui::relative(1.4))
                    .font_weight(FontWeight::BOLD)
                    .child(self.title.clone()),
            )
            .child(
                div()
                    .px_2()
                    .mb_2()
                    .pb_3()
                    .border_b_1()
                    .border_color(theme.divider)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.muted)
                            .child(format!("{} {}", locale.pick("Modified", "修改于"), format_epoch(self.modified))),
                    )
                    .child(
                        div()
                            .id("popout-copy-plain")
                            .px_2p5()
                            .py_1()
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .bg(theme.control_bg)
                            .border_1()
                            .border_color(theme.border)
                            .text_size(px(12.0))
                            .text_color(theme.text_secondary)
                            .hover(|s| s.bg(theme.control_hover_bg))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let clean = strip_formatting_to_plain_text(&this.doc.plain_text());
                                if !clean.is_empty() {
                                    cx.write_to_clipboard(ClipboardItem::new_string(clean));
                                }
                            }))
                            .child(locale.pick("Copy plain text", "复制纯文本")),
                    ),
            );

        for (idx, block) in self.doc.blocks.iter().enumerate() {
            let img = match block.as_ref() {
                RichBlock::InlineImage { ref_id, .. } => {
                    self.images.get(ref_id).cloned().flatten()
                }
                _ => None,
            };
            col = col.child(render_rich_block(
                idx,
                block.as_ref(),
                focused && self.active_block_idx == Some(idx),
                RichBlockStyle {
                    base_font_size: f32::from(self.font_size),
                    base_font_family: self.font_family.as_deref(),
                    highlight_match: false,
                    editable: false,
                    locale,
                    image_loading: false,
                    max_image_width: 720.0,
                    find_query: None,
                    is_active_find_block: false,
                    active_find_cell: None,
                    multi_selected: false,
                    focus_dimmed: false,
                    show_gutter: false,
                },
                self.active_table_cell.filter(|_| self.active_block_idx == Some(idx)),
                &self.dummy_input,
                img,
                theme,
                cx,
                |this, i, cell, ev, w, cx| {
                    let Some(blk) = this.doc.block(i) else {
                        return;
                    };
                    this.active_block_idx = Some(i);
                    this.active_table_cell = cell;
                    this.dummy_input.update(cx, |inp, cx| {
                        load_block_input(inp, blk, cell, f32::from(this.font_size), this.font_family.clone(), cx);
                        inp.set_pending_click(ev.position);
                    });
                    let fh = this.dummy_input.read(cx).focus_handle.clone();
                    fh.focus(w, cx);
                    cx.notify();
                },
                |_, _, _, _| {},
                |_, _, _, _, _| {},
                |_, _, _| {},
                |_, _, _, _| {},
                |_, url, _| {
                    if let Some(safe) = crate::rich_html_write::normalize_external_url(&url) {
                        let _ = open::that(&safe);
                    }
                },
                |this, target, lnk, _, _, cx| {
                    let out = lnk.unwrap_or_else(|| match target {
                        EditorCtxTarget::Block(i) => {
                            this.doc.block(i).map(RichBlock::plain_text).unwrap_or_default()
                        }
                        EditorCtxTarget::TableCell(i, r, c) => this
                            .doc
                            .block(i)
                            .and_then(|b| match b {
                                RichBlock::Table { rows, .. } => {
                                    rows.get(r).and_then(|row| row.get(c)).cloned()
                                }
                                _ => None,
                            })
                            .unwrap_or_default(),
                        EditorCtxTarget::Text(t) => t,
                    });
                    if !out.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(out));
                    }
                },
                |_, txt, cx| {
                    if !txt.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(txt));
                    }
                },
                |_, _, _, _| {},
            ));
        }
        div()
            .id("popout-scroll")
            .size_full()
            .min_w_0()
            .overflow_y_scroll()
            .font(ui_font())
            .bg(theme.editor_bg)
            .text_color(theme.text)
            .p_6()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, w, cx| this.clear_active_block(w, cx)),
            )
            .child(centered_editor_row(theme.reading_width(self.font_size), col))
    }
}

#[cfg(test)]
mod tests {
    use super::{PopoutTracker, collect_popout_image_keys, is_popout_external_url_allowed};
    use crate::rich_model::{RichBlock, RichDocument};
    use ds_types::id::ObjectId;
    use ds_types::models::{Attachment, Note, OwnerInfo, PermissionLevel};
    use std::collections::BTreeMap;

    fn sample_note(attachments: BTreeMap<String, Attachment>) -> Note {
        Note {
            object_id: ObjectId::from("n1"),
            remote_object_id: None,
            parent_id: ObjectId::from("nb1"),
            title: "Test".into(),
            brief: String::new(),
            content: String::new(),
            thumb: None,
            thumb_path: None,
            thumb_url: None,
            source_url: None,
            latitude: None,
            longitude: None,
            location: None,
            owner: OwnerInfo { uid: 1, display_name: "u".into() },
            commit_msg: None,
            acl: None,
            perm: PermissionLevel::Rw,
            ver: "1".into(),
            mtime: 1,
            ctime: 1,
            recycle: false,
            encrypt: false,
            token: None,
            individual_joined: false,
            individual_shared: false,
            archive: false,
            empty: false,
            tags: vec![],
            attachments,
        }
    }

    #[test]
    fn allows_safe_external_urls_and_collects_explicit_ref_ids() {
        assert!(is_popout_external_url_allowed("https://example.com"));
        assert!(is_popout_external_url_allowed("http://192.168.1.10:5000"));
        assert!(is_popout_external_url_allowed("mailto:user@example.com"));

        let mut atts = BTreeMap::new();
        atts.insert(
            "f1".into(),
            Attachment {
                file_id: ObjectId::from("f1"),
                remote_file_id: None,
                parent_id: ObjectId::from("n1"),
                md5: String::new(),
                path: String::new(),
                filename: "a.png".into(),
                size: 10,
                width: 10,
                height: 10,
                mime_type: "image/png".into(),
                ctime: 1,
                ref_id: Some("ref_a".into()),
                pdf_ref: None,
                url: None,
                progress: 100,
                encrypt: false,
                extra: None,
            },
        );
        let note = sample_note(atts);
        let doc = RichDocument {
            blocks: vec![std::sync::Arc::new(RichBlock::InlineImage {
                ref_id: "ref_a".into(),
                alt: "a".into(),
                width_px: None,
            })],
        };
        assert_eq!(collect_popout_image_keys(&note, &doc), vec!["ref_a".to_owned()]);
    }

    #[test]
    fn rejects_unsafe_and_internal_urls_for_popout_external_open() {
        assert!(!is_popout_external_url_allowed("file:///etc/passwd"));
        assert!(!is_popout_external_url_allowed("javascript:alert(1)"));
        assert!(!is_popout_external_url_allowed("notestation://local/self/n1"));
        assert!(!is_popout_external_url_allowed(r"\\evil\share\payload.exe"));
        assert!(!is_popout_external_url_allowed("ms-msdt:/id"));
    }

    #[test]
    fn collects_inline_image_keys_and_attachment_id_fallbacks() {
        let mut atts = BTreeMap::new();
        atts.insert(
            "f1".into(),
            Attachment {
                file_id: ObjectId::from("f1"),
                remote_file_id: Some(ObjectId::from("rf1")),
                parent_id: ObjectId::from("n1"),
                md5: String::new(),
                path: String::new(),
                filename: "a.png".into(),
                size: 10,
                width: 10,
                height: 10,
                mime_type: "image/png".into(),
                ctime: 1,
                ref_id: None,
                pdf_ref: None,
                url: None,
                progress: 100,
                encrypt: false,
                extra: None,
            },
        );
        atts.insert(
            "f2".into(),
            Attachment {
                file_id: ObjectId::from("f2"),
                remote_file_id: None,
                parent_id: ObjectId::from("n1"),
                md5: String::new(),
                path: String::new(),
                filename: "b.png".into(),
                size: 10,
                width: 10,
                height: 10,
                mime_type: "image/png".into(),
                ctime: 1,
                ref_id: None,
                pdf_ref: None,
                url: None,
                progress: 100,
                encrypt: false,
                extra: None,
            },
        );
        let note = sample_note(atts);
        let doc = RichDocument {
            blocks: vec![std::sync::Arc::new(RichBlock::InlineImage {
                ref_id: "doc_img_1".into(),
                alt: "a".into(),
                width_px: None,
            })],
        };
        let keys = collect_popout_image_keys(&note, &doc);
        assert!(keys.contains(&"doc_img_1".to_owned()));
        assert!(keys.contains(&"rf1".to_owned()));
        assert!(keys.contains(&"f2".to_owned()));
        assert!(!keys.contains(&"f1".to_owned()));
    }

    #[test]
    fn popout_tracker_closes_matching_note_encrypted_only_and_all() {
        let mut tracker = PopoutTracker::default();
        tracker.register("n_enc_1".into(), true, 1usize);
        tracker.register("n_enc_2".into(), true, 2usize);
        tracker.register("n_plain".into(), false, 3usize);
        tracker.register("n_enc_1".into(), true, 4usize);

        assert_eq!(tracker.take_for_note("n_enc_1"), vec![1, 4]);
        assert_eq!(tracker.take_for_note("missing"), Vec::<usize>::new());
        assert_eq!(tracker.take_encrypted(), vec![2]);
        assert_eq!(tracker.take_all(), vec![3]);
        assert!(tracker.take_all().is_empty());
    }
}
