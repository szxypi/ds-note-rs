//! Two-level virtualized note list display cache (`NoteListDisplayCache`).
//!
//! Level 1 pre-formats per-row [`CachedNoteListItem`] display strings (title,
//! normalized/capped preview, formatted dates, first tag, and attachment count
//! label) when the filtered note list revision, sort field, or locale changes.
//! Level 2 builds grouped [`CardGridRow`] entries for Card mode when Level 1,
//! sort direction, or grid column count changes, keeping scroll frames free of
//! `chrono`, `split_whitespace`, and `BTreeMap` work.

use crate::i18n_ui::{UiLocale, UiLocaleExt, tr};
use crate::views::widgets::format_short_date;
use chrono::Datelike;
use ds_types::id::ObjectId;
use ds_types::models::{NoteSortBy, NoteSummary, SortDirection};
use gpui::SharedString;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Fixed logical pixel height for each Title-only row inside `uniform_list`.
pub const TITLE_ROW_HEIGHT: f32 = 40.0;

/// Fixed logical pixel height for each Snippet row inside `uniform_list`.
pub const SNIPPET_ROW_HEIGHT: f32 = 112.0;

/// Fixed logical pixel height for each Card grid row inside virtualized lists.
pub const CARD_GRID_ROW_HEIGHT: f32 = 128.0;

/// Fixed logical pixel height for each Card mode month header row.
pub const CARD_MONTH_HEADER_HEIGHT: f32 = 38.0;

const PREVIEW_MAX_CHARS: usize = 160;
const LONG_TITLE_DISPLAY_UNITS: usize = 16;

fn title_display_units(title: &str) -> usize {
    title
        .chars()
        .map(|ch| if ch.is_ascii() { 1 } else { 2 })
        .sum()
}

/// Pre-formatted row metadata cached in Level 1 of [`NoteListDisplayCache`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedNoteListItem {
    pub object_id: ObjectId,
    pub title: SharedString,
    pub title_display_units: u16,
    pub has_long_title: bool,
    pub preview: SharedString,
    pub sort_date: SharedString,
    pub mtime_date: SharedString,
    pub encrypt: bool,
    pub archive: bool,
    pub attachment_count: usize,
    pub attachment_count_label: Option<SharedString>,
    pub first_tag: Option<SharedString>,
}

/// Cached Card-mode snapshot: `(lazy_pool, cols, rows, prefix_y_offsets, l2_rebuild_version)`.
pub(crate) type CardGridSnapshot = (
    Arc<NoteListSnippetPool>,
    usize,
    Arc<Vec<CardGridRow>>,
    Arc<Vec<f32>>,
    u64,
);

/// Flattened virtualized row item for Card mode `uniform_list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CardGridRow {
    MonthHeader {
        label: SharedString,
        count: usize,
        display: SharedString,
    },
    CardRow {
        note_indices: Vec<usize>,
    },
}

/// Computes the number of card columns that fit inside `note_list_width`.
#[must_use]
pub(crate) fn card_columns_for_width(note_list_width: f32) -> usize {
    // 1px pane right border + 8px left + 8px right padding, then 144px card + 8px gap pitch.
    ((note_list_width - 9.0) / 152.0).floor().max(1.0) as usize
}

/// Collapses runs of whitespace into single spaces and truncates at `max_chars` Unicode scalar values.
#[must_use]
pub fn normalize_brief_preview(brief: &str, max_chars: usize) -> String {
    let trimmed = brief.trim();
    if trimmed.is_empty() || max_chars == 0 {
        return String::new();
    }
    if trimmed.is_ascii() {
        if trimmed.len() <= max_chars {
            let mut prev_space = false;
            let mut clean = true;
            for &b in trimmed.as_bytes() {
                if b == b'\n' || b == b'\r' || b == b'\t' || (b == b' ' && prev_space) {
                    clean = false;
                    break;
                }
                prev_space = b == b' ';
            }
            if clean {
                return trimmed.to_owned();
            }
        }
    } else {
        let mut prev_space = false;
        let mut clean = true;
        let mut chars_seen = 0usize;
        for ch in trimmed.chars() {
            chars_seen += 1;
            if chars_seen > max_chars {
                clean = false;
                break;
            }
            if ch == ' ' {
                if prev_space {
                    clean = false;
                    break;
                }
                prev_space = true;
            } else if ch.is_whitespace() {
                clean = false;
                break;
            } else {
                prev_space = false;
            }
        }
        if clean {
            return trimmed.to_owned();
        }
    }

    let mut out = String::with_capacity(trimmed.len().min(max_chars.saturating_mul(4)));
    let mut char_count = 0usize;
    let mut pending_space = false;

    for ch in trimmed.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            if char_count >= max_chars {
                out.push('…');
                return out;
            }
            out.push(' ');
            char_count += 1;
            pending_space = false;
        }
        if char_count >= max_chars {
            out.push('…');
            return out;
        }
        out.push(ch);
        char_count += 1;
    }

    out
}

/// Converts a Unix timestamp (seconds) to `(year, month)` in O(1) using Howard Hinnant's
/// civil-from-days algorithm for years `0000..=9999`, falling back to `chrono` outside that range.
#[must_use]
pub(crate) fn year_month_from_epoch(ts: i64) -> Option<(i32, u32)> {
    const MIN_SAFE_TS: i64 = -62_167_219_200; // 0000-01-01T00:00:00Z
    const MAX_SAFE_TS: i64 = 253_402_300_799; // 9999-12-31T23:59:59Z
    const SECONDS_PER_DAY: i64 = 86_400;

    if (MIN_SAFE_TS..=MAX_SAFE_TS).contains(&ts) {
        let days = ts.div_euclid(SECONDS_PER_DAY);
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = y + i64::from(month <= 2);
        return Some((year as i32, month as u32));
    }

    chrono::DateTime::from_timestamp(ts, 0).map(|dt| (dt.year(), dt.month()))
}

/// Computes cumulative prefix-sum Y offsets (length `rows.len() + 1`) for [`CardGridRow`] entries.
#[must_use]
pub(crate) fn compute_card_row_offsets(rows: &[CardGridRow]) -> Vec<f32> {
    let mut offsets = Vec::with_capacity(rows.len() + 1);
    let mut y = 0.0f32;
    offsets.push(y);
    for row in rows {
        y += match row {
            CardGridRow::MonthHeader { .. } => CARD_MONTH_HEADER_HEIGHT,
            CardGridRow::CardRow { .. } => CARD_GRID_ROW_HEIGHT,
        };
        offsets.push(y);
    }
    offsets
}

/// Groups note summaries by month and chunks each group into `cols`-wide [`CardGridRow`] items.
#[must_use]
pub(crate) fn build_card_grid_rows(
    summaries: &[NoteSummary],
    sort_by: NoteSortBy,
    sort_dir: SortDirection,
    note_list_width: f32,
) -> (usize, Vec<CardGridRow>) {
    let cols = card_columns_for_width(note_list_width);
    if summaries.is_empty() {
        return (cols, Vec::new());
    }

    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    enum MonthKey {
        YearMonth(i32, u32),
        Unknown,
    }

    let mut grouped: BTreeMap<MonthKey, Vec<usize>> = BTreeMap::new();
    for (idx, summary) in summaries.iter().enumerate() {
        let ts = if sort_by == NoteSortBy::Ctime {
            summary.ctime
        } else {
            summary.mtime
        };
        let key = year_month_from_epoch(ts)
            .map_or(MonthKey::Unknown, |(year, month)| MonthKey::YearMonth(year, month));
        grouped.entry(key).or_default().push(idx);
    }

    let mut month_entries: Vec<(MonthKey, Vec<usize>)> = grouped.into_iter().collect();
    if sort_dir == SortDirection::Desc {
        month_entries.reverse();
    }

    let mut rows = Vec::with_capacity(month_entries.len() + summaries.len().div_ceil(cols));
    for (key, indices) in month_entries {
        let label_str = match key {
            MonthKey::YearMonth(year, month) => {
                if (0..=9999).contains(&year) {
                    format!("{year:04}-{month:02}")
                } else {
                    format!("{year}-{month:02}")
                }
            }
            MonthKey::Unknown => "Unknown".to_owned(),
        };
        let count = indices.len();
        let display: SharedString = format!("{label_str} ({count})").into();
        rows.push(CardGridRow::MonthHeader {
            label: label_str.into(),
            count,
            display,
        });
        for chunk in indices.chunks(cols) {
            rows.push(CardGridRow::CardRow {
                note_indices: chunk.to_vec(),
            });
        }
    }
    (cols, rows)
}

fn build_single_cached_item(
    note: &NoteSummary,
    sort_by: NoteSortBy,
    untitled: &SharedString,
    no_preview: &SharedString,
) -> CachedNoteListItem {
    let trimmed_title = note.title.trim();
    let (title, title_display_units, has_long_title) = if trimmed_title.is_empty() {
        (untitled.clone(), 0u16, false)
    } else {
        let units = title_display_units(trimmed_title);
        (
            SharedString::from(note.title.clone()),
            units.min(usize::from(u16::MAX)) as u16,
            units > LONG_TITLE_DISPLAY_UNITS,
        )
    };

    let preview = if note.encrypt {
        SharedString::default()
    } else if note.brief.is_empty() {
        no_preview.clone()
    } else {
        let normalized = normalize_brief_preview(&note.brief, PREVIEW_MAX_CHARS);
        if normalized.is_empty() {
            no_preview.clone()
        } else {
            normalized.into()
        }
    };

    let sort_ts = if sort_by == NoteSortBy::Ctime {
        note.ctime
    } else {
        note.mtime
    };
    let sort_date: SharedString = format_short_date(sort_ts).into();
    let mtime_date: SharedString = if sort_ts == note.mtime {
        sort_date.clone()
    } else {
        format_short_date(note.mtime).into()
    };

    let attachment_count_label =
        (note.attachment_count > 0).then(|| SharedString::from(note.attachment_count.to_string()));
    let first_tag = note
        .tags
        .first()
        .filter(|t| !note.encrypt && !t.is_empty())
        .map(|t| SharedString::from(t.clone()));

    CachedNoteListItem {
        object_id: note.object_id.clone(),
        title,
        title_display_units,
        has_long_title,
        preview,
        sort_date,
        mtime_date,
        encrypt: note.encrypt,
        archive: note.archive,
        attachment_count: note.attachment_count,
        attachment_count_label,
        first_tag,
    }
}

fn build_cached_items(
    summaries: &[NoteSummary],
    sort_by: NoteSortBy,
    locale: UiLocale,
) -> Arc<Vec<CachedNoteListItem>> {
    let untitled: SharedString = locale.pick("Untitled Note", "无标题笔记").into();
    let no_preview: SharedString = tr(locale, "no_preview").into();

    let items = summaries
        .iter()
        .map(|note| build_single_cached_item(note, sort_by, &untitled, &no_preview))
        .collect();

    Arc::new(items)
}

/// Lazily formatted Level 1 display items indexed alongside a [`NoteSummary`] snapshot.
///
/// Only rows inspected by the visible viewport are formatted on demand, avoiding
/// eager work across thousands of off-screen rows after each search keystroke.
#[derive(Debug)]
pub struct NoteListSnippetPool {
    summaries: Arc<Vec<NoteSummary>>,
    slots: Vec<std::sync::OnceLock<CachedNoteListItem>>,
    sort_by: NoteSortBy,
    untitled: SharedString,
    no_preview: SharedString,
}

impl NoteListSnippetPool {
    fn new(summaries: Arc<Vec<NoteSummary>>, sort_by: NoteSortBy, locale: UiLocale) -> Self {
        let mut slots = Vec::with_capacity(summaries.len());
        slots.resize_with(summaries.len(), std::sync::OnceLock::new);
        Self {
            summaries,
            slots,
            sort_by,
            untitled: locale.pick("Untitled Note", "无标题笔记").into(),
            no_preview: tr(locale, "no_preview").into(),
        }
    }

    /// Returns total number of rows in the snapshot.
    #[must_use]
    pub fn len(&self) -> usize {
        self.summaries.len()
    }

    /// Returns `true` when the snapshot contains zero notes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.summaries.is_empty()
    }

    /// Returns the cached display metadata for `idx`, formatting it once on first access.
    #[must_use]
    pub fn get(&self, idx: usize) -> &CachedNoteListItem {
        self.slots[idx].get_or_init(|| {
            build_single_cached_item(
                &self.summaries[idx],
                self.sort_by,
                &self.untitled,
                &self.no_preview,
            )
        })
    }
}

/// Two-level display cache for the middle Note List pane.
#[derive(Debug, Default)]
pub struct NoteListDisplayCache {
    l1_valid: bool,
    l1_revision: u64,
    l1_sort_by: Option<NoteSortBy>,
    l1_locale: Option<UiLocale>,
    l1_generation: u64,
    items: Arc<Vec<CachedNoteListItem>>,

    pool_valid: bool,
    pool_revision: u64,
    pool_sort_by: Option<NoteSortBy>,
    pool_locale: Option<UiLocale>,
    snippet_pool: Option<Arc<NoteListSnippetPool>>,

    l2_valid: bool,
    l2_revision: u64,
    l2_sort_by: Option<NoteSortBy>,
    l2_sort_dir: Option<SortDirection>,
    l2_card_cols: usize,
    card_rows: Arc<Vec<CardGridRow>>,
    card_row_offsets: Arc<Vec<f32>>,

    l1_rebuilds: u64,
    l2_rebuilds: u64,
}

impl NoteListDisplayCache {
    /// Returns cached Level 1 formatted note items, rebuilding only when inputs change.
    pub fn ensure_items(
        &mut self,
        revision: u64,
        summaries: &[NoteSummary],
        sort_by: NoteSortBy,
        locale: UiLocale,
    ) -> Arc<Vec<CachedNoteListItem>> {
        let need_l1 = !self.l1_valid
            || self.l1_revision != revision
            || self.l1_sort_by != Some(sort_by)
            || self.l1_locale != Some(locale);

        if need_l1 {
            self.items = build_cached_items(summaries, sort_by, locale);
            self.l1_valid = true;
            self.l1_revision = revision;
            self.l1_sort_by = Some(sort_by);
            self.l1_locale = Some(locale);
            self.l1_generation = self.l1_generation.wrapping_add(1);
            self.l1_rebuilds += 1;
        }

        Arc::clone(&self.items)
    }

    /// Returns a lazy Level 1 item pool that formats rows on first viewport read.
    pub fn ensure_snippet_pool(
        &mut self,
        revision: u64,
        summaries: Arc<Vec<NoteSummary>>,
        sort_by: NoteSortBy,
        locale: UiLocale,
    ) -> Arc<NoteListSnippetPool> {
        let need_pool = !self.pool_valid
            || self.pool_revision != revision
            || self.pool_sort_by != Some(sort_by)
            || self.pool_locale != Some(locale);

        if !need_pool && let Some(pool) = &self.snippet_pool {
            return Arc::clone(pool);
        }

        let pool = Arc::new(NoteListSnippetPool::new(summaries, sort_by, locale));
        self.snippet_pool = Some(Arc::clone(&pool));
        self.pool_valid = true;
        self.pool_revision = revision;
        self.pool_sort_by = Some(sort_by);
        self.pool_locale = Some(locale);
        pool
    }

    /// Returns a lazy Level 1 snippet pool, Level 2 Card grid rows, prefix Y offsets,
    /// and the L2 rebuild counter without eagerly formatting off-screen rows.
    pub(crate) fn ensure_card_grid(
        &mut self,
        revision: u64,
        summaries: Arc<Vec<NoteSummary>>,
        sort_by: NoteSortBy,
        sort_dir: SortDirection,
        locale: UiLocale,
        note_list_width: f32,
    ) -> CardGridSnapshot {
        let pool = self.ensure_snippet_pool(revision, Arc::clone(&summaries), sort_by, locale);
        let cols = card_columns_for_width(note_list_width);
        let need_l2 = !self.l2_valid
            || self.l2_revision != revision
            || self.l2_sort_by != Some(sort_by)
            || self.l2_sort_dir != Some(sort_dir)
            || self.l2_card_cols != cols;

        if need_l2 {
            let (built_cols, rows) =
                build_card_grid_rows(&summaries, sort_by, sort_dir, note_list_width);
            let offsets = compute_card_row_offsets(&rows);
            self.card_rows = Arc::new(rows);
            self.card_row_offsets = Arc::new(offsets);
            self.l2_valid = true;
            self.l2_revision = revision;
            self.l2_sort_by = Some(sort_by);
            self.l2_sort_dir = Some(sort_dir);
            self.l2_card_cols = built_cols;
            self.l2_rebuilds += 1;
        }

        (
            pool,
            self.l2_card_cols,
            Arc::clone(&self.card_rows),
            Arc::clone(&self.card_row_offsets),
            self.l2_rebuilds,
        )
    }

    /// Releases the cached snippet pool so callers holding `AppState::note_summaries`
    /// can mutate the `Arc<Vec<NoteSummary>>` in place via `Arc::make_mut` without cloning.
    pub fn clear_snippet_pool(&mut self) {
        self.snippet_pool = None;
        self.pool_valid = false;
    }

    /// Total number of Level 1 formatted item rebuilds performed.
    #[must_use]
    pub const fn level1_rebuilds(&self) -> u64 {
        self.l1_rebuilds
    }

    /// Total number of Level 2 Card grid row rebuilds performed.
    #[must_use]
    pub const fn level2_rebuilds(&self) -> u64 {
        self.l2_rebuilds
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::widgets::format_month_group;

    fn sample_summary(id: &str, title: &str, brief: &str, ctime: i64, mtime: i64) -> NoteSummary {
        NoteSummary {
            object_id: ObjectId::from(id),
            parent_id: ObjectId::from("nb1"),
            title: title.to_owned(),
            brief: brief.to_owned(),
            ctime,
            mtime,
            tags: vec!["work".to_owned()],
            attachment_count: 2,
            encrypt: false,
            archive: false,
            recycle: false,
            thumb_path: None,
        }
    }

    #[test]
    fn normalize_brief_preview_collapses_whitespace_and_truncates_utf8() {
        assert_eq!(normalize_brief_preview("   \n\t ", 50), "");
        assert_eq!(
            normalize_brief_preview("  hello \n\n  world \t rust ", 50),
            "hello world rust"
        );
        assert_eq!(normalize_brief_preview("你好   世界 abcdef", 5), "你好 世界…");
    }

    #[test]
    fn cache_reuses_l1_and_l2_across_repeated_reads() {
        let jan = 1_704_153_600;
        let feb = 1_706_832_000;
        let summaries = Arc::new(vec![
            sample_summary("n0", "Short", "  first\nline ", jan, jan),
            sample_summary(
                "n1",
                "A remarkably long note title exceeding threshold",
                "second note",
                feb,
                feb,
            ),
            sample_summary("n2", "简短标题", "short zh", jan, jan),
            sample_summary("n3", "这是一篇标题较长的中文笔记名称", "long zh", jan, jan),
        ]);

        let mut cache = NoteListDisplayCache::default();
        let items_a = cache.ensure_items(1, &summaries, NoteSortBy::Mtime, UiLocale::En);
        let items_b = cache.ensure_items(1, &summaries, NoteSortBy::Mtime, UiLocale::En);
        assert!(Arc::ptr_eq(&items_a, &items_b));
        assert_eq!(cache.level1_rebuilds(), 1);
        assert!(!items_a[0].has_long_title);
        assert_eq!(items_a[0].title_display_units, 5);
        assert!(items_a[1].has_long_title);
        assert!(!items_a[2].has_long_title);
        assert_eq!(items_a[2].title_display_units, 8);
        assert!(items_a[3].has_long_title);
        assert_eq!(items_a[0].preview.as_ref(), "first line");
        assert_eq!(items_a[0].attachment_count_label.as_deref(), Some("2"));

        let (_, cols1, rows1, offsets1, ver1) = cache.ensure_card_grid(
            1,
            Arc::clone(&summaries),
            NoteSortBy::Mtime,
            SortDirection::Desc,
            UiLocale::En,
            320.0,
        );
        let (_, cols2, rows2, offsets2, ver2) = cache.ensure_card_grid(
            1,
            Arc::clone(&summaries),
            NoteSortBy::Mtime,
            SortDirection::Desc,
            UiLocale::En,
            325.0,
        );
        assert_eq!(cols1, 2);
        assert_eq!(cols2, 2);
        assert_eq!(ver1, 1);
        assert_eq!(ver2, 1);
        assert!(Arc::ptr_eq(&rows1, &rows2));
        assert!(Arc::ptr_eq(&offsets1, &offsets2));
        assert_eq!(cache.level1_rebuilds(), 1);
        assert_eq!(cache.level2_rebuilds(), 1);

        // Changing width across column threshold rebuilds L2 only, not L1.
        let (_, cols3, _, _, ver3) = cache.ensure_card_grid(
            1,
            summaries,
            NoteSortBy::Mtime,
            SortDirection::Desc,
            UiLocale::En,
            480.0,
        );
        assert_eq!(cols3, 3);
        assert_eq!(ver3, 2);
        assert_eq!(cache.level1_rebuilds(), 1);
        assert_eq!(cache.level2_rebuilds(), 2);

        assert_eq!(
            rows1[0],
            CardGridRow::MonthHeader {
                label: format_month_group(feb).into(),
                count: 1,
                display: format!("{} (1)", format_month_group(feb)).into(),
            }
        );
    }

    #[test]
    fn ensure_card_grid_stays_lazy_and_computes_exact_offsets() {
        let jan = 1_704_153_600;
        let feb = 1_706_832_000;
        let summaries = Arc::new(vec![
            sample_summary("n0", "Alpha", "clean 摘要", jan, jan),
            sample_summary("n1", "Beta", "two", jan, jan),
            sample_summary("n2", "Gamma", "three", jan, jan),
            sample_summary("n3", "Delta", "four", feb, feb),
        ]);
        let mut cache = NoteListDisplayCache::default();
        let (pool, cols, rows, offsets, _) = cache.ensure_card_grid(
            9,
            summaries,
            NoteSortBy::Mtime,
            SortDirection::Desc,
            UiLocale::ZhCn,
            320.0,
        );
        assert_eq!(cache.level1_rebuilds(), 0);
        assert_eq!(cols, 2);
        assert_eq!(rows.len(), 5);
        assert_eq!(offsets.len(), 6);
        assert_eq!(
            offsets.as_slice(),
            &[
                0.0,
                CARD_MONTH_HEADER_HEIGHT,
                CARD_MONTH_HEADER_HEIGHT + CARD_GRID_ROW_HEIGHT,
                2.0 * CARD_MONTH_HEADER_HEIGHT + CARD_GRID_ROW_HEIGHT,
                2.0 * CARD_MONTH_HEADER_HEIGHT + 2.0 * CARD_GRID_ROW_HEIGHT,
                2.0 * CARD_MONTH_HEADER_HEIGHT + 3.0 * CARD_GRID_ROW_HEIGHT,
            ]
        );
        assert_eq!(pool.get(0).preview.as_ref(), "clean 摘要");
    }

    #[test]
    fn year_month_from_epoch_matches_chrono_across_boundaries() {
        let samples = [
            -62_167_219_200, // 0000-01-01
            -2_208_988_800,  // 1900-01-01
            -2_203_891_201,  // 1900-02-28 23:59:59
            -1,              // 1969-12-31 23:59:59
            0,               // 1970-01-01
            951_782_400,     // 2000-02-29
            1_709_164_800,   // 2024-02-29
            1_709_251_199,   // 2024-02-29 23:59:59
            1_709_251_200,   // 2024-03-01
            4_107_542_400,   // 2100-03-01
            253_402_300_799, // 9999-12-31 23:59:59
            -62_167_219_201, // before year 0 (chrono fallback)
            253_402_300_800, // year 10000 (chrono fallback)
        ];
        for ts in samples {
            let expected =
                chrono::DateTime::from_timestamp(ts, 0).map(|dt| (dt.year(), dt.month()));
            assert_eq!(year_month_from_epoch(ts), expected, "mismatch for ts={ts}");
        }
    }

    #[test]
    fn normalize_brief_preview_non_ascii_fast_path_matches_slow_path() {
        assert_eq!(normalize_brief_preview("你好 世界", 160), "你好 世界");
        assert_eq!(normalize_brief_preview("你好  世界", 160), "你好 世界");
        assert_eq!(normalize_brief_preview("你好\u{00A0}世界", 160), "你好 世界");
        assert_eq!(normalize_brief_preview("你好\n世界", 160), "你好 世界");
        assert_eq!(normalize_brief_preview("你好世界", 3), "你好世…");
        assert_eq!(normalize_brief_preview("你好世界", 4), "你好世界");
    }

    #[test]
    fn snippet_pool_matches_eager_ensure_items() {
        let summaries = Arc::new(vec![
            sample_summary("n1", "Alpha Note", "First\nline   here", 1_740_000_000, 1_740_050_000),
            sample_summary("n2", "", "", 1_738_000_000, 1_738_000_000),
            sample_summary("n3", "长标题测试非常长的中文笔记标题超出十二个宽度", "简洁摘要", 1_735_000_000, 1_736_000_000),
        ]);
        let mut cache = NoteListDisplayCache::default();
        let eager = cache.ensure_items(7, &summaries, NoteSortBy::Ctime, UiLocale::ZhCn);
        let pool = cache.ensure_snippet_pool(7, Arc::clone(&summaries), NoteSortBy::Ctime, UiLocale::ZhCn);
        assert_eq!(pool.len(), eager.len());
        assert!(!pool.is_empty());
        for idx in 0..eager.len() {
            assert_eq!(pool.get(idx), &eager[idx], "row {idx} mismatch");
        }
        // Re-requesting with identical revision/sort/locale reuses same Arc.
        let pool2 = cache.ensure_snippet_pool(7, summaries, NoteSortBy::Ctime, UiLocale::ZhCn);
        assert!(Arc::ptr_eq(&pool, &pool2));
    }
}
