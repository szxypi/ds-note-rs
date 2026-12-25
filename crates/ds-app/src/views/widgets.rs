//! Shared GPUI view primitives and timestamp formatting helpers for `ds-app`.

use crate::theme::DsTheme;
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyView, App, AppContext, ClickEvent, Context, Div, ElementId, FontFeatures, FontWeight, Hsla,
    InteractiveElement, IntoElement, Render,
    ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, px,
    svg,
};
use std::rc::Rc;
use std::sync::{Arc, LazyLock};

/// Boxed click callback alias used in view callback bundles.
pub type ClickCb<T> = Box<dyn Fn(&mut T, &ClickEvent, &mut Window, &mut Context<T>)>;
/// Shared `Rc` click callback alias.
pub type RcClickCb<T> = Rc<dyn Fn(&mut T, &ClickEvent, &mut Window, &mut Context<T>)>;
/// Boxed single-argument callback alias.
pub type ArgCb<T, A> = Box<dyn Fn(&mut T, A, &mut Context<T>)>;
/// Boxed reference-argument callback alias.
pub type RefArgCb<T, A> = Box<dyn Fn(&mut T, &A, &mut Context<T>)>;
/// Shared `Rc` single-argument callback alias.
pub type RcArgCb<T, A> = Rc<dyn Fn(&mut T, A, &mut Context<T>)>;
/// Boxed two-argument callback alias.
pub type TwoArgCb<T, A, B> = Box<dyn Fn(&mut T, A, B, &mut Context<T>)>;
/// Boxed `(A, &B)` callback alias.
pub type ArgRefCb<T, A, B> = Box<dyn Fn(&mut T, A, &B, &mut Context<T>)>;
/// Shared `Rc` `(A, &B)` callback alias.
pub type RcArgRefCb<T, A, B> = Rc<dyn Fn(&mut T, A, &B, &mut Context<T>)>;
/// Boxed `(&A, B)` callback alias.
pub type RefTwoArgCb<T, A, B> = Box<dyn Fn(&mut T, &A, B, &mut Context<T>)>;
/// Shared `Rc` `(&A, B)` callback alias.
pub type RcRefTwoArgCb<T, A, B> = Rc<dyn Fn(&mut T, &A, B, &mut Context<T>)>;
/// Shared `Rc` two-argument callback alias.
pub type RcTwoArgCb<T, A, B> = Rc<dyn Fn(&mut T, A, B, &mut Context<T>)>;

/// Renders an embedded SVG vector icon tinted with `color`.
pub fn svg_icon(path: &'static str, size_px: f32, color: Hsla) -> impl gpui::IntoElement {
    svg()
        .path(path)
        .w(px(size_px))
        .h(px(size_px))
        .flex_none()
        .text_color(color)
}

/// Renders a crisp primary or secondary action button.
pub fn ui_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    primary: bool,
    theme: &DsTheme,
) -> Stateful<Div> {
    let base = div()
        .id(id)
        .h(px(32.0))
        .px_3()
        .rounded(px(7.0))
        .flex()
        .items_center()
        .justify_center()
        .gap_1p5()
        .cursor_pointer()
        .flex_none()
        .text_size(px(13.5))
        .font_weight(FontWeight::MEDIUM)
        .child(label.into());

    if primary {
        let hover_bg = theme.primary_hover;
        base.bg(theme.primary)
            .text_color(theme.primary_fg)
            .hover(move |s| s.bg(hover_bg))
    } else {
        let hover_bg = theme.control_hover_bg;
        base.bg(theme.control_bg)
            .border_1()
            .border_color(theme.border)
            .text_color(theme.text)
            .hover(move |s| s.bg(hover_bg))
    }
}

struct ToolHint(SharedString);

impl Render for ToolHint {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<DsTheme>();
        div()
            .px_2()
            .py_1()
            .rounded(px(6.0))
            .max_w(px(384.0))
            .line_height(px(18.0))
            .line_clamp(3)
            .text_ellipsis()
            .bg(theme.toast_bg)
            .text_color(theme.toast_fg)
            .text_size(px(12.0))
            .font(crate::theme::ui_font())
            .shadow(theme.card_shadow())
            .child(self.0.clone())
    }
}

pub(crate) fn hint(label: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView {
    let label = label.into();
    move |_, cx| cx.new(|_| ToolHint(label.clone())).into()
}

/// Shared hit area for toolbar icons, text controls and menu triggers.
pub(crate) fn tool_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    theme: &DsTheme,
) -> Stateful<Div> {
    let label = label.into();
    let fg = if selected { theme.primary } else { theme.text_secondary };
    div()
        .id(id)
        .aria_label(label.clone())
        .tooltip(hint(label))
        .tooltip_show_delay(std::time::Duration::from_millis(480))
        .h(px(32.0))
        .min_w(px(32.0))
        .rounded(px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .gap_1p5()
        .flex_none()
        .cursor_pointer()
        .text_size(px(13.0))
        .text_color(fg)
        .bg(if selected { theme.primary_soft } else { gpui::transparent_black() })
        .hover(|s| s.bg(theme.control_hover_bg))
        .active(|s| s.bg(theme.sidebar_active))
}

/// Toolbar trigger for a popover/menu that suppresses its hover tooltip while `open`.
pub(crate) fn menu_trigger_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    open: bool,
    theme: &DsTheme,
) -> Stateful<Div> {
    let label = label.into();
    let fg = if open { theme.primary } else { theme.text_secondary };
    div()
        .id(id)
        .aria_label(label.clone())
        .aria_expanded(open)
        .when(!open, |el| {
            el.tooltip(hint(label))
                .tooltip_show_delay(std::time::Duration::from_millis(480))
        })
        .h(px(32.0))
        .min_w(px(32.0))
        .rounded(px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .gap_1p5()
        .flex_none()
        .cursor_pointer()
        .text_size(px(13.0))
        .text_color(fg)
        .bg(if open { theme.primary_soft } else { gpui::transparent_black() })
        .hover(|s| s.bg(theme.control_hover_bg))
        .active(|s| s.bg(theme.sidebar_active))
}

/// Renders a compact icon-only toolbar button.
pub fn icon_button(
    id: impl Into<ElementId>,
    icon_path: &'static str,
    active: bool,
    theme: &DsTheme,
) -> Stateful<Div> {
    let hover_bg = theme.control_hover_bg;
    let fg = if active { theme.primary } else { theme.text_secondary };
    div()
        .id(id)
        .w(px(30.0))
        .h(px(30.0))
        .rounded(px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .cursor_pointer()
        .bg(if active {
            theme.primary_soft
        } else {
            theme.control_bg
        })
        .hover(move |s| s.bg(hover_bg))
        .child(svg_icon(icon_path, 15.0, fg))
}

pub(crate) fn tool_divider(theme: &DsTheme) -> Div {
    div().flex_none().w(px(1.0)).h(px(16.0)).mx_1().bg(theme.border)
}

/// Shared OpenType tabular-numeral feature (`tnum`), cloned cheaply via `Arc`.
pub fn tabular_numerals() -> FontFeatures {
    static TNUM: LazyLock<FontFeatures> =
        LazyLock::new(|| FontFeatures(Arc::new(vec![("tnum".to_owned(), 1)])));
    TNUM.clone()
}

/// Renders a compact pill badge with tabular numerals.
pub fn pill_badge(label: impl Into<SharedString>, fg: Hsla, bg: Hsla) -> Div {
    div()
        .px_2()
        .py(px(2.0))
        .rounded_full()
        .bg(bg)
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .font_features(tabular_numerals())
        .text_color(fg)
        .flex_none()
        .child(label.into())
}

/// Renders a subtle close icon button using the embedded `icons/close.svg` vector asset.
pub fn close_icon_button(
    id: impl Into<ElementId>,
    theme: &DsTheme,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let hover_bg = theme.control_hover_bg;
    div()
        .id(id)
        .w(px(26.0))
        .h(px(26.0))
        .rounded(px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(on_click)
        .child(svg_icon("icons/close.svg", 13.0, theme.muted))
}

/// Renders a capsule toggle switch (`38x20`).
pub fn toggle_switch(checked: bool, theme: &DsTheme) -> Div {
    let track = div()
        .w(px(38.0))
        .h(px(20.0))
        .rounded_full()
        .p(px(2.0))
        .flex()
        .items_center()
        .flex_none()
        .cursor_pointer();
    let track = if checked {
        track.justify_end().bg(theme.primary)
    } else {
        track
            .justify_start()
            .bg(theme.control_bg)
            .border_1()
            .border_color(theme.control_border)
    };
    let thumb = if checked {
        theme.primary_fg
    } else if theme.is_dark() {
        theme.text_secondary
    } else {
        theme.control_border
    };
    track.child(div().w(px(16.0)).h(px(16.0)).rounded_full().bg(thumb))
}

/// Formats a Unix epoch timestamp into `YYYY-MM-DD HH:MM`.
#[must_use]
pub fn format_epoch(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "—".to_owned())
}

/// Formats a Unix epoch timestamp into `YYYY-MM` group key.
#[must_use]
pub fn format_month_group(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|dt| dt.format("%Y-%m").to_string())
        .unwrap_or_else(|| "Unknown".to_owned())
}

/// Formats a Unix epoch timestamp into `MM/DD` short date.
#[must_use]
pub fn format_short_date(ts: i64) -> String {
    if (-62_167_219_200..=253_402_300_799).contains(&ts) {
        let z = ts.div_euclid(86_400) + 719_468;
        let _era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097) as u64;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = (doy - (153 * mp + 2) / 5 + 1) as u8;
        let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u8;
        let buf = [
            b'0' + (m / 10),
            b'0' + (m % 10),
            b'/',
            b'0' + (d / 10),
            b'0' + (d % 10),
        ];
        if let Ok(s) = std::str::from_utf8(&buf) {
            return s.to_owned();
        }
    }
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|dt| dt.format("%m/%d").to_string())
        .unwrap_or_else(|| "—".to_owned())
}

#[cfg(test)]
mod tests {
    use super::format_short_date;

    #[test]
    fn format_short_date_matches_chrono_across_boundaries() {
        let samples = [
            -62_167_219_200, // 0000-01-01
            -86_400,         // 1969-12-31
            -1,              // 1969-12-31 23:59:59
            0,               // 1970-01-01
            951_782_400,     // 2000-02-29 (400-year leap)
            1_709_164_800,   // 2024-02-29 (leap day)
            1_709_251_199,   // 2024-02-29 23:59:59
            1_709_251_200,   // 2024-03-01
            1_740_000_000,   // 2025-02-19
            4_107_456_000,   // 2100-02-28 (non-leap century)
            253_402_300_799, // 9999-12-31 23:59:59
            253_402_300_800, // 10000-01-01 (fallback path)
            i64::MAX,        // out-of-range fallback
        ];
        for ts in samples {
            let expected = chrono::DateTime::from_timestamp(ts, 0)
                .map(|dt| dt.format("%m/%d").to_string())
                .unwrap_or_else(|| "—".to_owned());
            assert_eq!(format_short_date(ts), expected, "mismatch for ts={ts}");
        }
    }
}
