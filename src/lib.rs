//! Stenora — cross-platform transcription driver.
//!
//! Foundation only: this crate contains the timestamp formatter whose
//! behaviour is pinned by `fixtures/timestamp-golden.json`. There is no
//! public API yet — the module is hidden and provisional so the golden
//! table can gate changes before the timestamp ticket exposes a CLI
//! surface. Product surfaces (CLI, TUI, engine, database, protocol) arrive
//! with later tickets.

#[doc(hidden)]
pub mod timestamp;

#[cfg(test)]
mod golden_timestamps;
