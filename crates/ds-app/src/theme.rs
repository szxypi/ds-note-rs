//! Paired light and dark appearances, reading metrics and shared GPUI color tokens.

use crate::i18n_ui::{UiLocale, UiLocaleExt};
use crate::theme_palettes::build_theme;
use gpui::{BoxShadow, Global, Hsla, px};
use std::sync::{Arc, OnceLock};

/// Paired appearances offered in the title bar and settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ThemeMode {
    #[default]
    WorkBuddyLight,
    WorkBuddyDark,
    FolioLight,
    FolioDark,
    TideLight,
    TideDark,
    SynologyLight,
    SynologyDark,
    FocusContrastLight,
    FocusContrastDark,
}

// Both halves follow the same family order in the appearance picker.
const ALL_MODES: [ThemeMode; 10] = [
    ThemeMode::WorkBuddyLight,
    ThemeMode::FolioLight,
    ThemeMode::TideLight,
    ThemeMode::SynologyLight,
    ThemeMode::FocusContrastLight,
    ThemeMode::WorkBuddyDark,
    ThemeMode::FolioDark,
    ThemeMode::TideDark,
    ThemeMode::SynologyDark,
    ThemeMode::FocusContrastDark,
];

impl ThemeMode {
    #[must_use]
    pub const fn all() -> &'static [Self] {
        &ALL_MODES
    }

    #[must_use]
    pub const fn light_modes() -> &'static [Self] {
        ALL_MODES.split_at(ALL_MODES.len() / 2).0
    }

    #[must_use]
    pub const fn dark_modes() -> &'static [Self] {
        ALL_MODES.split_at(ALL_MODES.len() / 2).1
    }

    /// Returns the persistent string identifier for this appearance.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::WorkBuddyLight => "workbuddy_light",
            Self::WorkBuddyDark => "workbuddy_dark",
            Self::FolioLight => "folio_light",
            Self::FolioDark => "folio_dark",
            Self::TideLight => "tide_light",
            Self::TideDark => "tide_dark",
            Self::SynologyLight => "synology_light",
            Self::SynologyDark => "synology_dark",
            Self::FocusContrastLight => "focus_light",
            Self::FocusContrastDark => "focus_dark",
        }
    }

    /// Resolve saved IDs, keeping the original light or dark preference for retired palettes.
    #[must_use]
    pub fn from_id(raw: &str) -> Option<Self> {
        match raw.trim() {
            "light" | "engineering_light" | "forest_mist_light" => Some(Self::WorkBuddyLight),
            "dark" | "engineering_dark" | "forest_mist_dark" => Some(Self::WorkBuddyDark),
            "paper_ink_light" | "soft_light" => Some(Self::FolioLight),
            "paper_ink_dark" | "soft_dark" => Some(Self::FolioDark),
            "nordic_light" | "mocha_lavender_light" => Some(Self::TideLight),
            "nordic_dark" | "mocha_lavender_dark" => Some(Self::TideDark),
            id => Self::all().iter().copied().find(|mode| mode.id() == id),
        }
    }

    /// Resolve the theme ID first, then the light/dark setting from older profiles.
    #[must_use]
    pub fn from_setting(theme_id: Option<&str>, dark_mode: bool) -> Self {
        theme_id.and_then(Self::from_id).unwrap_or(if dark_mode {
            Self::WorkBuddyDark
        } else {
            Self::WorkBuddyLight
        })
    }

    #[must_use]
    pub const fn is_dark(self) -> bool {
        matches!(
            self,
            Self::WorkBuddyDark | Self::FolioDark | Self::TideDark
                | Self::SynologyDark | Self::FocusContrastDark
        )
    }

    /// Toggle light and dark within the same family.
    #[must_use]
    pub const fn toggled(self) -> Self {
        match self {
            Self::WorkBuddyLight => Self::WorkBuddyDark,
            Self::WorkBuddyDark => Self::WorkBuddyLight,
            Self::FolioLight => Self::FolioDark,
            Self::FolioDark => Self::FolioLight,
            Self::TideLight => Self::TideDark,
            Self::TideDark => Self::TideLight,
            Self::SynologyLight => Self::SynologyDark,
            Self::SynologyDark => Self::SynologyLight,
            Self::FocusContrastLight => Self::FocusContrastDark,
            Self::FocusContrastDark => Self::FocusContrastLight,
        }
    }

    #[must_use]
    pub fn label(self, locale: UiLocale) -> &'static str {
        match self {
            Self::WorkBuddyLight => locale.pick("Jade Light", "翡翠浅色"),
            Self::WorkBuddyDark => locale.pick("Jade Dark", "翡翠深色"),
            Self::FolioLight => locale.pick("Folio Day", "书卷朝读"),
            Self::FolioDark => locale.pick("Folio Night", "书卷夜读"),
            Self::TideLight => locale.pick("Tide Day", "潮汐晨雾"),
            Self::TideDark => locale.pick("Tide Night", "潮汐深海"),
            Self::SynologyLight => locale.pick("Synology Light", "群晖浅色"),
            Self::SynologyDark => locale.pick("Synology Dark", "群晖深色"),
            Self::FocusContrastLight => locale.pick("High Contrast Light", "高对比浅色"),
            Self::FocusContrastDark => locale.pick("High Contrast Dark", "高对比深色"),
        }
    }

    #[must_use]
    pub fn short_tag(self, locale: UiLocale) -> &'static str {
        match self {
            Self::WorkBuddyLight | Self::WorkBuddyDark => locale.pick("Jade", "翡翠"),
            Self::FolioLight | Self::FolioDark => locale.pick("Folio", "书卷"),
            Self::TideLight | Self::TideDark => locale.pick("Tide", "潮汐"),
            Self::SynologyLight | Self::SynologyDark => locale.pick("Synology", "经典群晖"),
            Self::FocusContrastLight | Self::FocusContrastDark => locale.pick("High Contrast", "高对比"),
        }
    }
}

/// Complete semantic color and shadow token set for `ds-app`.
#[derive(Clone, Debug, PartialEq)]
pub struct DsTheme {
    /// Active theme variant.
    pub mode: ThemeMode,
    /// Root window background.
    pub shell_bg: Hsla,
    /// Titlebar / top app bar surface.
    pub topbar_bg: Hsla,
    /// Left sidebar surface.
    pub sidebar_bg: Hsla,
    /// Sidebar hover pill background.
    pub sidebar_hover: Hsla,
    /// Sidebar selected pill background.
    pub sidebar_active: Hsla,
    /// Middle note list column background.
    pub list_bg: Hsla,
    /// Right editor canvas background.
    pub editor_bg: Hsla,
    /// Card & popover elevated surface.
    pub card_bg: Hsla,
    /// Hovered card surface.
    pub card_hover_bg: Hsla,
    /// Selected note item background.
    pub selected_bg: Hsla,
    /// Input field surface.
    pub input_bg: Hsla,
    /// Focused input surface.
    pub input_focus_bg: Hsla,
    /// Subtle control button surface.
    pub control_bg: Hsla,
    /// Hovered control button surface.
    pub control_hover_bg: Hsla,
    /// Hairline structural border.
    pub border: Hsla,
    /// Outline of unchecked checkboxes and switches; at least 3:1 on every content surface.
    pub control_border: Hsla,
    /// Softer internal divider.
    pub divider: Hsla,
    /// Primary text color.
    pub text: Hsla,
    /// Secondary body text color.
    pub text_secondary: Hsla,
    /// Muted metadata text color.
    pub muted: Hsla,
    /// Subtle placeholder / caption color.
    pub muted_subtle: Hsla,
    /// Primary brand accent.
    pub primary: Hsla,
    /// Hovered accent.
    pub primary_hover: Hsla,
    /// Soft translucent accent tint.
    pub primary_soft: Hsla,
    /// Accent border tint.
    pub primary_border: Hsla,
    /// Foreground text on solid accent buttons.
    pub primary_fg: Hsla,
    /// Success indicator color.
    pub success: Hsla,
    /// Soft success tint.
    pub success_soft: Hsla,
    /// Warning / star / encryption accent.
    pub warning: Hsla,
    /// Soft warning tint.
    pub warning_soft: Hsla,
    /// Danger / error / destructive accent.
    pub danger: Hsla,
    /// Soft danger tint.
    pub danger_soft: Hsla,
    /// Marker hue behind highlighted text and search matches; never used as a text color.
    pub highlight: Hsla,
    /// Modal backdrop scrim.
    pub modal_scrim: Hsla,
    /// Modal surface background.
    pub modal_bg: Hsla,
    /// Toast pill background.
    pub toast_bg: Hsla,
    /// Toast pill text.
    pub toast_fg: Hsla,
}

impl Global for DsTheme {}

impl Default for DsTheme {
    fn default() -> Self {
        Self::from_mode(ThemeMode::default())
    }
}

impl DsTheme {
    /// Returns the cached shared theme instance for `mode`.
    pub fn shared(mode: ThemeMode) -> Arc<Self> {
        static CACHE: [OnceLock<Arc<DsTheme>>; ALL_MODES.len()] =
            [const { OnceLock::new() }; ALL_MODES.len()];
        Arc::clone(CACHE[mode as usize].get_or_init(|| Arc::new(Self::from_mode(mode))))
    }

    /// Constructs a theme matching `mode`.
    #[must_use]
    pub fn from_mode(mode: ThemeMode) -> Self {
        build_theme(mode)
    }

    /// Returns `true` when Dark mode is active.
    #[must_use]
    pub const fn is_dark(&self) -> bool {
        self.mode.is_dark()
    }

    /// Bound the length of a line in wide windows without changing the user's font size.
    pub(crate) fn reading_width(&self, font_size: u8) -> f32 {
        let em = f32::from(font_size.clamp(12, 32));
        match self.mode {
            ThemeMode::FolioLight | ThemeMode::FolioDark => (42.0 * em + 16.0).clamp(600.0, 840.0),
            ThemeMode::TideLight | ThemeMode::TideDark => (48.0 * em + 16.0).clamp(680.0, 960.0),
            _ => 860.0,
        }
    }

    /// Respect a saved or inline font before applying a reading theme's default.
    pub(crate) fn reading_family<'a>(&self, chosen: Option<&'a str>) -> Option<&'a str> {
        let family = chosen.filter(|name| !name.trim().is_empty());
        match self.mode {
            ThemeMode::FolioLight | ThemeMode::FolioDark => family.or(Some(reading_serif_family())),
            _ => family,
        }
    }

    pub(crate) fn body_leading(&self) -> f32 {
        match self.mode {
            ThemeMode::FolioLight | ThemeMode::FolioDark => 1.90,
            ThemeMode::TideLight | ThemeMode::TideDark => 1.80,
            _ => 1.72,
        }
    }

    /// Background behind text the user marked as highlighted.
    #[must_use]
    pub fn mark_bg(&self) -> Hsla {
        self.highlight.alpha(if self.is_dark() { 0.24 } else { 0.32 })
    }

    /// Background behind a search match; the current match is stronger than the others.
    #[must_use]
    pub fn match_bg(&self, current: bool) -> Hsla {
        self.highlight.alpha(match (self.is_dark(), current) {
            (true, true) => 0.42,
            (true, false) => 0.20,
            (false, true) => 0.55,
            (false, false) => 0.30,
        })
    }

    /// Background behind selected text; dimmed while the input has no focus.
    #[must_use]
    pub fn selection_bg(&self, focused: bool) -> Hsla {
        self.primary.alpha(if focused { 0.30 } else { 0.16 })
    }

    /// Elevation shadow for modal dialogs and floating popovers, tinted with the scrim hue.
    #[must_use]
    pub fn modal_shadow(&self) -> Vec<BoxShadow> {
        let alpha = if self.is_dark() { 0.55 } else { 0.16 };
        vec![
            BoxShadow::new(px(0.0), px(18.0), self.modal_scrim.alpha(alpha))
                .blur_radius(px(40.0))
                .spread_radius(px(-6.0)),
            BoxShadow::new(px(0.0), px(4.0), self.modal_scrim.alpha(0.10))
                .blur_radius(px(10.0))
                .spread_radius(px(0.0)),
        ]
    }

    /// Subtle elevation shadow for cards and dropdowns.
    #[must_use]
    pub fn card_shadow(&self) -> Vec<BoxShadow> {
        let alpha = if self.is_dark() { 0.28 } else { 0.06 };
        vec![
            BoxShadow::new(px(0.0), px(4.0), self.modal_scrim.alpha(alpha))
                .blur_radius(px(14.0))
                .spread_radius(px(-2.0)),
        ]
    }
}

pub use crate::theme_fonts::{
    EDITOR_FONT_PRESETS, detect_reading_serif, editor_font_display_label, editor_font_label,
    is_preset_editor_font, mono_font, reading_serif_family, resolve_editor_font, ui_font,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn themes_toggle_round_trip_and_share_arc() {
        assert_eq!(ThemeMode::all().len(), 10);
        for (&light, &dark) in ThemeMode::light_modes().iter().zip(ThemeMode::dark_modes()) {
            assert_eq!(light.toggled(), dark);
            assert!(!light.is_dark() && dark.is_dark());
            let day = DsTheme::shared(light);
            let night = DsTheme::shared(dark);
            assert_eq!(day.reading_width(16), night.reading_width(16));
            assert_eq!(day.body_leading(), night.body_leading());
        }
        let folio = DsTheme::shared(ThemeMode::FolioLight);
        let tide = DsTheme::shared(ThemeMode::TideLight);
        assert!(folio.reading_width(16) < tide.reading_width(16));
        assert!(folio.body_leading() > tide.body_leading());
        assert_ne!(folio.reading_family(None), tide.reading_family(None));
        assert_eq!(folio.reading_family(Some("SimHei")), Some("SimHei"));

        for (old, light) in [
            ("engineering", ThemeMode::WorkBuddyLight),
            ("forest_mist", ThemeMode::WorkBuddyLight),
            ("soft", ThemeMode::FolioLight),
            ("paper_ink", ThemeMode::FolioLight),
            ("nordic", ThemeMode::TideLight),
            ("mocha_lavender", ThemeMode::TideLight),
        ] {
            assert_eq!(ThemeMode::from_id(&format!("{old}_light")), Some(light));
            assert_eq!(ThemeMode::from_id(&format!("{old}_dark")), Some(light.toggled()));
        }

        for &mode in ThemeMode::all() {
            assert_eq!(ThemeMode::from_id(mode.id()), Some(mode));
            assert_eq!(ThemeMode::from_setting(Some(mode.id()), !mode.is_dark()), mode);
            let toggled = mode.toggled();
            assert_ne!(toggled, mode);
            assert_ne!(toggled.is_dark(), mode.is_dark());
            assert_eq!(toggled.toggled(), mode);
            let shared = DsTheme::shared(mode);
            assert!(Arc::ptr_eq(&shared, &DsTheme::shared(mode)));
            assert_eq!(shared.mode, mode);
        }

        assert_eq!(ThemeMode::from_id("light"), Some(ThemeMode::WorkBuddyLight));
        assert_eq!(ThemeMode::from_id("dark"), Some(ThemeMode::WorkBuddyDark));
        assert_eq!(ThemeMode::from_setting(None, false), ThemeMode::WorkBuddyLight);
        assert_eq!(ThemeMode::from_setting(None, true), ThemeMode::WorkBuddyDark);
        assert_eq!(ThemeMode::default(), ThemeMode::WorkBuddyLight);
    }

    fn contrast(fg: Hsla, layers: &[Hsla]) -> f32 {
        let bg = layers[1..].iter().fold(layers[0], |base, &top| base.blend(top));
        let luminance = |c: Hsla| {
            let c = gpui::Rgba::from(c);
            let lin = |v: f32| if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
            0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
        };
        let (a, b) = (luminance(bg.blend(fg)), luminance(bg));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn every_palette_keeps_text_controls_and_marks_legible() {
        for &mode in ThemeMode::all() {
            let t = DsTheme::shared(mode);
            let high = matches!(mode, ThemeMode::FocusContrastLight | ThemeMode::FocusContrastDark);
            let body = if high { 7.0 } else { 4.5 };
            let check = |name: &str, fg: Hsla, layers: &[Hsla], min: f32| {
                let ratio = contrast(fg, layers);
                assert!(ratio >= min, "{} {name}: {ratio:.2} < {min}", mode.id());
            };
            for base in [t.shell_bg, t.topbar_bg, t.sidebar_bg, t.list_bg, t.editor_bg, t.card_bg, t.modal_bg] {
                for (name, fg) in [
                    ("text", t.text),
                    ("text_secondary", t.text_secondary),
                    ("muted", t.muted),
                    ("muted_subtle", t.muted_subtle),
                    ("primary", t.primary),
                ] {
                    check(name, fg, &[base], body);
                    check(name, fg, &[base, t.primary_soft], body);
                    check(name, fg, &[base, t.control_hover_bg], 4.5);
                }
                for (name, fg, soft) in [
                    ("success", t.success, t.success_soft),
                    ("warning", t.warning, t.warning_soft),
                    ("danger", t.danger, t.danger_soft),
                ] {
                    check(name, fg, &[base], body);
                    check(name, fg, &[base, soft], body);
                }
            }
            check("selected row", t.muted_subtle, &[t.list_bg, t.selected_bg], body);
            check("active nav", t.primary, &[t.sidebar_bg, t.sidebar_active], body);
            for surface in [t.list_bg, t.editor_bg, t.card_bg, t.modal_bg] {
                check("control outline", t.control_border, &[surface], 3.0);
            }
            for mark in [t.mark_bg(), t.match_bg(false), t.match_bg(true), t.selection_bg(true)] {
                check("marked text", t.text, &[t.editor_bg, mark], 4.5);
            }
            check("button", t.primary_fg, &[t.primary], body.min(5.0));
            check("button hover", t.primary_fg, &[t.primary_hover], body.min(5.0));
        }
    }
}
