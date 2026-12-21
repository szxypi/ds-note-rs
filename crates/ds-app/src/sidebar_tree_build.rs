//! Level 1 grouping and Level 2 row flattening for [`crate::sidebar_tree::SidebarTreeCache`].

use crate::i18n_ui::{UiLocale, UiLocaleExt, tr};
use crate::sidebar_tree::{
    CachedNotebookItem, CachedSmartNotebookItem, CachedTagNode, SidebarGroupedData, SidebarRow,
    SidebarTreeInput,
};
use crate::state_types::SidebarNav;
use ds_types::id::ObjectId;
use gpui::SharedString;
use std::collections::{BTreeMap, HashMap, HashSet};

pub(crate) fn sort_stacks_by_order<T>(groups: &mut [(String, T)], stack_order: &[String]) {
    if stack_order.is_empty() {
        groups.sort_by(|(a, _), (b, _)| a.cmp(b));
        return;
    }
    let mut stack_rank: HashMap<&str, usize> = HashMap::with_capacity(stack_order.len());
    for (idx, name) in stack_order.iter().enumerate() {
        stack_rank.entry(name.as_str()).or_insert(idx);
    }
    groups.sort_by(|(a, _), (b, _)| {
        let ia = stack_rank.get(a.as_str()).copied().unwrap_or(usize::MAX);
        let ib = stack_rank.get(b.as_str()).copied().unwrap_or(usize::MAX);
        ia.cmp(&ib).then_with(|| a.cmp(b))
    });
}

pub(crate) fn sort_items_by_notebook_order<T>(
    items: &mut [T],
    notebook_order: &[ObjectId],
    id_fn: impl Fn(&T) -> &ObjectId,
) {
    if notebook_order.is_empty() || items.len() <= 1 {
        return;
    }
    let mut nb_rank: HashMap<&ObjectId, usize> = HashMap::with_capacity(notebook_order.len());
    for (idx, id) in notebook_order.iter().enumerate() {
        nb_rank.entry(id).or_insert(idx);
    }
    items.sort_by_key(|item| nb_rank.get(id_fn(item)).copied().unwrap_or(usize::MAX));
}

fn resolve_nb_row_title(nb: &CachedNotebookItem, locale: UiLocale) -> SharedString {
    if !nb.is_untitled {
        return nb.title.clone();
    }
    if nb.preset {
        SharedString::from(locale.pick("My Notebook", "我的记事本"))
    } else {
        SharedString::from(locale.pick("Untitled Notebook", "未命名记事本"))
    }
}

pub(crate) fn build_grouped_data(
    input: &SidebarTreeInput<'_>,
    now_epoch: i64,
) -> SidebarGroupedData {
    let mut stack_map: BTreeMap<String, Vec<CachedNotebookItem>> = BTreeMap::new();
    let est_nb = (input.notebooks.len() / 4).max(8);
    let mut unstacked = Vec::with_capacity(est_nb);
    let mut archived = Vec::with_capacity(est_nb);
    let mut joined_map: BTreeMap<String, usize> = BTreeMap::new();

    for nb in input.notebooks {
        let trimmed = nb.title.trim();
        let is_untitled = trimmed.is_empty();
        let title = SharedString::from(trimmed.to_owned());
        if nb.archive {
            archived.push(CachedNotebookItem {
                object_id: nb.object_id.clone(),
                title,
                count: SharedString::from(nb.items.to_string()),
                preset: nb.preset,
                is_untitled,
            });
        } else if nb.owner.display_name != input.current_user {
            *joined_map.entry(nb.owner.display_name.clone()).or_default() += 1;
        } else if let Some(stack) = nb
            .stack
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            stack_map
                .entry(stack.to_owned())
                .or_default()
                .push(CachedNotebookItem {
                    object_id: nb.object_id.clone(),
                    title,
                    count: SharedString::from(nb.items.to_string()),
                    preset: nb.preset,
                    is_untitled,
                });
        } else {
            unstacked.push(CachedNotebookItem {
                object_id: nb.object_id.clone(),
                title,
                count: SharedString::from(nb.items.to_string()),
                preset: nb.preset,
                is_untitled,
            });
        }
    }

    let smart_notebooks = input
        .smart_notebooks
        .iter()
        .map(|s| CachedSmartNotebookItem {
            object_id: s.object_id.clone(),
            title: SharedString::from(s.title.clone()),
        })
        .collect();

    let mut seen_paths: HashSet<&str> = HashSet::with_capacity(input.tags.len().saturating_mul(2));
    let mut parent_paths: HashSet<&str> = HashSet::with_capacity(input.tags.len());
    let mut tag_nodes = Vec::with_capacity(input.tags.len().saturating_mul(2));
    for tag in input.tags {
        let title = tag.title.as_str();
        let mut start = 0usize;
        let mut depth = 0usize;
        for slash in memchr::memchr_iter(b'/', title.as_bytes()) {
            let prefix_path = &title[..slash];
            parent_paths.insert(prefix_path);
            if seen_paths.insert(prefix_path) {
                tag_nodes.push(CachedTagNode {
                    full_path: SharedString::from(prefix_path.to_owned()),
                    label: SharedString::from(title[start..slash].to_owned()),
                    count: None,
                    indent: depth.min(3),
                    has_children: true,
                });
            }
            start = slash + 1;
            depth += 1;
        }
        if seen_paths.insert(title) {
            tag_nodes.push(CachedTagNode {
                full_path: SharedString::from(tag.title.clone()),
                label: SharedString::from(title[start..].to_owned()),
                count: Some(SharedString::from(tag.item_count.to_string())),
                indent: depth.min(3),
                has_children: false,
            });
        }
    }
    for node in &mut tag_nodes {
        if !node.has_children && parent_paths.contains(node.full_path.as_ref()) {
            node.has_children = true;
        }
    }

    let mut active_todos = 0usize;
    let mut starred_todos = 0usize;
    let mut overdue_todos = 0usize;
    for t in input.todos {
        if !t.done {
            active_todos += 1;
            if t.star {
                starred_todos += 1;
            }
            if t.due_date.is_some_and(|d| d > 0 && d < now_epoch) {
                overdue_todos += 1;
            }
        }
    }

    let mut stack_groups: Vec<(String, Vec<CachedNotebookItem>)> = stack_map.into_iter().collect();
    sort_stacks_by_order(&mut stack_groups, input.stack_order);
    for (_, items) in &mut stack_groups {
        sort_items_by_notebook_order(items, input.notebook_order, |nb| &nb.object_id);
    }
    sort_items_by_notebook_order(&mut unstacked, input.notebook_order, |nb| &nb.object_id);

    SidebarGroupedData {
        stack_groups,
        unstacked,
        archived,
        joined_by_owner: joined_map.into_iter().collect(),
        smart_notebooks,
        tag_nodes,
        total_tags: input.tags.len(),
        active_todos,
        starred_todos,
        overdue_todos,
        shortcuts_count: input.shortcuts_count,
        total_active_notes: input.total_active_notes,
        trash_notes: input.trash_notes,
    }
}

fn has_collapsed_ancestor(path: &str, collapsed_tags: &HashSet<String>) -> bool {
    if collapsed_tags.is_empty() {
        return false;
    }
    memchr::memchr_iter(b'/', path.as_bytes())
        .any(|slash| collapsed_tags.contains(&path[..slash]))
}

pub(crate) fn build_sidebar_rows(
    g: &SidebarGroupedData,
    locale: UiLocale,
    show_badge: bool,
    collapsed_stacks: &HashSet<String>,
    tags_section_collapsed: bool,
    collapsed_tags: &HashSet<String>,
) -> Vec<SidebarRow> {
    let stack_rows: usize = g
        .stack_groups
        .iter()
        .map(|(name, nbs)| 1 + if collapsed_stacks.contains(name) { 0 } else { nbs.len() })
        .sum();
    let tag_rows_cap = if tags_section_collapsed {
        0
    } else {
        g.tag_nodes.len()
    };
    let exact_cap = 9
        + stack_rows
        + g.unstacked.len()
        + if g.smart_notebooks.is_empty() {
            0
        } else {
            1 + g.smart_notebooks.len()
        }
        + if g.archived.is_empty() {
            0
        } else {
            1 + g.archived.len()
        }
        + if g.joined_by_owner.is_empty() {
            0
        } else {
            1 + g.joined_by_owner.len()
        }
        + 1
        + tag_rows_cap
        + 1;
    let mut rows = Vec::with_capacity(exact_cap);

    let push_nav = |rows: &mut Vec<SidebarRow>,
                    id: &'static str,
                    key: &str,
                    icon_path: &'static str,
                    count: Option<SharedString>,
                    nav: SidebarNav,
                    indent: usize| {
        rows.push(SidebarRow::NavItem {
            id,
            label: SharedString::from(tr(locale, key)),
            icon_path,
            count,
            nav,
            indent,
        });
    };
    let push_hdr = |rows: &mut Vec<SidebarRow>, id: &'static str, key: &str| {
        rows.push(SidebarRow::SectionHeader {
            id,
            label: SharedString::from(tr(locale, key).to_uppercase()),
        });
    };

    push_nav(
        &mut rows,
        "nav-favorites",
        "favorites",
        "icons/star.svg",
        Some(SharedString::from(g.shortcuts_count.to_string())),
        SidebarNav::Favorites,
        0,
    );
    push_hdr(&mut rows, "nav-sec-todo", "todo_list");
    push_nav(
        &mut rows,
        "nav-todo-all",
        "all_tasks",
        "icons/todo.svg",
        show_badge.then(|| SharedString::from(g.active_todos.to_string())),
        SidebarNav::TodoAll,
        0,
    );
    push_nav(
        &mut rows,
        "nav-todo-starred",
        "starred",
        "icons/star.svg",
        show_badge.then(|| SharedString::from(g.starred_todos.to_string())),
        SidebarNav::TodoStarred,
        0,
    );
    push_nav(
        &mut rows,
        "nav-todo-overdue",
        "overdue",
        "icons/todo.svg",
        show_badge.then(|| SharedString::from(g.overdue_todos.to_string())),
        SidebarNav::TodoOverdue,
        0,
    );
    push_hdr(&mut rows, "nav-sec-notes", "notes_sec");
    push_nav(
        &mut rows,
        "nav-all-notes",
        "all_notes",
        "icons/note.svg",
        Some(SharedString::from(g.total_active_notes.to_string())),
        SidebarNav::AllNotes,
        0,
    );
    push_nav(
        &mut rows,
        "nav-shared-notes",
        "shared_notes",
        "icons/share.svg",
        None,
        SidebarNav::SharedNotes,
        0,
    );
    rows.push(SidebarRow::NotebooksHeader {
        label: SharedString::from(tr(locale, "notebooks").to_uppercase()),
    });

    let mut nb_key = 0usize;
    for (stack_idx, (stack_name, nbs)) in g.stack_groups.iter().enumerate() {
        let collapsed = collapsed_stacks.contains(stack_name);
        rows.push(SidebarRow::Stack {
            stack_idx,
            name: SharedString::from(stack_name.clone()),
            count: SharedString::from(nbs.len().to_string()),
            collapsed,
        });
        if !collapsed {
            for nb in nbs {
                rows.push(SidebarRow::Notebook {
                    row_key: nb_key,
                    object_id: nb.object_id.clone(),
                    title: resolve_nb_row_title(nb, locale),
                    count: nb.count.clone(),
                    indent: 1,
                    preset: nb.preset,
                });
                nb_key += 1;
            }
        }
    }
    for nb in &g.unstacked {
        rows.push(SidebarRow::Notebook {
            row_key: nb_key,
            object_id: nb.object_id.clone(),
            title: resolve_nb_row_title(nb, locale),
            count: nb.count.clone(),
            indent: 0,
            preset: nb.preset,
        });
        nb_key += 1;
    }

    if !g.smart_notebooks.is_empty() {
        push_hdr(&mut rows, "nav-sec-smart", "smart_notebooks");
        for (row_key, smart) in g.smart_notebooks.iter().enumerate() {
            rows.push(SidebarRow::SmartNotebook {
                row_key,
                object_id: smart.object_id.clone(),
                title: smart.title.clone(),
            });
        }
    }
    if !g.archived.is_empty() {
        push_hdr(&mut rows, "nav-sec-archive", "archive");
        for (row_key, nb) in g.archived.iter().enumerate() {
            rows.push(SidebarRow::ArchiveNotebook {
                row_key,
                object_id: nb.object_id.clone(),
                title: resolve_nb_row_title(nb, locale),
                count: nb.count.clone(),
            });
        }
    }
    if !g.joined_by_owner.is_empty() {
        push_hdr(&mut rows, "nav-sec-joined", "joined");
        for (row_key, (owner, cnt)) in g.joined_by_owner.iter().enumerate() {
            rows.push(SidebarRow::JoinedOwner {
                row_key,
                owner: SharedString::from(owner.clone()),
                label: SharedString::from(format!("@{owner}")),
                count: SharedString::from(cnt.to_string()),
            });
        }
    }

    rows.push(SidebarRow::TagsHeader {
        label: SharedString::from(tr(locale, "tags").to_uppercase()),
        count: SharedString::from(g.total_tags.to_string()),
        collapsed: tags_section_collapsed,
    });
    if !tags_section_collapsed {
        for (idx, node) in g.tag_nodes.iter().enumerate() {
            if has_collapsed_ancestor(node.full_path.as_ref(), collapsed_tags) {
                continue;
            }
            let collapsed = node.has_children && collapsed_tags.contains(node.full_path.as_ref());
            rows.push(SidebarRow::Tag {
                row_key: idx + 1,
                full_path: node.full_path.clone(),
                label: node.label.clone(),
                count: node.count.clone(),
                indent: node.indent,
                has_children: node.has_children,
                collapsed,
            });
        }
    }
    rows.push(SidebarRow::RecycleBin {
        label: SharedString::from(tr(locale, "recycle_bin")),
        count: SharedString::from(g.trash_notes.to_string()),
    });
    rows
}
