//! Theme construction and the default, classic and high-contrast palettes.

use crate::theme::{DsTheme, ThemeMode};
use crate::theme_palettes_immersive::{folio_dark, folio_light, tide_dark, tide_light};
use gpui::{Hsla, rgb, rgba};

/// Builds the complete [`DsTheme`] token set for any [`ThemeMode`].
#[must_use]
pub fn build_theme(mode: ThemeMode) -> DsTheme {
    match mode {
        ThemeMode::WorkBuddyLight => workbuddy_light(),
        ThemeMode::WorkBuddyDark => workbuddy_dark(),
        ThemeMode::FolioLight => folio_light(),
        ThemeMode::FolioDark => folio_dark(),
        ThemeMode::TideLight => tide_light(),
        ThemeMode::TideDark => tide_dark(),
        ThemeMode::FocusContrastLight => focus_contrast_light(),
        ThemeMode::FocusContrastDark => focus_contrast_dark(),
        ThemeMode::SynologyLight => synology_light(),
        ThemeMode::SynologyDark => synology_dark(),
    }
}

pub(crate) struct PaletteSpec {
    pub(crate) shell_bg: Hsla,
    pub(crate) topbar_bg: Hsla,
    pub(crate) sidebar_bg: Hsla,
    pub(crate) sidebar_hover: Hsla,
    pub(crate) sidebar_active: Hsla,
    pub(crate) list_bg: Hsla,
    pub(crate) editor_bg: Hsla,
    pub(crate) card_bg: Hsla,
    pub(crate) card_hover_bg: Hsla,
    pub(crate) selected_bg: Hsla,
    pub(crate) input_bg: Hsla,
    pub(crate) input_focus_bg: Hsla,
    pub(crate) control_bg: Hsla,
    pub(crate) control_hover_bg: Hsla,
    pub(crate) border: Hsla,
    pub(crate) control_border: Hsla,
    pub(crate) divider: Hsla,
    pub(crate) text: Hsla,
    pub(crate) text_secondary: Hsla,
    pub(crate) muted: Hsla,
    pub(crate) muted_subtle: Hsla,
    pub(crate) primary: Hsla,
    pub(crate) primary_hover: Hsla,
    pub(crate) primary_soft: Hsla,
    pub(crate) primary_border: Hsla,
    pub(crate) primary_fg: Hsla,
    pub(crate) modal_scrim: Hsla,
    pub(crate) modal_bg: Hsla,
    pub(crate) toast_bg: Hsla,
    pub(crate) toast_fg: Hsla,
}

pub(crate) struct SemanticSpec {
    pub(crate) success: Hsla,
    pub(crate) success_soft: Hsla,
    pub(crate) warning: Hsla,
    pub(crate) warning_soft: Hsla,
    pub(crate) danger: Hsla,
    pub(crate) danger_soft: Hsla,
    pub(crate) highlight: Hsla,
}

pub(crate) fn assemble(mode: ThemeMode, p: PaletteSpec, s: SemanticSpec) -> DsTheme {
    DsTheme {
        mode,
        shell_bg: p.shell_bg,
        topbar_bg: p.topbar_bg,
        sidebar_bg: p.sidebar_bg,
        sidebar_hover: p.sidebar_hover,
        sidebar_active: p.sidebar_active,
        list_bg: p.list_bg,
        editor_bg: p.editor_bg,
        card_bg: p.card_bg,
        card_hover_bg: p.card_hover_bg,
        selected_bg: p.selected_bg,
        input_bg: p.input_bg,
        input_focus_bg: p.input_focus_bg,
        control_bg: p.control_bg,
        control_hover_bg: p.control_hover_bg,
        border: p.border,
        control_border: p.control_border,
        divider: p.divider,
        text: p.text,
        text_secondary: p.text_secondary,
        muted: p.muted,
        muted_subtle: p.muted_subtle,
        primary: p.primary,
        primary_hover: p.primary_hover,
        primary_soft: p.primary_soft,
        primary_border: p.primary_border,
        primary_fg: p.primary_fg,
        success: s.success,
        success_soft: s.success_soft,
        warning: s.warning,
        warning_soft: s.warning_soft,
        danger: s.danger,
        danger_soft: s.danger_soft,
        highlight: s.highlight,
        modal_scrim: p.modal_scrim,
        modal_bg: p.modal_bg,
        toast_bg: p.toast_bg,
        toast_fg: p.toast_fg,
    }
}

fn workbuddy_light() -> DsTheme {
    let p = PaletteSpec {
        shell_bg: rgb(0xF9FBFB).into(), topbar_bg: rgb(0xFFFFFF).into(), sidebar_bg: rgb(0xEFF5F4).into(),
        sidebar_hover: rgb(0xE3EDEB).into(), sidebar_active: rgb(0xD6ECE8).into(), list_bg: rgb(0xF8FAFA).into(),
        editor_bg: rgb(0xFFFFFF).into(), card_bg: rgb(0xFFFFFF).into(), card_hover_bg: rgb(0xEBF1F1).into(),
        selected_bg: rgb(0xDFEFEC).into(), input_bg: rgb(0xF4F7F7).into(), input_focus_bg: rgb(0xFFFFFF).into(),
        control_bg: rgba(0x2045430D).into(), control_hover_bg: rgb(0xE5EEED).into(),
        border: rgb(0xD6E1E0).into(), control_border: rgb(0x889291).into(), divider: rgb(0xDFE8E7).into(),
        text: rgb(0x203337).into(), text_secondary: rgb(0x3E5458).into(), muted: rgb(0x4D6165).into(), muted_subtle: rgb(0x576B6F).into(),
        primary: rgb(0x087368).into(), primary_hover: rgb(0x065F57).into(), primary_soft: rgb(0xD8EFEB).into(),
        primary_border: rgb(0x9ACFC7).into(), primary_fg: rgb(0xFFFFFF).into(),
        modal_scrim: rgba(0x10252754).into(), modal_bg: rgb(0xFFFFFF).into(), toast_bg: rgba(0x203337F5).into(), toast_fg: rgb(0xFFFFFF).into(),
    };
    let s = SemanticSpec {
        success: rgb(0x1F7355).into(), success_soft: rgba(0x1F73551A).into(),
        warning: rgb(0x935804).into(), warning_soft: rgba(0x9358041A).into(),
        danger: rgb(0xB5393C).into(), danger_soft: rgba(0xB5393C1A).into(),
        highlight: rgb(0xF0AB32).into(),
    };
    assemble(ThemeMode::WorkBuddyLight, p, s)
}

fn workbuddy_dark() -> DsTheme {
    let p = PaletteSpec {
        shell_bg: rgb(0x172123).into(), topbar_bg: rgb(0x192426).into(), sidebar_bg: rgb(0x142022).into(),
        sidebar_hover: rgb(0x213234).into(), sidebar_active: rgb(0x1D4341).into(), list_bg: rgb(0x192527).into(),
        editor_bg: rgb(0x1D292B).into(), card_bg: rgb(0x233133).into(), card_hover_bg: rgb(0x273839).into(),
        selected_bg: rgb(0x214441).into(), input_bg: rgb(0x243336).into(), input_focus_bg: rgb(0x1B292B).into(),
        control_bg: rgba(0xC5EAE912).into(), control_hover_bg: rgb(0x304245).into(),
        border: rgb(0x394D50).into(), control_border: rgb(0x687D80).into(), divider: rgb(0x304144).into(),
        text: rgb(0xE5EFEE).into(), text_secondary: rgb(0xBECFCE).into(), muted: rgb(0xA5BABB).into(), muted_subtle: rgb(0x9AAFB1).into(),
        primary: rgb(0x65D3C1).into(), primary_hover: rgb(0x88E3D3).into(), primary_soft: rgb(0x20423F).into(),
        primary_border: rgb(0x3B746E).into(), primary_fg: rgb(0x0D2826).into(),
        modal_scrim: rgba(0x060C0D99).into(), modal_bg: rgb(0x243235).into(), toast_bg: rgba(0xE5EFEEF5).into(), toast_fg: rgb(0x172123).into(),
    };
    let s = SemanticSpec {
        success: rgb(0x78D8A5).into(), success_soft: rgba(0x78D8A524).into(),
        warning: rgb(0xEBB05D).into(), warning_soft: rgba(0xEBB05D24).into(),
        danger: rgb(0xFF9293).into(), danger_soft: rgba(0xFF929324).into(),
        highlight: rgb(0xEBB05D).into(),
    };
    assemble(ThemeMode::WorkBuddyDark, p, s)
}

fn focus_contrast_light() -> DsTheme {
    let p = PaletteSpec {
        shell_bg: rgb(0xFFFFFF).into(), topbar_bg: rgb(0xFFFFFF).into(), sidebar_bg: rgb(0xEEF2F6).into(),
        sidebar_hover: rgba(0x0206170E).into(), sidebar_active: rgba(0x1D4ED81C).into(), list_bg: rgb(0xF8FAFC).into(),
        editor_bg: rgb(0xFFFFFF).into(), card_bg: rgb(0xFFFFFF).into(), card_hover_bg: rgb(0xE2E8F0).into(),
        selected_bg: rgba(0x1D4ED818).into(), input_bg: rgb(0xFFFFFF).into(), input_focus_bg: rgb(0xFFFFFF).into(),
        control_bg: rgb(0xE2E8F0).into(), control_hover_bg: rgb(0xCBD5E1).into(),
        border: rgb(0x56657A).into(), control_border: rgb(0x56657A).into(), divider: rgb(0x8793A5).into(),
        text: rgb(0x020617).into(), text_secondary: rgb(0x0F172A).into(), muted: rgb(0x303E52).into(), muted_subtle: rgb(0x3A475B).into(),
        primary: rgb(0x0933BE).into(), primary_hover: rgb(0x011CAB).into(), primary_soft: rgba(0x1D4ED81A).into(),
        primary_border: rgba(0x1D4ED866).into(), primary_fg: rgb(0xFFFFFF).into(),
        modal_scrim: rgba(0x02061755).into(), modal_bg: rgb(0xFFFFFF).into(), toast_bg: rgba(0x020617F5).into(), toast_fg: rgb(0xFFFFFF).into(),
    };
    let s = SemanticSpec {
        success: rgb(0x02522D).into(), success_soft: rgba(0x02522D1A).into(),
        warning: rgb(0x6C3A02).into(), warning_soft: rgba(0x6C3A021A).into(),
        danger: rgb(0x8E0313).into(), danger_soft: rgba(0x8E03131A).into(),
        highlight: rgb(0xFFC400).into(),
    };
    assemble(ThemeMode::FocusContrastLight, p, s)
}

fn focus_contrast_dark() -> DsTheme {
    let p = PaletteSpec {
        shell_bg: rgb(0x020617).into(), topbar_bg: rgb(0x020617).into(), sidebar_bg: rgb(0x020617).into(),
        sidebar_hover: rgba(0xFFFFFF16).into(), sidebar_active: rgba(0x60A5FA28).into(), list_bg: rgb(0x091124).into(),
        editor_bg: rgb(0x0F172A).into(), card_bg: rgb(0x162033).into(), card_hover_bg: rgb(0x1E293B).into(),
        selected_bg: rgba(0x60A5FA24).into(), input_bg: rgb(0x020617).into(), input_focus_bg: rgb(0x091124).into(),
        control_bg: rgb(0x1E293B).into(), control_hover_bg: rgb(0x334155).into(),
        border: rgb(0x8494AC).into(), control_border: rgb(0x8494AC).into(), divider: rgb(0x5C6C84).into(),
        text: rgb(0xFFFFFF).into(), text_secondary: rgb(0xF8FAFC).into(), muted: rgb(0xCBD5E1).into(), muted_subtle: rgb(0xB4C4DA).into(),
        primary: rgb(0x99C6FF).into(), primary_hover: rgb(0xB9D7FE).into(), primary_soft: rgba(0x60A5FA26).into(),
        primary_border: rgba(0x60A5FA70).into(), primary_fg: rgb(0x0F172A).into(),
        modal_scrim: rgba(0x00000088).into(), modal_bg: rgb(0x162033).into(), toast_bg: rgba(0xFFFFFFF5).into(), toast_fg: rgb(0x020617).into(),
    };
    let s = SemanticSpec {
        success: rgb(0x7FE9AE).into(), success_soft: rgba(0x7FE9AE24).into(),
        warning: rgb(0xFFCB47).into(), warning_soft: rgba(0xFFCB4724).into(),
        danger: rgb(0xFFB4B3).into(), danger_soft: rgba(0xFFB4B324).into(),
        highlight: rgb(0xFFC933).into(),
    };
    assemble(ThemeMode::FocusContrastDark, p, s)
}

fn synology_light() -> DsTheme {
    let p = PaletteSpec {
        shell_bg: rgb(0xFFFFFF).into(), topbar_bg: rgb(0xFFFFFF).into(), sidebar_bg: rgb(0xF2F4F8).into(),
        sidebar_hover: rgba(0x0F172A0A).into(), sidebar_active: rgba(0x0067C018).into(), list_bg: rgb(0xF8F9FB).into(),
        editor_bg: rgb(0xFFFFFF).into(), card_bg: rgb(0xFFFFFF).into(), card_hover_bg: rgb(0xE9EEF5).into(),
        selected_bg: rgba(0x0067C014).into(), input_bg: rgba(0x0F172A08).into(), input_focus_bg: rgb(0xFFFFFF).into(),
        control_bg: rgba(0x0F172A08).into(), control_hover_bg: rgba(0x0F172A12).into(),
        border: rgb(0xD0D8E2).into(), control_border: rgb(0x89909A).into(), divider: rgb(0xDEE4EC).into(),
        text: rgb(0x181C24).into(), text_secondary: rgb(0x414F63).into(), muted: rgb(0x4B5C72).into(), muted_subtle: rgb(0x57667C).into(),
        primary: rgb(0x0465BC).into(), primary_hover: rgb(0x005A9E).into(), primary_soft: rgba(0x0067C016).into(),
        primary_border: rgba(0x0067C048).into(), primary_fg: rgb(0xFFFFFF).into(),
        modal_scrim: rgba(0x0F172A48).into(), modal_bg: rgb(0xFFFFFF).into(), toast_bg: rgba(0x181C24F2).into(), toast_fg: rgb(0xF8FAFC).into(),
    };
    let s = SemanticSpec {
        success: rgb(0x127543).into(), success_soft: rgba(0x1275431A).into(),
        warning: rgb(0x935800).into(), warning_soft: rgba(0x9358001A).into(),
        danger: rgb(0xBF2A2B).into(), danger_soft: rgba(0xBF2A2B1A).into(),
        highlight: rgb(0xFFB92E).into(),
    };
    assemble(ThemeMode::SynologyLight, p, s)
}

fn synology_dark() -> DsTheme {
    let p = PaletteSpec {
        shell_bg: rgb(0x14161A).into(), topbar_bg: rgb(0x181B21).into(), sidebar_bg: rgb(0x14161A).into(),
        sidebar_hover: rgba(0xFFFFFF0C).into(), sidebar_active: rgba(0x3B82F626).into(), list_bg: rgb(0x191C22).into(),
        editor_bg: rgb(0x1E222A).into(), card_bg: rgb(0x232833).into(), card_hover_bg: rgb(0x2A303D).into(),
        selected_bg: rgba(0x3B82F622).into(), input_bg: rgba(0x00000038).into(), input_focus_bg: rgb(0x14161A).into(),
        control_bg: rgba(0xFFFFFF10).into(), control_hover_bg: rgba(0xFFFFFF1C).into(),
        border: rgb(0x3A4252).into(), control_border: rgb(0x6B7485).into(), divider: rgb(0x313846).into(),
        text: rgb(0xF1F5F9).into(), text_secondary: rgb(0xCBD5E1).into(), muted: rgb(0xAABACF).into(), muted_subtle: rgb(0x9EAFC7).into(),
        primary: rgb(0x77B2FF).into(), primary_hover: rgb(0x97C4FF).into(), primary_soft: rgba(0x3B82F624).into(),
        primary_border: rgba(0x77B2FF66).into(), primary_fg: rgb(0x101A2D).into(),
        modal_scrim: rgba(0x02061775).into(), modal_bg: rgb(0x252A34).into(), toast_bg: rgba(0xF8FAFCF2).into(), toast_fg: rgb(0x0F172A).into(),
    };
    let s = SemanticSpec {
        success: rgb(0x74D39F).into(), success_soft: rgba(0x74D39F24).into(),
        warning: rgb(0xF3BC55).into(), warning_soft: rgba(0xF3BC5524).into(),
        danger: rgb(0xFF9292).into(), danger_soft: rgba(0xFF929224).into(),
        highlight: rgb(0xF0B446).into(),
    };
    assemble(ThemeMode::SynologyDark, p, s)
}
