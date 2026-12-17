//! TextRun construction for [`crate::text_input_elem`] supporting rich inline spans and IME preedit.

use crate::rich_model::InlineRun;
use crate::text_input_utf16::clamp_char_boundary;
use crate::theme::{DsTheme, mono_font, resolve_editor_font};
use gpui::{FontStyle, FontWeight, StrikethroughStyle, TextRun, UnderlineStyle, px};
use std::ops::Range;

pub(crate) fn runs_for_space(
    color: gpui::Hsla,
    weight: FontWeight,
    default_font_family: Option<&str>,
) -> [TextRun; 1] {
    let mut font = resolve_editor_font(default_font_family);
    font.weight = weight;
    [TextRun {
        len: 1,
        font,
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    }]
}

/// Validates that every [`TextRun`] is non-empty, sums to `line_text.len()`, and splits only on UTF-8 char boundaries.
pub(crate) fn sanitize_runs_for_line(
    line_text: &str,
    runs: Vec<TextRun>,
    default_color: gpui::Hsla,
    default_weight: FontWeight,
    default_font_family: Option<&str>,
) -> Vec<TextRun> {
    let mut pos = 0usize;
    let valid = !runs.is_empty()
        && runs.iter().all(|r| {
            if r.len == 0 {
                return false;
            }
            pos = pos.saturating_add(r.len);
            pos <= line_text.len() && line_text.is_char_boundary(pos)
        })
        && pos == line_text.len();
    if valid {
        return runs;
    }
    let mut font = resolve_editor_font(default_font_family);
    font.weight = default_weight;
    vec![TextRun {
        len: line_text.len(),
        font,
        color: default_color,
        background_color: None,
        underline: None,
        strikethrough: None,
    }]
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_text_runs(
    line_text: &str,
    line_start: usize,
    default_color: gpui::Hsla,
    default_weight: FontWeight,
    default_font_family: Option<&str>,
    styled_runs: Option<&[InlineRun]>,
    marked_range: Option<&Range<usize>>,
    theme: &DsTheme,
) -> Vec<TextRun> {
    if line_text.is_empty() {
        return runs_for_space(default_color, default_weight, default_font_family).to_vec();
    }
    let line_end = line_start + line_text.len();
    let mut base_runs: Vec<(Range<usize>, TextRun)> = Vec::new();

    if let Some(inline) = styled_runs {
        let mut cursor = 0usize;
        for r in inline {
            let r_end = cursor + r.text.len();
            if r_end > line_start && cursor < line_end {
                let s = cursor.max(line_start);
                let e = r_end.min(line_end);
                if e > s {
                    let mut font = if r.style.code {
                        mono_font()
                    } else {
                        resolve_editor_font(r.style.font_family.as_deref().or(default_font_family))
                    };
                    font.weight = if r.style.bold {
                        FontWeight::BOLD
                    } else {
                        default_weight
                    };
                    font.style = if r.style.italic {
                        FontStyle::Italic
                    } else {
                        FontStyle::Normal
                    };
                    let color = if r.style.link.is_some() {
                        theme.primary
                    } else {
                        default_color
                    };
                    let underline = (r.style.underline || r.style.link.is_some()).then_some(
                        UnderlineStyle {
                            thickness: px(1.0),
                            color: Some(color),
                            wavy: false,
                        },
                    );
                    let strikethrough = r.style.strikethrough.then_some(StrikethroughStyle {
                        thickness: px(1.0),
                        color: Some(color),
                    });
                    base_runs.push((
                        s..e,
                        TextRun {
                            len: e - s,
                            font,
                            color,
                            background_color: r.style.code.then_some(theme.input_bg),
                            underline,
                            strikethrough,
                        },
                    ));
                }
            }
            cursor = r_end;
        }
    }

    let mut valid_base = !base_runs.is_empty();
    if valid_base {
        let mut pos = 0usize;
        for (r, run) in &base_runs {
            if run.len == 0 || r.end.saturating_sub(r.start) != run.len {
                valid_base = false;
                break;
            }
            pos = pos.saturating_add(run.len);
            if pos > line_text.len() || !line_text.is_char_boundary(pos) {
                valid_base = false;
                break;
            }
        }
        if pos != line_text.len() {
            valid_base = false;
        }
    }
    if !valid_base {
        let mut font = resolve_editor_font(default_font_family);
        font.weight = default_weight;
        base_runs = vec![(
            line_start..line_end,
            TextRun {
                len: line_text.len(),
                font,
                color: default_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            },
        )];
    }

    let Some(mr) = marked_range else {
        return sanitize_runs_for_line(
            line_text,
            base_runs.into_iter().map(|(_, r)| r).collect(),
            default_color,
            default_weight,
            default_font_family,
        );
    };
    let ms_local = clamp_char_boundary(line_text, mr.start.saturating_sub(line_start));
    let me_local = clamp_char_boundary(line_text, mr.end.min(line_end).saturating_sub(line_start));
    if mr.end <= line_start || mr.start >= line_end || me_local <= ms_local {
        return sanitize_runs_for_line(
            line_text,
            base_runs.into_iter().map(|(_, r)| r).collect(),
            default_color,
            default_weight,
            default_font_family,
        );
    }
    let (mr_start, mr_end) = (line_start + ms_local, line_start + me_local);

    let ime_underline = Some(UnderlineStyle {
        thickness: px(1.5),
        color: Some(theme.primary),
        wavy: false,
    });
    let mut out = Vec::new();
    for (range, run) in base_runs {
        if mr_end <= range.start || mr_start >= range.end {
            out.push(run);
        } else {
            if mr_start > range.start {
                let mut left = run.clone();
                left.len = mr_start - range.start;
                out.push(left);
            }
            let ms = mr_start.max(range.start);
            let me = mr_end.min(range.end);
            if me > ms {
                let mut mid = run.clone();
                mid.len = me - ms;
                mid.underline = ime_underline;
                out.push(mid);
            }
            if mr_end < range.end {
                let mut right = run;
                right.len = range.end - mr_end;
                out.push(right);
            }
        }
    }
    sanitize_runs_for_line(
        line_text,
        out,
        default_color,
        default_weight,
        default_font_family,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_char_boundary_runs(line: &str, runs: &[TextRun]) {
        let mut pos = 0usize;
        assert!(!runs.is_empty());
        for run in runs {
            assert!(run.len > 0);
            pos += run.len;
            assert!(line.is_char_boundary(pos), "split at non-char boundary {pos} in {line:?}");
        }
        assert_eq!(pos, line.len());
    }

    #[test]
    fn runs_stay_on_utf8_boundaries_under_masked_and_stale_ime_ranges() {
        let theme = DsTheme::default();
        // Simulates masked bullets ("•" = 3 bytes) with an unaligned 0..1 marked range.
        let masked_runs = build_text_runs(
            "•••",
            0,
            theme.text,
            FontWeight::NORMAL,
            None,
            None,
            Some(&(0..1)),
            &theme,
        );
        assert_char_boundary_runs("•••", &masked_runs);

        // Stale styled_runs sharing byte length with CJK line must not split UTF-8 codepoints.
        let stale_runs = vec![InlineRun::plain("a"), InlineRun::plain("bcdef")];
        let cjk_runs = build_text_runs(
            "你好",
            0,
            theme.text,
            FontWeight::NORMAL,
            None,
            Some(&stale_runs),
            Some(&(1..4)),
            &theme,
        );
        assert_char_boundary_runs("你好", &cjk_runs);
    }
}
