//! Middle Note List + Right Editor workspace builder for [`DsNoteShell`].

use crate::i18n_ui::{UiLocale, UiLocaleExt};
use crate::rich_markdown::rich_doc_to_markdown;
use crate::rich_model::RichBlock;
use crate::state::{
    ActiveModal, AppState, EditorMode, MoveCopyOutcome, NewItemKind, NotebookDragResult,
    NotebookDropTarget, NoteListMode,
};
use crate::state_types::SidebarNav;
use crate::theme::DsTheme;
use crate::views::editor::{EditorCallbacks, render_editor_pane};
use crate::views::note_list::{
    NoteListCallbacks, NoteListToolbarCallbacks, render_note_list, render_note_list_body,
    render_note_list_toolbar,
};
use crate::views::shell::{DsNoteShell, NoteContextMenu, SidebarContextMenu};
use crate::views::sidebar::{SidebarCallbacks, render_sidebar};
use gpui::{
    AnyElement, AppContext, Context, Entity, IntoElement, MouseDownEvent, ParentElement, Render,
    StyleRefinement, Styled, Subscription, Window, div, px,
};

pub(crate) fn cached_fill_style() -> StyleRefinement {
    StyleRefinement::default().size_full()
}

pub(crate) fn toolbar_cached_style() -> StyleRefinement {
    StyleRefinement::default().w_full().h(px(60.0)).flex_none()
}

/// Isolated cached view entity for the left Sidebar pane.
pub struct SidebarPaneView {
    shell: Entity<DsNoteShell>,
    _sub: Subscription,
}

impl SidebarPaneView {
    /// Creates a sidebar pane wrapper observing `shell` for state invalidations.
    pub fn new(shell: Entity<DsNoteShell>, cx: &mut Context<Self>) -> Self {
        let _sub = cx.observe(&shell, |_, _, cx| cx.notify());
        Self { shell, _sub }
    }
}

impl Render for SidebarPaneView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.shell.update(cx, |shell, shell_cx| {
            let theme = shell.theme.clone();
            shell.render_sidebar_pane(&theme, shell_cx)
        })
    }
}

/// Isolated cached view entity for the `60px` Note List header toolbar.
pub struct NoteListToolbarView {
    shell: Entity<DsNoteShell>,
    _sub: Subscription,
}

impl NoteListToolbarView {
    /// Creates a note-list toolbar view observing `shell` for state invalidations.
    pub fn new(shell: Entity<DsNoteShell>, cx: &mut Context<Self>) -> Self {
        let _sub = cx.observe(&shell, |_, _, cx| cx.notify());
        Self { shell, _sub }
    }
}

impl Render for NoteListToolbarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.shell.update(cx, |shell, shell_cx| {
            let theme = shell.theme.clone();
            render_note_list_toolbar(
                &shell.state,
                &shell.list_ui,
                &theme,
                shell_cx,
                NoteListToolbarCallbacks {
                    on_toggle_selection_mode: Box::new(|this, _, _, cx| {
                        let next = !this.list_ui.selection_mode;
                        this.list_ui.selection_mode = next;
                        if !next {
                            this.reset_selection_to_active_note();
                        }
                        cx.notify();
                    }),
                    on_ai_batch_list: Box::new(|this, _, _, cx| {
                        let has_filter = this.state.has_active_list_filters();
                        let scope = if let SidebarNav::Notebook(nb_id) = &this.state.nav
                            && !has_filter
                        {
                            crate::ai_state::BatchAiScope::Notebook(nb_id.clone())
                        } else {
                            let note_ids = this
                                .state
                                .note_summaries
                                .iter()
                                .map(|n| n.object_id.clone())
                                .collect();
                            crate::ai_state::BatchAiScope::CurrentList {
                                label: crate::views::note_list::nav_heading(&this.state),
                                note_ids,
                            }
                        };
                        this.handle_ai_action(crate::ai_state::AiAction::OpenBatch(scope), cx);
                    }),
                    on_toggle_view_menu: Box::new(|this, _, _, cx| {
                        this.list_ui.view_menu_open = !this.list_ui.view_menu_open;
                        this.list_ui.sort_menu_open = false;
                        cx.notify();
                    }),
                    on_toggle_sort_menu: Box::new(|this, _, _, cx| {
                        this.list_ui.sort_menu_open = !this.list_ui.sort_menu_open;
                        this.list_ui.view_menu_open = false;
                        cx.notify();
                    }),
                },
            )
        })
    }
}

/// Isolated cached view entity for the scrollable Note List body.
///
/// Wheel/scrollbar notifications target only this entity so sibling panes and the toolbar
/// stay cached across scroll frames.
pub struct NoteListBodyView {
    shell: Entity<DsNoteShell>,
    _sub: Subscription,
}

impl NoteListBodyView {
    /// Creates a note-list body view observing `shell` for state invalidations.
    pub fn new(shell: Entity<DsNoteShell>, cx: &mut Context<Self>) -> Self {
        let _sub = cx.observe(&shell, |_, _, cx| cx.notify());
        Self { shell, _sub }
    }
}

impl Render for NoteListBodyView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell_entity = self.shell.clone();
        self.shell.update(cx, |shell, _shell_cx| {
            let theme = shell.theme.clone();
            let widths = PaneWidths::new(&shell.state, window);
            render_note_list_body(
                &mut shell.state,
                &shell.list_ui,
                widths.notes,
                &theme,
                shell_entity,
                DsNoteShell::handle_select_note,
                DsNoteShell::handle_context_note,
            )
        })
    }
}

/// Isolated cached view entity for the middle Note List pane.
pub struct NoteListPaneView {
    shell: Entity<DsNoteShell>,
    toolbar_view: Entity<NoteListToolbarView>,
    body_view: Entity<NoteListBodyView>,
    _sub: Subscription,
}

impl NoteListPaneView {
    /// Creates a note-list pane wrapper observing `shell` for state invalidations.
    pub fn new(shell: Entity<DsNoteShell>, cx: &mut Context<Self>) -> Self {
        let toolbar_view = cx.new(|cx| NoteListToolbarView::new(shell.clone(), cx));
        let body_view = cx.new(|cx| NoteListBodyView::new(shell.clone(), cx));
        let _sub = cx.observe(&shell, |_, _, cx| cx.notify());
        Self {
            shell,
            toolbar_view,
            body_view,
            _sub,
        }
    }
}

impl Render for NoteListPaneView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let toolbar_el = self
            .toolbar_view
            .clone()
            .cached(toolbar_cached_style())
            .into_any_element();
        let body_el = self
            .body_view
            .clone()
            .cached(cached_fill_style())
            .into_any_element();
        self.shell.update(cx, |shell, shell_cx| {
            let theme = shell.theme.clone();
            let widths = PaneWidths::new(&shell.state, window);
            shell.render_note_list_pane(widths.notes, toolbar_el, body_el, &theme, shell_cx)
        })
    }
}

/// Isolated cached view entity for the right Editor pane.
pub struct EditorPaneView {
    shell: Entity<DsNoteShell>,
    _sub: Subscription,
}

impl EditorPaneView {
    /// Creates an editor pane wrapper observing `shell` for state invalidations.
    pub fn new(shell: Entity<DsNoteShell>, cx: &mut Context<Self>) -> Self {
        let _sub = cx.observe(&shell, |_, _, cx| cx.notify());
        Self { shell, _sub }
    }
}

impl Render for EditorPaneView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.shell.update(cx, |shell, shell_cx| {
            let theme = shell.theme.clone();
            shell.render_editor_pane_view(&theme, window, shell_cx)
        })
    }
}

/// Fit persisted pane widths to the window without overwriting a user's wider layout.
#[derive(Clone, Copy)]
pub(super) struct PaneWidths {
    pub sidebar: f32,
    pub notes: f32,
    pub editor: f32,
}

pub(super) fn compute_pane_widths(
    available: f32,
    sidebar_width: f32,
    sidebar_collapsed: bool,
    note_list_width: f32,
    title_list_width: f32,
    list_mode: NoteListMode,
) -> PaneWidths {
    let min_editor = 452.0;
    let (min_notes, max_notes_cap, preferred_notes) = match list_mode {
        NoteListMode::Title => (160.0, 360.0, title_list_width),
        NoteListMode::Snippet | NoteListMode::Card => (260.0, 480.0, note_list_width),
    };
    let sidebar = if sidebar_collapsed {
        60.0
    } else {
        let max = (available - min_editor - min_notes).clamp(160.0, 420.0);
        sidebar_width.clamp(160.0, max)
    };
    let max_notes = (available - sidebar - min_editor).clamp(min_notes, max_notes_cap);
    let notes = preferred_notes.clamp(min_notes, max_notes);
    PaneWidths { sidebar, notes, editor: available - sidebar - notes }
}

impl PaneWidths {
    pub(super) fn new(state: &AppState, window: &Window) -> Self {
        let available = f32::from(window.viewport_size().width) - 2.0;
        compute_pane_widths(
            available,
            state.sidebar_width,
            state.sidebar_collapsed,
            state.note_list_width,
            state.title_list_width,
            state.list_mode,
        )
    }
}

impl DsNoteShell {
    pub(crate) fn render_sidebar_pane(
        &mut self,
        theme: &DsTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows = self.state.ensure_sidebar_tree();
        let tree = render_sidebar(
            &self.state,
            rows,
            theme,
            cx,
            SidebarCallbacks {
                on_select_nav: Box::new(|this, nav, cx| {
                    this.flush_pending_todo_saves();
                    let changed = this.state.nav != nav;
                    this.state.nav = nav;
                    this.refresh_note_list_async(changed, true, cx);
                    this.context_menu = None;
                    this.sidebar_context_menu = None;
                    cx.notify();
                }),
                on_toggle_collapse: Box::new(|this, _, _, cx| {
                    this.state.sidebar_collapsed = !this.state.sidebar_collapsed;
                    if !this.state.sidebar_collapsed && this.state.sidebar_width < 150.0 {
                        this.state.sidebar_width = ds_types::models::UserSetting::default().sidebar_width;
                    }
                    this.state.persist_ui_geometry();
                    cx.notify();
                }),
                on_start_resize: Box::new(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.resizing_sidebar = true;
                    cx.notify();
                }),
                on_toggle_stack: Box::new(|this, stack, cx| {
                    this.state.toggle_stack_collapsed(stack);
                    this.state.persist_ui_geometry();
                    cx.notify();
                }),
                on_toggle_tags_section: Box::new(|this, cx| {
                    this.state.toggle_tags_section_collapsed();
                    this.state.persist_ui_geometry();
                    cx.notify();
                }),
                on_toggle_tag_collapse: Box::new(|this, tag_path, cx| {
                    this.state.toggle_tag_collapsed(tag_path);
                    this.state.persist_ui_geometry();
                    cx.notify();
                }),
                on_new_item: Box::new(|this, kind, cx| {
                    if matches!(kind, NewItemKind::AiSmartNotebook) {
                        this.handle_ai_action(crate::ai_state::AiAction::OpenSmartQuery, cx);
                        return;
                    }
                    let loc = this.state.locale;
                    let ph = match &kind {
                        NewItemKind::Notebook | NewItemKind::NotebookInStack(_) => {
                            loc.pick("Notebook name...", "输入记事本名称...")
                        }
                        NewItemKind::Stack | NewItemKind::StackWithNotebook(_) => {
                            loc.pick("Notebook stack name...", "输入记事本组名称...")
                        }
                        NewItemKind::Tag => loc.pick("Tag name...", "输入标签名称..."),
                        NewItemKind::SmartNotebook | NewItemKind::AiSmartNotebook => {
                            loc.pick("Smart notebook name...", "输入智能记事本名称...")
                        }
                    };
                    this.dialog_ui.prepare_input(ph, false, "", cx);
                    if matches!(kind, NewItemKind::Stack) {
                        this.dialog_ui.prepare_secondary(
                            loc.pick(
                                "First notebook name (optional)...",
                                "首个记事本名称（选填，留空自动创建）...",
                            ),
                            "",
                            cx,
                        );
                    }
                    this.state.active_modal = Some(ActiveModal::NewItem(kind));
                    cx.notify();
                }),
                on_context_target: Box::new(|this, target, ev, cx| {
                    this.sidebar_context_menu = Some(SidebarContextMenu {
                        target,
                        x: f32::from(ev.position.x),
                        y: f32::from(ev.position.y),
                    });
                    cx.notify();
                }),
                drop_indicator: self.sidebar_drop_indicator.clone(),
                on_drag_hover_sidebar: Box::new(|this, indicator, cx| {
                    if this.sidebar_drop_indicator != indicator {
                        this.sidebar_drop_indicator = indicator;
                        cx.notify();
                    }
                }),
                on_drop_notebook: Box::new(|this, payload, nb_id, cx| {
                    this.sidebar_drop_indicator = None;
                    let active_moved = this
                        .state
                        .active_note
                        .as_ref()
                        .is_some_and(|n| payload.as_slice().contains(&n.object_id));
                    let outcome = {
                        this.cancel_async_note_list_load();
                        this.state.copy_or_move_notes(payload.as_slice(), &nb_id, true)
                    };
                    if active_moved
                        && outcome.moved_or_copied > 0
                        && this.editor_ui.block_list_state.item_count() > 0
                    {
                        this.editor_ui.block_list_state.splice(0..1, 1);
                    }
                    let (msg, is_err) = move_drop_toast(&outcome, this.state.locale);
                    if outcome.moved_or_copied > 0 {
                        this.schedule_auto_sync(cx);
                    }
                    this.show_toast(msg, is_err, cx);
                }),
                on_drop_nb_to_stack: Box::new(|this, payload, stack, cx| {
                    this.sidebar_drop_indicator = None;
                    let res = this
                        .state
                        .move_notebook_by_drag(&payload.id, NotebookDropTarget::IntoStack(stack));
                    if res.sync_needed {
                        this.schedule_auto_sync(cx);
                    }
                    if let Some(msg) = notebook_drag_toast(&res, this.state.locale) {
                        this.show_toast(msg, false, cx);
                    } else {
                        cx.notify();
                    }
                }),
                on_drop_nb_reorder: Box::new(|this, payload, target_id, place_after, cx| {
                    this.sidebar_drop_indicator = None;
                    let res = this.state.move_notebook_by_drag(
                        &payload.id,
                        NotebookDropTarget::RelativeToNotebook { target_id, place_after },
                    );
                    if res.sync_needed {
                        this.schedule_auto_sync(cx);
                    }
                    if let Some(msg) = notebook_drag_toast(&res, this.state.locale) {
                        this.show_toast(msg, false, cx);
                    } else {
                        cx.notify();
                    }
                }),
                on_drop_nb_unstack: Box::new(|this, payload, cx| {
                    this.sidebar_drop_indicator = None;
                    let res = this
                        .state
                        .move_notebook_by_drag(&payload.id, NotebookDropTarget::ToUnstackedTop);
                    if res.sync_needed {
                        this.schedule_auto_sync(cx);
                    }
                    if let Some(msg) = notebook_drag_toast(&res, this.state.locale) {
                        this.show_toast(msg, false, cx);
                    } else {
                        cx.notify();
                    }
                }),
                on_drop_stack_reorder: Box::new(|this, payload, target_stack, place_after, cx| {
                    this.sidebar_drop_indicator = None;
                    this.state.reorder_stack_by_drag(&payload.0, &target_stack, place_after);
                    cx.notify();
                }),
                on_drop_tag: Box::new(|this, payload, tag, cx| {
                    this.sidebar_drop_indicator = None;
                    apply_tag_drop_to_notes(&mut this.state, payload.as_slice(), &tag);
                    if this.editor_ui.block_list_state.item_count() > 0 {
                        this.editor_ui.block_list_state.splice(0..1, 1);
                    }
                    this.schedule_auto_sync(cx);
                    this.show_toast(format!("#{tag}"), false, cx);
                }),
                on_drop_trash: Box::new(|this, payload, cx| {
                    this.sidebar_drop_indicator = None;
                    let deleted_ids = payload.as_slice().to_vec();
                    this.evict_pdf_for_notes(&deleted_ids, cx);
                    this.state.selected_note_ids = deleted_ids.clone();
                    this.state.delete_selected_notes();
                    for id in deleted_ids {
                        crate::views::note_popout::close_popouts_for_note(id.as_str(), cx);
                    }
                    this.sync_editor_inputs_to_active_note(cx);
                    this.schedule_auto_sync(cx);
                    this.show_toast(
                        this.state.locale.pick("Moved note(s) to Recycle Bin", "已移入回收站"),
                        false,
                        cx,
                    );
                }),
            },
        );
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.sidebar_bg)
            .border_r_1()
            .border_color(theme.border)
            .child(self.render_new_note_buttons(cx))
            .child(div().flex_1().min_h_0().child(tree))
            .into_any_element()
    }

    pub(crate) fn handle_select_note(
        &mut self,
        id: ds_types::id::ObjectId,
        ctrl: bool,
        shift: bool,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = None;
        if shift {
            let anchor = self
                .list_ui
                .anchor_note_id
                .clone()
                .or_else(|| self.state.selected_note_ids.first().cloned());
            if let Some(a) = anchor
                && let Some(i1) = self.state.note_summaries.iter().position(|n| n.object_id == a)
                && let Some(i2) = self.state.note_summaries.iter().position(|n| n.object_id == id)
            {
                let (lo, hi) = if i1 <= i2 { (i1, i2) } else { (i2, i1) };
                self.state.selected_note_ids = self.state.note_summaries[lo..=hi]
                    .iter()
                    .map(|n| n.object_id.clone())
                    .collect();
            }
        } else if ctrl {
            if let Some(pos) = self.state.selected_note_ids.iter().position(|x| x == &id) {
                self.state.selected_note_ids.remove(pos);
            } else {
                self.state.selected_note_ids.push(id.clone());
            }
            self.list_ui.anchor_note_id = Some(id);
        } else {
            self.flush_pending_todo_saves();
            self.md_preview_debounce_task = None;
            self.list_ui.anchor_note_id = Some(id.clone());
            self.state.open_note(&id);
            self.sync_editor_inputs_to_active_note(cx);
        }
        cx.notify();
    }

    pub(crate) fn handle_context_note(
        &mut self,
        id: ds_types::id::ObjectId,
        ev: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = Some(NoteContextMenu {
            note_id: id,
            x: f32::from(ev.position.x),
            y: f32::from(ev.position.y),
        });
        cx.notify();
    }

    pub(crate) fn render_note_list_pane(
        &mut self,
        list_width: f32,
        toolbar_el: AnyElement,
        body_el: AnyElement,
        theme: &DsTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        render_note_list(
            &self.state,
            &self.list_ui,
            list_width,
            toolbar_el,
            body_el,
            theme,
            cx,
            NoteListCallbacks {
                on_dismiss_view_menu: Box::new(|this, _, _, cx| {
                    this.list_ui.view_menu_open = false;
                    cx.notify();
                }),
                on_set_view_mode: Box::new(|this, mode, cx| {
                    this.list_ui.view_menu_open = false;
                    if this.state.list_mode != mode {
                        this.state.list_mode = mode;
                        this.state.persist_ui_geometry();
                    }
                    cx.notify();
                }),
                on_dismiss_sort_menu: Box::new(|this, _, _, cx| {
                    this.list_ui.sort_menu_open = false;
                    cx.notify();
                }),
                on_set_sort: Box::new(|this, by, dir, cx| {
                    this.state.sort_by = by;
                    this.state.sort_dir = dir;
                    this.list_ui.sort_menu_open = false;
                    this.state.persist_ui_geometry();
                    this.refresh_note_list_async(true, true, cx);
                    cx.notify();
                }),
                on_toggle_subtags: Box::new(|this, _, _, cx| {
                    this.state.include_subtags = !this.state.include_subtags;
                    this.refresh_note_list_async(false, true, cx);
                    cx.notify();
                }),
                on_empty_trash: Box::new(|this, _, _, cx| {
                    let trashed_ids: Vec<ds_types::id::ObjectId> = this
                        .state
                        .note_store
                        .list_notes(
                            None,
                            true,
                            ds_types::models::NoteSortBy::Mtime,
                            ds_types::models::SortDirection::Desc,
                        )
                        .unwrap_or_default()
                        .into_iter()
                        .map(|n| n.object_id)
                        .collect();
                    this.evict_pdf_for_notes(&trashed_ids, cx);
                    this.cancel_async_note_list_load();
                    this.state.empty_recycle_bin();
                    for id in trashed_ids {
                        crate::views::note_popout::close_popouts_for_note(id.as_str(), cx);
                    }
                    this.sync_editor_inputs_to_active_note(cx);
                    this.show_toast(this.state.locale.pick("Emptied Recycle Bin", "已清空回收站"), false, cx);
                }),
                on_apply_adv_search: Box::new(|this, cx| this.apply_advanced_search(cx)),
                on_clear_adv_search: Box::new(|this, cx| this.clear_advanced_search(cx)),
                on_select_adv_notebook: Box::new(|this, nb, cx| {
                    this.list_ui.adv_notebook_id = nb;
                    cx.notify();
                }),
                on_toggle_intersect_tags: Box::new(|this, _, _, cx| {
                    this.state.search_query.intersect_tags = !this.state.search_query.intersect_tags;
                    cx.notify();
                }),
                on_toggle_adv_archive: Box::new(|this, _, _, cx| {
                    this.state.search_query.include_archive = !this.state.search_query.include_archive;
                    cx.notify();
                }),
                on_save_smart: Box::new(|this, _, _, cx| {
                    let name = this.list_ui.smart_name_input.read(cx).text.trim().to_owned();
                    let label = if name.is_empty() {
                        this.state.locale.pick("Saved Search", "已保存搜索").to_owned()
                    } else {
                        name
                    };
                    this.state.save_current_search_as_smart(&label);
                    this.list_ui.smart_name_input.update(cx, |inp, cx| inp.clear(cx));
                    this.state.advanced_search_open = false;
                    cx.notify();
                }),
                on_move_selected_notes: Box::new(|this, _, _, cx| {
                    this.open_copy_move_modal(this.state.selected_note_ids.clone(), true, cx);
                }),
                on_ai_synthesize: Box::new(|this, _, _, cx| {
                    let ids = this.state.selected_note_ids.clone();
                    this.handle_ai_action(crate::ai_state::AiAction::OpenSynthesize(ids), cx);
                }),
                on_toggle_selection_mode: Box::new(|this, _, _, cx| {
                    let next = !this.list_ui.selection_mode;
                    this.list_ui.selection_mode = next;
                    if !next {
                        this.reset_selection_to_active_note();
                    }
                    cx.notify();
                }),
                on_select_all_visible: Box::new(|this, _, _, cx| {
                    this.list_ui.selection_mode = true;
                    this.state.selected_note_ids = this
                        .state
                        .note_summaries
                        .iter()
                        .map(|n| n.object_id.clone())
                        .collect();
                    this.list_ui.anchor_note_id = this.state.selected_note_ids.first().cloned();
                    cx.notify();
                }),
                on_ai_batch_selected: Box::new(|this, _, _, cx| {
                    let ids = this.state.selected_note_ids.clone();
                    this.handle_ai_action(
                        crate::ai_state::AiAction::OpenBatch(
                            crate::ai_state::BatchAiScope::Selected(ids),
                        ),
                        cx,
                    );
                }),
                on_clear_selection: Box::new(|this, _, _, cx| {
                    if this.list_ui.selection_mode {
                        this.state.selected_note_ids.clear();
                        this.list_ui.anchor_note_id = None;
                    } else {
                        this.reset_selection_to_active_note();
                    }
                    cx.notify();
                }),
                on_start_resize: Box::new(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.resizing_note_list = true;
                    cx.notify();
                }),
            },
        )
    }

    fn reset_selection_to_active_note(&mut self) {
        self.state.selected_note_ids = self
            .state
            .active_note
            .as_ref()
            .filter(|n| {
                self.state
                    .note_summaries
                    .iter()
                    .any(|s| s.object_id == n.object_id)
            })
            .map(|n| vec![n.object_id.clone()])
            .unwrap_or_default();
        self.list_ui.anchor_note_id = self.state.selected_note_ids.first().cloned();
    }

    pub(crate) fn render_editor_pane_view(
        &mut self,
        theme: &DsTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pdf_previews: Vec<crate::pdf_cache::PdfInlinePreviewState> = self
            .state
            .active_note
            .as_ref()
            .map(|note| {
                note.attachments
                    .values()
                    .filter(|a| {
                        crate::pdf_render::is_pdf_attachment_meta(
                            &a.mime_type,
                            &a.filename,
                            a.pdf_ref.as_deref(),
                        ) || self.state.editor_doc.blocks.iter().any(|b| match b.as_ref() {
                            crate::rich_model::RichBlock::InlinePdf { pdf_ref, .. } => {
                                crate::views::shell_pdf::attachment_matches_pdf_ref(a, pdf_ref)
                            }
                            _ => false,
                        })
                    })
                    .filter_map(|a| self.pdf_inline_preview_state(a.file_id.as_str()))
                    .collect()
            })
            .unwrap_or_default();
        let editor = render_editor_pane(
            &mut self.state,
            &self.editor_ui,
            &pdf_previews,
            theme,
            window,
            cx,
            EditorCallbacks {
                block_at: |this, idx| this.state.editor_doc.blocks.get(idx).cloned(),
                is_find_match: |this, idx| this.state.find_cache.contains_block(idx),
                cached_image: |this, ref_id| this.state.cached_image_with_dims(ref_id),
                on_toolbar: Box::new(Self::handle_editor_toolbar_action),
                on_new_note: Box::new(|this, _, _, cx| {
                    this.state.create_new_note(false);
                    this.sync_editor_inputs_to_active_note(cx);
                    this.focus_editor_body_on_next_render();
                    cx.notify();
                }),
                on_body_blank_click: Box::new(|this, ev, w, cx| {
                    let pos = ev.position;
                    // Exactly two: a third click must not leave the view the second one entered.
                    if ev.click_count == 2 && this.is_blank_editor_point(pos, cx) {
                        cx.stop_propagation();
                        this.toggle_zen_mode(cx);
                        return;
                    }
                    if this.state.editor_mode != EditorMode::RichText {
                        let on_source = match this.state.editor_mode {
                            EditorMode::MarkdownEdit => true,
                            EditorMode::MarkdownSplit => {
                                this.editor_ui.md_split_edit_scroll.bounds().contains(&pos)
                            }
                            EditorMode::MarkdownPreview | EditorMode::RichText => false,
                        };
                        // The click also reaches the shell root, which ends any block selection.
                        if on_source {
                            this.editor_ui.md_input.update(cx, |inp, cx| {
                                inp.move_to(inp.cursor_offset(), false, cx);
                            });
                        }
                        return;
                    }
                    if this.is_beside_rich_text(pos.x) {
                        // The shell root ends the edit and takes the focus.
                        return;
                    }
                    if crate::views::editor::editor_body_click_hits_block(
                        this.editor_ui.block_input.read(cx).focus_handle.is_focused(w),
                        this.editor_ui.block_input.read(cx).last_bounds,
                        &pos,
                    ) {
                        return;
                    }
                    let Some(target_idx) = rich_body_click_target(&this.state, this.editor_ui.active_block_idx)
                    else {
                        return;
                    };
                    cx.stop_propagation();
                    this.editor_ui.active_block_idx = target_idx;
                    this.editor_ui.active_table_cell = None;
                    this.editor_ui.rich_selection = None;
                    this.editor_ui.rich_drag_anchor = None;
                    this.sync_multi_selection_flag(cx);
                    this.dismiss_editor_popups(cx);
                    this.sync_block_input_to_active(cx);
                    this.editor_ui.block_input.update(cx, |inp, cx| {
                        inp.move_to(inp.cursor_offset(), false, cx);
                    });
                    this.focus_active_editor_target(w, cx);
                    cx.notify();
                }),
                on_remove_tag: Box::new(|this, tag, cx| {
                    this.state.remove_tag_from_active_note(&tag);
                    if this.editor_ui.block_list_state.item_count() > 0 {
                        this.editor_ui.block_list_state.splice(0..1, 1);
                    }
                    cx.notify();
                }),
                on_toggle_meta: Box::new(|this, _, _, cx| {
                    this.state.metadata_expanded = !this.state.metadata_expanded;
                    if this.editor_ui.block_list_state.item_count() > 0 {
                        this.editor_ui.block_list_state.splice(0..1, 1);
                    }
                    cx.notify();
                }),
                on_move_active_note: Box::new(|this, _, _, cx| {
                    if let Some(note) = &this.state.active_note
                        && !note.recycle
                        && !note.archive
                    {
                        this.open_copy_move_modal(vec![note.object_id.clone()], true, cx);
                    }
                }),
                on_unlock_submit: Box::new(|this, _, _, cx| this.submit_note_unlock(cx)),
                on_toggle_unlock_password: Box::new(|this, _, _, cx| {
                    this.editor_ui.unlock_show_password = !this.editor_ui.unlock_show_password;
                    let masked = !this.editor_ui.unlock_show_password;
                    this.editor_ui
                        .unlock_input
                        .update(cx, |inp, cx| inp.set_masked(masked, cx));
                    cx.notify();
                }),
                on_find_nav: Box::new(|this, delta, cx| this.navigate_find_match(delta, cx)),
                on_replace: Box::new(|this, all, cx| this.replace_find_match(all, cx)),
                on_toggle_check: Box::new(|this, idx, cx| {
                    if this.state.mutate_editor_block(idx, |block| {
                        if let RichBlock::ChecklistItem { checked, .. } = block {
                            *checked = !*checked;
                        }
                    }) {
                        let md = rich_doc_to_markdown(&this.state.editor_doc);
                        this.state.editor_markdown = md.clone();
                        if this.state.editor_mode != EditorMode::RichText {
                            this.editor_ui.md_input.update(cx, |inp, cx| inp.set_text(md, cx));
                        } else {
                            this.splice_block_list_item(idx);
                        }
                        this.schedule_autosave(cx);
                    }
                    cx.notify();
                }),
                on_select_block: Box::new(|this, idx, cell, ev, w, cx| {
                    if cell.is_none()
                        && this.state.editor_mode == EditorMode::RichText
                        && !ev.modifiers.shift
                        && ev.click_count == 2
                        && this.is_beside_rich_text(ev.position.x)
                    {
                        this.editor_ui.gutter_press = None;
                        this.editor_ui.rich_drag_anchor = None;
                        this.toggle_zen_mode(cx);
                        return;
                    }
                    if cell.is_none() && ev.modifiers.shift {
                        if this.editor_ui.rich_drag_anchor.is_none() {
                            this.editor_ui.rich_drag_anchor = Some(this.editor_ui.active_block_idx);
                        }
                        this.extend_rich_selection_to_block(idx, cx);
                        return;
                    }
                    this.editor_ui.gutter_press = (this.state.editor_mode == EditorMode::RichText
                        && this.is_beside_rich_text(ev.position.x))
                    .then_some(ev.position);
                    this.editor_ui.rich_selection = None;
                    this.sync_multi_selection_flag(cx);
                    this.editor_ui.rich_drag_anchor = cell.is_none().then_some(idx);
                    this.dismiss_editor_popups(cx);
                    let is_nontext = cell.is_none()
                        && this.state.editor_doc.block(idx).is_some_and(|b| {
                            matches!(
                                b,
                                RichBlock::HorizontalRule
                                    | RichBlock::InlineImage { .. }
                                    | RichBlock::InlinePdf { .. }
                                    | RichBlock::Table { .. }
                            )
                        });
                    if this.editor_ui.active_block_idx == idx
                        && this.editor_ui.active_table_cell == cell
                    {
                        let was_focused = this
                            .editor_ui
                            .block_input
                            .read(cx)
                            .focus_handle
                            .is_focused(w)
                            || this.editor_ui.body_focus.is_focused(w);
                        if !was_focused && this.state.editor_mode == EditorMode::RichText {
                            this.splice_block_list_item(idx);
                        }
                        if is_nontext {
                            this.editor_ui.body_focus.focus(w, cx);
                        } else {
                            this.editor_ui.block_input.update(cx, |inp, cx| {
                                if let Some(b_idx) = inp.byte_index_for_point(ev.position) {
                                    inp.move_to(b_idx, false, cx);
                                    inp.is_selecting = true;
                                } else {
                                    inp.set_pending_click(ev.position);
                                }
                            });
                            let fh = this.editor_ui.block_input.read(cx).focus_handle.clone();
                            fh.focus(w, cx);
                            w.notify_text_selection_changed(&fh);
                            w.invalidate_character_coordinates();
                        }
                        cx.notify();
                        return;
                    }
                    let prev_idx = this.editor_ui.active_block_idx;
                    this.editor_ui.active_block_idx = idx;
                    this.editor_ui.active_table_cell = cell;
                    this.splice_block_list_item(prev_idx);
                    this.splice_block_list_item(idx);
                    this.sync_block_input_to_active(cx);
                    let click_pos = ev.position;
                    this.editor_ui.block_input.update(cx, |inp, _| {
                        inp.set_pending_click(click_pos);
                    });
                    if is_nontext {
                        this.editor_ui.body_focus.focus(w, cx);
                    } else {
                        let fh = this.editor_ui.block_input.read(cx).focus_handle.clone();
                        fh.focus(w, cx);
                    }
                    cx.notify();
                }),
                on_drag_hover_block: Box::new(|this, idx, ev, cx| {
                    if let Some(anchor) = this.editor_ui.rich_drag_anchor
                        && this.editor_ui.active_table_cell.is_none()
                    {
                        if idx == anchor {
                            this.clear_rich_selection(cx);
                            this.editor_ui.block_input.update(cx, |inp, cx| {
                                inp.update_drag_selection(ev.position, cx);
                            });
                        } else {
                            this.extend_rich_selection_to_block(idx, cx);
                        }
                    }
                }),
                on_copy_active: Box::new(|this, plain, cx| {
                    this.copy_active_rich_selection(plain, cx);
                }),
                on_select_all_blocks: Box::new(|this, cx| {
                    this.select_all_rich_blocks(cx);
                }),
                on_clear_rich_selection: Box::new(|this, cx| {
                    this.clear_rich_selection(cx);
                }),
                on_open_block_menu: Box::new(|this, idx, x, y, cx| {
                    this.editor_ui.slash_menu = None;
                    this.editor_ui.tag_suggest = None;
                    this.context_menu = None;
                    this.sidebar_context_menu = None;
                    this.editor_context_menu = None;
                    let same = this
                        .editor_ui
                        .block_menu
                        .is_some_and(|m| m.block_idx == idx);
                    this.editor_ui.block_menu = (!same).then_some(
                        crate::views::editor_popups::BlockActionMenuState {
                            block_idx: idx,
                            x,
                            y,
                        },
                    );
                    this.sync_popup_active_flag(cx);
                    cx.notify();
                }),
                on_apply_slash_cmd: Box::new(Self::apply_slash_command),
                on_apply_tag_suggest: Box::new(Self::apply_tag_suggestion),
                on_dismiss_editor_popups: Box::new(Self::dismiss_editor_popups),
                on_jump_rich_outline: Box::new(Self::jump_to_rich_outline_block),
                on_table_action: Box::new(|this, (idx, act), cx| {
                    this.handle_table_action(idx, act, cx);
                }),
                on_remove_block: Box::new(|this, idx, w, cx| {
                    this.remove_active_editor_block(idx, Some(w), cx);
                }),
                on_delete_rich_selection: Box::new(|this, cut, w, cx| {
                    this.delete_active_rich_selection(cut, Some(w), cx);
                }),
                on_open_image: Box::new(|this, mut title, ref_id, cx| {
                    this.viewer_ui.zoom_pct = 0;
                    let mut dimensions = String::new();
                    if let Some(att) = this.state.active_note.as_ref().and_then(|n| {
                        n.attachments.values().find(|a| {
                            a.ref_id.as_deref() == Some(ref_id.as_str())
                                || a.file_id.as_str() == ref_id.as_str()
                                || a.remote_file_id.as_ref().map(|id| id.as_str())
                                    == Some(ref_id.as_str())
                        })
                    }) {
                        if att.width > 0 && att.height > 0 {
                            dimensions = format!("{}×{}", att.width, att.height);
                        }
                        let is_placeholder = title.trim().is_empty()
                            || matches!(
                                title.as_str(),
                                "Image"
                                    | "图片"
                                    | "Decrypting image…"
                                    | "正在解密加载图片…"
                                    | "Image preview unavailable"
                                    | "图片暂无法预览"
                            );
                        if is_placeholder && !att.filename.trim().is_empty() {
                            title = att.filename.clone();
                        }
                    }
                    let missing = this.state.cached_image(&ref_id).is_none();
                    if dimensions.is_empty()
                        && let Some((w, h)) = this.state.cached_image_dimensions(&ref_id)
                    {
                        dimensions = format!("{w}×{h}");
                    }
                    this.state.active_modal = Some(ActiveModal::ImageViewer {
                        title,
                        ref_id,
                        dimensions,
                    });
                    if missing {
                        this.maybe_hydrate_active_encrypted_attachments(cx);
                    }
                    cx.notify();
                }),
                on_open_pdf: Box::new(|this, (fid, fname, page), cx| {
                    this.open_pdf_viewer(fid, fname, page, None, cx);
                }),
                on_pdf_inline_page: Box::new(|this, (fid, page), cx| {
                    this.set_pdf_inline_page(fid, page, cx);
                }),
                on_pdf_inline_toggle: Box::new(Self::toggle_pdf_inline_collapsed),
                on_pdf_inline_retry: Box::new(Self::retry_pdf_inline_preview),
                on_open_link: Box::new(|this, url, cx| this.handle_open_url(&url, cx)),
                on_editor_context_menu: Box::new(|this, target, lnk, x, y, cx| {
                    this.open_editor_context_menu(target, lnk, x, y, cx);
                }),
                on_copy_text: Box::new(|this, txt, cx| this.copy_text_with_toast(txt, cx)),
                on_open_attachment: Box::new(Self::open_attachment_externally),
                on_save_attachment: Box::new(Self::save_attachment_as),
                on_remove_attachment: Box::new(|this, fid, cx| this.remove_attachment_by_id(&fid, cx)),
                on_drop_files: Box::new(Self::attach_dropped_paths),
                on_restore_trash: Box::new(|this, _, _, cx| {
                    this.state.restore_selected_notes();
                    this.sync_editor_inputs_to_active_note(cx);
                    this.show_toast(this.state.locale.pick("Note restored", "已还原笔记"), false, cx);
                }),
                on_toggle_linked_todo: Box::new(|this, tid, cx| {
                    this.handle_todo_action(crate::views::todo_center::TodoAction::ToggleDone(tid), cx);
                }),
                on_add_linked_todo: Box::new(|this, nid, cx| {
                    let title = this.editor_ui.linked_todo_input.read(cx).text.trim().to_owned();
                    if !title.is_empty() {
                        this.state.create_todo(&title, None, Some(nid));
                        this.editor_ui.linked_todo_input.update(cx, |inp, cx| inp.clear(cx));
                        cx.notify();
                    }
                }),
                on_convert_todo_to_note: Box::new(|this, tid, cx| {
                    this.handle_todo_action(crate::views::todo_center::TodoAction::ConvertToNote(tid), cx);
                }),
                on_toggle_md_focus: Box::new(|this, _, _, cx| {
                    this.handle_settings_action(
                        crate::views::settings::SettingsAction::ToggleMdFocusMode,
                        cx,
                    );
                }),
                on_toggle_md_outline: Box::new(|this, _, _, cx| {
                    this.editor_ui.md_outline_open = !this.editor_ui.md_outline_open;
                    cx.notify();
                }),
                on_toggle_md_sync: Box::new(|this, _, _, cx| {
                    this.editor_ui.md_sync_scroll = !this.editor_ui.md_sync_scroll;
                    cx.notify();
                }),
                on_jump_outline: Box::new(Self::jump_to_md_outline),
            },
        );

        div().size_full().flex().child(editor).into_any_element()
    }
}

/// Applies a dropped tag to `note_ids` (`SH-7`).
pub(crate) fn apply_tag_drop_to_notes(
    state: &mut AppState,
    note_ids: &[ds_types::id::ObjectId],
    tag: &str,
) {
    let active_id = state.active_note.as_ref().map(|n| n.object_id.clone());
    if let Some(aid) = &active_id
        && note_ids.contains(aid)
        && state.is_active_note_editable()
    {
        state.add_tag_to_active_note(tag);
    }
    let mut changed_inactive = false;
    for id in note_ids {
        if active_id.as_ref() == Some(id) {
            continue;
        }
        if let Ok(mut note) = state.note_store.get_note(id)
            && !note.recycle
            && note.perm == ds_types::models::PermissionLevel::Rw
            && !note.tags.iter().any(|t| t == tag)
        {
            note.tags.push(tag.to_owned());
            if state.note_store.save_note(&note, true).is_ok() {
                changed_inactive = true;
            }
        }
    }
    if changed_inactive {
        state.refresh_all();
    }
}

fn move_drop_toast(outcome: &MoveCopyOutcome, locale: UiLocale) -> (String, bool) {
    let skipped = outcome.skipped_same_notebook + outcome.skipped_readonly;
    if outcome.moved_or_copied > 0 {
        let base = if outcome.moved_or_copied == 1 && skipped == 0 {
            if locale.is_cjk_zh() {
                format!("已移动到「{}」", outcome.target_title)
            } else {
                format!("Moved to \"{}\"", outcome.target_title)
            }
        } else if locale.is_cjk_zh() {
            format!("已移动 {} 篇笔记到「{}」", outcome.moved_or_copied, outcome.target_title)
        } else {
            format!("Moved {} notes to \"{}\"", outcome.moved_or_copied, outcome.target_title)
        };
        let full = if skipped > 0 {
            if locale.is_cjk_zh() {
                format!("{base}（跳过 {skipped} 篇）")
            } else {
                format!("{base} ({skipped} skipped)")
            }
        } else {
            base
        };
        (full, false)
    } else if outcome.skipped_readonly > 0 {
        (
            locale
                .pick(
                    "Selected notes are read-only and cannot be moved",
                    "所选笔记为只读，无法移动",
                )
                .to_owned(),
            true,
        )
    } else if outcome.skipped_same_notebook > 0 {
        (
            locale
                .pick(
                    "Notes are already in the target notebook",
                    "笔记已在目标笔记本中",
                )
                .to_owned(),
            false,
        )
    } else {
        (
            locale
                .pick("Target notebook is read-only or unavailable", "目标笔记本为只读或不可用")
                .to_owned(),
            true,
        )
    }
}

fn notebook_drag_toast(res: &NotebookDragResult, locale: UiLocale) -> Option<String> {
    if !res.changed {
        return None;
    }
    if res.unstacked {
        Some(
            locale
                .pick("Removed notebook from stack", "已将笔记本移出分组")
                .to_owned(),
        )
    } else if let Some(stack) = &res.target_stack
        && res.sync_needed
    {
        Some(if locale.is_cjk_zh() {
            format!("已将笔记本移入「{stack}」")
        } else {
            format!("Moved notebook into \"{stack}\"")
        })
    } else if res.reordered_only {
        Some(
            locale
                .pick("Updated notebook order", "已调整笔记本排序")
                .to_owned(),
        )
    } else {
        None
    }
}

pub(crate) fn rich_body_click_target(state: &AppState, active_block_idx: usize) -> Option<usize> {
    let count = state.editor_doc.blocks.len();
    if count == 0 {
        return None;
    }
    let idx = active_block_idx.min(count - 1);
    let is_nontext = |block: &RichBlock| {
        matches!(
            block,
            RichBlock::Table { .. }
                | RichBlock::HorizontalRule
                | RichBlock::InlineImage { .. }
                | RichBlock::InlinePdf { .. }
        )
    };
    match state.editor_doc.block(idx) {
        Some(block) if !is_nontext(block) => Some(idx),
        _ => (0..count)
            .rev()
            .find(|&i| state.editor_doc.block(i).is_some_and(|b| !is_nontext(b))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich_model::{InlineRun, RichDocument};
    use std::sync::Arc;

    #[test]
    fn blank_editor_click_targets_editable_text_block() {
        let mut state = AppState::with_demo_store();
        state.create_new_note(false);
        assert_eq!(rich_body_click_target(&state, 0), Some(0));

        state.editor_doc = RichDocument {
            blocks: vec![
                Arc::new(RichBlock::HorizontalRule),
                Arc::new(RichBlock::Paragraph {
                    runs: vec![InlineRun::plain("body")],
                    align: crate::rich_model::BlockAlign::Left,
                    indent: 0,
                }),
            ],
        };
        assert_eq!(rich_body_click_target(&state, 0), Some(1));
        assert_eq!(rich_body_click_target(&state, 99), Some(1));

        state.editor_doc = RichDocument {
            blocks: vec![Arc::new(RichBlock::Table {
                rows: vec![vec!["cell".to_owned()]],
                alignments: vec![crate::rich_model::BlockAlign::Left],
            })],
        };
        assert_eq!(rich_body_click_target(&state, 0), None);
    }

    #[test]
    fn sh7_tag_drop_preserves_dirty_edits_and_updates_active_note_tags() {
        let mut s = AppState::with_demo_store();
        let id = s.create_new_note(false);
        s.editor_title = "Unsaved Rename".to_owned();
        s.mark_editor_dirty();
        apply_tag_drop_to_notes(&mut s, std::slice::from_ref(&id), "urgent");
        assert!(s.active_note.as_ref().unwrap().tags.contains(&"urgent".to_owned()));
        s.editor_title = "Edited After Drop".to_owned();
        s.mark_editor_dirty();
        s.save_active_note().unwrap();
        let stored = s.note_store.get_note(&id).unwrap();
        assert!(stored.tags.contains(&"urgent".to_owned()));
    }

    #[test]
    fn title_mode_allows_narrower_pane_widths_than_snippet_and_card_modes() {
        let title_w = compute_pane_widths(1200.0, 250.0, false, 320.0, 190.0, NoteListMode::Title);
        let snippet_w = compute_pane_widths(1200.0, 250.0, false, 320.0, 190.0, NoteListMode::Snippet);
        let card_w = compute_pane_widths(1200.0, 250.0, false, 320.0, 190.0, NoteListMode::Card);
        assert_eq!(title_w.notes, 190.0);
        assert_eq!(snippet_w.notes, 320.0);
        assert_eq!(card_w.notes, 320.0);

        let clamped_min = compute_pane_widths(1200.0, 250.0, false, 120.0, 100.0, NoteListMode::Title);
        assert_eq!(clamped_min.notes, 160.0);
        let clamped_max = compute_pane_widths(1200.0, 250.0, false, 120.0, 500.0, NoteListMode::Title);
        assert_eq!(clamped_max.notes, 360.0);
    }
}
