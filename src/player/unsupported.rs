//! Playback stub for platforms without a backend yet.
//!
//! Windows and macOS playback arrive in a later release; keeping the type
//! present means the rest of the crate compiles and fails with one clear
//! message instead of a platform-specific compile error.

use std::path::Path;

use super::{Player, PlayerCommand, PlayerError, PlayerEvent};

pub struct MpvPlayer;

impl MpvPlayer {
    pub fn launch(_binary: &Path, _runtime_dir: &Path) -> Result<Self, PlayerError> {
        Err(PlayerError::UnsupportedPlatform)
    }
}

impl Player for MpvPlayer {
    fn load(&mut self, _path: &Path) -> Result<(), PlayerError> {
        Err(PlayerError::UnsupportedPlatform)
    }

    fn execute(&mut self, _command: PlayerCommand) -> Result<(), PlayerError> {
        Err(PlayerError::UnsupportedPlatform)
    }

    fn poll(&mut self) -> Result<Vec<PlayerEvent>, PlayerError> {
        Err(PlayerError::UnsupportedPlatform)
    }

    fn shutdown(&mut self) -> Result<(), PlayerError> {
        Ok(())
    }
}
