//! End-to-end editor frame benchmark (`ds_editor_frame_bench`).
//!
//! Drives the real [`DsNoteShell`] in an off-screen window backed by the in-memory demo store and
//! measures `input event -> effects flush -> Window::draw` latency with the platform text system.
//! Every number is CPU time on the UI thread; GPU present is excluded.

#![forbid(unsafe_code)]

use ds_app::assets::EmbeddedAssets;
use ds_app::state::{AppState, EditorMode};
use ds_app::text_input::{TextInput, TextInputEvent};
use ds_app::theme::DsTheme;
use ds_app::rich_model::RichBlock;
use std::sync::Arc;
use ds_app::views::shell::DsNoteShell;
use gpui::{
    AnyWindowHandle, App, AppContext, AsyncApp, Bounds, Entity, EntityInputHandler, Keystroke,
    ListOffset,
    Window, WindowBounds, WindowHandle, WindowOptions, point, px, size,
};
use std::fmt::Write as _;
use std::time::{Duration, Instant};

/// Each row stops at `MAX_SAMPLES`, or once `ROW_BUDGET` is spent and `MIN_SAMPLES` are collected.
const MAX_SAMPLES: usize = 60;
const MIN_SAMPLES: usize = 12;
const ROW_BUDGET: Duration = Duration::from_millis(900);

fn sample_markdown(lines: usize) -> String {
    let mut md = String::with_capacity(lines * 96);
    for i in 0..lines {
        let _ = match i % 12 {
            0 => writeln!(md, "## 第 {i} 节 Editor latency"),
            1 | 5 | 9 => writeln!(md),
            2 | 3 => writeln!(
                md,
                "段落 {i}：**加粗文本** 与 `inline code`，混排 mixed Latin words and [链接](https://example.com/{i})，用于测量软换行与字形整形。"
            ),
            4 => writeln!(md, "- 列表项 {i} with _italic_ and ==highlight== text"),
            6 => writeln!(md, "- [x] 任务 {i} finished"),
            7 => writeln!(md, "- [ ] 任务 {i} pending"),
            8 => writeln!(md, "> 引用 {i} quoted sentence"),
            10 => writeln!(md, "1. 有序项 {i} ordered entry"),
            _ => writeln!(md, "Plain paragraph {i} with enough words to occupy most of one visual row."),
        };
    }
    md
}

struct Series {
    event: Vec<f64>,
    draw: Vec<f64>,
}

fn pct(sorted: &[f64], p: f64) -> f64 {
    let last = sorted.len().saturating_sub(1);
    sorted[((last as f64) * p).round() as usize]
}

fn report(doc: &str, mode: &str, op: &str, series: Series) {
    let mut total: Vec<f64> = series.event.iter().zip(&series.draw).map(|(e, d)| e + d).collect();
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
    let (event, draw) = (mean(&series.event), mean(&series.draw));
    total.sort_by(f64::total_cmp);
    println!(
        "{doc:<6} | {mode:<8} | {op:<12} | event {event:>8.3} | draw {draw:>8.3} | p50 {:>8.3} | p95 {:>8.3} | max {:>8.3}",
        pct(&total, 0.5),
        pct(&total, 0.95),
        pct(&total, 1.0),
    );
}


/// Collects `count` distinct paragraph `Arc` handles suitable for real body split/merge benchmarks.
fn paragraph_edit_targets(blocks: &[Arc<RichBlock>], count: usize) -> Vec<Arc<RichBlock>> {
    let candidates: Vec<Arc<RichBlock>> = blocks
        .iter()
        .enumerate()
        .filter_map(|(idx, block)| {
            if !matches!(block.as_ref(), RichBlock::Paragraph { .. }) || idx == 0 {
                return None;
            }
            let text = block.plain_text();
            if text.len() < 16 || blocks[idx - 1].plain_text().trim().len() < 8 {
                return None;
            }
            Some(Arc::clone(block))
        })
        .collect();
    let spaced: Vec<Arc<RichBlock>> = candidates.iter().step_by(2).cloned().collect();
    let mut out: Vec<Arc<RichBlock>> = Vec::new();
    for cand in spaced.into_iter().chain(candidates) {
        if out.len() >= count {
            break;
        }
        if !out.iter().any(|existing| Arc::ptr_eq(existing, &cand)) {
            out.push(cand);
        }
    }
    out
}

/// Finds a target block's current index by `Arc` identity, immune to shifts from inserted/spliced blocks.
fn live_block_index(blocks: &[Arc<RichBlock>], target: &Arc<RichBlock>) -> Option<usize> {
    blocks.iter().position(|b| Arc::ptr_eq(b, target))
}

fn paragraph_mid_offset(block: &RichBlock) -> usize {
    let text = block.plain_text();
    let mut mid = text.len() / 2;
    while mid > 0 && !text.is_char_boundary(mid) {
        mid -= 1;
    }
    mid
}

fn draw(handle: AnyWindowHandle, cx: &mut AsyncApp) {
    cx.update_window(handle, |_, window, cx| window.draw(cx).clear(cx)).expect("window is open");
}

/// Runs each sample as its own top-level update so subscriptions and observers flush like in the app.
fn measure(
    handle: AnyWindowHandle,
    cx: &mut AsyncApp,
    mut op: impl FnMut(usize, &mut Window, &mut App),
) -> Series {
    let mut series = Series { event: Vec::new(), draw: Vec::new() };
    let started = Instant::now();
    for i in 0..MAX_SAMPLES {
        if i >= MIN_SAMPLES && started.elapsed() > ROW_BUDGET {
            break;
        }
        let t0 = Instant::now();
        cx.update_window(handle, |_, window, cx| op(i, window, cx)).expect("window is open");
        let t1 = Instant::now();
        draw(handle, cx);
        series.event.push((t1 - t0).as_secs_f64() * 1000.0);
        series.draw.push(t1.elapsed().as_secs_f64() * 1000.0);
    }
    series
}

fn press(key: &'static str, window: &mut Window, cx: &mut App) {
    window.dispatch_keystroke(Keystroke::parse(key).expect("valid keystroke"), cx);
}

fn type_at(input: &Entity<TextInput>, text: &str, window: &mut Window, cx: &mut App) {
    input.update(cx, |inp, cx| inp.replace_text_in_range(None, text, window, cx));
}

fn mid_text_offset(input: &Entity<TextInput>, cx: &App) -> usize {
    let text = &input.read(cx).text;
    let mut mid = text.len() / 2;
    while !text.is_char_boundary(mid) {
        mid -= 1;
    }
    text[mid..].find("Plain paragraph").map_or(mid, |p| mid + p + 5)
}

fn open_bench_window(
    md: &str,
    mode: EditorMode,
    cx: &mut App,
) -> impl Future<Output = Result<WindowHandle<DsNoteShell>, impl std::fmt::Debug + use<>>> + use<> {
    let mut state = AppState::with_demo_store();
    state.create_new_note(false);
    state.set_editor_markdown(md.to_owned());
    state.set_editor_mode(mode);
    let bounds = Bounds { origin: point(px(-6000.0), px(-6000.0)), size: size(px(1440.0), px(900.0)) };
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            focus: false,
            show: true,
            ..Default::default()
        },
        move |window, cx| cx.new(|cx| DsNoteShell::new(state, None, window, cx)),
    )
}

fn bench_mode(
    doc: &str,
    mode: EditorMode,
    open_ms: f64,
    handle: WindowHandle<DsNoteShell>,
    cx: &mut AsyncApp,
) {
    let label = match mode {
        EditorMode::RichText => "rich",
        EditorMode::MarkdownEdit => "md-edit",
        EditorMode::MarkdownPreview => "preview",
        EditorMode::MarkdownSplit => "split",
    };
    let any: AnyWindowHandle = handle.into();
    let shell = cx.update(|cx| handle.entity(cx).expect("shell entity"));
    let (editor_view, block_input, md_input, list) = shell.read_with(cx, |s, _| {
        (
            s.editor_view.clone(),
            s.editor_ui.block_input.clone(),
            s.editor_ui.md_input.clone(),
            s.editor_ui.block_list_state.clone(),
        )
    });
    println!("{doc:<6} | {label:<8} | open+frame   | {open_ms:>8.3}");
    draw(any, cx);
    let viewport = cx
        .update_window(any, |_, window, _| window.viewport_size())
        .expect("window is open");
    assert!(
        viewport.width > px(1000.0) && viewport.height > px(600.0),
        "window has no usable viewport ({viewport:?}); timings would be meaningless"
    );
    report(doc, label, "repaint", measure(any, cx, |_, _, cx| {
        editor_view.update(cx, |_, cx| cx.notify());
    }));

    report(doc, label, "resize", measure(any, cx, |i, _, cx| {
        shell.update(cx, |shell, cx| {
            shell.state.note_list_width = 300.0 + (i % 40) as f32 * 3.0;
            cx.notify();
        });
    }));

    match mode {
        EditorMode::RichText => {
            report(doc, label, "scroll", measure(any, cx, |i, _, cx| {
                list.scroll_by(px(if i % 2 == 0 { 180.0 } else { -60.0 }));
                editor_view.update(cx, |_, cx| cx.notify());
            }));
            let focus = |window: &mut Window, cx: &mut App| {
                let fh = block_input.read(cx).focus_handle.clone();
                fh.focus(window, cx);
            };
            cx.update_window(any, |_, window, cx| focus(window, cx)).expect("window is open");
            report(doc, label, "type", measure(any, cx, |i, window, cx| {
                type_at(&block_input, if i % 7 == 6 { " " } else { "字" }, window, cx);
            }));
            // The window is inactive, so emit the key's event instead of pressing it.
            let (targets, pristine_blocks) = shell.update(cx, |shell, _cx| {
                let blocks = &shell.state.editor_doc.blocks;
                (paragraph_edit_targets(blocks, MAX_SAMPLES), blocks.clone())
            });
            let first_target = match targets.first() {
                Some(arc) => shell
                    .read_with(cx, |s, _| live_block_index(&s.state.editor_doc.blocks, arc))
                    .unwrap_or(0),
                None => 0,
            };
            shell.update(cx, |shell, cx| {
                shell.editor_ui.active_block_idx = first_target;
                shell.editor_ui.block_list_state.scroll_to(ListOffset {
                    item_ix: first_target.saturating_sub(3),
                    offset_in_item: px(0.0),
                });
                cx.notify();
            });
            draw(any, cx);
            let is_visible = |ix: usize| {
                let viewport = list.viewport_bounds();
                list.bounds_for_item(ix + 1)
                    .is_some_and(|b| {
                        b.top() >= viewport.top() - px(1.0)
                            && b.bottom() <= viewport.bottom() + px(1.0)
                    })
            };
            println!("{doc:<6} | {label:<8} | block {first_target} visible before edits: {}", is_visible(first_target));
            let emit = |event: TextInputEvent, cx: &mut App| {
                block_input.update(cx, |_, cx| cx.emit(event));
            };
            report(doc, label, "enter", measure(any, cx, |i, _, cx| {
                let Some(target_arc) = targets.get(i % targets.len().max(1)) else {
                    return;
                };
                let prepared = shell.update(cx, |shell, cx| {
                    let blocks = &shell.state.editor_doc.blocks;
                    let target_ix = live_block_index(blocks, target_arc)?;
                    shell.editor_ui.active_block_idx = target_ix;
                    cx.notify();
                    Some((blocks[target_ix].plain_text(), paragraph_mid_offset(&blocks[target_ix])))
                });
                let Some((plain, offset)) = prepared else {
                    return;
                };
                block_input.update(cx, |inp, cx| {
                    inp.set_text(plain, cx);
                    inp.set_cursor(offset, cx);
                });
                emit(TextInputEvent::Submit(String::new()), cx);
            }));
            let active = shell.read_with(cx, |s, _| s.editor_ui.active_block_idx);
            println!("{doc:<6} | {label:<8} | block {active} visible after enter: {}", is_visible(active));
            shell.update(cx, |shell, cx| {
                shell.state.editor_doc.blocks = pristine_blocks;
                cx.notify();
            });
            report(doc, label, "merge", measure(any, cx, |i, _, cx| {
                let Some(target_arc) = targets.get(i % targets.len().max(1)) else {
                    return;
                };
                let prepared = shell.update(cx, |shell, cx| {
                    let blocks = &shell.state.editor_doc.blocks;
                    let target_ix = live_block_index(blocks, target_arc)?;
                    if target_ix == 0 {
                        return None;
                    }
                    shell.editor_ui.active_block_idx = target_ix;
                    cx.notify();
                    Some(blocks[target_ix].plain_text())
                });
                let Some(plain) = prepared else {
                    return;
                };
                block_input.update(cx, |inp, cx| {
                    inp.set_text(plain, cx);
                    inp.set_cursor(0, cx);
                });
                emit(TextInputEvent::BackspaceAtStart, cx);
            }));
            let active = shell.read_with(cx, |s, _| s.editor_ui.active_block_idx);
            println!("{doc:<6} | {label:<8} | block {active} visible after merge: {}", is_visible(active));
        }
        EditorMode::MarkdownEdit | EditorMode::MarkdownSplit => {
            cx.update_window(any, |_, window, cx| {
                let mid = mid_text_offset(&md_input, cx);
                md_input.update(cx, |inp, cx| inp.set_cursor(mid, cx));
                let fh = md_input.read(cx).focus_handle.clone();
                fh.focus(window, cx);
            })
            .expect("window is open");
            draw(any, cx);
            report(doc, label, "caret", measure(any, cx, |i, window, cx| {
                press(if i % 8 < 4 { "right" } else { "left" }, window, cx);
            }));
            report(doc, label, "type", measure(any, cx, |i, window, cx| {
                type_at(&md_input, if i % 7 == 6 { " " } else { "字" }, window, cx);
            }));
            report(doc, label, "newline", measure(any, cx, |_, window, cx| press("enter", window, cx)));
            if mode == EditorMode::MarkdownSplit {
                report(doc, label, "type+flush", measure(any, cx, |_, window, cx| {
                    type_at(&md_input, "字", window, cx);
                    let shell = shell.clone();
                    window.defer(cx, move |_, cx| {
                        cx.defer(move |cx| {
                            shell.update(cx, |shell, cx| {
                                shell.state.flush_markdown_to_doc();
                                cx.notify();
                            });
                        });
                    });
                }));
            }
        }
        EditorMode::MarkdownPreview => {}
    }
    if mode != EditorMode::MarkdownPreview {
        let dirty = shell.read_with(cx, |s, _| s.state.editor_dirty);
        let t0 = Instant::now();
        shell.update(cx, |shell, _| shell.state.save_active_note()).expect("save note");
        println!(
            "{doc:<6} | {label:<8} | save         | {:>8.3} (dirty={dirty})",
            t0.elapsed().as_secs_f64() * 1000.0
        );
    }
    cx.update_window(any, |_, window, _| window.remove_window()).expect("close window");
}

/// Usage: `ds_editor_frame_bench [md-edit|split|preview|rich]` (all modes by default).
fn main() {
    let only = std::env::args().nth(1);
    gpui_platform::application().with_assets(EmbeddedAssets).run(|cx: &mut App| {
        cx.set_global(DsTheme::default());
        cx.spawn(async move |cx| {
            println!("=== DS Note RS editor frame benchmark (ms) ===");
            for (doc, lines) in [("600L", 600usize), ("6000L", 6000)] {
                let md = sample_markdown(lines);
                println!("--- {doc}: {} KB Markdown", md.len() / 1024);
                for (name, mode) in [
                    ("md-edit", EditorMode::MarkdownEdit),
                    ("split", EditorMode::MarkdownSplit),
                    ("preview", EditorMode::MarkdownPreview),
                    ("rich", EditorMode::RichText),
                ] {
                    if only.as_deref().is_some_and(|o| o != name) {
                        continue;
                    }
                    let t0 = Instant::now();
                    let opening = cx.update(|cx| open_bench_window(&md, mode, cx));
                    let handle = opening.await.expect("open bench window");
                    let open_ms = t0.elapsed().as_secs_f64() * 1000.0;
                    bench_mode(doc, mode, open_ms, handle, cx);
                }
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enter_targets_split_sixty_untouched_paragraphs_cleanly() {
        let doc = ds_app::rich_markdown::markdown_to_rich_doc(&sample_markdown(600));
        let targets = paragraph_edit_targets(&doc.blocks, MAX_SAMPLES);
        assert_eq!(targets.len(), MAX_SAMPLES);
        let unique_ptrs: std::collections::HashSet<*const RichBlock> =
            targets.iter().map(Arc::as_ptr).collect();
        assert_eq!(unique_ptrs.len(), MAX_SAMPLES, "targets must be distinct Arc blocks");

        let mut state = AppState::with_demo_store();
        state.create_new_note(false);
        state.editor_doc = doc;
        let mut clean_splits = 0usize;
        for (i, target) in targets.iter().enumerate() {
            let idx = live_block_index(&state.editor_doc.blocks, target).expect("target still in blocks");
            // Target Arc identity means this exact block has never been split before.
            assert!(matches!(state.editor_doc.blocks[idx].as_ref(), RichBlock::Paragraph { .. }));
            let offset = paragraph_mid_offset(&state.editor_doc.blocks[idx]);
            assert!(state.split_editor_block(idx, offset).is_some(), "sample {i} failed to split");
            let left = state.editor_doc.blocks[idx].plain_text();
            let right = state.editor_doc.blocks[idx + 1].plain_text();
            assert!(!left.trim().is_empty() && !right.trim().is_empty(), "sample {i} produced an empty piece");
            clean_splits += 1;
        }
        assert_eq!(clean_splits, 60);
    }

    #[test]
    fn merge_targets_perform_sixty_real_merges_without_stalling_at_top() {
        let pristine_doc = ds_app::rich_markdown::markdown_to_rich_doc(&sample_markdown(600));
        let targets = paragraph_edit_targets(&pristine_doc.blocks, MAX_SAMPLES);
        assert_eq!(targets.len(), MAX_SAMPLES);

        let mut state = AppState::with_demo_store();
        state.create_new_note(false);
        state.editor_doc = pristine_doc;
        let mut real_merges = 0usize;
        for (i, target) in targets.iter().enumerate() {
            let idx = live_block_index(&state.editor_doc.blocks, target).expect("target still in blocks");
            assert!(idx > 0, "sample {i} target resolved to block 0");
            let before_len = state.editor_doc.blocks[idx].plain_text().len();
            let Some((next_idx, _)) = state.merge_editor_block_with_prev(idx) else {
                panic!("sample {i} stalled without merging at idx {idx}");
            };
            let after_len = state.editor_doc.blocks[next_idx].plain_text().len();
            assert!(after_len > before_len, "sample {i} merged text length must grow ({after_len} > {before_len})");
            real_merges += 1;
        }
        assert_eq!(real_merges, MAX_SAMPLES);
    }
}
