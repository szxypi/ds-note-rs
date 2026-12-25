//! Embedded vector SVG icon table for `ds-app` (zero emoji/Unicode UI chrome).

pub const fn svg_doc(body: &'static str) -> &'static [u8] {
    body.as_bytes()
}

/// Fluent-proportioned `12x12` SVG for Windows Minimize caption button.
pub const WIN_CAPTION_MIN_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="#000000" stroke-width="1.15" stroke-linecap="round"><line x1="1.25" y1="6" x2="10.75" y2="6"/></svg>"##;
/// Fluent-proportioned `12x12` SVG for Windows Maximize caption button.
pub const WIN_CAPTION_MAX_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="#000000" stroke-width="1.15" stroke-linejoin="round"><rect x="1.5" y="1.5" width="9" height="9" rx="1"/></svg>"##;
/// Fluent-proportioned `12x12` SVG for Windows Restore Down caption button.
pub const WIN_CAPTION_RESTORE_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="#000000" stroke-width="1.15" stroke-linecap="round" stroke-linejoin="round"><rect x="1.5" y="3.5" width="7" height="7" rx="1"/><path d="M3.5 3.5V2.5a1 1 0 0 1 1-1h5a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1h-1"/></svg>"##;
/// Fluent-proportioned `12x12` SVG for Windows Close caption button.
pub const WIN_CAPTION_CLOSE_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="#000000" stroke-width="1.15" stroke-linecap="round"><line x1="1.75" y1="1.75" x2="10.25" y2="10.25"/><line x1="10.25" y1="1.75" x2="1.75" y2="10.25"/></svg>"##;
/// Embedded `12x12` SVG for Fullscreen toggle button.
pub const WIN_CAPTION_FULLSCREEN_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="#000000" stroke-width="1.15" stroke-linecap="round" stroke-linejoin="round"><path d="M1.5 4.25V1.5h2.75M7.75 1.5h2.75v2.75M10.5 7.75v2.75H7.75M4.25 10.5H1.5V7.75"/></svg>"##;

macro_rules! line_icon {
    ($body:literal) => {
        svg_doc(concat!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"##,
            $body,
            "</svg>"
        ))
    };
}

/// All embedded UI SVG icons indexed by virtual asset path.
pub const EXTRA_SVG_ASSETS: &[(&str, &[u8])] = &[
    ("icons/more.svg", line_icon!(r#"<path d="M5 12h.1M12 12h.1M19 12h.1" stroke-width="4"/>"#)),
    ("icons/zen.svg", line_icon!(r#"<path d="M12 4c-2 2.2-3 4.5-3 6.8S10 15 12 17c2-2 3-3.9 3-6.2S14 6.2 12 4z"/><path d="M12 17c-1.6 1.8-4 2.6-6 2-2.2-.7-3.3-3-3-6 2.5-.2 4.6.5 6 1.9M12 17c1.6 1.8 4 2.6 6 2 2.2-.7 3.3-3 3-6-2.5-.2-4.6.5-6 1.9"/>"#)),
    ("icons/filter.svg", line_icon!(r#"<path d="M3 7h4m4 0h10M3 17h10m4 0h4"/><circle cx="9" cy="7" r="2"/><circle cx="15" cy="17" r="2"/>"#)),
    ("icons/sort.svg", line_icon!(r#"<path d="M3 5h12M3 11h8M3 17h5M17 10v10m-4-4 4 4 4-4"/>"#)),
    ("icons/grid.svg", line_icon!(r#"<rect x="3" y="3" width="7" height="7" rx="1"/><rect x="14" y="3" width="7" height="7" rx="1"/><rect x="3" y="14" width="7" height="7" rx="1"/><rect x="14" y="14" width="7" height="7" rx="1"/>"#)),
    ("icons/clock.svg", line_icon!(r#"<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/>"#)),
    ("icons/calendar.svg", line_icon!(r#"<rect x="3" y="5" width="18" height="16" rx="2"/><path d="M7 3v4m10-4v4M3 10h18"/>"#)),
    ("icons/info.svg", line_icon!(r#"<circle cx="12" cy="12" r="9"/><path d="M12 11v5m0-9v.1"/>"#)),
    ("icons/move.svg", line_icon!(r#"<path d="M3 13V6a2 2 0 0 1 2-2h4l3 3h7a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2h-7M2 17h8m-3-3 3 3-3 3"/>"#)),
    ("icons/export.svg", line_icon!(r#"<path d="M12 3v12m-5-5 5 5 5-5M4 15v4a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-4"/>"#)),
    ("icons/server.svg", line_icon!(r#"<rect x="3" y="3" width="18" height="8" rx="2"/><rect x="3" y="13" width="18" height="8" rx="2"/><path d="M7 7h.1M7 17h.1"/>"#)),
    ("icons/history.svg", line_icon!(r#"<path d="M3 11a9 9 0 1 1 2 7M3 4v7h6m3-4v5l3 2"/>"#)),
    ("icons/indent.svg", line_icon!(r#"<path d="M3 4h18M3 20h18M11 9h10m-10 6h10M3 9l3 3-3 3"/>"#)),
    ("icons/outdent.svg", line_icon!(r#"<path d="M3 4h18M3 20h18M11 9h10m-10 6h10M6 9l-3 3 3 3"/>"#)),
    ("icons/rule.svg", line_icon!(r#"<path d="M3 12h18M12 3v5m-2-2 2 2 2-2m-2 15v-5m-2 2 2-2 2 2"/>"#)),
    ("icons/ordered.svg", line_icon!(r#"<path d="M10 5h11M10 12h11M10 19h11M3 5l2-1v5m-2 6a2 2 0 1 1 3 2l-3 3h4"/>"#)),
    ("icons/quote.svg", line_icon!(r#"<path d="M10 6H4v7h5c0 3-2 5-5 5m16-12h-6v7h5c0 3-2 5-5 5"/>"#)),
    ("icons/restore.svg", line_icon!(r#"<path d="M3 10h11a7 7 0 0 1 7 7v2M9 4l-6 6 6 6"/>"#)),
    (
        "icons/close.svg",
        svg_doc(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg>"##),
    ),
    (
        "icons/plus.svg",
        svg_doc(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round"><line x1="12" y1="5" x2="12" y2="19"/><line x1="5" y1="12" x2="19" y2="12"/></svg>"##),
    ),
    (
        "icons/check.svg",
        svg_doc(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><polyline points="20 6 9 17 4 12"/></svg>"##),
    ),
    (
        "icons/chevron-right.svg",
        svg_doc(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="9 18 15 12 9 6"/></svg>"##),
    ),
    (
        "icons/chevron-down.svg",
        svg_doc(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="6 9 12 15 18 9"/></svg>"##),
    ),
    (
        "icons/chevron-up.svg",
        svg_doc(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="18 15 12 9 6 15"/></svg>"##),
    ),
    (
        "icons/chevrons-left.svg",
        svg_doc(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="11 17 6 12 11 7"/><polyline points="18 17 13 12 18 7"/></svg>"##),
    ),
    (
        "icons/chevrons-right.svg",
        svg_doc(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="13 17 18 12 13 7"/><polyline points="6 17 11 12 6 7"/></svg>"##),
    ),
    (
        "icons/undo.svg",
        svg_doc(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 7v6h6"/><path d="M21 17a9 9 0 0 0-9-9 9 9 0 0 0-6 2.3L3 13"/></svg>"##),
    ),
    (
        "icons/redo.svg",
        svg_doc(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 7v6h-6"/><path d="M3 17a9 9 0 0 1 9-9 9 9 0 0 1 6 2.3L21 13"/></svg>"##),
    ),
    (
        "icons/link.svg",
        svg_doc(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/></svg>"##),
    ),
    (
        "icons/code.svg",
        svg_doc(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="16 18 22 12 16 6"/><polyline points="8 6 2 12 8 18"/></svg>"##),
    ),
    (
        "icons/table.svg",
        svg_doc(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="18" height="18" rx="2"/><line x1="3" y1="9" x2="21" y2="9"/><line x1="3" y1="15" x2="21" y2="15"/><line x1="12" y1="3" x2="12" y2="21"/></svg>"##),
    ),
    (
        "icons/list.svg",
        svg_doc(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round"><line x1="8" y1="6" x2="21" y2="6"/><line x1="8" y1="12" x2="21" y2="12"/><line x1="8" y1="18" x2="21" y2="18"/><circle cx="4" cy="6" r="1"/><circle cx="4" cy="12" r="1"/><circle cx="4" cy="18" r="1"/></svg>"##),
    ),
    ("icons/list-compact.svg", line_icon!(r#"<path d="M4 6h16M4 10h16M4 14h16M4 18h16"/>"#)),
    (
        "icons/print.svg",
        svg_doc(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="6 9 6 2 18 2 18 9"/><path d="M6 18H4a2 2 0 0 1-2-2v-5a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2v5a2 2 0 0 1-2 2h-2"/><rect x="6" y="14" width="12" height="8"/></svg>"##),
    ),
    (
        "icons/external.svg",
        svg_doc(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/><polyline points="15 3 21 3 21 9"/><line x1="10" y1="14" x2="21" y2="3"/></svg>"##),
    ),
    (
        "icons/align-left.svg",
        svg_doc(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round"><line x1="17" y1="10" x2="3" y2="10"/><line x1="21" y1="6" x2="3" y2="6"/><line x1="21" y1="14" x2="3" y2="14"/><line x1="17" y1="18" x2="3" y2="18"/></svg>"##),
    ),
    (
        "icons/align-center.svg",
        svg_doc(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round"><line x1="18" y1="10" x2="6" y2="10"/><line x1="21" y1="6" x2="3" y2="6"/><line x1="21" y1="14" x2="3" y2="14"/><line x1="18" y1="18" x2="6" y2="18"/></svg>"##),
    ),
    (
        "icons/align-right.svg",
        svg_doc(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round"><line x1="21" y1="10" x2="7" y2="10"/><line x1="21" y1="6" x2="3" y2="6"/><line x1="21" y1="14" x2="3" y2="14"/><line x1="21" y1="18" x2="7" y2="18"/></svg>"##),
    ),
    (
        "icons/eraser.svg",
        svg_doc(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M20 20H7L3 16a2 2 0 0 1 0-2.83L13.17 3a2 2 0 0 1 2.83 0l5 5a2 2 0 0 1 0 2.83L11.83 20"/></svg>"##),
    ),
    (
        "icons/copy.svg",
        svg_doc(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="9" y="9" width="13" height="13" rx="2" ry="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/></svg>"##),
    ),
    (
        "icons/bell.svg",
        svg_doc(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M18 8A6 6 0 0 0 6 8c0 7-3 9-3 9h18s-3-2-3-9"/><path d="M13.73 21a2 2 0 0 1-3.46 0"/></svg>"##),
    ),
    (
        "icons/image.svg",
        svg_doc(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="18" height="18" rx="2" ry="2"/><circle cx="8.5" cy="8.5" r="1.5"/><polyline points="21 15 16 10 5 21"/></svg>"##),
    ),
    (
        "icons/warning.svg",
        svg_doc(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000000" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M10.29 3.86L1.82 18a2 2 0 0 0 1.71 3h16.94a2 2 0 0 0 1.71-3L13.71 3.86a2 2 0 0 0-3.42 0z"/><line x1="12" y1="9" x2="12" y2="13"/><line x1="12" y1="17" x2="12.01" y2="17"/></svg>"##),
    ),
    ("icons/sliders.svg", line_icon!(r#"<path d="M21 6h-7M10 6H3M21 12h-9M8 12H3M21 18h-5M12 18H3M14 4v4M8 10v4M16 16v4"/>"#)),
    ("icons/palette.svg", line_icon!(r#"<path d="M12 22a1 1 0 0 1 0-20 10 9 0 0 1 10 9 5 5 0 0 1-5 5h-2.25a1.75 1.75 0 0 0-1.4 2.8l.3.4a1.75 1.75 0 0 1-1.4 2.8z"/><circle cx="13.5" cy="6.5" r="0.5"/><circle cx="17.5" cy="10.5" r="0.5"/><circle cx="6.5" cy="12.5" r="0.5"/><circle cx="8.5" cy="7.5" r="0.5"/>"#)),
    ("icons/globe.svg", line_icon!(r#"<circle cx="12" cy="12" r="10"/><path d="M12 2a14.5 14.5 0 0 0 0 20 14.5 14.5 0 0 0 0-20M2 12h20"/>"#)),
    ("icons/cloud.svg", line_icon!(r#"<path d="M17.5 19H9a7 7 0 1 1 6.71-9h1.79a4.5 4.5 0 1 1 0 9Z"/>"#)),
    ("icons/shield.svg", line_icon!(r#"<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/>"#)),
    ("icons/type.svg", line_icon!(r#"<polyline points="4 7 4 4 20 4 20 7"/><line x1="9" y1="20" x2="15" y2="20"/><line x1="12" y1="4" x2="12" y2="20"/>"#)),
    ("icons/monitor.svg", line_icon!(r#"<rect x="2" y="3" width="20" height="14" rx="2"/><line x1="8" y1="21" x2="16" y2="21"/><line x1="12" y1="17" x2="12" y2="21"/>"#)),
    ("icons/folder.svg", line_icon!(r#"<path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"/>"#)),
    ("icons/minus.svg", line_icon!(r#"<line x1="5" y1="12" x2="19" y2="12"/>"#)),
    ("icons/download.svg", line_icon!(r#"<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" y1="15" x2="12" y2="3"/>"#)),
    ("icons/upload.svg", line_icon!(r#"<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="17 8 12 3 7 8"/><line x1="12" y1="3" x2="12" y2="15"/>"#)),
    ("icons/logout.svg", line_icon!(r#"<path d="M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4"/><polyline points="16 17 21 12 16 7"/><line x1="21" y1="12" x2="9" y2="12"/>"#)),
    ("icons/columns.svg", line_icon!(r#"<rect x="3" y="3" width="18" height="18" rx="2"/><line x1="12" y1="3" x2="12" y2="21"/>"#)),
    ("icons/eye.svg", line_icon!(r#"<path d="M2 12s3-7 10-7 10 7 10 7-3 7-10 7-10-7-10-7Z"/><circle cx="12" cy="12" r="3"/>"#)),
    ("icons/chevron-left.svg", line_icon!(r#"<polyline points="15 18 9 12 15 6"/>"#)),
    ("icons/table-row-above.svg", line_icon!(r#"<rect x="3" y="11" width="18" height="10" rx="2"/><line x1="3" y1="16" x2="21" y2="16"/><line x1="12" y1="3" x2="12" y2="8"/><line x1="9.5" y1="5.5" x2="14.5" y2="5.5"/>"#)),
    ("icons/table-row-below.svg", line_icon!(r#"<rect x="3" y="3" width="18" height="10" rx="2"/><line x1="3" y1="8" x2="21" y2="8"/><line x1="12" y1="16" x2="12" y2="21"/><line x1="9.5" y1="18.5" x2="14.5" y2="18.5"/>"#)),
    ("icons/table-row-delete.svg", line_icon!(r#"<rect x="3" y="4" width="18" height="7" rx="1.5"/><path d="M9 15l6 6m0-6-6 6"/>"#)),
    ("icons/table-col-left.svg", line_icon!(r#"<rect x="11" y="3" width="10" height="18" rx="2"/><line x1="16" y1="3" x2="16" y2="21"/><line x1="3" y1="12" x2="8" y2="12"/><line x1="5.5" y1="9.5" x2="5.5" y2="14.5"/>"#)),
    ("icons/table-col-right.svg", line_icon!(r#"<rect x="3" y="3" width="10" height="18" rx="2"/><line x1="8" y1="3" x2="8" y2="21"/><line x1="16" y1="12" x2="21" y2="12"/><line x1="18.5" y1="9.5" x2="18.5" y2="14.5"/>"#)),
    ("icons/table-col-delete.svg", line_icon!(r#"<rect x="4" y="3" width="7" height="18" rx="1.5"/><path d="M15 9l6 6m0-6-6 6"/>"#)),
    ("icons/sparkles.svg", line_icon!(r#"<path d="M12 3l1.8 4.7L18.5 9.5l-4.7 1.8L12 16l-1.8-4.7L5.5 9.5l4.7-1.8z"/><path d="M19 15l.8 2.2L22 18l-2.2.8L19 21l-.8-2.2L16 18l2.2-.8zM5 2l.6 1.4L7 4l-1.4.6L5 6l-.6-1.4L3 4l1.4-.6z"/>"#)),
    ("icons/check-square.svg", line_icon!(r#"<rect x="3" y="3" width="18" height="18" rx="3"/><polyline points="8 12 11 15 16 9"/>"#)),
    ("icons/pause.svg", line_icon!(r#"<rect x="6" y="4" width="4" height="16" rx="1"/><rect x="14" y="4" width="4" height="16" rx="1"/>"#)),
    ("icons/play.svg", line_icon!(r#"<polygon points="6 4 20 12 6 20 6 4"/>"#)),
    ("icons/layers.svg", line_icon!(r#"<polygon points="12 2 2 7 12 12 22 7 12 2"/><polyline points="2 12 12 17 22 12"/><polyline points="2 17 12 22 22 17"/>"#)),
    ("icons/table-transpose.svg", line_icon!(r#"<path d="M4 17V7a2 2 0 0 1 2-2h10"/><path d="M14 2l3 3-3 3"/><path d="M20 7v10a2 2 0 0 1-2 2H8"/><path d="M10 22l-3-3 3-3"/>"#)),
    ("icons/file-pdf.svg", line_icon!(r#"<path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8Z"/><polyline points="14 2 14 8 20 8"/><path d="M8 15h1.5a1.5 1.5 0 0 0 0-3H8v5m4-5v5m0-5h1.2a2 2 0 0 1 0 4H12m4 1v-5h2.5m-2.5 2.5h2"/>"#)),
    ("icons/win-caption-min.svg", WIN_CAPTION_MIN_SVG),
    ("icons/win-caption-max.svg", WIN_CAPTION_MAX_SVG),
    ("icons/win-caption-restore.svg", WIN_CAPTION_RESTORE_SVG),
    ("icons/win-caption-close.svg", WIN_CAPTION_CLOSE_SVG),
    ("icons/win-caption-fullscreen.svg", WIN_CAPTION_FULLSCREEN_SVG),
];

#[cfg(test)]
mod tests {
    use super::EXTRA_SVG_ASSETS;
    use std::collections::HashSet;

    #[test]
    fn extra_svg_assets_include_all_new_icons_without_duplicates() {
        let required = [
            "icons/sliders.svg",
            "icons/palette.svg",
            "icons/globe.svg",
            "icons/cloud.svg",
            "icons/shield.svg",
            "icons/type.svg",
            "icons/monitor.svg",
            "icons/folder.svg",
            "icons/minus.svg",
            "icons/download.svg",
            "icons/upload.svg",
            "icons/logout.svg",
            "icons/columns.svg",
            "icons/eye.svg",
            "icons/list-compact.svg",
            "icons/chevron-left.svg",
            "icons/table-row-above.svg",
            "icons/table-row-below.svg",
            "icons/table-row-delete.svg",
            "icons/table-col-left.svg",
            "icons/table-col-right.svg",
            "icons/table-col-delete.svg",
            "icons/table-transpose.svg",
            "icons/check-square.svg",
            "icons/pause.svg",
            "icons/play.svg",
            "icons/layers.svg",
            "icons/file-pdf.svg",
            "icons/zen.svg",
        ];

        let mut seen = HashSet::new();
        for &(path, bytes) in EXTRA_SVG_ASSETS {
            assert!(seen.insert(path), "duplicate asset path: {path}");
            let svg = std::str::from_utf8(bytes).expect("SVG asset must be valid UTF-8");
            assert!(svg.contains("<svg"), "{path} missing <svg");
            assert!(svg.contains("</svg>"), "{path} missing </svg>");
        }

        for path in required {
            let entry = EXTRA_SVG_ASSETS
                .iter()
                .find(|(asset_path, _)| *asset_path == path);
            assert!(entry.is_some(), "missing required icon: {path}");
            let svg = std::str::from_utf8(entry.unwrap().1).unwrap();
            assert!(svg.contains("<svg") && svg.contains("</svg>"));
        }
    }
}
