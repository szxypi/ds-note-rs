//! Paired light and dark previews shared by the title bar and appearance settings.

use crate::i18n_ui::{UiLocale, UiLocaleExt};
use crate::theme::{DsTheme, ThemeMode, resolve_editor_font};
use crate::views::widgets::{hint, svg_icon, tool_button};
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, StatefulInteractiveElement, Styled, div, px,
};

fn family_description(mode: ThemeMode, locale: UiLocale) -> &'static str {
    match mode {
        ThemeMode::WorkBuddyLight | ThemeMode::WorkBuddyDark => locale.pick("Everyday notes", "日常记录"),
        ThemeMode::FolioLight | ThemeMode::FolioDark => locale.pick("Serif, short lines", "暖纸衬线，宽行距"),
        ThemeMode::TideLight | ThemeMode::TideDark => locale.pick("Wider, for code", "冷调宽栏，适合代码"),
        ThemeMode::SynologyLight | ThemeMode::SynologyDark => locale.pick("Classic blue", "经典蓝灰"),
        ThemeMode::FocusContrastLight | ThemeMode::FocusContrastDark => locale.pick("Bold outlines", "鲜明轮廓"),
    }
}

fn preview(mode: ThemeMode, selected: bool, locale: UiLocale) -> gpui::Stateful<Div> {
    let p = DsTheme::shared(mode);
    let label = mode.label(locale);
    div()
        .id(("theme-preview", mode as usize))
        .aria_label(label)
        .aria_selected(selected)
        .tooltip(hint(label))
        .flex_1()
        .min_w_0()
        .h(px(44.0))
        .rounded(px(8.0))
        .border_2()
        .border_color(if selected { p.primary } else { p.border })
        .hover(|s| s.border_color(p.primary))
        .active(|s| s.opacity(0.8))
        .bg(p.editor_bg)
        .cursor_pointer()
        .overflow_hidden()
        .flex()
        .items_center()
        .gap_2()
        .pr_2()
        .child(
            div()
                .h_full()
                .w(px(16.0))
                // Inner corners follow the 8px card radius minus its 2px border.
                .rounded_l(px(6.0))
                .bg(p.sidebar_bg)
                .flex()
                .items_center()
                .justify_center()
                .child(div().size(px(8.0)).rounded(px(2.0)).bg(p.primary)),
        )
        .child(
            div().font(resolve_editor_font(p.reading_family(None)))
                .text_size(px(16.0)).font_weight(FontWeight::SEMIBOLD)
                .text_color(p.text).child(locale.pick("Aa", "文")),
        )
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px((p.body_leading() - 1.4) * 12.0))
                .child(div().w(gpui::relative(p.reading_width(16) / 860.0)).h(px(2.0)).rounded_full().bg(p.text_secondary))
                .child(div().w(gpui::relative(0.6)).h(px(2.0)).rounded_full().bg(p.muted)),
        )
        .child(
            div().size(px(14.0)).flex_none()
                .when(selected, |el| el.child(svg_icon("icons/check.svg", 14.0, p.primary))),
        )
}

fn theme_pairs<T: 'static>(
    active_mode: ThemeMode,
    locale: UiLocale,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_select: impl Fn(&mut T, ThemeMode, &mut Context<T>) + Clone + 'static,
) -> Div {
    let heading = |icon, label| {
        div().flex_1().flex().items_center().justify_center().gap_1p5()
            .text_size(px(12.0)).text_color(theme.muted)
            .child(svg_icon(icon, 14.0, theme.muted))
            .child(label)
    };
    let mut pairs = div().flex().flex_col().gap_2().child(
        div().flex().items_center().gap_2()
            .child(div().w(px(132.0)))
            .child(heading("icons/sun.svg", locale.pick("Light", "浅色")))
            .child(heading("icons/moon.svg", locale.pick("Dark", "深色"))),
    );
    for (&light, &dark) in ThemeMode::light_modes().iter().zip(ThemeMode::dark_modes()) {
        let active = active_mode == light || active_mode == dark;
        let mut row = div()
            .flex()
            .gap_2()
            .items_center()
            .flex_none()
            .child(
                div()
                    .flex_none()
                    .w(px(132.0))
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div().text_size(px(14.0)).font_weight(FontWeight::SEMIBOLD)
                            .text_color(if active { theme.primary } else { theme.text })
                            .child(light.short_tag(locale)),
                    )
                    .child(
                        div().text_size(px(12.0)).text_color(theme.muted)
                            .child(family_description(light, locale)),
                    ),
            );
        for mode in [light, dark] {
            let select = on_select.clone();
            row = row.child(preview(mode, mode == active_mode, locale).on_click(
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    select(this, mode, cx);
                }),
            ));
        }
        pairs = pairs.child(row);
    }
    pairs
}

pub fn render_settings_theme_gallery<T: 'static>(
    active_mode: ThemeMode,
    locale: UiLocale,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_select: impl Fn(&mut T, ThemeMode, &mut Context<T>) + Clone + 'static,
) -> AnyElement {
    div()
        .flex_none()
        .p_4()
        .rounded(px(10.0))
        .bg(theme.card_bg)
        .border_1()
        .border_color(theme.divider)
        .child(theme_pairs(active_mode, locale, theme, cx, on_select))
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub fn render_topbar_theme_popover<T: 'static>(
    active_mode: ThemeMode,
    locale: UiLocale,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_select: impl Fn(&mut T, ThemeMode, &mut Context<T>) + Clone + 'static,
    on_toggle_family: impl Fn(&mut T, &mut Context<T>) + 'static,
    on_open_settings: impl Fn(&mut T, &mut Context<T>) + 'static,
    on_dismiss: impl Fn(&mut T, &mut Context<T>) + 'static,
) -> AnyElement {
    let toggle_label = if active_mode.is_dark() {
        locale.pick("Switch to light", "切至浅色")
    } else {
        locale.pick("Switch to dark", "切至深色")
    };
    let popover = div()
        .id("topbar-theme-popover")
        .absolute()
        .top(px(52.0))
        .right(px(if cfg!(target_os = "windows") { 188.0 } else { 16.0 }))
        .w(px(424.0))
        .p_4()
        .rounded(px(12.0))
        .bg(theme.modal_bg)
        .border_1()
        .border_color(theme.border)
        .shadow(theme.modal_shadow())
        .flex()
        .flex_col()
        .gap_2()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div().flex().items_center().justify_between()
                .child(div().text_size(px(16.0)).font_weight(FontWeight::SEMIBOLD)
                    .child(locale.pick("Appearance", "外观主题")))
                .child(
                    tool_button("top-theme-family-toggle", toggle_label, false, theme)
                        .px_2()
                        .text_color(theme.primary)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            on_toggle_family(this, cx);
                        }))
                        .child(svg_icon(
                            if active_mode.is_dark() { "icons/sun.svg" } else { "icons/moon.svg" },
                            16.0,
                            theme.primary,
                        ))
                        .child(toggle_label),
                ),
        )
        .child(theme_pairs(active_mode, locale, theme, cx, on_select))
        .child(
            div().mt_1().pt_2().border_t_1().border_color(theme.divider)
                .child(
                    div().id("top-theme-more-settings")
                        .h(px(28.0)).rounded(px(6.0)).px_1()
                        .flex().items_center().justify_between().cursor_pointer()
                        .hover(|s| s.bg(theme.control_hover_bg))
                        .text_size(px(13.0)).text_color(theme.text_secondary)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            on_open_settings(this, cx);
                        }))
                        .child(locale.pick("Desktop and theme settings", "桌面与主题设置"))
                        .child(svg_icon("icons/chevron-right.svg", 16.0, theme.muted)),
                ),
        );
    div()
        .id("theme-popover-scrim")
        .absolute()
        .inset_0()
        .occlude()
        .on_click(cx.listener(move |this, _, _, cx| on_dismiss(this, cx)))
        .child(popover)
        .into_any_element()
}
