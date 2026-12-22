//! Root GPUI view for the window header, three workspace panes, and overlays.

use crate::i18n_ui::{UiLocaleExt, tr};
use crate::shortcuts::{
    DeleteSelection, DismissOrEscape, EditorRedo, EditorUndo, FindInNote, FocusGlobalSearch,
    FocusNoteTag, FocusNoteTitle, MoveNoteToNotebook, NewNote, OpenSettings, QuitApplication,
    SaveNote, ToggleFullscreen, ToggleTodoDrawer, TriggerSync, register_key_bindings,
};
use crate::state::{ActiveModal, AppState, NoteListMode, SettingsTab, SidebarContextTarget, SidebarNav};
use crate::text_input::TextInput;
use crate::theme::{DsTheme, ThemeMode, ui_font};
use crate::tray::TrayCommand;
use crate::views::dialogs::DialogUiState;
use crate::views::editor::EditorUiState;
use crate::views::login::LoginFormState;
use crate::views::note_list::NoteListUiState;
use crate::views::shell_subs::attach_shell_subscriptions;
use crate::views::shell_workspace::{
    EditorPaneView, NoteListPaneView, PaneWidths, SidebarPaneView, cached_fill_style,
};
use crate::views::sidebar::SidebarDropIndicator;
use crate::views::theme_picker::render_topbar_theme_popover;
use crate::views::titlebar::render_titlebar;
use crate::views::todo_center::{TodoUiState, render_todo_center};
use crate::views::pdf_viewer::PdfViewerState;
use crate::views::viewer::ImageViewerState;
use crate::views::widgets::ui_button;
use ds_types::id::ObjectId;
use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, Context, Entity, FocusHandle, Focusable, Global, InteractiveElement,
    IntoElement, MouseButton, MouseMoveEvent, MouseUpEvent, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Task, Window, div, px,
};
use std::collections::HashSet;
use std::sync::Arc;

/// Global sync flag allowing `main.rs` close handler to inspect `close_to_tray`.
#[derive(Debug, Clone, Copy, Default)]
pub struct CloseToTraySetting(pub bool);
impl Global for CloseToTraySetting {}

/// Right-click context menu state for note rows.
#[derive(Debug, Clone)]
pub struct NoteContextMenu {
    pub note_id: ObjectId,
    pub x: f32,
    pub y: f32,
}

/// Right-click context menu state for sidebar items.
#[derive(Debug, Clone)]
pub struct SidebarContextMenu {
    pub target: SidebarContextTarget,
    pub x: f32,
    pub y: f32,
}

/// Transient toast notification payload supporting optional error details modal.
#[derive(Debug, Clone)]
pub struct ToastNotice {
    pub message: SharedString,
    pub is_error: bool,
    pub detail: Option<String>,
}

/// Right-click context menu state for editor blocks, table cells, links, and selections.
#[derive(Debug, Clone)]
pub struct EditorContextMenu {
    pub text: String,
    pub selected_text: Option<String>,
    pub link_url: Option<String>,
    pub table_target: Option<(usize, usize, usize)>,
    pub x: f32,
    pub y: f32,
}

/// Root GPUI desktop shell entity.
pub struct DsNoteShell {
    pub state: AppState,
    pub theme: Arc<DsTheme>,
    pub focus_handle: FocusHandle,
    pub global_search_input: Entity<TextInput>,
    pub custom_font_input: Entity<TextInput>,
    pub login_ui: LoginFormState,
    pub list_ui: NoteListUiState,
    pub editor_ui: EditorUiState,
    pub todo_ui: TodoUiState,
    pub dialog_ui: DialogUiState,
    pub ai_ui: crate::ai_state::AiUiState,
    pub viewer_ui: ImageViewerState,
    pub pdf_viewer_ui: PdfViewerState,
    pub pdf_cache: crate::pdf_cache::PdfPreviewCache,
    pub sidebar_view: Entity<SidebarPaneView>,
    pub note_list_view: Entity<NoteListPaneView>,
    pub editor_view: Entity<EditorPaneView>,
    pub context_menu: Option<NoteContextMenu>,
    pub sidebar_context_menu: Option<SidebarContextMenu>,
    pub editor_context_menu: Option<EditorContextMenu>,
    pub sidebar_drop_indicator: Option<SidebarDropIndicator>,
    pub theme_menu_open: bool,
    pub resizing_sidebar: bool,
    pub resizing_note_list: bool,
    pub notified_todos: HashSet<ObjectId>,
    pub hydrating_encrypted_notes: HashSet<ObjectId>,
    pub toast: Option<ToastNotice>,
    pub last_sync_error: Option<crate::error_ui::FriendlyError>,
    pub sync_in_flight: bool,
    pub sync_queued_after_inflight: bool,
    pub was_offline: bool,
    pub consecutive_offline_probes: u32,
    pub last_recovery_probe_at: i64,
    pub toast_task: Option<Task<()>>,
    pub note_list_load_gen: u64,
    pub note_list_load_task: Option<Task<()>>,
    pub autosave_task: Option<Task<()>>,
    pub auto_sync_debounce_task: Option<Task<()>>,
    pub search_debounce_task: Option<Task<()>>,
    pub md_preview_debounce_task: Option<Task<()>>,
    pub todo_save_debounce_task: Option<Task<()>>,
    pub pending_todo_ids: HashSet<ObjectId>,
    pub ai_bg_running: bool,
    pub ai_bg_completed_since_sync: usize,
    pub ai_client_cache: Option<((bool, ds_types::AiProviderProfile, u64), ds_ai::AiClient)>,
    pub ai_key_generation: u64,
    pub tray_tx: Option<flume::Sender<TrayCommand>>,
    pub _subscriptions: Vec<Subscription>,
}

impl Focusable for DsNoteShell {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl DsNoteShell {
    /// Creates the root [`DsNoteShell`] view initialized with `state`.
    pub fn new(
        state: AppState,
        tray_tx: Option<flume::Sender<TrayCommand>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        register_key_bindings(cx);
        let theme_mode = state.theme_mode;
        cx.set_global(DsTheme::from_mode(theme_mode));
        cx.set_global(CloseToTraySetting(state.settings.close_to_tray));
        let theme = DsTheme::shared(theme_mode);

        let initial_search_ph = tr(state.locale, "search_placeholder");
        let global_search_input = cx.new(|cx| {
            TextInput::new(cx)
                .with_placeholder(initial_search_ph)
                .with_borderless(true)
                .with_font_size(13.5)
        });
        let initial_custom_font = state
            .settings
            .editor_font_family
            .clone()
            .unwrap_or_default();
        let custom_font_input = cx.new(|cx| {
            let mut inp = TextInput::new(cx).with_font_size(13.0);
            if !initial_custom_font.is_empty() {
                inp.set_text(initial_custom_font, cx);
            }
            inp
        });
        let mut login_ui = LoginFormState::new(cx);
        if let Some(info) = &state.server_info {
            login_ui.prefill_from_server(info, cx);
        }
        let list_ui = NoteListUiState::new(cx);
        let editor_ui = EditorUiState::new(cx);
        let todo_ui = TodoUiState::new(cx);
        let dialog_ui = DialogUiState::new(cx);
        let pdf_viewer_ui = PdfViewerState::new(cx);

        let subs = attach_shell_subscriptions(
            &global_search_input,
            &custom_font_input,
            &login_ui,
            &editor_ui,
            &todo_ui,
            &dialog_ui,
            &pdf_viewer_ui,
            window,
            cx,
        );

        let shell_entity = cx.entity();
        let sidebar_view = cx.new(|cx| SidebarPaneView::new(shell_entity.clone(), cx));
        let note_list_view = cx.new(|cx| NoteListPaneView::new(shell_entity.clone(), cx));
        let editor_view = cx.new(|cx| EditorPaneView::new(shell_entity, cx));

        let mut shell = Self {
            state,
            theme,
            focus_handle: cx.focus_handle(),
            global_search_input,
            custom_font_input,
            login_ui,
            list_ui,
            editor_ui,
            todo_ui,
            dialog_ui,
            ai_ui: crate::ai_state::AiUiState::new(cx),
            viewer_ui: ImageViewerState::default(),
            pdf_viewer_ui,
            pdf_cache: crate::pdf_cache::PdfPreviewCache::new(),
            sidebar_view,
            note_list_view,
            editor_view,
            context_menu: None,
            sidebar_context_menu: None,
            editor_context_menu: None,
            sidebar_drop_indicator: None,
            theme_menu_open: false,
            resizing_sidebar: false,
            resizing_note_list: false,
            notified_todos: HashSet::new(),
            hydrating_encrypted_notes: HashSet::new(),
            toast: None,
            last_sync_error: None,
            sync_in_flight: false,
            sync_queued_after_inflight: false,
            was_offline: false,
            consecutive_offline_probes: 0,
            last_recovery_probe_at: 0,
            toast_task: None,
            note_list_load_gen: 0,
            note_list_load_task: None,
            autosave_task: None,
            auto_sync_debounce_task: None,
            search_debounce_task: None,
            md_preview_debounce_task: None,
            todo_save_debounce_task: None,
            pending_todo_ids: HashSet::new(),
            ai_bg_running: false,
            ai_bg_completed_since_sync: 0,
            ai_client_cache: None,
            ai_key_generation: 0,
            tray_tx,
            _subscriptions: subs,
        };
        shell.sync_localized_placeholders(cx);
        shell.sync_editor_inputs_to_active_note(cx);
        let sel_td = shell
            .state
            .selected_todo_id
            .as_ref()
            .and_then(|id| shell.state.todos.iter().find(|t| &t.object_id == id));
        shell.todo_ui.sync_selected_todo(sel_td, cx);
        shell.start_background_tasks(cx);
        shell
    }

    /// Flushes any debounced To-Do saves, Markdown preview conversion, and dirty note state before closing.
    pub(crate) fn flush_pending_edits_on_close(&mut self) {
        self.flush_pending_todo_saves();
        self.flush_pending_markdown_preview();
        if self.state.editor_dirty {
            let _ = self.state.save_active_note();
        }
    }

    /// Applies `mode` to state, cached `self.theme`, and global `DsTheme`, then notifies GPUI.
    pub(crate) fn apply_theme_mode(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        let applied = self.state.set_theme(mode);
        self.theme = DsTheme::shared(applied);
        cx.set_global(DsTheme::from_mode(applied));
        self.editor_ui.block_list_state.remeasure();
        cx.notify();
    }
}

impl Render for DsNoteShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.editor_ui.pending_focus_block_input) {
            let fh = self.editor_ui.block_input.read(cx).focus_handle.clone();
            fh.focus(window, cx);
        }
        if std::mem::take(&mut self.editor_ui.pending_focus_md_input) {
            let fh = self.editor_ui.md_input.read(cx).focus_handle.clone();
            fh.focus(window, cx);
        }
        if std::mem::take(&mut self.pdf_viewer_ui.pending_focus) {
            let fh = self.pdf_viewer_ui.focus_handle.clone();
            fh.focus(window, cx);
        }
        let theme = self.theme.clone();
        let close_to_tray = self.state.settings.close_to_tray;
        let is_max = window.is_maximized();

        let widths = PaneWidths::new(&self.state, window);
        let titlebar = render_titlebar(
            window.is_window_active(),
            is_max,
            window.window_decorations(),
            widths.sidebar.clamp(224.0, 340.0),
            self.render_top_bar(window, cx),
            &theme,
            cx.listener(move |this, _, window, cx| {
                this.flush_pending_edits_on_close();
                if close_to_tray {
                    window.remove_window();
                } else {
                    cx.quit();
                }
            }),
        );

        let sidebar = div()
            .flex_none()
            .w(px(widths.sidebar))
            .h_full()
            .child(self.sidebar_view.clone().cached(cached_fill_style()));

        let workspace = if self.state.nav.is_todo() {
            render_todo_center(&self.state, &self.todo_ui, &theme, cx, Self::handle_todo_action)
        } else {
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .child(
                    div()
                        .flex_none()
                        .h_full()
                        .w(px(widths.notes))
                        .child(self.note_list_view.clone().cached(cached_fill_style())),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .child(self.editor_view.clone().cached(cached_fill_style())),
                )
                .into_any_element()
        };

        let mut root = div()
            .id("ds-note-root-shell")
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .overflow_hidden()
            .font(ui_font())
            .bg(theme.shell_bg)
            .text_color(theme.text)
            .when(!is_max, |el| el.border_1().border_color(theme.border))
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, w, cx| {
                this.cancel_block_quick_edit(Some(w), cx);
            }))
            .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                let x = f32::from(ev.position.x);
                if this.resizing_sidebar {
                    if x < 150.0 {
                        this.state.sidebar_collapsed = true;
                    } else {
                        this.state.sidebar_collapsed = false;
                        this.state.sidebar_width = x.clamp(150.0, 420.0);
                    }
                    cx.notify();
                } else if this.resizing_note_list {
                    let target_w = x - widths.sidebar;
                    if this.state.list_mode == NoteListMode::Title {
                        this.state.title_list_width = target_w.clamp(160.0, 360.0);
                    } else {
                        this.state.note_list_width = target_w.clamp(260.0, 480.0);
                    }
                    cx.notify();
                } else {
                    this.handle_root_drag_move(ev, cx);
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| {
                this.editor_ui.rich_drag_anchor = None;
                this.editor_ui.block_input.update(cx, |inp, _| inp.stop_selecting());
                this.editor_ui.md_input.update(cx, |inp, _| inp.stop_selecting());
                let cleared_indicator = this.sidebar_drop_indicator.take().is_some();
                let was_resizing = this.resizing_sidebar || this.resizing_note_list;
                if was_resizing {
                    this.resizing_sidebar = false;
                    this.resizing_note_list = false;
                    this.state.persist_ui_geometry();
                }
                if was_resizing || cleared_indicator {
                    cx.notify();
                }
            }))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| {
                this.editor_ui.rich_drag_anchor = None;
                this.editor_ui.block_input.update(cx, |inp, _| inp.stop_selecting());
                this.editor_ui.md_input.update(cx, |inp, _| inp.stop_selecting());
                let cleared_indicator = this.sidebar_drop_indicator.take().is_some();
                let was_resizing = this.resizing_sidebar || this.resizing_note_list;
                if was_resizing {
                    this.resizing_sidebar = false;
                    this.resizing_note_list = false;
                    this.state.persist_ui_geometry();
                }
                if was_resizing || cleared_indicator {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &NewNote, _, cx| {
                this.flush_pending_todo_saves();
                this.md_preview_debounce_task = None;
                this.state.create_new_note(false);
                this.sync_editor_inputs_to_active_note(cx);
                this.schedule_auto_sync(cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &SaveNote, _, cx| {
                match this.state.save_active_note() {
                    Ok(()) => {
                        this.show_toast(this.state.locale.pick("Saved", "已保存"), false, cx);
                        this.schedule_auto_sync(cx);
                    }
                    Err(err) => {
                        let msg = crate::error_ui::localize_error_with_context(
                            "Failed to save note",
                            "保存失败",
                            &err,
                            this.state.locale,
                        );
                        this.show_toast_with_detail(msg, true, Some(err), cx);
                    }
                }
            }))
            .on_action(cx.listener(|this, _: &FindInNote, w, cx| {
                this.state.find_in_note_open = !this.state.find_in_note_open;
                if this.state.find_in_note_open {
                    this.editor_ui.find_input.read(cx).focus_handle.clone().focus(w, cx);
                    this.focus_current_find_match(cx);
                } else {
                    this.clear_find_highlights(cx);
                }
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &FocusGlobalSearch, w, cx| {
                this.global_search_input.read(cx).focus_handle.clone().focus(w, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &FocusNoteTitle, w, cx| {
                this.editor_ui.title_input.read(cx).focus_handle.clone().focus(w, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &FocusNoteTag, w, cx| {
                if !this.state.metadata_expanded {
                    this.state.metadata_expanded = true;
                    this.editor_ui.block_list_state.remeasure_items(0..1.min(this.editor_ui.block_list_state.item_count()));
                }
                this.editor_ui.tag_input.read(cx).focus_handle.clone().focus(w, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &DeleteSelection, _, cx| {
                if this.state.active_modal.is_some() {
                    return;
                }
                this.flush_pending_todo_saves();
                if this.state.nav.is_todo() {
                    if let Some(tid) = this.state.selected_todo_id.clone() {
                        this.state.delete_todo(&tid);
                        let sel = this
                            .state
                            .selected_todo_id
                            .as_ref()
                            .and_then(|id| this.state.todos.iter().find(|t| &t.object_id == id));
                        this.todo_ui.sync_selected_todo(sel, cx);
                        this.show_toast(
                            this.state.locale.pick("Task deleted", "已删除待办"),
                            false,
                            cx,
                        );
                    } else {
                        return;
                    }
                } else {
                    if this.state.selected_note_ids.is_empty()
                        && let Some(active) = &this.state.active_note
                        && this
                            .state
                            .note_summaries
                            .iter()
                            .any(|n| n.object_id == active.object_id)
                    {
                        this.state.selected_note_ids = vec![active.object_id.clone()];
                    }
                    if this.state.selected_note_ids.is_empty() {
                        return;
                    }
                    let permanent = this.state.nav == SidebarNav::RecycleBin;
                    this.md_preview_debounce_task = None;
                    let deleted_ids = this.state.selected_note_ids.clone();
                    this.evict_pdf_for_notes(&deleted_ids, cx);
                    this.state.delete_selected_notes();
                    for id in deleted_ids {
                        crate::views::note_popout::close_popouts_for_note(id.as_str(), cx);
                    }
                    this.sync_editor_inputs_to_active_note(cx);
                    let msg = if permanent {
                        this.state.locale.pick("Permanently deleted", "已永久删除")
                    } else {
                        this.state.locale.pick("Moved to Recycle Bin", "已移入回收站")
                    };
                    this.show_toast(msg, false, cx);
                }
                this.schedule_auto_sync(cx);
                cx.notify();
            }))
            .on_action(cx.listener(|_, _: &ToggleFullscreen, w, _| w.toggle_fullscreen()))
            .on_action(cx.listener(|this, _: &DismissOrEscape, w, cx| {
                if this.state.active_modal.is_some() {
                    if matches!(this.state.active_modal, Some(ActiveModal::Ai(_))) {
                        this.ai_ui.session.reset_workflows();
                    }
                    this.ai_ui.session.pending_bg_quick = None;
                    this.state.active_modal = None;
                    this.login_ui.clear_sensitive_inputs(cx);
                    this.dialog_ui.clear_sensitive_inputs(cx);
                    this.ai_ui.clear_sensitive_inputs(cx);
                    this.pdf_viewer_ui.clear_sensitive_inputs(cx);
                } else if this.theme_menu_open {
                    this.theme_menu_open = false;
                } else if this.editor_ui.menu.is_some() {
                    this.editor_ui.menu = None;
                } else if this.list_ui.view_menu_open || this.list_ui.sort_menu_open {
                    this.list_ui.view_menu_open = false;
                    this.list_ui.sort_menu_open = false;
                } else if this.context_menu.take().is_some()
                    || this.sidebar_context_menu.take().is_some()
                    || this.editor_context_menu.take().is_some()
                    || this.editor_ui.block_menu.take().is_some()
                {
                } else if this.state.find_in_note_open {
                    this.state.find_in_note_open = false;
                    this.clear_find_highlights(cx);
                } else if this.cancel_block_quick_edit(Some(w), cx) {
                } else if w.is_fullscreen() {
                    w.toggle_fullscreen();
                }
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &TriggerSync, _, cx| this.trigger_sync_manual(cx)))
            .on_action(cx.listener(|this, _: &EditorUndo, w, cx| {
                this.perform_editor_undo_redo(false, Some(w), cx);
            }))
            .on_action(cx.listener(|this, _: &EditorRedo, w, cx| {
                this.perform_editor_undo_redo(true, Some(w), cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleTodoDrawer, _, cx| {
                this.state.todo_drawer_open = !this.state.todo_drawer_open;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &OpenSettings, _, cx| {
                this.sync_custom_font_input(cx);
                this.state.active_modal = Some(ActiveModal::Settings(SettingsTab::General));
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &MoveNoteToNotebook, _, cx| {
                if !this.state.selected_note_ids.is_empty()
                    && this.state.nav != SidebarNav::RecycleBin
                {
                    this.open_copy_move_modal(this.state.selected_note_ids.clone(), true, cx);
                } else if let Some(note) = &this.state.active_note
                    && !note.recycle
                    && !note.archive
                {
                    this.open_copy_move_modal(vec![note.object_id.clone()], true, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &QuitApplication, _, cx| {
                this.flush_pending_edits_on_close();
                cx.quit();
            }));
        root = Self::bind_editor_actions(root, cx)
            .child(titlebar)
            .when(!self.state.settings.welcome_seen, |el| {
                let loc = self.state.locale;
                el.child(
                    div()
                        .px_4()
                        .py_1p5()
                        .bg(theme.primary_soft)
                        .border_b_1()
                        .border_color(theme.primary_border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_size(px(13.0)).text_color(theme.primary).child(loc.pick(
                            "Your notes are saved locally. Connect a Synology NAS to sync across devices.",
                            "笔记保存在本机。连接群晖 NAS 即可跨设备同步。",
                        )))
                        .child(ui_button("dismiss-welcome", loc.pick("Got it", "知道了"), false, &theme).on_click(cx.listener(|this, _, _, cx| {
                            this.state.settings.welcome_seen = true;
                            let _ = this.state.note_store.save_settings(&this.state.settings);
                            cx.notify();
                        }))),
                )
            })
            .child(div().flex_1().min_w_0().min_h_0().flex().child(sidebar).child(workspace));

        if self.theme_menu_open {
            root = root.child(render_topbar_theme_popover(
                self.state.theme_mode,
                self.state.locale,
                &theme,
                cx,
                |this, mode, cx| {
                    this.theme_menu_open = false;
                    this.apply_theme_mode(mode, cx);
                },
                |this, cx| {
                    let next = this.state.theme_mode.toggled();
                    this.apply_theme_mode(next, cx);
                },
                |this, cx| {
                    this.theme_menu_open = false;
                    this.sync_custom_font_input(cx);
                    this.state.active_modal = Some(ActiveModal::Settings(SettingsTab::DesktopTray));
                    cx.notify();
                },
                |this, cx| {
                    this.theme_menu_open = false;
                    cx.notify();
                },
            ));
        }
        if let Some(ctx) = &self.context_menu {
            root = root.child(self.render_context_menu(ctx, &theme, window, cx));
        }
        if let Some(sctx) = &self.sidebar_context_menu {
            root = root.child(self.render_sidebar_context_menu(sctx, &theme, window, cx));
        }
        if let Some(ectx) = &self.editor_context_menu {
            root = root.child(self.render_editor_context_menu(ectx, &theme, window, cx));
        }
        if let Some(blk_menu) = self.editor_ui.block_menu {
            root = root.child(crate::views::editor_popups::render_block_action_menu(
                blk_menu,
                self.state.is_active_note_editable(),
                self.state.locale,
                &theme,
                window,
                cx,
                Self::handle_block_menu_action,
                Self::dismiss_editor_popups,
            ));
        }
        if let Some(modal) = self.state.active_modal.clone()
            && let Some(overlay) = self.render_active_modal(modal, &theme, window, cx)
        {
            root = root.child(overlay);
        }
        if let Some(toast) = self.toast.clone() {
            root = root.child(self.render_toast_pill(&toast, &theme, cx));
        }

        root
    }
}
