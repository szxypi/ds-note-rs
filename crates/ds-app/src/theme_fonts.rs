//! Editor & UI font presets, `gpui::Font` resolution with CJK/Latin fallbacks, and localization labels.

use crate::i18n_ui::{UiLocale, UiLocaleExt};
use std::sync::OnceLock;

/// Curated editor font family presets: `(family_id, zh_label, en_label)`.
pub const EDITOR_FONT_PRESETS: &[(&str, &str, &str)] = &[
    ("Microsoft YaHei UI", "微软雅黑", "YaHei UI"),
    ("SimSun", "宋体", "SimSun"),
    ("KaiTi", "楷体", "KaiTi"),
    ("SimHei", "黑体", "SimHei"),
    ("PingFang SC", "苹方 (macOS)", "PingFang SC (macOS)"),
    (".SystemUIFont", "SF 系统字体 (macOS)", "SF System (macOS)"),
    ("Hiragino Sans GB", "冬青黑体 (macOS)", "Hiragino Sans GB (macOS)"),
    ("Menlo", "Menlo 等宽 (macOS)", "Menlo (macOS)"),
    ("JetBrains Mono", "JetBrains Mono", "JetBrains Mono"),
    ("Consolas", "等宽代码", "Consolas"),
    ("Segoe UI", "Segoe UI", "Segoe UI"),
    ("Georgia", "Georgia 衬线", "Georgia"),
];

/// Primary CJK-optimized sans-serif UI font.
pub fn ui_font() -> gpui::Font {
    static FONT: OnceLock<gpui::Font> = OnceLock::new();
    FONT.get_or_init(|| {
        if cfg!(target_os = "macos") {
            gpui::Font {
                family: ".SystemUIFont".into(),
                fallbacks: Some(gpui::FontFallbacks::from_fonts(vec![
                    "PingFang SC".to_owned(),
                    "Hiragino Sans GB".to_owned(),
                    "Helvetica Neue".to_owned(),
                    "Noto Sans CJK SC".to_owned(),
                    "DejaVu Sans".to_owned(),
                ])),
                ..Default::default()
            }
        } else {
            gpui::Font {
                family: "Microsoft YaHei UI".into(),
                fallbacks: Some(gpui::FontFallbacks::from_fonts(vec![
                    "Segoe UI".to_owned(),
                    "PingFang SC".to_owned(),
                    "Hiragino Sans GB".to_owned(),
                    "Noto Sans CJK SC".to_owned(),
                    "DejaVu Sans".to_owned(),
                ])),
                ..Default::default()
            }
        }
    })
    .clone()
}

/// Monospace font for code blocks, URLs, and certificate fingerprints.
pub fn mono_font() -> gpui::Font {
    static FONT: OnceLock<gpui::Font> = OnceLock::new();
    FONT.get_or_init(|| {
        if cfg!(target_os = "macos") {
            gpui::Font {
                family: "Menlo".into(),
                fallbacks: Some(gpui::FontFallbacks::from_fonts(vec![
                    "JetBrains Mono".to_owned(),
                    "Monaco".to_owned(),
                    "PingFang SC".to_owned(),
                    "DejaVu Sans Mono".to_owned(),
                ])),
                ..Default::default()
            }
        } else {
            gpui::Font {
                family: "Consolas".into(),
                fallbacks: Some(gpui::FontFallbacks::from_fonts(vec![
                    "Cascadia Code".to_owned(),
                    "Cascadia Mono".to_owned(),
                    "Menlo".to_owned(),
                    "JetBrains Mono".to_owned(),
                    "Microsoft YaHei UI".to_owned(),
                    "DejaVu Sans Mono".to_owned(),
                ])),
                ..Default::default()
            }
        }
    })
    .clone()
}

/// Families that draw both Chinese and Latin text as serifs: `(name reported by the system, family)`.
const CJK_SERIFS: &[(&str, &str)] = &[
    ("Noto Serif SC", "Noto Serif SC"),
    ("Noto Serif CJK SC", "Noto Serif CJK SC"),
    ("STSong", "STSong"),
    ("华文宋体", "STSong"),
];

static READING_SERIF: OnceLock<&'static str> = OnceLock::new();

/// Picks the reading serif from the installed font families; call once at startup.
///
/// DirectWrite layouts skip per-font fallback lists, so on Windows Chinese text is only set in a
/// serif when the primary family itself covers it. Other platforms honor the Georgia fallbacks.
pub fn detect_reading_serif(installed: &[String]) {
    let _ = READING_SERIF.set(pick_reading_serif(installed));
}

fn pick_reading_serif(installed: &[String]) -> &'static str {
    CJK_SERIFS
        .iter()
        .find(|(name, _)| installed.iter().any(|f| f.eq_ignore_ascii_case(name)))
        .map_or("Georgia", |&(_, family)| family)
}

/// Default family of the Folio reading themes.
#[must_use]
pub fn reading_serif_family() -> &'static str {
    READING_SERIF.get().copied().unwrap_or("Georgia")
}

/// Resolves an optional editor font family name into a `gpui::Font` with CJK/Latin fallbacks.
#[must_use]
pub fn resolve_editor_font(family: Option<&str>) -> gpui::Font {
    let Some(raw) = family.map(str::trim).filter(|s| !s.is_empty()) else {
        return ui_font();
    };
    if raw.eq_ignore_ascii_case("Consolas")
        || raw.eq_ignore_ascii_case("Menlo")
        || raw.eq_ignore_ascii_case("Monaco")
        || raw.eq_ignore_ascii_case("SF Mono")
        || raw.eq_ignore_ascii_case("JetBrains Mono")
    {
        return gpui::Font {
            family: raw.to_owned().into(),
            fallbacks: Some(gpui::FontFallbacks::from_fonts(vec![
                "Menlo".to_owned(),
                "JetBrains Mono".to_owned(),
                "Monaco".to_owned(),
                "Consolas".to_owned(),
                "Cascadia Code".to_owned(),
                "Cascadia Mono".to_owned(),
                "PingFang SC".to_owned(),
                "Microsoft YaHei UI".to_owned(),
                "DejaVu Sans Mono".to_owned(),
            ])),
            ..Default::default()
        };
    }
    if raw.eq_ignore_ascii_case("Georgia") || raw == reading_serif_family() {
        static FALLBACKS: OnceLock<gpui::FontFallbacks> = OnceLock::new();
        let fallbacks = FALLBACKS.get_or_init(|| {
            gpui::FontFallbacks::from_fonts(vec![
                "Noto Serif CJK SC".to_owned(),
                "Noto Serif SC".to_owned(),
                "Source Han Serif SC".to_owned(),
                "Songti SC".to_owned(),
                "STSong".to_owned(),
                "SimSun".to_owned(),
                "Microsoft YaHei UI".to_owned(),
            ])
        });
        return gpui::Font {
            family: raw.to_owned().into(),
            fallbacks: Some(fallbacks.clone()),
            ..Default::default()
        };
    }
    gpui::Font {
        family: raw.to_owned().into(),
        fallbacks: Some(gpui::FontFallbacks::from_fonts(vec![
            "PingFang SC".to_owned(),
            "Hiragino Sans GB".to_owned(),
            "Microsoft YaHei UI".to_owned(),
            "Segoe UI".to_owned(),
            "Noto Sans CJK SC".to_owned(),
            "DejaVu Sans".to_owned(),
        ])),
        ..Default::default()
    }
}

/// Returns `true` if `family` matches one of the built-in [`EDITOR_FONT_PRESETS`].
#[must_use]
pub fn is_preset_editor_font(family: &str) -> bool {
    let trimmed = family.trim();
    EDITOR_FONT_PRESETS
        .iter()
        .any(|&(id, _, _)| id.eq_ignore_ascii_case(trimmed))
}

/// Returns the localized display label for an optional editor font family preset.
#[must_use]
pub fn editor_font_label(family: Option<&str>, locale: UiLocale) -> &'static str {
    let Some(raw) = family.map(str::trim).filter(|s| !s.is_empty()) else {
        return locale.pick("Default", "默认字体");
    };
    for &(id, zh, en) in EDITOR_FONT_PRESETS {
        if id.eq_ignore_ascii_case(raw) {
            return locale.pick(en, zh);
        }
    }
    locale.pick("Custom", "自定义")
}

/// Returns the display label for an optional editor font family, showing the
/// custom font name verbatim instead of a generic `"Custom"` label.
#[must_use]
pub fn editor_font_display_label(family: Option<&str>, locale: UiLocale) -> gpui::SharedString {
    let Some(raw) = family.map(str::trim).filter(|s| !s.is_empty()) else {
        return locale.pick("Default", "默认字体").into();
    };
    for &(id, zh, en) in EDITOR_FONT_PRESETS {
        if id.eq_ignore_ascii_case(raw) {
            return locale.pick(en, zh).into();
        }
    }
    raw.to_owned().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_font_presets_resolve_and_localize() {
        assert_eq!(EDITOR_FONT_PRESETS.len(), 12);
        assert_eq!(resolve_editor_font(None).family, ui_font().family);
        assert_eq!(resolve_editor_font(Some("   ")).family, ui_font().family);
        assert_eq!(resolve_editor_font(Some("SimSun")).family.as_ref(), "SimSun");
        assert_eq!(resolve_editor_font(Some("Consolas")).family.as_ref(), "Consolas");
        assert_eq!(resolve_editor_font(Some("PingFang SC")).family.as_ref(), "PingFang SC");
        assert_eq!(resolve_editor_font(Some(".SystemUIFont")).family.as_ref(), ".SystemUIFont");
        assert_eq!(
            resolve_editor_font(Some("Hiragino Sans GB")).family.as_ref(),
            "Hiragino Sans GB"
        );
        assert_eq!(resolve_editor_font(Some("Menlo")).family.as_ref(), "Menlo");
        assert_eq!(
            resolve_editor_font(Some("JetBrains Mono")).family.as_ref(),
            "JetBrains Mono"
        );
        assert!(resolve_editor_font(Some("Georgia")).fallbacks.is_some());
        let installed = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        assert_eq!(pick_reading_serif(&installed(&["Georgia", "SimSun"])), "Georgia");
        assert_eq!(pick_reading_serif(&installed(&["华文宋体"])), "STSong");
        assert_eq!(pick_reading_serif(&installed(&["STSong", "noto serif sc"])), "Noto Serif SC");

        assert_eq!(editor_font_label(None, UiLocale::ZhCn), "默认字体");
        assert_eq!(editor_font_label(None, UiLocale::En), "Default");
        assert_eq!(editor_font_label(Some("KaiTi"), UiLocale::ZhCn), "楷体");
        assert_eq!(editor_font_label(Some("KaiTi"), UiLocale::En), "KaiTi");
        assert_eq!(editor_font_label(Some("PingFang SC"), UiLocale::ZhCn), "苹方 (macOS)");
        assert_eq!(editor_font_label(Some("UnknownFont"), UiLocale::En), "Custom");

        assert!(is_preset_editor_font("pingfang sc"));
        assert!(!is_preset_editor_font("LXGW WenKai"));
        assert_eq!(
            editor_font_display_label(Some("LXGW WenKai"), UiLocale::ZhCn).as_ref(),
            "LXGW WenKai"
        );
        assert_eq!(
            editor_font_display_label(None, UiLocale::ZhCn).as_ref(),
            "默认字体"
        );
    }
}
