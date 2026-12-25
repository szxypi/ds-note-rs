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
use crate::views::titlebar::{render_titlebar, render_zen_titlebar};
use crate::views::todo_center::{TodoUiState, render_todo_center};
use crate::views::pdf_viewer::PdfViewerState;
use crate::views::viewer::ImageViewerState;
use crate::views::widgets::{svg_icon, tool_button, ui_button};
use ds_types::id::ObjectId;
use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, ClickEvent, Context, Entity, FocusHandle, Focusable, Global, InteractiveElement,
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
    pub web_clip_ui: crate::web_clip_state::WebClipUiState,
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
            web_clip_ui: crate::web_clip_state::WebClipUiState::new(cx),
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
        shell._subscriptions.push(cx.subscribe(
            &shell.web_clip_ui.urls_input,
            |_this, ent, ev: &crate::text_input::TextInputEvent, cx| {
                if ent.read(cx).marked_range.is_none()
                    && matches!(ev, crate::text_input::TextInputEvent::Changed(_))
                {
                    cx.notify();
                }
            },
        ));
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

    /// Leaves Zen mode ahead of a shortcut that focuses an input it hides.
    fn leave_zen_to_focus_input(&mut self, cx: &mut Context<Self>) {
        if self.state.is_zen() {
            self.exit_zen(cx);
            self.editor_ui.pending_focus_shell = false;
            cx.notify();
        }
    }

    /// Applies `mode` to state, cached `self.theme`, and global `DsTheme`, then notifies GPUI.
    pub(crate) fn apply_theme_mode(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        let applied = self.state.set_theme(mode);
        self.theme = DsTheme::shared(applied);
        cx.set_global(DsTheme::from_mode(applied));
        self.editor_ui.remeasure_blocks();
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
        if self.state.is_zen() && (self.state.active_note.is_none() || self.state.nav.is_todo()) {
            self.exit_zen(cx);
        }
        if std::mem::take(&mut self.editor_ui.pending_focus_shell) {
            self.focus_handle.focus(window, cx);
        }
        let zen = self.state.is_zen();
        let theme = self.theme.clone();
        let close_to_tray = self.state.settings.close_to_tray;
        let is_max = window.is_maximized();

        let widths = PaneWidths::new(&self.state, window);
        let on_close = cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.flush_pending_edits_on_close();
            if close_to_tray {
                window.remove_window();
            } else {
                cx.quit();
            }
        });
        let titlebar = if zen {
            let exit_tip = self.state.locale.pick("Exit Zen  Esc", "退出禅模式  Esc");
            let exit_button = tool_button("zen-exit", exit_tip, false, &theme)
                .px_2()
                .on_click(cx.listener(|this, _, _, cx| this.toggle_zen_mode(cx)))
                .child(svg_icon("icons/zen.svg", 16.0, theme.text_secondary))
                .child(self.state.locale.pick("Exit Zen", "退出禅模式"));
            render_zen_titlebar(
                window.is_window_active(),
                is_max,
                window.window_decorations(),
                exit_button,
                &theme,
                on_close,
            )
            .into_any_element()
        } else {
            render_titlebar(
                window.is_window_active(),
                is_max,
                window.window_decorations(),
                widths.sidebar.clamp(224.0, 340.0),
                self.render_top_bar(window, cx),
                &theme,
                on_close,
            )
            .into_any_element()
        };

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
            .on_mouse_up(MouseButton::Left, cx.listener(|this, ev: &MouseUpEvent, w, cx| {
                this.finish_gutter_press(ev.position, w, cx);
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
                this.editor_ui.gutter_press = None;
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
                this.focus_editor_body_on_next_render();
                this.schedule_auto_sync(cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &SaveNote, _, cx| {
                // Zen is read-only and saved everything on entry.
                if this.state.is_zen() {
                    return;
                }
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
                    if this.state.is_zen() {
                        this.focus_handle.focus(w, cx);
                    }
                }
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &FocusGlobalSearch, w, cx| {
                this.leave_zen_to_focus_input(cx);
                this.global_search_input.read(cx).focus_handle.clone().focus(w, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &FocusNoteTitle, w, cx| {
                this.leave_zen_to_focus_input(cx);
                this.editor_ui.title_input.read(cx).focus_handle.clone().focus(w, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &FocusNoteTag, w, cx| {
                this.leave_zen_to_focus_input(cx);
                if !this.state.metadata_expanded {
                    this.state.metadata_expanded = true;
                    this.editor_ui.block_list_state.remeasure_items(0..1.min(this.editor_ui.block_list_state.item_count()));
                }
                this.editor_ui.tag_input.read(cx).focus_handle.clone().focus(w, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &DeleteSelection, _, cx| {
                if this.state.active_modal.is_some() || this.state.is_zen() {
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
                    if this.state.is_zen() {
                        this.focus_handle.focus(w, cx);
                    }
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
                    if this.state.is_zen() {
                        this.focus_handle.focus(w, cx);
                    }
                } else if this.state.is_zen() {
                    this.exit_zen(cx);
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
                if this.state.is_zen() {
                    return;
                }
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
            .when(!zen && !self.state.settings.welcome_seen, |el| {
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
            .child(div().flex_1().min_w_0().min_h_0().flex().map(|el| {
                if zen {
                    el.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(self.editor_view.clone().cached(cached_fill_style())),
                    )
                } else {
                    el.child(sidebar).child(workspace)
                }
            }));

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

// GPUI's macOS platform requires creation on the OS main thread, which libtest does not provide.
#[cfg(all(test, not(target_os = "macos")))]
pub(crate) mod shell_test_support {
    use crate::state::AppState;
    use crate::views::shell::DsNoteShell;
    use gpui::{App, AppContext as _, AsyncApp, Bounds, Window, WindowBounds, WindowHandle, WindowOptions, point, px, size};
    use std::panic::AssertUnwindSafe;
    use std::sync::{Arc, Mutex};

    /// Runs `body` synchronously using top-level window updates against a real headless `DsNoteShell`.
    /// Always quits the app loop so a failing assertion cannot hang the test process.
    pub(crate) fn run_headless_shell<F>(
        setup: impl FnOnce(&mut AppState) + Send + 'static,
        body: F,
    ) where
        F: 'static + FnOnce(WindowHandle<DsNoteShell>, &mut AsyncApp) + Send,
    {
        let error_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let slot_in_app = Arc::clone(&error_slot);
        gpui_platform::headless()
            .with_assets(crate::assets::EmbeddedAssets)
            .run(move |cx: &mut App| {
                let slot = Arc::clone(&slot_in_app);
                let bounds = Bounds {
                    origin: point(px(-6000.0), px(-6000.0)),
                    size: size(px(1440.0), px(900.0)),
                };
                let opening = cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        focus: true,
                        show: true,
                        ..Default::default()
                    },
                    move |window, cx| {
                        let mut state = AppState::with_demo_store();
                        setup(&mut state);
                        cx.new(|cx| DsNoteShell::new(state, None, window, cx))
                    },
                );
                cx.spawn(async move |cx: &mut AsyncApp| {
                    let opened = opening.await;
                    let result = match opened {
                        Ok(handle) => std::panic::catch_unwind(AssertUnwindSafe(|| body(handle, cx))),
                        Err(err) => Err(Box::new(format!("open window error: {err}")) as Box<dyn std::any::Any + Send>),
                    };
                    if let Err(payload) = result {
                        let msg = payload
                            .downcast_ref::<String>()
                            .cloned()
                            .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                            .unwrap_or_else(|| "unknown panic payload".to_owned());
                        *slot.lock().expect("error slot") = Some(msg);
                    }
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
        if let Some(msg) = error_slot.lock().expect("error slot").take() {
            panic!("headless shell test failed: {msg}");
        }
    }

    pub(crate) fn draw_window(handle: WindowHandle<DsNoteShell>, cx: &mut AsyncApp) {
        cx.update_window(handle.into(), |_, window: &mut Window, cx| {
            window.draw(cx).clear(cx);
        })
        .expect("window still open");
    }

    pub(crate) fn step(
        handle: WindowHandle<DsNoteShell>,
        cx: &mut AsyncApp,
        f: impl FnOnce(&mut DsNoteShell, &mut Window, &mut gpui::Context<DsNoteShell>),
    ) {
        handle
            .update(cx, |shell, window, cx| f(shell, window, cx))
            .expect("window still open");
        draw_window(handle, cx);
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod headless_smoke_tests {
    #[test]
    fn headless_shell_opens_and_draws() {
        super::shell_test_support::run_headless_shell(
            |state| {
                state.create_new_note(false);
            },
            |handle, cx| {
                super::shell_test_support::step(handle, cx, |shell, _w, _cx| {
                    assert!(shell.state.active_note.is_some(), "expected an active note");
                });
            },
        );
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod shell_regression_tests {
    use super::shell_test_support::{draw_window, run_headless_shell, step};
    use crate::state::{ActiveModal, EditorMode};
    use crate::views::editor_block_list::LEAD_ITEMS;
    use crate::views::editor_toolbar::EditorToolbarAction;
    use gpui::{EntityInputHandler, ListOffset};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn watch_shell_notify(
        handle: gpui::WindowHandle<super::DsNoteShell>,
        cx: &mut gpui::AsyncApp,
    ) -> Arc<AtomicUsize> {
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_cb = Arc::clone(&hits);
        handle
            .update(cx, move |_shell, _window, cx| {
                let entity = cx.entity();
                let sub = cx.observe(&entity, move |_, _, _| {
                    hits_cb.fetch_add(1, Ordering::SeqCst);
                });
                std::mem::forget(sub);
            })
            .expect("window open");
        hits
    }

    #[test]
    fn web_clip_urls_input_change_notifies_shell_to_update_run_button() {
        run_headless_shell(
            |state| {
                state.create_new_note(false);
            },
            |handle, cx| {
                step(handle, cx, |shell, _w, cx| {
                    shell.state.active_modal = Some(ActiveModal::WebClip);
                    cx.notify();
                });
                draw_window(handle, cx);
                let hits = watch_shell_notify(handle, cx);
                let before = hits.load(Ordering::SeqCst);

                step(handle, cx, |shell, window, cx| {
                    let input = shell.web_clip_ui.urls_input.clone();
                    input.update(cx, |inp, cx| {
                        inp.replace_text_in_range(None, "https://example.com/article", window, cx);
                    });
                });
                draw_window(handle, cx);

                let after = hits.load(Ordering::SeqCst);
                assert!(
                    after > before,
                    "typing a URL into urls_input must notify DsNoteShell so can_run and button update (before={before}, after={after})"
                );
            },
        );
    }

    #[test]
    fn open_web_clip_modal_focuses_urls_input_instead_of_background_editor() {
        run_headless_shell(
            |state| {
                state.create_new_note(false);
                state.set_editor_mode(EditorMode::MarkdownEdit);
            },
            |handle, cx| {
                step(handle, cx, |shell, window, cx| {
                    let title_fh = shell.editor_ui.title_input.read(cx).focus_handle.clone();
                    title_fh.focus(window, cx);
                });
                let title_was_focused = handle
                    .update(cx, |shell, window, cx| {
                        shell.editor_ui.title_input.read(cx).focus_handle.is_focused(window)
                    })
                    .unwrap_or(false);
                assert!(title_was_focused, "precondition: background title input focused");

                step(handle, cx, |shell, window, cx| {
                    shell.open_web_clip_modal(None, window, cx);
                });

                let focused_urls = handle
                    .update(cx, |shell, window, cx| {
                        shell.web_clip_ui.urls_input.read(cx).focus_handle.is_focused(window)
                    })
                    .unwrap_or(false);
                assert!(focused_urls, "urls_input must be focused after opening Web Clip modal");
            },
        );
    }

    #[test]
    fn markdown_edit_typing_while_dirty_still_notifies_editor_pane() {
        run_headless_shell(
            |state| {
                state.create_new_note(false);
                state.set_editor_mode(EditorMode::MarkdownEdit);
            },
            |handle, cx| {
                step(handle, cx, |shell, _w, _cx| {
                    shell.state.editor_dirty = true;
                });
                draw_window(handle, cx);
                let hits = watch_shell_notify(handle, cx);
                let before = hits.load(Ordering::SeqCst);

                step(handle, cx, |shell, window, cx| {
                    let input = shell.editor_ui.md_input.clone();
                    input.update(cx, |inp, cx| {
                        inp.replace_text_in_range(None, "extra", window, cx);
                    });
                });
                draw_window(handle, cx);

                assert!(shell_dirty_still_true(handle, cx), "precondition: note stays dirty across edits");
                let after = hits.load(Ordering::SeqCst);
                assert!(
                    after > before,
                    "continuous MarkdownEdit input while dirty must notify shell so cached pane/status bar refresh (before={before}, after={after})"
                );
            },
        );
    }

    fn shell_dirty_still_true(
        handle: gpui::WindowHandle<super::DsNoteShell>,
        cx: &mut gpui::AsyncApp,
    ) -> bool {
        handle.read_with(cx, |s, _| s.state.editor_dirty).unwrap_or(false)
    }

    #[test]
    fn exit_zen_to_rich_text_aligns_active_block_with_restored_scroll() {
        let md = (0..30)
            .map(|i| format!("Paragraph number {i} with enough words to be a block."))
            .collect::<Vec<_>>()
            .join("\n\n");
        run_headless_shell(
            move |state| {
                state.create_new_note(false);
                state.set_editor_markdown(md);
                state.set_editor_mode(EditorMode::RichText);
            },
            |handle, cx| {
                step(handle, cx, |shell, _w, cx| {
                    assert!(shell.state.editor_doc.blocks.len() >= 20, "expected many blocks");
                    shell.editor_ui.active_block_idx = 2;
                    shell.sync_block_input_to_active(cx);
                    shell.toggle_zen_mode(cx);
                });
                assert!(
                    handle.read_with(cx, |s, _| s.state.is_zen()).unwrap_or(false),
                    "precondition: zen mode entered"
                );

                let top_item = 12usize;
                step(handle, cx, move |shell, _w, _cx| {
                    shell.editor_ui.md_preview_list.state.scroll_to(ListOffset {
                        item_ix: top_item,
                        offset_in_item: gpui::px(0.0),
                    });
                });

                step(handle, cx, |shell, _w, cx| {
                    shell.exit_zen(cx);
                });
                draw_window(handle, cx);

                let (active_idx, scroll_ix, is_rich) = handle
                    .read_with(cx, |s, _| {
                        (
                            s.editor_ui.active_block_idx,
                            s.editor_ui.block_list_state.logical_scroll_top().item_ix,
                            s.state.editor_mode == EditorMode::RichText,
                        )
                    })
                    .unwrap();
                assert!(is_rich, "should return to RichText after leaving zen");
                assert!(scroll_ix > 0, "restored scroll should not be at document top (scroll_ix={scroll_ix})");
                assert_eq!(
                    active_idx,
                    scroll_ix.saturating_sub(LEAD_ITEMS),
                    "active_block_idx must match the block at the restored viewport, not hardcoded 0"
                );
            },
        );
    }

    #[test]
    fn toolbar_insert_block_preserves_list_scroll_position() {
        let md = (0..80)
            .map(|i| format!("Long paragraph block number {i} with several words inside it."))
            .collect::<Vec<_>>()
            .join("\n\n");
        run_headless_shell(
            move |state| {
                state.create_new_note(false);
                state.set_editor_markdown(md);
                state.set_editor_mode(EditorMode::RichText);
            },
            |handle, cx| {
                draw_window(handle, cx);
                step(handle, cx, |shell, _w, cx| {
                    shell.editor_ui.active_block_idx = 20;
                    shell.sync_block_input_to_active(cx);
                    shell.editor_ui.block_list_state.scroll_to(ListOffset {
                        item_ix: 25,
                        offset_in_item: gpui::px(0.0),
                    });
                });
                draw_window(handle, cx);
                let before_ix = handle
                    .read_with(cx, |s, _| s.editor_ui.block_list_state.logical_scroll_top().item_ix)
                    .unwrap_or(0);
                assert!(before_ix >= 20, "precondition: list scrolled into middle, got {before_ix}");

                step(handle, cx, |shell, _w, cx| {
                    shell.handle_editor_toolbar_action(EditorToolbarAction::InsertHr, cx);
                });
                draw_window(handle, cx);

                let after_ix = handle
                    .read_with(cx, |s, _| s.editor_ui.block_list_state.logical_scroll_top().item_ix)
                    .unwrap_or(0);
                assert!(
                    after_ix >= 15,
                    "toolbar InsertHr must sync block list incrementally without resetting scroll to top (before={before_ix}, after={after_ix})"
                );
            },
        );
    }
}
