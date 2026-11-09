//! Stenora — cross-platform transcription driver.
//!
//! The library contains the timestamp formatter and style resolution, the
//! typed configuration, the playback action vocabulary, the session engine
//! (I/O-free: it reaches the player, pedal and external tools only through
//! traits), the mpv adapter, the Linux pedal reader, silence detection and
//! reduction, background waveform-peak decoding with ffmpeg, queue and batch
//! play-through, the SQLite
//! job/recent/silence/queue store, and the keyboard-first terminal interface
//! with transport, queue, recent and log panes, a file browser, a command line
//! and a help overlay.

pub mod action;
pub mod notify;
pub mod oxt;
pub mod cli;
pub mod clock;
pub mod config;
pub mod domain;
pub mod duration;
pub mod engine;
pub mod eq;
pub mod keymap;
pub mod pedal;
pub mod peaks;
pub mod player;
pub mod proto;
pub mod session;
pub mod silence;
pub mod store;
pub mod style;
pub mod time;
pub mod timestamp;
pub mod tui;

#[cfg(test)]
mod golden_timestamps;
