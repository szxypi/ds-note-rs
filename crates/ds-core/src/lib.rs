//! Core pure-Rust domain logic for `ds-note-rs`: cryptography, MD5 digests,
//! lossless HTML/snippet processing, `.nsx` archives, Markdown/HTML export,
//! SoA search kernels, and i18n bundles.

#![forbid(unsafe_code)]

pub mod crypto;
pub mod export;
pub mod html;
pub mod html_entities;
pub mod html_parser;
pub mod html_plain;
pub mod html_sanitize;
pub mod i18n;
pub mod i18n_keys;
pub mod markdown;
pub mod md5;
pub mod nsx;
pub mod nsx_import;
pub mod search_kernel;

pub use ds_types;
