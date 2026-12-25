//! Reading palettes for long-form prose and technical notes.

use crate::theme::{DsTheme, ThemeMode};
use crate::theme_palettes::{PaletteSpec, SemanticSpec, assemble};
use gpui::{rgb, rgba};

pub(crate) fn folio_light() -> DsTheme {
    let p = PaletteSpec {
        shell_bg: rgb(0xF6F1E7).into(),
        topbar_bg: rgb(0xFBF8F0).into(),
        sidebar_bg: rgb(0xF0E9DB).into(),
        sidebar_hover: rgb(0xE7DDCA).into(),
        sidebar_active: rgb(0xEBD6C7).into(),
        list_bg: rgb(0xF8F3E9).into(),
        editor_bg: rgb(0xFFFCF4).into(),
        card_bg: rgb(0xFFFCF4).into(),
        card_hover_bg: rgb(0xF1E9DA).into(),
        selected_bg: rgb(0xF5E3D6).into(),
        input_bg: rgb(0xF5F0E5).into(),
        input_focus_bg: rgb(0xFFFEF9).into(),
        control_bg: rgba(0x5E392310).into(),
        control_hover_bg: rgb(0xEDE3D4).into(),
        border: rgb(0xDCD1BE).into(),
        control_border: rgb(0x958A79).into(),
        divider: rgb(0xE7DECE).into(),
        text: rgb(0x332D26).into(),
        text_secondary: rgb(0x51463C).into(),
        muted: rgb(0x5F5344).into(),
        muted_subtle: rgb(0x685D4E).into(),
        primary: rgb(0x964031).into(),
        primary_hover: rgb(0x763024).into(),
        primary_soft: rgb(0xF6E3D7).into(),
        primary_border: rgb(0xDAAB95).into(),
        primary_fg: rgb(0xFFFBF4).into(),
        modal_scrim: rgba(0x2C1D1459).into(),
        modal_bg: rgb(0xFFFCF5).into(),
        toast_bg: rgba(0x372B24F5).into(),
        toast_fg: rgb(0xFFFBF3).into(),
    };
    let s = SemanticSpec {
        success: rgb(0x4E6827).into(), success_soft: rgba(0x4E68271A).into(),
        warning: rgb(0x855603).into(), warning_soft: rgba(0x8556031A).into(),
        danger: rgb(0xAE2440).into(), danger_soft: rgba(0xAE24401A).into(),
        highlight: rgb(0xE8A93A).into(),
    };
    assemble(ThemeMode::FolioLight, p, s)
}

pub(crate) fn folio_dark() -> DsTheme {
    let p = PaletteSpec {
        shell_bg: rgb(0x251F1D).into(),
        topbar_bg: rgb(0x251F1D).into(),
        sidebar_bg: rgb(0x201B19).into(),
        sidebar_hover: rgb(0x302925).into(),
        sidebar_active: rgb(0x4C3429).into(),
        list_bg: rgb(0x27221F).into(),
        editor_bg: rgb(0x2C2623).into(),
        card_bg: rgb(0x352E29).into(),
        card_hover_bg: rgb(0x3D332B).into(),
        selected_bg: rgb(0x4D352B).into(),
        input_bg: rgb(0x36302A).into(),
        input_focus_bg: rgb(0x2C2623).into(),
        control_bg: rgba(0xF5D9B811).into(),
        control_hover_bg: rgb(0x433931).into(),
        border: rgb(0x50443A).into(),
        control_border: rgb(0x84776C).into(),
        divider: rgb(0x423932).into(),
        text: rgb(0xEEE2CB).into(),
        text_secondary: rgb(0xD7C7AF).into(),
        muted: rgb(0xC1AE98).into(),
        muted_subtle: rgb(0xB5A38C).into(),
        primary: rgb(0xEFA883).into(),
        primary_hover: rgb(0xF5C099).into(),
        primary_soft: rgb(0x493226).into(),
        primary_border: rgb(0x845947).into(),
        primary_fg: rgb(0x321E15).into(),
        modal_scrim: rgba(0x120C0988).into(),
        modal_bg: rgb(0x342E29).into(),
        toast_bg: rgba(0xEEE2CBF5).into(),
        toast_fg: rgb(0x2C2623).into(),
    };
    let s = SemanticSpec {
        success: rgb(0xB0CB8C).into(), success_soft: rgba(0xB0CB8C24).into(),
        warning: rgb(0xE6B45F).into(), warning_soft: rgba(0xE6B45F24).into(),
        danger: rgb(0xFF9096).into(), danger_soft: rgba(0xFF909624).into(),
        highlight: rgb(0xDDA24A).into(),
    };
    assemble(ThemeMode::FolioDark, p, s)
}

pub(crate) fn tide_light() -> DsTheme {
    let p = PaletteSpec {
        shell_bg: rgb(0xEFF2F8).into(),
        topbar_bg: rgb(0xF5F7FC).into(),
        sidebar_bg: rgb(0xE6EBF4).into(),
        sidebar_hover: rgb(0xDCE3F0).into(),
        sidebar_active: rgb(0xCEDAF1).into(),
        list_bg: rgb(0xF0F3F9).into(),
        editor_bg: rgb(0xF7F9FE).into(),
        card_bg: rgb(0xFBFCFF).into(),
        card_hover_bg: rgb(0xE5EBF5).into(),
        selected_bg: rgb(0xDEE7F8).into(),
        input_bg: rgb(0xE9EEF7).into(),
        input_focus_bg: rgb(0xFBFCFF).into(),
        control_bg: rgba(0x233D7C0E).into(),
        control_hover_bg: rgb(0xDFE6F3).into(),
        border: rgb(0xCFD7E6).into(),
        control_border: rgb(0x848B99).into(),
        divider: rgb(0xDAE1EE).into(),
        text: rgb(0x222F49).into(),
        text_secondary: rgb(0x394864).into(),
        muted: rgb(0x455570).into(),
        muted_subtle: rgb(0x4E5F7B).into(),
        primary: rgb(0x405996).into(),
        primary_hover: rgb(0x2E4478).into(),
        primary_soft: rgb(0xE0E9FB).into(),
        primary_border: rgb(0xA3B6DD).into(),
        primary_fg: rgb(0xFFFFFF).into(),
        modal_scrim: rgba(0x101A3359).into(),
        modal_bg: rgb(0xFAFBFF).into(),
        toast_bg: rgba(0x202F4AF5).into(),
        toast_fg: rgb(0xF7F9FE).into(),
    };
    let s = SemanticSpec {
        success: rgb(0x156C5D).into(), success_soft: rgba(0x156C5D1A).into(),
        warning: rgb(0x835813).into(), warning_soft: rgba(0x8358131A).into(),
        danger: rgb(0xAF2E4A).into(), danger_soft: rgba(0xAF2E4A1A).into(),
        highlight: rgb(0xEDB54A).into(),
    };
    assemble(ThemeMode::TideLight, p, s)
}

pub(crate) fn tide_dark() -> DsTheme {
    let p = PaletteSpec {
        shell_bg: rgb(0x141C2C).into(),
        topbar_bg: rgb(0x182134).into(),
        sidebar_bg: rgb(0x111A2B).into(),
        sidebar_hover: rgb(0x1E2B44).into(),
        sidebar_active: rgb(0x293D61).into(),
        list_bg: rgb(0x172134).into(),
        editor_bg: rgb(0x1A2539).into(),
        card_bg: rgb(0x21304A).into(),
        card_hover_bg: rgb(0x243451).into(),
        selected_bg: rgb(0x2A3E60).into(),
        input_bg: rgb(0x212F49).into(),
        input_focus_bg: rgb(0x1A2438).into(),
        control_bg: rgba(0xBAD4FF12).into(),
        control_hover_bg: rgb(0x2D3C58).into(),
        border: rgb(0x374968).into(),
        control_border: rgb(0x677A9C).into(),
        divider: rgb(0x2E3F5D).into(),
        text: rgb(0xDFE7F6).into(),
        text_secondary: rgb(0xBACAE3).into(),
        muted: rgb(0xA2B6D3).into(),
        muted_subtle: rgb(0x97ABC8).into(),
        primary: rgb(0x9ABAFE).into(),
        primary_hover: rgb(0xB7CEFF).into(),
        primary_soft: rgb(0x293C60).into(),
        primary_border: rgb(0x4E6D9C).into(),
        primary_fg: rgb(0x122442).into(),
        modal_scrim: rgba(0x090D198C).into(),
        modal_bg: rgb(0x21304A).into(),
        toast_bg: rgba(0xDFE7F6F5).into(),
        toast_fg: rgb(0x162235).into(),
    };
    let s = SemanticSpec {
        success: rgb(0x7ED6B8).into(), success_soft: rgba(0x7ED6B824).into(),
        warning: rgb(0xEDC272).into(), warning_soft: rgba(0xEDC27224).into(),
        danger: rgb(0xFF98A6).into(), danger_soft: rgba(0xFF98A624).into(),
        highlight: rgb(0xE3B45C).into(),
    };
    assemble(ThemeMode::TideDark, p, s)
}
