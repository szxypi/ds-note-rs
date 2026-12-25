//! MarkText + Joplin Markdown chrome: bottom status bar, collapsible Outline TOC, and GFM callouts.

use crate::i18n_ui::UiLocaleExt;
use crate::state::{AppState, EditorMode};
use crate::theme::{DsTheme, resolve_editor_font};
use crate::views::editor_body::EditorUiState;
use crate::views::widgets::{ClickCb, hint};
use gpui::{
    AnyElement, ClickEvent, Context, FontFeatures, FontWeight, InteractiveElement, IntoElement,
    ParentElement, StatefulInteractiveElement, Styled, Window, div, px,
};
use std::rc::Rc;
use std::sync::Arc;

/// Callback invoked when clicking a heading in the Markdown Outline TOC.
pub type OutlineJumpCb<T> = Box<dyn Fn(&mut T, usize, usize, &mut Window, &mut Context<T>)>;
type RcOutlineJumpCb<T> = Rc<dyn Fn(&mut T, usize, usize, &mut Window, &mut Context<T>)>;

/// Renders the bottom `28px` status bar in RichText mode (block index, word/CJK count, Focus, Outline).
pub fn render_rich_status_bar<T: 'static>(
    state: &AppState,
    ui: &EditorUiState,
    editor_width: f32,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_toggle_focus: ClickCb<T>,
    on_toggle_outline: ClickCb<T>,
) -> AnyElement {
    let locale = state.locale;
    let (stats, outline) = state.cached_rich_chrome();
    let active_blk = (ui.active_block_idx + 1).min(stats.blocks.max(1));
    let heading_count = outline.len();
    let (blk_lbl, words, chars, duration) = if locale.is_cjk_zh() {
        (
            format!("块 {active_blk}/{}", stats.blocks),
            format!("{} 字", stats.words),
            format!("{} 字符", stats.chars),
            format!("约 {} 分钟", stats.reading_mins),
        )
    } else {
        (
            format!("Block {active_blk}/{}", stats.blocks),
            format!("{} words", stats.words),
            format!("{} chars", stats.chars),
            format!("~{} min", stats.reading_mins),
        )
    };
    let compact = editor_width < 640.0;
    let summary = format!("{blk_lbl}    {words}    {chars}    {duration}");
    let stats_label = if compact {
        format!("{blk_lbl}    {words}")
    } else {
        summary.clone()
    };
    let outline_lbl = format!("{} ({heading_count})", locale.pick("Outline", "大纲"));
    let mut right = div()
        .flex_none()
        .flex()
        .items_center()
        .gap_1p5()
        .child(chrome_pill(
            "rich-status-focus",
            locale.pick("Focus", "专注"),
            state.settings.md_focus_mode,
            theme,
            cx.listener(move |this, ev, w, cx| on_toggle_focus(this, ev, w, cx)),
        ))
        .child(chrome_pill(
            "rich-status-outline",
            &outline_lbl,
            ui.md_outline_open,
            theme,
            cx.listener(move |this, ev, w, cx| on_toggle_outline(this, ev, w, cx)),
        ));
    if !compact {
        right = right.child(
            div()
                .pl_1()
                .text_size(px(11.5))
                .text_color(theme.muted_subtle)
                .child(locale.pick("/ Commands · # Tags", "/ 块命令 · # 标签")),
        );
    }

    div()
        .id("rich-status-bar")
        .h(px(28.0))
        .px_3()
        .bg(theme.topbar_bg)
        .border_t_1()
        .border_color(theme.divider)
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .flex_none()
        .child(
            div()
                .id("rich-status-details")
                .tooltip(hint(summary))
                .min_w_0()
                .text_size(px(12.0))
                .text_color(theme.muted)
                .font_features(FontFeatures(Arc::new(vec![("tnum".to_owned(), 1)])))
                .truncate()
                .child(stats_label),
        )
        .child(right)
        .into_any_element()
}

/// Renders the collapsible document outline drawer in RichText mode.
pub fn render_rich_outline_panel<T: 'static>(
    state: &AppState,
    active_block_idx: usize,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_jump_block: crate::views::widgets::ArgCb<T, usize>,
) -> AnyElement {
    let locale = state.locale;
    let headings = state.cached_rich_outline();
    let active_idx = headings.iter().rposition(|h| h.block_idx <= active_block_idx);
    let jump_rc: crate::views::widgets::RcArgCb<T, usize> = on_jump_block.into();
    let mut list_col = div()
        .id("rich-outline-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .p_2()
        .flex()
        .flex_col()
        .gap_0p5();

    if headings.is_empty() {
        list_col = list_col.child(
            div()
                .px_2()
                .py_3()
                .text_size(px(12.5))
                .text_color(theme.muted_subtle)
                .child(locale.pick("No headings yet", "暂无标题")),
        );
    } else {
        for (i, h) in headings.iter().enumerate() {
            let active = active_idx == Some(i);
            let indent_px = 8.0 + f32::from(h.level.saturating_sub(1)) * 12.0;
            let (blk_idx, jump) = (h.block_idx, jump_rc.clone());
            let title = if h.title.is_empty() {
                format!("H{}", h.level)
            } else {
                h.title.clone()
            };
            list_col = list_col.child(
                div()
                    .id(("rich-outline-item", i))
                    .pl(px(indent_px))
                    .pr_2()
                    .py_1()
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .bg(if active {
                        theme.primary_soft
                    } else {
                        gpui::transparent_black()
                    })
                    .hover(|s| s.bg(theme.control_hover_bg))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .on_click(cx.listener(move |this, _, _, cx| jump(this, blk_idx, cx)))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(if active {
                                theme.primary
                            } else {
                                theme.muted_subtle
                            })
                            .flex_none()
                            .child(format!("H{}", h.level)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.5))
                            .font_weight(if active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if active {
                                theme.primary
                            } else {
                                theme.text_secondary
                            })
                            .truncate()
                            .child(title),
                    ),
            );
        }
    }

    div()
        .id("rich-outline-drawer")
        .w_full()
        .h_full()
        .flex_none()
        .bg(theme.sidebar_bg)
        .border_l_1()
        .border_color(theme.divider)
        .flex()
        .flex_col()
        .child(
            div()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(theme.divider)
                .text_size(px(12.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text_secondary)
                .child(locale.pick("Outline", "文档大纲")),
        )
        .child(list_col)
        .into_any_element()
}

/// Renders the bottom `28px` status bar across Markdown Edit, Preview, and Split modes.
#[allow(clippy::too_many_arguments)]
pub fn render_md_status_bar<T: 'static>(
    state: &AppState,
    ui: &EditorUiState,
    md_cursor: usize,
    heading_count: usize,
    editor_width: f32,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_toggle_focus: ClickCb<T>,
    on_toggle_outline: ClickCb<T>,
    on_toggle_sync_scroll: ClickCb<T>,
) -> AnyElement {
    let locale = state.locale;
    let stats = state.cached_markdown_stats(md_cursor);
    let (position, words, chars, duration) = if locale.is_cjk_zh() {
        (
            format!("行 {}，列 {}", stats.cursor_line, stats.cursor_col),
            format!("{} 字", stats.words),
            format!("{} 字符", stats.chars),
            format!("约 {} 分钟", stats.reading_mins),
        )
    } else {
        (
            format!("Ln {}, Col {}", stats.cursor_line, stats.cursor_col),
            format!("{} words", stats.words),
            format!("{} chars", stats.chars),
            format!("~{} min", stats.reading_mins),
        )
    };
    let compact = editor_width < 640.0;
    let summary = format!("{position}    {words}    {chars}    {duration}");
    let stats_label = if !compact {
        summary.clone()
    } else if state.editor_mode == EditorMode::MarkdownPreview {
        format!("{words}    {duration}")
    } else {
        format!("{position}    {words}")
    };
    let outline_lbl = format!("{} ({heading_count})", locale.pick("Outline", "大纲"));
    let mut right = div()
        .flex_none()
        .flex()
        .items_center()
        .gap_1p5()
        .child(chrome_pill(
            "md-status-focus",
            locale.pick("Focus", "专注"),
            state.settings.md_focus_mode,
            theme,
            cx.listener(move |this, ev, w, cx| on_toggle_focus(this, ev, w, cx)),
        ))
        .child(chrome_pill(
            "md-status-outline",
            &outline_lbl,
            ui.md_outline_open,
            theme,
            cx.listener(move |this, ev, w, cx| on_toggle_outline(this, ev, w, cx)),
        ));
    if state.editor_mode == EditorMode::MarkdownSplit {
        right = right.child(chrome_pill(
            "md-status-sync",
            locale.pick("Sync", "同步"),
            ui.md_sync_scroll,
            theme,
            cx.listener(move |this, ev, w, cx| on_toggle_sync_scroll(this, ev, w, cx)),
        ));
    }
    if !compact {
        right = right.child(div().pl_1().text_size(px(11.5)).text_color(theme.muted_subtle).child("Ctrl+/"));
    }

    div()
        .id("md-status-bar")
        .h(px(28.0))
        .px_3()
        .bg(theme.topbar_bg)
        .border_t_1()
        .border_color(theme.divider)
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .flex_none()
        .child(
            div()
                .id("md-status-details")
                .tooltip(hint(summary))
                .min_w_0()
                .text_size(px(12.0))
                .text_color(theme.muted)
                .font_features(FontFeatures(Arc::new(vec![("tnum".to_owned(), 1)])))
                .truncate()
                .child(stats_label),
        )
        .child(right)
        .into_any_element()
}

/// Renders the document outline inside the editor drawer.
pub fn render_md_outline_panel<T: 'static>(
    state: &AppState,
    md_cursor: usize,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_jump_outline: OutlineJumpCb<T>,
) -> AnyElement {
    let locale = state.locale;
    let headings = state.cached_markdown_outline();
    let active_idx = headings.iter().rposition(|h| h.byte_offset <= md_cursor);
    let jump_rc: RcOutlineJumpCb<T> = Rc::from(on_jump_outline);
    let mut list_col = div().id("md-outline-scroll").flex_1().min_h_0().overflow_y_scroll().p_2().flex().flex_col().gap_0p5();

    if headings.is_empty() {
        list_col = list_col.child(div().px_2().py_3().text_size(px(12.5)).text_color(theme.muted_subtle).child(locale.pick("No headings yet", "暂无标题")));
    } else {
        for (i, h) in headings.iter().enumerate() {
            let active = active_idx == Some(i);
            let indent_px = 8.0 + f32::from(h.level.saturating_sub(1)) * 12.0;
            let (byte_off, line_idx, jump) = (h.byte_offset, h.line_idx, jump_rc.clone());
            let title = if h.title.is_empty() { format!("H{}", h.level) } else { h.title.clone() };
            list_col = list_col.child(
                div()
                    .id(("md-outline-item", i))
                    .pl(px(indent_px))
                    .pr_2()
                    .py_1()
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .bg(if active { theme.primary_soft } else { gpui::transparent_black() })
                    .hover(|s| s.bg(theme.control_hover_bg))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .on_click(cx.listener(move |this, _, w, cx| jump(this, byte_off, line_idx, w, cx)))
                    .child(div().text_size(px(10.5)).text_color(if active { theme.primary } else { theme.muted_subtle }).flex_none().child(format!("H{}", h.level)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.5))
                            .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                            .text_color(if active { theme.primary } else { theme.text_secondary })
                            .truncate()
                            .child(title),
                    ),
            );
        }
    }

    div()
        .id("md-outline-drawer")
        .w_full()
        .h_full()
        .flex_none()
        .bg(theme.sidebar_bg)
        .border_l_1()
        .border_color(theme.divider)
        .flex()
        .flex_col()
        .child(div().px_3().py_2().border_b_1().border_color(theme.divider).text_size(px(12.5)).font_weight(FontWeight::SEMIBOLD).text_color(theme.text_secondary).child(locale.pick("Outline", "文档大纲")))
        .child(list_col)
        .into_any_element()
}

/// Parses GitHub Callout prefixes (`[!NOTE]`, `[!TIP]`, `[!IMPORTANT]`, `[!WARNING]`, `[!CAUTION]`).
#[must_use]
pub(crate) fn parse_gfm_callout(text: &str) -> Option<(&'static str, &str, u8)> {
    let trimmed = text.trim_start();
    for (tag, label, kind) in [("[!NOTE]", "NOTE", 0u8), ("[!TIP]", "TIP", 1), ("[!IMPORTANT]", "IMPORTANT", 2), ("[!WARNING]", "WARNING", 3), ("[!CAUTION]", "CAUTION", 4)] {
        if let Some(after) = trimmed.strip_prefix(tag) {
            let trimmed_after = after.trim_start_matches([' ', '\t']);
            let body = trimmed_after
                .strip_prefix("\r\n")
                .or_else(|| trimmed_after.strip_prefix('\n'))
                .unwrap_or(trimmed_after);
            return Some((label, body, kind));
        }
    }
    None
}

/// Renders a styled GFM Callout card for `[!NOTE]`, `[!TIP]`, `[!IMPORTANT]`, `[!WARNING]`, `[!CAUTION]`.
pub(crate) fn render_gfm_callout(
    label: &'static str,
    body: &str,
    kind: u8,
    base_font_size: f32,
    base_font_family: Option<&str>,
    theme: &DsTheme,
) -> AnyElement {
    let (accent, soft_bg) = match kind {
        1 => (theme.success, theme.success_soft),
        3 => (theme.warning, theme.warning_soft),
        4 => (theme.danger, theme.danger_soft),
        _ => (theme.primary, theme.primary_soft),
    };
    div()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .p_3()
        .rounded(px(8.0))
        .bg(soft_bg)
        .border_1()
        .border_color(accent.alpha(0.45))
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_size(px(11.5)).font_weight(FontWeight::BOLD).text_color(accent).child(label))
        .child(div().w_full().min_w_0().font(resolve_editor_font(base_font_family)).text_size(px(base_font_size)).line_height(gpui::relative(theme.body_leading())).text_color(theme.text).child(if body.is_empty() { " ".to_owned() } else { body.to_owned() }))
        .into_any_element()
}

fn chrome_pill(
    id: &'static str,
    label: &str,
    active: bool,
    theme: &DsTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(20.0))
        .px_2()
        .rounded(px(5.0))
        .cursor_pointer()
        .bg(if active { theme.primary_soft } else { theme.control_bg })
        .border_1()
        .border_color(if active { theme.primary_border } else { theme.divider })
        .flex()
        .items_center()
        .text_size(px(11.5))
        .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
        .text_color(if active { theme.primary } else { theme.text_secondary })
        .hover(|s| s.bg(theme.control_hover_bg))
        .on_click(on_click)
        .child(label.to_owned())
}

#[cfg(test)]
mod tests {
    use crate::markdown_edit::{compute_markdown_stats, extract_markdown_outline};
    use crate::rich_input_rules::{compute_rich_doc_stats, extract_rich_outline};
    use crate::rich_model::{BlockAlign, InlineRun, RichBlock};
    use crate::state::{AppState, EditorMode};

    #[test]
    fn parse_gfm_callout_handles_lf_and_crlf() {
        assert_eq!(super::parse_gfm_callout("[!NOTE]\nHello"), Some(("NOTE", "Hello", 0)));
        assert_eq!(super::parse_gfm_callout("[!WARNING]\r\nCareful"), Some(("WARNING", "Careful", 3)));
    }

    #[test]
    fn cached_rich_and_markdown_chrome_match_direct_scans_across_edits() {
        let mut state = AppState::with_demo_store();
        state.create_new_note(false);
        state.editor_doc.push_block(RichBlock::Heading {
            level: 1,
            runs: vec![InlineRun::plain("Overview")],
            align: BlockAlign::Left,
        });
        state.editor_doc.push_block(RichBlock::Paragraph {
            runs: vec![InlineRun::plain("Hello 世界")],
            align: BlockAlign::Left,
            indent: 0,
        });
        state.mark_editor_dirty();

        let (rich_stats, rich_outline) = state.cached_rich_chrome();
        assert_eq!(rich_stats, compute_rich_doc_stats(&state.editor_doc));
        assert_eq!(
            rich_outline.as_ref(),
            extract_rich_outline(&state.editor_doc).as_slice()
        );

        state.set_editor_mode(EditorMode::MarkdownEdit);
        let md = "# Title\n\nFirst line\n## 子标题\n内容 here".to_owned();
        state.set_editor_markdown_lazy(md.clone());
        let cursor = md.find("here").unwrap() + 2;
        let (md_stats, md_outline) = state.cached_markdown_chrome(cursor);
        assert_eq!(md_stats, compute_markdown_stats(&state.editor_markdown, cursor));
        assert_eq!(
            md_outline.as_ref(),
            extract_markdown_outline(&state.editor_markdown).as_slice()
        );
        assert_eq!(state.cached_markdown_outline().len(), md_outline.len());
    }
}
