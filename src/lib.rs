//! Stenora — cross-platform transcription driver.
//!
//! Foundation only: this crate currently contains the timestamp rendering
//! module whose behaviour is pinned by `fixtures/timestamp-golden.json`.
//! Product surfaces (CLI, TUI, engine, database, protocol) are not
//! implemented yet.

pub mod timestamp;
