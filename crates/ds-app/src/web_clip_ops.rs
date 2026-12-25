//! Persistence helper for saving organized web-clipped notes into `AppState`.

use crate::state::AppState;
use crate::web_clip_state::WebClipDestination;
use ds_ai::{AiOrganizedWebNote, build_web_note_markdown};
use ds_core::html_plain::extract_note_brief;
use ds_core::markdown::markdown_to_note_html;
use ds_types::id::{LocalPrefix, ObjectId};
use ds_types::models::{Note, OwnerInfo, PermissionLevel};
use std::collections::{BTreeMap, HashSet};

/// Metadata returned after persisting an organized webpage note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedWebClip {
    pub note_id: ObjectId,
    pub note_title: String,
    pub notebook_id: ObjectId,
    pub notebook_title: String,
    pub tags_count: usize,
    pub ai_used: bool,
    pub used_fallback_notebook: bool,
}

impl AppState {
    /// Returns writable non-archived notebooks eligible as AI auto-assign destinations
    /// (respecting `settings.ai.excluded_notebook_ids`).
    #[must_use]
    pub fn web_clip_auto_notebook_catalog(&self) -> Vec<(ObjectId, String)> {
        ds_ai::filter_ai_candidate_notebooks(&self.ai_notebook_catalog(), &self.settings.ai)
    }

    /// Saves an organized webpage note into either `destination` or the best matching writable
    /// non-excluded notebook, without disrupting the user's active unsaved editor state.
    ///
    /// # Errors
    /// Returns a human-readable storage error string if saving fails.
    pub fn save_organized_web_note(
        &mut self,
        organized: &AiOrganizedWebNote,
        destination: &WebClipDestination,
        auto_tag: bool,
        include_summary: bool,
    ) -> Result<SavedWebClip, String> {
        self.save_organized_web_note_inner(
            organized,
            destination,
            auto_tag,
            include_summary,
            true,
        )
    }

    fn save_organized_web_note_inner(
        &mut self,
        organized: &AiOrganizedWebNote,
        destination: &WebClipDestination,
        auto_tag: bool,
        include_summary: bool,
        refresh_sidebar: bool,
    ) -> Result<SavedWebClip, String> {
        let (dest_nb_id, used_fallback_notebook) =
            self.resolve_web_clip_notebook(destination, organized.suggested_notebook_id.as_ref())?;

        let notebook_title = self
            .notebooks
            .iter()
            .find(|nb| nb.object_id == dest_nb_id)
            .map_or_else(|| dest_nb_id.to_string(), |nb| self.notebook_display_title(nb));

        let mut render_note = organized.clone();
        if !include_summary {
            render_note.summary.clear();
            render_note.key_points.clear();
        }
        let fetched_date = chrono::Local::now().format("%Y-%m-%d").to_string();
        let md = build_web_note_markdown(&render_note, self.locale, &fetched_date);
        let html = markdown_to_note_html(&md);
        let brief = extract_note_brief(&html, false);

        let mut tags = Vec::new();
        if auto_tag {
            let mut seen = HashSet::new();
            for raw in organized.existing_tags.iter().chain(&organized.new_tags) {
                let t = raw.trim().trim_start_matches('#').trim();
                if !t.is_empty() && seen.insert(t.to_lowercase()) {
                    tags.push(t.to_owned());
                }
            }
        }
        let tags_count = tags.len();

        let title = {
            let t = organized.title.trim();
            if t.is_empty() {
                "Web Clip".to_owned()
            } else {
                t.chars().take(120).collect()
            }
        };

        let now = chrono::Utc::now().timestamp();
        let note_id = ObjectId::mint_local(LocalPrefix::Note);
        let note = Note {
            object_id: note_id.clone(),
            remote_object_id: None,
            parent_id: dest_nb_id.clone(),
            title: title.clone(),
            brief,
            content: html,
            thumb: None,
            thumb_path: None,
            thumb_url: None,
            source_url: Some(organized.source_url.clone()),
            latitude: None,
            longitude: None,
            location: None,
            owner: OwnerInfo {
                uid: self.server_info.as_ref().map_or(1024, |s| s.uid),
                display_name: self
                    .server_info
                    .as_ref()
                    .map_or_else(|| "scott".to_owned(), |s| s.username.clone()),
            },
            commit_msg: None,
            acl: None,
            perm: PermissionLevel::Rw,
            ver: "1".to_owned(),
            mtime: now,
            ctime: now,
            recycle: false,
            encrypt: false,
            token: None,
            individual_joined: false,
            individual_shared: false,
            archive: false,
            empty: false,
            tags,
            attachments: BTreeMap::new(),
        };

        self.note_store
            .save_note(&note, true)
            .map_err(|e| e.to_string())?;
        if self.sqlite_store.is_none() {
            let _ = self
                .blob_store
                .put_note_content(&note_id, note.content.as_bytes());
        }
        if refresh_sidebar {
            self.refresh_all();
            self.refresh_pending_sync_count();
        }

        Ok(SavedWebClip {
            note_id,
            note_title: title,
            notebook_id: dest_nb_id,
            notebook_title,
            tags_count,
            ai_used: organized.ai_used,
            used_fallback_notebook,
        })
    }

    pub(crate) fn save_organized_web_note_deferred(
        &mut self,
        organized: &AiOrganizedWebNote,
        destination: &WebClipDestination,
        auto_tag: bool,
        include_summary: bool,
    ) -> Result<SavedWebClip, String> {
        self.save_organized_web_note_inner(
            organized,
            destination,
            auto_tag,
            include_summary,
            false,
        )
    }

    fn resolve_web_clip_notebook(
        &self,
        destination: &WebClipDestination,
        suggested: Option<&ObjectId>,
    ) -> Result<(ObjectId, bool), String> {
        let is_writable = |id: &ObjectId| {
            self.notebooks
                .iter()
                .any(|nb| &nb.object_id == id && !nb.archive && nb.perm == PermissionLevel::Rw)
        };
        let is_excluded = |id: &ObjectId| {
            self.settings
                .ai
                .excluded_notebook_ids
                .iter()
                .any(|ex| ex == id)
        };
        let pick_fallback = |exclude_listed: bool| {
            let eligible = |nb: &ds_types::models::Notebook| {
                !nb.archive
                    && nb.perm == PermissionLevel::Rw
                    && (!exclude_listed || !is_excluded(&nb.object_id))
            };
            self.notebooks
                .iter()
                .find(|nb| nb.preset && eligible(nb))
                .or_else(|| self.notebooks.iter().find(|nb| eligible(nb)))
                .map(|nb| nb.object_id.clone())
        };

        match destination {
            WebClipDestination::Notebook(id) if is_writable(id) => Ok((id.clone(), false)),
            WebClipDestination::Notebook(_) => {
                let chosen = pick_fallback(true)
                    .or_else(|| pick_fallback(false))
                    .ok_or_else(|| "no writable notebook available for web clip destination".to_owned())?;
                Ok((chosen, true))
            }
            WebClipDestination::AutoAssign => {
                if let Some(id) = suggested
                    && is_writable(id)
                    && !is_excluded(id)
                {
                    Ok((id.clone(), false))
                } else {
                    let chosen = pick_fallback(true).ok_or_else(|| {
                        "no writable non-excluded notebook available for web clip auto-assignment"
                            .to_owned()
                    })?;
                    Ok((chosen, true))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AppState;
    use ds_types::models::Notebook;

    fn sample_organized(suggested: Option<&str>) -> AiOrganizedWebNote {
        AiOrganizedWebNote {
            source_url: "https://example.com/post".to_owned(),
            title: "Organized Post".to_owned(),
            summary: "Short summary.".to_owned(),
            key_points: vec!["Point A".to_owned(), "Point B".to_owned()],
            markdown: "## Section\n\nBody text.".to_owned(),
            existing_tags: vec!["tech".to_owned()],
            new_tags: vec!["web".to_owned(), "Tech".to_owned()],
            suggested_notebook_id: suggested.map(ObjectId::from),
            suggested_notebook_title: None,
            rationale: "Fits tech".to_owned(),
            ai_used: true,
            truncated: false,
            site_name: Some("Example".to_owned()),
            author: None,
            published_at: None,
        }
    }

    #[test]
    fn saves_web_note_with_fixed_and_auto_assigned_notebooks_without_dirtying_active_editor() {
        let mut state = AppState::with_demo_store();
        let nb_target_id = ObjectId::mint_local(LocalPrefix::Notebook);
        let nb_excluded_id = ObjectId::mint_local(LocalPrefix::Notebook);
        let nb_target = Notebook {
            object_id: nb_target_id.clone(),
            remote_object_id: None,
            title: "Tech Reading".to_owned(),
            owner: OwnerInfo::default(),
            acl: None,
            ver: "1".to_owned(),
            mtime: 1,
            ctime: 1,
            preset: false,
            stack: None,
            archive: false,
            perm: PermissionLevel::Rw,
            items: 0,
        };
        let nb_excluded = Notebook {
            object_id: nb_excluded_id.clone(),
            title: "Private".to_owned(),
            ..nb_target.clone()
        };
        state.note_store.save_notebook(&nb_target, false).unwrap();
        state.note_store.save_notebook(&nb_excluded, false).unwrap();
        state.refresh_all();
        state.ai_update_settings(|ai| ai.excluded_notebook_ids = vec![nb_excluded_id.clone()]);

        // Active unsaved note stays untouched.
        state.create_new_note(false);
        state.editor_title = "My Unsaved Draft".to_owned();
        state.mark_editor_dirty();
        let active_id = state.active_note.as_ref().unwrap().object_id.clone();

        // Auto-assign lands in suggested writable notebook.
        let saved_auto = state
            .save_organized_web_note(
                &sample_organized(Some(nb_target_id.as_str())),
                &WebClipDestination::AutoAssign,
                true,
                true,
            )
            .expect("auto save");
        assert_eq!(saved_auto.notebook_id, nb_target_id);
        assert!(!saved_auto.used_fallback_notebook);
        assert_eq!(saved_auto.tags_count, 2); // deduplicated "tech"/"Tech"
        let stored = state.note_store.get_note(&saved_auto.note_id).unwrap();
        assert_eq!(stored.source_url.as_deref(), Some("https://example.com/post"));
        assert!(stored.content.contains("Body text."));
        assert!(stored.content.contains("Point A"));

        // Auto-assign refuses excluded notebook and falls back to default.
        let saved_fallback = state
            .save_organized_web_note(
                &sample_organized(Some(nb_excluded_id.as_str())),
                &WebClipDestination::AutoAssign,
                false,
                false,
            )
            .expect("fallback save");
        assert!(saved_fallback.used_fallback_notebook);
        assert_ne!(saved_fallback.notebook_id, nb_excluded_id);
        assert_eq!(saved_fallback.tags_count, 0);
        let stored_fb = state.note_store.get_note(&saved_fallback.note_id).unwrap();
        assert!(!stored_fb.content.contains("Short summary."));

        // Explicit fixed destination works even when different from AI suggestion.
        let saved_fixed = state
            .save_organized_web_note(
                &sample_organized(Some(nb_target_id.as_str())),
                &WebClipDestination::Notebook(nb_excluded_id.clone()),
                true,
                true,
            )
            .expect("fixed save");
        assert_eq!(saved_fixed.notebook_id, nb_excluded_id);
        assert!(!saved_fixed.used_fallback_notebook);

        // Active unsaved editor was not clobbered.
        assert_eq!(state.active_note.as_ref().unwrap().object_id, active_id);
        assert_eq!(state.editor_title, "My Unsaved Draft");
        assert!(state.editor_dirty);
    }

    fn save_test_notebook(state: &AppState, id: &str, preset: bool, perm: PermissionLevel) -> Notebook {
        let nb = Notebook {
            object_id: ObjectId::from(id),
            remote_object_id: None,
            title: id.to_owned(),
            owner: OwnerInfo::default(),
            acl: None,
            ver: "1".to_owned(),
            mtime: 1,
            ctime: 1,
            preset,
            stack: None,
            archive: false,
            perm,
            items: 0,
        };
        state.note_store.save_notebook(&nb, false).unwrap();
        nb
    }

    #[test]
    fn auto_assign_fallback_skips_excluded_and_readonly_default_notebooks() {
        let mut state = AppState::with_demo_store();
        for existing in state.note_store.list_notebooks().unwrap_or_default() {
            let _ = state.note_store.delete_notebook(&existing.object_id, false);
        }
        save_test_notebook(&state, "nb_preset_fallback", true, PermissionLevel::Rw);
        save_test_notebook(&state, "nb_other_writable", false, PermissionLevel::Rw);
        state.refresh_all();
        let preset_id = ObjectId::from("nb_preset_fallback");
        let other_id = ObjectId::from("nb_other_writable");

        // Case 1: preset default notebook is on the AI exclusion list -> fallback must use nb_other.
        state.ai_update_settings(|ai| ai.excluded_notebook_ids = vec![preset_id.clone()]);
        let saved = state
            .save_organized_web_note(&sample_organized(None), &WebClipDestination::AutoAssign, false, false)
            .expect("fallback save with non-excluded notebook available");
        assert_eq!(saved.notebook_id, other_id, "fallback must not land in excluded preset notebook");
        assert!(saved.used_fallback_notebook);

        // Case 2: preset default notebook is read-only -> fallback must use writable nb_other.
        state.ai_update_settings(|ai| ai.excluded_notebook_ids.clear());
        save_test_notebook(&state, "nb_preset_fallback", true, PermissionLevel::Ro);
        state.refresh_all();
        let saved_ro = state
            .save_organized_web_note(&sample_organized(None), &WebClipDestination::AutoAssign, false, false)
            .expect("fallback save with writable notebook available");
        assert_eq!(saved_ro.notebook_id, other_id, "fallback must not land in read-only default notebook");
    }

    #[test]
    fn web_clip_fallback_errors_when_no_writable_notebook_instead_of_synthetic_id() {
        let mut state = AppState::with_demo_store();
        state.notebooks.clear();
        let res = state.save_organized_web_note(
            &sample_organized(None),
            &WebClipDestination::AutoAssign,
            false,
            false,
        );
        assert!(res.is_err(), "expected Err when no writable notebook exists, got {res:?}");
    }

    #[test]
    fn deferred_web_clip_save_persists_without_immediate_full_sidebar_reload() {
        let mut state = AppState::with_demo_store();
        let target = state.notebooks.iter().find(|n| !n.archive && n.perm == PermissionLevel::Rw).expect("writable nb").object_id.clone();
        state.refresh_all();
        let before_len = state.notebooks.len();
        assert!(before_len > 0);
        let original_title = state
            .notebooks
            .iter()
            .find(|n| n.object_id == target)
            .map(|n| n.title.clone())
            .expect("target in state.notebooks");
        // Sentinel: dirty in-memory title only. An immediate refresh_all() overwrites it from store.
        let sentinel = "SENTINEL_UNREFRESHED_TITLE";
        if let Some(nb) = state.notebooks.iter_mut().find(|n| n.object_id == target) {
            nb.title = sentinel.to_owned();
        }

        let saved = state
            .save_organized_web_note_deferred(
                &sample_organized(None),
                &WebClipDestination::Notebook(target.clone()),
                false,
                false,
            )
            .expect("deferred save succeeds");
        assert!(state.note_store.get_note(&saved.note_id).is_ok(), "note must already be persisted");
        assert!(
            state.notebooks.iter().any(|n| n.title == sentinel),
            "deferred save must not trigger a full sidebar refresh_all per note"
        );

        state.refresh_all();
        assert_eq!(state.notebooks.len(), before_len, "explicit refresh reloads sidebar");
        assert!(state.notebooks.iter().all(|n| n.title != sentinel), "refresh clears sentinel");
        assert_eq!(state.notebooks.iter().find(|n| n.object_id == target).unwrap().title, original_title);
        assert_eq!(state.note_store.get_note(&saved.note_id).unwrap().parent_id, target);
    }
}
