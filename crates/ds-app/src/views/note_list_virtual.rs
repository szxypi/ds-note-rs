//! Custom virtualized note list (`NoteVirtualList`), smooth scroll state, and cached text
//! shaping element (`CachedNoteText`) built directly on GPUI's `LineLayout` APIs.

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, CursorStyle, DecorationRun,
    DispatchPhase, Element, ElementId, FontWeight, GlobalElementId, Hitbox, HitboxBehavior, Hsla,
    InspectorElementId, LayoutId, LineLayout, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, ScrollDelta, ScrollEvent, SharedString, Size,
    Style, TextAlign, TextRun, Window, fill, point, px, relative, size,
};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Calibrated pixel step per wheel line for Snippet mode (`112px` rows).
pub(crate) const SNIPPET_SCROLL_LINE_PX: f32 = 40.0;
/// Calibrated pixel step per wheel line for Card mode (`128px` rows).
pub(crate) const CARD_SCROLL_LINE_PX: f32 = 44.0;
/// Calibrated pixel step per wheel line for Title mode (`40px` rows).
pub(crate) const TITLE_SCROLL_LINE_PX: f32 = 28.0;

const WHEEL_PAGE_SCROLL_THRESHOLD: f32 = 100.0;
const WHEEL_STREAK_WINDOW: Duration = Duration::from_millis(110);
const WHEEL_ACCEL_MULTIPLIERS: [f32; 6] = [1.0, 1.15, 1.35, 1.6, 1.9, 2.2];
const ANIM_TIME_CONSTANT_SECS: f32 = 0.038;
const ANIM_MIN_DT_SECS: f32 = 0.001;
const ANIM_MAX_DT_SECS: f32 = 0.033;
const ANIM_SNAP_EPSILON: f32 = 0.5;
const BOUNDARY_EPSILON: f32 = 0.01;

const SCROLLBAR_RIGHT_INSET: f32 = 5.0;
const SCROLLBAR_TRACK_WIDTH: f32 = 10.0;
const SCROLLBAR_VERT_MARGIN: f32 = 4.0;
const SCROLLBAR_MIN_THUMB_HEIGHT: f32 = 32.0;
const SCROLLBAR_THUMB_IDLE_WIDTH: f32 = 4.0;
const SCROLLBAR_THUMB_ACTIVE_WIDTH: f32 = 6.0;
/// Right-side space removed from every row while the scrollbar is visible. Together with the
/// row's own horizontal padding (at least `6px`) it keeps row cards clear of the widest thumb.
const SCROLLBAR_GUTTER: f32 = 8.0;

const TEXT_CACHE_MAX_ENTRIES: usize = 1024;
const SINGLE_LINE_MAX_DISPLAY_UNITS: usize = 256;

#[derive(Debug, Default)]
struct ScrollInner {
    scroll_y: f32,
    target_y: f32,
    animating: bool,
    last_frame_at: Option<Instant>,
    last_wheel_at: Option<Instant>,
    last_wheel_dir: i8,
    wheel_streak: usize,
    viewport_h: f32,
    content_h: f32,
    scrollbar_hovered: bool,
    drag_grab_y: Option<f32>,
}

/// Computed overlay scrollbar geometry in window coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ScrollbarGeometry {
    pub track_bounds: Bounds<Pixels>,
    pub thumb_bounds: Bounds<Pixels>,
    pub thumb_h: f32,
    pub thumb_w: f32,
}

/// Shared scroll physics and scrollbar interaction state for one virtualized note list mode.
#[derive(Debug, Clone, Default)]
pub struct NoteListScrollState {
    inner: Rc<RefCell<ScrollInner>>,
}

impl NoteListScrollState {
    /// Creates a new scroll state positioned at the top.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Resets offset, animation, acceleration streak, and drag state to the top.
    pub fn reset(&self) {
        let mut s = self.inner.borrow_mut();
        s.scroll_y = 0.0;
        s.target_y = 0.0;
        s.animating = false;
        s.last_frame_at = None;
        s.last_wheel_at = None;
        s.last_wheel_dir = 0;
        s.wheel_streak = 0;
        s.scrollbar_hovered = false;
        s.drag_grab_y = None;
    }

    /// Returns the current vertical scroll offset in logical pixels.
    #[must_use]
    pub fn scroll_y(&self) -> f32 {
        self.inner.borrow().scroll_y
    }

    /// Updates viewport/content extents and clamps both current and target scroll offsets.
    pub fn clamp_to_bounds(&self, content_h: f32, viewport_h: f32) {
        let mut s = self.inner.borrow_mut();
        s.content_h = if content_h.is_finite() {
            content_h.max(0.0)
        } else {
            0.0
        };
        s.viewport_h = if viewport_h.is_finite() {
            viewport_h.max(0.0)
        } else {
            0.0
        };
        let max_scroll = (s.content_h - s.viewport_h).max(0.0);
        if !s.scroll_y.is_finite() {
            s.scroll_y = 0.0;
        }
        if !s.target_y.is_finite() {
            s.target_y = 0.0;
        }
        s.scroll_y = s.scroll_y.clamp(0.0, max_scroll);
        s.target_y = s.target_y.clamp(0.0, max_scroll);
        if max_scroll <= BOUNDARY_EPSILON {
            s.animating = false;
            s.last_frame_at = None;
            s.scrollbar_hovered = false;
            s.drag_grab_y = None;
        }
    }

    /// Applies a pixel or line scroll delta. Returns `true` only when scroll state changed.
    pub fn apply_scroll_delta(&self, delta: ScrollDelta, line_px: f32, now: Instant) -> bool {
        let mut s = self.inner.borrow_mut();
        let max_scroll = (s.content_h - s.viewport_h).max(0.0);
        if max_scroll <= BOUNDARY_EPSILON {
            return false;
        }

        match delta {
            ScrollDelta::Pixels(pt) => {
                let dy = f32::from(pt.y);
                if !dy.is_finite() || dy.abs() < BOUNDARY_EPSILON {
                    return false;
                }
                let next = (s.scroll_y - dy).clamp(0.0, max_scroll);
                if (next - s.scroll_y).abs() < BOUNDARY_EPSILON && !s.animating {
                    return false;
                }
                s.scroll_y = next;
                s.target_y = next;
                s.animating = false;
                s.last_frame_at = None;
                s.last_wheel_at = None;
                s.last_wheel_dir = 0;
                s.wheel_streak = 0;
                true
            }
            ScrollDelta::Lines(pt) => {
                let ly = pt.y;
                if !ly.is_finite() || !line_px.is_finite() || ly.abs() < BOUNDARY_EPSILON {
                    return false;
                }
                // Positive line delta scrolls up (toward smaller scroll_y).
                let dir: i8 = if ly > 0.0 { -1 } else { 1 };
                let raw_step = if ly.abs() > WHEEL_PAGE_SCROLL_THRESHOLD {
                    // Guard Windows WHEEL_PAGESCROLL (u32::MAX) style huge line deltas.
                    -ly.signum() * (s.viewport_h * 0.85).max(line_px * 3.0)
                } else {
                    let same_streak = s.last_wheel_dir == dir
                        && s.last_wheel_at
                            .is_some_and(|prev| now.saturating_duration_since(prev) < WHEEL_STREAK_WINDOW);
                    if same_streak {
                        s.wheel_streak = (s.wheel_streak + 1).min(WHEEL_ACCEL_MULTIPLIERS.len() - 1);
                    } else {
                        s.wheel_streak = 0;
                    }
                    s.last_wheel_at = Some(now);
                    s.last_wheel_dir = dir;
                    -ly * line_px * WHEEL_ACCEL_MULTIPLIERS[s.wheel_streak]
                };

                let base = if s.animating { s.target_y } else { s.scroll_y };
                let next_target = (base + raw_step).clamp(0.0, max_scroll);
                if (next_target - s.scroll_y).abs() < BOUNDARY_EPSILON
                    && (next_target - s.target_y).abs() < BOUNDARY_EPSILON
                {
                    return false;
                }
                s.target_y = next_target;
                if !s.animating {
                    s.last_frame_at = Some(now);
                }
                s.animating = true;
                true
            }
        }
    }

    /// Advances smooth wheel interpolation. Returns `true` while further animation frames are needed.
    pub fn advance_animation(&self, now: Instant) -> bool {
        let mut s = self.inner.borrow_mut();
        if !s.animating {
            return false;
        }
        let max_scroll = (s.content_h - s.viewport_h).max(0.0);
        s.target_y = s.target_y.clamp(0.0, max_scroll);
        let diff = s.target_y - s.scroll_y;
        if diff.abs() < ANIM_SNAP_EPSILON {
            s.scroll_y = s.target_y;
            s.animating = false;
            s.last_frame_at = None;
            return false;
        }
        let dt = s
            .last_frame_at
            .map_or(1.0 / 60.0, |prev| now.saturating_duration_since(prev).as_secs_f32())
            .clamp(ANIM_MIN_DT_SECS, ANIM_MAX_DT_SECS);
        s.last_frame_at = Some(now);
        let alpha = 1.0 - (-dt / ANIM_TIME_CONSTANT_SECS).exp();
        s.scroll_y = (s.scroll_y + diff * alpha).clamp(0.0, max_scroll);
        if (s.target_y - s.scroll_y).abs() < ANIM_SNAP_EPSILON {
            s.scroll_y = s.target_y;
            s.animating = false;
            s.last_frame_at = None;
            return false;
        }
        true
    }

    /// Computes overlay scrollbar geometry, or `None` if content fits inside `bounds`.
    #[must_use]
    pub(crate) fn scrollbar_geometry(&self, bounds: Bounds<Pixels>) -> Option<ScrollbarGeometry> {
        let s = self.inner.borrow();
        let viewport_h = f32::from(bounds.size.height);
        if s.content_h <= viewport_h + BOUNDARY_EPSILON || viewport_h <= 2.0 * SCROLLBAR_VERT_MARGIN {
            return None;
        }
        let track_h = (viewport_h - 2.0 * SCROLLBAR_VERT_MARGIN).max(1.0);
        let ratio = (viewport_h / s.content_h).clamp(0.0, 1.0);
        let thumb_h = (track_h * ratio).clamp(SCROLLBAR_MIN_THUMB_HEIGHT.min(track_h), track_h);
        let max_scroll = (s.content_h - viewport_h).max(BOUNDARY_EPSILON);
        let max_thumb_travel = (track_h - thumb_h).max(0.0);
        let scroll_ratio = (s.scroll_y / max_scroll).clamp(0.0, 1.0);
        let thumb_offset_y = scroll_ratio * max_thumb_travel;

        let track_x = f32::from(bounds.origin.x) + f32::from(bounds.size.width)
            - SCROLLBAR_RIGHT_INSET
            - SCROLLBAR_TRACK_WIDTH;
        let track_y = f32::from(bounds.origin.y) + SCROLLBAR_VERT_MARGIN;
        let thumb_w = if s.scrollbar_hovered || s.drag_grab_y.is_some() {
            SCROLLBAR_THUMB_ACTIVE_WIDTH
        } else {
            SCROLLBAR_THUMB_IDLE_WIDTH
        };
        let thumb_x = track_x + SCROLLBAR_TRACK_WIDTH - thumb_w;

        Some(ScrollbarGeometry {
            track_bounds: Bounds {
                origin: point(px(track_x), px(track_y)),
                size: size(px(SCROLLBAR_TRACK_WIDTH), px(track_h)),
            },
            thumb_bounds: Bounds {
                origin: point(px(thumb_x), px(track_y + thumb_offset_y)),
                size: size(px(thumb_w), px(thumb_h)),
            },
            thumb_h,
            thumb_w,
        })
    }

    /// Maps a pointer Y coordinate during scrollbar drag into a clamped `scroll_y`.
    #[must_use]
    pub fn scroll_y_for_thumb_top(
        &self,
        mouse_y: f32,
        track_bounds: Bounds<Pixels>,
        thumb_h: f32,
        grab_y: f32,
    ) -> f32 {
        let s = self.inner.borrow();
        if !mouse_y.is_finite() || !grab_y.is_finite() || !thumb_h.is_finite() {
            return if s.scroll_y.is_finite() {
                s.scroll_y
            } else {
                0.0
            };
        }
        let max_scroll = (s.content_h - s.viewport_h).max(0.0);
        let track_top = f32::from(track_bounds.origin.y);
        let track_h = f32::from(track_bounds.size.height);
        let max_thumb_travel = (track_h - thumb_h).max(0.0);
        if max_thumb_travel <= BOUNDARY_EPSILON || max_scroll <= BOUNDARY_EPSILON {
            return 0.0;
        }
        let thumb_top = (mouse_y - grab_y - track_top).clamp(0.0, max_thumb_travel);
        (thumb_top / max_thumb_travel) * max_scroll
    }

    fn set_scrollbar_hovered(&self, hovered: bool) -> bool {
        let mut s = self.inner.borrow_mut();
        if s.scrollbar_hovered == hovered {
            return false;
        }
        s.scrollbar_hovered = hovered;
        true
    }

    fn is_dragging(&self) -> bool {
        self.inner.borrow().drag_grab_y.is_some()
    }

    fn start_drag_or_jump(&self, mouse_y: f32, sb: ScrollbarGeometry) -> bool {
        let thumb_top = f32::from(sb.thumb_bounds.origin.y);
        let thumb_bottom = thumb_top + sb.thumb_h;
        let grab_y = if mouse_y >= thumb_top && mouse_y <= thumb_bottom {
            mouse_y - thumb_top
        } else {
            sb.thumb_h * 0.5
        };
        let next_y = self.scroll_y_for_thumb_top(mouse_y, sb.track_bounds, sb.thumb_h, grab_y);
        let mut s = self.inner.borrow_mut();
        s.drag_grab_y = Some(grab_y);
        s.animating = false;
        s.last_frame_at = None;
        s.scroll_y = next_y;
        s.target_y = next_y;
        true
    }

    fn drag_to(&self, mouse_y: f32, track_bounds: Bounds<Pixels>, thumb_h: f32) -> bool {
        let grab_y = match self.inner.borrow().drag_grab_y {
            Some(g) => g,
            None => return false,
        };
        let next_y = self.scroll_y_for_thumb_top(mouse_y, track_bounds, thumb_h, grab_y);
        let mut s = self.inner.borrow_mut();
        if (next_y - s.scroll_y).abs() < BOUNDARY_EPSILON {
            return false;
        }
        s.scroll_y = next_y;
        s.target_y = next_y;
        s.animating = false;
        s.last_frame_at = None;
        true
    }

    fn end_drag(&self) -> bool {
        let mut s = self.inner.borrow_mut();
        s.drag_grab_y.take().is_some()
    }
}

/// Row layout geometry for [`NoteVirtualList`].
#[derive(Debug, Clone)]
pub(crate) enum NoteListRowGeometry {
    Uniform { count: usize, row_height: f32 },
    PrefixOffsets { offsets: Arc<Vec<f32>> },
}

impl NoteListRowGeometry {
    #[must_use]
    pub fn row_count(&self) -> usize {
        match self {
            Self::Uniform { count, .. } => *count,
            Self::PrefixOffsets { offsets } => offsets.len().saturating_sub(1),
        }
    }

    #[must_use]
    pub fn content_height(&self) -> f32 {
        match self {
            Self::Uniform { count, row_height } => (*count as f32) * (*row_height).max(0.0),
            Self::PrefixOffsets { offsets } => offsets.last().copied().unwrap_or(0.0),
        }
    }

    #[must_use]
    pub fn row_span(&self, idx: usize) -> (f32, f32) {
        match self {
            Self::Uniform { row_height, .. } => ((idx as f32) * *row_height, *row_height),
            Self::PrefixOffsets { offsets } => {
                let top = offsets.get(idx).copied().unwrap_or(0.0);
                let bottom = offsets.get(idx + 1).copied().unwrap_or(top);
                (top, (bottom - top).max(0.0))
            }
        }
    }

    #[must_use]
    pub fn visible_range(&self, scroll_y: f32, viewport_h: f32) -> Range<usize> {
        let count = self.row_count();
        if count == 0 || viewport_h <= 0.0 {
            return 0..0;
        }
        let top_y = scroll_y.max(0.0);
        let bottom_y = top_y + viewport_h;
        match self {
            Self::Uniform { row_height, .. } => {
                let rh = (*row_height).max(1.0);
                let start = ((top_y / rh).floor().max(0.0) as usize).min(count);
                let end = ((bottom_y / rh).ceil().max(0.0) as usize).min(count);
                start..end.max(start)
            }
            Self::PrefixOffsets { offsets } => {
                let start = offsets
                    .partition_point(|&off| off <= top_y)
                    .saturating_sub(1)
                    .min(count);
                let end = offsets
                    .partition_point(|&off| off < bottom_y)
                    .min(count);
                start..end.max(start)
            }
        }
    }
}

/// Renders row `usize`; the `f32` is the scrollbar gutter already removed from the row width.
type RowRenderer = Box<dyn Fn(usize, f32, &mut Window, &mut App) -> AnyElement>;

/// Lightweight virtualized list element that renders only visible rows with calibrated wheel
/// smoothing and an interactive overlay scrollbar thumb.
pub(crate) struct NoteVirtualList {
    id: ElementId,
    geometry: NoteListRowGeometry,
    scroll_state: NoteListScrollState,
    line_px: f32,
    thumb_idle_color: Hsla,
    thumb_active_color: Hsla,
    render_row: RowRenderer,
}

impl NoteVirtualList {
    #[must_use]
    pub fn new(
        id: impl Into<ElementId>,
        geometry: NoteListRowGeometry,
        scroll_state: NoteListScrollState,
        line_px: f32,
        thumb_idle_color: Hsla,
        thumb_active_color: Hsla,
        render_row: impl Fn(usize, f32, &mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            geometry,
            scroll_state,
            line_px,
            thumb_idle_color,
            thumb_active_color,
            render_row: Box::new(render_row),
        }
    }
}

pub(crate) struct NoteVirtualListPrepaint {
    list_hitbox: Hitbox,
    scrollbar: Option<(Hitbox, ScrollbarGeometry)>,
    items: Vec<AnyElement>,
}

impl Element for NoteVirtualList {
    type RequestLayoutState = ();
    type PrepaintState = NoteVirtualListPrepaint;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let style = Style {
            size: Size {
                width: relative(1.0).into(),
                height: relative(1.0).into(),
            },
            min_size: Size {
                width: px(0.0).into(),
                height: px(0.0).into(),
            },
            flex_grow: 1.0,
            flex_shrink: 1.0,
            ..Style::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let list_hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let content_h = self.geometry.content_height();
        let viewport_h = f32::from(bounds.size.height);
        self.scroll_state.clamp_to_bounds(content_h, viewport_h);

        if self.scroll_state.advance_animation(Instant::now()) {
            let view_id = window.current_view();
            window.on_next_frame(move |_, cx| cx.notify(view_id));
        }

        let scroll_y = self.scroll_state.scroll_y();
        let range = self.geometry.visible_range(scroll_y, viewport_h);
        let scrollbar_geometry = self.scroll_state.scrollbar_geometry(bounds);
        let gutter = if scrollbar_geometry.is_some() { SCROLLBAR_GUTTER } else { 0.0 };
        let row_w = (bounds.size.width - px(gutter)).max(px(0.0));
        let mut items = Vec::with_capacity(range.len());

        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for idx in range {
                let (row_y, row_h) = self.geometry.row_span(idx);
                let mut child = (self.render_row)(idx, gutter, window, cx);
                child.layout_as_root(
                    size(AvailableSpace::Definite(row_w), AvailableSpace::Definite(px(row_h))),
                    window,
                    cx,
                );
                child.prepaint_at(
                    point(bounds.origin.x, bounds.origin.y + px(row_y - scroll_y)),
                    window,
                    cx,
                );
                items.push(child);
            }
        });

        let scrollbar = scrollbar_geometry.map(|sb| {
            let hb = window.insert_hitbox(sb.track_bounds, HitboxBehavior::BlockMouseExceptScroll);
            (hb, sb)
        });

        NoteVirtualListPrepaint {
            list_hitbox,
            scrollbar,
            items,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let view_id = window.current_view();
        let scroll_for_wheel = self.scroll_state.clone();
        let list_hitbox = prepaint.list_hitbox.clone();
        let line_px = self.line_px;

        window.on_mouse_event(move |ev: &ScrollEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble
                && list_hitbox.should_handle_scroll(window)
                && scroll_for_wheel.apply_scroll_delta(ev.delta, line_px, Instant::now())
            {
                cx.notify(view_id);
                cx.stop_propagation();
            }
        });

        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for item in &mut prepaint.items {
                item.paint(window, cx);
            }
        });

        if let Some((sb_hitbox, sb)) = &prepaint.scrollbar {
            let sb = *sb;
            let sb_hitbox = sb_hitbox.clone();
            window.set_cursor_style(CursorStyle::PointingHand, &sb_hitbox);

            let active = {
                let s = self.scroll_state.inner.borrow();
                s.scrollbar_hovered || s.drag_grab_y.is_some()
            };
            let color = if active {
                self.thumb_active_color
            } else {
                self.thumb_idle_color
            };
            window.paint_quad(fill(sb.thumb_bounds, color).corner_radii(px(sb.thumb_w * 0.5)));

            let scroll_down = self.scroll_state.clone();
            let hb_down = sb_hitbox.clone();
            window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble
                    && ev.button == MouseButton::Left
                    && hb_down.is_hovered(window)
                    && scroll_down.start_drag_or_jump(f32::from(ev.position.y), sb)
                {
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.notify(view_id);
                }
            });

            let scroll_move = self.scroll_state.clone();
            let hb_move = sb_hitbox;
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                if scroll_move.is_dragging() {
                    if ev.pressed_button != Some(MouseButton::Left) {
                        if scroll_move.end_drag() {
                            cx.notify(view_id);
                        }
                        return;
                    }
                    if scroll_move.drag_to(f32::from(ev.position.y), sb.track_bounds, sb.thumb_h) {
                        cx.notify(view_id);
                    }
                } else {
                    let hovered = hb_move.is_hovered(window);
                    if scroll_move.set_scrollbar_hovered(hovered) {
                        cx.notify(view_id);
                    }
                }
            });

            let scroll_up = self.scroll_state.clone();
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, _window, cx| {
                if phase == DispatchPhase::Capture
                    && ev.button == MouseButton::Left
                    && scroll_up.end_drag()
                {
                    cx.notify(view_id);
                }
            });
        }
    }
}

/// Truncates `text` to at most `max_units` approximate display columns (`1` for ASCII, `2` for
/// non-ASCII) on a UTF-8 char boundary, returning `(slice, was_truncated)`.
#[must_use]
pub(crate) fn cap_text_by_display_units(text: &str, max_units: usize) -> (&str, bool) {
    if max_units == 0 {
        return ("", !text.is_empty());
    }
    let mut units = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        let w = if ch.is_ascii() { 1 } else { 2 };
        if units + w > max_units {
            return (&text[..byte_idx], true);
        }
        units += w;
    }
    (text, false)
}

/// Adjusts a raw byte break offset inside `slice` so it falls on a UTF-8 char boundary,
/// guarantees forward progress, and avoids splitting mid-ASCII word when a nearby break exists.
#[must_use]
pub(crate) fn adjust_word_break_index(slice: &str, raw_break: usize) -> usize {
    if slice.is_empty() {
        return 0;
    }
    let mut idx = raw_break.min(slice.len());
    while idx > 0 && !slice.is_char_boundary(idx) {
        idx -= 1;
    }
    if idx == 0 {
        return slice.chars().next().map_or(0, char::len_utf8);
    }
    if idx == slice.len() {
        return idx;
    }
    let bytes = slice.as_bytes();
    if bytes[idx - 1].is_ascii_alphanumeric() && bytes[idx].is_ascii_alphanumeric() {
        let search_start = idx.saturating_sub(24);
        for pos in (search_start..idx).rev() {
            let b = bytes[pos];
            if matches!(b, b' ' | b'\t' | b'-' | b'/') {
                let candidate = pos + 1;
                if candidate > 0 && slice.is_char_boundary(candidate) {
                    return candidate;
                }
            }
        }
    }
    idx
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct TextCacheKey {
    slot_key: u64,
    width_px: u16,
    font_size_tenth: u16,
    weight_u16: u16,
}

#[derive(Debug, Clone)]
pub(crate) struct CachedTextLayout {
    lines: [Option<Arc<LineLayout>>; 2],
    truncated: bool,
}

#[derive(Debug, Default)]
struct TextCacheInner {
    revision: u64,
    font_family: Option<SharedString>,
    entries: HashMap<TextCacheKey, CachedTextLayout>,
    order: VecDeque<TextCacheKey>,
    last_truncated: HashMap<u64, (u16, u16, u16, bool)>,
    ellipsis_widths: HashMap<(u16, u16), Pixels>,
}

/// Revision-scoped, color-independent cache of shaped 1-line and 2-line [`LineLayout`] entries.
#[derive(Debug, Clone, Default)]
pub struct NoteTextLayoutCache {
    inner: Rc<RefCell<TextCacheInner>>,
}

impl NoteTextLayoutCache {
    /// Creates an empty text layout cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns whether the cached text for `(revision, slot_key, width_px, font_size, weight)`
    /// was truncated during shaping, or `None` if it has not yet been shaped at this width.
    #[must_use]
    pub fn is_truncated(
        &self,
        revision: u64,
        slot_key: u64,
        width_px: u16,
        font_size: f32,
        weight: FontWeight,
    ) -> Option<bool> {
        let s = self.inner.borrow();
        if s.revision != revision {
            return None;
        }
        let font_size_tenth = (font_size * 10.0).round().clamp(1.0, f32::from(u16::MAX)) as u16;
        let weight_u16 = weight.0.round().clamp(0.0, f32::from(u16::MAX)) as u16;
        let key = TextCacheKey {
            slot_key,
            width_px,
            font_size_tenth,
            weight_u16,
        };
        if let Some(entry) = s.entries.get(&key) {
            return Some(entry.truncated);
        }
        if let Some(&(cached_w, cached_fs, cached_weight, truncated)) =
            s.last_truncated.get(&slot_key)
            && cached_fs == font_size_tenth
            && cached_weight == weight_u16
            && cached_w.abs_diff(width_px) <= 8
        {
            return Some(truncated);
        }
        None
    }

    fn prepare_revision(&self, revision: u64, font_family: &SharedString) {
        let mut s = self.inner.borrow_mut();
        let family_changed = s.font_family.as_ref() != Some(font_family);
        if s.revision != revision || family_changed {
            s.revision = revision;
            s.font_family = Some(font_family.clone());
            s.entries.clear();
            s.order.clear();
            s.last_truncated.clear();
            if family_changed {
                s.ellipsis_widths.clear();
            }
        }
    }

    fn ellipsis_width(
        &self,
        window: &Window,
        font: &gpui::Font,
        font_size: Pixels,
        key: (u16, u16),
    ) -> Pixels {
        if let Some(&w) = self.inner.borrow().ellipsis_widths.get(&key) {
            return w;
        }
        let ellipsis: SharedString = "…".into();
        let run = TextRun {
            len: ellipsis.len(),
            font: font.clone(),
            color: Hsla::default(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let w = window.text_system().layout_line(ellipsis, font_size, &[run], None).width;
        self.inner.borrow_mut().ellipsis_widths.insert(key, w);
        w
    }

    #[allow(clippy::too_many_arguments)]
    fn get_or_layout(
        &self,
        revision: u64,
        slot_key: u64,
        text: &SharedString,
        max_lines: u8,
        avail_w_f32: f32,
        font_size_f32: f32,
        font_weight: FontWeight,
        window: &Window,
    ) -> CachedTextLayout {
        let mut font = window.text_style().font();
        font.weight = font_weight;
        self.prepare_revision(revision, &font.family);

        let width_px = avail_w_f32.round().clamp(1.0, f32::from(u16::MAX)) as u16;
        let font_size_tenth = (font_size_f32 * 10.0).round().clamp(1.0, f32::from(u16::MAX)) as u16;
        let weight_u16 = font_weight.0.round().clamp(0.0, f32::from(u16::MAX)) as u16;
        let key = TextCacheKey {
            slot_key,
            width_px,
            font_size_tenth,
            weight_u16,
        };

        if let Some(hit) = self.inner.borrow().entries.get(&key).cloned() {
            return hit;
        }

        let font_size = px(font_size_f32);
        let avail_w = px(avail_w_f32);
        let built = if max_lines <= 1 {
            self.shape_single_line(text, avail_w, font_size, &font, (weight_u16, font_size_tenth), window)
        } else {
            self.shape_two_lines(
                text,
                avail_w,
                avail_w_f32,
                font_size,
                font_size_f32,
                &font,
                (weight_u16, font_size_tenth),
                window,
            )
        };

        let mut s = self.inner.borrow_mut();
        if s.entries.len() >= TEXT_CACHE_MAX_ENTRIES
            && let Some(evicted) = s.order.pop_front()
        {
            s.entries.remove(&evicted);
        }
        if !s.entries.contains_key(&key) {
            s.order.push_back(key);
        }
        s.entries.insert(key, built.clone());
        s.last_truncated.insert(
            slot_key,
            (width_px, font_size_tenth, weight_u16, built.truncated),
        );
        built
    }

    fn make_run(len: usize, font: &gpui::Font) -> TextRun {
        TextRun {
            len,
            font: font.clone(),
            color: Hsla::default(),
            background_color: None,
            underline: None,
            strikethrough: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn truncate_line_with_ellipsis(
        &self,
        slice: &str,
        avail_w: Pixels,
        font_size: Pixels,
        font: &gpui::Font,
        full_layout: Option<Arc<LineLayout>>,
        ellipsis_key: (u16, u16),
        window: &Window,
    ) -> Arc<LineLayout> {
        let ts = window.text_system();
        let ellipsis_w = self.ellipsis_width(window, font, font_size, ellipsis_key);
        let target_w = (avail_w - ellipsis_w).max(px(0.0));
        let measured = full_layout.unwrap_or_else(|| {
            let shared = SharedString::from(slice.to_owned());
            let run = Self::make_run(shared.len(), font);
            ts.layout_line(shared, font_size, &[run], None)
        });
        let mut cut = measured.index_for_x(target_w).unwrap_or(slice.len());
        while cut > 0 && !slice.is_char_boundary(cut) {
            cut -= 1;
        }
        let mut prefix = slice[..cut].trim_end();
        let mut candidate = format!("{prefix}…");
        let run = Self::make_run(candidate.len(), font);
        let mut layout = ts.layout_line(SharedString::from(candidate), font_size, &[run], None);
        for _ in 0..16 {
            if layout.width <= avail_w || prefix.is_empty() {
                break;
            }
            let mut chars = prefix.chars();
            chars.next_back();
            prefix = chars.as_str().trim_end();
            candidate = format!("{prefix}…");
            let run = Self::make_run(candidate.len(), font);
            layout = ts.layout_line(SharedString::from(candidate), font_size, &[run], None);
        }
        layout
    }

    fn shape_single_line(
        &self,
        text: &SharedString,
        avail_w: Pixels,
        font_size: Pixels,
        font: &gpui::Font,
        ellipsis_key: (u16, u16),
        window: &Window,
    ) -> CachedTextLayout {
        if text.is_empty() {
            return CachedTextLayout {
                lines: [None, None],
                truncated: false,
            };
        }
        let (capped, was_capped) = cap_text_by_display_units(text, SINGLE_LINE_MAX_DISPLAY_UNITS);
        let capped_shared = if was_capped {
            SharedString::from(capped.to_owned())
        } else {
            text.clone()
        };
        let run = Self::make_run(capped_shared.len(), font);
        let full = window
            .text_system()
            .layout_line(capped_shared, font_size, &[run], None);
        if !was_capped && full.width <= avail_w {
            return CachedTextLayout {
                lines: [Some(full), None],
                truncated: false,
            };
        }
        let trunc = self.truncate_line_with_ellipsis(
            capped,
            avail_w,
            font_size,
            font,
            Some(full),
            ellipsis_key,
            window,
        );
        CachedTextLayout {
            lines: [Some(trunc), None],
            truncated: true,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn shape_two_lines(
        &self,
        text: &SharedString,
        avail_w: Pixels,
        avail_w_f32: f32,
        font_size: Pixels,
        font_size_f32: f32,
        font: &gpui::Font,
        ellipsis_key: (u16, u16),
        window: &Window,
    ) -> CachedTextLayout {
        if text.is_empty() {
            return CachedTextLayout {
                lines: [None, None],
                truncated: false,
            };
        }
        let budget = ((avail_w_f32 / font_size_f32.max(1.0)) * 4.8 + 24.0).max(48.0) as usize;
        let (capped, was_capped) = cap_text_by_display_units(text, budget);
        let capped_shared = if was_capped {
            SharedString::from(capped.to_owned())
        } else {
            text.clone()
        };
        let ts = window.text_system();
        let run = Self::make_run(capped_shared.len(), font);
        let full = ts.layout_line(capped_shared, font_size, &[run], None);
        if !was_capped && full.width <= avail_w {
            return CachedTextLayout {
                lines: [Some(full), None],
                truncated: false,
            };
        }

        let raw_break = full.index_for_x(avail_w).unwrap_or(capped.len());
        let break_idx = adjust_word_break_index(capped, raw_break);
        let line1_str = capped[..break_idx].trim_end_matches(' ');
        let rest = capped[break_idx..].trim_start_matches(' ');

        if rest.is_empty() {
            if !was_capped {
                return CachedTextLayout {
                    lines: [Some(full), None],
                    truncated: false,
                };
            }
            let trunc = self.truncate_line_with_ellipsis(
                line1_str,
                avail_w,
                font_size,
                font,
                None,
                ellipsis_key,
                window,
            );
            return CachedTextLayout {
                lines: [Some(trunc), None],
                truncated: true,
            };
        }

        let l1_shared = SharedString::from(line1_str.to_owned());
        let l1_run = Self::make_run(l1_shared.len(), font);
        let line1 = ts.layout_line(l1_shared, font_size, &[l1_run], None);

        let rest_shared = SharedString::from(rest.to_owned());
        let rest_run = Self::make_run(rest_shared.len(), font);
        let rest_layout = ts.layout_line(rest_shared, font_size, &[rest_run], None);

        if !was_capped && rest_layout.width <= avail_w {
            return CachedTextLayout {
                lines: [Some(line1), Some(rest_layout)],
                truncated: false,
            };
        }

        let line2 = self.truncate_line_with_ellipsis(
            rest,
            avail_w,
            font_size,
            font,
            Some(rest_layout),
            ellipsis_key,
            window,
        );
        CachedTextLayout {
            lines: [Some(line1), Some(line2)],
            truncated: true,
        }
    }
}

/// Fast 1-line or 2-line text element backed by [`NoteTextLayoutCache`].
pub(crate) struct CachedNoteText {
    cache: NoteTextLayoutCache,
    revision: u64,
    slot_key: u64,
    text: SharedString,
    font_size: f32,
    line_height: f32,
    font_weight: FontWeight,
    color: Hsla,
    max_lines: u8,
}

impl CachedNoteText {
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn new(
        cache: NoteTextLayoutCache,
        revision: u64,
        slot_key: u64,
        text: SharedString,
        font_size: f32,
        line_height: f32,
        font_weight: FontWeight,
        color: Hsla,
        max_lines: u8,
    ) -> Self {
        Self {
            cache,
            revision,
            slot_key,
            text,
            font_size,
            line_height,
            font_weight,
            color,
            max_lines: max_lines.clamp(1, 2),
        }
    }
}

impl Element for CachedNoteText {
    type RequestLayoutState = ();
    type PrepaintState = Option<CachedTextLayout>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let h = px(self.line_height * f32::from(self.max_lines));
        let style = Style {
            size: Size {
                width: relative(1.0).into(),
                height: h.into(),
            },
            min_size: Size {
                width: px(0.0).into(),
                height: h.into(),
            },
            flex_shrink: 1.0,
            ..Style::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        let avail_w = f32::from(bounds.size.width);
        if avail_w <= 1.0 || self.text.is_empty() {
            return None;
        }
        Some(self.cache.get_or_layout(
            self.revision,
            self.slot_key,
            &self.text,
            self.max_lines,
            avail_w,
            self.font_size,
            self.font_weight,
            window,
        ))
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(layout) = prepaint.as_ref() else {
            return;
        };
        let line_h = px(self.line_height);
        let needs_clip = layout
            .lines
            .iter()
            .flatten()
            .any(|line| line.width > bounds.size.width);
        let paint_lines = |window: &mut Window, cx: &mut App| {
            for (idx, line_opt) in layout.lines.iter().enumerate() {
                let Some(line) = line_opt.as_ref() else {
                    continue;
                };
                if line.len == 0 {
                    continue;
                }
                let deco = [DecorationRun {
                    len: line.len as u32,
                    color: self.color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }];
                let origin = point(bounds.origin.x, bounds.origin.y + line_h * idx as f32);
                let _ = line.paint(origin, line_h, TextAlign::Left, None, &deco, window, cx);
            }
        };
        if needs_clip {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                paint_lines(window, cx);
            });
        } else {
            paint_lines(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_state_pixel_vs_line_deltas_and_page_scroll_guard() {
        let state = NoteListScrollState::new();
        let t0 = Instant::now();
        state.clamp_to_bounds(1000.0, 200.0);

        // Pixel deltas apply immediately without animation.
        assert!(state.apply_scroll_delta(
            ScrollDelta::Pixels(point(px(0.0), px(-64.0))),
            40.0,
            t0
        ));
        assert!((state.scroll_y() - 64.0).abs() < 0.01);
        assert!(!state.advance_animation(t0 + Duration::from_millis(16)));

        // Huge WHEEL_PAGESCROLL line deltas clamp to ~85% of viewport height.
        assert!(state.apply_scroll_delta(
            ScrollDelta::Lines(point(0.0, -(u32::MAX as f32))),
            40.0,
            t0 + Duration::from_millis(200)
        ));
        let target = state.inner.borrow().target_y;
        assert!((target - (64.0 + 200.0 * 0.85)).abs() < 0.01);
    }

    #[test]
    fn scroll_state_boundary_noop_and_animation_convergence() {
        let state = NoteListScrollState::new();
        let t0 = Instant::now();
        state.clamp_to_bounds(500.0, 200.0);

        // Scrolling up at top is a strict no-op.
        assert!(!state.apply_scroll_delta(ScrollDelta::Lines(point(0.0, 3.0)), 40.0, t0));
        assert!(!state.apply_scroll_delta(
            ScrollDelta::Pixels(point(px(0.0), px(20.0))),
            40.0,
            t0
        ));

        // Scroll down and converge smoothly to target.
        assert!(state.apply_scroll_delta(ScrollDelta::Lines(point(0.0, -3.0)), 40.0, t0));
        let mut now = t0;
        let mut frames = 0;
        while state.advance_animation(now) && frames < 60 {
            now += Duration::from_millis(16);
            frames += 1;
        }
        assert!(frames > 1 && frames < 60, "expected smooth convergence, got {frames} frames");
        assert!((state.scroll_y() - 120.0).abs() < 0.01);

        // Jumping past bottom clamps to max_scroll (300) and subsequent down-scrolls are no-ops.
        assert!(state.apply_scroll_delta(
            ScrollDelta::Pixels(point(px(0.0), px(-999.0))),
            40.0,
            now
        ));
        assert!((state.scroll_y() - 300.0).abs() < 0.01);
        assert!(!state.apply_scroll_delta(
            ScrollDelta::Pixels(point(px(0.0), px(-50.0))),
            40.0,
            now
        ));
        assert!(!state.apply_scroll_delta(ScrollDelta::Lines(point(0.0, -3.0)), 40.0, now));
    }

    #[test]
    fn scroll_state_velocity_boost_and_direction_reset() {
        let state = NoteListScrollState::new();
        let t0 = Instant::now();
        state.clamp_to_bounds(5000.0, 400.0);

        assert!(state.apply_scroll_delta(ScrollDelta::Lines(point(0.0, -1.0)), 40.0, t0));
        assert_eq!(state.inner.borrow().wheel_streak, 0);
        let target1 = state.inner.borrow().target_y;
        assert!((target1 - 40.0).abs() < 0.01);

        // Rapid same-direction notch accelerates.
        assert!(state.apply_scroll_delta(
            ScrollDelta::Lines(point(0.0, -1.0)),
            40.0,
            t0 + Duration::from_millis(50)
        ));
        assert_eq!(state.inner.borrow().wheel_streak, 1);
        let target2 = state.inner.borrow().target_y;
        assert!((target2 - (40.0 + 40.0 * 1.15)).abs() < 0.01);

        // Reversing direction resets streak back to 0.
        assert!(state.apply_scroll_delta(
            ScrollDelta::Lines(point(0.0, 1.0)),
            40.0,
            t0 + Duration::from_millis(80)
        ));
        assert_eq!(state.inner.borrow().wheel_streak, 0);
    }

    #[test]
    fn visible_range_uniform_and_prefix_offsets() {
        let uniform = NoteListRowGeometry::Uniform {
            count: 100,
            row_height: 112.0,
        };
        assert_eq!(uniform.visible_range(0.0, 300.0), 0..3);
        assert_eq!(uniform.visible_range(112.0, 224.0), 1..3);
        assert_eq!(uniform.visible_range(11000.0, 400.0), 98..100);
        assert_eq!(uniform.content_height(), 11_200.0);

        let prefix = NoteListRowGeometry::PrefixOffsets {
            offsets: Arc::new(vec![0.0, 38.0, 166.0, 294.0, 332.0, 460.0]),
        };
        assert_eq!(prefix.row_count(), 5);
        assert_eq!(prefix.content_height(), 460.0);
        assert_eq!(prefix.row_span(0), (0.0, 38.0));
        assert_eq!(prefix.row_span(1), (38.0, 128.0));
        assert_eq!(prefix.visible_range(0.0, 100.0), 0..2);
        assert_eq!(prefix.visible_range(38.0, 128.0), 1..2);
        assert_eq!(prefix.visible_range(160.0, 180.0), 1..5);
        assert_eq!(prefix.visible_range(400.0, 100.0), 4..5);
    }

    #[test]
    fn scrollbar_geometry_and_drag_mapping() {
        let state = NoteListScrollState::new();
        let bounds = Bounds {
            origin: point(px(10.0), px(20.0)),
            size: size(px(300.0), px(200.0)),
        };

        // Content fits -> no scrollbar.
        state.clamp_to_bounds(150.0, 200.0);
        assert!(state.scrollbar_geometry(bounds).is_none());

        // Scrollable content -> valid track/thumb bounds and reversible drag mapping.
        state.clamp_to_bounds(2000.0, 200.0);
        let sb = state.scrollbar_geometry(bounds).expect("scrollbar expected");
        assert!((f32::from(sb.thumb_bounds.origin.y) - 24.0).abs() < 0.01);
        assert!(sb.thumb_h >= SCROLLBAR_MIN_THUMB_HEIGHT);
        assert_eq!(sb.thumb_w, SCROLLBAR_THUMB_IDLE_WIDTH);

        // The widest (hovered) thumb stays clear of row cards at the smallest row padding (6px).
        assert!(state.set_scrollbar_hovered(true));
        let hovered = state.scrollbar_geometry(bounds).expect("scrollbar expected");
        assert_eq!(hovered.thumb_w, SCROLLBAR_THUMB_ACTIVE_WIDTH);
        let card_right = f32::from(bounds.right()) - SCROLLBAR_GUTTER - 6.0;
        assert!(f32::from(hovered.thumb_bounds.left()) >= card_right + 2.0);
        assert!(state.set_scrollbar_hovered(false));

        let track_bottom = f32::from(sb.track_bounds.origin.y) + f32::from(sb.track_bounds.size.height);
        let max_scroll_mapped =
            state.scroll_y_for_thumb_top(track_bottom, sb.track_bounds, sb.thumb_h, sb.thumb_h);
        assert!((max_scroll_mapped - 1800.0).abs() < 0.5);
        let min_scroll_mapped =
            state.scroll_y_for_thumb_top(0.0, sb.track_bounds, sb.thumb_h, 0.0);
        assert_eq!(min_scroll_mapped, 0.0);
    }

    #[test]
    fn cap_text_by_display_units_and_word_break_utf8_safety() {
        assert_eq!(cap_text_by_display_units("你好世界", 0), ("", true));
        assert_eq!(cap_text_by_display_units("你好世界", 1), ("", true));
        assert_eq!(cap_text_by_display_units("你好世界", 4), ("你好", true));
        assert_eq!(cap_text_by_display_units("你好世界", 8), ("你好世界", false));
        assert_eq!(cap_text_by_display_units("hi你好", 4), ("hi你", true));
        assert_eq!(cap_text_by_display_units("hi你好", 6), ("hi你好", false));
        assert_eq!(cap_text_by_display_units("hi你好", 3), ("hi", true));

        let mixed = "hello extraordinary 中文";
        // Breaking inside "extraordinary" (index 9) backtracks to start of word (index 6).
        assert_eq!(adjust_word_break_index(mixed, 9), 6);
        // Breaking inside a multi-byte UTF-8 sequence snaps down to a valid char boundary.
        let zh_start = mixed.find('中').unwrap();
        let snapped = adjust_word_break_index(mixed, zh_start + 1);
        assert!(mixed.is_char_boundary(snapped));
        assert_eq!(snapped, zh_start);
        // Forward progress guaranteed even when raw_break is 0.
        assert_eq!(adjust_word_break_index("你好", 0), 3);
    }

    #[test]
    fn text_layout_cache_truncation_lookup_tolerates_small_width_delta_and_clears_on_revision() {
        let cache = NoteTextLayoutCache::new();
        let family: SharedString = "TestFont".into();
        cache.prepare_revision(3, &family);

        let slot = 42u64;
        let key = TextCacheKey {
            slot_key: slot,
            width_px: 200,
            font_size_tenth: 150,
            weight_u16: 600,
        };
        {
            let mut s = cache.inner.borrow_mut();
            s.entries.insert(
                key,
                CachedTextLayout {
                    lines: [None, None],
                    truncated: true,
                },
            );
            s.last_truncated.insert(slot, (200, 150, 600, true));
        }

        // Exact width hit.
        assert_eq!(
            cache.is_truncated(3, slot, 200, 15.0, FontWeight::SEMIBOLD),
            Some(true)
        );
        // Within +-8px tolerance hits last_truncated.
        assert_eq!(
            cache.is_truncated(3, slot, 192, 15.0, FontWeight::SEMIBOLD),
            Some(true)
        );
        assert_eq!(
            cache.is_truncated(3, slot, 208, 15.0, FontWeight::SEMIBOLD),
            Some(true)
        );
        // Outside +-8px tolerance or mismatched font size/weight misses.
        assert_eq!(
            cache.is_truncated(3, slot, 191, 15.0, FontWeight::SEMIBOLD),
            None
        );
        assert_eq!(
            cache.is_truncated(3, slot, 209, 15.0, FontWeight::SEMIBOLD),
            None
        );
        assert_eq!(
            cache.is_truncated(3, slot, 200, 13.5, FontWeight::SEMIBOLD),
            None
        );
        assert_eq!(
            cache.is_truncated(3, slot, 200, 15.0, FontWeight::NORMAL),
            None
        );
        // Revision mismatch misses and prepare_revision clears both maps.
        assert_eq!(
            cache.is_truncated(4, slot, 200, 15.0, FontWeight::SEMIBOLD),
            None
        );
        cache.prepare_revision(4, &family);
        assert!(cache.inner.borrow().entries.is_empty());
        assert!(cache.inner.borrow().last_truncated.is_empty());
    }

    #[test]
    fn scroll_state_rejects_nan_and_inf_without_poisoning_animation() {
        let state = NoteListScrollState::new();
        let t0 = Instant::now();
        state.clamp_to_bounds(1000.0, 200.0);
        assert!(!state.apply_scroll_delta(
            ScrollDelta::Lines(point(0.0, f32::NAN)),
            24.0,
            t0
        ));
        assert!(!state.apply_scroll_delta(
            ScrollDelta::Lines(point(0.0, f32::INFINITY)),
            24.0,
            t0
        ));
        assert!(!state.apply_scroll_delta(
            ScrollDelta::Pixels(point(px(0.0), px(f32::NAN))),
            24.0,
            t0
        ));
        assert!(!state.advance_animation(t0 + Duration::from_millis(16)));
        assert!(state.scroll_y().is_finite());

        state.inner.borrow_mut().scroll_y = f32::NAN;
        state.inner.borrow_mut().target_y = f32::INFINITY;
        state.clamp_to_bounds(f32::NAN, f32::INFINITY);
        assert_eq!(state.scroll_y(), 0.0);
    }
}
