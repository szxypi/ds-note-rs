//! Fast single-lock sidebar snapshot and covering-query helpers for [`SqliteNoteStore`].

use crate::migrations::db_err;
use crate::sqlite_mappers::{
    row_to_notebook, row_to_shortcut, row_to_smart_notebook, row_to_tag, row_to_todo,
};
use crate::sqlite_store::SqliteNoteStore;
use ds_types::{Notebook, Shortcut, SmartNotebook, StorageError, Tag, Todo};
use rusqlite::Connection;

/// Aggregated sidebar state loaded in a single SQLite connection lock.
#[derive(Debug, Clone, Default)]
pub struct SidebarSnapshot {
    /// Notebooks ordered by stack and case-insensitive title, with active note counts.
    pub notebooks: Vec<Notebook>,
    /// Smart notebooks ordered by case-insensitive title.
    pub smart_notebooks: Vec<SmartNotebook>,
    /// Tags ordered by case-insensitive title, with active note counts.
    pub tags: Vec<Tag>,
    /// Pinned sidebar shortcuts ordered by insertion order.
    pub shortcuts: Vec<Shortcut>,
    /// To-do tasks ordered by completion, star status, due date, and insertion order.
    pub todos: Vec<Todo>,
    /// Count of active (`recycle = 0`) notes.
    pub active_note_count: usize,
    /// Count of trashed (`recycle = 1`) notes.
    pub trash_note_count: usize,
}

pub(crate) fn list_notebooks_fast(conn: &Connection) -> Result<Vec<Notebook>, StorageError> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT nb.object_id, nb.remote_object_id, nb.title, nb.owner, nb.owner_name,
                    nb.acl, nb.ver, nb.mtime, nb.ctime, nb.preset, nb.stack, nb.archive,
                    nb.perm, COALESCE(nc.cnt, 0) AS item_count
             FROM notebook nb
             LEFT JOIN (
                 SELECT parent_id, COUNT(*) AS cnt
                 FROM note
                 WHERE recycle = 0
                 GROUP BY parent_id
             ) nc ON nc.parent_id = nb.object_id
             ORDER BY COALESCE(nb.stack, '') ASC, nb.title COLLATE NOCASE ASC",
        )
        .map_err(db_err)?;
    let rows = stmt.query_map([], row_to_notebook).map_err(db_err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(db_err)
}

pub(crate) fn list_smart_notebooks_fast(
    conn: &Connection,
) -> Result<Vec<SmartNotebook>, StorageError> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT object_id, remote_object_id, title, owner, owner_name, acl,
                    mtime, ctime, link_id, query, category, perm
             FROM smart_notebook
             ORDER BY title COLLATE NOCASE ASC",
        )
        .map_err(db_err)?;
    let rows = stmt.query_map([], row_to_smart_notebook).map_err(db_err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(db_err)
}

pub(crate) fn list_tags_fast(conn: &Connection) -> Result<Vec<Tag>, StorageError> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT t.tag_id, t.category, t.title, COALESCE(tc.cnt, 0) AS item_count
             FROM tag t
             LEFT JOIN (
                 SELECT m.tag_id, COUNT(*) AS cnt
                 FROM mapper_tag_note m
                 INNER JOIN note n ON n.object_id = m.note_object_id
                 WHERE n.recycle = 0
                 GROUP BY m.tag_id
             ) tc ON tc.tag_id = t.tag_id
             ORDER BY t.title COLLATE NOCASE ASC",
        )
        .map_err(db_err)?;
    let rows = stmt.query_map([], row_to_tag).map_err(db_err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(db_err)
}

pub(crate) fn list_shortcuts_fast(conn: &Connection) -> Result<Vec<Shortcut>, StorageError> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT ref_object_id, owner, owner_name, category, title
             FROM shortcut
             ORDER BY id ASC",
        )
        .map_err(db_err)?;
    let rows = stmt.query_map([], row_to_shortcut).map_err(db_err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(db_err)
}

pub(crate) fn list_todos_fast(conn: &Connection) -> Result<Vec<Todo>, StorageError> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT object_id, remote_object_id, title, done, due_date, priority,
                    reminder_offset, note_id, new_add, star, parent_id, comment, subtasks_json
             FROM todo
             ORDER BY done ASC, star DESC, COALESCE(due_date, 9223372036854775807) ASC, id ASC",
        )
        .map_err(db_err)?;
    let mut rows = stmt.query([]).map_err(db_err)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(db_err)? {
        out.push(row_to_todo(row).map_err(db_err)?);
    }
    Ok(out)
}

fn count_notes_by_recycle_conn(conn: &Connection) -> Result<(usize, usize), StorageError> {
    let mut stmt = conn
        .prepare_cached("SELECT recycle, COUNT(*) FROM note GROUP BY recycle")
        .map_err(db_err)?;
    let mut rows = stmt.query([]).map_err(db_err)?;
    let mut active = 0_usize;
    let mut trash = 0_usize;
    while let Some(row) = rows.next().map_err(db_err)? {
        let recycle: i64 = row.get(0).map_err(db_err)?;
        let count: i64 = row.get(1).map_err(db_err)?;
        let count_usize = usize::try_from(count.max(0)).unwrap_or(0);
        if recycle == 0 {
            active = active.saturating_add(count_usize);
        } else {
            trash = trash.saturating_add(count_usize);
        }
    }
    Ok((active, trash))
}

impl SqliteNoteStore {
    /// Loads notebooks, smart notebooks, tags, shortcuts, todos, and note counts under one lock.
    ///
    /// # Errors
    /// Returns [`StorageError::Database`] if locking or any SQLite query fails.
    pub fn load_sidebar_snapshot(&self) -> Result<SidebarSnapshot, StorageError> {
        let conn = self.lock_conn()?;
        let notebooks = list_notebooks_fast(&conn)?;
        let smart_notebooks = list_smart_notebooks_fast(&conn)?;
        let tags = list_tags_fast(&conn)?;
        let shortcuts = list_shortcuts_fast(&conn)?;
        let todos = list_todos_fast(&conn)?;
        let (active_note_count, trash_note_count) = count_notes_by_recycle_conn(&conn)?;
        Ok(SidebarSnapshot {
            notebooks,
            smart_notebooks,
            tags,
            shortcuts,
            todos,
            active_note_count,
            trash_note_count,
        })
    }

    /// Returns `(active_note_count, trash_note_count)` using a covering index group scan.
    ///
    /// # Errors
    /// Returns [`StorageError::Database`] if locking or querying fails.
    pub fn count_notes_by_recycle(&self) -> Result<(usize, usize), StorageError> {
        let conn = self.lock_conn()?;
        count_notes_by_recycle_conn(&conn)
    }

    /// Returns `true` if at least one note row exists (active or trashed) without hydrating rows.
    ///
    /// # Errors
    /// Returns [`StorageError::Database`] if locking or querying fails.
    pub fn has_any_notes(&self) -> Result<bool, StorageError> {
        let conn = self.lock_conn()?;
        conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM note LIMIT 1)")
            .map_err(db_err)?
            .query_row([], |row| row.get(0))
            .map_err(db_err)
    }
}
