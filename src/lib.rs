//! Stenora — cross-platform transcription driver.
//!
//! The library currently contains the pieces the timestamp command needs: the
//! pure formatter pinned by `fixtures/timestamp-golden.json`, style
//! resolution over the legacy tables, and the `ts` command-line surface.
//! Product surfaces (TUI, engine, protocol, playback) arrive with later
//! tickets.

pub mod cli;
pub mod config;
pub mod duration;
pub mod store;
pub mod style;
pub mod time;
pub mod timestamp;

#[cfg(test)]
mod golden_timestamps;
