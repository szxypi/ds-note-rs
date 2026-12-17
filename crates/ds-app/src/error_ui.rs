//! Human-readable classification for Synology API and transport sync errors.

use crate::i18n_ui::{UiLocale, UiLocaleExt};

/// Normalized, user-friendly sync error summary preserving raw technical details.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FriendlyError {
    pub badge: String,
    pub title: String,
    pub hint: String,
    pub raw_detail: String,
    pub auth_required: bool,
}

/// Converts raw Synology API / network errors into concise localized UI copy.
#[must_use]
pub fn classify_sync_error(raw: &str, locale: UiLocale) -> FriendlyError {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let code = extract_syno_code(&lower);

    if matches!(code, Some(105 | 106 | 119)) || lower.contains("session expired") {
        return FriendlyError {
            badge: locale.pick("Re-login", "会话过期").to_owned(),
            title: locale
                .pick("NAS session expired", "NAS 登录会话已过期")
                .to_owned(),
            hint: locale
                .pick(
                    "Please re-authenticate your Synology NAS account to continue syncing.",
                    "请重新验证 Synology NAS 账号以继续同步。",
                )
                .to_owned(),
            raw_detail: trimmed.to_owned(),
            auth_required: true,
        };
    }

    if let Some(c @ (101 | 102 | 103 | 104 | 114)) = code {
        return FriendlyError {
            badge: locale.pick("Sync Failed", "同步失败").to_owned(),
            title: if locale.is_cjk_zh() {
                format!("NAS 接口参数校验失败（代码 {c}）")
            } else {
                format!("NAS API parameter error (code {c})")
            },
            hint: locale
                .pick(
                    "The pending change was rejected by DSM due to incompatible parameters. Click Retry Now or inspect details.",
                    "本地待同步数据格式与服务端不兼容，点击「立即重试」或查看详情排查。",
                )
                .to_owned(),
            raw_detail: trimmed.to_owned(),
            auth_required: false,
        };
    }

    if matches!(code, Some(402 | 1025))
        || lower.contains("permission")
        || lower.contains("privilege")
    {
        return FriendlyError {
            badge: locale.pick("Permission", "权限不足").to_owned(),
            title: locale
                .pick("Insufficient NAS permissions", "当前账号缺少操作权限")
                .to_owned(),
            hint: locale
                .pick(
                    "This note or notebook may be read-only shared, or lacks Note Station privilege.",
                    "该笔记或笔记本可能为只读共享，或账号缺少 Note Station 权限。",
                )
                .to_owned(),
            raw_detail: trimmed.to_owned(),
            auth_required: false,
        };
    }

    if matches!(code, Some(1003 | 1024 | 1048)) || lower.contains("not exist") {
        return FriendlyError {
            badge: locale.pick("Missing Target", "对象不存在").to_owned(),
            title: locale
                .pick(
                    "Target note or notebook not found on NAS",
                    "云端目标笔记或笔记本不存在",
                )
                .to_owned(),
            hint: locale
                .pick(
                    "The item may have been deleted on your NAS. Retry syncing to refresh.",
                    "该条目可能已在 NAS 端被删除，请重试同步以刷新目录。",
                )
                .to_owned(),
            raw_detail: trimmed.to_owned(),
            auth_required: false,
        };
    }

    if code == Some(1064) || lower.contains("conflict") {
        return FriendlyError {
            badge: locale.pick("Conflict", "版本冲突").to_owned(),
            title: locale
                .pick("Remote version conflict detected", "检测到云端版本冲突")
                .to_owned(),
            hint: locale
                .pick(
                    "The note was modified on another device. Choose which version to keep.",
                    "云端笔记已被其他设备修改，请在冲突窗口中选择保留版本。",
                )
                .to_owned(),
            raw_detail: trimmed.to_owned(),
            auth_required: false,
        };
    }

    if lower.contains("tls") || lower.contains("certificate") || lower.contains("untrusted") {
        return FriendlyError {
            badge: locale.pick("TLS Error", "证书异常").to_owned(),
            title: locale
                .pick("HTTPS certificate verification failed", "HTTPS 证书校验未通过")
                .to_owned(),
            hint: locale
                .pick(
                    "Open NAS Account to trust the self-signed certificate or verify HTTPS settings.",
                    "请打开「NAS 账号」信任自签名证书或检查 HTTPS 设置。",
                )
                .to_owned(),
            raw_detail: trimmed.to_owned(),
            auth_required: false,
        };
    }

    if lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("dns")
        || lower.contains("connect")
        || lower.contains("network")
        || lower.contains("hyper")
        || lower.contains("reqwest")
        || lower.contains("reset")
        || lower.contains("refused")
        || lower.contains("unreachable")
        || lower.contains("broken pipe")
        || lower.contains("unexpected eof")
        || lower.contains("http 502")
        || lower.contains("http 503")
        || lower.contains("http 504")
    {
        return FriendlyError {
            badge: locale.pick("Network Error", "网络异常").to_owned(),
            title: locale
                .pick("Unable to reach Synology NAS", "无法连接到 Synology NAS")
                .to_owned(),
            hint: locale
                .pick(
                    "Your changes are saved locally and will sync automatically once the NAS is reachable again. Check NAS status, network, port, or QuickConnect settings.",
                    "您的修改已安全保存在本地，网络恢复后将自动同步。请检查 NAS 是否在线、网络连接及端口/QuickConnect 配置。",
                )
                .to_owned(),
            raw_detail: trimmed.to_owned(),
            auth_required: false,
        };
    }

    FriendlyError {
        badge: locale.pick("Sync Error", "同步失败").to_owned(),
        title: locale
            .pick("Sync encountered an error", "同步遇到异常")
            .to_owned(),
        hint: locale
            .pick(
                "Inspect the technical error below or click Retry Sync.",
                "可查看下方技术错误信息，或点击「立即重试」。",
            )
            .to_owned(),
        raw_detail: trimmed.to_owned(),
        auth_required: false,
    }
}

fn extract_syno_code(lower: &str) -> Option<u32> {
    let idx = lower.find("code ")?;
    let digits: String = lower[idx + 5..]
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

fn is_cjk_char(c: char) -> bool {
    ('\u{4E00}'..='\u{9FFF}').contains(&c)
}

fn localize_auth_code(code: u32, locale: UiLocale) -> Option<&'static str> {
    match code {
        400 => Some(locale.pick(
            "Invalid username or password (code 400).",
            "账号或密码错误（错误码 400），请核对用户名和密码。",
        )),
        401 => Some(locale.pick(
            "Account disabled or guest restricted (code 401).",
            "账号已停用或无权限（错误码 401）。",
        )),
        403 => Some(locale.pick(
            "2-Factor OTP verification required (code 403).",
            "需要两步验证动态口令（错误码 403）。",
        )),
        404 => Some(locale.pick(
            "Invalid 2-Factor OTP code (code 404).",
            "动态口令错误（错误码 404）。",
        )),
        407 => Some(locale.pick(
            "Too many failed attempts; IP temporarily blocked by NAS (code 407).",
            "登录失败次数过多，IP 已被 NAS 自动封锁（错误码 407）。",
        )),
        409 | 410 => Some(locale.pick(
            "DSM account password expired; update it in DSM first.",
            "账号密码已过期，请先在 DSM 网页端修改密码。",
        )),
        411 => Some(locale.pick(
            "DSM account is locked (code 411).",
            "DSM 账号已被锁定（错误码 411）。",
        )),
        _ => None,
    }
}

/// Converts raw internal/SDK/I/O errors into user-facing localized UI copy,
/// keeping Simplified Chinese primary under Chinese locales without leaking raw English.
#[must_use]
pub fn localize_error_message(raw: &str, locale: UiLocale) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return locale.pick("Operation failed", "操作失败").to_owned();
    }
    if locale.is_cjk_zh() && trimmed.chars().any(is_cjk_char) {
        return trimmed.to_owned();
    }

    let lower = trimmed.to_ascii_lowercase();

    if lower.contains("passphrase cannot be empty") {
        return locale
            .pick("Passphrase cannot be empty", "密码不能为空")
            .to_owned();
    }
    if lower.contains("decryption failed or wrong passphrase") {
        return locale
            .pick(
                "Incorrect passphrase or decryption failed (check keyboard layout / Caps Lock)",
                "密码错误或解密失败（请检查输入法、大小写或点击「显示」核对）",
            )
            .to_owned();
    }
    if lower.contains("incorrect passphrase") {
        return locale
            .pick("Incorrect passphrase", "密码错误")
            .to_owned();
    }
    if lower.contains("note content is not valid encrypted ciphertext") {
        return locale
            .pick(
                "Note content is not valid encrypted ciphertext",
                "笔记内容不是有效的加密密文",
            )
            .to_owned();
    }
    if lower.contains("invalid ciphertext format")
        || lower.contains("base64 decode")
        || lower.contains("salted__")
        || lower.contains("aes block multiple")
    {
        return locale
            .pick("Invalid encrypted note format", "加密笔记密文格式无效")
            .to_owned();
    }
    if lower.contains("cipher error") || lower.contains("pkcs7") {
        return locale
            .pick("Encryption/decryption internal error", "加解密内部错误")
            .to_owned();
    }

    if lower.contains("encrypted") && lower.contains("passphrase") {
        return locale
            .pick(
                "Encrypted note requires a passphrase",
                "加密笔记需要提供密码",
            )
            .to_owned();
    }
    if lower.contains("7z")
        || lower.contains("invalid zip")
        || lower.contains("not a valid nsx")
        || lower.contains("missing config.json")
        || lower.contains("zip error")
    {
        return locale
            .pick(
                "Invalid or unsupported NSX/ZIP archive",
                "NSX/ZIP 文件格式无效或不受支持",
            )
            .to_owned();
    }
    if (lower.contains("legacy") || lower.contains("notestation"))
        && (lower.contains("not found") || lower.contains("no such file"))
    {
        return locale
            .pick(
                "Legacy Note Station database not found in selected folder",
                "所选目录中未找到旧版 Note Station 数据库",
            )
            .to_owned();
    }

    if lower.contains("permission denied")
        || lower.contains("access is denied")
        || lower.contains("os error 5")
        || lower.contains("os error 13")
    {
        return locale
            .pick(
                "Permission denied accessing file or folder",
                "没有访问该文件或目录的权限",
            )
            .to_owned();
    }
    if lower.contains("no such file")
        || lower.contains("cannot find the file")
        || lower.contains("cannot find the path")
        || lower.contains("os error 2")
        || lower.contains("os error 3")
        || lower.contains("not found")
    {
        return locale
            .pick("Target file or record was not found", "未找到目标文件或记录")
            .to_owned();
    }
    if lower.contains("no space left")
        || lower.contains("disk full")
        || lower.contains("os error 28")
        || lower.contains("os error 112")
    {
        return locale
            .pick("Insufficient disk space", "磁盘空间不足")
            .to_owned();
    }
    if lower.contains("database is locked")
        || lower.contains("sqlite")
        || lower.contains("storage")
    {
        return locale
            .pick("Local database read/write failed", "本地数据库读写失败")
            .to_owned();
    }
    if lower.contains("revision conflict") || lower.contains("optimistic lock") {
        return locale
            .pick("Note version conflict detected", "检测到笔记版本冲突")
            .to_owned();
    }

    if lower.contains("quickconnect") {
        return locale
            .pick(
                "Failed to resolve QuickConnect ID",
                "QuickConnect ID 解析失败，请检查网络或改用直连地址",
            )
            .to_owned();
    }
    if let Some(msg) = extract_syno_code(&lower).and_then(|c| localize_auth_code(c, locale)) {
        return msg.to_owned();
    }

    let fe = classify_sync_error(trimmed, locale);
    let generic_title = locale.pick("Sync encountered an error", "同步遇到异常");
    if fe.title != generic_title {
        return fe.title;
    }

    if locale.is_cjk_zh() {
        "操作失败，请重试或查看详情".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Formats an error message prefixed by a localized action label when a specific reason is known.
#[must_use]
pub fn localize_error_with_context(
    en_action: &str,
    zh_action: &str,
    raw: &str,
    locale: UiLocale,
) -> String {
    let reason = localize_error_message(raw, locale);
    if locale.is_cjk_zh() {
        if reason == "操作失败，请重试或查看详情" || reason == "操作失败" {
            zh_action.to_owned()
        } else {
            format!("{zh_action}：{reason}")
        }
    } else if reason.is_empty() || reason == "Operation failed" {
        en_action.to_owned()
    } else {
        format!("{en_action}: {reason}")
    }
}

#[cfg(test)]
mod tests {
    use super::{classify_sync_error, localize_error_message, localize_error_with_context};
    use crate::i18n_ui::UiLocale;

    #[test]
    fn classifies_synology_and_network_errors() {
        let e114 = classify_sync_error(
            r#"synology API error (SYNO.NoteStation.Todo code 114): {"synodrive":0}"#,
            UiLocale::ZhCn,
        );
        assert_eq!(e114.badge, "同步失败");
        assert!(e114.title.contains("114"));
        assert!(!e114.auth_required);

        let e105 = classify_sync_error("SYNO.API.Auth code 105: session expired", UiLocale::ZhCn);
        assert!(e105.auth_required);
        assert_eq!(e105.badge, "会话过期");

        let e1025 = classify_sync_error("SYNO.NoteStation.Note code 1025", UiLocale::En);
        assert_eq!(e1025.badge, "Permission");

        let e1048 = classify_sync_error("code 1048 parent missing", UiLocale::ZhCn);
        assert_eq!(e1048.badge, "对象不存在");

        let net = classify_sync_error("reqwest error: connection timed out", UiLocale::ZhCn);
        assert_eq!(net.badge, "网络异常");

        let fb = classify_sync_error("unexpected storage failure", UiLocale::En);
        assert_eq!(fb.badge, "Sync Error");
    }

    #[test]
    fn localizes_crypto_errors_in_zh_and_en() {
        assert_eq!(
            localize_error_message("Passphrase cannot be empty", UiLocale::ZhCn),
            "密码不能为空"
        );
        assert_eq!(
            localize_error_message("Passphrase cannot be empty", UiLocale::En),
            "Passphrase cannot be empty"
        );
        assert_eq!(
            localize_error_message("decryption failed or wrong passphrase", UiLocale::ZhCn),
            "密码错误或解密失败（请检查输入法、大小写或点击「显示」核对）"
        );
        assert!(
            localize_error_message("decryption failed or wrong passphrase", UiLocale::En)
                .contains("Incorrect passphrase")
        );
        assert_eq!(
            localize_error_message("Incorrect passphrase", UiLocale::ZhCn),
            "密码错误"
        );
        assert_eq!(
            localize_error_message(
                "Note content is not valid encrypted ciphertext",
                UiLocale::ZhCn
            ),
            "笔记内容不是有效的加密密文"
        );
    }

    #[test]
    fn localizes_io_nsx_auth_and_unknown_errors_cleanly() {
        assert_eq!(
            localize_error_message("Permission denied (os error 13)", UiLocale::ZhCn),
            "没有访问该文件或目录的权限"
        );
        assert_eq!(
            localize_error_message("invalid zip archive: missing config.json", UiLocale::ZhCn),
            "NSX/ZIP 文件格式无效或不受支持"
        );
        assert_eq!(
            localize_error_message("QuickConnect relay unreachable", UiLocale::ZhCn),
            "QuickConnect ID 解析失败，请检查网络或改用直连地址"
        );
        assert_eq!(
            localize_error_message("SYNO.API.Auth code 400", UiLocale::ZhCn),
            "账号或密码错误（错误码 400），请核对用户名和密码。"
        );
        assert_eq!(
            localize_error_message("SYNO.API.Auth code 400", UiLocale::En),
            "Invalid username or password (code 400)."
        );

        let unknown_zh = localize_error_message("totally unknown english panic", UiLocale::ZhCn);
        assert_eq!(unknown_zh, "操作失败，请重试或查看详情");
        assert!(!unknown_zh.is_ascii());

        assert_eq!(
            localize_error_message("已经翻译好的中文报错", UiLocale::ZhCn),
            "已经翻译好的中文报错"
        );
    }

    #[test]
    fn localizes_error_with_context_for_specific_and_fallback_reasons() {
        assert_eq!(
            localize_error_with_context(
                "Failed to save attachment",
                "保存附件失败",
                "Permission denied (os error 5)",
                UiLocale::ZhCn
            ),
            "保存附件失败：没有访问该文件或目录的权限"
        );
        assert_eq!(
            localize_error_with_context(
                "Failed to open link",
                "打开链接失败",
                "unrecognized internal spawn status",
                UiLocale::ZhCn
            ),
            "打开链接失败"
        );
        assert_eq!(
            localize_error_with_context(
                "Failed to open link",
                "打开链接失败",
                "No such file or directory",
                UiLocale::En
            ),
            "Failed to open link: Target file or record was not found"
        );
    }
}
