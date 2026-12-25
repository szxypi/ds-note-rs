//! Webpage fetching, main-content extraction, and AI-powered note organization.
//!
//! Supports single or batch URL parsing, pure-Rust HTML boilerplate pruning and
//! Markdown conversion via `ds-core`, structured AI summarization/tagging, and
//! privacy-aware automatic notebook assignment.

use crate::config::{ensure_content_not_encrypted, validate_endpoint_url};
use crate::error::AiError;
use crate::language::{AI_SUMMARY_MARKER, AiTaskContext, localized_summary_heading};
use crate::provider::{AiClient, ChatMessage, ChatRequest};
use crate::tasks::extract_json_value;
use ds_core::export::html_to_markdown;
use ds_core::html::{HtmlDocument, HtmlElement, HtmlNode, parse_html};
use ds_core::html_plain::html_to_plain_text;
use ds_core::html_sanitize::sanitize_html_doc;
use ds_core::i18n::Locale;
use ds_types::{AiSettings, ObjectId};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::time::Duration;
use url::{Host, Url};

/// Maximum response body downloaded per webpage (4 MiB).
pub const MAX_WEB_FETCH_BYTES: usize = 4 * 1024 * 1024;
/// Maximum extracted Markdown characters kept before truncation.
pub const MAX_WEB_CONTENT_CHARS: usize = 28_000;
/// Default request timeout for fetching webpages.
pub const DEFAULT_WEB_FETCH_TIMEOUT_SECS: u64 = 20;
/// Default maximum HTTP redirects followed per webpage.
pub const DEFAULT_WEB_MAX_REDIRECTS: usize = 5;

const USER_AGENT: &str = "ds-note-rs/0.3 (+https://github.com/scottio/ds-note-rs)";

/// Result of parsing single or batch URLs from arbitrary user input text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedWebUrls {
    /// Validated, normalized, deduplicated `http`/`https` URLs in input order.
    pub urls: Vec<String>,
    /// Tokens that looked like URLs or non-empty lines but failed validation.
    pub invalid: Vec<String>,
    /// Number of duplicate URLs removed after normalization.
    pub duplicates_removed: usize,
}

/// Configuration for fetching webpages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebFetchConfig {
    /// Per-request timeout.
    pub timeout: Duration,
    /// Maximum downloaded body bytes.
    pub max_bytes: usize,
    /// Maximum HTTP redirects to follow.
    pub max_redirects: usize,
}

impl Default for WebFetchConfig {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(DEFAULT_WEB_FETCH_TIMEOUT_SECS),
            max_bytes: MAX_WEB_FETCH_BYTES,
            max_redirects: DEFAULT_WEB_MAX_REDIRECTS,
        }
    }
}

/// Extracted webpage metadata and Markdown body ready for note creation or AI organization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractedWebPage {
    /// Original URL requested by the user.
    pub requested_url: String,
    /// Final URL after HTTP redirects.
    pub final_url: String,
    /// Extracted page title (Open Graph, `<title>`, first `<h1>`, or URL fallback).
    pub title: String,
    /// Optional site name (`og:site_name` or host).
    pub site_name: Option<String>,
    /// Optional author metadata.
    pub author: Option<String>,
    /// Optional publication date string.
    pub published_at: Option<String>,
    /// Optional meta description / excerpt.
    pub description: Option<String>,
    /// Extracted main content formatted as clean Markdown.
    pub markdown: String,
    /// Normalized response MIME type if provided.
    pub content_type: Option<String>,
    /// `true` when the extracted body exceeded [`MAX_WEB_CONTENT_CHARS`] and was truncated.
    pub truncated: bool,
}

/// Destination mode when organizing a webpage into a notebook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WebOrganizeDestination {
    /// Always save into the specified notebook ID.
    Fixed(ObjectId),
    /// Let AI pick the best matching existing notebook (with fallback to default writable notebook).
    AutoAssign,
}

/// Options controlling webpage organization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebOrganizeOptions {
    /// Fixed destination notebook or AI auto-assignment.
    pub destination: WebOrganizeDestination,
    /// Whether to generate and prepend a summary + key points callout.
    pub include_summary: bool,
    /// Whether to suggest/apply tags from existing catalog and new proposals.
    pub auto_tag: bool,
    /// Optional extra user instruction for AI organization.
    pub custom_instruction: Option<String>,
    /// When `false`, skips the LLM call and formats the extracted webpage directly.
    pub use_ai: bool,
}

impl Default for WebOrganizeOptions {
    fn default() -> Self {
        Self {
            destination: WebOrganizeDestination::AutoAssign,
            include_summary: true,
            auto_tag: true,
            custom_instruction: None,
            use_ai: true,
        }
    }
}

/// Organized webpage ready to be saved as a `ds_types::Note`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiOrganizedWebNote {
    /// Final canonical source URL stored in `Note::source_url`.
    pub source_url: String,
    /// Final single-line note title.
    pub title: String,
    /// Optional TL;DR summary paragraph.
    pub summary: String,
    /// Optional key takeaway bullets.
    pub key_points: Vec<String>,
    /// Clean structured Markdown body (excluding summary callout and source header).
    pub markdown: String,
    /// Matched tags from the user's existing tag catalog.
    pub existing_tags: Vec<String>,
    /// Newly proposed tags.
    pub new_tags: Vec<String>,
    /// Validated destination notebook ID suggested by AI (or fixed ID).
    pub suggested_notebook_id: Option<ObjectId>,
    /// Display title of `suggested_notebook_id`.
    pub suggested_notebook_title: Option<String>,
    /// Short explanation of why the notebook/tags were chosen.
    pub rationale: String,
    /// `true` when AI produced this result; `false` for extraction-only fallback.
    pub ai_used: bool,
    /// `true` when either the fetched webpage or LLM output was truncated.
    pub truncated: bool,
    /// Optional site name metadata.
    pub site_name: Option<String>,
    /// Optional author metadata.
    pub author: Option<String>,
    /// Optional publication date metadata.
    pub published_at: Option<String>,
}

/// Validates a single webpage URL for fetching (`http`/`https`, host required, no credentials).
///
/// # Errors
/// Returns [`AiError::InvalidInput`] if the URL is empty, malformed, uses a non-HTTP(S) scheme,
/// embeds credentials, or points to a cloud link-local metadata address.
pub fn validate_web_url(raw: &str) -> Result<Url, AiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AiError::InvalidInput("URL must not be empty".to_owned()));
    }
    let parsed = Url::parse(trimmed)
        .map_err(|e| AiError::InvalidInput(format!("invalid URL '{}': {e}", redact_url_userinfo(trimmed))))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(AiError::InvalidInput(format!(
            "unsupported URL scheme '{}': expected http or https",
            parsed.scheme()
        )));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(AiError::InvalidInput(
            "URL must not embed credentials".to_owned(),
        ));
    }
    let Some(host) = parsed.host() else {
        return Err(AiError::InvalidInput("URL must include a host".to_owned()));
    };
    if is_blocked_metadata_host(&host) {
        return Err(AiError::InvalidInput(format!(
            "blocked link-local metadata host in URL '{trimmed}'"
        )));
    }
    Ok(parsed)
}

fn is_blocked_metadata_host(host: &Host<&str>) -> bool {
    match host {
        Host::Ipv4(ip) => ip.is_link_local() || ip.is_unspecified(),
        Host::Ipv6(ip) => {
            ip.is_unspecified()
                || (ip.segments()[0] & 0xffc0) == 0xfe80
                || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_link_local() || v4.is_unspecified())
        }
        Host::Domain(domain) => {
            let lower = domain.trim_end_matches('.').to_ascii_lowercase();
            lower == "metadata.google.internal" || lower == "metadata.goog"
        }
    }
}

fn is_blocked_link_local_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => v4.is_link_local() || v4.is_unspecified(),
        std::net::IpAddr::V6(v6) => {
            v6.is_unspecified()
                || (v6.segments()[0] & 0xffc0) == 0xfe80
                || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_link_local() || v4.is_unspecified())
        }
    }
}

/// Filters DNS-resolved addresses down to those allowed for webpage fetching.
fn filter_safe_dns_addrs(addrs: Vec<std::net::SocketAddr>) -> Vec<std::net::SocketAddr> {
    addrs
        .into_iter()
        .filter(|addr| !is_blocked_link_local_ip(addr.ip()))
        .collect()
}

/// Resolves hostnames at connect time (including every redirect hop) and drops link-local or
/// unspecified addresses so DNS names cannot bypass the metadata/link-local blocklist.
struct WebClipDnsResolver;

impl reqwest::dns::Resolve for WebClipDnsResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let query = if host.contains(':') {
                format!("[{host}]:0")
            } else {
                format!("{host}:0")
            };
            let addrs = tokio::net::lookup_host(query).await?;
            let safe = filter_safe_dns_addrs(addrs.collect());
            if safe.is_empty() {
                return Err("hostname resolved only to blocked link-local or unspecified addresses".into());
            }
            Ok(Box::new(safe.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

fn redact_url_userinfo(raw: &str) -> String {
    let s = raw.trim();
    if let Ok(mut url) = Url::parse(s) {
        if !url.username().is_empty() || url.password().is_some() {
            let _ = url.set_username("");
            let _ = url.set_password(None);
            return url.to_string();
        }
        return s.to_owned();
    }
    // Malformed URL: a non-empty password needs '@' to precede the host. Redact everything between
    // the scheme's '://' and the last '@' so reserved characters in the password cannot hide '@'.
    let Some(scheme_end) = s.find("://") else {
        return s.to_owned();
    };
    let authority_start = scheme_end + 3;
    if let Some(at_rel) = s.get(authority_start..).and_then(|rest| rest.rfind('@')) {
        let at_abs = authority_start + at_rel;
        return format!("{}***@{}", &s[..authority_start], &s[at_abs + 1..]);
    }
    s.to_owned()
}

fn strip_surrounding_url_punctuation(token: &str) -> &str {
    let mut s = token.trim();
    let leading = ['<', '(', '[', '{', '"', '\'', '“', '‘', '「', '『', '《', '（', '【'];
    loop {
        let before = s;
        s = s.trim_start_matches(leading);
        let open_paren = s.bytes().filter(|b| *b == b'(').count();
        let mut close_paren = s.bytes().filter(|b| *b == b')').count();
        let open_bracket = s.bytes().filter(|b| *b == b'[').count();
        let mut close_bracket = s.bytes().filter(|b| *b == b']').count();
        while let Some(last) = s.chars().next_back() {
            let drop = match last {
                ')' => {
                    let yes = close_paren > open_paren;
                    if yes {
                        close_paren -= 1;
                    }
                    yes
                }
                ']' => {
                    let yes = close_bracket > open_bracket;
                    if yes {
                        close_bracket -= 1;
                    }
                    yes
                }
                '>' | '}' | '"' | '\'' | '”' | '’' | '」' | '』' | '》' | '）' | '】' | ',' | ';' | '.'
                | ':' | '!' | '?' | '，' | '；' | '。' | '、' | '！' | '？' | '：' => true,
                _ => false,
            };
            if !drop {
                break;
            }
            s = &s[..s.len() - last.len_utf8()];
        }
        if s == before {
            break;
        }
    }
    s
}

/// Parses one or many `http`/`https` URLs from raw text.
///
/// Handles single URLs, newline/comma/semicolon-separated batches, and URLs embedded inside
/// shared prose. Preserves order and deduplicates normalized URLs.
#[must_use]
pub fn parse_web_urls(input: &str) -> ParsedWebUrls {
    let mut urls = Vec::new();
    let mut invalid = Vec::new();
    let mut seen = HashSet::new();
    let mut duplicates_removed = 0usize;

    for line in input.lines() {
        let trimmed_line = line.trim();
        if trimmed_line.is_empty() || trimmed_line.starts_with('#') {
            continue;
        }

        let mut found_in_line = false;
        let mut cursor = 0usize;
        while let Some(rel) = find_next_scheme(&trimmed_line[cursor..]) {
            found_in_line = true;
            let start = cursor + rel;
            let rest = &trimmed_line[start..];
            let end = rest
                .find(|c: char| {
                    c.is_whitespace()
                        || matches!(
                            c,
                            ',' | ';'
                                | '<'
                                | '>'
                                | '"'
                                | '\''
                                | '，'
                                | '；'
                                | '、'
                                | '。'
                                | '！'
                                | '？'
                                | '：'
                                | '”'
                                | '’'
                                | '「'
                                | '」'
                                | '『'
                                | '』'
                                | '《'
                                | '》'
                                | '（'
                                | '）'
                                | '【'
                                | '】'
                        )
                })
                .unwrap_or(rest.len());
            let raw_candidate = &rest[..end];
            let candidate = strip_surrounding_url_punctuation(raw_candidate);
            if !candidate.is_empty() {
                match validate_web_url(candidate) {
                    Ok(parsed) => {
                        let normalized = parsed.to_string();
                        if seen.insert(normalized.clone()) {
                            urls.push(normalized);
                        } else {
                            duplicates_removed += 1;
                        }
                    }
                    Err(_) => {
                        invalid.push(redact_url_userinfo(candidate));
                    }
                }
            }
            cursor = start + end.max(1);
        }

        if !found_in_line {
            // Check comma/semicolon-separated bare tokens (e.g. `example.com` or `ftp://x`).
            for part in trimmed_line.split([',', ';', '，', '；']) {
                let token = strip_surrounding_url_punctuation(part);
                if token.is_empty() {
                    continue;
                }
                if token.contains("://") {
                    invalid.push(redact_url_userinfo(token));
                } else if looks_like_bare_url(token) {
                    let candidate = format!("https://{token}");
                    match validate_web_url(&candidate) {
                        Ok(parsed) => {
                            let normalized = parsed.to_string();
                            if seen.insert(normalized.clone()) {
                                urls.push(normalized);
                            } else {
                                duplicates_removed += 1;
                            }
                        }
                        Err(_) => invalid.push(redact_url_userinfo(token)),
                    }
                } else {
                    invalid.push(redact_url_userinfo(token));
                }
            }
        }
    }

    ParsedWebUrls {
        urls,
        invalid,
        duplicates_removed,
    }
}

fn find_next_scheme(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i + 7 <= bytes.len() {
        let rest = &bytes[i..];
        if (rest.len() >= 8 && rest[..8].eq_ignore_ascii_case(b"https://"))
            || rest[..7].eq_ignore_ascii_case(b"http://")
        {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn looks_like_bare_url(token: &str) -> bool {
    if token.chars().any(char::is_whitespace) || !token.contains('.') {
        return false;
    }
    let host_part = token
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    if host_part.is_empty() || host_part.starts_with('.') || host_part.ends_with('.') {
        return false;
    }
    let Some((_, tld)) = host_part.rsplit_once('.') else {
        return false;
    };
    !tld.is_empty()
        && tld.len() >= 2
        && tld.bytes().all(|b| b.is_ascii_alphanumeric())
        && host_part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'))
}

/// Builds a reusable HTTP client configured for webpage clipping.
///
/// Re-validates every HTTP redirect target against [`validate_web_url`]. Connects directly without
/// system proxies so link-local DNS filtering always applies to the destination itself.
///
/// # Errors
/// Returns [`AiError::InvalidConfig`] if `reqwest::Client` construction fails.
pub fn build_web_http_client(config: &WebFetchConfig) -> Result<reqwest::Client, AiError> {
    let max_redirects = config.max_redirects;
    let redirect_policy = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() > max_redirects {
            return attempt.error("too many redirects");
        }
        if let Err(err) = validate_web_url(attempt.url().as_str()) {
            return attempt.error(err.to_string());
        }
        attempt.follow()
    });
    reqwest::Client::builder()
        .timeout(config.timeout)
        .redirect(redirect_policy)
        .dns_resolver(std::sync::Arc::new(WebClipDnsResolver))
        .no_proxy()
        .user_agent(USER_AGENT)
        .build()
        .map_err(|e| AiError::InvalidConfig(format!("failed to build web HTTP client: {e}")))
}

/// Fetches a webpage and extracts its title, metadata, and clean Markdown body.
///
/// # Errors
/// Returns [`AiError::InvalidInput`] for invalid URLs or unsupported content types,
/// or [`AiError::Http`] on transport / HTTP status failures.
pub async fn fetch_webpage(
    raw_url: &str,
    config: &WebFetchConfig,
) -> Result<ExtractedWebPage, AiError> {
    let client = build_web_http_client(config)?;
    fetch_webpage_with_client(&client, raw_url, config).await
}

/// Fetches a webpage using an existing `reqwest::Client` and extracts clean Markdown content.
///
/// # Errors
/// Returns [`AiError::InvalidInput`] or [`AiError::Http`].
pub async fn fetch_webpage_with_client(
    client: &reqwest::Client,
    raw_url: &str,
    config: &WebFetchConfig,
) -> Result<ExtractedWebPage, AiError> {
    let parsed = validate_web_url(raw_url)?;
    let requested_url = parsed.to_string();

    let mut resp = client
        .get(parsed)
        .header(
            reqwest::header::ACCEPT,
            "text/html,application/xhtml+xml,text/plain;q=0.9,text/markdown;q=0.9,*/*;q=0.2",
        )
        .header(reqwest::header::ACCEPT_ENCODING, "identity")
        .send()
        .await
        .map_err(|e| AiError::Http {
            status: e.status().map(|s| s.as_u16()),
            message: format!("failed to fetch '{requested_url}': {e}"),
        })?;

    let status = resp.status();
    let final_url = resp.url().to_string();
    if !status.is_success() {
        return Err(AiError::Http {
            status: Some(status.as_u16()),
            message: format!("HTTP {status} fetching '{final_url}'"),
        });
    }

    if let Some(enc) = resp
        .headers()
        .get(reqwest::header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
    {
        let enc = enc.trim();
        if !enc.is_empty() && !enc.eq_ignore_ascii_case("identity") {
            return Err(AiError::Http {
                status: Some(status.as_u16()),
                message: format!("unsupported Content-Encoding '{enc}' at '{final_url}'"),
            });
        }
    }

    let content_type_header = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);

    let content_type = content_type_header
        .as_deref()
        .map(|s| s.split(';').next().unwrap_or(s).trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    if let Some(ct) = content_type.as_deref()
        && !is_supported_content_type(ct)
    {
        return Err(AiError::InvalidInput(format!(
            "unsupported content-type '{ct}' at '{final_url}'"
        )));
    }

    let mut buf = Vec::new();
    let mut size_truncated = false;
    while let Some(chunk) = resp.chunk().await.map_err(|e| AiError::Http {
        status: Some(status.as_u16()),
        message: format!("failed reading response body from '{final_url}': {e}"),
    })? {
        let remaining = config.max_bytes.saturating_sub(buf.len());
        if chunk.len() > remaining {
            buf.extend_from_slice(&chunk[..remaining]);
            size_truncated = true;
            break;
        }
        buf.extend_from_slice(&chunk);
    }

    let raw_body = decode_web_body(&buf, content_type_header.as_deref());
    let mut page = extract_webpage_content(&final_url, content_type.as_deref(), &raw_body);
    page.requested_url = requested_url;
    page.truncated |= size_truncated;
    Ok(page)
}

fn is_supported_content_type(ct: &str) -> bool {
    matches!(
        ct,
        "text/html"
            | "application/xhtml+xml"
            | "text/plain"
            | "text/markdown"
            | "text/x-markdown"
            | "application/xml"
            | "text/xml"
    ) || ct.starts_with("text/")
}

fn charset_from_content_type(content_type: &str) -> Option<String> {
    for part in content_type.split(';').skip(1) {
        let trimmed = part.trim();
        if let Some(key) = trimmed.get(..7)
            && key.eq_ignore_ascii_case("charset")
            && let Some(after_key) = trimmed.get(7..)
            && let Some(val) = after_key.trim_start().strip_prefix('=')
        {
            let label = val.trim().trim_matches(['"', '\'']).trim();
            if !label.is_empty() {
                return Some(label.to_owned());
            }
        }
    }
    None
}

fn meta_charset_label(buf: &[u8]) -> Option<String> {
    let head = &buf[..buf.len().min(2048)];
    let lower: String = head
        .iter()
        .map(|b| if b.is_ascii() { (*b as char).to_ascii_lowercase() } else { '.' })
        .collect();
    let bytes = lower.as_bytes();
    let mut pos = 0usize;
    while pos < bytes.len() {
        let rel = lower.get(pos..)?.find("charset")?;
        let mut after = pos + rel + 7;
        while after < bytes.len() && bytes[after].is_ascii_whitespace() {
            after += 1;
        }
        if bytes.get(after) == Some(&b'=') {
            after += 1;
            while after < bytes.len() && bytes[after].is_ascii_whitespace() {
                after += 1;
            }
            match bytes.get(after) {
                Some(&q @ (b'"' | b'\'')) => {
                    after += 1;
                    let end = bytes.get(after..)?.iter().position(|b| *b == q)?;
                    let label = lower.get(after..after + end)?.trim();
                    return (!label.is_empty()).then(|| label.to_owned());
                }
                Some(_) => {
                    let start = after;
                    while after < bytes.len()
                        && !bytes[after].is_ascii_whitespace()
                        && !matches!(bytes[after], b';' | b'>' | b'/' | b'"' | b'\'')
                    {
                        after += 1;
                    }
                    if after > start {
                        let label = lower.get(start..after)?.trim();
                        if !label.is_empty() {
                            return Some(label.to_owned());
                        }
                    }
                }
                None => return None,
            }
        }
        pos += rel + 7;
    }
    None
}

fn decode_web_body(buf: &[u8], content_type: Option<&str>) -> String {
    use encoding_rs::{Encoding, UTF_16BE, UTF_16LE, UTF_8};

    let bom_enc: Option<&'static Encoding> = if buf.starts_with(&[0xEF, 0xBB, 0xBF]) {
        Some(UTF_8)
    } else if buf.starts_with(&[0xFF, 0xFE]) {
        Some(UTF_16LE)
    } else if buf.starts_with(&[0xFE, 0xFF]) {
        Some(UTF_16BE)
    } else {
        None
    };
    if let Some(enc) = bom_enc {
        return enc.decode(buf).0.into_owned();
    }

    let http_label = content_type.and_then(charset_from_content_type);
    let meta_label = http_label.is_none().then(|| meta_charset_label(buf)).flatten();
    let label = http_label.as_deref().or(meta_label.as_deref()).unwrap_or("utf-8");
    let enc = Encoding::for_label(label.as_bytes()).unwrap_or(UTF_8);
    enc.decode(buf).0.into_owned()
}

/// Extracts metadata and main-article Markdown from raw HTML, plain text, or Markdown body.
#[must_use]
pub fn extract_webpage_content(
    final_url: &str,
    content_type: Option<&str>,
    raw_body: &str,
) -> ExtractedWebPage {
    let ct_lower = content_type.map(|s| s.trim().to_ascii_lowercase());
    let looks_plain_or_md = matches!(
        ct_lower.as_deref(),
        Some("text/plain" | "text/markdown" | "text/x-markdown")
    );
    let parsed_base = Url::parse(final_url).ok();
    let fallback_site = parsed_base
        .as_ref()
        .and_then(|u| u.host_str())
        .map(ToOwned::to_owned);

    if looks_plain_or_md || (!looks_like_html(raw_body) && ct_lower.as_deref() != Some("text/html")) {
        let normalized = raw_body.replace("\r\n", "\n").trim().to_owned();
        let title = normalized
            .lines()
            .find_map(|line| {
                let t = line.trim();
                t.strip_prefix("# ")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
            })
            .unwrap_or_else(|| fallback_title_from_url(final_url));
        let (markdown, truncated) = truncate_chars_flag(&normalized, MAX_WEB_CONTENT_CHARS);
        return ExtractedWebPage {
            requested_url: final_url.to_owned(),
            final_url: final_url.to_owned(),
            title: sanitize_title(&title, 160),
            site_name: fallback_site,
            author: None,
            published_at: None,
            description: None,
            markdown,
            content_type: ct_lower,
            truncated,
        };
    }

    let doc = parse_html(raw_body);
    let meta = extract_html_metadata(&doc);
    let title = meta
        .title
        .or_else(|| find_first_heading(&doc.nodes))
        .map(|t| sanitize_title(&t, 160))
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| fallback_title_from_url(final_url));

    let best_nodes = select_main_content_nodes(&doc.nodes);
    let mut cleaned_doc = HtmlDocument {
        nodes: best_nodes
            .into_iter()
            .filter_map(|n| prune_boilerplate_node(n, parsed_base.as_ref(), false))
            .collect(),
    };
    cleaned_doc = sanitize_html_doc(&cleaned_doc);

    let mut markdown = html_to_markdown(&ds_core::html::serialize_html(&cleaned_doc))
        .trim()
        .to_owned();
    if markdown.is_empty() {
        let fallback_plain = html_to_plain_text(&ds_core::html::serialize_html(&cleaned_doc));
        markdown = fallback_plain.trim().to_owned();
    }
    if markdown.is_empty()
        && let Some(desc) = meta.description.as_deref().filter(|s| !s.trim().is_empty())
    {
        markdown = desc.trim().to_owned();
    }

    let (markdown, truncated) = truncate_chars_flag(&markdown, MAX_WEB_CONTENT_CHARS);
    ExtractedWebPage {
        requested_url: final_url.to_owned(),
        final_url: final_url.to_owned(),
        title,
        site_name: meta.site_name.or(fallback_site),
        author: meta.author,
        published_at: meta.published_at,
        description: meta.description,
        markdown,
        content_type: ct_lower,
        truncated,
    }
}

fn looks_like_html(body: &str) -> bool {
    let head: String = body.chars().take(1024).collect();
    let lower = head.to_ascii_lowercase();
    lower.contains("<!doctype html")
        || lower.contains("<html")
        || lower.contains("<body")
        || lower.contains("<article")
        || lower.contains("<main")
        || lower.contains("<div")
        || lower.contains("<p>")
}

#[derive(Default)]
struct PageMeta {
    title: Option<String>,
    site_name: Option<String>,
    author: Option<String>,
    published_at: Option<String>,
    description: Option<String>,
}

fn extract_html_metadata(doc: &HtmlDocument) -> PageMeta {
    let mut meta = PageMeta::default();
    let mut html_title: Option<String> = None;
    let mut og_title: Option<String> = None;
    let mut stack: Vec<&HtmlNode> = doc.nodes.iter().rev().collect();

    while let Some(node) = stack.pop() {
        let HtmlNode::Element(el) = node else {
            continue;
        };
        match el.tag.as_str() {
            "title" if html_title.is_none() => {
                let text = collect_node_text(el).trim().to_owned();
                if !text.is_empty() {
                    html_title = Some(text);
                }
            }
            "meta" => {
                let content = el
                    .attr("content")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                let Some(content) = content else {
                    continue;
                };
                let prop = el
                    .attr("property")
                    .or_else(|| el.attr("name"))
                    .map(|s| s.trim().to_ascii_lowercase())
                    .unwrap_or_default();
                match prop.as_str() {
                    "og:title" | "twitter:title" if og_title.is_none() => og_title = Some(content),
                    "og:site_name" if meta.site_name.is_none() => meta.site_name = Some(content),
                    "author" | "article:author" | "twitter:creator" if meta.author.is_none() => {
                        meta.author = Some(content)
                    }
                    "article:published_time"
                    | "datepublished"
                    | "publishdate"
                    | "pubdate"
                    | "dc.date"
                        if meta.published_at.is_none() =>
                    {
                        meta.published_at = Some(content)
                    }
                    "og:description" | "description" | "twitter:description"
                        if meta.description.is_none() =>
                    {
                        meta.description = Some(content)
                    }
                    _ => {}
                }
            }
            "time" if meta.published_at.is_none() => {
                if let Some(dt) = el.attr("datetime").map(str::trim).filter(|s| !s.is_empty()) {
                    meta.published_at = Some(dt.to_owned());
                }
            }
            _ => {}
        }
        for child in el.children.iter().rev() {
            stack.push(child);
        }
    }

    meta.title = og_title.or(html_title);
    meta
}

fn find_first_heading(nodes: &[HtmlNode]) -> Option<String> {
    let mut stack: Vec<&HtmlNode> = nodes.iter().rev().collect();
    while let Some(node) = stack.pop() {
        let HtmlNode::Element(el) = node else {
            continue;
        };
        if el.tag == "h1" {
            let t = collect_node_text(el).trim().to_owned();
            if !t.is_empty() {
                return Some(t);
            }
        }
        if !matches!(el.tag.as_str(), "script" | "style" | "nav" | "footer" | "aside") {
            for child in el.children.iter().rev() {
                stack.push(child);
            }
        }
    }
    None
}

fn collect_node_text(el: &HtmlElement) -> String {
    let mut out = String::new();
    let mut stack: Vec<&HtmlNode> = el.children.iter().rev().collect();
    while let Some(node) = stack.pop() {
        match node {
            HtmlNode::Text(t) => {
                if !out.is_empty() && !out.ends_with(' ') && !t.starts_with(' ') {
                    out.push(' ');
                }
                out.push_str(t.trim());
            }
            HtmlNode::Element(child)
                if !matches!(child.tag.as_str(), "script" | "style" | "noscript" | "svg") =>
            {
                for c in child.children.iter().rev() {
                    stack.push(c);
                }
            }
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn select_main_content_nodes(nodes: &[HtmlNode]) -> Vec<&HtmlElement> {
    let mut body_el: Option<&HtmlElement> = None;
    let mut best_el: Option<&HtmlElement> = None;
    let mut best_score = 0.0_f64;

    let mut stack: Vec<&HtmlNode> = nodes.iter().rev().collect();
    while let Some(node) = stack.pop() {
        let HtmlNode::Element(el) = node else {
            continue;
        };
        if el.tag == "body" {
            body_el = Some(el);
        }
        if matches!(el.tag.as_str(), "script" | "style" | "head" | "noscript" | "svg" | "nav" | "footer") {
            continue;
        }
        if is_likely_boilerplate_element(el) {
            continue;
        }

        if matches!(el.tag.as_str(), "article" | "main" | "section" | "div")
            || el.attr("role").is_some_and(|r| r.eq_ignore_ascii_case("main"))
        {
            let score = score_content_candidate(el);
            if score > best_score {
                best_score = score;
                best_el = Some(el);
            }
        }

        for child in el.children.iter().rev() {
            stack.push(child);
        }
    }

    if let Some(best) = best_el {
        vec![best]
    } else if let Some(body) = body_el {
        vec![body]
    } else {
        nodes
            .iter()
            .filter_map(|n| match n {
                HtmlNode::Element(el) => Some(el),
                _ => None,
            })
            .collect()
    }
}

fn score_content_candidate(el: &HtmlElement) -> f64 {
    let (total_chars, link_chars, para_count, heading_count, punct_count) = content_stats(el);
    if total_chars < 40 {
        return 0.0;
    }
    let link_ratio = (link_chars as f64 / total_chars.max(1) as f64).clamp(0.0, 1.0);
    if link_ratio > 0.65 && total_chars < 600 {
        return 0.0;
    }

    let semantic_boost = if el.tag == "article" {
        260.0
    } else if el.tag == "main" || el.attr("role").is_some_and(|r| r.eq_ignore_ascii_case("main")) {
        210.0
    } else {
        0.0
    };
    let hint_boost = match_positive_hint(el);
    let text_score = (total_chars.min(8_000) as f64) * (1.0 - link_ratio * 0.75) * 0.12;
    let structure_score = (para_count.min(40) as f64) * 18.0
        + (heading_count.min(12) as f64) * 12.0
        + (punct_count.min(120) as f64) * 2.5;
    semantic_boost + hint_boost + text_score + structure_score
}

fn content_stats(el: &HtmlElement) -> (usize, usize, usize, usize, usize) {
    let mut total_chars = 0usize;
    let mut link_chars = 0usize;
    let mut para_count = 0usize;
    let mut heading_count = 0usize;
    let mut punct_count = 0usize;
    let mut stack: Vec<(&HtmlNode, bool)> = el.children.iter().map(|c| (c, false)).collect();

    while let Some((node, in_link)) = stack.pop() {
        match node {
            HtmlNode::Text(t) => {
                let count = t.chars().filter(|c| !c.is_whitespace()).count();
                total_chars += count;
                if in_link {
                    link_chars += count;
                }
                punct_count += t
                    .chars()
                    .filter(|c| matches!(c, '.' | ',' | ';' | '。' | '，' | '；' | '、' | '！' | '？'))
                    .count();
            }
            HtmlNode::Element(child) => {
                if matches!(
                    child.tag.as_str(),
                    "script" | "style" | "noscript" | "svg" | "nav" | "footer" | "aside" | "form"
                ) || is_likely_boilerplate_element(child)
                {
                    continue;
                }
                let next_in_link = in_link || child.tag == "a";
                if matches!(child.tag.as_str(), "p" | "li" | "blockquote" | "pre") {
                    para_count += 1;
                } else if matches!(child.tag.as_str(), "h1" | "h2" | "h3" | "h4") {
                    heading_count += 1;
                }
                for c in &child.children {
                    stack.push((c, next_in_link));
                }
            }
            HtmlNode::Comment(_) => {}
        }
    }
    (total_chars, link_chars, para_count, heading_count, punct_count)
}

fn element_hint_tokens(el: &HtmlElement) -> String {
    let mut out = String::new();
    if let Some(cls) = el.attr("class") {
        out.push_str(&cls.to_ascii_lowercase());
        out.push(' ');
    }
    if let Some(id) = el.attr("id") {
        out.push_str(&id.to_ascii_lowercase());
    }
    out
}

fn match_positive_hint(el: &HtmlElement) -> f64 {
    let tokens = element_hint_tokens(el);
    if tokens.is_empty() {
        return 0.0;
    }
    let positives = [
        "article",
        "post-content",
        "post-body",
        "entry-content",
        "markdown-body",
        "rich_media_content",
        "article-content",
        "main-content",
        "content-body",
        "prose",
        "story-body",
        "doc-content",
    ];
    if positives.iter().any(|p| tokens.contains(p)) {
        160.0
    } else {
        0.0
    }
}

fn is_likely_boilerplate_element(el: &HtmlElement) -> bool {
    if el
        .attr("aria-hidden")
        .is_some_and(|v| v.eq_ignore_ascii_case("true"))
        || el.attr("hidden").is_some()
    {
        return true;
    }
    if let Some(style) = el.attr("style") {
        let compact: String = style
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_ascii_lowercase();
        if compact.contains("display:none") || compact.contains("visibility:hidden") {
            return true;
        }
    }
    if matches!(el.tag.as_str(), "article" | "main" | "body" | "html") {
        return false;
    }
    let tokens = element_hint_tokens(el);
    if tokens.is_empty() {
        return false;
    }
    const NEGATIVES: &[&str] = &[
        "cookie",
        "gdpr",
        "sidebar",
        "side-bar",
        "comment-list",
        "comments",
        "share-bar",
        "share-buttons",
        "social-share",
        "breadcrumb",
        "advertisement",
        "ad-banner",
        "ad-container",
        "newsletter",
        "subscribe-box",
        "related-posts",
        "recommended-posts",
        "popup",
        "modal-overlay",
        "site-footer",
        "site-header",
        "navbar",
        "nav-menu",
    ];
    NEGATIVES.iter().any(|neg| tokens.contains(neg))
}

fn prune_boilerplate_node(
    el: &HtmlElement,
    base_url: Option<&Url>,
    inside_article: bool,
) -> Option<HtmlNode> {
    let tag = el.tag.as_str();
    if matches!(
        tag,
        "script"
            | "style"
            | "noscript"
            | "svg"
            | "iframe"
            | "object"
            | "embed"
            | "form"
            | "button"
            | "select"
            | "option"
            | "textarea"
            | "input"
            | "nav"
            | "aside"
            | "footer"
            | "dialog"
            | "menu"
            | "head"
            | "meta"
            | "link"
            | "title"
    ) {
        return None;
    }
    if tag == "header" && !inside_article {
        return None;
    }
    if is_likely_boilerplate_element(el) {
        return None;
    }

    let next_inside_article = inside_article || tag == "article";
    let mut attrs = Vec::with_capacity(el.attrs.len());
    for (k, v) in &el.attrs {
        let lower = k.to_ascii_lowercase();
        if (lower == "href" && tag == "a") || (lower == "src" && tag == "img") {
            let resolved = resolve_http_url(base_url, v);
            if let Some(url) = resolved {
                attrs.push((lower, url));
            }
            continue;
        }
        if matches!(lower.as_str(), "alt" | "title" | "colspan" | "rowspan") {
            attrs.push((lower, v.clone()));
        }
    }

    let mut children = Vec::with_capacity(el.children.len());
    for child in &el.children {
        match child {
            HtmlNode::Text(t) => children.push(HtmlNode::Text(t.clone())),
            HtmlNode::Comment(_) => {}
            HtmlNode::Element(child_el) => {
                if let Some(kept) = prune_boilerplate_node(child_el, base_url, next_inside_article) {
                    children.push(kept);
                }
            }
        }
    }

    Some(HtmlNode::Element(HtmlElement {
        tag: el.tag.clone(),
        attrs,
        children,
        self_closing: el.self_closing,
    }))
}

fn resolve_http_url(base_url: Option<&Url>, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let resolved = if let Ok(abs) = Url::parse(trimmed) {
        abs
    } else {
        base_url?.join(trimmed).ok()?
    };
    matches!(resolved.scheme(), "http" | "https").then(|| resolved.to_string())
}

fn fallback_title_from_url(raw_url: &str) -> String {
    if let Ok(parsed) = Url::parse(raw_url) {
        if let Some(seg) = parsed
            .path_segments()
            .and_then(|segs| segs.rev().find(|s| !s.trim().is_empty()))
        {
            let clean = seg.replace(['-', '_'], " ");
            let trimmed = clean.trim();
            if !trimmed.is_empty() {
                return sanitize_title(trimmed, 120);
            }
        }
        if let Some(host) = parsed.host_str() {
            return host.to_owned();
        }
    }
    "Web Clip".to_owned()
}

fn sanitize_title(raw: &str, max_chars: usize) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let cleaned = collapsed
        .trim()
        .trim_matches('"')
        .trim_start_matches('#')
        .trim();
    cleaned.chars().take(max_chars).collect()
}

fn truncate_chars_flag(s: &str, max_chars: usize) -> (String, bool) {
    if s.chars().count() <= max_chars {
        return (s.to_owned(), false);
    }
    let out: String = s.chars().take(max_chars).collect();
    (out, true)
}

/// Builds a fallback organized note without calling an LLM.
#[must_use]
pub fn build_fallback_organized_note(
    page: &ExtractedWebPage,
    existing_notebooks: &[(ObjectId, String)],
    destination: &WebOrganizeDestination,
) -> AiOrganizedWebNote {
    let (suggested_notebook_id, suggested_notebook_title) = match destination {
        WebOrganizeDestination::Fixed(id) => {
            let title = existing_notebooks
                .iter()
                .find(|(nb_id, _)| nb_id == id)
                .map(|(_, t)| t.clone());
            (Some(id.clone()), title)
        }
        WebOrganizeDestination::AutoAssign => (None, None),
    };
    let summary = page
        .description
        .as_deref()
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    AiOrganizedWebNote {
        source_url: page.final_url.clone(),
        title: sanitize_title(&page.title, 120),
        summary,
        key_points: Vec::new(),
        markdown: page.markdown.clone(),
        existing_tags: Vec::new(),
        new_tags: Vec::new(),
        suggested_notebook_id,
        suggested_notebook_title,
        rationale: String::new(),
        ai_used: false,
        truncated: page.truncated,
        site_name: page.site_name.clone(),
        author: page.author.clone(),
        published_at: page.published_at.clone(),
    }
}

/// Filters candidate notebooks by removing any ID excluded by `settings.excluded_notebook_ids`.
#[must_use]
pub fn filter_ai_candidate_notebooks(
    notebooks: &[(ObjectId, String)],
    settings: &AiSettings,
) -> Vec<(ObjectId, String)> {
    notebooks
        .iter()
        .filter(|(id, _)| !settings.excluded_notebook_ids.iter().any(|ex| ex == id))
        .cloned()
        .collect()
}

/// Organizes an extracted webpage into a structured note with optional summary, tags,
/// and smart notebook assignment.
///
/// # Errors
/// Returns [`AiError::EncryptedNoteForbidden`], [`AiError::InvalidInput`], or [`AiError::NoActiveProfile`].
/// LLM transport failures or unusable/truncated JSON fall back to the extracted page text.
#[allow(clippy::too_many_arguments)]
pub async fn organize_webpage_with_context(
    client: Option<&AiClient>,
    settings: &AiSettings,
    page: &ExtractedWebPage,
    existing_tags: &[String],
    existing_notebooks: &[(ObjectId, String)],
    options: &WebOrganizeOptions,
    ctx: &AiTaskContext,
) -> Result<AiOrganizedWebNote, AiError> {
    if !options.use_ai {
        return Ok(build_fallback_organized_note(
            page,
            existing_notebooks,
            &options.destination,
        ));
    }
    let Some(client) = client else {
        return Err(AiError::NoActiveProfile);
    };
    if let Some(inst) = options.custom_instruction.as_deref() {
        ensure_content_not_encrypted(inst)?;
    }
    ensure_content_not_encrypted(&page.markdown)?;

    let body = page.markdown.trim();
    if body.is_empty() && page.title.trim().is_empty() {
        return Err(AiError::InvalidInput(format!(
            "webpage '{}' contained no extractable text",
            page.final_url
        )));
    }

    let auto_assign = matches!(options.destination, WebOrganizeDestination::AutoAssign);
    let candidate_notebooks = filter_ai_candidate_notebooks(existing_notebooks, settings);
    let nb_catalog: Vec<Value> = if auto_assign {
        candidate_notebooks
            .iter()
            .map(|(id, title)| serde_json::json!({ "id": id.as_str(), "title": title }))
            .collect()
    } else {
        Vec::new()
    };

    let mut base_system = String::from(
        "You are a knowledge-base curator that turns raw webpage extracts into clean, well-structured, accurate Markdown notes. \
        Preserve important facts, numbers, code blocks, tables, and key quotes while removing residual navigation or promo clutter. \
        Do not invent facts not present in the source. ",
    );
    if options.auto_tag {
        base_system.push_str(
            "Strongly prefer reusing existing tags (including nested tags like 'tech/rust') before proposing new tags. ",
        );
    }
    if auto_assign {
        base_system.push_str(
            "Choose the single best matching notebook ONLY from the provided notebook list, or null if none fit clearly. ",
        );
    }
    base_system.push_str(
        "Respond ONLY with strict JSON: {\"title\": string, \"summary\": string, \"key_points\": string[], \"markdown\": string, \"existing_tags\": string[], \"new_tags\": string[], \"suggested_notebook_id\": string|null, \"suggested_notebook_title\": string|null, \"rationale\": string}.",
    );
    let system = format!(
        "{base_system} {}",
        ctx.language_directive("title, summary, key_points, markdown, new_tags, and rationale")
    );

    let mut user = String::new();
    let _ = writeln!(user, "Source URL: {}", page.final_url);
    let _ = writeln!(user, "Extracted Title: {}", page.title.trim());
    if let Some(site) = page.site_name.as_deref() {
        let _ = writeln!(user, "Site: {site}");
    }
    if let Some(author) = page.author.as_deref() {
        let _ = writeln!(user, "Author: {author}");
    }
    if let Some(pub_at) = page.published_at.as_deref() {
        let _ = writeln!(user, "Published: {pub_at}");
    }
    if let Some(desc) = page.description.as_deref() {
        let _ = writeln!(user, "Description: {desc}");
    }
    if options.include_summary {
        let _ = writeln!(
            user,
            "Include a concise 1-3 sentence `summary` and 3-5 `key_points`."
        );
    } else {
        let _ = writeln!(
            user,
            "Set `summary` to \"\" and `key_points` to []."
        );
    }
    if options.auto_tag {
        let _ = writeln!(
            user,
            "Existing tag catalog: {}",
            serde_json::to_string(existing_tags).unwrap_or_else(|_| "[]".to_owned())
        );
    } else {
        let _ = writeln!(
            user,
            "Set `existing_tags` and `new_tags` to []."
        );
    }
    if auto_assign {
        let _ = writeln!(
            user,
            "Existing notebooks: {}",
            serde_json::to_string(&nb_catalog).unwrap_or_else(|_| "[]".to_owned())
        );
    }
    if let Some(inst) = options
        .custom_instruction
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let _ = writeln!(user, "Additional instruction:\n{inst}");
    }
    let _ = write!(user, "\nWebpage content (Markdown):\n{body}\n\nReturn strict JSON.");

    let resp = client
        .chat(&ChatRequest {
            messages: vec![ChatMessage::system(system), ChatMessage::user(user)],
            temperature: Some(0.2),
            max_tokens: None,
            json_mode: true,
        })
        .await;
    let resp = match resp {
        Ok(resp) => resp,
        Err(err) => {
            tracing::warn!(%err, "web organize LLM request failed; keeping extracted webpage text");
            return Ok(build_fallback_organized_note(
                page,
                existing_notebooks,
                &options.destination,
            ));
        }
    };
    let resp_truncated = resp.truncated;
    let parsed = extract_json_value(&resp.content).and_then(|val| {
        parse_organized_web_note(
            &val,
            page,
            existing_tags,
            &candidate_notebooks,
            existing_notebooks,
            options,
            resp_truncated,
        )
    });
    match parsed {
        Ok(note) => Ok(note),
        Err(err) => {
            tracing::warn!(%err, resp_truncated, "web organize LLM output unusable; keeping extracted webpage text");
            let mut fallback = build_fallback_organized_note(
                page,
                existing_notebooks,
                &options.destination,
            );
            fallback.truncated |= resp_truncated;
            Ok(fallback)
        }
    }
}

fn parse_organized_web_note(
    val: &Value,
    page: &ExtractedWebPage,
    existing_tags_catalog: &[String],
    candidate_notebooks: &[(ObjectId, String)],
    all_notebooks: &[(ObjectId, String)],
    options: &WebOrganizeOptions,
    resp_truncated: bool,
) -> Result<AiOrganizedWebNote, AiError> {
    let Some(obj) = val.as_object() else {
        return Err(AiError::ParseStructuredOutput(
            "expected JSON object for organized web note".to_owned(),
        ));
    };

    let title = obj
        .get("title")
        .and_then(Value::as_str)
        .map(|s| sanitize_title(s, 120))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| sanitize_title(&page.title, 120));

    let markdown = obj
        .get("markdown")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(page.markdown.trim())
        .to_owned();

    let summary = if options.include_summary {
        obj.get("summary")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_owned()
    } else {
        String::new()
    };

    let key_points = if options.include_summary {
        obj.get("key_points")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let (existing_tags, new_tags) = if options.auto_tag {
        split_and_dedup_tags(obj, existing_tags_catalog)
    } else {
        (Vec::new(), Vec::new())
    };

    let (suggested_notebook_id, suggested_notebook_title) = match &options.destination {
        WebOrganizeDestination::Fixed(fixed_id) => {
            let nb_title = all_notebooks
                .iter()
                .find(|(id, _)| id == fixed_id)
                .map(|(_, t)| t.clone());
            (Some(fixed_id.clone()), nb_title)
        }
        WebOrganizeDestination::AutoAssign => {
            let raw_id = obj
                .get("suggested_notebook_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let raw_title = obj
                .get("suggested_notebook_title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let matched = raw_id
                .and_then(|id| candidate_notebooks.iter().find(|(nb_id, _)| nb_id.as_str() == id))
                .or_else(|| {
                    raw_title.and_then(|t| {
                        candidate_notebooks
                            .iter()
                            .find(|(_, nb_title)| nb_title.eq_ignore_ascii_case(t))
                    })
                });
            match matched {
                Some((id, t)) => (Some(id.clone()), Some(t.clone())),
                None => (None, None),
            }
        }
    };

    let rationale = obj
        .get("rationale")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();

    Ok(AiOrganizedWebNote {
        source_url: page.final_url.clone(),
        title,
        summary,
        key_points,
        markdown,
        existing_tags,
        new_tags,
        suggested_notebook_id,
        suggested_notebook_title,
        rationale,
        ai_used: true,
        truncated: page.truncated || resp_truncated,
        site_name: page.site_name.clone(),
        author: page.author.clone(),
        published_at: page.published_at.clone(),
    })
}

fn split_and_dedup_tags(
    obj: &serde_json::Map<String, Value>,
    existing_catalog: &[String],
) -> (Vec<String>, Vec<String>) {
    let existing_lookup: HashMap<String, String> = existing_catalog
        .iter()
        .map(|t| (t.trim().to_lowercase(), t.trim().to_owned()))
        .filter(|(k, _)| !k.is_empty())
        .collect();
    let mut existing_out = Vec::new();
    let mut new_out = Vec::new();
    let mut seen_existing = HashSet::new();
    let mut seen_new = HashSet::new();

    for field in ["existing_tags", "new_tags"] {
        if let Some(arr) = obj.get(field).and_then(Value::as_array) {
            for item in arr {
                let Some(raw) = item.as_str() else {
                    continue;
                };
                let trimmed = raw.trim().trim_start_matches('#').trim();
                if trimmed.is_empty() {
                    continue;
                }
                let key = trimmed.to_lowercase();
                if let Some(canon) = existing_lookup.get(&key) {
                    if seen_existing.insert(key) {
                        existing_out.push(canon.clone());
                    }
                } else if seen_new.insert(key) {
                    new_out.push(trimmed.to_owned());
                }
            }
        }
    }
    (existing_out, new_out)
}

/// Renders the final Markdown body of an organized webpage note, including optional summary
/// callout (compatible with `is_ai_summary_callout_text`) and compact source attribution.
#[must_use]
pub fn build_web_note_markdown(
    organized: &AiOrganizedWebNote,
    locale: Locale,
    fetched_date: &str,
) -> String {
    let mut out = String::new();
    if !organized.summary.trim().is_empty() {
        let heading = localized_summary_heading(locale);
        let _ = writeln!(out, "> **{AI_SUMMARY_MARKER} {heading}** {}", organized.summary.trim());
        for point in organized.key_points.iter().filter(|p| !p.trim().is_empty()) {
            let _ = writeln!(out, "\n- {}", point.trim());
        }
        out.push_str("\n---\n\n");
    }

    let is_zh = matches!(locale, Locale::ZhCn | Locale::ZhTw);
    let source_label = if is_zh { "来源" } else { "Source" };
    let saved_label = if is_zh { "收录" } else { "Saved" };
    let mut meta_parts = Vec::new();
    if let Some(site) = organized.site_name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        meta_parts.push(site.to_owned());
    }
    if let Some(author) = organized.author.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        meta_parts.push(author.to_owned());
    }
    if let Some(pub_at) = organized
        .published_at
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        meta_parts.push(pub_at.to_owned());
    }
    if !fetched_date.trim().is_empty() {
        meta_parts.push(format!("{saved_label} {}", fetched_date.trim()));
    }
    let meta_suffix = if meta_parts.is_empty() {
        String::new()
    } else {
        format!(" · {}", meta_parts.join(" · "))
    };
    let safe_title = organized.title.replace(['[', ']'], "");
    let _ = writeln!(
        out,
        "> **{source_label}**: [{safe_title}]({}){meta_suffix}\n",
        organized.source_url
    );

    if organized.truncated {
        let hint = if is_zh {
            "> *注：原网页内容较长，已截断保留前文核心内容。*"
        } else {
            "> *Note: Source webpage was truncated to fit context limits.*"
        };
        let _ = writeln!(out, "{hint}\n");
    }

    let body = organized.markdown.trim();
    if !body.is_empty() {
        out.push_str(body);
        out.push('\n');
    }
    out
}

/// Validates that a URL is suitable for CLI/GUI display without embedded secrets.
#[must_use]
pub fn sanitize_url_for_display(raw: &str) -> String {
    match validate_endpoint_url(raw, false) {
        Ok(mut url) => {
            let _ = url.set_username("");
            let _ = url.set_password(None);
            url.to_string()
        }
        Err(_) => redact_url_userinfo(raw),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_single_batch_mixed_text_and_deduplicates_urls() {
        let input = r#"
            # comment line
            https://example.com/a, https://example.com/b)
            看看这篇：https://example.com/a。还有 http://127.0.0.1:8080/wiki
            docs.rust-lang.org/book/
            file:///etc/passwd
            https://user:pass@example.com/secret
            not-a-url
        "#;
        let parsed = parse_web_urls(input);
        assert_eq!(
            parsed.urls,
            vec![
                "https://example.com/a",
                "https://example.com/b",
                "http://127.0.0.1:8080/wiki",
                "https://docs.rust-lang.org/book/",
            ]
        );
        assert_eq!(parsed.duplicates_removed, 1);
        assert!(parsed.invalid.iter().any(|s| s.contains("file://")));
        assert!(parsed.invalid.iter().any(|s| s.contains("example.com")));
        assert!(parsed.invalid.iter().all(|s| !s.contains("user:pass")));
        assert!(parsed.invalid.iter().any(|s| s == "not-a-url"));
    }

    #[test]
    fn trailing_brackets_only_stripped_when_unmatched() {
        let wiki = parse_web_urls("https://en.wikipedia.org/wiki/Rust_(programming_language)");
        assert_eq!(wiki.invalid, Vec::<String>::new());
        assert_eq!(wiki.urls.len(), 1);
        assert!(wiki.urls[0].ends_with(')'), "wiki URL lost closing paren: {}", wiki.urls[0]);

        let v6 = parse_web_urls("http://[::1]");
        assert_eq!(v6.urls, vec!["http://[::1]/".to_owned()], "IPv6 URL broken: {:?}", v6.invalid);

        let prose = parse_web_urls("看这篇 (https://example.com/b) 和 https://example.com/c)");
        assert_eq!(
            prose.urls,
            vec!["https://example.com/b".to_owned(), "https://example.com/c".to_owned()]
        );
    }

    #[test]
    fn credential_urls_never_leak_passwords_in_invalid_errors_or_display() {
        let secret = "s3cr3t";
        let parsed = parse_web_urls(&format!(
            "https://user:{secret}@example.com/x\nhttps://user:{secret}@bad.example:99999/y\nhttps://ok.example.com/a"
        ));
        assert_eq!(parsed.urls, vec!["https://ok.example.com/a".to_owned()]);
        assert!(parsed.invalid.len() >= 2, "invalid: {:?}", parsed.invalid);
        assert!(parsed.invalid.iter().all(|s| !s.contains(secret)), "password leaked in invalid: {:?}", parsed.invalid);

        let ftp_parsed = parse_web_urls(&format!("ftp://user:{secret}@example.com/x\nhttps://ok.example.com/a"));
        assert!(ftp_parsed.invalid.iter().all(|s| !s.contains(secret)), "ftp password leaked: {:?}", ftp_parsed.invalid);

        let err_msg = validate_web_url(&format!("https://user:{secret}@bad.example:99999/y"))
            .unwrap_err()
            .to_string();
        assert!(!err_msg.contains(secret), "password leaked in error: {err_msg}");

        let shown = sanitize_url_for_display(&format!("https://user:{secret}@example.com/path"));
        assert!(!shown.contains(secret), "password leaked in display: {shown}");
        assert!(!shown.contains("user:"), "userinfo leaked in display: {shown}");
    }

    #[test]
    fn credential_password_with_reserved_chars_never_leaks() {
        let cases = [
            "https://user:pw?secret@bad.example:99999/x",
            "https://user:pw#secret@bad.example:99999/x",
            "ftp://user:pw/secret@bad.example/x",
        ];
        for input in cases {
            let parsed = parse_web_urls(&format!("{input}\nhttps://ok.example.com/a"));
            assert!(
                parsed.invalid.iter().all(|s| !s.contains("secret")),
                "password fragment leaked for {input}: {:?}",
                parsed.invalid
            );
        }
        let err = validate_web_url("https://user:pw?secret@bad.example:99999/x")
            .unwrap_err()
            .to_string();
        assert!(!err.contains("secret"), "password fragment leaked in error: {err}");

        // Legitimate '@' in URL path must not be mangled.
        let path_at = sanitize_url_for_display("https://example.com/@alice/post");
        assert!(path_at.contains("@alice"), "path '@' was mangled: {path_at}");
    }

    #[test]
    fn dns_filter_blocks_link_local_and_unspecified_addrs() {
        let addrs = vec![
            std::net::SocketAddr::from(([169, 254, 169, 254], 0)),
            std::net::SocketAddr::from(([0, 0, 0, 0], 0)),
            std::net::SocketAddr::new(std::net::IpAddr::V6(std::net::Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1)), 0),
            "[::]:0".parse().unwrap(),
            std::net::SocketAddr::new(std::net::IpAddr::V6(std::net::Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0xa9fe, 0x0101)), 0),
            std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
            std::net::SocketAddr::from(([192, 168, 1, 5], 0)),
        ];
        let kept = filter_safe_dns_addrs(addrs);
        assert_eq!(
            kept,
            vec![
                std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
                std::net::SocketAddr::from(([192, 168, 1, 5], 0)),
            ]
        );
    }

    #[test]
    fn blocks_metadata_and_non_http_urls() {
        assert!(validate_web_url("http://169.254.169.254/latest/meta-data").is_err());
        assert!(validate_web_url("http://metadata.google.internal/computeMetadata/v1").is_err());
        assert!(validate_web_url("javascript:alert(1)").is_err());
        assert!(validate_web_url("ftp://example.com/a").is_err());
        assert!(validate_web_url("https://example.com/post").is_ok());
        assert!(validate_web_url("http://127.0.0.1:9000/page").is_ok());
    }

    #[test]
    fn extracts_main_article_metadata_and_resolves_relative_links() {
        let html = r#"<!doctype html>
        <html>
          <head>
            <title>Fallback Title</title>
            <meta property="og:title" content="Deep Dive into Rust" />
            <meta property="og:site_name" content="TechBlog" />
            <meta name="author" content="Alice" />
            <meta property="article:published_time" content="2026-12-01" />
            <meta name="description" content="A concise guide to Rust safety." />
          </head>
          <body>
            <nav><a href="/home">Home</a><a href="/about">About</a><a href="/pricing">Pricing</a></nav>
            <div class="sidebar"><a href="/ad">Buy now</a></div>
            <main>
              <article>
                <h1>Deep Dive into Rust</h1>
                <p>Rust guarantees memory safety without garbage collection. Read the <a href="/guide">guide</a> for details.</p>
                <p>Ownership and borrowing catch data races at compile time, enabling reliable systems software.</p>
                <pre><code>fn main() { println!("hi"); }</code></pre>
                <script>alert("xss")</script>
              </article>
            </main>
            <footer>Copyright 2026 TechBlog</footer>
          </body>
        </html>"#;

        let page = extract_webpage_content("https://blog.example.com/posts/rust", Some("text/html"), html);
        assert_eq!(page.title, "Deep Dive into Rust");
        assert_eq!(page.site_name.as_deref(), Some("TechBlog"));
        assert_eq!(page.author.as_deref(), Some("Alice"));
        assert_eq!(page.published_at.as_deref(), Some("2026-12-01"));
        assert!(page.markdown.contains("memory safety"));
        assert!(page.markdown.contains("https://blog.example.com/guide"));
        assert!(page.markdown.contains("println!(\"hi\")"));
        assert!(!page.markdown.contains("Buy now"));
        assert!(!page.markdown.contains("Copyright 2026"));
        assert!(!page.markdown.contains("alert(\"xss\")"));
    }

    #[test]
    fn builds_markdown_compatible_with_ai_summary_marker() {
        let note = AiOrganizedWebNote {
            source_url: "https://example.com/article".to_owned(),
            title: "Rust Async Notes".to_owned(),
            summary: "Explains async runtimes concisely.".to_owned(),
            key_points: vec!["Use tokio for IO".to_owned(), "Avoid blocking threads".to_owned()],
            markdown: "## Details\n\nAsync tasks are lightweight.".to_owned(),
            existing_tags: vec!["tech/rust".to_owned()],
            new_tags: vec!["async".to_owned()],
            suggested_notebook_id: None,
            suggested_notebook_title: None,
            rationale: "Matches Rust topics".to_owned(),
            ai_used: true,
            truncated: false,
            site_name: Some("Example".to_owned()),
            author: None,
            published_at: None,
        };
        let md = build_web_note_markdown(&note, Locale::ZhCn, "2026-12-25");
        assert!(md.starts_with(&format!("> **{AI_SUMMARY_MARKER}")));
        assert!(md.contains("Use tokio for IO"));
        assert!(md.contains("[Rust Async Notes](https://example.com/article)"));
        assert!(md.contains("收录 2026-12-25"));
        assert!(md.contains("## Details"));
    }
}
