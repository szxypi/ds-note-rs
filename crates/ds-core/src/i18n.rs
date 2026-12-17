//! Typed bilingual (`en` + `zh_CN`) and extensible 21-locale i18n catalog.
//!
//! Explicitly fixes legacy `_locales/{en,zh_CN}/messages.json` bugs:
//! - `align_left` (`NoteStationSECTIONtooltipKEYalign_left`) no longer translates to "Align right" / "右对齐".
//! - `tooltipKEYdecrypt` no longer translates to "Encrypt" / "加密".
//! - `zh_CN` `not_decrypt_yet` translates to `"未解密"` instead of `"未加密"`.

use crate::i18n_keys::zh_tw_fallback;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

pub use crate::i18n_keys::TextKey;

include!(concat!(env!("OUT_DIR"), "/bundled_locales.rs"));

/// All 21 locales shipped in Synology Note Station (`package.nw/_locales`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum Locale {
    En,
    #[default]
    ZhCn,
    ZhTw,
    Ja,
    Ko,
    De,
    Fr,
    Es,
    It,
    Nl,
    PtBr,
    PtPt,
    Ru,
    Pl,
    Cs,
    Da,
    Hu,
    No,
    Sv,
    Th,
    Tr,
}

impl Locale {
    /// Canonical directory/locale code matching `_locales/<code_>`.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::ZhCn => "zh_CN",
            Self::ZhTw => "zh_TW",
            Self::Ja => "ja",
            Self::Ko => "ko",
            Self::De => "de",
            Self::Fr => "fr",
            Self::Es => "es",
            Self::It => "it",
            Self::Nl => "nl",
            Self::PtBr => "pt_BR",
            Self::PtPt => "pt_PT",
            Self::Ru => "ru",
            Self::Pl => "pl",
            Self::Cs => "cs",
            Self::Da => "da",
            Self::Hu => "hu",
            Self::No => "no",
            Self::Sv => "sv",
            Self::Th => "th",
            Self::Tr => "tr",
        }
    }

    /// Parses a locale code string (case-insensitive, `-` or `_` separator), falling back to `En`.
    ///
    /// # Examples
    ///
    /// ```
    /// use ds_core::i18n::Locale;
    ///
    /// assert_eq!(Locale::from_code("zh-CN"), Locale::ZhCn);
    /// assert_eq!(Locale::from_code("pt_BR"), Locale::PtBr);
    /// assert_eq!(Locale::from_code("unknown"), Locale::En);
    /// ```
    #[must_use]
    pub fn from_code(raw: &str) -> Self {
        let trimmed = raw.trim();
        let bytes = trimmed.as_bytes();
        if bytes.is_empty() || bytes.len() > 16 {
            return Self::En;
        }
        let mut buf = [0u8; 16];
        for (idx, &b) in bytes.iter().enumerate() {
            buf[idx] = if b == b'-' { b'_' } else { b.to_ascii_lowercase() };
        }
        let Ok(normalized) = std::str::from_utf8(&buf[..bytes.len()]) else {
            return Self::En;
        };
        match normalized {
            "zh_cn" | "zh" => Self::ZhCn,
            "zh_tw" | "zh_hk" => Self::ZhTw,
            "ja" => Self::Ja,
            "ko" => Self::Ko,
            "de" => Self::De,
            "fr" => Self::Fr,
            "es" => Self::Es,
            "it" => Self::It,
            "nl" => Self::Nl,
            "pt_br" => Self::PtBr,
            "pt_pt" | "pt" => Self::PtPt,
            "ru" => Self::Ru,
            "pl" => Self::Pl,
            "cs" => Self::Cs,
            "da" => Self::Da,
            "hu" => Self::Hu,
            "no" | "nb" => Self::No,
            "sv" => Self::Sv,
            "th" => Self::Th,
            "tr" => Self::Tr,
            _ => Self::En,
        }
    }

    /// Returns all 21 supported locales.
    #[must_use]
    pub const fn all() -> &'static [Self; 21] {
        &[
            Self::ZhCn,
            Self::En,
            Self::ZhTw,
            Self::Ja,
            Self::Ko,
            Self::De,
            Self::Fr,
            Self::Es,
            Self::It,
            Self::Nl,
            Self::PtBr,
            Self::PtPt,
            Self::Ru,
            Self::Pl,
            Self::Cs,
            Self::Da,
            Self::Hu,
            Self::No,
            Self::Sv,
            Self::Th,
            Self::Tr,
        ]
    }
}

#[derive(Deserialize)]
struct ChromeMessageEntry {
    message: String,
}

const fn locale_slot_index(locale: Locale) -> usize {
    match locale {
        Locale::En => 0,
        Locale::ZhCn => 1,
        Locale::ZhTw => 2,
        Locale::Ja => 3,
        Locale::Ko => 4,
        Locale::De => 5,
        Locale::Fr => 6,
        Locale::Es => 7,
        Locale::It => 8,
        Locale::Nl => 9,
        Locale::PtBr => 10,
        Locale::PtPt => 11,
        Locale::Ru => 12,
        Locale::Pl => 13,
        Locale::Cs => 14,
        Locale::Da => 15,
        Locale::Hu => 16,
        Locale::No => 17,
        Locale::Sv => 18,
        Locale::Th => 19,
        Locale::Tr => 20,
    }
}

fn apply_inverted_key_overrides(locale: Locale, map: &mut HashMap<String, String>) {
    match locale {
        Locale::En | Locale::ZhCn => {
            for key in [
                TextKey::AlignLeft,
                TextKey::TooltipDecrypt,
                TextKey::NotDecryptYet,
            ] {
                let (en, zh) = key.en_zh();
                let fixed = if locale == Locale::ZhCn { zh } else { en };
                map.insert(key.legacy_key().to_owned(), fixed.to_owned());
            }
        }
        Locale::ZhTw => {
            map.insert(
                TextKey::AlignLeft.legacy_key().to_owned(),
                "靠左對齊".to_owned(),
            );
            map.insert(
                TextKey::TooltipDecrypt.legacy_key().to_owned(),
                "解密".to_owned(),
            );
            map.insert(
                TextKey::NotDecryptYet.legacy_key().to_owned(),
                "未解密".to_owned(),
            );
        }
        _ => {}
    }
}

static BUNDLED_LOCALE_CACHE: [OnceLock<HashMap<String, String>>; 21] = [const { OnceLock::new() }; 21];

fn bundled_locale_pack(locale: Locale) -> &'static HashMap<String, String> {
    BUNDLED_LOCALE_CACHE[locale_slot_index(locale)].get_or_init(|| {
        let mut map = HashMap::new();
        if let Some(&(_, bytes)) = BUNDLED_LOCALE_JSON.iter().find(|&&(loc, _)| loc == locale)
            && let Ok(json_str) = std::str::from_utf8(bytes)
            && let Ok(parsed) = serde_json::from_str::<HashMap<String, ChromeMessageEntry>>(json_str)
        {
            map.reserve(parsed.len() + 4);
            for (k, v) in parsed {
                map.insert(k, v.message);
            }
        }
        apply_inverted_key_overrides(locale, &mut map);
        map
    })
}

impl Default for I18nCatalog {
    fn default() -> Self {
        Self::new()
    }
}

/// Multi-locale translation catalog with all 21 bundled `_locales/*/messages.json`
/// packs (lazily parsed per locale) plus corrected built-in EN, `zh_CN`, and `zh_TW` overrides.
#[derive(Debug, Clone)]
pub struct I18nCatalog {
    overrides: BTreeMap<Locale, HashMap<String, String>>,
}

impl I18nCatalog {
    /// Creates a catalog backed by lazily initialized embedded `_locales` bundles and bug fixes.
    #[must_use]
    pub fn new() -> Self {
        Self {
            overrides: BTreeMap::new(),
        }
    }

    /// Parses a Chrome `_locales/<locale>/messages.json` bundle and registers all keys,
    /// preserving corrected overrides for known inverted legacy keys.
    ///
    /// # Errors
    /// Returns [`serde_json::Error`] if `json_str` is not valid Chrome messages JSON.
    pub fn load_messages_json(
        &mut self,
        locale: Locale,
        json_str: &str,
    ) -> Result<usize, serde_json::Error> {
        let parsed: HashMap<String, ChromeMessageEntry> = serde_json::from_str(json_str)?;
        let count = parsed.len();
        let entry = self.overrides.entry(locale).or_default();
        entry.reserve(count + 4);
        for (k, v) in parsed {
            entry.insert(k, v.message);
        }
        apply_inverted_key_overrides(locale, entry);
        Ok(count)
    }

    /// Resolves a typed [`TextKey`] for `locale`, checking loaded locale packs first
    /// and falling back cleanly per locale (keeping `zh_TW` distinct from `zh_CN`).
    ///
    /// # Examples
    ///
    /// ```
    /// use ds_core::i18n::{I18nCatalog, Locale, TextKey};
    ///
    /// let i18n = I18nCatalog::new();
    /// assert_eq!(i18n.t(Locale::En, TextKey::AlignLeft), "Align left");
    /// assert_eq!(i18n.t(Locale::ZhCn, TextKey::TooltipDecrypt), "解密");
    /// assert_eq!(i18n.t(Locale::ZhCn, TextKey::NotDecryptYet), "未解密");
    /// ```
    #[must_use]
    pub fn t(&self, locale: Locale, key: TextKey) -> &str {
        let legacy = key.legacy_key();
        if !legacy.is_empty()
            && let Some(val) = self
                .overrides
                .get(&locale)
                .and_then(|m| m.get(legacy))
                .or_else(|| bundled_locale_pack(locale).get(legacy))
        {
            return val.as_str();
        }
        let (en, zh) = key.en_zh();
        match locale {
            Locale::ZhCn => zh,
            Locale::ZhTw => zh_tw_fallback(key).unwrap_or(en),
            _ => en,
        }
    }

    /// Looks up a raw `_locales` key string by locale, falling back to `En`.
    #[must_use]
    pub fn t_raw(&self, locale: Locale, raw_key: &str) -> Option<&str> {
        self.overrides
            .get(&locale)
            .and_then(|m| m.get(raw_key))
            .or_else(|| bundled_locale_pack(locale).get(raw_key))
            .or_else(|| self.overrides.get(&Locale::En).and_then(|m| m.get(raw_key)))
            .or_else(|| bundled_locale_pack(Locale::En).get(raw_key))
            .map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_inverted_keys_stay_fixed_after_json_load() {
        let mut catalog = I18nCatalog::new();
        let legacy_zh = r#"{
            "NoteStationSECTIONtooltipKEYalign_left": {"message": "右对齐"},
            "NoteStationSECTIONtooltipKEYdecrypt": {"message": "加密"},
            "NoteStationOfflineSECTIONexportKEYnot_decrypt_yet": {"message": "未加密"},
            "customKEYhello": {"message": "你好"}
        }"#;
        let count = catalog.load_messages_json(Locale::ZhCn, legacy_zh).unwrap();
        assert_eq!(count, 4);
        assert_eq!(catalog.t(Locale::ZhCn, TextKey::AlignLeft), "左对齐");
        assert_eq!(catalog.t(Locale::ZhCn, TextKey::TooltipDecrypt), "解密");
        assert_eq!(catalog.t(Locale::ZhCn, TextKey::NotDecryptYet), "未解密");
        assert_eq!(catalog.t_raw(Locale::ZhCn, "customKEYhello"), Some("你好"));
    }

    #[test]
    fn bundled_21_locales_keep_zh_tw_distinct_from_zh_cn() {
        let catalog = I18nCatalog::new();
        assert_eq!(catalog.t(Locale::ZhTw, TextKey::AlignLeft), "靠左對齊");
        assert_eq!(catalog.t(Locale::ZhTw, TextKey::TooltipDecrypt), "解密");
        assert_ne!(
            catalog.t(Locale::ZhTw, TextKey::Settings),
            catalog.t(Locale::ZhCn, TextKey::Settings)
        );
        if catalog.t_raw(Locale::Ja, "NoteStationSECTIONcommonKEYsetting").is_some() {
            assert_eq!(catalog.t(Locale::Ja, TextKey::Settings), "設定");
        }
    }

    #[test]
    fn all_21_locales_round_trip_codes() {
        assert_eq!(Locale::all().len(), 21);
        for &loc in Locale::all() {
            assert_eq!(Locale::from_code(loc.code()), loc);
        }
    }

    #[test]
    fn default_locale_and_picker_order_prefer_zh_cn() {
        assert_eq!(Locale::default(), Locale::ZhCn);
        assert_eq!(Locale::all()[0], Locale::ZhCn);
        assert_eq!(Locale::from_code("en"), Locale::En);
        assert_eq!(Locale::from_code("unknown"), Locale::En);
    }
}
