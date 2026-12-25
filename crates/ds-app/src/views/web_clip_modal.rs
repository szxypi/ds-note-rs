//! Modal UI for single and batch webpage clipping, AI organization, and smart notebook routing.

use crate::i18n_ui::UiLocaleExt;
use crate::state::AppState;
use crate::theme::DsTheme;
use crate::views::ai_modals::{AI_ICON, ai_button, ai_chip, caption, footer, notice};
use crate::views::widgets::{close_icon_button, pill_badge, svg_icon};
use crate::web_clip_state::{WebClipDestination, WebClipItem, WebClipItemStatus, WebClipUiState};
use ds_ai::parse_web_urls;
use ds_types::id::ObjectId;
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement, StatefulInteractiveElement, Styled, Window, div, px,
};

/// User actions emitted by the Web Clip & Organize modal.
#[derive(Debug, Clone)]
pub enum WebClipAction {
    Close,
    OpenSettingsAi,
    PasteClipboard,
    ClearUrls,
    SetDestination(WebClipDestination),
    ToggleUseAi,
    ToggleIncludeSummary,
    ToggleAutoTag,
    Run,
    Stop,
    ClearResults,
    OpenNote(ObjectId),
}

fn emit_wc<T: 'static, F>(
    cx: &Context<T>,
    cb: &F,
    action: WebClipAction,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static
where
    F: Fn(&mut T, WebClipAction, &mut Context<T>) + Clone + 'static,
{
    let cb = cb.clone();
    cx.listener(move |this, _: &ClickEvent, _, cx| cb(this, action.clone(), cx))
}

/// Renders the Web Clip & Organize modal inside a dismissable scrim.
pub fn render_web_clip_modal<T: 'static>(
    state: &AppState,
    ui: &WebClipUiState,
    theme: &DsTheme,
    cx: &mut Context<T>,
    on_action: impl Fn(&mut T, WebClipAction, &mut Context<T>) + Clone + 'static,
) -> AnyElement {
    let locale = state.locale;
    let is_zh = locale.is_cjk_zh();
    let session = &ui.session;
    let ai_ready = state.ai_readiness().is_ok();

    let raw_urls = ui.urls_input.read(cx).text.clone();
    let parsed = parse_web_urls(&raw_urls);
    let url_count = parsed.urls.len();

    let title = if is_zh {
        "网页自动整理归纳"
    } else {
        "Web Clip & Organize"
    };

    // URL stats row
    let mut url_stats = div().flex().items_center().flex_wrap().gap_1p5();
    if url_count > 0 {
        url_stats = url_stats.child(pill_badge(
            if is_zh {
                format!("已识别 {url_count} 个网址")
            } else {
                format!("{url_count} URL(s) detected")
            },
            theme.primary,
            theme.primary_soft,
        ));
    }
    if parsed.duplicates_removed > 0 {
        url_stats = url_stats.child(pill_badge(
            if is_zh {
                format!("已去重 {}", parsed.duplicates_removed)
            } else {
                format!("{} duplicate(s) removed", parsed.duplicates_removed)
            },
            theme.muted,
            theme.control_bg,
        ));
    }
    if !parsed.invalid.is_empty() {
        url_stats = url_stats.child(pill_badge(
            if is_zh {
                format!("忽略 {} 项无效输入", parsed.invalid.len())
            } else {
                format!("{} invalid skipped", parsed.invalid.len())
            },
            theme.warning,
            theme.warning_soft,
        ));
    }

    let url_header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(caption(
            if is_zh {
                "网址链接（支持单个或批量粘贴）"
            } else {
                "Web URLs (single or batch)"
            },
            theme,
        ))
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .child(
                    ai_chip(
                        "wc-paste-btn",
                        if is_zh { "粘贴剪贴板" } else { "Paste" },
                        false,
                        theme,
                    )
                    .on_click(emit_wc(cx, &on_action, WebClipAction::PasteClipboard)),
                )
                .when(!raw_urls.trim().is_empty(), |el| {
                    el.child(
                        ai_chip(
                            "wc-clear-urls-btn",
                            if is_zh { "清空" } else { "Clear" },
                            false,
                            theme,
                        )
                        .on_click(emit_wc(cx, &on_action, WebClipAction::ClearUrls)),
                    )
                }),
        );

    // Destination notebook chips: Auto-assign first, then all writable notebooks
    let writable_notebooks = state.ai_notebook_catalog();
    let is_auto = matches!(session.destination, WebClipDestination::AutoAssign);
    let mut nb_chips = div().flex().flex_wrap().gap_1p5().child(
        ai_chip(
            "wc-dest-auto",
            if is_zh {
                "智能分配笔记本"
            } else {
                "Auto-assign notebook"
            },
            is_auto,
            theme,
        )
        .child(svg_icon(
            AI_ICON,
            12.0,
            if is_auto {
                theme.primary
            } else {
                theme.muted
            },
        ))
        .on_click(emit_wc(
            cx,
            &on_action,
            WebClipAction::SetDestination(WebClipDestination::AutoAssign),
        )),
    );
    for (i, (nb_id, nb_title)) in writable_notebooks.iter().enumerate() {
        let selected = matches!(
            &session.destination,
            WebClipDestination::Notebook(id) if id == nb_id
        );
        nb_chips = nb_chips.child(
            ai_chip(("wc-dest-nb", i), nb_title.clone(), selected, theme).on_click(emit_wc(
                cx,
                &on_action,
                WebClipAction::SetDestination(WebClipDestination::Notebook(nb_id.clone())),
            )),
        );
    }

    // Options row
    let use_ai_active = session.use_ai && ai_ready;
    let opts_row = div()
        .flex()
        .items_center()
        .flex_wrap()
        .gap_1p5()
        .child(
            ai_chip(
                "wc-opt-ai",
                if is_zh {
                    "AI 智能整理归纳"
                } else {
                    "AI Organize"
                },
                use_ai_active,
                theme,
            )
            .on_click(emit_wc(cx, &on_action, WebClipAction::ToggleUseAi)),
        )
        .when(use_ai_active, |el| {
            el.child(
                ai_chip(
                    "wc-opt-summary",
                    if is_zh {
                        "生成摘要要点"
                    } else {
                        "Include Summary"
                    },
                    session.include_summary,
                    theme,
                )
                .on_click(emit_wc(cx, &on_action, WebClipAction::ToggleIncludeSummary)),
            )
            .child(
                ai_chip(
                    "wc-opt-tags",
                    if is_zh {
                        "自动打标签"
                    } else {
                        "Auto Tag"
                    },
                    session.auto_tag,
                    theme,
                )
                .on_click(emit_wc(cx, &on_action, WebClipAction::ToggleAutoTag)),
            )
        });

    let ai_disabled_banner = if !ai_ready {
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_1().min_w_0().child(notice(
                    "icons/info.svg",
                    if is_zh {
                        "当前未启用 AI，将自动以「正文提取模式」保存网页内容并附带来源链接。如需摘要、标签与智能分本，请先配置 AI。"
                    } else {
                        "AI is not configured yet. Pages will be clipped in clean extract-only mode. Configure AI to enable summarization, tagging, and auto-assignment."
                    },
                    theme.text_secondary,
                    theme.control_bg,
                )))
                .child(
                    ai_button(
                        "wc-open-ai-settings",
                        Some(AI_ICON),
                        if is_zh { "配置 AI" } else { "Configure AI" },
                        false,
                        true,
                        theme,
                    )
                    .on_click(emit_wc(cx, &on_action, WebClipAction::OpenSettingsAi)),
                ),
        )
    } else if !session.use_ai {
        Some(div().child(notice(
            "icons/info.svg",
            if is_zh {
                "已切换为仅提取原文模式，将跳过 AI 调用并保存为整洁的 Markdown 笔记。"
            } else {
                "Extract-only mode: AI is skipped and cleaned Markdown is saved directly."
            },
            theme.text_secondary,
            theme.control_bg,
        )))
    } else {
        None
    };

    let mut card = div()
        .id("web-clip-card")
        .occlude()
        .w(px(680.0))
        .max_w_full()
        .max_h_full()
        .overflow_y_scroll()
        .p_5()
        .rounded(px(12.0))
        .bg(theme.modal_bg)
        .border_1()
        .border_color(theme.border)
        .shadow(theme.modal_shadow())
        .flex()
        .flex_col()
        .gap_3()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .child(svg_icon("icons/globe.svg", 17.0, theme.primary))
                        .child(
                            div()
                                .text_size(px(17.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme.text)
                                .truncate()
                                .child(title),
                        ),
                )
                .child(close_icon_button(
                    "wc-x-close",
                    theme,
                    emit_wc(cx, &on_action, WebClipAction::Close),
                )),
        )
        .child(url_header)
        .child(ui.urls_input.clone())
        .when(
            url_count > 0 || parsed.duplicates_removed > 0 || !parsed.invalid.is_empty(),
            |el| el.child(url_stats),
        )
        .child(caption(
            if is_zh {
                "保存位置"
            } else {
                "Destination notebook"
            },
            theme,
        ))
        .child(nb_chips)
        .when(is_auto && !state.settings.ai.excluded_notebook_ids.is_empty(), |el| {
            el.child(
                div()
                    .text_size(px(11.5))
                    .text_color(theme.muted)
                    .child(if is_zh {
                        "已排除 AI 隐私黑名单中的笔记本，智能分配不会写入这些笔记本。"
                    } else {
                        "Notebooks excluded by AI privacy rules will not be chosen by auto-assign."
                    }),
            )
        })
        .child(caption(
            if is_zh { "整理选项" } else { "Options" },
            theme,
        ))
        .child(opts_row)
        .when_some(ai_disabled_banner, |el, banner| el.child(banner))
        .when(use_ai_active, |el| {
            el.child(caption(
                if is_zh {
                    "补充整理要求（可选）"
                } else {
                    "Custom instruction (optional)"
                },
                theme,
            ))
            .child(ui.instruction_input.clone())
        });

    if !session.items.is_empty() {
        let (done, failed, cancelled, total) = session.counts();
        let summary_text = if session.running {
            if is_zh {
                format!("正在处理：{done}/{total} 完成，{failed} 失败")
            } else {
                format!("Processing: {done}/{total} done, {failed} failed")
            }
        } else if cancelled > 0 {
            if is_zh {
                format!("已停止：{done}/{total} 完成，{failed} 失败，{cancelled} 已取消")
            } else {
                format!("Stopped: {done}/{total} done, {failed} failed, {cancelled} cancelled")
            }
        } else if is_zh {
            format!("整理完成：{done}/{total} 成功，{failed} 失败")
        } else {
            format!("Finished: {done}/{total} succeeded, {failed} failed")
        };

        let mut list = div()
            .id("wc-results-list")
            .max_h(px(230.0))
            .overflow_y_scroll()
            .rounded(px(8.0))
            .bg(theme.control_bg)
            .border_1()
            .border_color(theme.border)
            .p_2()
            .flex()
            .flex_col()
            .gap_1p5();
        for (i, item) in session.items.iter().enumerate() {
            list = list.child(render_clip_item_row(i, item, is_zh, theme, cx, &on_action));
        }

        card = card
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(caption(summary_text, theme))
                    .when(!session.running, |el| {
                        el.child(
                            ai_chip(
                                "wc-clear-results",
                                if is_zh { "清除列表" } else { "Clear list" },
                                false,
                                theme,
                            )
                            .on_click(emit_wc(cx, &on_action, WebClipAction::ClearResults)),
                        )
                    }),
            )
            .child(list);
    }

    let can_run = !session.running && url_count > 0;
    let run_label = if is_zh {
        if url_count == 0 {
            "开始整理".to_owned()
        } else {
            format!("开始整理 ({url_count})")
        }
    } else if url_count == 0 {
        "Clip & Organize".to_owned()
    } else {
        format!("Clip & Organize ({url_count})")
    };

    let mut action_footer = footer();
    if let Some(last_id) = session.last_created_note_id.clone()
        && !session.running
    {
        action_footer = action_footer.child(
            ai_button(
                "wc-open-latest",
                Some("icons/external.svg"),
                if is_zh {
                    "打开最新笔记"
                } else {
                    "Open Latest"
                },
                false,
                true,
                theme,
            )
            .on_click(emit_wc(cx, &on_action, WebClipAction::OpenNote(last_id))),
        );
    }
    action_footer = action_footer.child(
        ai_button(
            "wc-close-btn",
            None,
            if is_zh { "关闭" } else { "Close" },
            false,
            true,
            theme,
        )
        .on_click(emit_wc(cx, &on_action, WebClipAction::Close)),
    );
    if session.running {
        action_footer = action_footer.child(
            ai_button(
                "wc-stop-btn",
                Some("icons/pause.svg"),
                if is_zh { "停止" } else { "Stop" },
                false,
                true,
                theme,
            )
            .on_click(emit_wc(cx, &on_action, WebClipAction::Stop)),
        );
    } else {
        action_footer = action_footer.child(
            ai_button(
                "wc-run-btn",
                Some("icons/globe.svg"),
                run_label,
                true,
                can_run,
                theme,
            )
            .when(can_run, |el| {
                el.on_click(emit_wc(cx, &on_action, WebClipAction::Run))
            }),
        );
    }
    card = card.child(action_footer);

    let on_scrim = on_action;
    div()
        .id("web-clip-scrim")
        .occlude()
        .absolute()
        .inset_0()
        .p_4()
        .bg(theme.modal_scrim)
        .flex()
        .items_center()
        .justify_center()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, _, cx| on_scrim(this, WebClipAction::Close, cx)))
        .child(card)
        .into_any_element()
}

fn render_clip_item_row<T: 'static, F>(
    idx: usize,
    item: &WebClipItem,
    is_zh: bool,
    theme: &DsTheme,
    cx: &Context<T>,
    cb: &F,
) -> Div
where
    F: Fn(&mut T, WebClipAction, &mut Context<T>) + Clone + 'static,
{
    let (badge_text, fg, bg) = match &item.status {
        WebClipItemStatus::Pending => (
            if is_zh { "待处理" } else { "Pending" },
            theme.muted,
            theme.card_bg,
        ),
        WebClipItemStatus::Fetching => (
            if is_zh { "抓取中" } else { "Fetching" },
            theme.primary,
            theme.primary_soft,
        ),
        WebClipItemStatus::Organizing => (
            if is_zh { "AI 整理中" } else { "Organizing" },
            theme.primary,
            theme.primary_soft,
        ),
        WebClipItemStatus::Saving => (
            if is_zh { "保存中" } else { "Saving" },
            theme.primary,
            theme.primary_soft,
        ),
        WebClipItemStatus::Done { .. } => (
            if is_zh { "已完成" } else { "Done" },
            theme.success,
            theme.success_soft,
        ),
        WebClipItemStatus::Failed(_) => (
            if is_zh { "失败" } else { "Failed" },
            theme.danger,
            theme.danger_soft,
        ),
        WebClipItemStatus::Cancelled => (
            if is_zh { "已取消" } else { "Cancelled" },
            theme.muted,
            theme.card_bg,
        ),
    };

    let mut row = div()
        .px_2p5()
        .py_2()
        .rounded(px(6.0))
        .bg(theme.card_bg)
        .border_1()
        .border_color(theme.border)
        .flex()
        .flex_col()
        .gap_1();

    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .flex_1()
                .min_w_0()
                .child(pill_badge(badge_text, fg, bg))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text)
                        .truncate()
                        .child(match &item.status {
                            WebClipItemStatus::Done { note_title, .. } => note_title.clone(),
                            _ => item.url.clone(),
                        }),
                ),
        )
        .when_some(item.status.done_note_id().cloned(), |el, note_id| {
            el.child(
                ai_chip(
                    ("wc-open-item", idx),
                    if is_zh { "打开" } else { "Open" },
                    false,
                    theme,
                )
                .on_click(emit_wc(cx, cb, WebClipAction::OpenNote(note_id))),
            )
        });
    row = row.child(header);

    match &item.status {
        WebClipItemStatus::Done {
            notebook_title,
            tags_count,
            ai_used,
            rationale,
            truncated,
            ..
        } => {
            let mut meta = if is_zh {
                format!("笔记本：{notebook_title}")
            } else {
                format!("Notebook: {notebook_title}")
            };
            if *tags_count > 0 {
                meta.push_str(&if is_zh {
                    format!(" · {tags_count} 个标签")
                } else {
                    format!(" · {tags_count} tag(s)")
                });
            }
            meta.push_str(if *ai_used {
                if is_zh { " · AI 整理" } else { " · AI organized" }
            } else if is_zh {
                " · 原文提取"
            } else {
                " · Extract only"
            });
            if *truncated {
                meta.push_str(if is_zh { " · 已截断" } else { " · Truncated" });
            }
            row = row.child(
                div()
                    .text_size(px(11.5))
                    .text_color(theme.text_secondary)
                    .truncate()
                    .child(meta),
            );
            if !rationale.trim().is_empty() {
                row = row.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(theme.muted)
                        .truncate()
                        .child(rationale.clone()),
                );
            }
            row = row.child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme.muted)
                    .truncate()
                    .child(item.url.clone()),
            );
        }
        WebClipItemStatus::Failed(err) => {
            row = row.child(
                div()
                    .text_size(px(11.5))
                    .text_color(theme.danger)
                    .child(err.clone()),
            );
        }
        _ => {}
    }

    row
}
