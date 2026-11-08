//! The playback boundary.
//!
//! The engine never runs a process or touches a socket. It drives playback
//! through the [`Player`] trait; [`MpvPlayer`] is the real adapter and
//! [`FakePlayer`] drives deterministic engine tests.

use std::collections::VecDeque;
use std::fmt;
use std::path::{Path, PathBuf};

use crate::time::Millis;

#[cfg(unix)]
mod mpv;
#[cfg(unix)]
pub use mpv::MpvPlayer;

#[cfg(not(unix))]
mod unsupported;
#[cfg(not(unix))]
pub use unsupported::MpvPlayer;

/// A low-level operation for the playback engine.
#[derive(Debug, Clone, PartialEq)]
pub enum PlayerCommand {
    /// Load a file and start playing it.
    Load { path: PathBuf },
    /// Pause or resume.
    SetPause(bool),
    /// Unload the file and stop playback.
    Stop,
    /// Seek to an exact absolute position.
    SeekAbsolute(Millis),
    /// Set the playback rate; pitch correction is the player's job.
    SetSpeed(f64),
    /// Set volume on the reference's 0–100 scale.
    SetVolume(i64),
    /// Set mute.
    SetMute(bool),
    /// Set both loop points, or clear the loop with `None`.
    SetLoop {
        start: Option<Millis>,
        end: Option<Millis>,
    },
    /// Replace the audio filter chain, or clear it with `None`.
    ///
    /// The string is the mpv `af` value; the engine builds it from the
    /// equaliser state.
    SetAudioFilter(Option<String>),
}

/// Why the player stopped a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    Eof,
    Stop,
    Quit,
    Error,
    Redirect,
    Unknown,
}

impl EndReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Eof => "eof",
            Self::Stop => "stop",
            Self::Quit => "quit",
            Self::Error => "error",
            Self::Redirect => "redirect",
            Self::Unknown => "unknown",
        }
    }
}

/// An asynchronous observation from the player.
#[derive(Debug, Clone, PartialEq)]
pub enum PlayerEvent {
    /// The file's total length, or `None` when it becomes unavailable.
    Duration(Option<Millis>),
    /// A new playback position.
    Position(Millis),
    /// Pause state changed.
    Pause(bool),
    /// Rate changed.
    Speed(f64),
    /// Volume changed.
    Volume(i64),
    /// Mute changed.
    Mute(bool),
    /// The file ended for the given reason.
    EndFile {
        reason: EndReason,
        message: Option<String>,
    },
    /// The player process is going away.
    Shutdown,
}

/// The seam the engine uses for playback.
pub trait Player {
    /// Load a file and begin playback.
    fn load(&mut self, path: &Path) -> Result<(), PlayerError>;

    /// Execute one low-level command.
    fn execute(&mut self, command: PlayerCommand) -> Result<(), PlayerError>;

    /// Drain observations that arrived since the last poll.
    fn poll(&mut self) -> Result<Vec<PlayerEvent>, PlayerError>;

    /// Close the player and release its resources.
    fn shutdown(&mut self) -> Result<(), PlayerError>;
}

/// A playback failure.
#[derive(Debug)]
pub enum PlayerError {
    /// The configured binary is not on disk or on `PATH`.
    MissingBinary { binary: PathBuf },
    /// The binary exists but could not be started.
    Spawn {
        binary: PathBuf,
        source: std::io::Error,
    },
    /// The IPC control endpoint did not become available.
    NotReady { socket: PathBuf, detail: String },
    /// An IPC read or write failed.
    Ipc { detail: String },
    /// mpv rejected a command.
    Mpv { command: String, detail: String },
    /// This build has no playback backend for the current platform.
    UnsupportedPlatform,
}

impl PlayerError {
    pub(crate) fn ipc(detail: impl Into<String>) -> Self {
        Self::Ipc {
            detail: detail.into(),
        }
    }
}

impl fmt::Display for PlayerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingBinary { binary } => write!(
                f,
                "cannot find the mpv binary {}; install mpv or pass --mpv PATH",
                binary.display()
            ),
            Self::Spawn { binary, source } => {
                write!(f, "cannot start {}: {source}", binary.display())
            }
            Self::NotReady { socket, detail } => write!(
                f,
                "mpv did not open its control socket {}: {detail}",
                socket.display()
            ),
            Self::Ipc { detail } => write!(f, "mpv control connection failed: {detail}"),
            Self::Mpv { command, detail } => write!(f, "mpv rejected {command}: {detail}"),
            Self::UnsupportedPlatform => {
                f.write_str("playback is not supported on this platform yet")
            }
        }
    }
}

impl std::error::Error for PlayerError {}

/// A scripted player for deterministic engine tests.
#[derive(Debug, Default)]
pub struct FakePlayer {
    events: VecDeque<PlayerEvent>,
    commands: Vec<PlayerCommand>,
    failure: Option<String>,
}

impl FakePlayer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue one observation for the next [`Player::poll`].
    pub fn push(&mut self, event: PlayerEvent) {
        self.events.push_back(event);
    }

    /// Make the next player call fail.
    pub fn fail_next(&mut self, message: impl Into<String>) {
        self.failure = Some(message.into());
    }

    /// Everything the engine asked the player to do, in order.
    pub fn commands(&self) -> &[PlayerCommand] {
        &self.commands
    }

    fn check_failure(&mut self) -> Result<(), PlayerError> {
        match self.failure.take() {
            Some(message) => Err(PlayerError::Ipc { detail: message }),
            None => Ok(()),
        }
    }
}

impl Player for FakePlayer {
    fn load(&mut self, path: &Path) -> Result<(), PlayerError> {
        self.check_failure()?;
        self.commands.push(PlayerCommand::Load {
            path: path.to_path_buf(),
        });
        Ok(())
    }

    fn execute(&mut self, command: PlayerCommand) -> Result<(), PlayerError> {
        self.check_failure()?;
        self.commands.push(command);
        Ok(())
    }

    fn poll(&mut self) -> Result<Vec<PlayerEvent>, PlayerError> {
        self.check_failure()?;
        Ok(self.events.drain(..).collect())
    }

    fn shutdown(&mut self) -> Result<(), PlayerError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_player_records_commands_and_drains_events() {
        let mut player = FakePlayer::new();
        player.load(Path::new("/tmp/a.flac")).expect("load");
        player
            .execute(PlayerCommand::SetPause(true))
            .expect("pause");
        player.push(PlayerEvent::Position(Millis::new(1_000.0)));

        assert_eq!(
            player.commands(),
            &[
                PlayerCommand::Load {
                    path: PathBuf::from("/tmp/a.flac")
                },
                PlayerCommand::SetPause(true)
            ]
        );
        assert_eq!(
            player.poll().expect("poll"),
            vec![PlayerEvent::Position(Millis::new(1_000.0))]
        );
        assert!(player.poll().expect("poll").is_empty());
    }

    #[test]
    fn fake_player_can_fail_the_next_call() {
        let mut player = FakePlayer::new();
        player.fail_next("socket closed");
        let error = player
            .execute(PlayerCommand::Stop)
            .expect_err("injected failure");
        assert!(error.to_string().contains("socket closed"));
        assert!(player.execute(PlayerCommand::Stop).is_ok());
    }
}
