//! Synology DSM / Note Station protocol client, QuickConnect resolver,
//! TOFU TLS verification, conflict resolution, and pull-after-push sync state machine.

#![forbid(unsafe_code)]

pub mod api;
pub mod api_transfer;
pub mod auth;
pub mod conflict;
pub mod endpoints;
pub mod endpoints_misc;
pub mod endpoints_models;
mod endpoints_note_params;
pub mod endpoints_share;
pub mod engine;
mod engine_batch;
mod engine_pull;
mod engine_pull_guard;
pub mod engine_push;
pub mod quickconnect;
pub mod quickconnect_probe;
pub mod recovery;
mod retry;
pub mod tls;
pub mod transport_crypto;

pub use ds_core;
pub use ds_types;
