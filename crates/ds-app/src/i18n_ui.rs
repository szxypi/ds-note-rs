//! Full 21-locale UI string catalog for `ds-app`, backed by `ds_core::i18n::I18nCatalog`.
//!
//! Fixes legacy Note Station translation bugs (`align_left`, `decrypt`, `not_decrypt_yet`)
//! and eliminates hardcoded English UI/tray strings when Chinese locales are active.

use ds_core::i18n::{I18nCatalog, Locale, TextKey};
use std::sync::OnceLock;

/// Active UI language supporting all 21 Synology Note Station locales.
pub type UiLocale = Locale;

fn catalog() -> &'static I18nCatalog {
    static CAT: OnceLock<I18nCatalog> = OnceLock::new();
    CAT.get_or_init(I18nCatalog::new)
}

/// UI helper extensions on [`ds_core::i18n::Locale`].
pub trait UiLocaleExt {
    /// Returns `true` for Chinese locales (`ZhCn` or `ZhTw`).
    fn is_cjk_zh(&self) -> bool;

    /// Picks English or Chinese UI copy according to the active locale.
    fn pick(self, en: &'static str, zh: &'static str) -> &'static str;

    /// Returns the human-readable native name for the locale.
    fn native_name(self) -> &'static str;
}

impl UiLocaleExt for Locale {
    fn is_cjk_zh(&self) -> bool {
        matches!(self, Self::ZhCn | Self::ZhTw)
    }

    fn pick(self, en: &'static str, zh: &'static str) -> &'static str {
        if self.is_cjk_zh() { zh } else { en }
    }

    fn native_name(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::ZhCn => "简体中文",
            Self::ZhTw => "繁體中文",
            Self::Ja => "日本語",
            Self::Ko => "한국어",
            Self::De => "Deutsch",
            Self::Fr => "Français",
            Self::Es => "Español",
            Self::It => "Italiano",
            Self::Nl => "Nederlands",
            Self::PtBr => "Português (BR)",
            Self::PtPt => "Português (PT)",
            Self::Ru => "Русский",
            Self::Pl => "Polski",
            Self::Cs => "Čeština",
            Self::Da => "Dansk",
            Self::Hu => "Magyar",
            Self::No => "Norsk",
            Self::Sv => "Svenska",
            Self::Th => "ไทย",
            Self::Tr => "Türkçe",
        }
    }
}

/// Translates `ds-app` UI and tray keys via `ds_core::i18n::I18nCatalog` and localized overrides.
#[must_use]
pub fn tr(locale: UiLocale, key: &str) -> &'static str {
    let cat = catalog();
    match key {
        "align_left" => cat.t(locale, TextKey::AlignLeft),
        "align_center" => cat.t(locale, TextKey::AlignCenter),
        "align_right" => cat.t(locale, TextKey::AlignRight),
        "decrypt" => cat.t(locale, TextKey::TooltipDecrypt),
        "not_decrypt_yet" => cat.t(locale, TextKey::NotDecryptYet),
        "encrypt" => cat.t(locale, TextKey::TooltipEncrypt),
        "app_title" => cat.t(locale, TextKey::AppTitle),
        "favorites" => cat.t(locale, TextKey::Favorites),
        "todo_list" => cat.t(locale, TextKey::TodoList),
        "all_notes" => cat.t(locale, TextKey::AllNotes),
        "shared_notes" => cat.t(locale, TextKey::SharedNotes),
        "notebooks" => cat.t(locale, TextKey::Notebooks),
        "smart_notebooks" => cat.t(locale, TextKey::SmartNotebooks),
        "archive" => cat.t(locale, TextKey::Archive),
        "joined" => cat.t(locale, TextKey::JoinedNotebooks),
        "tags" => cat.t(locale, TextKey::Tags),
        "recycle_bin" => cat.t(locale, TextKey::RecycleBin),
        "new_note" => cat.t(locale, TextKey::NewNote),
        "new_notebook" => cat.t(locale, TextKey::NewNotebook),
        "untitled_note" => cat.t(locale, TextKey::UntitledNote),
        "syncing" => cat.t(locale, TextKey::Syncing),
        "synced" => cat.t(locale, TextKey::Synced),
        "settings" => cat.t(locale, TextKey::Settings),
        "sign_in" => cat.t(locale, TextKey::Login),
        "save" => cat.t(locale, TextKey::Save),
        "cancel" => cat.t(locale, TextKey::Cancel),
        "delete" => cat.t(locale, TextKey::Delete),
        "restore" => cat.t(locale, TextKey::Restore),
        "export_nsx" => cat.t(locale, TextKey::ExportNsx),
        "import_nsx" => cat.t(locale, TextKey::ImportNsx),
        "export_md" => cat.t(locale, TextKey::ExportMarkdown),
        "export_html" => cat.t(locale, TextKey::ExportHtml),
        "keep_mine" => cat.t(locale, TextKey::KeepMine),
        "keep_server" => cat.t(locale, TextKey::KeepServer),
        "duplicate_both" => cat.t(locale, TextKey::DuplicateBoth),
        "all_tasks" => locale.pick("All Tasks", "全部任务"),
        "starred" => locale.pick("Starred", "已加星标"),
        "overdue" => locale.pick("Overdue", "已逾期"),
        "today" => locale.pick("Today", "今天"),
        "next_7_days" => locale.pick("Next 7 Days", "未来 7 天"),
        "search_placeholder" => locale.pick("Search notes, tags or tasks", "搜索笔记、标签或待办"),
        "sync_now" => locale.pick("Sync Now", "立即同步"),
        "offline_mode" => locale.pick("Local Mode", "本地模式"),
        "offline_demo" => locale.pick("Continue Offline", "离线使用"),
        "close" => locale.pick("Close", "关闭"),
        "empty_trash" => locale.pick("Empty Recycle Bin", "清空回收站"),
        "tray_open" => locale.pick("Open Note Station", "打开 Note Station"),
        "tray_close_to_tray" => locale.pick("Close to Tray", "关闭时最小化到托盘"),
        "tray_exit" => locale.pick("Exit", "退出"),
        "notes_sec" => locale.pick("Notes", "笔记"),
        "dsm_connected" => locale.pick("DSM Connected", "已连接 DSM"),
        "view_mode" => locale.pick("View mode", "列表视图"),
        "snippet_mode" => locale.pick("Snippet list", "摘要列表"),
        "title_mode" => locale.pick("Titles only", "标题列表"),
        "card_mode" => locale.pick("Card view", "卡片视图"),
        "sort_label" => locale.pick("Sort", "排序"),
        "encrypted_note" => locale.pick("Encrypted note", "已加密笔记"),
        "no_preview" => locale.pick("No preview text", "暂无摘要内容"),
        "include_subtags" => locale.pick("Include sub-tags", "包含子标签"),
        "move_copy" => locale.pick("Move / Copy To...", "移动 / 复制到..."),
        "pin_fav" => locale.pick("Pin to Favorites", "添加到收藏"),
        "unpin_fav" => locale.pick("Unpin Favorite", "取消收藏"),
        "copy_link" => locale.pick("Copy Link", "复制链接"),
        "print" => locale.pick("Print", "打印"),
        "open_window" => locale.pick("Open in Window", "新窗口打开"),
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_mistranslations_are_fixed_and_all_21_locales_supported() {
        assert_eq!(tr(UiLocale::En, "align_left"), "Align left");
        assert_eq!(tr(UiLocale::ZhCn, "align_left"), "左对齐");
        assert_eq!(tr(UiLocale::En, "decrypt"), "Decrypt");
        assert_eq!(tr(UiLocale::ZhCn, "decrypt"), "解密");
        assert_eq!(tr(UiLocale::ZhCn, "not_decrypt_yet"), "未解密");
        assert_eq!(tr(UiLocale::ZhCn, "tray_exit"), "退出");
        assert_eq!(UiLocale::all().len(), 21);
        assert_eq!(UiLocale::from_code("ja"), UiLocale::Ja);
        assert_eq!(UiLocale::from_code("zh_TW"), UiLocale::ZhTw);
    }
}
