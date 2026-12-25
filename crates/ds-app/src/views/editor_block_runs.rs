//! Multi-run inline span renderer with emergency URL/token line wrapping and link context menu.

use crate::rich_find::find_all_match_ranges;
use crate::rich_model::{BlockAlign, InlineRun};
use crate::theme::{DsTheme, mono_font, resolve_editor_font};
use crate::views::editor_body::EditorCtxTarget;
use gpui::{
    AnyElement, Context, FontWeight, HighlightStyle, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, StatefulInteractiveElement, Styled, StyledText, div, px,
};

/// Renders `text`, highlighting every case-insensitive match of `query` when non-empty.
pub(crate) fn render_highlighted_text(
    text: &str,
    query: Option<&str>,
    active: bool,
    theme: &DsTheme,
) -> AnyElement {
    if text.is_empty() {
        return " ".into_any_element();
    }
    if let Some(q) = query
        && !q.trim().is_empty()
    {
        let ranges = find_all_match_ranges(text, q);
        if !ranges.is_empty() {
            let style = HighlightStyle {
                background_color: Some(theme.match_bg(active)),
                ..Default::default()
            };
            return StyledText::new(text.to_owned())
                .with_highlights(ranges.into_iter().map(|r| (r, style)))
                .into_any_element();
        }
    }
    text.to_owned().into_any_element()
}

pub(crate) fn split_runs_into_lines(runs: &[InlineRun]) -> Vec<Vec<InlineRun>> {
    let mut lines: Vec<Vec<InlineRun>> = vec![Vec::new()];
    for run in runs {
        let mut parts = run.text.split('\n');
        if let Some(first) = parts.next()
            && !first.is_empty()
        {
            lines.last_mut().unwrap().push(InlineRun {
                text: first.to_owned(),
                style: run.style.clone(),
            });
        }
        for part in parts {
            let mut next_line = Vec::new();
            if !part.is_empty() {
                next_line.push(InlineRun {
                    text: part.to_owned(),
                    style: run.style.clone(),
                });
            }
            lines.push(next_line);
        }
    }
    lines
}

#[allow(clippy::too_many_arguments)]
fn render_run_line<T: 'static>(
    runs: &[InlineRun],
    font_size: f32,
    base_font_family: Option<&str>,
    heading_bold: bool,
    align: BlockAlign,
    find_query: Option<&str>,
    active_find: bool,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_open_link: impl Fn(&mut T, String, &mut Context<T>) + Clone + 'static,
    on_context_menu: impl Fn(&mut T, EditorCtxTarget, Option<String>, f32, f32, &mut Context<T>) + Clone + 'static,
) -> AnyElement {
    if runs.is_empty() {
        return build_run_span(
            0,
            &InlineRun::plain(""),
            font_size,
            base_font_family,
            heading_bold,
            true,
            align,
            find_query,
            active_find,
            theme,
            cx,
            on_open_link,
            on_context_menu,
        )
        .into_any_element();
    }
    if runs.len() == 1 {
        let single = build_run_span(
            0,
            &runs[0],
            font_size,
            base_font_family,
            heading_bold,
            true,
            align,
            find_query,
            active_find,
            theme,
            cx,
            on_open_link,
            on_context_menu,
        );
        return single.into_any_element();
    }

    let mut row = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_baseline();
    row = match align {
        BlockAlign::Left => row.justify_start(),
        BlockAlign::Center => row.justify_center(),
        BlockAlign::Right => row.justify_end(),
    };
    for (i, run) in runs.iter().enumerate() {
        row = row.child(build_run_span(
            i,
            run,
            font_size,
            base_font_family,
            heading_bold,
            false,
            align,
            find_query,
            active_find,
            theme,
            cx,
            on_open_link.clone(),
            on_context_menu.clone(),
        ));
    }
    row.into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_runs<T: 'static>(
    runs: &[InlineRun],
    font_size: f32,
    base_font_family: Option<&str>,
    heading_bold: bool,
    align: BlockAlign,
    find_query: Option<&str>,
    active_find: bool,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_open_link: impl Fn(&mut T, String, &mut Context<T>) + Clone + 'static,
    on_context_menu: impl Fn(&mut T, EditorCtxTarget, Option<String>, f32, f32, &mut Context<T>) + Clone + 'static,
) -> AnyElement {
    if !runs.iter().any(|r| r.text.contains('\n')) {
        return render_run_line(
            runs,
            font_size,
            base_font_family,
            heading_bold,
            align,
            find_query,
            active_find,
            theme,
            cx,
            on_open_link,
            on_context_menu,
        );
    }

    let lines = split_runs_into_lines(runs);
    let mut col = div().w_full().min_w_0().flex().flex_col();
    for (line_idx, line_runs) in lines.iter().enumerate() {
        col = col.child(div().id(("run-line", line_idx)).w_full().min_w_0().child(render_run_line(
            line_runs,
            font_size,
            base_font_family,
            heading_bold,
            align,
            find_query,
            active_find,
            theme,
            cx,
            on_open_link.clone(),
            on_context_menu.clone(),
        )));
    }
    col.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn build_run_span<T: 'static>(
    idx: usize,
    run: &InlineRun,
    font_size: f32,
    base_font_family: Option<&str>,
    heading_bold: bool,
    single_run: bool,
    align: BlockAlign,
    find_query: Option<&str>,
    active_find: bool,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_open_link: impl Fn(&mut T, String, &mut Context<T>) + Clone + 'static,
    on_context_menu: impl Fn(&mut T, EditorCtxTarget, Option<String>, f32, f32, &mut Context<T>) + Clone + 'static,
) -> gpui::Stateful<gpui::Div> {
    let size = effective_run_font_size(run.style.font_size, font_size, heading_bold);
    let font = if run.style.code {
        mono_font()
    } else {
        resolve_editor_font(run.style.font_family.as_deref().or(base_font_family))
    };
    let mut span = div()
        .id(("run", idx))
        .min_w_0()
        .font(font)
        .text_size(px(size))
        .line_height(gpui::relative(if heading_bold { 1.4 } else { theme.body_leading() }))
        .text_color(if run.style.link.is_some() {
            theme.primary
        } else {
            theme.text
        })
        .font_weight(if heading_bold || run.style.bold {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        });
    span = if single_run {
        let aligned = span.w_full();
        match align {
            BlockAlign::Left => aligned.text_left(),
            BlockAlign::Center => aligned.text_center(),
            BlockAlign::Right => aligned.text_right(),
        }
    } else {
        span.max_w_full()
    };
    if run.style.italic {
        span = span.italic();
    }
    if run.style.underline || run.style.link.is_some() {
        span = span.underline();
    }
    if run.style.strikethrough {
        span = span.line_through();
    }
    if run.style.code {
        span = span
            .font(mono_font())
            .text_size(px((size * 0.92).max(13.5)))
            .px_1p5()
            .py(px(1.0))
            .mx(px(2.0))
            .rounded(px(5.0))
            .bg(theme.control_bg)
            .border_1()
            .border_color(theme.divider)
            .text_color(theme.primary);
    } else if run.style.bg_color.is_some() {
        span = span.px_1().rounded(px(3.0)).bg(theme.mark_bg());
    }
    if run.style.sub {
        span = span.text_size(px((size * 0.78).max(9.0))).mt(px(3.0));
    } else if run.style.sup {
        span = span.text_size(px((size * 0.78).max(9.0))).mb(px(3.0));
    }
    if let Some(href) = &run.style.link {
        let link_target = href.clone();
        let open_cb = on_open_link;
        let link_ctx = href.clone();
        let link_text = run.text.clone();
        let ctx_cb = on_context_menu;
        span = span
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                open_cb(this, link_target.clone(), cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    ctx_cb(
                        this,
                        EditorCtxTarget::Text(link_text.clone()),
                        Some(link_ctx.clone()),
                        f32::from(ev.position.x),
                        f32::from(ev.position.y),
                        cx,
                    );
                }),
            );
    }
    span.child(render_highlighted_text(
        &run.text,
        find_query,
        active_find,
        theme,
    ))
}

/// Scales legacy web-clipped inline HTML `font_size` spans proportionally to `base_font_size`.
#[must_use]
pub(crate) fn effective_run_font_size(raw_px: u8, base_font_size: f32, heading_bold: bool) -> f32 {
    if heading_bold || raw_px == 0 {
        return base_font_size;
    }
    let scaled = f32::from(raw_px) * (base_font_size / 14.0);
    if raw_px <= 14 {
        scaled.clamp((base_font_size * 0.92).max(14.0), base_font_size)
    } else {
        scaled.clamp(base_font_size, (base_font_size * 2.1).min(42.0))
    }
}

#[cfg(test)]
mod tests {
    use super::{effective_run_font_size, split_runs_into_lines};
    use crate::rich_model::{InlineRun, InlineStyle};

    #[test]
    fn split_runs_into_lines_preserves_styles_and_blank_lines() {
        let bold = InlineStyle {
            bold: true,
            ..Default::default()
        };
        let runs = vec![
            InlineRun::plain("user"),
            InlineRun::plain("\npass"),
            InlineRun {
                text: "\n".to_owned(),
                style: InlineStyle::default(),
            },
            InlineRun {
                text: "bold1\n\nbold2".to_owned(),
                style: bold.clone(),
            },
        ];
        let lines = split_runs_into_lines(&runs);
        assert_eq!(lines.len(), 5);
        assert_eq!(lines[0], vec![InlineRun::plain("user")]);
        assert_eq!(lines[1], vec![InlineRun::plain("pass")]);
        assert_eq!(
            lines[2],
            vec![InlineRun {
                text: "bold1".to_owned(),
                style: bold.clone(),
            }]
        );
        assert!(lines[3].is_empty());
        assert_eq!(
            lines[4],
            vec![InlineRun {
                text: "bold2".to_owned(),
                style: bold,
            }]
        );
    }

    #[test]
    fn scales_legacy_web_clipped_font_sizes_proportionally() {
        assert!((effective_run_font_size(0, 16.0, false) - 16.0).abs() < 0.01);
        assert!((effective_run_font_size(12, 16.0, false) - 14.72).abs() < 0.01);
        assert!((effective_run_font_size(14, 16.0, false) - 16.0).abs() < 0.01);
        assert!((effective_run_font_size(18, 16.0, false) - 20.571).abs() < 0.01);
        assert!((effective_run_font_size(28, 16.0, false) - 32.0).abs() < 0.01);
        assert!((effective_run_font_size(12, 20.0, false) - 18.4).abs() < 0.01);
        assert!((effective_run_font_size(14, 20.0, false) - 20.0).abs() < 0.01);
        assert!((effective_run_font_size(18, 20.0, false) - 25.714).abs() < 0.01);
        assert!((effective_run_font_size(28, 20.0, false) - 40.0).abs() < 0.01);
        assert!((effective_run_font_size(12, 24.0, true) - 24.0).abs() < 0.01);
    }
}
