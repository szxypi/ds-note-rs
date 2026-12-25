//! Custom GPUI `Element` for [`TextInput`] handling soft-wrapping `WrappedLine` layout,
//! live Markdown syntax highlighting, active-line tint, multi-row selection, caret, and IME.

use crate::markdown_syntax::{active_paragraph_line_range, highlight_markdown_line};
use crate::text_input::{LineLayoutEntry, LineStyleKey, ShapedLineCache, TextInput};
use crate::text_input_runs::build_text_runs;
use crate::text_input_utf16::{clamp_byte_range, clamp_char_boundary};
use crate::theme::DsTheme;
use gpui::{
    App, Bounds, Element, ElementId, ElementInputHandler, Entity, GlobalElementId, Hsla, LayoutId,
    Pixels, Point, SharedString, Style, Window, fill, point, px, size,
};
use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;

/// GPUI [`Element`] that lays out, paints, and registers [`ElementInputHandler`] for [`TextInput`].
pub struct TextElement {
    input: Entity<TextInput>,
}

impl TextElement {
    pub fn new(input: Entity<TextInput>) -> Self {
        Self { input }
    }
}

pub struct PrepaintState {
    lines: Arc<Vec<LineLayoutEntry>>,
    line_height: Pixels,
    cursor_offset: usize,
    selected_range: Range<usize>,
    marked_range: Option<Range<usize>>,
    search_highlights: Vec<Range<usize>>,
    active_search_highlight: Option<Range<usize>>,
    is_placeholder: bool,
    masked: bool,
    markdown_mode: bool,
    cache_snapshot: Option<ShapedLineCache>,
}

fn compute_focus_para(input: &TextInput) -> Option<(usize, usize)> {
    if !input.markdown_mode || !input.focus_mode || input.masked || input.text.is_empty() {
        return None;
    }
    if !input.multiline {
        return Some((0, 0));
    }
    let lines: Vec<&str> = input.text.split('\n').collect();
    let cur = clamp_char_boundary(&input.text, input.cursor_offset());
    let cursor_line = input.text[..cur].bytes().filter(|&b| b == b'\n').count();
    Some(active_paragraph_line_range(&lines, cursor_line))
}

pub(crate) fn split_display_lines(
    display_full: &str,
    multiline: bool,
    is_placeholder: bool,
) -> Vec<&str> {
    if !is_placeholder && (multiline || display_full.contains('\n')) {
        display_full.split('\n').collect()
    } else {
        vec![display_full]
    }
}

/// Counts leading and trailing lines of `parts` whose text matches `prev` line for line.
fn unchanged_line_counts(prev: &[LineLayoutEntry], parts: &[&str]) -> (usize, usize) {
    let same = |entry: &LineLayoutEntry, part: &str| {
        entry.byte_range.len() == part.len() && (part.is_empty() || entry.line.text.as_ref() == part)
    };
    let prefix = prev.iter().zip(parts).take_while(|(e, p)| same(e, p)).count();
    let suffix = prev[prefix..]
        .iter()
        .rev()
        .zip(parts[prefix..].iter().rev())
        .take_while(|(e, p)| same(e, p))
        .count();
    (prefix, suffix)
}

/// Returns `true` when `entry` occupies one row and also fits `wrap_width` on one row.
fn stays_on_one_row(entry: &LineLayoutEntry, wrap_width: Option<Pixels>) -> bool {
    entry.line.wrap_boundaries().is_empty()
        && wrap_width.is_none_or(|w| entry.line.unwrapped_layout.width + px(1.0) <= w)
}

/// Shapes every line of `input`, reusing lines of `prev` whose text and highlight inputs are unchanged.
///
/// Unless `same_width`, `prev` was wrapped at another width and only its unwrapped lines carry over.
#[allow(clippy::too_many_arguments)]
fn build_wrapped_lines(
    input: &TextInput,
    theme: &DsTheme,
    wrap_width: Option<Pixels>,
    line_height: Pixels,
    active_para: Option<(usize, usize)>,
    prev: &[LineLayoutEntry],
    same_width: bool,
    window: &Window,
) -> Arc<Vec<LineLayoutEntry>> {
    let font_size = px(input.font_size);
    let family = if input.borderless && input.should_wrap() {
        theme.reading_family(input.font_family.as_deref())
    } else {
        input.font_family.as_deref()
    };
    let is_placeholder = input.text.is_empty();
    let eff_marked: Option<Range<usize>> = if is_placeholder {
        None
    } else if input.masked {
        input.marked_range.as_ref().and_then(|r| {
            let clamped = clamp_byte_range(&input.text, r.clone());
            let dot = "•".len();
            let ms = input.text[..clamped.start].chars().count() * dot;
            let me = input.text[..clamped.end].chars().count() * dot;
            (me > ms).then_some(ms..me)
        })
    } else {
        input
            .marked_range
            .as_ref()
            .map(|r| clamp_byte_range(&input.text, r.clone()))
            .filter(|r| !r.is_empty())
    };
    let display_full: Cow<'_, str> = if is_placeholder {
        Cow::Borrowed(input.placeholder.as_ref())
    } else if input.masked {
        Cow::Owned("•".repeat(input.text.chars().count()))
    } else {
        Cow::Borrowed(&input.text)
    };
    let color = if is_placeholder { theme.muted_subtle } else { theme.text };
    let parts = split_display_lines(&display_full, input.multiline, is_placeholder);
    let highlight_md = input.markdown_mode && !is_placeholder && !input.masked;
    let styled_slice = (!is_placeholder && !input.masked)
        .then_some(input.styled_runs.as_deref())
        .flatten()
        .map(Vec::as_slice);
    let (prefix, suffix) = unchanged_line_counts(prev, &parts);
    let suffix_start = parts.len() - suffix;
    let mut lines = Vec::with_capacity(parts.len());
    let mut y_offset = px(0.0);
    let mut line_start = 0usize;
    let mut fence = None;
    for (idx, part) in parts.iter().enumerate() {
        let line_end = line_start + part.len();
        let mut style = LineStyleKey {
            fence_in: fence,
            fence_out: fence,
            dimmed: highlight_md && active_para.is_some_and(|(s, e)| !(s..=e).contains(&idx)),
            marked: eff_marked.as_ref().is_some_and(|m| m.end > line_start && m.start < line_end),
        };
        let reused = if idx < prefix {
            prev.get(idx)
        } else if idx >= suffix_start {
            prev.get(prev.len() - (parts.len() - idx))
        } else {
            None
        }
        .filter(|e| {
            !style.marked
                && !e.style.marked
                && e.style.fence_in == style.fence_in
                && e.style.dimmed == style.dimmed
                && (same_width || stays_on_one_row(e, wrap_width))
        });
        let (line, height) = if let Some(entry) = reused {
            style.fence_out = entry.style.fence_out;
            (Arc::clone(&entry.line), entry.height)
        } else {
            let runs = if highlight_md {
                highlight_markdown_line(
                    part, line_start, color, input.font_weight, family,
                    &mut style.fence_out, style.dimmed, eff_marked.as_ref(), theme,
                )
            } else {
                build_text_runs(
                    part, line_start, color, input.font_weight, family,
                    styled_slice, eff_marked.as_ref(), theme,
                )
            };
            let shaped_str: SharedString = if part.is_empty() { " ".into() } else { (*part).to_owned().into() };
            let wrapped = window
                .text_system()
                .shape_text(shaped_str, font_size, &runs, wrap_width, None)
                .ok()
                .and_then(|mut v| if v.is_empty() { None } else { Some(v.swap_remove(0)) })
                .unwrap_or_default();
            let height = wrapped.size(line_height).height.max(line_height);
            (Arc::new(wrapped), height)
        };
        fence = style.fence_out;
        lines.push(LineLayoutEntry { byte_range: line_start..line_end, line, y_offset, height, style });
        y_offset += height;
        line_start = line_end + 1;
    }
    Arc::new(lines)
}

/// Use the same metrics for layout, cursor placement and drawing.
fn line_height_for(input: &TextInput, theme: Option<&DsTheme>) -> Pixels {
    if input.borderless && input.should_wrap() {
        let leading = if input.font_weight == gpui::FontWeight::BOLD {
            1.4
        } else {
            theme.map_or(1.72, DsTheme::body_leading)
        };
        px(input.font_size * leading)
    } else {
        px((input.font_size * 1.65).max(22.0))
    }
}

fn resolve_lines_with_cache(
    input: &TextInput,
    theme: &DsTheme,
    wrap_width: Option<Pixels>,
    line_height: Pixels,
    window: &Window,
) -> (Arc<Vec<LineLayoutEntry>>, Option<ShapedLineCache>) {
    let wrap_bits = wrap_width.map(|w| f32::from(w).to_bits());
    let active_para = compute_focus_para(input);
    if let Some(cache) =
        input.layout_cache.iter().find(|c| c.matches_input(input, theme.mode, wrap_bits, active_para))
    {
        return (Arc::clone(&cache.lines), None);
    }
    let line_reusable = !input.masked
        && !input.text.is_empty()
        && (input.markdown_mode || input.styled_runs.is_none());
    let prev = input
        .layout_cache
        .closest(wrap_bits)
        .filter(|c| line_reusable && c.can_reuse_lines(input, theme.mode, line_height));
    let prev_lines = prev.map_or(&[][..], |c| c.lines.as_slice());
    let same_width = prev.is_some_and(|c| c.wrap_width_bits == wrap_bits);
    let lines = build_wrapped_lines(
        input, theme, wrap_width, line_height, active_para, prev_lines, same_width, window,
    );
    let cache = ShapedLineCache {
        text_rev: input.text_rev,
        theme_mode: theme.mode,
        font_size_bits: input.font_size.to_bits(),
        font_family: input.font_family.clone(),
        marked_range: input.marked_range.clone().filter(|_| !input.text.is_empty()),
        wrap_width_bits: wrap_bits,
        markdown_mode: input.markdown_mode,
        focus_mode: input.focus_mode,
        active_para,
        lines: Arc::clone(&lines),
        font_weight: input.font_weight,
        line_height,
        line_reusable,
    };
    (lines, Some(cache))
}

#[allow(clippy::too_many_arguments)]
fn paint_line_selection(
    origin: Point<Pixels>,
    max_width: Pixels,
    lh: Pixels,
    entry: &LineLayoutEntry,
    sel_start: usize,
    sel_end: usize,
    color: Hsla,
    window: &mut Window,
) {
    let (ls, le) = (entry.byte_range.start, entry.byte_range.end);
    if ls == le && sel_start <= ls && sel_end > le {
        window.paint_quad(fill(Bounds::new(origin, size(px(6.0), lh)), color));
        return;
    }
    if sel_end <= ls || sel_start >= le {
        return;
    }
    let p1 = entry.line.position_for_index(sel_start.max(ls) - ls, lh).unwrap_or_default();
    let p2 = entry.line.position_for_index(sel_end.min(le) - ls, lh).unwrap_or(p1);
    if (p2.y - p1.y).abs() < px(0.5) {
        let end_x = if sel_end > le {
            (p2.x + px(6.0)).min(max_width)
        } else {
            p2.x
        };
        if end_x > p1.x {
            window.paint_quad(fill(Bounds::new(point(origin.x + p1.x, origin.y + p1.y), size(end_x - p1.x, lh)), color));
        }
    } else if p2.y > p1.y {
        let first_w = (max_width - p1.x).max(px(0.0));
        if first_w > px(0.0) {
            window.paint_quad(fill(Bounds::new(point(origin.x + p1.x, origin.y + p1.y), size(first_w, lh)), color));
        }
        let mut row_y = p1.y + lh;
        while row_y + px(0.5) < p2.y {
            window.paint_quad(fill(Bounds::new(point(origin.x, origin.y + row_y), size(max_width, lh)), color));
            row_y += lh;
        }
        let end_x = if sel_end > le {
            (p2.x + px(6.0)).min(max_width)
        } else {
            p2.x
        };
        if end_x > px(0.0) {
            window.paint_quad(fill(Bounds::new(point(origin.x, origin.y + p2.y), size(end_x, lh)), color));
        }
    }
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> { None }
    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> { None }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let input = self.input.read(cx);
        let mut style = Style::default();
        style.size.width = gpui::relative(1.0).into();
        if !input.should_wrap() {
            style.size.height = line_height_for(input, None).into();
            return (window.request_layout(style, [], cx), ());
        }
        let input_entity = self.input.clone();
        let layout_id = window.request_measured_layout(style, move |known, avail, window, cx| {
            let raw_w = known.width.or(match avail.width {
                gpui::AvailableSpace::Definite(w) => Some(w),
                gpui::AvailableSpace::MinContent | gpui::AvailableSpace::MaxContent => None,
            });
            let wrap_w = raw_w.unwrap_or(px(760.0)).max(px(40.0));
            let measured_w = raw_w.unwrap_or(wrap_w);
            let theme = cx.try_global::<DsTheme>().cloned().unwrap_or_default();
            input_entity.update(cx, |input, _| {
                let lh = line_height_for(input, Some(&theme));
                let (lines, new_cache) = resolve_lines_with_cache(input, &theme, Some(wrap_w), lh, window);
                if let Some(c) = new_cache {
                    input.layout_cache.store(c);
                }
                input.last_lines = Arc::clone(&lines);
                input.last_line_height = lh;
                let total_h = lines.last().map_or(lh, |e| e.y_offset + e.height);
                size(measured_w, total_h.max(lh))
            })
        });
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let theme = cx.try_global::<DsTheme>().cloned().unwrap_or_default();
        let (lines, line_height, cache_snapshot, has_pending_click) = {
            let input = self.input.read(cx);
            let line_height = line_height_for(input, Some(&theme));
            let wrap_width = input.should_wrap().then(|| bounds.size.width.max(px(40.0)));
            let (lines, cache_snapshot) =
                resolve_lines_with_cache(input, &theme, wrap_width, line_height, window);
            (
                lines,
                line_height,
                cache_snapshot,
                input.pending_click_pos.is_some(),
            )
        };
        if has_pending_click {
            let lines_c = Arc::clone(&lines);
            let fh = self.input.update(cx, |state, _| {
                state.last_bounds = Some(bounds);
                state.last_lines = lines_c;
                state.last_line_height = line_height;
                state.marked_range = None;
                if let Some(pos) = state.pending_click_pos.take()
                    && let Some(idx) = state.byte_index_for_point(pos)
                {
                    state.selected_range = idx..idx;
                    state.selection_reversed = false;
                }
                state.focus_handle.clone()
            });
            window.notify_text_selection_changed(&fh);
            window.invalidate_character_coordinates();
        }
        let input = self.input.read(cx);
        PrepaintState {
            lines,
            line_height,
            cursor_offset: input.cursor_offset(),
            selected_range: input.selected_range.clone(),
            marked_range: input.marked_range.clone(),
            search_highlights: input.search_highlights.clone(),
            active_search_highlight: input.active_search_highlight.clone(),
            is_placeholder: input.text.is_empty(),
            masked: input.masked,
            markdown_mode: input.markdown_mode,
            cache_snapshot,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let theme = cx.try_global::<DsTheme>().cloned().unwrap_or_default();
        let focus_handle = self.input.read(cx).focus_handle.clone();
        let focused = window.is_window_active() && focus_handle.is_focused(window);
        window.handle_input(&focus_handle, ElementInputHandler::new(bounds, self.input.clone()), cx);

        let lh = prepaint.line_height;
        let (mut sel_start, mut sel_end, mut cur_off) =
            (prepaint.selected_range.start, prepaint.selected_range.end, prepaint.cursor_offset);
        if prepaint.masked && !prepaint.is_placeholder {
            let txt = &self.input.read(cx).text;
            let dot = "•".len();
            sel_start = txt[..clamp_char_boundary(txt, sel_start)].chars().count() * dot;
            sel_end = txt[..clamp_char_boundary(txt, sel_end)].chars().count() * dot;
            cur_off = txt[..clamp_char_boundary(txt, cur_off)].chars().count() * dot;
        }

        let sel_color = theme.selection_bg(focused);
        let match_bg = theme.match_bg(false);
        let active_match_bg = theme.match_bg(true);
        let clip = window.content_mask().bounds;
        let first_visible = prepaint
            .lines
            .partition_point(|e| bounds.top() + e.y_offset + e.height < clip.top());
        for (idx, entry) in prepaint.lines.iter().enumerate().skip(first_visible) {
            let origin = point(bounds.left(), bounds.top() + entry.y_offset);
            if origin.y > clip.bottom() {
                break;
            }
            let is_active = cur_off >= entry.byte_range.start && cur_off <= entry.byte_range.end;
            if focused && prepaint.markdown_mode && is_active {
                let mut active_bg = theme.primary_soft;
                active_bg.a *= 0.35;
                window.paint_quad(fill(Bounds::new(origin, size(bounds.size.width, entry.height)), active_bg));
            }
            let _ = entry.line.paint_background(origin, lh, gpui::TextAlign::Left, None, window, cx);
            if !prepaint.is_placeholder && !prepaint.masked && !prepaint.search_highlights.is_empty() {
                let first_hr = prepaint
                    .search_highlights
                    .partition_point(|hr| hr.end <= entry.byte_range.start);
                for hr in &prepaint.search_highlights[first_hr..] {
                    if hr.start >= entry.byte_range.end {
                        break;
                    }
                    paint_line_selection(origin, bounds.size.width, lh, entry, hr.start, hr.end, match_bg, window);
                }
                if let Some(active_hr) = &prepaint.active_search_highlight
                    && active_hr.end > entry.byte_range.start
                    && active_hr.start < entry.byte_range.end
                {
                    paint_line_selection(
                        origin,
                        bounds.size.width,
                        lh,
                        entry,
                        active_hr.start,
                        active_hr.end,
                        active_match_bg,
                        window,
                    );
                }
            }
            if !prepaint.is_placeholder && sel_start < sel_end {
                paint_line_selection(origin, bounds.size.width, lh, entry, sel_start, sel_end, sel_color, window);
            }
            let _ = entry.line.paint(origin, lh, gpui::TextAlign::Left, None, window, cx);
            if focused && ((prepaint.is_placeholder && idx == 0) || (!prepaint.is_placeholder && is_active)) {
                let rel = if prepaint.is_placeholder { 0 } else { (cur_off - entry.byte_range.start).min(entry.byte_range.len()) };
                let cpos = entry.line.position_for_index(rel, lh).unwrap_or_default();
                if sel_start == sel_end || prepaint.marked_range.is_some() {
                    // Keep the caret inside a full line without reserving space on every wrapped line.
                    let x = (origin.x + cpos.x).min(bounds.right() - px(1.5)).max(origin.x);
                    window.paint_quad(fill(
                        Bounds::new(point(x, origin.y + cpos.y + px(1.5)), size(px(1.5), lh - px(3.0))),
                        theme.primary,
                    ));
                }
            }
        }

        let lines = Arc::clone(&prepaint.lines);
        let cache_snapshot = prepaint.cache_snapshot.take();
        self.input.update(cx, |state, _| {
            state.last_bounds = Some(bounds);
            state.last_lines = lines;
            state.last_line_height = lh;
            if let Some(c) = cache_snapshot {
                state.layout_cache.store(c);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{split_display_lines, unchanged_line_counts};
    use crate::text_input::{LineLayoutEntry, LineStyleKey};
    use gpui::{WrappedLine, px};
    use std::sync::Arc;

    /// Mirrors the layout pass, which shapes an empty line as a single space.
    fn laid_out(parts: &[&str]) -> Vec<LineLayoutEntry> {
        let mut start = 0;
        parts
            .iter()
            .map(|part| {
                let mut line = WrappedLine::default();
                line.text = if part.is_empty() { " ".into() } else { (*part).to_owned().into() };
                let byte_range = start..start + part.len();
                start = byte_range.end + 1;
                LineLayoutEntry {
                    byte_range,
                    line: Arc::new(line),
                    y_offset: px(0.0),
                    height: px(0.0),
                    style: LineStyleKey::default(),
                }
            })
            .collect()
    }

    #[test]
    fn unchanged_line_counts_brackets_the_edited_lines() {
        let prev = laid_out(&["a", "", "b", "c"]);
        assert_eq!(unchanged_line_counts(&prev, &["a", "", "b", "c"]), (4, 0));
        assert_eq!(unchanged_line_counts(&prev, &["a", "", "b!", "c"]), (2, 1));
        assert_eq!(unchanged_line_counts(&prev, &["a", "", "x", "b", "c"]), (2, 2));
        assert_eq!(unchanged_line_counts(&prev, &["a", "c"]), (1, 1));
        // An empty line and a one-space line are shaped alike but span different bytes.
        assert_eq!(unchanged_line_counts(&prev, &["a", " ", "b", "c"]), (1, 2));
        // Repeated lines are never claimed by both ends.
        assert_eq!(unchanged_line_counts(&laid_out(&["x", "x", "x"]), &["x", "x"]), (2, 0));
        assert_eq!(unchanged_line_counts(&[], &["a"]), (0, 0));
    }

    #[test]
    fn split_display_lines_keeps_embedded_newlines_in_single_line_blocks() {
        assert_eq!(split_display_lines("user\npass", false, false), vec!["user", "pass"]);
        assert_eq!(split_display_lines("a\n\nb", false, false), vec!["a", "", "b"]);
        assert_eq!(split_display_lines("single", false, false), vec!["single"]);
        assert_eq!(split_display_lines("ph\nline", false, true), vec!["ph\nline"]);
        assert_eq!(split_display_lines("a\nb", true, false), vec!["a", "b"]);
    }
}
