//! Safe Rust + GPUI 0.3.0 desktop client library for Synology Note Station (`ds-app`).
//!
//! Enforces `#![forbid(unsafe_code)]` across all UI, state, tray, and theme modules.

#![forbid(unsafe_code)]

pub mod ai_i18n;
pub mod ai_ops;
pub mod ai_state;
pub mod assets;
pub mod assets_icons;
pub mod demo_seed;
pub mod demo_store;
pub mod demo_store_helpers;
pub mod error_ui;
pub mod i18n_ui;
pub mod markdown_edit;
pub mod markdown_syntax;
pub mod note_list_cache;
pub mod pdf_cache;
pub mod pdf_render;
pub mod plain_text;
pub mod rich_find;
pub mod rich_html;
pub(crate) mod rich_html_frames;
pub(crate) mod rich_html_scan;
pub mod rich_html_write;
pub mod rich_input_rules;
pub mod rich_markdown;
pub(crate) mod rich_markdown_parse;
pub mod rich_model;
pub mod rich_ops;
pub mod rich_selection;
pub mod rich_table;
pub mod rich_undo;
pub mod shortcuts;
pub mod sidebar_tree;
pub(crate) mod sidebar_tree_build;
pub mod single_instance;
pub mod state;
pub mod state_actions;
pub mod state_export;
pub mod state_nav;
pub mod state_ops;
pub mod state_ops_crypto;
pub mod state_ops_editor;
pub mod state_sync_actions;
pub mod state_types;
pub mod text_input;
pub mod text_input_elem;
pub mod text_input_handler;
pub mod text_input_keys;
pub(crate) mod text_input_runs;
pub mod text_input_utf16;
pub mod theme;
pub mod theme_fonts;
pub mod theme_palettes;
pub(crate) mod theme_palettes_immersive;
pub mod tray;
pub mod views;
pub mod web_clip_ops;
pub mod web_clip_state;
