//! Security sanitizer and Note Station preservation tests for [`crate::html`].

use crate::html::{HtmlDocument, HtmlElement, HtmlNode, parse_html, serialize_html};

/// Sanitizes an [`HtmlDocument`] by stripping dangerous executable tags/attributes
/// while preserving all Note Station checkboxes, `syno_image`, `embed[pdf_ref]`,
/// `syno-ns-chart-object`, tables, `<pre><code>`, and `notestation://` links.
#[must_use]
pub fn sanitize_html_doc(doc: &HtmlDocument) -> HtmlDocument {
    HtmlDocument {
        nodes: sanitize_nodes(&doc.nodes),
    }
}

/// Parses, sanitizes, and serializes Note Station HTML safely.
///
/// # Examples
///
/// ```
/// use ds_core::html::sanitize_note_html;
///
/// let dirty = r#"<div><script>alert(1)</script><a href="javascript:evil()" onclick="x()">Bad</a><a href="notestation://remote/self/123">Note</a></div>"#;
/// let clean = sanitize_note_html(dirty);
/// assert!(!clean.contains("<script"));
/// assert!(!clean.contains("javascript:"));
/// assert!(!clean.contains("onclick"));
/// assert!(clean.contains("notestation://remote/self/123"));
/// ```
#[must_use]
pub fn sanitize_note_html(html: &str) -> String {
    let doc = parse_html(html);
    let clean = sanitize_html_doc(&doc);
    serialize_html(&clean)
}

fn sanitize_nodes(nodes: &[HtmlNode]) -> Vec<HtmlNode> {
    let mut out = Vec::with_capacity(nodes.len());
    for node in nodes {
        match node {
            HtmlNode::Text(t) => out.push(HtmlNode::Text(t.clone())),
            HtmlNode::Comment(_) => {}
            HtmlNode::Element(el) => {
                if !is_valid_tag_name(&el.tag) {
                    continue;
                }
                if is_dropped_subtree_tag(&el.tag) {
                    continue;
                }
                if !is_allowed_tag(el) {
                    // Unwrap benign non-allowlisted containers while still sanitizing their children.
                    out.extend(sanitize_nodes(&el.children));
                    continue;
                }
                let attrs = el
                    .attrs
                    .iter()
                    .filter_map(|(k, v)| sanitize_attr(el, k, v))
                    .collect();
                out.push(HtmlNode::Element(HtmlElement {
                    tag: el.tag.clone(),
                    attrs,
                    children: sanitize_nodes(&el.children),
                    self_closing: el.self_closing,
                }));
            }
        }
    }
    out
}

fn is_valid_tag_name(tag: &str) -> bool {
    !tag.is_empty()
        && tag.bytes().next().is_some_and(|b| b.is_ascii_alphabetic())
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b':')
}

fn is_valid_attr_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b':')
}

fn is_dropped_subtree_tag(tag: &str) -> bool {
    matches!(
        tag,
        "script"
            | "style"
            | "object"
            | "applet"
            | "base"
            | "meta"
            | "link"
            | "form"
            | "iframe"
            | "frame"
            | "frameset"
            | "svg"
            | "math"
            | "template"
            | "noscript"
            | "textarea"
            | "title"
            | "xmp"
            | "set"
            | "animate"
            | "animatetransform"
            | "animatemotion"
    )
}

fn is_allowed_tag(el: &HtmlElement) -> bool {
    match el.tag.as_str() {
        "input" => {
            el.is_syno_checkbox()
                || el
                    .attr("type")
                    .is_some_and(|t| t.trim().eq_ignore_ascii_case("checkbox"))
        }
        "embed" => {
            el.attr("type")
                .is_some_and(|t| t.trim().eq_ignore_ascii_case("application/pdf"))
                && (el.attr("pdf_ref").is_some() || el.attr("ref").is_some())
        }
        tag => matches!(
            tag,
            "html"
                | "head"
                | "body"
                | "div"
                | "span"
                | "p"
                | "br"
                | "hr"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "blockquote"
                | "pre"
                | "code"
                | "ul"
                | "ol"
                | "li"
                | "dl"
                | "dt"
                | "dd"
                | "table"
                | "thead"
                | "tbody"
                | "tfoot"
                | "tr"
                | "th"
                | "td"
                | "caption"
                | "colgroup"
                | "col"
                | "a"
                | "img"
                | "b"
                | "strong"
                | "i"
                | "em"
                | "u"
                | "s"
                | "strike"
                | "del"
                | "ins"
                | "sub"
                | "sup"
                | "small"
                | "big"
                | "mark"
                | "abbr"
                | "cite"
                | "q"
                | "kbd"
                | "samp"
                | "var"
                | "font"
                | "center"
                | "section"
                | "article"
                | "header"
                | "footer"
                | "nav"
                | "aside"
                | "main"
                | "figure"
                | "figcaption"
                | "details"
                | "summary"
                | "audio"
                | "video"
                | "source"
                | "label"
                | "wbr"
        ),
    }
}

fn sanitize_attr(el: &HtmlElement, name: &str, value: &str) -> Option<(String, String)> {
    let lower = name.to_ascii_lowercase();
    if !is_valid_attr_name(&lower) {
        return None;
    }
    if lower.starts_with("on")
        || matches!(
            lower.as_str(),
            "srcdoc"
                | "formaction"
                | "srcset"
                | "imagesrcset"
                | "ping"
                | "dynsrc"
                | "lowsrc"
                | "codebase"
                | "archive"
        )
    {
        return None;
    }
    // Note Station PDF embeds reference local blobs via pdf_ref; strip external src/data loaders.
    if el.tag == "embed" && matches!(lower.as_str(), "src" | "data") {
        return None;
    }
    if matches!(
        lower.as_str(),
        "href" | "src" | "xlink:href" | "poster" | "action" | "background" | "data" | "cite" | "longdesc"
    ) {
        return is_safe_url(&el.tag, &lower, value).then(|| (lower, value.to_owned()));
    }
    if lower == "style" {
        let filtered = sanitize_css_style(value);
        return (!filtered.is_empty()).then_some((lower, filtered));
    }
    Some((lower, value.to_owned()))
}

fn is_allowed_css_property(prop: &str) -> bool {
    matches!(
        prop.to_ascii_lowercase().as_str(),
        "color"
            | "background-color"
            | "font-family"
            | "font-size"
            | "font-weight"
            | "font-style"
            | "text-decoration"
            | "text-decoration-line"
            | "text-align"
            | "text-indent"
            | "line-height"
            | "letter-spacing"
            | "margin"
            | "margin-top"
            | "margin-right"
            | "margin-bottom"
            | "margin-left"
            | "padding"
            | "padding-top"
            | "padding-right"
            | "padding-bottom"
            | "padding-left"
            | "border"
            | "border-top"
            | "border-right"
            | "border-bottom"
            | "border-left"
            | "border-color"
            | "border-width"
            | "border-style"
            | "border-radius"
            | "border-collapse"
            | "border-spacing"
            | "width"
            | "max-width"
            | "min-width"
            | "height"
            | "max-height"
            | "min-height"
            | "display"
            | "list-style"
            | "list-style-type"
            | "vertical-align"
            | "white-space"
            | "word-break"
            | "overflow-wrap"
            | "float"
            | "clear"
            | "opacity"
            | "box-sizing"
            | "table-layout"
    )
}

fn sanitize_css_style(raw: &str) -> String {
    let mut out = String::new();
    for decl in raw.split(';') {
        let trimmed = decl.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((prop, val)) = trimmed.split_once(':') else {
            continue;
        };
        let prop_trim = prop.trim();
        let val_trim = val.trim();
        if prop_trim.is_empty()
            || val_trim.is_empty()
            || !prop_trim
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || !is_allowed_css_property(prop_trim)
        {
            continue;
        }
        let vb = val_trim.as_bytes();
        if memchr::memchr(b'\\', vb).is_some()
            || memchr::memmem::find(vb, b"/*").is_some()
            || memchr::memmem::find(vb, b"*/").is_some()
        {
            continue;
        }
        let val_compact: String = if vb.iter().all(|&b| (0x21..=0x7E).contains(&b)) {
            val_trim.to_ascii_lowercase()
        } else {
            val_trim
                .chars()
                .filter(|c| !c.is_control() && !c.is_whitespace())
                .collect::<String>()
                .to_ascii_lowercase()
        };
        if prop_trim.eq_ignore_ascii_case("display")
            && !matches!(
                val_compact.as_str(),
                "block"
                    | "inline"
                    | "inline-block"
                    | "none"
                    | "flex"
                    | "inline-flex"
                    | "table"
                    | "table-row"
                    | "table-cell"
                    | "list-item"
            )
        {
            continue;
        }
        if val_compact.contains("expression(")
            || val_compact.contains("javascript:")
            || val_compact.contains("vbscript:")
            || val_compact.contains("url(")
            || val_compact.contains("image-set(")
            || val_compact.contains("-webkit-image-set(")
            || val_compact.contains("src(")
            || val_compact.contains("cross-fade(")
            || val_compact.contains("data:")
            || val_compact.contains("-moz-binding")
            || val_compact.contains("@import")
        {
            continue;
        }
        if !out.is_empty() {
            out.push(';');
        }
        out.push_str(prop_trim);
        out.push(':');
        out.push_str(val_trim);
    }
    out
}

fn is_safe_url(tag: &str, attr: &str, raw: &str) -> bool {
    let compact: String = if raw.bytes().all(|b| (0x21..=0x7E).contains(&b)) {
        raw.to_ascii_lowercase()
    } else {
        raw.chars()
            .filter(|c| !c.is_control() && !c.is_whitespace())
            .collect::<String>()
            .to_ascii_lowercase()
    };
    if compact.is_empty() || compact.starts_with("//") {
        return false;
    }
    if compact.starts_with('#') {
        return true;
    }
    if let Some(rest) = compact.strip_prefix("data:") {
        if tag != "img" || attr != "src" {
            return false;
        }
        let Some((mime, _payload)) = rest.split_once(";base64,") else {
            return false;
        };
        return crate::export::is_safe_raster_image_mime(mime);
    }
    if let Some((scheme, _)) = compact.split_once(':') {
        // Treat colons appearing only after path/query/fragment delimiters as relative URLs.
        let first_delim = compact.find(['/', '?', '#']);
        let colon_pos = scheme.len();
        if first_delim.is_some_and(|d| d < colon_pos) {
            return true;
        }
        return matches!(
            scheme,
            "http" | "https" | "mailto" | "tel" | "notestation"
        );
    }
    // Relative path with no scheme and not starting with `//`.
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html::NoteLinkTarget;
    use proptest::prelude::*;
    use std::collections::BTreeMap;

    #[test]
    fn preserves_all_notestation_rich_elements() {
        let raw = concat!(
            r#"<div><input class="syno-notestation-editor-checkbox syno-notestation-editor-checkbox-checked" type="image" /> Task</div>"#,
            r#"<div><img class="syno-notestation-image-object" src="webman/3rdparty/NoteStation/images/transparent.gif" ref="cmVmMQ==" width="100" height="80" adjust="true" /></div>"#,
            r#"<div><embed type="application/pdf" pdf_ref="file_pdf_1" src="blob:1" /></div>"#,
            r#"<div><img class="syno-ns-chart-object" data-mce-object="" chart-data="[[1,2]]" chart-config="{&quot;chartType&quot;:&quot;bar&quot;}" src="data:image/png;base64,AAAA" /></div>"#,
            r#"<table><tbody><tr><td colspan="2"><pre><code>let x = 1;</code></pre></td></tr></tbody></table>"#,
            r#"<a href="notestation://local/self/note_1">Linked</a>"#
        );
        let mut doc = parse_html(raw);
        let clean = sanitize_html_doc(&doc);
        let out = serialize_html(&clean);
        assert!(out.contains(r#"ref="cmVmMQ==""#));
        assert!(out.contains(r#"pdf_ref="file_pdf_1""#));
        assert!(out.contains("syno-ns-chart-object"));
        assert!(out.contains("chart-data=\"[[1,2]]\""));
        assert!(out.contains(r#"colspan="2""#));
        assert!(out.contains("<pre><code>let x = 1;</code></pre>"));

        let mut map = BTreeMap::new();
        map.insert("note_1".to_owned(), "remote_999".to_owned());
        assert_eq!(doc.remap_notestation_links(&map), 1);
        let remapped = serialize_html(&doc);
        assert!(remapped.contains("notestation://remote/self/remote_999"));
        assert_eq!(
            NoteLinkTarget::parse("notestation://remote/smart/sm1/n1"),
            Some(NoteLinkTarget::RemoteSmart {
                smart_id: "sm1".into(),
                note_id: "n1".into()
            })
        );
    }

    #[test]
    fn unwraps_benign_non_allowlisted_containers_and_keeps_dangerous_subtrees_removed() {
        let raw = concat!(
            r#"<article><picture><img src="https://example.com/p.png" alt="pic"></picture>"#,
            r#"<time datetime="2026-12-25">2026-12-25</time>"#,
            r#"<app-article-body><p onclick="steal()">核心正文段落</p></app-article-body>"#,
            r#"<script>alert(1)</script><style>body{display:none}</style></article>"#
        );
        let clean = sanitize_note_html(raw);
        assert!(clean.contains("https://example.com/p.png"), "img lost: {clean}");
        assert!(clean.contains("2026-12-25"), "time text lost: {clean}");
        assert!(clean.contains("<p>核心正文段落</p>"), "nested p lost: {clean}");
        assert!(!clean.contains("<picture"), "picture tag should be unwrapped: {clean}");
        assert!(!clean.contains("<time"), "time tag should be unwrapped: {clean}");
        assert!(!clean.contains("app-article-body"), "custom tag should be unwrapped: {clean}");
        assert!(!clean.contains("<script"), "script leaked: {clean}");
        assert!(!clean.contains("alert(1)"), "script text leaked: {clean}");
        assert!(!clean.contains("display:none"), "style text leaked: {clean}");
        assert!(!clean.contains("onclick"), "event handler leaked: {clean}");
    }

    #[test]
    fn preserves_safe_notestation_inline_styles() {
        let raw = r#"<div style="text-align:center;margin-left:24px"><span style="color:#0067C0;background-color:#fef08a;font-size:16px;font-family:'Microsoft YaHei'">Styled</span></div>"#;
        let clean = sanitize_note_html(raw);
        assert!(clean.contains("text-align:center"));
        assert!(clean.contains("margin-left:24px"));
        assert!(clean.contains("color:#0067C0"));
        assert!(clean.contains("background-color:#fef08a"));
        assert!(clean.contains("font-size:16px"));
        assert!(clean.contains("font-family:'Microsoft YaHei'"));
    }

    #[test]
    fn blocks_delimiter_bypass_unclosed_scripts_frames_url_attrs_and_unsafe_css() {
        let vectors = [
            r#"<svg/onload=alert(1)>"#,
            r#"<script/x>alert(1)</script>"#,
            r#"<img src="x" /onerror="alert(1)" />"#,
            r#"<div a"onclick="alert(1)">text</div>"#,
            r#"<script><img src=x /onerror=alert(1)>"#,
            r#"<iframe src="https://evil.example/phish"></iframe>"#,
            r#"<video poster="javascript:alert(1)"></video>"#,
            r#"<div style="color:#112233;background:url(javascript:alert(1));width:expression(alert(1))">ok</div>"#,
        ];
        for dirty in vectors {
            let clean = sanitize_note_html(dirty);
            let lower = clean.to_ascii_lowercase();
            assert!(!lower.contains("onload"), "leaked onload in: {clean}");
            assert!(!lower.contains("onerror"), "leaked onerror in: {clean}");
            assert!(!lower.contains("onclick"), "leaked onclick in: {clean}");
            assert!(!lower.contains("<script"), "leaked script in: {clean}");
            assert!(!lower.contains("<iframe"), "leaked iframe in: {clean}");
            assert!(!lower.contains("javascript:"), "leaked javascript: in: {clean}");
            assert!(!lower.contains("expression("), "leaked expression( in: {clean}");
            assert!(!lower.contains("url("), "leaked url( in: {clean}");
        }
        let styled = sanitize_note_html(
            r#"<div style="color:#112233;background:url(javascript:alert(1))">ok</div>"#,
        );
        assert!(styled.contains("color:#112233"));
    }

    #[test]
    fn blocks_svg_smil_set_xss_data_svg_smb_file_urls_and_fixed_positioning() {
        let svg_xss = sanitize_note_html(
            r#"<svg><a href="https://example.com"><set attributeName="href" to="javascript:alert(1)" /></a></svg>"#,
        );
        assert!(!svg_xss.to_ascii_lowercase().contains("<svg"));
        assert!(!svg_xss.to_ascii_lowercase().contains("<set"));
        assert!(!svg_xss.to_ascii_lowercase().contains("javascript:"));

        let svg_img = sanitize_note_html(r#"<img src="data:image/svg+xml;base64,PHN2Zz4=" />"#);
        assert!(!svg_img.contains("image/svg+xml"));

        let file_smb = sanitize_note_html(
            r#"<a href="file:///etc/passwd">f</a><a href="smb://attacker/share">s</a><a href="notestation://remote/self/1">n</a>"#,
        );
        assert!(!file_smb.contains("file://"));
        assert!(!file_smb.contains("smb://"));
        assert!(file_smb.contains("notestation://remote/self/1"));

        let css_vectors = sanitize_note_html(
            r#"<div style="position:fixed;top:0;background-image:image-set('x.png' 1x);color:#222">ui</div>"#,
        );
        assert!(!css_vectors.contains("position"));
        assert!(!css_vectors.contains("image-set"));
        assert!(css_vectors.contains("color:#222"));

        let embed_safe = sanitize_note_html(
            r#"<embed type="application/pdf" pdf_ref="f1" src="javascript:alert(1)" /><embed type="application/x-shockwave-flash" src="evil.swf" />"#,
        );
        assert!(embed_safe.contains(r#"pdf_ref="f1""#));
        assert!(!embed_safe.contains("javascript:"));
        assert!(!embed_safe.contains("evil.swf"));
    }

    proptest! {
        #[test]
        fn fuzz_html_sanitize_and_roundtrip(text in "[a-zA-Z0-9 <>\"'&/]{0,200}", checked in any::<bool>()) {
            let safe_text = text.replace('<', "&lt;").replace('>', "&gt;");
            let doc_str = format!(
                r#"<div><script>alert(1)</script><p onclick="bad()">{safe_text}</p><input class="syno-notestation-editor-checkbox{}" type="image" /></div>"#,
                if checked { " syno-notestation-editor-checkbox-checked" } else { "" }
            );
            let sanitized = sanitize_note_html(&doc_str);
            let reparsed = parse_html(&sanitized);
            let serialized_twice = serialize_html(&reparsed);
            prop_assert!(!sanitized.to_ascii_lowercase().contains("<script"));
            prop_assert!(!sanitized.to_ascii_lowercase().contains("onclick="));
            prop_assert_eq!(sanitized, serialized_twice);
        }
    }
}
