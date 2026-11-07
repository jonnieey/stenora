//! Session state and action dispatch.
//!
//! The engine performs no I/O. It owns the observable playback state and
//! reaches the outside world only through a [`Player`]. One entry point,
//! [`Engine::handle`], accepts a [`Command`] and returns the resulting
//! [`Event`]s.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::action::{Action, MAX_RATE, MIN_RATE};
use crate::player::{EndReason, Player, PlayerCommand, PlayerError};
use crate::time::Millis;

/// The player's observable state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackState {
    Idle,
    Playing,
    Paused,
    Stopped,
    Ended,
}

impl fmt::Display for PlaybackState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Idle => "idle",
            Self::Playing => "playing",
            Self::Paused => "paused",
            Self::Stopped => "stopped",
            Self::Ended => "ended",
        };
        f.write_str(name)
    }
}

/// Everything a caller needs to render the session.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Status {
    pub path: Option<String>,
    pub state: PlaybackState,
    pub position_ms: f64,
    pub duration_ms: Option<f64>,
    pub rate: f64,
    pub volume: i64,
    pub muted: bool,
    pub loop_start_ms: Option<f64>,
    pub loop_end_ms: Option<f64>,
}

/// A change a session driver should show or a script should consume.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// A file was loaded.
    File { path: String },
    /// Playback state changed.
    State { state: PlaybackState },
    /// Position changed, with the duration when known.
    Position {
        position_ms: f64,
        duration_ms: Option<f64>,
    },
    /// The file's length became known.
    Duration { duration_ms: f64 },
    /// The playback rate changed.
    Rate { rate: f64 },
    /// Volume or mute changed.
    Volume { volume: i64, muted: bool },
    /// Loop points changed.
    Loop {
        start_ms: Option<f64>,
        end_ms: Option<f64>,
    },
    /// The file ended; `reason` is the player's reason string.
    Ended { reason: String },
    /// A non-fatal session error.
    Error { message: String },
    /// The complete state, for an explicit status request.
    Status {
        #[serde(flatten)]
        status: Status,
    },
}

/// One input to the engine.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Open a local media file and start playing.
    Open(PathBuf),
    /// Dispatch one playback action.
    Action(Action),
    /// Drain asynchronous player observations.
    Poll,
    /// Emit the current status.
    Status,
}

/// The session state machine.
pub struct Engine<P: Player> {
    player: P,
    media: Option<PathBuf>,
    state: PlaybackState,
    position: Millis,
    duration: Option<Millis>,
    rate: f64,
    volume: i64,
    muted: bool,
    loop_start: Option<Millis>,
    loop_end: Option<Millis>,
}

impl<P: Player> Engine<P> {
    pub fn new(player: P, initial_volume: i64) -> Self {
        Self {
            player,
            media: None,
            state: PlaybackState::Idle,
            position: Millis::ZERO,
            duration: None,
            rate: 1.0,
            volume: initial_volume.clamp(0, 100),
            muted: false,
            loop_start: None,
            loop_end: None,
        }
    }

    /// The single engine entry point.
    pub fn handle(&mut self, command: Command) -> Result<Vec<Event>, EngineError> {
        match command {
            Command::Open(path) => self.open(path),
            Command::Action(action) => self.dispatch(action),
            Command::Poll => self.poll_player(),
            Command::Status => Ok(vec![Event::Status {
                status: self.status(),
            }]),
        }
    }

    /// The current observable state.
    pub fn status(&self) -> Status {
        Status {
            path: self.media.as_ref().map(|path| path.display().to_string()),
            state: self.state,
            position_ms: self.position.as_f64(),
            duration_ms: self.duration.map(Millis::as_f64),
            rate: self.rate,
            volume: self.volume,
            muted: self.muted,
            loop_start_ms: self.loop_start.map(Millis::as_f64),
            loop_end_ms: self.loop_end.map(Millis::as_f64),
        }
    }

    fn open(&mut self, path: PathBuf) -> Result<Vec<Event>, EngineError> {
        let mut events = vec![Event::File {
            path: path.display().to_string(),
        }];
        events.extend(self.start_file(&path)?);
        Ok(events)
    }

    /// Load a file at the beginning and reset per-file playback state.
    fn start_file(&mut self, path: &Path) -> Result<Vec<Event>, EngineError> {
        self.player.load(path)?;

        self.media = Some(path.to_path_buf());
        self.state = PlaybackState::Playing;
        self.position = Millis::ZERO;
        self.duration = None;
        self.rate = 1.0;
        self.muted = false;
        self.loop_start = None;
        self.loop_end = None;

        self.player.execute(PlayerCommand::SetVolume(self.volume))?;
        self.player.execute(PlayerCommand::SetSpeed(self.rate))?;
        self.player.execute(PlayerCommand::SetMute(self.muted))?;
        self.player.execute(PlayerCommand::SetLoop {
            start: None,
            end: None,
        })?;

        Ok(vec![
            Event::State { state: self.state },
            self.position_event(),
            Event::Rate { rate: self.rate },
            Event::Volume {
                volume: self.volume,
                muted: self.muted,
            },
            self.loop_event(),
        ])
    }

    fn dispatch(&mut self, action: Action) -> Result<Vec<Event>, EngineError> {
        match action {
            Action::Play => self.play(),
            Action::Pause => self.pause(),
            Action::PlayPause => match self.state {
                PlaybackState::Playing => self.pause(),
                PlaybackState::Paused => self.play(),
                PlaybackState::Stopped | PlaybackState::Ended => self.play(),
                PlaybackState::Idle => Err(EngineError::NoFile),
            },
            Action::Stop => self.stop(),
            Action::Seek { position } => self.seek(position),
            Action::Jump { by } => {
                let target = Millis::new(self.position.as_f64() + by.as_millis().as_f64());
                self.seek(target)
            }
            Action::SetRate { rate } => self.set_rate(rate),
            Action::AdjustRate { delta } => self.set_rate(self.rate + delta),
            Action::SetVolume { volume } => self.set_volume(volume),
            Action::AdjustVolume { delta } => self.set_volume(self.volume + delta),
            Action::SetMute { muted } => self.set_mute(muted),
            Action::ToggleMute => self.set_mute(!self.muted),
            Action::SetLoop { start, end } => self.set_loop(start, end),
            Action::MarkLoopStart => self.mark_loop_start(),
            Action::MarkLoopEnd => self.mark_loop_end(),
            Action::ClearLoop => self.clear_loop(),
        }
    }

    fn play(&mut self) -> Result<Vec<Event>, EngineError> {
        let path = self.media.clone().ok_or(EngineError::NoFile)?;
        let mut events = Vec::new();

        if matches!(
            self.state,
            PlaybackState::Stopped | PlaybackState::Ended | PlaybackState::Idle
        ) {
            return self.start_file(&path);
        }

        self.player.execute(PlayerCommand::SetPause(false))?;
        self.state = PlaybackState::Playing;
        events.push(Event::State { state: self.state });
        Ok(events)
    }

    fn pause(&mut self) -> Result<Vec<Event>, EngineError> {
        if self.state != PlaybackState::Playing {
            return Ok(vec![Event::State { state: self.state }]);
        }
        self.player.execute(PlayerCommand::SetPause(true))?;
        self.state = PlaybackState::Paused;
        Ok(vec![Event::State { state: self.state }])
    }

    fn stop(&mut self) -> Result<Vec<Event>, EngineError> {
        if !matches!(self.state, PlaybackState::Playing | PlaybackState::Paused) {
            return Ok(vec![Event::State { state: self.state }]);
        }

        self.player.execute(PlayerCommand::Stop)?;
        self.player.execute(PlayerCommand::SetLoop {
            start: None,
            end: None,
        })?;
        self.state = PlaybackState::Stopped;
        self.position = Millis::ZERO;
        self.loop_start = None;
        self.loop_end = None;

        Ok(vec![
            Event::State { state: self.state },
            self.position_event(),
            self.loop_event(),
        ])
    }

    fn seek(&mut self, target: Millis) -> Result<Vec<Event>, EngineError> {
        let mut events = Vec::new();
        if self.state == PlaybackState::Ended {
            // Seeking after the end is a normal transcription move; reload
            // the file rather than leaving the control surface broken.
            events.extend(self.play()?);
        } else {
            self.ensure_loaded()?;
        }
        let target = self.clamp_to_duration(target);
        self.player.execute(PlayerCommand::SeekAbsolute(target))?;
        self.position = target;
        events.push(self.position_event());
        Ok(events)
    }

    fn set_rate(&mut self, rate: f64) -> Result<Vec<Event>, EngineError> {
        if !rate.is_finite() || !(MIN_RATE..=MAX_RATE).contains(&rate) {
            return Err(EngineError::InvalidRate { rate });
        }
        self.player.execute(PlayerCommand::SetSpeed(rate))?;
        self.rate = rate;
        Ok(vec![Event::Rate { rate: self.rate }])
    }

    fn set_volume(&mut self, volume: i64) -> Result<Vec<Event>, EngineError> {
        self.volume = volume.clamp(0, 100);
        self.player.execute(PlayerCommand::SetVolume(self.volume))?;
        Ok(vec![Event::Volume {
            volume: self.volume,
            muted: self.muted,
        }])
    }

    fn set_mute(&mut self, muted: bool) -> Result<Vec<Event>, EngineError> {
        self.muted = muted;
        self.player.execute(PlayerCommand::SetMute(muted))?;
        Ok(vec![Event::Volume {
            volume: self.volume,
            muted: self.muted,
        }])
    }

    fn set_loop(&mut self, start: Millis, end: Millis) -> Result<Vec<Event>, EngineError> {
        self.ensure_loaded()?;
        if end <= start {
            return Err(EngineError::InvalidLoop { start, end });
        }
        if let Some(duration) = self.duration {
            if end > duration {
                return Err(EngineError::LoopPastEnd { end, duration });
            }
        }

        self.player.execute(PlayerCommand::SetLoop {
            start: Some(start),
            end: Some(end),
        })?;
        self.loop_start = Some(start);
        self.loop_end = Some(end);
        Ok(vec![self.loop_event()])
    }

    fn mark_loop_start(&mut self) -> Result<Vec<Event>, EngineError> {
        self.ensure_loaded()?;
        self.loop_start = Some(self.position);
        self.loop_end = None;
        self.player.execute(PlayerCommand::SetLoop {
            start: None,
            end: None,
        })?;
        Ok(vec![self.loop_event()])
    }

    fn mark_loop_end(&mut self) -> Result<Vec<Event>, EngineError> {
        self.ensure_loaded()?;
        let start = self.loop_start.ok_or(EngineError::LoopStartMissing)?;
        let end = self.position;
        if end <= start {
            return Err(EngineError::InvalidLoop { start, end });
        }
        self.player.execute(PlayerCommand::SetLoop {
            start: Some(start),
            end: Some(end),
        })?;
        self.loop_end = Some(end);
        Ok(vec![self.loop_event()])
    }

    fn clear_loop(&mut self) -> Result<Vec<Event>, EngineError> {
        self.loop_start = None;
        self.loop_end = None;
        self.player.execute(PlayerCommand::SetLoop {
            start: None,
            end: None,
        })?;
        Ok(vec![self.loop_event()])
    }

    fn ensure_loaded(&self) -> Result<(), EngineError> {
        match self.state {
            PlaybackState::Playing | PlaybackState::Paused => Ok(()),
            _ => Err(EngineError::NotPlaying { state: self.state }),
        }
    }

    fn clamp_to_duration(&self, position: Millis) -> Millis {
        let max = self.duration.map(Millis::as_f64).unwrap_or(f64::INFINITY);
        Millis::new(position.as_f64().clamp(0.0, max))
    }

    fn position_event(&self) -> Event {
        Event::Position {
            position_ms: self.position.as_f64(),
            duration_ms: self.duration.map(Millis::as_f64),
        }
    }

    fn loop_event(&self) -> Event {
        Event::Loop {
            start_ms: self.loop_start.map(Millis::as_f64),
            end_ms: self.loop_end.map(Millis::as_f64),
        }
    }

    fn poll_player(&mut self) -> Result<Vec<Event>, EngineError> {
        let observations = self.player.poll()?;
        let mut events = Vec::new();

        for observation in observations {
            match observation {
                crate::player::PlayerEvent::Duration(Some(duration)) => {
                    if self.duration != Some(duration) {
                        self.duration = Some(duration);
                        events.push(Event::Duration {
                            duration_ms: duration.as_f64(),
                        });
                    }
                }
                crate::player::PlayerEvent::Duration(None) => {
                    self.duration = None;
                }
                crate::player::PlayerEvent::Position(position) => {
                    // Late position events after stop/end must not overwrite
                    // the deliberate zero or the end-of-file position.
                    if !matches!(self.state, PlaybackState::Playing | PlaybackState::Paused) {
                        continue;
                    }
                    if !nearly_equal(self.position, position) {
                        self.position = position;
                        events.push(Event::Position {
                            position_ms: position.as_f64(),
                            duration_ms: self.duration.map(Millis::as_f64),
                        });
                    }
                }
                crate::player::PlayerEvent::Pause(paused) => {
                    if matches!(self.state, PlaybackState::Playing | PlaybackState::Paused) {
                        let state = if paused {
                            PlaybackState::Paused
                        } else {
                            PlaybackState::Playing
                        };
                        if state != self.state {
                            self.state = state;
                            events.push(Event::State { state });
                        }
                    }
                }
                crate::player::PlayerEvent::Speed(speed) => {
                    if speed != self.rate {
                        self.rate = speed;
                        events.push(Event::Rate { rate: speed });
                    }
                }
                crate::player::PlayerEvent::Volume(volume) => {
                    if volume != self.volume {
                        self.volume = volume;
                        events.push(Event::Volume {
                            volume: self.volume,
                            muted: self.muted,
                        });
                    }
                }
                crate::player::PlayerEvent::Mute(muted) => {
                    if muted != self.muted {
                        self.muted = muted;
                        events.push(Event::Volume {
                            volume: self.volume,
                            muted: self.muted,
                        });
                    }
                }
                crate::player::PlayerEvent::EndFile { reason, message } => {
                    events.extend(self.end_file(reason, message));
                }
                crate::player::PlayerEvent::Shutdown => {
                    if !matches!(self.state, PlaybackState::Stopped | PlaybackState::Ended) {
                        self.state = PlaybackState::Stopped;
                        events.push(Event::Error {
                            message: "the mpv process exited unexpectedly".to_string(),
                        });
                        events.push(Event::State { state: self.state });
                    }
                }
            }
        }

        Ok(events)
    }

    fn end_file(&mut self, reason: EndReason, message: Option<String>) -> Vec<Event> {
        match reason {
            EndReason::Eof => {
                self.state = PlaybackState::Ended;
                if let Some(duration) = self.duration {
                    self.position = duration;
                }
                let mut events = vec![self.position_event()];
                events.push(Event::Ended {
                    reason: reason.as_str().to_string(),
                });
                events.push(Event::State { state: self.state });
                events
            }
            EndReason::Error => {
                self.state = PlaybackState::Stopped;
                let detail = message.unwrap_or_else(|| "playback failed".to_string());
                vec![
                    Event::Error { message: detail },
                    Event::State { state: self.state },
                ]
            }
            EndReason::Stop | EndReason::Quit | EndReason::Redirect | EndReason::Unknown => {
                if !matches!(self.state, PlaybackState::Stopped | PlaybackState::Ended) {
                    self.state = PlaybackState::Stopped;
                    self.position = Millis::ZERO;
                    vec![Event::State { state: self.state }, self.position_event()]
                } else {
                    Vec::new()
                }
            }
        }
    }
}

impl<P: Player> Drop for Engine<P> {
    fn drop(&mut self) {
        let _ = self.player.shutdown();
    }
}

fn nearly_equal(left: Millis, right: Millis) -> bool {
    (left.as_f64() - right.as_f64()).abs() < 0.5
}

/// A failure the session driver must report.
#[derive(Debug)]
pub enum EngineError {
    Player(PlayerError),
    NoFile,
    NotPlaying { state: PlaybackState },
    InvalidRate { rate: f64 },
    InvalidLoop { start: Millis, end: Millis },
    LoopPastEnd { end: Millis, duration: Millis },
    LoopStartMissing,
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Player(error) => write!(f, "{error}"),
            Self::NoFile => f.write_str("no file is open; run `stenora play FILE`"),
            Self::NotPlaying { state } => {
                write!(f, "no file is playing (state: {state})")
            }
            Self::InvalidRate { rate } => write!(
                f,
                "rate must be between {MIN_RATE} and {MAX_RATE}, found {rate}"
            ),
            Self::InvalidLoop { start, end } => write!(
                f,
                "loop end ({} ms) must be after loop start ({} ms)",
                end.as_f64(),
                start.as_f64()
            ),
            Self::LoopPastEnd { end, duration } => write!(
                f,
                "loop end ({} ms) is past the end of the file ({} ms)",
                end.as_f64(),
                duration.as_f64()
            ),
            Self::LoopStartMissing => f.write_str("mark a loop start before marking the loop end"),
        }
    }
}

impl std::error::Error for EngineError {}

impl From<PlayerError> for EngineError {
    fn from(error: PlayerError) -> Self {
        Self::Player(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::{FakePlayer, PlayerEvent};

    fn engine() -> Engine<FakePlayer> {
        Engine::new(FakePlayer::new(), 100)
    }

    fn opened() -> Engine<FakePlayer> {
        let mut engine = engine();
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");
        engine
            .player_mut_for_test()
            .push(PlayerEvent::Duration(Some(Millis::new(6_000.0))));
        engine.handle(Command::Poll).expect("duration");
        engine
            .handle(Command::Action(Action::Seek {
                position: Millis::new(3_000.0),
            }))
            .expect("position");
        engine
    }

    impl Engine<FakePlayer> {
        fn player_mut_for_test(&mut self) -> &mut FakePlayer {
            &mut self.player
        }
    }

    fn states(events: &[Event]) -> Vec<PlaybackState> {
        events
            .iter()
            .filter_map(|event| match event {
                Event::State { state } => Some(*state),
                _ => None,
            })
            .collect()
    }

    fn positions(events: &[Event]) -> Vec<f64> {
        events
            .iter()
            .filter_map(|event| match event {
                Event::Position { position_ms, .. } => Some(*position_ms),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn opening_a_file_reports_it_and_starts_playing() {
        let mut engine = engine();
        let events = engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");

        assert_eq!(
            events[0],
            Event::File {
                path: "/media/tone.flac".to_string()
            }
        );
        assert_eq!(states(&events), vec![PlaybackState::Playing]);
        assert_eq!(engine.status().state, PlaybackState::Playing);
        assert_eq!(engine.status().rate, 1.0);
        assert_eq!(engine.status().volume, 100);
    }

    #[test]
    fn play_pause_and_stop_change_state() {
        let mut engine = engine();
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");

        let paused = engine
            .handle(Command::Action(Action::PlayPause))
            .expect("pause");
        assert_eq!(states(&paused), vec![PlaybackState::Paused]);

        let resumed = engine
            .handle(Command::Action(Action::PlayPause))
            .expect("resume");
        assert_eq!(states(&resumed), vec![PlaybackState::Playing]);

        let stopped = engine.handle(Command::Action(Action::Stop)).expect("stop");
        assert!(states(&stopped).contains(&PlaybackState::Stopped));
        assert_eq!(positions(&stopped), vec![0.0]);

        let replayed = engine
            .handle(Command::Action(Action::Play))
            .expect("replay after stop");
        assert!(states(&replayed).contains(&PlaybackState::Playing));
        assert_eq!(positions(&replayed), vec![0.0]);
    }

    #[test]
    fn duration_and_position_arrive_from_the_player() {
        let mut engine = engine();
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");
        engine
            .player_mut_for_test()
            .push(PlayerEvent::Duration(Some(Millis::new(6_000.0))));
        engine
            .player_mut_for_test()
            .push(PlayerEvent::Position(Millis::new(1_250.0)));

        let events = engine.handle(Command::Poll).expect("poll");

        assert!(events.contains(&Event::Duration {
            duration_ms: 6_000.0
        }));
        assert!(events.contains(&Event::Position {
            position_ms: 1_250.0,
            duration_ms: Some(6_000.0)
        }));
        assert_eq!(engine.status().position_ms, 1_250.0);
        assert_eq!(engine.status().duration_ms, Some(6_000.0));
    }

    #[test]
    fn absolute_seek_and_relative_jump_are_clamped_to_the_file() {
        let mut engine = opened();

        let beyond_end = engine
            .handle(Command::Action(Action::Seek {
                position: Millis::new(99_000.0),
            }))
            .expect("seek");
        assert_eq!(positions(&beyond_end), vec![6_000.0]);

        let before_start = engine
            .handle(Command::Action(Action::Jump {
                by: crate::time::Secs::new(-99.0),
            }))
            .expect("jump");
        assert_eq!(positions(&before_start), vec![0.0]);
    }

    #[test]
    fn rate_volume_and_mute_are_reported() {
        let mut engine = opened();

        let rate = engine
            .handle(Command::Action(Action::SetRate { rate: 1.5 }))
            .expect("rate");
        assert_eq!(rate, vec![Event::Rate { rate: 1.5 }]);

        let volume = engine
            .handle(Command::Action(Action::AdjustVolume { delta: -30 }))
            .expect("volume");
        assert_eq!(
            volume,
            vec![Event::Volume {
                volume: 70,
                muted: false
            }]
        );

        let muted = engine
            .handle(Command::Action(Action::ToggleMute))
            .expect("mute");
        assert_eq!(
            muted,
            vec![Event::Volume {
                volume: 70,
                muted: true
            }]
        );
    }

    #[test]
    fn invalid_rate_is_rejected_before_reaching_the_player() {
        let mut engine = opened();
        let error = engine
            .handle(Command::Action(Action::SetRate { rate: 9.0 }))
            .expect_err("rate too high");
        assert!(matches!(error, EngineError::InvalidRate { .. }));
    }

    #[test]
    fn loop_points_are_validated_and_can_be_cleared() {
        let mut engine = opened();

        let set = engine
            .handle(Command::Action(Action::SetLoop {
                start: Millis::new(1_000.0),
                end: Millis::new(2_000.0),
            }))
            .expect("set loop");
        assert_eq!(
            set,
            vec![Event::Loop {
                start_ms: Some(1_000.0),
                end_ms: Some(2_000.0)
            }]
        );

        let past_end = engine
            .handle(Command::Action(Action::SetLoop {
                start: Millis::new(1_000.0),
                end: Millis::new(7_000.0),
            }))
            .expect_err("past end");
        assert!(matches!(past_end, EngineError::LoopPastEnd { .. }));

        let cleared = engine
            .handle(Command::Action(Action::ClearLoop))
            .expect("clear loop");
        assert_eq!(
            cleared,
            vec![Event::Loop {
                start_ms: None,
                end_ms: None
            }]
        );
    }

    #[test]
    fn loop_marks_use_the_current_position() {
        let mut engine = opened();

        let start = engine
            .handle(Command::Action(Action::MarkLoopStart))
            .expect("loop start");
        assert_eq!(
            start,
            vec![Event::Loop {
                start_ms: Some(3_000.0),
                end_ms: None
            }]
        );

        engine
            .handle(Command::Action(Action::Seek {
                position: Millis::new(4_000.0),
            }))
            .expect("move");

        let end = engine
            .handle(Command::Action(Action::MarkLoopEnd))
            .expect("loop end");
        assert_eq!(
            end,
            vec![Event::Loop {
                start_ms: Some(3_000.0),
                end_ms: Some(4_000.0)
            }]
        );
    }

    #[test]
    fn loop_end_without_a_start_is_rejected() {
        let mut engine = opened();
        let error = engine
            .handle(Command::Action(Action::MarkLoopEnd))
            .expect_err("no start");
        assert!(matches!(error, EngineError::LoopStartMissing));
    }

    #[test]
    fn end_of_file_is_reported_as_an_event_and_moves_to_the_end() {
        let mut engine = opened();
        engine.player_mut_for_test().push(PlayerEvent::EndFile {
            reason: EndReason::Eof,
            message: None,
        });

        let events = engine.handle(Command::Poll).expect("poll");

        assert!(events.contains(&Event::Ended {
            reason: "eof".to_string()
        }));
        assert!(states(&events).contains(&PlaybackState::Ended));
        assert_eq!(positions(&events), vec![6_000.0]);
        assert_eq!(engine.status().state, PlaybackState::Ended);
    }

    #[test]
    fn seeking_after_end_reloads_the_file() {
        let mut engine = opened();
        engine.player_mut_for_test().push(PlayerEvent::EndFile {
            reason: EndReason::Eof,
            message: None,
        });
        engine.handle(Command::Poll).expect("end");

        let events = engine
            .handle(Command::Action(Action::Seek {
                position: Millis::new(1_000.0),
            }))
            .expect("seek after end");

        assert!(states(&events).contains(&PlaybackState::Playing));
        assert_eq!(positions(&events).last(), Some(&1_000.0));
        assert_eq!(engine.status().state, PlaybackState::Playing);
        assert_eq!(engine.status().position_ms, 1_000.0);
    }

    #[test]
    fn a_late_position_after_end_does_not_overwrite_the_end_position() {
        let mut engine = opened();
        engine.player_mut_for_test().push(PlayerEvent::EndFile {
            reason: EndReason::Eof,
            message: None,
        });
        engine.handle(Command::Poll).expect("end");
        engine
            .player_mut_for_test()
            .push(PlayerEvent::Position(Millis::ZERO));

        let events = engine.handle(Command::Poll).expect("late position");

        assert!(events.is_empty(), "{events:?}");
        assert_eq!(engine.status().position_ms, 6_000.0);
    }

    #[test]
    fn an_external_stop_moves_the_session_to_zero() {
        let mut engine = opened();
        engine.player_mut_for_test().push(PlayerEvent::EndFile {
            reason: EndReason::Stop,
            message: None,
        });

        let events = engine.handle(Command::Poll).expect("stop event");

        assert!(states(&events).contains(&PlaybackState::Stopped));
        assert_eq!(positions(&events), vec![0.0]);
        assert_eq!(engine.status().position_ms, 0.0);
    }

    #[test]
    fn stop_does_not_duplicate_the_end_event() {
        let mut engine = engine();
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");
        engine.handle(Command::Action(Action::Stop)).expect("stop");
        engine.player_mut_for_test().push(PlayerEvent::EndFile {
            reason: EndReason::Stop,
            message: None,
        });

        let events = engine.handle(Command::Poll).expect("poll");
        assert!(
            events
                .iter()
                .all(|event| !matches!(event, Event::Ended { .. })),
            "{events:?}"
        );
    }

    #[test]
    fn player_failure_is_returned_as_a_typed_error() {
        let mut engine = engine();
        engine.player_mut_for_test().fail_next("socket closed");
        let error = engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect_err("player failure");
        assert!(error.to_string().contains("socket closed"));
    }

    #[test]
    fn status_contains_file_position_duration_and_state() {
        let mut engine = opened();
        let events = engine.handle(Command::Status).expect("status");
        match &events[0] {
            Event::Status { status } => {
                assert_eq!(status.path.as_deref(), Some("/media/tone.flac"));
                assert_eq!(status.state, PlaybackState::Playing);
                assert_eq!(status.position_ms, 3_000.0);
                assert_eq!(status.duration_ms, Some(6_000.0));
            }
            other => panic!("expected status, got {other:?}"),
        }
    }
}
