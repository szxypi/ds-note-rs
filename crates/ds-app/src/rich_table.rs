//! Pure table structure normalization, mutation engine, clipboard grid parser, and Markdown export.

use crate::rich_markdown_parse::{is_table_sep, split_table_row};
use crate::rich_model::BlockAlign;
use std::cmp::Ordering;
use std::fmt::Write as _;

/// Maximum rows permitted in a RichText table.
pub const MAX_TABLE_ROWS: usize = 50;
/// Maximum columns permitted in a RichText table.
pub const MAX_TABLE_COLS: usize = 20;
/// Default inserted table row count.
pub const DEFAULT_TABLE_ROWS: usize = 3;
/// Default inserted table column count.
pub const DEFAULT_TABLE_COLS: usize = 3;

/// High-level table structure and data operations triggered by toolbar, context menu, or shortcuts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TableAction {
    InsertRowAbove(usize),
    InsertRowBelow(usize),
    AppendRow,
    DuplicateRow(usize),
    MoveRowUp(usize),
    MoveRowDown(usize),
    DeleteRow(usize),
    InsertColLeft(usize),
    InsertColRight(usize),
    AppendCol,
    DuplicateCol(usize),
    MoveColLeft(usize),
    MoveColRight(usize),
    DeleteCol(usize),
    SetColAlign(usize, BlockAlign),
    SortByCol { col: usize, ascending: bool },
    ClearCell(usize, usize),
    ClearRow(usize),
    ClearCol(usize),
    Transpose,
    PasteGrid { row: usize, col: usize, grid: Vec<Vec<String>> },
    CopyAsMarkdown,
    InsertParagraphBelow,
    DeleteTable,
}

/// Target cell or exit directive computed by [`step_table_tab`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableTabTarget {
    Cell(usize, usize),
    AppendRow,
    ExitAbove,
}

/// Normalizes a table to rectangular `1..=MAX_TABLE_ROWS` x `1..=MAX_TABLE_COLS` bounds
/// and ensures `alignments.len() == cols`.
pub fn normalize_table(rows: &mut Vec<Vec<String>>, alignments: &mut Vec<BlockAlign>) {
    if rows.is_empty() {
        rows.push(vec![String::new()]);
    }
    if rows.len() > MAX_TABLE_ROWS {
        rows.truncate(MAX_TABLE_ROWS);
    }
    let cols = rows
        .iter()
        .map(Vec::len)
        .max()
        .unwrap_or(1)
        .clamp(1, MAX_TABLE_COLS);
    for row in rows.iter_mut() {
        if row.len() > cols {
            row.truncate(cols);
        } else if row.len() < cols {
            row.resize_with(cols, String::new);
        }
    }
    if alignments.len() > cols {
        alignments.truncate(cols);
    } else if alignments.len() < cols {
        alignments.resize(cols, BlockAlign::Left);
    }
}

/// Applies a [`TableAction`] to `(rows, alignments)` and returns `(mutated, next_focus_cell)`.
pub fn apply_table_mutation(
    rows: &mut Vec<Vec<String>>,
    alignments: &mut Vec<BlockAlign>,
    action: &TableAction,
    cur_cell: Option<(usize, usize)>,
) -> (bool, Option<(usize, usize)>) {
    normalize_table(rows, alignments);
    let rc = rows.len();
    let cc = rows[0].len();
    let clamp_r = |r: usize, len: usize| r.min(len.saturating_sub(1));
    let clamp_c = |c: usize, len: usize| c.min(len.saturating_sub(1));
    let cur = cur_cell.map(|(r, c)| (clamp_r(r, rc), clamp_c(c, cc)));

    match action {
        TableAction::InsertRowAbove(r) => {
            if rc >= MAX_TABLE_ROWS {
                return (false, cur);
            }
            let at = (*r).min(rc);
            rows.insert(at, vec![String::new(); cc]);
            (true, Some((at, cur.map_or(0, |(_, c)| c))))
        }
        TableAction::InsertRowBelow(r) => {
            if rc >= MAX_TABLE_ROWS {
                return (false, cur);
            }
            let at = (r + 1).min(rc);
            rows.insert(at, vec![String::new(); cc]);
            (true, Some((at, cur.map_or(0, |(_, c)| c))))
        }
        TableAction::AppendRow => {
            if rc >= MAX_TABLE_ROWS {
                return (false, cur);
            }
            rows.push(vec![String::new(); cc]);
            (true, Some((rc, 0)))
        }
        TableAction::DuplicateRow(r) => {
            if rc >= MAX_TABLE_ROWS || *r >= rc {
                return (false, cur);
            }
            let copy = rows[*r].clone();
            rows.insert(*r + 1, copy);
            (true, Some((*r + 1, cur.map_or(0, |(_, c)| c))))
        }
        TableAction::MoveRowUp(r) => {
            if *r == 0 || *r >= rc {
                return (false, cur);
            }
            rows.swap(*r - 1, *r);
            (true, Some((*r - 1, cur.map_or(0, |(_, c)| c))))
        }
        TableAction::MoveRowDown(r) => {
            if *r + 1 >= rc {
                return (false, cur);
            }
            rows.swap(*r, *r + 1);
            (true, Some((*r + 1, cur.map_or(0, |(_, c)| c))))
        }
        TableAction::DeleteRow(r) => {
            if rc <= 1 || *r >= rc {
                return (false, cur);
            }
            rows.remove(*r);
            let nr = (*r).min(rows.len().saturating_sub(1));
            (true, Some((nr, cur.map_or(0, |(_, c)| c))))
        }
        TableAction::InsertColLeft(c) => {
            if cc >= MAX_TABLE_COLS {
                return (false, cur);
            }
            let at = (*c).min(cc);
            for row in rows.iter_mut() {
                row.insert(at, String::new());
            }
            alignments.insert(at, BlockAlign::Left);
            (true, Some((cur.map_or(0, |(r, _)| r), at)))
        }
        TableAction::InsertColRight(c) => {
            if cc >= MAX_TABLE_COLS {
                return (false, cur);
            }
            let at = (c + 1).min(cc);
            for row in rows.iter_mut() {
                row.insert(at, String::new());
            }
            alignments.insert(at, BlockAlign::Left);
            (true, Some((cur.map_or(0, |(r, _)| r), at)))
        }
        TableAction::AppendCol => {
            if cc >= MAX_TABLE_COLS {
                return (false, cur);
            }
            for row in rows.iter_mut() {
                row.push(String::new());
            }
            alignments.push(BlockAlign::Left);
            (true, Some((cur.map_or(0, |(r, _)| r), cc)))
        }
        TableAction::DuplicateCol(c) => {
            if cc >= MAX_TABLE_COLS || *c >= cc {
                return (false, cur);
            }
            for row in rows.iter_mut() {
                let val = row[*c].clone();
                row.insert(*c + 1, val);
            }
            let al = alignments[*c];
            alignments.insert(*c + 1, al);
            (true, Some((cur.map_or(0, |(r, _)| r), *c + 1)))
        }
        TableAction::MoveColLeft(c) => {
            if *c == 0 || *c >= cc {
                return (false, cur);
            }
            for row in rows.iter_mut() {
                row.swap(*c - 1, *c);
            }
            alignments.swap(*c - 1, *c);
            (true, Some((cur.map_or(0, |(r, _)| r), *c - 1)))
        }
        TableAction::MoveColRight(c) => {
            if *c + 1 >= cc {
                return (false, cur);
            }
            for row in rows.iter_mut() {
                row.swap(*c, *c + 1);
            }
            alignments.swap(*c, *c + 1);
            (true, Some((cur.map_or(0, |(r, _)| r), *c + 1)))
        }
        TableAction::DeleteCol(c) => {
            if cc <= 1 || *c >= cc {
                return (false, cur);
            }
            for row in rows.iter_mut() {
                row.remove(*c);
            }
            alignments.remove(*c);
            let nc = (*c).min(alignments.len().saturating_sub(1));
            (true, Some((cur.map_or(0, |(r, _)| r), nc)))
        }
        TableAction::SetColAlign(c, align) => {
            if *c >= cc || alignments[*c] == *align {
                return (false, cur);
            }
            alignments[*c] = *align;
            (true, cur)
        }
        TableAction::SortByCol { col, ascending } => {
            if rc <= 2 || *col >= cc {
                return (false, cur);
            }
            let mut body = rows.split_off(1);
            let prev = body.clone();
            let c = *col;
            let asc = *ascending;
            let all_numeric = body
                .iter()
                .filter_map(|r| {
                    let s = r[c].trim();
                    if s.is_empty() { None } else { Some(s) }
                })
                .all(|s| parse_sortable_number(s).is_some());
            body.sort_by(|a, b| cmp_cells(&a[c], &b[c], all_numeric, asc));
            let changed = body != prev;
            rows.extend(body);
            (changed, cur)
        }
        TableAction::ClearCell(r, c) => {
            if *r >= rc || *c >= cc || rows[*r][*c].is_empty() {
                return (false, cur);
            }
            rows[*r][*c].clear();
            (true, Some((*r, *c)))
        }
        TableAction::ClearRow(r) => {
            if *r >= rc || rows[*r].iter().all(String::is_empty) {
                return (false, cur);
            }
            for cell in &mut rows[*r] {
                cell.clear();
            }
            (true, Some((*r, cur.map_or(0, |(_, c)| c))))
        }
        TableAction::ClearCol(c) => {
            if *c >= cc || rows.iter().all(|row| row[*c].is_empty()) {
                return (false, cur);
            }
            for row in rows.iter_mut() {
                row[*c].clear();
            }
            (true, Some((cur.map_or(0, |(r, _)| r), *c)))
        }
        TableAction::Transpose => {
            let new_rc = cc.min(MAX_TABLE_ROWS);
            let new_cc = rc.min(MAX_TABLE_COLS);
            let mut transposed = vec![vec![String::new(); new_cc]; new_rc];
            for (r, row) in rows.iter().take(new_cc).enumerate() {
                for (c, cell) in row.iter().take(new_rc).enumerate() {
                    transposed[c][r] = cell.clone();
                }
            }
            *rows = transposed;
            *alignments = vec![BlockAlign::Left; new_cc];
            let next_cur = cur.map(|(r, c)| (c.min(new_rc - 1), r.min(new_cc - 1)));
            (true, next_cur)
        }
        TableAction::PasteGrid { row, col, grid } => {
            if grid.is_empty() {
                return (false, cur);
            }
            let r0 = (*row).min(MAX_TABLE_ROWS.saturating_sub(1));
            let c0 = (*col).min(MAX_TABLE_COLS.saturating_sub(1));
            let grid_cols = grid.iter().map(Vec::len).max().unwrap_or(0);
            if grid_cols == 0 {
                return (false, cur);
            }
            let needed_rows = (r0 + grid.len()).min(MAX_TABLE_ROWS);
            let needed_cols = (c0 + grid_cols).min(MAX_TABLE_COLS);
            if needed_cols > cc {
                for r in rows.iter_mut() {
                    r.resize_with(needed_cols, String::new);
                }
                alignments.resize(needed_cols, BlockAlign::Left);
            }
            let final_cols = rows[0].len();
            while rows.len() < needed_rows {
                rows.push(vec![String::new(); final_cols]);
            }
            let mut last_r = r0;
            let mut last_c = c0;
            let mut any_changed = needed_rows > rc || needed_cols > cc;
            for (dr, src_row) in grid.iter().enumerate() {
                let tr = r0 + dr;
                if tr >= MAX_TABLE_ROWS {
                    break;
                }
                for (dc, val) in src_row.iter().enumerate() {
                    let tc = c0 + dc;
                    if tc >= MAX_TABLE_COLS {
                        break;
                    }
                    if rows[tr][tc] != *val {
                        rows[tr][tc] = val.clone();
                        any_changed = true;
                    }
                    last_r = tr;
                    last_c = tc;
                }
            }
            (any_changed, Some((last_r, last_c)))
        }
        TableAction::CopyAsMarkdown
        | TableAction::InsertParagraphBelow
        | TableAction::DeleteTable => (false, cur),
    }
}

fn parse_sortable_number(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let cleaned: String = trimmed
        .strip_suffix('%')
        .unwrap_or(trimmed)
        .chars()
        .filter(|&c| c != ',')
        .collect();
    cleaned.parse::<f64>().ok().filter(|n| n.is_finite())
}

fn cmp_cells(a: &str, b: &str, numeric: bool, ascending: bool) -> Ordering {
    let (ta, tb) = (a.trim(), b.trim());
    match (ta.is_empty(), tb.is_empty()) {
        (true, true) => return Ordering::Equal,
        (true, false) => return Ordering::Greater,
        (false, true) => return Ordering::Less,
        (false, false) => {}
    }
    let ord = if numeric {
        match (parse_sortable_number(ta), parse_sortable_number(tb)) {
            (Some(na), Some(nb)) => na.total_cmp(&nb),
            _ => ta.to_lowercase().cmp(&tb.to_lowercase()),
        }
    } else {
        ta.to_lowercase().cmp(&tb.to_lowercase())
    };
    if ascending { ord } else { ord.reverse() }
}

/// Returns `true` when clipboard `text` represents TSV spreadsheet data or a multi-line Markdown table.
#[must_use]
pub fn is_tabular_paste(text: &str) -> bool {
    if text.contains('\t') {
        return true;
    }
    let non_empty: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    non_empty.len() >= 2
        && non_empty.iter().all(|l| l.contains('|'))
        && non_empty.iter().any(|l| l.starts_with('|'))
}

/// Parses Excel/TSV or Markdown pipe table text into a rectangular cell grid for [`TableAction::PasteGrid`].
#[must_use]
pub fn parse_pasted_table_grid(text: &str) -> Option<Vec<Vec<String>>> {
    let norm = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<&str> = norm.split('\n').collect();
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    while lines.first().is_some_and(|l| l.trim().is_empty()) {
        lines.remove(0);
    }
    if lines.is_empty() {
        return None;
    }
    let mut grid: Vec<Vec<String>> = if norm.contains('\t') {
        lines
            .into_iter()
            .map(|l| l.split('\t').map(|c| c.trim().to_owned()).collect())
            .collect()
    } else if lines.len() >= 2 && lines.iter().all(|l| l.contains('|')) {
        let mut parsed = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            if i == 1 && is_table_sep(line) {
                continue;
            }
            parsed.push(split_table_row(line));
        }
        parsed
    } else {
        return None;
    };
    if grid.is_empty() {
        return None;
    }
    let max_cols = grid.iter().map(Vec::len).max().unwrap_or(0);
    if max_cols == 0 || (grid.len() == 1 && max_cols <= 1) {
        return None;
    }
    grid.truncate(MAX_TABLE_ROWS);
    let capped_cols = max_cols.min(MAX_TABLE_COLS);
    for row in &mut grid {
        if row.len() > capped_cols {
            row.truncate(capped_cols);
        } else {
            row.resize_with(capped_cols, String::new);
        }
    }
    Some(grid)
}

/// Serializes a RichText table and column alignments as GitHub-Flavored Markdown.
#[must_use]
pub fn table_to_markdown(rows: &[Vec<String>], alignments: &[BlockAlign]) -> String {
    let Some(header) = rows.first() else {
        return String::new();
    };
    let cols = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
    let mut out = String::with_capacity(rows.len() * cols * 12);
    write_md_row(header, cols, &mut out);
    out.push_str("\n|");
    for c in 0..cols {
        match alignments.get(c).copied().unwrap_or(BlockAlign::Left) {
            BlockAlign::Left => out.push_str(" --- |"),
            BlockAlign::Center => out.push_str(" :---: |"),
            BlockAlign::Right => out.push_str(" ---: |"),
        }
    }
    for row in rows.iter().skip(1) {
        out.push('\n');
        write_md_row(row, cols, &mut out);
    }
    out
}

fn write_md_row(row: &[String], cols: usize, out: &mut String) {
    out.push('|');
    for c in 0..cols {
        out.push(' ');
        if let Some(cell) = row.get(c) {
            let escaped = cell.replace('|', "\\|").replace('\n', "<br>");
            let _ = write!(out, "{escaped}");
        }
        out.push_str(" |");
    }
}

/// Computes the next target cell (or append/exit) when pressing `Tab` (`backward == false`)
/// or `Shift+Tab` (`backward == true`) inside cell `(r, c)`.
#[must_use]
pub fn step_table_tab(
    row_count: usize,
    col_count: usize,
    r: usize,
    c: usize,
    backward: bool,
) -> TableTabTarget {
    let rc = row_count.max(1);
    let cc = col_count.max(1);
    let cur_r = r.min(rc - 1);
    let cur_c = c.min(cc - 1);
    if backward {
        if cur_c > 0 {
            TableTabTarget::Cell(cur_r, cur_c - 1)
        } else if cur_r > 0 {
            TableTabTarget::Cell(cur_r - 1, cc - 1)
        } else {
            TableTabTarget::ExitAbove
        }
    } else if cur_c + 1 < cc {
        TableTabTarget::Cell(cur_r, cur_c + 1)
    } else if cur_r + 1 < rc {
        TableTabTarget::Cell(cur_r + 1, 0)
    } else {
        TableTabTarget::AppendRow
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_table() -> (Vec<Vec<String>>, Vec<BlockAlign>) {
        (
            vec![
                vec!["Name".into(), "Score".into()],
                vec!["Beta".into(), "20".into()],
                vec!["alpha".into(), "5".into()],
            ],
            vec![BlockAlign::Left, BlockAlign::Right],
        )
    }

    #[test]
    fn row_and_column_mutations_maintain_rect_bounds_and_alignments() {
        let (mut rows, mut aligns) = sample_table();
        assert_eq!(
            apply_table_mutation(&mut rows, &mut aligns, &TableAction::InsertRowBelow(0), Some((0, 1))),
            (true, Some((1, 1)))
        );
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[1], vec!["", ""]);

        assert_eq!(
            apply_table_mutation(&mut rows, &mut aligns, &TableAction::MoveColLeft(1), Some((0, 1))),
            (true, Some((0, 0)))
        );
        assert_eq!(aligns, vec![BlockAlign::Right, BlockAlign::Left]);
        assert_eq!(rows[0], vec!["Score", "Name"]);

        assert_eq!(
            apply_table_mutation(&mut rows, &mut aligns, &TableAction::DuplicateCol(0), Some((0, 0))),
            (true, Some((0, 1)))
        );
        assert_eq!(aligns, vec![BlockAlign::Right, BlockAlign::Right, BlockAlign::Left]);
        assert_eq!(rows[0].len(), 3);

        assert_eq!(
            apply_table_mutation(&mut rows, &mut aligns, &TableAction::DeleteCol(1), Some((0, 1))),
            (true, Some((0, 1)))
        );
        assert_eq!(aligns.len(), 2);
    }

    #[test]
    fn cannot_delete_last_row_or_column_and_respects_max_caps() {
        let mut rows = vec![vec!["only".into()]];
        let mut aligns = vec![BlockAlign::Center];
        assert_eq!(
            apply_table_mutation(&mut rows, &mut aligns, &TableAction::DeleteRow(0), Some((0, 0))),
            (false, Some((0, 0)))
        );
        assert_eq!(
            apply_table_mutation(&mut rows, &mut aligns, &TableAction::DeleteCol(0), Some((0, 0))),
            (false, Some((0, 0)))
        );

        let mut big_rows = vec![vec![String::new(); MAX_TABLE_COLS]; MAX_TABLE_ROWS];
        let mut big_aligns = vec![BlockAlign::Left; MAX_TABLE_COLS];
        assert!(!apply_table_mutation(&mut big_rows, &mut big_aligns, &TableAction::AppendRow, None).0);
        assert!(!apply_table_mutation(&mut big_rows, &mut big_aligns, &TableAction::AppendCol, None).0);
    }

    #[test]
    fn sort_transpose_and_clear_work_correctly() {
        let (mut rows, mut aligns) = sample_table();
        apply_table_mutation(
            &mut rows,
            &mut aligns,
            &TableAction::SortByCol { col: 1, ascending: true },
            Some((1, 1)),
        );
        assert_eq!(rows[0], vec!["Name", "Score"]);
        assert_eq!(rows[1], vec!["alpha", "5"]);
        assert_eq!(rows[2], vec!["Beta", "20"]);

        apply_table_mutation(
            &mut rows,
            &mut aligns,
            &TableAction::SortByCol { col: 0, ascending: true },
            None,
        );
        assert_eq!(rows[1][0], "alpha");
        assert_eq!(rows[2][0], "Beta");

        let (mut t_rows, mut t_aligns) = sample_table();
        assert_eq!(
            apply_table_mutation(&mut t_rows, &mut t_aligns, &TableAction::Transpose, Some((2, 1))),
            (true, Some((1, 2)))
        );
        assert_eq!(t_rows.len(), 2);
        assert_eq!(t_rows[0], vec!["Name", "Beta", "alpha"]);
        assert_eq!(t_rows[1], vec!["Score", "20", "5"]);
        assert_eq!(t_aligns, vec![BlockAlign::Left; 3]);

        apply_table_mutation(&mut t_rows, &mut t_aligns, &TableAction::ClearRow(1), Some((1, 0)));
        assert_eq!(t_rows[1], vec!["", "", ""]);
    }

    #[test]
    fn paste_grid_parses_tsv_and_markdown_and_expands_table() {
        assert!(is_tabular_paste("A\tB\n1\t2"));
        assert!(is_tabular_paste("| A | B |\n| --- | --- |\n| 1 | 2 |"));
        assert!(!is_tabular_paste("plain text\nno tabs"));

        let tsv = parse_pasted_table_grid("X\tY\tZ\n10\t20\t30").unwrap();
        assert_eq!(tsv.len(), 2);
        assert_eq!(tsv[0], vec!["X", "Y", "Z"]);

        let md_grid = parse_pasted_table_grid("| H1 | H2 |\n| :--- | ---: |\n| v1 | v2 |\n").unwrap();
        assert_eq!(md_grid, vec![vec!["H1", "H2"], vec!["v1", "v2"]]);

        let mut rows = vec![vec!["".into(), "".into()]];
        let mut aligns = vec![BlockAlign::Left, BlockAlign::Left];
        let (changed, focus) = apply_table_mutation(
            &mut rows,
            &mut aligns,
            &TableAction::PasteGrid { row: 1, col: 1, grid: tsv },
            Some((0, 0)),
        );
        assert!(changed);
        assert_eq!(focus, Some((2, 3)));
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].len(), 4);
        assert_eq!(rows[2], vec!["", "10", "20", "30"]);
    }

    #[test]
    fn step_tab_and_markdown_export_behave_as_expected() {
        assert_eq!(step_table_tab(2, 2, 0, 0, false), TableTabTarget::Cell(0, 1));
        assert_eq!(step_table_tab(2, 2, 0, 1, false), TableTabTarget::Cell(1, 0));
        assert_eq!(step_table_tab(2, 2, 1, 1, false), TableTabTarget::AppendRow);
        assert_eq!(step_table_tab(2, 2, 1, 0, true), TableTabTarget::Cell(0, 1));
        assert_eq!(step_table_tab(2, 2, 0, 0, true), TableTabTarget::ExitAbove);

        let md = table_to_markdown(
            &[vec!["A|B".into(), "Line\nTwo".into()], vec!["1".into(), "2".into()]],
            &[BlockAlign::Center, BlockAlign::Right],
        );
        assert_eq!(md, "| A\\|B | Line<br>Two |\n| :---: | ---: |\n| 1 | 2 |");
    }
}
