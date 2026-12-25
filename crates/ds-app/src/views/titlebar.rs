//! Client-decorated GPUI titlebar with Win10/Win11 Fluent SVG caption buttons.

#[cfg(test)]
use crate::assets_icons::{
    WIN_CAPTION_CLOSE_SVG, WIN_CAPTION_FULLSCREEN_SVG, WIN_CAPTION_MAX_SVG, WIN_CAPTION_MIN_SVG,
    WIN_CAPTION_RESTORE_SVG,
};
use crate::theme::DsTheme;
use gpui::{
    App, ClickEvent, Decorations, FontWeight, Hsla, InteractiveElement, IntoElement, MouseButton,
    ObjectFit, ParentElement, StatefulInteractiveElement, Styled, StyledImage, Svg,
    TitlebarOptions, Window, WindowControlArea, div, img, point, px, rgb, svg,
};

/// Transparent client-decorated titlebar options for `ds-note-rs`.
#[must_use]
pub fn window_titlebar_options() -> TitlebarOptions {
    TitlebarOptions {
        title: Some("Synology Note Station".into()),
        appears_transparent: true,
        traffic_light_position: Some(point(px(14.0), px(15.0))),
    }
}

/// Returns the embedded 12x12 Fluent SVG bytes for Maximize/Restore caption button.
#[cfg(test)]
#[must_use]
pub const fn windows_maximize_svg(is_maximized: bool) -> &'static [u8] {
    if is_maximized {
        WIN_CAPTION_RESTORE_SVG
    } else {
        WIN_CAPTION_MAX_SVG
    }
}

/// Returns the embedded asset path for the Maximize/Restore caption button SVG.
#[must_use]
pub const fn windows_maximize_svg_path(is_maximized: bool) -> &'static str {
    if is_maximized {
        "icons/win-caption-restore.svg"
    } else {
        "icons/win-caption-max.svg"
    }
}

fn caption_svg(path: &'static str, color: Hsla) -> Svg {
    svg()
        .path(path)
        .size(px(12.0))
        .flex_none()
        .text_color(color)
}

/// Only the brand and empty space are draggable. Search and command hit areas stay interactive.
pub(crate) fn drag_region(id: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h_full()
        .window_control_area(WindowControlArea::Drag)
        .on_mouse_down(MouseButton::Left, |event, window, _| {
            if event.click_count >= 2 {
                window.zoom_window();
            }
        })
}

/// Renders the app identity, workspace commands and native caption controls on a single row.
pub fn render_titlebar(
    is_active: bool,
    is_maximized: bool,
    decorations: Decorations,
    brand_width: f32,
    commands: impl IntoElement,
    theme: &DsTheme,
    on_close_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let fg = if is_active { theme.text } else { theme.muted };
    let left_pad = if cfg!(target_os = "macos") {
        px(78.0)
    } else {
        px(16.0)
    };
    let controls_el =
        render_caption_controls(is_active, is_maximized, decorations, theme, on_close_click);

    div()
        .id("ds-window-titlebar")
        .w_full()
        .h(px(56.0))
        .bg(theme.topbar_bg)
        .border_b_1()
        .border_color(theme.border)
        .flex()
        .items_center()
        .flex_none()
        .child(
            drag_region("titlebar-brand")
                .w(px(brand_width))
                .min_w(left_pad + px(204.0))
                .pl(left_pad)
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    img("icons/app-256.png")
                        .size(px(24.0))
                        .flex_none()
                        .object_fit(ObjectFit::Contain),
                )
                .child(
                    div()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .child("Synology Note Station"),
                ),
        )
        .child(commands)
        .child(controls_el)
}

/// Title bar of the Zen reading view: a drag area, the exit button and the caption controls.
pub(crate) fn render_zen_titlebar(
    is_active: bool,
    is_maximized: bool,
    decorations: Decorations,
    exit_button: impl IntoElement,
    theme: &DsTheme,
    on_close_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id("ds-zen-titlebar")
        .w_full()
        // The macOS traffic lights are positioned for this height.
        .h(px(56.0))
        .bg(theme.editor_bg)
        .flex()
        .items_center()
        .flex_none()
        .child(drag_region("titlebar-zen-drag").flex_1().min_w_0())
        .child(div().flex_none().mr_2().child(exit_button))
        .child(render_caption_controls(
            is_active,
            is_maximized,
            decorations,
            theme,
            on_close_click,
        ))
}

/// Caption buttons for the current platform; macOS draws its own traffic lights.
fn render_caption_controls(
    is_active: bool,
    is_maximized: bool,
    decorations: Decorations,
    theme: &DsTheme,
    on_close_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let fg = if is_active { theme.text } else { theme.muted };
    let hover_bg = theme.control_hover_bg;
    if cfg!(target_os = "macos") {
        div().into_any_element()
    } else if cfg!(target_os = "windows") {
        render_windows_caption_controls(is_maximized, fg, hover_bg, theme).into_any_element()
    } else if matches!(decorations, Decorations::Client { .. }) {
        render_linux_caption_controls(is_maximized, fg, hover_bg, theme, on_close_click)
            .into_any_element()
    } else {
        div().into_any_element()
    }
}

fn render_windows_caption_controls(
    is_maximized: bool,
    fg: Hsla,
    hover_bg: Hsla,
    theme: &DsTheme,
) -> impl IntoElement {
    let active_bg = theme.sidebar_active;
    div()
        .id("win-caption-controls")
        .flex()
        .items_center()
        .h_full()
        .flex_none()
        .pr_0()
        .child(
            div()
                .id("caption-fullscreen")
                .flex()
                .items_center()
                .justify_center()
                .w(px(40.0))
                .h_full()
                .occlude()
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .active(move |s| s.bg(active_bg))
                .on_click(|_, window, _| window.toggle_fullscreen())
                .child(caption_svg("icons/win-caption-fullscreen.svg", fg)),
        )
        .child(
            div()
                .id("win-caption-min")
                .flex()
                .items_center()
                .justify_center()
                .w(px(46.0))
                .h_full()
                .occlude()
                .window_control_area(WindowControlArea::Min)
                .hover(move |s| s.bg(hover_bg))
                .active(move |s| s.bg(active_bg))
                .child(caption_svg("icons/win-caption-min.svg", fg)),
        )
        .child(
            div()
                .id("win-caption-max")
                .flex()
                .items_center()
                .justify_center()
                .w(px(46.0))
                .h_full()
                .occlude()
                .window_control_area(WindowControlArea::Max)
                .hover(move |s| s.bg(hover_bg))
                .active(move |s| s.bg(active_bg))
                .child(caption_svg(windows_maximize_svg_path(is_maximized), fg)),
        )
        .child(
            div()
                .id("win-caption-close")
                .group("win-caption-close")
                .flex()
                .items_center()
                .justify_center()
                .w(px(46.0))
                .h_full()
                .occlude()
                .window_control_area(WindowControlArea::Close)
                .hover(|s| s.bg(rgb(0xC42B1C)))
                .active(|s| s.bg(rgb(0xB22417)))
                .child(
                    caption_svg("icons/win-caption-close.svg", fg)
                        .group_hover("win-caption-close", |s| s.text_color(rgb(0xFFFFFF))),
                ),
        )
}

fn render_linux_caption_controls(
    is_maximized: bool,
    fg: Hsla,
    hover_bg: Hsla,
    theme: &DsTheme,
    on_close_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let danger_bg = theme.danger;
    let danger_fg = theme.primary_fg;
    div()
        .id("linux-caption-controls")
        .flex()
        .items_center()
        .gap_1()
        .h_full()
        .flex_none()
        .pr_2()
        .child(
            div()
                .id("linux-caption-full")
                .flex()
                .items_center()
                .justify_center()
                .w(px(28.0))
                .h(px(28.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .occlude()
                .hover(move |s| s.bg(hover_bg))
                .on_click(|_, window, _| window.toggle_fullscreen())
                .child(caption_svg("icons/win-caption-fullscreen.svg", fg)),
        )
        .child(
            div()
                .id("linux-caption-min")
                .flex()
                .items_center()
                .justify_center()
                .w(px(28.0))
                .h(px(28.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .occlude()
                .hover(move |s| s.bg(hover_bg))
                .on_click(|_, window, _| window.minimize_window())
                .child(caption_svg("icons/win-caption-min.svg", fg)),
        )
        .child(
            div()
                .id("linux-caption-max")
                .flex()
                .items_center()
                .justify_center()
                .w(px(28.0))
                .h(px(28.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .occlude()
                .hover(move |s| s.bg(hover_bg))
                .on_click(|_, window, _| window.zoom_window())
                .child(caption_svg(windows_maximize_svg_path(is_maximized), fg)),
        )
        .child(
            div()
                .id("linux-caption-close")
                .group("linux-caption-close")
                .flex()
                .items_center()
                .justify_center()
                .w(px(28.0))
                .h(px(28.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .occlude()
                .hover(move |s| s.bg(danger_bg))
                .on_click(on_close_click)
                .child(
                    caption_svg("icons/win-caption-close.svg", fg)
                        .group_hover("linux-caption-close", move |s| s.text_color(danger_fg)),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::AssetSource;

    #[test]
    fn windows_caption_svgs_are_distinct_and_valid() {
        assert_ne!(WIN_CAPTION_MIN_SVG, WIN_CAPTION_MAX_SVG);
        assert_ne!(WIN_CAPTION_MAX_SVG, WIN_CAPTION_RESTORE_SVG);
        assert_ne!(WIN_CAPTION_CLOSE_SVG, WIN_CAPTION_FULLSCREEN_SVG);
        assert_eq!(windows_maximize_svg(false), WIN_CAPTION_MAX_SVG);
        assert_eq!(windows_maximize_svg(true), WIN_CAPTION_RESTORE_SVG);
    }

    #[test]
    fn titlebar_app_icon_asset_is_valid_png() {
        let bytes = crate::assets::EmbeddedAssets
            .load("icons/app-256.png")
            .unwrap()
            .expect("icons/app-256.png must be embedded");
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    }
}
