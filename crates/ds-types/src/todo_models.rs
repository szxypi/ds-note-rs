//! To-do, search query, sorting, versioning, and settings domain models.

use crate::ai_models::AiSettings;
use crate::id::{ObjectId, StackId};
use serde::{Deserialize, Serialize};

/// Subtask item embedded inside a [`Todo`] (`SYNO.NoteStation.Todo` v2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subtask {
    /// Subtask identifier.
    pub id: String,
    /// Subtask title.
    pub title: String,
    /// Completion state.
    pub done: bool,
}

/// Task priority matching Note Station (`0=None, 1=Low, 2=Medium, 3=High`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
pub enum TodoPriority {
    /// No priority (`0`).
    #[default]
    None = 0,
    /// Low priority (`1`).
    Low = 1,
    /// Medium priority (`2`).
    Medium = 2,
    /// High priority (`3`).
    High = 3,
}

/// To-Do task entity (`SYNO.NoteStation.Todo`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Todo {
    /// Local or remote task identifier.
    pub object_id: ObjectId,
    /// Remote task identifier once synced.
    pub remote_object_id: Option<ObjectId>,
    /// Task title.
    pub title: String,
    /// Completion flag.
    pub done: bool,
    /// Optional due date Unix epoch seconds.
    pub due_date: Option<i64>,
    /// Priority level.
    pub priority: TodoPriority,
    /// Optional reminder offset in seconds before `due_date`.
    pub reminder_offset: Option<i64>,
    /// Optional linked note identifier.
    pub note_id: Option<ObjectId>,
    /// Highlight badge for newly added tasks.
    pub new_add: bool,
    /// Starred / pinned task flag.
    pub star: bool,
    /// Optional parent bucket/group ID.
    pub parent_id: Option<String>,
    /// Freeform remark/comment text.
    pub comment: String,
    /// Embedded subtasks list.
    pub subtasks: Vec<Subtask>,
}

/// Structured note search predicate matching `FormPanel.AdvancedSearch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SearchQuery {
    /// Full-text keyword query.
    pub keyword: String,
    /// Optional title-specific filter.
    pub title: Option<String>,
    /// Required/optional tag titles.
    pub tags: Vec<String>,
    /// When `true`, all `tags` must match (AND); otherwise any tag matches (OR).
    pub intersect_tags: bool,
    /// Restrict search to a specific notebook ID.
    pub notebook_id: Option<ObjectId>,
    /// Include archived notebooks instead of active notebooks.
    pub include_archive: bool,
    /// Include sub-tags when filtering by tag prefix.
    pub include_subtags: bool,
    /// Date filter target (`mtime` or `ctime`).
    pub date_field: Option<DateField>,
    /// Inclusive start timestamp (Unix seconds).
    pub date_from: Option<i64>,
    /// Inclusive end timestamp (Unix seconds).
    pub date_to: Option<i64>,
    /// Inclusive modified-time lower bound (Unix seconds).
    #[serde(default)]
    pub mtime_from: Option<i64>,
    /// Inclusive modified-time upper bound (Unix seconds).
    #[serde(default)]
    pub mtime_to: Option<i64>,
    /// Inclusive created-time lower bound (Unix seconds).
    #[serde(default)]
    pub ctime_from: Option<i64>,
    /// Inclusive created-time upper bound (Unix seconds).
    #[serde(default)]
    pub ctime_to: Option<i64>,
    /// Tri-state archive filter (`Some(true)` archived only, `Some(false)` active only, `None` both).
    #[serde(default)]
    pub archive_filter: Option<bool>,
    /// Restrict search to any of these notebook IDs.
    #[serde(default)]
    pub notebook_ids: Vec<ObjectId>,
    /// Restrict search to notebooks inside this stack name.
    #[serde(default)]
    pub stack: Option<String>,
    /// Filter by encrypted flag (`Some(true)` encrypted only, `Some(false)` plaintext only).
    #[serde(default)]
    pub encrypt: Option<bool>,
    /// Filter by owner username or display name.
    #[serde(default)]
    pub owner: Option<String>,
    /// Filter by recycle bin flag (`Some(true)` trashed only, `Some(false)` non-trashed).
    #[serde(default)]
    pub recycle: Option<bool>,
}

/// Date field selector for search and sorting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DateField {
    /// Modified time (`mtime`).
    #[default]
    Mtime,
    /// Created time (`ctime`).
    Ctime,
}

/// Note list sort column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum NoteSortBy {
    /// Sort by note title.
    Title,
    /// Sort by creation time.
    Ctime,
    /// Sort by modification time.
    #[default]
    Mtime,
}

/// Sort direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "UPPERCASE")]
pub enum SortDirection {
    /// Ascending order.
    Asc,
    /// Descending order.
    #[default]
    Desc,
}

/// Historical snapshot metadata for a note (`SYNO.NoteStation.Note.Version`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteVersion {
    /// Version entry ID (DSM may return either an integer row ID or string).
    #[serde(default, deserialize_with = "crate::serde_helpers::deserialize_string_or_number")]
    pub id: String,
    /// Author username.
    #[serde(default, deserialize_with = "crate::serde_helpers::deserialize_string_or_number")]
    pub author: String,
    /// Version hash/identifier used by `get` (`ver`) and `restore`.
    #[serde(default, deserialize_with = "crate::serde_helpers::deserialize_string_or_number")]
    pub version: String,
    /// Snapshot timestamp (Unix epoch seconds).
    #[serde(default, deserialize_with = "crate::serde_helpers::deserialize_i64_flexible")]
    pub mtime: i64,
    /// Optional commit message (deserializes from string, JSON object, or null).
    #[serde(default, deserialize_with = "crate::serde_helpers::deserialize_opt_string_or_json")]
    pub commit_msg: Option<String>,
    /// Previous version identifier.
    #[serde(default, deserialize_with = "crate::serde_helpers::deserialize_opt_string_or_number")]
    pub last_version: Option<String>,
}

/// Locally persisted pre-edit snapshot of a note stored in SQLite (`note_local_version`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalNoteVersion {
    /// Auto-increment SQLite snapshot ID.
    pub id: i64,
    /// Owning note object ID (remapped automatically when local IDs are assigned remote IDs).
    pub note_object_id: crate::id::ObjectId,
    /// Note title at the time of snapshot.
    pub title: String,
    /// Raw note body HTML (or CryptoJS `U2FsdGVkX1...` ciphertext if `encrypt == true`).
    pub content: String,
    /// Plain-text preview snippet (empty for encrypted notes).
    pub brief: String,
    /// Author display name at the time of snapshot.
    pub author: String,
    /// Client device label that created/owned the snapshot.
    pub device: String,
    /// Snapshot modified timestamp (Unix epoch seconds).
    pub mtime: i64,
    /// Whether `content` is AES-256-CBC encrypted ciphertext.
    pub encrypt: bool,
}

impl std::fmt::Debug for LocalNoteVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalNoteVersion")
            .field("id", &self.id)
            .field("note_object_id", &self.note_object_id)
            .field("title", &self.title)
            .field("content", &format!("<{} bytes>", self.content.len()))
            .field("brief", &self.brief)
            .field("author", &self.author)
            .field("device", &self.device)
            .field("mtime", &self.mtime)
            .field("encrypt", &self.encrypt)
            .finish()
    }
}

const fn default_sidebar_width() -> f32 {
    250.0
}

const fn default_note_list_width() -> f32 {
    320.0
}

const fn default_title_list_width() -> f32 {
    210.0
}

const fn default_sort_by() -> NoteSortBy {
    NoteSortBy::Mtime
}

const fn default_sort_dir() -> SortDirection {
    SortDirection::Desc
}

const fn default_window_width() -> f32 {
    1150.0
}

const fn default_window_height() -> f32 {
    700.0
}

const fn default_true() -> bool {
    true
}

/// Default editor presentation mode when opening a note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DefaultEditorMode {
    /// Visual rich-text block editor.
    #[default]
    RichText,
    /// Raw Markdown source editor.
    MarkdownEdit,
    /// Rendered Markdown read-only preview.
    MarkdownPreview,
    /// Side-by-side Markdown source and live preview.
    MarkdownSplit,
}

/// Persisted user settings across local shell and NAS sync preferences.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UserSetting {
    /// Default editor font size in points (`8..=36`).
    pub font_size: u8,
    /// Preferred editor font family name (e.g., `"Microsoft YaHei UI"`, `"SimSun"`, `"KaiTi"`, `"Consolas"`); `None` uses the default UI font.
    #[serde(default)]
    pub editor_font_family: Option<String>,
    /// Remove original note after encryption/decryption copy.
    pub copy_delete_orig: bool,
    /// Auto-lock decrypted encrypted notes after N minutes of inactivity (`None` = disabled).
    #[serde(default)]
    pub encrypt_auto_lock_mins: Option<u32>,
    /// Enable server-side attachment text indexing.
    pub search_attachment: bool,
    /// Show badge count for due tasks.
    pub todo_show_badge: bool,
    /// Auto-purge completed tasks after N months (`None` = disabled).
    pub todo_purge_months: Option<u8>,
    /// Default task priority.
    pub todo_priority: TodoPriority,
    /// Default reminder offset in seconds (fixing legacy `todo_reminder_offse` typo).
    pub todo_reminder_offset: Option<i64>,
    /// Close main window to system tray instead of exiting.
    pub close_to_tray: bool,
    /// Preferred UI theme (`light` or `dark`).
    pub dark_mode: bool,
    /// Persisted appearance preset ID (e.g., `"workbuddy_light"`, `"workbuddy_dark"`, `"engineering_dark"`); falls back to `dark_mode` when `None`.
    #[serde(default)]
    pub theme_id: Option<String>,
    /// Active locale code (`en`, `zh_CN`, etc.).
    pub locale: String,
    /// Active stack metadata cache if needed.
    pub default_stack: Option<StackId>,
    /// Persisted sidebar width in logical pixels.
    #[serde(default = "default_sidebar_width")]
    pub sidebar_width: f32,
    /// Whether the sidebar is collapsed.
    #[serde(default)]
    pub sidebar_collapsed: bool,
    /// Persisted note list width in logical pixels.
    #[serde(default = "default_note_list_width")]
    pub note_list_width: f32,
    /// Persisted narrow title-only list width in logical pixels.
    #[serde(default = "default_title_list_width")]
    pub title_list_width: f32,
    /// Persisted list presentation mode (`"snippet"`, `"title"`, or `"card"`).
    #[serde(default)]
    pub list_mode: Option<String>,
    /// Legacy boolean flag for card mode compatibility.
    #[serde(default)]
    pub list_mode_card: bool,
    /// Active note list sort column.
    #[serde(default = "default_sort_by")]
    pub sort_by: NoteSortBy,
    /// Active note list sort direction.
    #[serde(default = "default_sort_dir")]
    pub sort_dir: SortDirection,
    /// Collapsed sidebar stack names.
    #[serde(default)]
    pub collapsed_stacks: Vec<String>,
    /// Whether the sidebar Tags section is collapsed.
    #[serde(default)]
    pub tags_section_collapsed: bool,
    /// Collapsed nested sidebar tag paths (parent prefixes such as `"work"` or `"work/proj"`).
    #[serde(default)]
    pub collapsed_tags: Vec<String>,
    /// Expanded sidebar section identifiers.
    #[serde(default)]
    pub expanded_sections: Vec<String>,
    /// Persisted main window width in logical pixels.
    #[serde(default = "default_window_width")]
    pub window_width: f32,
    /// Persisted main window height in logical pixels.
    #[serde(default = "default_window_height")]
    pub window_height: f32,
    /// Whether the welcome notice has been dismissed.
    #[serde(default)]
    pub welcome_seen: bool,
    /// Admin share mode setting if configured.
    #[serde(default)]
    pub share_mode: Option<String>,
    /// Default editor mode when opening a note.
    #[serde(default)]
    pub default_editor_mode: DefaultEditorMode,
    /// Enable Focus Mode dimming outside the active Markdown paragraph.
    #[serde(default)]
    pub md_focus_mode: bool,
    /// Enable Markdown bracket/quote auto-pairing.
    #[serde(default = "default_true")]
    pub md_auto_pair: bool,
    /// Persisted custom sidebar notebook order (active notebook IDs).
    #[serde(default)]
    pub notebook_order: Vec<ObjectId>,
    /// Persisted custom sidebar stack order (stack names).
    #[serde(default)]
    pub stack_order: Vec<String>,
    /// Persisted AI provider profiles, prompt templates, and privacy exclusions (never API keys).
    #[serde(default)]
    pub ai: AiSettings,
}

impl Default for UserSetting {
    fn default() -> Self {
        Self {
            font_size: 16,
            editor_font_family: None,
            copy_delete_orig: false,
            encrypt_auto_lock_mins: None,
            search_attachment: true,
            todo_show_badge: true,
            todo_purge_months: None,
            todo_priority: TodoPriority::None,
            todo_reminder_offset: None,
            close_to_tray: true,
            dark_mode: false,
            theme_id: None,
            locale: "zh_CN".to_owned(),
            default_stack: None,
            sidebar_width: default_sidebar_width(),
            sidebar_collapsed: false,
            note_list_width: default_note_list_width(),
            title_list_width: default_title_list_width(),
            list_mode: None,
            list_mode_card: false,
            sort_by: default_sort_by(),
            sort_dir: default_sort_dir(),
            collapsed_stacks: Vec::new(),
            tags_section_collapsed: false,
            collapsed_tags: Vec::new(),
            expanded_sections: Vec::new(),
            window_width: default_window_width(),
            window_height: default_window_height(),
            welcome_seen: false,
            share_mode: None,
            default_editor_mode: DefaultEditorMode::RichText,
            md_focus_mode: false,
            md_auto_pair: true,
            notebook_order: Vec::new(),
            stack_order: Vec::new(),
            ai: AiSettings::default(),
        }
    }
}

impl UserSetting {
    /// Clamps numeric UI, auto-lock, and layout bounds to sane ranges after deserialization.
    pub fn sanitize(&mut self) {
        self.font_size = self.font_size.clamp(8, 36);
        self.encrypt_auto_lock_mins = self.encrypt_auto_lock_mins.filter(|&m| m > 0).map(|m| m.min(1440));
        self.todo_purge_months = self.todo_purge_months.filter(|&m| m > 0).map(|m| m.min(120));
        self.sidebar_width = if self.sidebar_width.is_finite() {
            self.sidebar_width.clamp(160.0, 520.0)
        } else {
            default_sidebar_width()
        };
        self.note_list_width = if self.note_list_width.is_finite() {
            self.note_list_width.clamp(200.0, 680.0)
        } else {
            default_note_list_width()
        };
        self.title_list_width = if self.title_list_width.is_finite() {
            self.title_list_width.clamp(160.0, 420.0)
        } else {
            default_title_list_width()
        };
        self.list_mode = self
            .list_mode
            .take()
            .filter(|mode| matches!(mode.as_str(), "snippet" | "title" | "card"));
        self.window_width = if self.window_width.is_finite() {
            self.window_width.clamp(640.0, 7680.0)
        } else {
            default_window_width()
        };
        self.window_height = if self.window_height.is_finite() {
            self.window_height.clamp(480.0, 4320.0)
        } else {
            default_window_height()
        };
        let mut seen_notebooks = std::collections::HashSet::with_capacity(self.notebook_order.len());
        self.notebook_order
            .retain(|id| !id.as_str().trim().is_empty() && seen_notebooks.insert(id.clone()));
        let mut seen_stacks = std::collections::HashSet::with_capacity(self.stack_order.len());
        self.stack_order
            .retain(|name| !name.trim().is_empty() && seen_stacks.insert(name.clone()));
        let mut seen_tags = std::collections::HashSet::with_capacity(self.collapsed_tags.len());
        self.collapsed_tags
            .retain(|path| !path.trim().is_empty() && seen_tags.insert(path.clone()));
        self.ai.sanitize();
    }
}

#[cfg(test)]
mod tests {
    use super::{DefaultEditorMode, UserSetting};

    #[test]
    fn default_user_setting_uses_zh_cn_and_none_theme_id() {
        let setting = UserSetting::default();
        assert_eq!(setting.locale, "zh_CN");
        assert_eq!(setting.theme_id, None);
    }

    #[test]
    fn legacy_user_setting_json_without_theme_id_deserializes_to_none() {
        let legacy_json = r#"{
            "font_size": 14,
            "copy_delete_orig": false,
            "search_attachment": true,
            "todo_show_badge": true,
            "todo_purge_months": null,
            "todo_priority": "None",
            "todo_reminder_offset": null,
            "close_to_tray": true,
            "dark_mode": true,
            "locale": "zh_CN",
            "default_stack": null
        }"#;
        let parsed: UserSetting = serde_json::from_str(legacy_json).expect("deserialize legacy JSON");
        assert_eq!(parsed.theme_id, None);
        assert!(parsed.dark_mode);
        assert_eq!(parsed.locale, "zh_CN");
    }

    #[test]
    fn user_setting_theme_id_round_trip() {
        let original = UserSetting {
            theme_id: Some("engineering_dark".to_owned()),
            ..UserSetting::default()
        };
        let json = serde_json::to_string(&original).expect("serialize UserSetting");
        let restored: UserSetting = serde_json::from_str(&json).expect("deserialize UserSetting");
        assert_eq!(restored, original);
    }

    #[test]
    fn default_user_setting_uses_font_size_16_and_none_editor_font_family() {
        let setting = UserSetting::default();
        assert_eq!(setting.font_size, 16);
        assert!(setting.editor_font_family.is_none());
        assert_eq!(setting.locale, "zh_CN");
        assert_eq!(setting.theme_id, None);
    }

    #[test]
    fn legacy_user_setting_json_without_editor_font_family_deserializes_to_none() {
        let legacy_json = r#"{
            "font_size": 14,
            "copy_delete_orig": false,
            "search_attachment": true,
            "todo_show_badge": true,
            "todo_purge_months": null,
            "todo_priority": "None",
            "todo_reminder_offset": null,
            "close_to_tray": true,
            "dark_mode": false,
            "locale": "zh_CN",
            "default_stack": null
        }"#;
        let parsed: UserSetting = serde_json::from_str(legacy_json).expect("deserialize legacy JSON");
        assert!(parsed.editor_font_family.is_none());
        assert_eq!(parsed.font_size, 14);
    }

    #[test]
    fn user_setting_editor_font_family_round_trip() {
        let original = UserSetting {
            editor_font_family: Some("SimSun".to_owned()),
            ..UserSetting::default()
        };
        let json = serde_json::to_string(&original).expect("serialize UserSetting");
        let restored: UserSetting = serde_json::from_str(&json).expect("deserialize UserSetting");
        assert_eq!(restored, original);
        assert_eq!(restored.editor_font_family.as_deref(), Some("SimSun"));
    }

    #[test]
    fn legacy_json_without_md_fields_uses_defaults() {
        let legacy = r#"{"font_size":15,"copy_delete_orig":false,"search_attachment":true,"todo_show_badge":true,"todo_purge_months":null,"todo_priority":"None","todo_reminder_offset":null,"close_to_tray":true,"dark_mode":false,"locale":"zh_CN","default_stack":null}"#;
        let parsed: UserSetting = serde_json::from_str(legacy).expect("deserialize legacy JSON");
        assert_eq!(parsed.default_editor_mode, DefaultEditorMode::RichText);
        assert!(!parsed.md_focus_mode);
        assert!(parsed.md_auto_pair);
        assert!(!parsed.tags_section_collapsed);
        assert!(parsed.collapsed_tags.is_empty());
    }

    #[test]
    fn tag_collapse_settings_round_trip_and_sanitize() {
        let mut original = UserSetting {
            tags_section_collapsed: true,
            collapsed_tags: vec![
                "work".to_owned(),
                "  ".to_owned(),
                "work".to_owned(),
                "work/q1".to_owned(),
            ],
            ..UserSetting::default()
        };
        original.sanitize();
        assert_eq!(original.collapsed_tags, vec!["work", "work/q1"]);
        let json = serde_json::to_string(&original).expect("serialize UserSetting");
        let restored: UserSetting = serde_json::from_str(&json).expect("deserialize UserSetting");
        assert!(restored.tags_section_collapsed);
        assert_eq!(restored.collapsed_tags, vec!["work", "work/q1"]);
    }

    #[test]
    fn default_editor_mode_variants_round_trip() {
        for mode in [
            DefaultEditorMode::RichText,
            DefaultEditorMode::MarkdownEdit,
            DefaultEditorMode::MarkdownPreview,
            DefaultEditorMode::MarkdownSplit,
        ] {
            let original = UserSetting {
                default_editor_mode: mode,
                md_focus_mode: true,
                md_auto_pair: false,
                ..UserSetting::default()
            };
            let json = serde_json::to_string(&original).expect("serialize UserSetting");
            let restored: UserSetting = serde_json::from_str(&json).expect("deserialize UserSetting");
            assert_eq!(restored, original);
        }
    }

    #[test]
    fn encrypt_auto_lock_mins_defaults_and_round_trips() {
        let def = UserSetting::default();
        assert_eq!(def.encrypt_auto_lock_mins, None);

        let legacy_json = r#"{"font_size":16,"copy_delete_orig":false,"search_attachment":true,"todo_show_badge":true,"todo_purge_months":null,"todo_priority":"None","todo_reminder_offset":null,"close_to_tray":true,"dark_mode":false,"locale":"zh_CN","default_stack":null}"#;
        let parsed: UserSetting = serde_json::from_str(legacy_json).expect("deserialize legacy JSON");
        assert_eq!(parsed.encrypt_auto_lock_mins, None);

        let original = UserSetting {
            encrypt_auto_lock_mins: Some(15),
            ..UserSetting::default()
        };
        let json = serde_json::to_string(&original).expect("serialize UserSetting");
        let restored: UserSetting = serde_json::from_str(&json).expect("deserialize UserSetting");
        assert_eq!(restored.encrypt_auto_lock_mins, Some(15));
        assert_eq!(restored, original);
    }

    #[test]
    fn sidebar_order_fields_default_round_trip_and_sanitize_deduplicates_preserving_order() {
        let def = UserSetting::default();
        assert!(def.notebook_order.is_empty());
        assert!(def.stack_order.is_empty());

        let legacy_json = r#"{"font_size":16,"copy_delete_orig":false,"search_attachment":true,"todo_show_badge":true,"todo_purge_months":null,"todo_priority":"None","todo_reminder_offset":null,"close_to_tray":true,"dark_mode":false,"locale":"zh_CN","default_stack":null}"#;
        let parsed: UserSetting = serde_json::from_str(legacy_json).expect("deserialize legacy JSON");
        assert!(parsed.notebook_order.is_empty());
        assert!(parsed.stack_order.is_empty());

        let mut original = UserSetting {
            notebook_order: vec![
                super::ObjectId::from("nb_b"),
                super::ObjectId::from("nb_a"),
                super::ObjectId::from("nb_b"),
                super::ObjectId::from("   "),
                super::ObjectId::from("nb_c"),
            ],
            stack_order: vec![
                "Work".to_owned(),
                "Personal".to_owned(),
                "Work".to_owned(),
                "  ".to_owned(),
                "Archive".to_owned(),
            ],
            ..UserSetting::default()
        };
        let json = serde_json::to_string(&original).expect("serialize UserSetting");
        let mut restored: UserSetting = serde_json::from_str(&json).expect("deserialize UserSetting");
        assert_eq!(restored, original);

        original.sanitize();
        restored.sanitize();
        assert_eq!(
            restored.notebook_order,
            vec![
                super::ObjectId::from("nb_b"),
                super::ObjectId::from("nb_a"),
                super::ObjectId::from("nb_c"),
            ]
        );
        assert_eq!(
            restored.stack_order,
            vec!["Work".to_owned(), "Personal".to_owned(), "Archive".to_owned()]
        );
    }

    #[test]
    fn list_mode_and_title_width_default_round_trip_and_sanitize() {
        let def = UserSetting::default();
        assert_eq!(def.title_list_width, 210.0);
        assert_eq!(def.list_mode, None);

        let legacy_json = r#"{"font_size":16,"copy_delete_orig":false,"search_attachment":true,"todo_show_badge":true,"todo_purge_months":null,"todo_priority":"None","todo_reminder_offset":null,"close_to_tray":true,"dark_mode":false,"locale":"zh_CN","default_stack":null}"#;
        let parsed: UserSetting = serde_json::from_str(legacy_json).expect("deserialize legacy JSON");
        assert_eq!(parsed.title_list_width, 210.0);
        assert_eq!(parsed.list_mode, None);

        let original = UserSetting {
            title_list_width: 192.0,
            list_mode: Some("title".to_owned()),
            ..UserSetting::default()
        };
        let json = serde_json::to_string(&original).expect("serialize UserSetting");
        let restored: UserSetting = serde_json::from_str(&json).expect("deserialize UserSetting");
        assert_eq!(restored, original);

        let mut dirty = UserSetting {
            title_list_width: f32::NAN,
            list_mode: Some("unknown".to_owned()),
            ..UserSetting::default()
        };
        dirty.sanitize();
        assert_eq!(dirty.title_list_width, 210.0);
        assert_eq!(dirty.list_mode, None);

        dirty.title_list_width = 900.0;
        dirty.list_mode = Some("card".to_owned());
        dirty.sanitize();
        assert_eq!(dirty.title_list_width, 420.0);
        assert_eq!(dirty.list_mode.as_deref(), Some("card"));
    }

    #[test]
    fn ai_settings_defaults_round_trip_and_never_serialize_api_key() {
        let legacy_json = r#"{"font_size":16,"copy_delete_orig":false,"search_attachment":true,"todo_show_badge":true,"todo_purge_months":null,"todo_priority":"None","todo_reminder_offset":null,"close_to_tray":true,"dark_mode":false,"locale":"zh_CN","default_stack":null}"#;
        let parsed: UserSetting = serde_json::from_str(legacy_json).expect("deserialize legacy JSON");
        assert!(!parsed.ai.enabled);
        assert!(!parsed.ai.local_only);
        assert!(parsed.ai.profiles.is_empty());

        let mut original = UserSetting::default();
        original.ai.enabled = true;
        original.ai.local_only = true;
        original
            .ai
            .upsert_profile(crate::ai_models::AiProviderProfile::default_ollama(), true);
        let json = serde_json::to_string(&original).expect("serialize UserSetting");
        assert!(!json.contains("api_key"));
        let mut restored: UserSetting = serde_json::from_str(&json).expect("deserialize UserSetting");
        restored.sanitize();
        assert_eq!(restored, original);
    }
}
