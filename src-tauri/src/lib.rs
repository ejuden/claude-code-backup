//! Claude Code Backup — library crate.
//!
//! All non-Tauri logic lives here so it can be unit-tested without a
//! Tauri runtime. The binary in `main.rs` wires this up to the tray UI.

pub mod backup;
pub mod log;
pub mod monitor;
pub mod settings;
