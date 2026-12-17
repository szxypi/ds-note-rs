//! Custom GPUI `Element` for [`TextInput`] handling soft-wrapping `WrappedLine` layout,
//! live Markdown syntax highlighting, active-line tint, multi-row selection, caret, and IME.

use crate::markdown_syntax::{active_paragraph_line_range, highlight_markdown_document};
use crate::text_input::{LineLayoutEntry, ShapedLineCache, TextInput};
use crate::text_input_runs::build_text_runs;
use crate::text_input_utf16::{clamp_byte_range, clamp_char_boundary};
use crate::theme::DsTheme;
use gpui::{
    App, Bounds, Element, ElementId, ElementInputHandler, Entity, GlobalElementId, Hsla, LayoutId,
    Pixels, Point, SharedString, Style, Window, WrappedLine, fill, point, px, size,
};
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

fn build_wrapped_lines(
    input: &TextInput,
    theme: &DsTheme,
    wrap_width: Option<Pixels>,
    line_height: Pixels,
    active_para: Option<(usize, usize)>,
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
    let display_full = if is_placeholder {
        input.placeholder.to_string()
    } else if input.masked {
        "•".repeat(input.text.chars().count())
    } else {
        input.text.clone()
    };
    let color = if is_placeholder { theme.muted_subtle } else { theme.text };
    let parts: Vec<&str> = if input.multiline && !is_placeholder {
        display_full.split('\n').collect()
    } else {
        vec![display_full.as_str()]
    };
    let mut offset = 0usize;
    let offsets: Vec<usize> = parts.iter().map(|p| { let s = offset; offset += p.len() + 1; s }).collect();
    let md_runs = (input.markdown_mode && !is_placeholder && !input.masked).then(|| {
        highlight_markdown_document(
            &parts, &offsets, color, input.font_weight, family,
            active_para, eff_marked.as_ref(), theme,
        )
    });
    let styled_slice = (!is_placeholder && !input.masked)
        .then_some(input.styled_runs.as_deref())
        .flatten()
        .map(Vec::as_slice);
    let mut lines = Vec::with_capacity(parts.len());
    let mut y_offset = px(0.0);
    for (idx, part) in parts.iter().enumerate() {
        let line_start = offsets[idx];
        let runs = if let Some(doc) = &md_runs {
            doc[idx].clone()
        } else {
            build_text_runs(
                part, line_start, color, input.font_weight, family,
                styled_slice, eff_marked.as_ref(), theme,
            )
        };
        let shaped_str: SharedString = if part.is_empty() { " ".into() } else { (*part).to_owned().into() };
        let wrapped: WrappedLine = window
            .text_system()
            .shape_text(shaped_str, font_size, &runs, wrap_width, None)
            .ok()
            .and_then(|mut v| if v.is_empty() { None } else { Some(v.swap_remove(0)) })
            .unwrap_or_default();
        let height = wrapped.size(line_height).height.max(line_height);
        lines.push(LineLayoutEntry { byte_range: line_start..(line_start + part.len()), line: wrapped, y_offset, height });
        y_offset += height;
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
    if let Some(cache) = &input.layout_cache
        && cache.matches_input(input, theme.mode, wrap_bits, active_para)
    {
        return (Arc::clone(&cache.lines), None);
    }
    let lines = build_wrapped_lines(input, theme, wrap_width, line_height, active_para, window);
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
                    input.layout_cache = Some(c);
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

        let mut sel_color = theme.primary;
        sel_color.a = if focused { 0.34 } else { 0.18 };
        let mut match_bg = theme.warning;
        match_bg.a = 0.28;
        let mut active_match_bg = theme.warning;
        active_match_bg.a = 0.68;
        let viewport_h = window.viewport_size().height;
        for (idx, entry) in prepaint.lines.iter().enumerate() {
            let origin = point(bounds.left(), bounds.top() + entry.y_offset);
            let is_active = cur_off >= entry.byte_range.start && cur_off <= entry.byte_range.end;
            let visible = origin.y + entry.height >= px(0.0) && origin.y <= viewport_h;
            if !visible && !(focused && (is_active || (prepaint.is_placeholder && idx == 0))) {
                continue;
            }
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
                state.layout_cache = Some(c);
            }
        });
    }
}
