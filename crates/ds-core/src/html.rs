//! Lossless Note Station HTML AST types and element helpers.
//!
//! Preserves Note Station rich elements across round-trips:
//! - Checkboxes (`<input class="syno-notestation-editor-checkbox ...">`)
//! - Inline images (`<img class="syno-notestation-image-object" ref="...">`)
//! - Inline PDF embeds (`<embed type="application/pdf" pdf_ref="...">`)
//! - Charts (`<img class="syno-ns-chart-object" chart-data="..." chart-config="...">`)
//! - Internal `notestation://` links, tables, and `<pre><code>` blocks.

use std::collections::BTreeMap;

pub use crate::html_parser::{parse_html, serialize_html};
pub use crate::html_sanitize::{sanitize_html_doc, sanitize_note_html};

/// Parsed Note Station HTML document tree.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HtmlDocument {
    /// Top-level nodes inside the note body.
    pub nodes: Vec<HtmlNode>,
}

impl Drop for HtmlDocument {
    fn drop(&mut self) {
        // Drain iteratively so deeply nested trees cannot overflow the call stack on drop.
        let mut work = std::mem::take(&mut self.nodes);
        while let Some(node) = work.pop() {
            if let HtmlNode::Element(mut el) = node {
                work.append(&mut el.children);
            }
        }
    }
}

/// Single node in an [`HtmlDocument`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HtmlNode {
    /// HTML element with tag name, attributes, and children.
    Element(HtmlElement),
    /// Plain text node (decoded entities).
    Text(String),
    /// HTML comment (`<!-- ... -->`).
    Comment(String),
}

/// HTML element node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlElement {
    /// Lowercase HTML tag name.
    pub tag: String,
    /// Ordered attribute `(name, value)` pairs.
    pub attrs: Vec<(String, String)>,
    /// Child nodes (empty for void elements).
    pub children: Vec<HtmlNode>,
    /// Whether the element used explicit self-closing syntax or is an HTML void tag.
    pub self_closing: bool,
}

/// Parsed internal Note Station hyperlink target (`notestation://...`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteLinkTarget {
    /// `notestation://remote/self/<note_id>`
    RemoteSelf { note_id: String },
    /// `notestation://remote/smart/<smart_id>/<note_id>`
    RemoteSmart { smart_id: String, note_id: String },
    /// `notestation://local/self/<note_id>`
    LocalSelf { note_id: String },
}

impl NoteLinkTarget {
    /// Parses a `notestation://` URL into a typed [`NoteLinkTarget`].
    ///
    /// # Examples
    ///
    /// ```
    /// use ds_core::html::NoteLinkTarget;
    ///
    /// let target = NoteLinkTarget::parse("notestation://remote/self/1024_abc").unwrap();
    /// assert_eq!(target, NoteLinkTarget::RemoteSelf { note_id: "1024_abc".into() });
    /// ```
    #[must_use]
    pub fn parse(href: &str) -> Option<Self> {
        let rest = href.trim().strip_prefix("notestation://")?;
        let parts: Vec<&str> = rest.split('/').filter(|p| !p.is_empty()).collect();
        match parts.as_slice() {
            ["remote", "self", note_id] => Some(Self::RemoteSelf {
                note_id: (*note_id).to_owned(),
            }),
            ["remote", "smart", smart_id, note_id] => Some(Self::RemoteSmart {
                smart_id: (*smart_id).to_owned(),
                note_id: (*note_id).to_owned(),
            }),
            ["local", "self", note_id] => Some(Self::LocalSelf {
                note_id: (*note_id).to_owned(),
            }),
            _ => None,
        }
    }

    /// Formats the link back into a canonical `notestation://` URI.
    #[must_use]
    pub fn to_uri(&self) -> String {
        match self {
            Self::RemoteSelf { note_id } => format!("notestation://remote/self/{note_id}"),
            Self::RemoteSmart { smart_id, note_id } => {
                format!("notestation://remote/smart/{smart_id}/{note_id}")
            }
            Self::LocalSelf { note_id } => format!("notestation://local/self/{note_id}"),
        }
    }
}

impl HtmlElement {
    /// Creates an empty element with lowercase `tag`.
    #[must_use]
    pub fn new(tag: impl Into<String>) -> Self {
        let tag = tag.into().to_ascii_lowercase();
        let self_closing = is_void_tag(&tag);
        Self {
            tag,
            attrs: Vec::new(),
            children: Vec::new(),
            self_closing,
        }
    }

    /// Creates a Note Station checkbox `<input class="syno-notestation-editor-checkbox ...">`.
    #[must_use]
    pub fn checkbox(checked: bool) -> Self {
        let class = if checked {
            "syno-notestation-editor-checkbox syno-notestation-editor-checkbox-checked"
        } else {
            "syno-notestation-editor-checkbox"
        };
        Self {
            tag: "input".to_owned(),
            attrs: vec![
                ("class".to_owned(), class.to_owned()),
                (
                    "src".to_owned(),
                    "webman/3rdparty/NoteStation/images/transparent.gif".to_owned(),
                ),
                ("type".to_owned(), "image".to_owned()),
            ],
            children: Vec::new(),
            self_closing: true,
        }
    }

    /// Returns the first attribute value matching `name` (case-insensitive).
    #[must_use]
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Inserts or replaces an attribute value.
    pub fn set_attr(&mut self, name: &str, value: impl Into<String>) {
        let value = value.into();
        if let Some((_, existing)) = self
            .attrs
            .iter_mut()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
        {
            *existing = value;
        } else {
            self.attrs.push((name.to_ascii_lowercase(), value));
        }
    }

    /// Returns `true` if the `class` attribute contains `cls`.
    #[must_use]
    pub fn has_class(&self, cls: &str) -> bool {
        self.attr("class")
            .is_some_and(|c| c.split_whitespace().any(|tok| tok == cls))
    }

    /// Returns `true` if this element is a Note Station editor checkbox `<input>`.
    #[must_use]
    pub fn is_syno_checkbox(&self) -> bool {
        self.tag == "input" && self.has_class("syno-notestation-editor-checkbox")
    }

    /// Returns `true` when this Note Station checkbox is checked.
    #[must_use]
    pub fn is_checked(&self) -> bool {
        self.is_syno_checkbox() && self.has_class("syno-notestation-editor-checkbox-checked")
    }

    /// Toggles the checked state on a Note Station checkbox element.
    pub fn set_checked(&mut self, checked: bool) {
        if !self.is_syno_checkbox() {
            return;
        }
        let mut classes: Vec<String> = self
            .attr("class")
            .unwrap_or("")
            .split_whitespace()
            .filter(|c| *c != "syno-notestation-editor-checkbox-checked")
            .map(ToOwned::to_owned)
            .collect();
        if checked {
            classes.push("syno-notestation-editor-checkbox-checked".to_owned());
        }
        self.set_attr("class", classes.join(" "));
    }

    /// Returns the inline image attachment `ref` key if this is a Note Station image.
    #[must_use]
    pub fn syno_image_ref(&self) -> Option<&str> {
        (self.tag == "img" && self.has_class("syno-notestation-image-object"))
            .then(|| self.attr("ref"))
            .flatten()
    }

    /// Returns the inline PDF `pdf_ref` key if this is a Note Station PDF embed.
    #[must_use]
    pub fn embed_pdf_ref(&self) -> Option<&str> {
        (self.tag == "embed")
            .then(|| self.attr("pdf_ref"))
            .flatten()
    }

    /// Returns `true` if this element is a Note Station chart object (`syno-ns-chart-object`).
    #[must_use]
    pub fn is_syno_chart(&self) -> bool {
        self.tag == "img" && self.has_class("syno-ns-chart-object")
    }
}

impl HtmlDocument {
    /// Remaps `notestation://local/self/<local_id>` links to `notestation://remote/self/<remote_id>`.
    pub fn remap_notestation_links(&mut self, id_map: &BTreeMap<String, String>) -> usize {
        remap_nodes(&mut self.nodes, id_map)
    }
}

fn remap_nodes(nodes: &mut [HtmlNode], id_map: &BTreeMap<String, String>) -> usize {
    let mut changed = 0;
    for node in nodes {
        if let HtmlNode::Element(el) = node {
            if el.tag == "a"
                && let Some(href) = el.attr("href")
                && let Some(NoteLinkTarget::LocalSelf { note_id }) = NoteLinkTarget::parse(href)
                && let Some(remote_id) = id_map.get(&note_id)
            {
                let target = NoteLinkTarget::RemoteSelf {
                    note_id: remote_id.clone(),
                };
                el.set_attr("href", target.to_uri());
                changed += 1;
            }
            changed += remap_nodes(&mut el.children, id_map);
        }
    }
    changed
}

pub(crate) fn is_void_tag(tag: &str) -> bool {
    matches!(
        tag,
        "area" | "base" | "br" | "col" | "embed" | "hr" | "img" | "input" | "link" | "meta"
            | "param" | "source" | "track" | "wbr"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkbox_includes_transparent_gif_src() {
        let cb = HtmlElement::checkbox(true);
        assert_eq!(
            cb.attr("src"),
            Some("webman/3rdparty/NoteStation/images/transparent.gif")
        );
        assert!(cb.is_checked());
    }
}
