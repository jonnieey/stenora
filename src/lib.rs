//! Stenora — cross-platform transcription driver.
//!
//! The library contains the timestamp formatter and style resolution, the
//! typed configuration, the playback action vocabulary, the I/O-free session
//! engine and the mpv adapter. The TUI and protocol surfaces arrive with
//! later tickets.

pub mod action;
pub mod cli;
pub mod config;
pub mod duration;
pub mod engine;
pub mod player;
pub mod session;
pub mod store;
pub mod style;
pub mod time;
pub mod timestamp;

#[cfg(test)]
mod golden_timestamps;
