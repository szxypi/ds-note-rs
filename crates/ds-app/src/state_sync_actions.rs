//! Sync-aware notebook preset, archive, stack, and tag mutations on [`AppState`].

use crate::sidebar_tree_build::{sort_items_by_notebook_order, sort_stacks_by_order};
use crate::state::{AppState, SidebarNav};
use ds_types::id::{ObjectId, TagId};
use ds_types::models::Tag;
use ds_types::sync_types::{SyncActionKind, SyncQueueItem};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

/// Target location for a notebook drag-and-drop operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotebookDropTarget {
    IntoStack(String),
    ToUnstackedTop,
    RelativeToNotebook {
        target_id: ObjectId,
        place_after: bool,
    },
}

/// Outcome of a notebook drag-and-drop operation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotebookDragResult {
    pub changed: bool,
    pub sync_needed: bool,
    pub target_stack: Option<String>,
    pub unstacked: bool,
    pub reordered_only: bool,
}

fn normalized_stack(stack: Option<&str>) -> Option<String> {
    stack
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

impl AppState {
    fn current_user_name(&self) -> &str {
        self.server_info
            .as_ref()
            .map(|s| s.username.as_str())
            .unwrap_or("scott")
    }

    fn active_owned_stacks_in_order(&self) -> Vec<String> {
        let current_user = self.current_user_name();
        let mut seen = HashSet::new();
        let mut stacks: Vec<(String, ())> = Vec::new();
        for nb in &self.notebooks {
            if nb.archive || nb.owner.display_name != current_user {
                continue;
            }
            if let Some(stack) = normalized_stack(nb.stack.as_deref())
                && seen.insert(stack.clone())
            {
                stacks.push((stack, ()));
            }
        }
        sort_stacks_by_order(&mut stacks, &self.stack_order);
        stacks.into_iter().map(|(name, ())| name).collect()
    }

    fn seeded_notebook_order(&self) -> Vec<ObjectId> {
        let current_user = self.current_user_name();
        let mut stack_map: BTreeMap<String, Vec<ObjectId>> = BTreeMap::new();
        let mut unstacked = Vec::new();
        for nb in &self.notebooks {
            if nb.archive || nb.owner.display_name != current_user {
                continue;
            }
            if let Some(stack) = normalized_stack(nb.stack.as_deref()) {
                stack_map
                    .entry(stack)
                    .or_default()
                    .push(nb.object_id.clone());
            } else {
                unstacked.push(nb.object_id.clone());
            }
        }
        let mut stack_groups: Vec<(String, Vec<ObjectId>)> = stack_map.into_iter().collect();
        sort_stacks_by_order(&mut stack_groups, &self.stack_order);
        let mut ordered = Vec::with_capacity(self.notebooks.len());
        for (_, mut ids) in stack_groups {
            sort_items_by_notebook_order(&mut ids, &self.notebook_order, |id| id);
            ordered.extend(ids);
        }
        sort_items_by_notebook_order(&mut unstacked, &self.notebook_order, |id| id);
        ordered.extend(unstacked);
        ordered
    }

    /// Moves or reorders an owned, non-archived notebook via drag-and-drop.
    pub fn move_notebook_by_drag(
        &mut self,
        dragged_id: &ObjectId,
        target: NotebookDropTarget,
    ) -> NotebookDragResult {
        let current_user = self.current_user_name().to_owned();
        let Some(mut dragged_nb) = self
            .notebooks
            .iter()
            .find(|nb| &nb.object_id == dragged_id)
            .cloned()
        else {
            return NotebookDragResult::default();
        };
        if dragged_nb.archive || dragged_nb.owner.display_name != current_user {
            return NotebookDragResult::default();
        }
        let dragged_stack = normalized_stack(dragged_nb.stack.as_deref());

        match target {
            NotebookDropTarget::IntoStack(raw_stack) => {
                let Some(stack_name) = normalized_stack(Some(&raw_stack)) else {
                    return NotebookDragResult::default();
                };
                let sync_needed = dragged_stack.as_deref() != Some(stack_name.as_str());
                let mut order = self.seeded_notebook_order();
                let prev_order = order.clone();
                order.retain(|id| id != dragged_id);
                let last_in_stack = order.iter().rposition(|id| {
                    self.notebooks.iter().any(|nb| {
                        &nb.object_id == id
                            && !nb.archive
                            && nb.owner.display_name == current_user
                            && normalized_stack(nb.stack.as_deref()).as_deref()
                                == Some(stack_name.as_str())
                    })
                });
                let insert_idx = last_in_stack.map_or(order.len(), |idx| idx + 1);
                order.insert(insert_idx, dragged_id.clone());

                let was_collapsed = self.collapsed_stacks.remove(&stack_name);
                let order_changed = order != prev_order;
                if !sync_needed && !order_changed && !was_collapsed {
                    return NotebookDragResult::default();
                }
                if sync_needed {
                    dragged_nb.stack = Some(stack_name.clone());
                    let _ = self.note_store.save_notebook(&dragged_nb, true);
                }
                self.notebook_order = order;
                self.persist_ui_geometry();
                self.refresh_all();
                NotebookDragResult {
                    changed: true,
                    sync_needed,
                    target_stack: Some(stack_name),
                    unstacked: false,
                    reordered_only: !sync_needed,
                }
            }
            NotebookDropTarget::ToUnstackedTop => {
                let sync_needed = dragged_stack.is_some();
                let mut order = self.seeded_notebook_order();
                let prev_order = order.clone();
                order.retain(|id| id != dragged_id);
                let first_unstacked = order.iter().position(|id| {
                    self.notebooks.iter().any(|nb| {
                        &nb.object_id == id
                            && !nb.archive
                            && nb.owner.display_name == current_user
                            && normalized_stack(nb.stack.as_deref()).is_none()
                    })
                });
                let insert_idx = first_unstacked.unwrap_or(order.len());
                order.insert(insert_idx, dragged_id.clone());

                let order_changed = order != prev_order;
                if !sync_needed && !order_changed {
                    return NotebookDragResult::default();
                }
                if sync_needed {
                    dragged_nb.stack = None;
                    let _ = self.note_store.save_notebook(&dragged_nb, true);
                }
                self.notebook_order = order;
                self.persist_ui_geometry();
                self.refresh_all();
                NotebookDragResult {
                    changed: true,
                    sync_needed,
                    target_stack: None,
                    unstacked: sync_needed,
                    reordered_only: !sync_needed,
                }
            }
            NotebookDropTarget::RelativeToNotebook {
                target_id,
                place_after,
            } => {
                if dragged_id == &target_id {
                    return NotebookDragResult::default();
                }
                let Some(target_nb) = self
                    .notebooks
                    .iter()
                    .find(|nb| nb.object_id == target_id)
                    .cloned()
                else {
                    return NotebookDragResult::default();
                };
                if target_nb.archive || target_nb.owner.display_name != current_user {
                    return NotebookDragResult::default();
                }
                let target_stack = normalized_stack(target_nb.stack.as_deref());
                let sync_needed = dragged_stack != target_stack;
                let unstacked = dragged_stack.is_some() && target_stack.is_none();

                let mut order = self.seeded_notebook_order();
                let prev_order = order.clone();
                order.retain(|id| id != dragged_id);
                let Some(target_pos) = order.iter().position(|id| id == &target_id) else {
                    return NotebookDragResult::default();
                };
                let insert_idx = if place_after { target_pos + 1 } else { target_pos };
                order.insert(insert_idx, dragged_id.clone());

                let order_changed = order != prev_order;
                if !sync_needed && !order_changed {
                    return NotebookDragResult::default();
                }
                if sync_needed {
                    dragged_nb.stack = target_stack.clone();
                    let _ = self.note_store.save_notebook(&dragged_nb, true);
                }
                self.notebook_order = order;
                self.persist_ui_geometry();
                self.refresh_all();
                NotebookDragResult {
                    changed: true,
                    sync_needed,
                    target_stack,
                    unstacked,
                    reordered_only: !sync_needed,
                }
            }
        }
    }

    /// Reorders `dragged_stack` relative to `target_stack` in `stack_order`.
    pub fn reorder_stack_by_drag(
        &mut self,
        dragged_stack: &str,
        target_stack: &str,
        place_after: bool,
    ) -> bool {
        if dragged_stack == target_stack
            || dragged_stack.trim().is_empty()
            || target_stack.trim().is_empty()
        {
            return false;
        }
        let mut order = self.active_owned_stacks_in_order();
        if !order.iter().any(|s| s == dragged_stack) || !order.iter().any(|s| s == target_stack) {
            return false;
        }
        let prev_order = order.clone();
        order.retain(|s| s != dragged_stack);
        let Some(target_pos) = order.iter().position(|s| s == target_stack) else {
            return false;
        };
        let insert_idx = if place_after { target_pos + 1 } else { target_pos };
        order.insert(insert_idx, dragged_stack.to_owned());
        if order == prev_order {
            return false;
        }
        self.stack_order = order;
        self.persist_ui_geometry();
        self.mark_sidebar_data_dirty();
        true
    }

    pub(crate) fn enqueue_sync_action(
        &self,
        action: SyncActionKind,
        source_id: ObjectId,
        payload: Value,
    ) {
        let item = SyncQueueItem {
            id: 0,
            action,
            source_id,
            payload_json: payload.to_string(),
            ctime: chrono::Utc::now().timestamp(),
            retry_count: 0,
            next_retry_at: 0,
            last_error: None,
        };
        let _ = self.note_store.enqueue_sync(&item);
    }

    /// Marks `notebook_id` as the default preset notebook and queues `SetAsPreset`.
    pub fn set_notebook_preset(&mut self, notebook_id: &ObjectId) {
        let mut target_id = notebook_id.clone();
        for nb in self.notebooks.clone() {
            let want = &nb.object_id == notebook_id;
            if want {
                target_id = nb
                    .remote_object_id
                    .clone()
                    .unwrap_or_else(|| nb.object_id.clone());
            }
            if nb.preset != want {
                let mut updated = nb;
                updated.preset = want;
                let _ = self.note_store.save_notebook(&updated, false);
            }
        }
        self.enqueue_sync_action(
            SyncActionKind::SetAsPreset,
            target_id.clone(),
            serde_json::json!({ "object_id": target_id.as_str() }),
        );
        self.refresh_all();
    }

    /// Toggles archive state on `notebook_id` and queues `ArchiveNotebook`.
    pub fn toggle_notebook_archive(&mut self, notebook_id: &ObjectId) {
        if let Some(mut nb) = self
            .notebooks
            .iter()
            .find(|n| &n.object_id == notebook_id)
            .cloned()
        {
            nb.archive = !nb.archive;
            let _ = self.note_store.save_notebook(&nb, false);
            let target_id = nb
                .remote_object_id
                .clone()
                .unwrap_or_else(|| nb.object_id.clone());
            self.enqueue_sync_action(
                SyncActionKind::ArchiveNotebook,
                target_id.clone(),
                serde_json::json!({
                    "object_id": target_id.as_str(),
                    "enable": nb.archive,
                }),
            );
            self.refresh_all();
        }
    }

    /// Assigns or removes (`None`) the stack for `notebook_id` and queues `SetNotebook`.
    pub fn set_notebook_stack(&mut self, notebook_id: &ObjectId, stack: Option<String>) {
        if let Some(mut nb) = self
            .notebooks
            .iter()
            .find(|n| &n.object_id == notebook_id)
            .cloned()
        {
            nb.stack = stack;
            let _ = self.note_store.save_notebook(&nb, true);
            self.refresh_all();
        }
    }

    /// Renames a notebook stack and queues `SetStack` for synced notebooks.
    pub fn rename_stack(&mut self, old_name: &str, new_name: &str) {
        let trimmed = new_name.trim();
        if trimmed.is_empty() || old_name == trimmed {
            return;
        }
        let uid = self.server_info.as_ref().map(|s| s.uid).unwrap_or(1024);
        let mut has_synced = false;
        for mut nb in self.notebooks.clone() {
            if nb.stack.as_deref() == Some(old_name) {
                nb.stack = Some(trimmed.to_owned());
                let is_synced = nb.remote_object_id.is_some() || !nb.object_id.is_local();
                if is_synced {
                    has_synced = true;
                }
                let _ = self.note_store.save_notebook(&nb, !is_synced);
            }
        }
        if has_synced {
            self.enqueue_sync_action(
                SyncActionKind::SetStack,
                ObjectId::from(format!("{old_name}#{uid}")),
                serde_json::json!({ "name": trimmed }),
            );
        }
        if self.nav == SidebarNav::Stack(old_name.to_owned()) {
            self.nav = SidebarNav::Stack(trimmed.to_owned());
        }
        for s in &mut self.stack_order {
            if s == old_name {
                *s = trimmed.to_owned();
            }
        }
        let mut seen_stacks = HashSet::with_capacity(self.stack_order.len());
        self.stack_order.retain(|s| seen_stacks.insert(s.clone()));
        if self.collapsed_stacks.remove(old_name) {
            self.collapsed_stacks.insert(trimmed.to_owned());
        }
        self.persist_ui_geometry();
        self.refresh_all();
    }

    /// Dissolves a notebook stack and queues `DeleteStack` for synced notebooks.
    pub fn delete_stack(&mut self, stack_name: &str) {
        let uid = self.server_info.as_ref().map(|s| s.uid).unwrap_or(1024);
        let mut has_synced = false;
        for mut nb in self.notebooks.clone() {
            if nb.stack.as_deref() == Some(stack_name) {
                nb.stack = None;
                let is_synced = nb.remote_object_id.is_some() || !nb.object_id.is_local();
                if is_synced {
                    has_synced = true;
                }
                let _ = self.note_store.save_notebook(&nb, !is_synced);
            }
        }
        if has_synced {
            self.enqueue_sync_action(
                SyncActionKind::DeleteStack,
                ObjectId::from(format!("{stack_name}#{uid}")),
                serde_json::json!({}),
            );
        }
        if self.nav == SidebarNav::Stack(stack_name.to_owned()) {
            self.nav = SidebarNav::AllNotes;
        }
        self.stack_order.retain(|s| s != stack_name);
        self.collapsed_stacks.remove(stack_name);
        self.persist_ui_geometry();
        self.refresh_all();
    }

    /// Renames a tag across local notes/table and queues `SetTag`.
    pub fn rename_tag(&mut self, old_tag: &str, new_tag: &str) {
        let trimmed = new_tag.trim();
        if trimmed.is_empty() || old_tag == trimmed {
            return;
        }
        if self.editor_dirty
            && self.is_active_note_editable()
            && self
                .active_note
                .as_ref()
                .is_some_and(|n| n.tags.iter().any(|t| t == old_tag))
        {
            let _ = self.save_active_note();
        }
        if let Some(active) = &mut self.active_note {
            for t in &mut active.tags {
                if t == old_tag {
                    *t = trimmed.to_owned();
                }
            }
        }
        if let Ok(notes) = self
            .note_store
            .list_notes(None, false, self.sort_by, self.sort_dir)
        {
            for s in notes {
                if s.tags.iter().any(|t| t == old_tag)
                    && let Ok(mut n) = self.note_store.get_note(&s.object_id)
                {
                    for t in &mut n.tags {
                        if t == old_tag {
                            *t = trimmed.to_owned();
                        }
                    }
                    let is_synced = n.remote_object_id.is_some() || !n.object_id.is_local();
                    let _ = self.note_store.save_note(&n, !is_synced);
                }
            }
        }
        let uid = self.server_info.as_ref().map(|s| s.uid).unwrap_or(1024);
        let _ = self.note_store.save_tag(&Tag {
            tag_id: TagId(format!("{trimmed}@{uid}")),
            category: "tag".to_owned(),
            title: trimmed.to_owned(),
            item_count: 0,
        });
        let _ = self.note_store.delete_tag(&format!("{old_tag}@{uid}"));
        self.enqueue_sync_action(
            SyncActionKind::SetTag,
            ObjectId::from(format!("{old_tag}@{uid}")),
            serde_json::json!({ "title": trimmed }),
        );
        if self.nav == SidebarNav::Tag(old_tag.to_owned()) {
            self.nav = SidebarNav::Tag(trimmed.to_owned());
        }
        if self.collapsed_tags.remove(old_tag) {
            self.collapsed_tags.insert(trimmed.to_owned());
            self.persist_ui_geometry();
        }
        self.refresh_all();
    }

    /// Deletes a tag across local notes/table and queues `DeleteTag`.
    pub fn delete_tag(&mut self, tag_title: &str) {
        if self.editor_dirty
            && self.is_active_note_editable()
            && self
                .active_note
                .as_ref()
                .is_some_and(|n| n.tags.iter().any(|t| t == tag_title))
        {
            let _ = self.save_active_note();
        }
        if let Some(active) = &mut self.active_note {
            active.tags.retain(|t| t != tag_title);
        }
        if let Ok(notes) = self
            .note_store
            .list_notes(None, false, self.sort_by, self.sort_dir)
        {
            for s in notes {
                if s.tags.iter().any(|t| t == tag_title)
                    && let Ok(mut n) = self.note_store.get_note(&s.object_id)
                {
                    n.tags.retain(|t| t != tag_title);
                    let is_synced = n.remote_object_id.is_some() || !n.object_id.is_local();
                    let _ = self.note_store.save_note(&n, !is_synced);
                }
            }
        }
        let uid = self.server_info.as_ref().map(|s| s.uid).unwrap_or(1024);
        let _ = self.note_store.delete_tag(&format!("{tag_title}@{uid}"));
        self.enqueue_sync_action(
            SyncActionKind::DeleteTag,
            ObjectId::from(format!("{tag_title}@{uid}")),
            serde_json::json!({}),
        );
        if self.nav == SidebarNav::Tag(tag_title.to_owned()) {
            self.nav = SidebarNav::AllNotes;
        }
        if self.collapsed_tags.remove(tag_title) {
            self.persist_ui_geometry();
        }
        self.refresh_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ds_storage::SqliteNoteStore;
    use ds_types::NoteStore;
    use ds_types::models::{Notebook, OwnerInfo, PermissionLevel};

    fn test_state_sqlite() -> (AppState, std::sync::Arc<SqliteNoteStore>) {
        let mut s = AppState::with_demo_store();
        let db = std::sync::Arc::new(SqliteNoteStore::open_in_memory().unwrap());
        s.note_store = db.clone();
        s.sqlite_store = Some(db.clone());
        (s, db)
    }

    #[test]
    fn preset_archive_stack_and_tag_enqueue_dedicated_sync_actions() {
        let (mut s, db) = test_state_sqlite();
        let nb = Notebook {
            object_id: ObjectId::from("nb_remote_1"),
            remote_object_id: Some(ObjectId::from("nb_remote_1")),
            title: "Work NB".into(),
            owner: OwnerInfo { uid: 1024, display_name: "scott".into() },
            acl: None,
            ver: "1".into(),
            mtime: 10,
            ctime: 10,
            preset: false,
            stack: Some("Work".into()),
            archive: false,
            perm: PermissionLevel::Rw,
            items: 0,
        };
        db.save_notebook(&nb, false).unwrap();
        s.refresh_all();

        s.set_notebook_preset(&nb.object_id);
        s.toggle_notebook_archive(&nb.object_id);
        s.rename_stack("Work", "WorkV2");
        s.delete_stack("WorkV2");
        s.rename_tag("old", "new");
        s.delete_tag("new");

        let actions: Vec<SyncActionKind> = db
            .list_pending_sync()
            .unwrap()
            .into_iter()
            .map(|i| i.action)
            .collect();
        assert_eq!(
            actions,
            vec![
                SyncActionKind::SetAsPreset,
                SyncActionKind::ArchiveNotebook,
                SyncActionKind::SetStack,
                SyncActionKind::DeleteStack,
                SyncActionKind::SetTag,
                SyncActionKind::DeleteTag,
            ]
        );
    }

    #[test]
    fn rename_and_delete_tag_updates_active_note_so_subsequent_save_does_not_resurrect_old_tag() {
        let (mut s, db) = test_state_sqlite();
        let id = s.create_new_note(false);
        s.add_tag_to_active_note("alpha");
        s.rename_tag("alpha", "beta");
        assert_eq!(s.active_note.as_ref().unwrap().tags, vec!["beta"]);

        s.set_editor_title("After Rename".to_owned());
        s.save_active_note().unwrap();
        assert_eq!(db.get_note(&id).unwrap().tags, vec!["beta"]);

        s.delete_tag("beta");
        assert!(s.active_note.as_ref().unwrap().tags.is_empty());
        s.set_editor_title("After Delete".to_owned());
        s.save_active_note().unwrap();
        assert!(db.get_note(&id).unwrap().tags.is_empty());
    }

    #[test]
    fn rename_and_delete_tag_updates_collapsed_tags_and_persists() {
        let (mut s, db) = test_state_sqlite();
        s.collapsed_tags.insert("work".to_owned());
        s.rename_tag("work", "office");
        assert!(!s.collapsed_tags.contains("work"));
        assert!(s.collapsed_tags.contains("office"));
        assert_eq!(db.load_settings().unwrap().collapsed_tags, vec!["office"]);

        s.delete_tag("office");
        assert!(!s.collapsed_tags.contains("office"));
        assert!(db.load_settings().unwrap().collapsed_tags.is_empty());
    }

    #[test]
    fn notebook_and_stack_drag_operations_update_order_sync_and_settings() {
        let (mut s, db) = test_state_sqlite();
        let mk = |id: &str, title: &str, owner: &str, stack: Option<&str>, archive: bool| -> Notebook {
            Notebook {
                object_id: ObjectId::from(id),
                remote_object_id: None,
                title: title.into(),
                owner: OwnerInfo {
                    uid: 1024,
                    display_name: owner.into(),
                },
                acl: None,
                ver: "1".into(),
                mtime: 10,
                ctime: 10,
                preset: false,
                stack: stack.map(ToOwned::to_owned),
                archive,
                perm: PermissionLevel::Rw,
                items: 0,
            }
        };
        let nb_a1 = mk("nb_a1", "Alpha 1", "scott", Some("Alpha"), false);
        let nb_a2 = mk("nb_a2", "Alpha 2", "scott", Some("Alpha"), false);
        let nb_b1 = mk("nb_b1", "Beta 1", "scott", Some("Beta"), false);
        let nb_u1 = mk("nb_u1", "Unstacked 1", "scott", None, false);
        let nb_u2 = mk("nb_u2", "Unstacked 2", "scott", None, false);
        let nb_arch = mk("nb_arch", "Archived", "scott", None, true);
        let nb_other = mk("nb_other", "Joined", "alice", None, false);
        for nb in [&nb_a1, &nb_a2, &nb_b1, &nb_u1, &nb_u2, &nb_arch, &nb_other] {
            db.save_notebook(nb, false).unwrap();
        }
        s.refresh_all();

        // Self-drop, archived, and non-owned notebooks are rejected.
        assert!(!s.move_notebook_by_drag(
            &nb_a1.object_id,
            NotebookDropTarget::RelativeToNotebook {
                target_id: nb_a1.object_id.clone(),
                place_after: true,
            },
        ).changed);
        assert!(!s.move_notebook_by_drag(&nb_arch.object_id, NotebookDropTarget::ToUnstackedTop).changed);
        assert!(!s.move_notebook_by_drag(&nb_other.object_id, NotebookDropTarget::ToUnstackedTop).changed);

        // Reorder within the same stack: reordered_only without sync.
        let r1 = s.move_notebook_by_drag(
            &nb_a1.object_id,
            NotebookDropTarget::RelativeToNotebook {
                target_id: nb_a2.object_id.clone(),
                place_after: true,
            },
        );
        assert_eq!(
            r1,
            NotebookDragResult {
                changed: true,
                sync_needed: false,
                target_stack: Some("Alpha".to_owned()),
                unstacked: false,
                reordered_only: true,
            }
        );
        assert!(db.list_pending_sync().unwrap().is_empty());

        // Drag unstacked notebook into collapsed stack: expands stack, places at end, enqueues sync.
        s.collapsed_stacks.insert("Alpha".to_owned());
        let r2 = s.move_notebook_by_drag(
            &nb_u2.object_id,
            NotebookDropTarget::IntoStack("Alpha".to_owned()),
        );
        assert!(r2.changed && r2.sync_needed && !r2.reordered_only);
        assert_eq!(r2.target_stack.as_deref(), Some("Alpha"));
        assert!(!s.collapsed_stacks.contains("Alpha"));

        // Drag stacked notebook to unstacked top: clears stack, places before nb_u1, sets unstacked.
        let r3 = s.move_notebook_by_drag(&nb_a2.object_id, NotebookDropTarget::ToUnstackedTop);
        assert_eq!(
            r3,
            NotebookDragResult {
                changed: true,
                sync_needed: true,
                target_stack: None,
                unstacked: true,
                reordered_only: false,
            }
        );
        let rows = s.ensure_sidebar_tree();
        let nb_ids: Vec<&str> = rows
            .iter()
            .filter_map(|r| match r {
                crate::sidebar_tree::SidebarRow::Notebook { object_id, .. } => {
                    Some(object_id.as_str())
                }
                _ => None,
            })
            .collect();
        assert_eq!(nb_ids, vec!["nb_a1", "nb_u2", "nb_b1", "nb_a2", "nb_u1"]);

        // Reorder stacks: Beta before Alpha, then rename & delete stack keeping order/collapsed consistent.
        assert!(!s.reorder_stack_by_drag("Alpha", "Alpha", false));
        assert!(!s.reorder_stack_by_drag("Missing", "Alpha", false));
        assert!(s.reorder_stack_by_drag("Beta", "Alpha", false));
        assert_eq!(s.stack_order, vec!["Beta", "Alpha"]);

        s.collapsed_stacks.insert("Beta".to_owned());
        s.rename_stack("Beta", "BetaV2");
        assert_eq!(s.stack_order, vec!["BetaV2", "Alpha"]);
        assert!(s.collapsed_stacks.contains("BetaV2"));
        assert!(!s.collapsed_stacks.contains("Beta"));

        s.delete_stack("BetaV2");
        assert_eq!(s.stack_order, vec!["Alpha"]);
        assert!(!s.collapsed_stacks.contains("BetaV2"));
        assert_eq!(db.load_settings().unwrap().stack_order, vec!["Alpha"]);
    }
}
