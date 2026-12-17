//! Parameterized FTS5 + metadata search and smart-notebook query evaluation.

use crate::fts5;
use crate::migrations::db_err;
use crate::sqlite_mappers::{fetch_tags_map_for_note_ids, row_to_note_summary_with_tags};
use ds_types::{
    DateField, NoteSortBy, NoteSummary, ObjectId, SearchQuery, SortDirection, StorageError,
    UserSetting,
};
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension, params_from_iter};
use serde_json::Value as JsonValue;
use std::collections::HashMap;

pub(crate) fn order_clause(sort_by: NoteSortBy, direction: SortDirection) -> &'static str {
    match (sort_by, direction) {
        (NoteSortBy::Title, SortDirection::Asc) => "ORDER BY n.title COLLATE NOCASE ASC, n.id ASC",
        (NoteSortBy::Title, SortDirection::Desc) => "ORDER BY n.title COLLATE NOCASE DESC, n.id DESC",
        (NoteSortBy::Ctime, SortDirection::Asc) => "ORDER BY n.ctime ASC, n.id ASC",
        (NoteSortBy::Ctime, SortDirection::Desc) => "ORDER BY n.ctime DESC, n.id DESC",
        (NoteSortBy::Mtime, SortDirection::Asc) => "ORDER BY n.mtime ASC, n.id ASC",
        (NoteSortBy::Mtime, SortDirection::Desc) => "ORDER BY n.mtime DESC, n.id DESC",
    }
}

pub(crate) fn escape_like_pattern(raw: &str) -> String {
    raw.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

pub(crate) fn load_search_attachment_flag(conn: &Connection) -> Result<bool, StorageError> {
    let raw: Option<String> = conn
        .prepare_cached("SELECT value_json FROM settings WHERE key = 'user_setting'")
        .map_err(db_err)?
        .query_row([], |row| row.get(0))
        .optional()
        .map_err(db_err)?;
    Ok(match raw {
        Some(json) => serde_json::from_str::<UserSetting>(&json)
            .map_or(true, |settings| settings.search_attachment),
        None => true,
    })
}

pub(crate) fn has_any_files_fts(conn: &Connection) -> Result<bool, StorageError> {
    conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM files_fts LIMIT 1)")
        .map_err(db_err)?
        .query_row([], |row| row.get(0))
        .map_err(db_err)
}

#[allow(dead_code)]
pub(crate) fn execute_search(
    conn: &Connection,
    query: &SearchQuery,
) -> Result<Vec<NoteSummary>, StorageError> {
    let search_att = load_search_attachment_flag(conn)?;
    let has_files_fts = if search_att && !query.keyword.trim().is_empty() {
        has_any_files_fts(conn)?
    } else {
        false
    };
    execute_search_sql_inner(conn, query, search_att, has_files_fts, None, true)
}

pub(crate) fn execute_legacy_search_sql_for_bench(
    conn: &Connection,
    query: &SearchQuery,
) -> Result<Vec<NoteSummary>, StorageError> {
    let raw: Option<String> = conn
        .prepare("SELECT value_json FROM settings WHERE key = 'user_setting'")
        .map_err(db_err)?
        .query_row([], |row| row.get(0))
        .optional()
        .map_err(db_err)?;
    let search_att = match raw {
        Some(json) => serde_json::from_str::<UserSetting>(&json)
            .map_or(true, |settings| settings.search_attachment),
        None => true,
    };

    let mut values: Vec<SqlValue> = Vec::with_capacity(12);
    let trimmed_kw = query.keyword.trim();
    let fts_expr_opt = if trimmed_kw.is_empty() {
        None
    } else {
        fts5::build_fts5_query(&query.keyword)
    };
    let is_punct_fallback = !trimmed_kw.is_empty() && fts_expr_opt.is_none();
    values.push(SqlValue::Integer(i64::from(query.recycle.unwrap_or(false))));
    let mut sql = String::from(
        "SELECT n.object_id, n.parent_id, n.title, n.brief, n.thumb_path,
                n.mtime, n.ctime, n.recycle, n.encrypt, n.archive,
                (SELECT COUNT(*) FROM file f WHERE f.parent_id = n.object_id) AS att_count
         FROM note n
         WHERE n.recycle = ?1",
    );
    if let Some(fts_expr) = fts_expr_opt {
        values.push(SqlValue::Text(fts_expr));
        let fts_idx = values.len();
        if search_att {
            sql.push_str(&format!(
                " AND (
                    n.object_id IN (SELECT ref_object_id FROM notes_fts WHERE notes_fts MATCH ?{fts_idx})
                    OR (n.encrypt = 0 AND n.object_id IN (SELECT parent_id FROM files_fts WHERE files_fts MATCH ?{fts_idx}))
                )"
            ));
        } else {
            sql.push_str(&format!(
                " AND n.object_id IN (SELECT ref_object_id FROM notes_fts WHERE notes_fts MATCH ?{fts_idx})"
            ));
        }
    }
    finish_search_sql(conn, &mut sql, &mut values, query, is_punct_fallback, None, false)
}

pub(crate) fn execute_search_sql(
    conn: &Connection,
    query: &SearchQuery,
    search_att: bool,
    has_files_fts: bool,
    limit: Option<usize>,
) -> Result<Vec<NoteSummary>, StorageError> {
    execute_search_sql_inner(conn, query, search_att, has_files_fts, limit, true)
}

fn execute_search_sql_inner(
    conn: &Connection,
    query: &SearchQuery,
    search_att: bool,
    has_files_fts: bool,
    limit: Option<usize>,
    use_cached_stmt: bool,
) -> Result<Vec<NoteSummary>, StorageError> {
    let mut values: Vec<SqlValue> = Vec::with_capacity(12);
    let trimmed_kw = query.keyword.trim();
    let fts_expr_opt = if trimmed_kw.is_empty() {
        None
    } else {
        fts5::build_fts5_query(&query.keyword)
    };
    let is_punct_fallback = !trimmed_kw.is_empty() && fts_expr_opt.is_none();
    let recycle_val = i64::from(query.recycle.unwrap_or(false));

    let mut sql = if let Some(fts_expr) = fts_expr_opt {
        values.push(SqlValue::Text(fts_expr));
        values.push(SqlValue::Integer(recycle_val));
        if search_att && has_files_fts {
            String::from(
                "WITH matched_ids(id) AS (
                    SELECT rowid FROM notes_fts WHERE notes_fts MATCH ?1
                    UNION
                    SELECT n2.id FROM files_fts ff
                    INNER JOIN note n2 ON n2.object_id = ff.parent_id
                    WHERE ff.files_fts MATCH ?1 AND n2.encrypt = 0
                 )
                 SELECT n.object_id, n.parent_id, n.title, n.brief, n.thumb_path,
                        n.mtime, n.ctime, n.recycle, n.encrypt, n.archive,
                        (SELECT COUNT(*) FROM file f WHERE f.parent_id = n.object_id) AS att_count
                 FROM matched_ids m
                 INNER JOIN note n ON n.id = m.id
                 WHERE n.recycle = ?2",
            )
        } else {
            String::from(
                "SELECT n.object_id, n.parent_id, n.title, n.brief, n.thumb_path,
                        n.mtime, n.ctime, n.recycle, n.encrypt, n.archive,
                        (SELECT COUNT(*) FROM file f WHERE f.parent_id = n.object_id) AS att_count
                 FROM notes_fts fts
                 INNER JOIN note n ON n.id = fts.rowid
                 WHERE fts.notes_fts MATCH ?1 AND n.recycle = ?2",
            )
        }
    } else {
        values.push(SqlValue::Integer(recycle_val));
        String::from(
            "SELECT n.object_id, n.parent_id, n.title, n.brief, n.thumb_path,
                    n.mtime, n.ctime, n.recycle, n.encrypt, n.archive,
                    (SELECT COUNT(*) FROM file f WHERE f.parent_id = n.object_id) AS att_count
             FROM note n
             WHERE n.recycle = ?1",
        )
    };

    finish_search_sql(conn, &mut sql, &mut values, query, is_punct_fallback, limit, use_cached_stmt)
}

fn finish_search_sql(
    conn: &Connection,
    sql: &mut String,
    values: &mut Vec<SqlValue>,
    query: &SearchQuery,
    is_punct_fallback: bool,
    limit: Option<usize>,
    use_cached_stmt: bool,
) -> Result<Vec<NoteSummary>, StorageError> {
    let trimmed_kw = query.keyword.trim();
    match query.archive_filter {
        Some(true) => sql.push_str(" AND n.archive = 1"),
        Some(false) => sql.push_str(" AND n.archive = 0"),
        None if !query.include_archive => sql.push_str(" AND n.archive = 0"),
        None => {}
    }

    if let Some(ref nb_id) = query.notebook_id {
        values.push(SqlValue::Text(nb_id.as_str().to_owned()));
        sql.push_str(&format!(" AND n.parent_id = ?{}", values.len()));
    }
    if !query.notebook_ids.is_empty() {
        let mut placeholders = Vec::with_capacity(query.notebook_ids.len());
        for nb_id in &query.notebook_ids {
            values.push(SqlValue::Text(nb_id.as_str().to_owned()));
            placeholders.push(format!("?{}", values.len()));
        }
        sql.push_str(&format!(" AND n.parent_id IN ({})", placeholders.join(", ")));
    }
    if let Some(ref stack) = query.stack
        && !stack.trim().is_empty()
    {
        values.push(SqlValue::Text(stack.clone()));
        sql.push_str(&format!(
            " AND EXISTS (SELECT 1 FROM notebook nb WHERE nb.object_id = n.parent_id AND nb.stack = ?{})",
            values.len()
        ));
    }
    if let Some(enc) = query.encrypt {
        values.push(SqlValue::Integer(i64::from(enc)));
        sql.push_str(&format!(" AND n.encrypt = ?{}", values.len()));
    }
    if let Some(ref owner) = query.owner {
        let trimmed = owner.trim();
        if !trimmed.is_empty() {
            if let Ok(uid) = trimmed.parse::<i64>() {
                values.push(SqlValue::Integer(uid));
                let uid_idx = values.len();
                values.push(SqlValue::Text(trimmed.to_owned()));
                let name_idx = values.len();
                sql.push_str(&format!(" AND (n.owner = ?{uid_idx} OR n.owner_name = ?{name_idx})"));
            } else {
                values.push(SqlValue::Text(trimmed.to_owned()));
                sql.push_str(&format!(" AND n.owner_name = ?{}", values.len()));
            }
        }
    }
    if let Some(ref title) = query.title {
        let trimmed = title.trim();
        if !trimmed.is_empty() {
            values.push(SqlValue::Text(escape_like_pattern(trimmed)));
            let idx = values.len();
            sql.push_str(&format!(" AND n.title LIKE '%' || ?{idx} || '%' ESCAPE '\\'"));
        }
    }

    if is_punct_fallback {
        values.push(SqlValue::Text(escape_like_pattern(trimmed_kw)));
        let idx = values.len();
        sql.push_str(&format!(
            " AND (n.title LIKE '%' || ?{idx} || '%' ESCAPE '\\'
                   OR n.brief LIKE '%' || ?{idx} || '%' ESCAPE '\\')"
        ));
    }

    append_tag_filters(sql, values, query);
    append_date_filters(sql, values, query);

    sql.push_str(" ORDER BY n.mtime DESC, n.id DESC");
    if let Some(lim) = limit {
        let clamped = i64::try_from(lim).unwrap_or(i64::MAX);
        values.push(SqlValue::Integer(clamped));
        sql.push_str(&format!(" LIMIT ?{}", values.len()));
    }

    let mut out = Vec::new();
    let mut empty_tags = HashMap::new();
    if use_cached_stmt {
        let mut stmt = conn.prepare_cached(sql).map_err(db_err)?;
        let mut rows = stmt.query(params_from_iter(values.iter())).map_err(db_err)?;
        while let Some(row) = rows.next().map_err(db_err)? {
            out.push(row_to_note_summary_with_tags(row, &mut empty_tags)?);
        }
    } else {
        let mut stmt = conn.prepare(sql).map_err(db_err)?;
        let mut rows = stmt.query(params_from_iter(values.iter())).map_err(db_err)?;
        while let Some(row) = rows.next().map_err(db_err)? {
            out.push(row_to_note_summary_with_tags(row, &mut empty_tags)?);
        }
    }
    if !out.is_empty() {
        let note_ids: Vec<&str> = out.iter().map(|s| s.object_id.as_str()).collect();
        let mut tags_map = fetch_tags_map_for_note_ids(conn, &note_ids)?;
        for summary in &mut out {
            if let Some(tags) = tags_map.remove(summary.object_id.as_str()) {
                summary.tags = tags;
            }
        }
    }
    Ok(out)
}

fn append_tag_filters(sql: &mut String, values: &mut Vec<SqlValue>, query: &SearchQuery) {
    let tags: Vec<&str> = query
        .tags
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if tags.is_empty() {
        return;
    }

    if query.intersect_tags {
        for tag in tags {
            let cond = tag_match_clause(values, tag, query.include_subtags);
            sql.push_str(&format!(
                " AND EXISTS (
                    SELECT 1 FROM mapper_tag_note m
                    INNER JOIN tag t ON t.tag_id = m.tag_id
                    WHERE m.note_object_id = n.object_id AND ({cond})
                )"
            ));
        }
    } else if !query.include_subtags {
        let mut placeholders = Vec::with_capacity(tags.len());
        for tag in tags {
            values.push(SqlValue::Text(tag.to_owned()));
            placeholders.push(format!("?{}", values.len()));
        }
        sql.push_str(&format!(
            " AND EXISTS (
                SELECT 1 FROM mapper_tag_note m
                INNER JOIN tag t ON t.tag_id = m.tag_id
                WHERE m.note_object_id = n.object_id AND t.title IN ({})
            )",
            placeholders.join(", ")
        ));
    } else {
        let clauses: Vec<String> = tags
            .into_iter()
            .map(|tag| tag_match_clause(values, tag, query.include_subtags))
            .collect();
        sql.push_str(&format!(
            " AND EXISTS (
                SELECT 1 FROM mapper_tag_note m
                INNER JOIN tag t ON t.tag_id = m.tag_id
                WHERE m.note_object_id = n.object_id AND ({})
            )",
            clauses.join(" OR ")
        ));
    }
}

fn tag_match_clause(values: &mut Vec<SqlValue>, tag_title: &str, include_subtags: bool) -> String {
    values.push(SqlValue::Text(tag_title.to_owned()));
    let exact_idx = values.len();
    if include_subtags {
        values.push(SqlValue::Text(escape_like_pattern(tag_title)));
        let prefix_idx = values.len();
        format!("t.title = ?{exact_idx} OR t.title LIKE ?{prefix_idx} || '/%' ESCAPE '\\'")
    } else {
        format!("t.title = ?{exact_idx}")
    }
}

fn append_date_filters(sql: &mut String, values: &mut Vec<SqlValue>, query: &SearchQuery) {
    let col = match query.date_field.unwrap_or(DateField::Mtime) {
        DateField::Mtime => "n.mtime",
        DateField::Ctime => "n.ctime",
    };
    if let Some(from) = query.date_from {
        values.push(SqlValue::Integer(from));
        sql.push_str(&format!(" AND {col} >= ?{}", values.len()));
    }
    if let Some(to) = query.date_to {
        values.push(SqlValue::Integer(to));
        sql.push_str(&format!(" AND {col} <= ?{}", values.len()));
    }
    for (bound_col, op, val) in [
        ("n.mtime", ">=", query.mtime_from),
        ("n.mtime", "<=", query.mtime_to),
        ("n.ctime", ">=", query.ctime_from),
        ("n.ctime", "<=", query.ctime_to),
    ] {
        if let Some(ts) = val {
            values.push(SqlValue::Integer(ts));
            sql.push_str(&format!(" AND {bound_col} {op} ?{}", values.len()));
        }
    }
}

pub(crate) fn parse_smart_query(raw_query_json: &str) -> Result<SearchQuery, StorageError> {
    if let Ok(parsed) = serde_json::from_str::<SearchQuery>(raw_query_json) {
        return Ok(parsed);
    }

    let val: JsonValue = serde_json::from_str(raw_query_json)
        .map_err(|e| StorageError::Serde(format!("invalid smart notebook query JSON: {e}")))?;

    let mut q = SearchQuery {
        include_archive: true,
        ..SearchQuery::default()
    };
    if let Some(obj) = val.as_object() {
        if let Some(kw) = obj.get("keyword").and_then(JsonValue::as_str) {
            q.keyword = kw.to_owned();
        }
        if let Some(title) = obj.get("title").and_then(JsonValue::as_str) {
            q.title = Some(title.to_owned());
        }
        match obj.get("parent_id").or_else(|| obj.get("notebook_id")) {
            Some(JsonValue::String(parent)) if parent != "*" && !parent.is_empty() => {
                q.notebook_id = ObjectId::new(parent);
            }
            Some(JsonValue::Array(arr)) => {
                for item in arr {
                    if let Some(s) = item.as_str()
                        && s != "*"
                        && let Some(id) = ObjectId::new(s)
                    {
                        q.notebook_ids.push(id);
                    }
                }
            }
            _ => {}
        }
        if let Some(arr) = obj.get("notebook_ids").and_then(JsonValue::as_array) {
            for item in arr {
                if let Some(s) = item.as_str()
                    && let Some(id) = ObjectId::new(s)
                {
                    q.notebook_ids.push(id);
                }
            }
        }
        if let Some(arch) = obj.get("archive").and_then(JsonValue::as_bool) {
            q.archive_filter = Some(arch);
            q.include_archive = arch;
        }
        if let Some(stack) = obj.get("stack").and_then(JsonValue::as_str)
            && !stack.is_empty()
        {
            q.stack = Some(stack.to_owned());
        }
        q.encrypt = parse_opt_bool(obj.get("encrypt"));
        q.recycle = parse_opt_bool(obj.get("recycle"));
        if let Some(owner) = obj.get("owner") {
            match owner {
                JsonValue::String(s) if !s.is_empty() => q.owner = Some(s.clone()),
                JsonValue::Number(n) => q.owner = Some(n.to_string()),
                _ => {}
            }
        }
        if let Some(op) = obj.get("tag_operator").and_then(JsonValue::as_str) {
            q.intersect_tags = op.eq_ignore_ascii_case("and");
        }
        if let Some(tag_val) = obj.get("tag").or_else(|| obj.get("tags")) {
            match tag_val {
                JsonValue::String(s) => q.tags.push(strip_tag_uid(s)),
                JsonValue::Array(arr) => {
                    for item in arr {
                        if let Some(s) = item.as_str() {
                            q.tags.push(strip_tag_uid(s));
                        }
                    }
                }
                _ => {}
            }
        }
        q.mtime_from = obj.get("mtime_start").and_then(JsonValue::as_i64);
        q.mtime_to = obj.get("mtime_end").and_then(JsonValue::as_i64);
        q.ctime_from = obj.get("ctime_start").and_then(JsonValue::as_i64);
        q.ctime_to = obj.get("ctime_end").and_then(JsonValue::as_i64);
    }
    Ok(q)
}

fn parse_opt_bool(val: Option<&JsonValue>) -> Option<bool> {
    match val {
        Some(JsonValue::Bool(b)) => Some(*b),
        Some(JsonValue::Number(n)) => n.as_i64().map(|v| v != 0),
        _ => None,
    }
}

fn strip_tag_uid(raw: &str) -> String {
    match raw.rsplit_once('@') {
        Some((title, suffix))
            if !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_digit() || c == '-') =>
        {
            title.to_owned()
        }
        _ => raw.to_owned(),
    }
}
