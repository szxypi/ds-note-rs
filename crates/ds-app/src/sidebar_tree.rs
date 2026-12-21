//! Two-level virtualized sidebar tree model and cache (`SidebarTreeCache`).
//!
//! Level 1 ([`SidebarGroupedData`]) pre-groups notebooks, stacks, joined owners,
//! nested `a/b/c` tags, and To-Do counters when underlying data or active user changes.
//! Level 2 (`Arc<Vec<SidebarRow>>`) flattens pre-grouped slices on stack collapse/expand,
//! locale changes, or badge visibility toggles, giving steady-state frames O(1) cost.

use crate::i18n_ui::UiLocale;
use crate::sidebar_tree_build::{build_grouped_data, build_sidebar_rows};
use crate::state_types::SidebarNav;
use ds_types::id::ObjectId;
use ds_types::models::{Notebook, SmartNotebook, Tag, Todo};
use gpui::SharedString;
use std::collections::HashSet;
use std::sync::Arc;

/// Fixed logical pixel height for every row inside the sidebar `uniform_list`.
pub const SIDEBAR_ROW_HEIGHT: f32 = 38.0;

/// Flattened, allocation-free row descriptor rendered by the virtualized sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarRow {
    NavItem {
        id: &'static str,
        label: SharedString,
        icon_path: &'static str,
        count: Option<SharedString>,
        nav: SidebarNav,
        indent: usize,
    },
    SectionHeader {
        id: &'static str,
        label: SharedString,
    },
    NotebooksHeader {
        label: SharedString,
    },
    Stack {
        stack_idx: usize,
        name: SharedString,
        count: SharedString,
        collapsed: bool,
    },
    Notebook {
        row_key: usize,
        object_id: ObjectId,
        title: SharedString,
        count: SharedString,
        indent: usize,
        preset: bool,
    },
    SmartNotebook {
        row_key: usize,
        object_id: ObjectId,
        title: SharedString,
    },
    ArchiveNotebook {
        row_key: usize,
        object_id: ObjectId,
        title: SharedString,
        count: SharedString,
    },
    JoinedOwner {
        row_key: usize,
        owner: SharedString,
        label: SharedString,
        count: SharedString,
    },
    TagsHeader {
        label: SharedString,
        count: SharedString,
        collapsed: bool,
    },
    Tag {
        row_key: usize,
        full_path: SharedString,
        label: SharedString,
        count: Option<SharedString>,
        indent: usize,
        has_children: bool,
        collapsed: bool,
    },
    RecycleBin {
        label: SharedString,
        count: SharedString,
    },
}

/// Pre-formatted notebook metadata stored in Level 1 [`SidebarGroupedData`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedNotebookItem {
    pub object_id: ObjectId,
    pub title: SharedString,
    pub count: SharedString,
    pub preset: bool,
    pub(crate) is_untitled: bool,
}

/// Pre-formatted smart notebook metadata stored in Level 1 [`SidebarGroupedData`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedSmartNotebookItem {
    pub object_id: ObjectId,
    pub title: SharedString,
}

/// Pre-flattened nested tag node stored in Level 1 [`SidebarGroupedData`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedTagNode {
    pub full_path: SharedString,
    pub label: SharedString,
    pub count: Option<SharedString>,
    pub indent: usize,
    pub has_children: bool,
}

/// Level 1 grouped sidebar snapshot rebuilt only on data/user/overdue-minute changes.
#[derive(Debug, Clone, Default)]
pub struct SidebarGroupedData {
    pub stack_groups: Vec<(String, Vec<CachedNotebookItem>)>,
    pub unstacked: Vec<CachedNotebookItem>,
    pub archived: Vec<CachedNotebookItem>,
    pub joined_by_owner: Vec<(String, usize)>,
    pub smart_notebooks: Vec<CachedSmartNotebookItem>,
    pub tag_nodes: Vec<CachedTagNode>,
    pub total_tags: usize,
    pub active_todos: usize,
    pub starred_todos: usize,
    pub overdue_todos: usize,
    pub shortcuts_count: usize,
    pub total_active_notes: usize,
    pub trash_notes: usize,
}

/// Borrowed inputs passed to [`SidebarTreeCache::ensure`].
pub struct SidebarTreeInput<'a> {
    pub data_revision: u64,
    pub view_revision: u64,
    pub current_user: &'a str,
    pub locale: UiLocale,
    pub todo_show_badge: bool,
    pub notebooks: &'a [Notebook],
    pub smart_notebooks: &'a [SmartNotebook],
    pub tags: &'a [Tag],
    pub shortcuts_count: usize,
    pub todos: &'a [Todo],
    pub total_active_notes: usize,
    pub trash_notes: usize,
    pub collapsed_stacks: &'a HashSet<String>,
    pub tags_section_collapsed: bool,
    pub collapsed_tags: &'a HashSet<String>,
    pub notebook_order: &'a [ObjectId],
    pub stack_order: &'a [String],
}

/// Two-level cache for virtualized sidebar rows.
#[derive(Debug, Clone, Default)]
pub struct SidebarTreeCache {
    l1_valid: bool,
    l1_data_revision: u64,
    l1_current_user: String,
    l1_overdue_minute: i64,
    l1_notebook_order: Vec<ObjectId>,
    l1_stack_order: Vec<String>,
    l1_generation: u64,
    grouped: SidebarGroupedData,

    l2_valid: bool,
    l2_l1_generation: u64,
    l2_view_revision: u64,
    l2_locale: Option<UiLocale>,
    l2_todo_show_badge: bool,
    l2_tags_section_collapsed: bool,
    rows: Arc<Vec<SidebarRow>>,

    l1_rebuilds: u64,
    l2_rebuilds: u64,
}

impl SidebarTreeCache {
    /// Returns the cached `Arc<Vec<SidebarRow>>`, rebuilding Level 1 and/or Level 2 only if dirty.
    pub fn ensure(&mut self, input: &SidebarTreeInput<'_>) -> Arc<Vec<SidebarRow>> {
        self.ensure_at(input, chrono::Utc::now().timestamp())
    }

    /// Deterministic clock variant of [`Self::ensure`] for tests and benchmarks.
    pub fn ensure_at(
        &mut self,
        input: &SidebarTreeInput<'_>,
        now_epoch: i64,
    ) -> Arc<Vec<SidebarRow>> {
        let overdue_minute = now_epoch.div_euclid(60);
        let need_l1 = !self.l1_valid
            || self.l1_data_revision != input.data_revision
            || self.l1_current_user != input.current_user
            || self.l1_notebook_order.as_slice() != input.notebook_order
            || self.l1_stack_order.as_slice() != input.stack_order
            || (input.todo_show_badge && self.l1_overdue_minute != overdue_minute);

        if need_l1 {
            self.grouped = build_grouped_data(input, now_epoch);
            self.l1_valid = true;
            self.l1_data_revision = input.data_revision;
            self.l1_current_user.clear();
            self.l1_current_user.push_str(input.current_user);
            self.l1_overdue_minute = overdue_minute;
            self.l1_notebook_order.clear();
            self.l1_notebook_order.extend_from_slice(input.notebook_order);
            self.l1_stack_order.clear();
            self.l1_stack_order.extend_from_slice(input.stack_order);
            self.l1_generation = self.l1_generation.wrapping_add(1);
            self.l1_rebuilds += 1;
        }

        let need_l2 = !self.l2_valid
            || self.l2_l1_generation != self.l1_generation
            || self.l2_view_revision != input.view_revision
            || self.l2_locale != Some(input.locale)
            || self.l2_todo_show_badge != input.todo_show_badge
            || self.l2_tags_section_collapsed != input.tags_section_collapsed;

        if need_l2 {
            self.rows = Arc::new(build_sidebar_rows(
                &self.grouped,
                input.locale,
                input.todo_show_badge,
                input.collapsed_stacks,
                input.tags_section_collapsed,
                input.collapsed_tags,
            ));
            self.l2_valid = true;
            self.l2_l1_generation = self.l1_generation;
            self.l2_view_revision = input.view_revision;
            self.l2_locale = Some(input.locale);
            self.l2_todo_show_badge = input.todo_show_badge;
            self.l2_tags_section_collapsed = input.tags_section_collapsed;
            self.l2_rebuilds += 1;
        }

        Arc::clone(&self.rows)
    }

    /// Total number of Level 1 grouped-data rebuilds performed.
    #[must_use]
    pub const fn level1_rebuilds(&self) -> u64 {
        self.l1_rebuilds
    }

    /// Total number of Level 2 row-flattening rebuilds performed.
    #[must_use]
    pub const fn level2_rebuilds(&self) -> u64 {
        self.l2_rebuilds
    }

    /// Read-only access to the Level 1 grouped snapshot.
    #[must_use]
    pub const fn grouped(&self) -> &SidebarGroupedData {
        &self.grouped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ds_types::id::TagId;
    use ds_types::models::{OwnerInfo, PermissionLevel, TodoPriority};

    fn mk_nb(id: &str, title: &str, owner: &str, stack: Option<&str>, archive: bool, items: usize) -> Notebook {
        Notebook {
            object_id: ObjectId::from(id),
            remote_object_id: None,
            title: title.to_owned(),
            owner: OwnerInfo { uid: 1, display_name: owner.to_owned() },
            acl: None,
            ver: "1".to_owned(),
            mtime: 0,
            ctime: 0,
            preset: id == "nb_u1",
            stack: stack.map(ToOwned::to_owned),
            archive,
            perm: PermissionLevel::Rw,
            items,
        }
    }

    fn mk_tag(title: &str, count: usize) -> Tag {
        Tag {
            tag_id: TagId(format!("{title}@1")),
            category: "tag".to_owned(),
            title: title.to_owned(),
            item_count: count,
        }
    }

    fn mk_smart(id: &str, title: &str) -> SmartNotebook {
        SmartNotebook {
            object_id: ObjectId::from(id),
            remote_object_id: None,
            title: title.to_owned(),
            owner: OwnerInfo { uid: 1, display_name: "scott".to_owned() },
            acl: None,
            mtime: 0,
            ctime: 0,
            link_id: None,
            query: "{}".to_owned(),
            category: "smart".to_owned(),
            perm: PermissionLevel::Rw,
        }
    }

    fn mk_todo(id: &str, done: bool, star: bool, due_date: Option<i64>) -> Todo {
        Todo {
            object_id: ObjectId::from(id),
            remote_object_id: None,
            title: id.to_owned(),
            done,
            due_date,
            priority: TodoPriority::default(),
            reminder_offset: None,
            note_id: None,
            new_add: false,
            star,
            parent_id: None,
            comment: String::new(),
            subtasks: Vec::new(),
        }
    }

    #[test]
    fn builds_all_sections_nested_tags_and_incremental_cache_invalidation() {
        let notebooks = vec![
            mk_nb("nb_s1", "Alpha", "scott", Some("Work"), false, 5),
            mk_nb("nb_s2", "Beta", "scott", Some("Personal"), false, 3),
            mk_nb("nb_u1", "Inbox", "scott", None, false, 12),
            mk_nb("nb_a1", "Old", "scott", None, true, 4),
            mk_nb("nb_j1", "Shared1", "alice", None, false, 2),
            mk_nb("nb_j2", "Shared2", "alice", None, false, 1),
        ];
        let smarts = vec![mk_smart("sm_1", "Recent")];
        let tags = vec![mk_tag("a/b", 7), mk_tag("a/b/c/d/e", 9)];
        let todos = vec![
            mk_todo("t1", false, true, Some(100)),
            mk_todo("t2", false, false, Some(500)),
            mk_todo("t3", true, true, Some(100)),
        ];
        let mut collapsed = HashSet::new();
        let empty_collapsed_tags = HashSet::new();
        let mut cache = SidebarTreeCache::default();
        macro_rules! mk_input {
            ($data_rev:expr, $view_rev:expr, $locale:expr, $badge:expr, $col:expr) => {
                SidebarTreeInput {
                    data_revision: $data_rev,
                    view_revision: $view_rev,
                    current_user: "scott",
                    locale: $locale,
                    todo_show_badge: $badge,
                    notebooks: &notebooks,
                    smart_notebooks: &smarts,
                    tags: &tags,
                    shortcuts_count: 6,
                    todos: &todos,
                    total_active_notes: 42,
                    trash_notes: 3,
                    collapsed_stacks: $col,
                    tags_section_collapsed: false,
                    collapsed_tags: &empty_collapsed_tags,
                    notebook_order: &[],
                    stack_order: &[],
                }
            };
        }

        let rows = cache.ensure_at(&mk_input!(1, 0, UiLocale::En, true, &collapsed), 240);
        let hit = cache.ensure_at(&mk_input!(1, 0, UiLocale::En, true, &collapsed), 250);
        assert!(Arc::ptr_eq(&rows, &hit));
        assert_eq!((cache.level1_rebuilds(), cache.level2_rebuilds()), (1, 1));

        let tag_rows: Vec<(&str, &str, Option<&str>, usize)> = rows
            .iter()
            .filter_map(|r| match r {
                SidebarRow::Tag { full_path, label, count, indent, .. } => Some((
                    full_path.as_ref(),
                    label.as_ref(),
                    count.as_ref().map(AsRef::as_ref),
                    *indent,
                )),
                _ => None,
            })
            .collect();
        assert_eq!(
            tag_rows,
            vec![
                ("a", "a", None, 0),
                ("a/b", "b", Some("7"), 1),
                ("a/b/c", "c", None, 2),
                ("a/b/c/d", "d", None, 3),
                ("a/b/c/d/e", "e", Some("9"), 3),
            ]
        );
        assert!(rows.iter().any(|r| matches!(r, SidebarRow::JoinedOwner { owner, count, .. } if owner.as_ref() == "alice" && count.as_ref() == "2")));
        assert!(rows.iter().any(|r| matches!(r, SidebarRow::ArchiveNotebook { title, .. } if title.as_ref() == "Old")));
        assert!(rows.iter().any(|r| matches!(r, SidebarRow::SmartNotebook { title, .. } if title.as_ref() == "Recent")));
        assert!(rows.iter().any(|r| matches!(r, SidebarRow::RecycleBin { count, .. } if count.as_ref() == "3")));

        // Stack toggle -> Level 2 only.
        collapsed.insert("Work".to_owned());
        let after_col = cache.ensure_at(&mk_input!(1, 1, UiLocale::En, true, &collapsed), 255);
        assert_eq!((cache.level1_rebuilds(), cache.level2_rebuilds()), (1, 2));
        assert!(!after_col.iter().any(|r| matches!(r, SidebarRow::Notebook { title, .. } if title.as_ref() == "Alpha")));
        assert!(after_col.iter().any(|r| matches!(r, SidebarRow::Notebook { title, .. } if title.as_ref() == "Beta")));

        // Locale + badge off -> Level 2 only; minute tick with badge off -> O(1) hit.
        let zh = cache.ensure_at(&mk_input!(1, 1, UiLocale::ZhCn, false, &collapsed), 255);
        let zh_tick = cache.ensure_at(&mk_input!(1, 1, UiLocale::ZhCn, false, &collapsed), 600);
        assert!(Arc::ptr_eq(&zh, &zh_tick));
        assert_eq!((cache.level1_rebuilds(), cache.level2_rebuilds()), (1, 3));
        assert!(zh.iter().any(|r| matches!(r, SidebarRow::NavItem { id: "nav-todo-all", count: None, .. })));

        // Badge back on after minute tick -> refreshes Level 1 & Level 2.
        let badge_on = cache.ensure_at(&mk_input!(1, 1, UiLocale::ZhCn, true, &collapsed), 600);
        assert_eq!((cache.level1_rebuilds(), cache.level2_rebuilds()), (2, 4));
        assert!(badge_on.iter().any(|r| matches!(
            r,
            SidebarRow::NavItem { id: "nav-todo-overdue", count: Some(c), .. } if c.as_ref() == "2"
        )));

        // Data revision bump -> refreshes Level 1 & Level 2.
        let _ = cache.ensure_at(&mk_input!(2, 1, UiLocale::ZhCn, true, &collapsed), 600);
        assert_eq!((cache.level1_rebuilds(), cache.level2_rebuilds()), (3, 5));
    }

    #[test]
    fn empty_stack_and_blank_title_use_localized_unstacked_fallback() {
        let mut nb = mk_nb("nb_u1", "", "scott", Some("   "), false, 12);
        nb.preset = true;
        let notebooks = vec![nb];
        let mut cache = SidebarTreeCache::default();
        let collapsed = HashSet::new();
        let rows = cache.ensure_at(
            &SidebarTreeInput {
                data_revision: 1,
                view_revision: 0,
                current_user: "scott",
                locale: UiLocale::ZhCn,
                todo_show_badge: true,
                notebooks: &notebooks,
                smart_notebooks: &[],
                tags: &[],
                shortcuts_count: 0,
                todos: &[],
                total_active_notes: 12,
                trash_notes: 0,
                collapsed_stacks: &collapsed,
                tags_section_collapsed: false,
                collapsed_tags: &collapsed,
                notebook_order: &[],
                stack_order: &[],
            },
            100,
        );
        assert!(!rows.iter().any(|r| matches!(r, SidebarRow::Stack { .. })));
        assert!(rows.iter().any(|r| matches!(
            r,
            SidebarRow::Notebook { title, indent: 0, preset: true, .. } if title.as_ref() == "我的记事本"
        )));
    }

    #[test]
    fn locale_change_refreshes_blank_notebook_title_fallback_in_level1() {
        let mut nb = mk_nb("nb_u1", "", "scott", None, false, 1);
        nb.preset = true;
        let notebooks = vec![nb];
        let mut cache = SidebarTreeCache::default();
        let collapsed = HashSet::new();
        let en = cache.ensure_at(
            &SidebarTreeInput {
                data_revision: 1,
                view_revision: 0,
                current_user: "scott",
                locale: UiLocale::En,
                todo_show_badge: true,
                notebooks: &notebooks,
                smart_notebooks: &[],
                tags: &[],
                shortcuts_count: 0,
                todos: &[],
                total_active_notes: 1,
                trash_notes: 0,
                collapsed_stacks: &collapsed,
                tags_section_collapsed: false,
                collapsed_tags: &collapsed,
                notebook_order: &[],
                stack_order: &[],
            },
            100,
        );
        assert!(en.iter().any(|r| matches!(
            r,
            SidebarRow::Notebook { title, .. } if title.as_ref() == "My Notebook"
        )));

        let zh = cache.ensure_at(
            &SidebarTreeInput {
                data_revision: 1,
                view_revision: 0,
                current_user: "scott",
                locale: UiLocale::ZhCn,
                todo_show_badge: true,
                notebooks: &notebooks,
                smart_notebooks: &[],
                tags: &[],
                shortcuts_count: 0,
                todos: &[],
                total_active_notes: 1,
                trash_notes: 0,
                collapsed_stacks: &collapsed,
                tags_section_collapsed: false,
                collapsed_tags: &collapsed,
                notebook_order: &[],
                stack_order: &[],
            },
            100,
        );
        assert!(zh.iter().any(|r| matches!(
            r,
            SidebarRow::Notebook { title, .. } if title.as_ref() == "我的记事本"
        )));
    }

    #[test]
    fn custom_stack_and_notebook_orders_preserve_unlisted_fallbacks() {
        let notebooks = vec![
            mk_nb("nb_a1", "Alpha 1", "scott", Some("Alpha"), false, 1),
            mk_nb("nb_a2", "Alpha 2", "scott", Some("Alpha"), false, 1),
            mk_nb("nb_a3", "Alpha 3", "scott", Some("Alpha"), false, 1),
            mk_nb("nb_b1", "Beta 1", "scott", Some("Beta"), false, 1),
            mk_nb("nb_g1", "Gamma 1", "scott", Some("Gamma"), false, 1),
            mk_nb("nb_u1", "Unstacked 1", "scott", None, false, 1),
            mk_nb("nb_u2", "Unstacked 2", "scott", None, false, 1),
            mk_nb("nb_u3", "Unstacked 3", "scott", None, false, 1),
        ];
        let collapsed = HashSet::new();
        let stack_order = vec!["Gamma".to_owned(), "Alpha".to_owned()];
        let notebook_order = vec![
            ObjectId::from("nb_a3"),
            ObjectId::from("nb_a1"),
            ObjectId::from("nb_u2"),
        ];
        let mut cache = SidebarTreeCache::default();
        let rows = cache.ensure_at(
            &SidebarTreeInput {
                data_revision: 1,
                view_revision: 0,
                current_user: "scott",
                locale: UiLocale::En,
                todo_show_badge: false,
                notebooks: &notebooks,
                smart_notebooks: &[],
                tags: &[],
                shortcuts_count: 0,
                todos: &[],
                total_active_notes: 8,
                trash_notes: 0,
                collapsed_stacks: &collapsed,
                tags_section_collapsed: false,
                collapsed_tags: &collapsed,
                notebook_order: &notebook_order,
                stack_order: &stack_order,
            },
            100,
        );

        let stack_names: Vec<&str> = rows
            .iter()
            .filter_map(|r| match r {
                SidebarRow::Stack { name, .. } => Some(name.as_ref()),
                _ => None,
            })
            .collect();
        assert_eq!(stack_names, vec!["Gamma", "Alpha", "Beta"]);

        let nb_ids: Vec<&str> = rows
            .iter()
            .filter_map(|r| match r {
                SidebarRow::Notebook { object_id, .. } => Some(object_id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            nb_ids,
            vec![
                "nb_g1",
                "nb_a3",
                "nb_a1",
                "nb_a2",
                "nb_b1",
                "nb_u2",
                "nb_u1",
                "nb_u3",
            ]
        );
    }

    #[test]
    fn collapsing_tags_section_and_nested_parent_tags_uses_level2_only() {
        // Deliberately unsorted so parent-child detection is verified regardless of input order.
        let tags = vec![
            mk_tag("a/b/c", 3),
            mk_tag("a/x", 2),
            mk_tag("a", 5),
            mk_tag("ab/y", 1),
        ];
        let empty_stacks = HashSet::new();
        let mut collapsed_tags = HashSet::new();
        let mut cache = SidebarTreeCache::default();

        let expanded = cache.ensure_at(
            &SidebarTreeInput {
                data_revision: 1,
                view_revision: 0,
                current_user: "scott",
                locale: UiLocale::En,
                todo_show_badge: false,
                notebooks: &[],
                smart_notebooks: &[],
                tags: &tags,
                shortcuts_count: 0,
                todos: &[],
                total_active_notes: 0,
                trash_notes: 0,
                collapsed_stacks: &empty_stacks,
                tags_section_collapsed: false,
                collapsed_tags: &collapsed_tags,
                notebook_order: &[],
                stack_order: &[],
            },
            100,
        );
        assert_eq!((cache.level1_rebuilds(), cache.level2_rebuilds()), (1, 1));
        assert!(expanded.iter().any(|r| matches!(
            r,
            SidebarRow::TagsHeader { count, collapsed: false, .. } if count.as_ref() == "4"
        )));
        let node_flags: Vec<(&str, bool, bool)> = expanded
            .iter()
            .filter_map(|r| match r {
                SidebarRow::Tag { full_path, has_children, collapsed, .. } => {
                    Some((full_path.as_ref(), *has_children, *collapsed))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            node_flags,
            vec![
                ("a", true, false),
                ("a/b", true, false),
                ("a/b/c", false, false),
                ("a/x", false, false),
                ("ab", true, false),
                ("ab/y", false, false),
            ]
        );

        // Collapsing "a" hides "a/b", "a/b/c", "a/x" but keeps "a", "ab", and "ab/y".
        collapsed_tags.insert("a".to_owned());
        let nested_col = cache.ensure_at(
            &SidebarTreeInput {
                data_revision: 1,
                view_revision: 1,
                current_user: "scott",
                locale: UiLocale::En,
                todo_show_badge: false,
                notebooks: &[],
                smart_notebooks: &[],
                tags: &tags,
                shortcuts_count: 0,
                todos: &[],
                total_active_notes: 0,
                trash_notes: 0,
                collapsed_stacks: &empty_stacks,
                tags_section_collapsed: false,
                collapsed_tags: &collapsed_tags,
                notebook_order: &[],
                stack_order: &[],
            },
            100,
        );
        assert_eq!((cache.level1_rebuilds(), cache.level2_rebuilds()), (1, 2));
        let visible_paths: Vec<(&str, bool)> = nested_col
            .iter()
            .filter_map(|r| match r {
                SidebarRow::Tag { full_path, collapsed, .. } => {
                    Some((full_path.as_ref(), *collapsed))
                }
                _ => None,
            })
            .collect();
        assert_eq!(visible_paths, vec![("a", true), ("ab", false), ("ab/y", false)]);

        // Collapsing entire Tags section hides all Tag rows while keeping TagsHeader count = 4.
        let sec_col = cache.ensure_at(
            &SidebarTreeInput {
                data_revision: 1,
                view_revision: 1,
                current_user: "scott",
                locale: UiLocale::En,
                todo_show_badge: false,
                notebooks: &[],
                smart_notebooks: &[],
                tags: &tags,
                shortcuts_count: 0,
                todos: &[],
                total_active_notes: 0,
                trash_notes: 0,
                collapsed_stacks: &empty_stacks,
                tags_section_collapsed: true,
                collapsed_tags: &collapsed_tags,
                notebook_order: &[],
                stack_order: &[],
            },
            100,
        );
        assert_eq!((cache.level1_rebuilds(), cache.level2_rebuilds()), (1, 3));
        assert!(sec_col.iter().any(|r| matches!(
            r,
            SidebarRow::TagsHeader { count, collapsed: true, .. } if count.as_ref() == "4"
        )));
        assert!(!sec_col.iter().any(|r| matches!(r, SidebarRow::Tag { .. })));
    }
}
