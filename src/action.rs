//! The single verb vocabulary for playback.
//!
//! Keyboard bindings, pedal bindings, `:` commands and protocol handlers all
//! resolve to one [`Action`], and the engine has one dispatcher for it. This
//! module only describes the vocabulary and parses the command-line spelling;
//! it performs no I/O and never touches the player.

use std::fmt;

use crate::duration::{parse_offset, parse_position};
use crate::time::{Millis, Secs};

/// The slowest and fastest rates the command line accepts.
///
/// The reference's `INSTANTSPEED` (0.75) and ordinary notches sit well inside
/// this range. mpv itself accepts 0.01–100; keeping a narrower range keeps a
/// stray `rate 100` from making the audio unintelligible.
pub const MIN_RATE: f64 = 0.1;
pub const MAX_RATE: f64 = 4.0;

/// One `faster`/`slower` notch.
pub const DEFAULT_RATE_STEP: f64 = 0.25;

/// One playback command.
///
/// `Jump` uses a signed offset so backward and forward jumps cannot drift into
/// two separately implemented actions. `Set*` and `Adjust*` are separate
/// because an absolute value and a delta have different failure modes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    /// Start or resume playback.
    Play,
    /// Pause playback, keeping the position.
    Pause,
    /// Play when paused or stopped, pause when playing.
    PlayPause,
    /// Stop playback and unload the file.
    Stop,
    /// Seek to an absolute position.
    Seek { position: Millis },
    /// Jump by a signed offset from the current position.
    Jump { by: Secs },
    /// Set an absolute rate.
    SetRate { rate: f64 },
    /// Add a delta to the current rate.
    AdjustRate { delta: f64 },
    /// Set an absolute volume, in the reference's 0–100 scale.
    SetVolume { volume: i64 },
    /// Add a delta to the current volume.
    AdjustVolume { delta: i64 },
    /// Set mute on or off.
    SetMute { muted: bool },
    /// Flip mute.
    ToggleMute,
    /// Set both loop points.
    SetLoop { start: Millis, end: Millis },
    /// Mark the current position as the loop start.
    MarkLoopStart,
    /// Mark the current position as the loop end and activate the loop.
    MarkLoopEnd,
    /// Remove the loop points.
    ClearLoop,
    /// Toggle the enlarged time display requested by the Writer zoom macro.
    ToggleZoom,
    /// Mark the current job finished (the Writer `mark` macro).
    MarkFinished,
    /// Detect silences in the current file and register them.
    DetectSilences,
    /// Show the silences registered for the current file.
    ListSilences,
    /// Seek to the reference's jump point for the previous silence.
    PreviousSilence,
    /// Seek to the reference's jump point for the next silence.
    NextSilence,
    /// Seek to the start of the 1-based silence in the registered list.
    JumpToSilence { index: usize },
    /// Turn automatic silence skipping on or off.
    SetSilenceJump { enabled: bool },
    /// Flip automatic silence skipping.
    ToggleSilenceJump,
    /// Write a reduced copy of the current file, with gaps capped at
    /// `max_seconds` (or the configured default when `None`).
    ReduceSilences { max_seconds: Option<Secs> },
}

impl Action {
    /// The stable name used in logs and status lines.
    pub fn name(self) -> &'static str {
        match self {
            Self::Play => "play",
            Self::Pause => "pause",
            Self::PlayPause => "play-pause",
            Self::Stop => "stop",
            Self::Seek { .. } => "seek",
            Self::Jump { .. } => "jump",
            Self::SetRate { .. } => "set-rate",
            Self::AdjustRate { .. } => "adjust-rate",
            Self::SetVolume { .. } => "set-volume",
            Self::AdjustVolume { .. } => "adjust-volume",
            Self::SetMute { .. } => "set-mute",
            Self::ToggleMute => "toggle-mute",
            Self::SetLoop { .. } => "set-loop",
            Self::MarkLoopStart => "loop-start",
            Self::MarkLoopEnd => "loop-end",
            Self::ClearLoop => "loop-clear",
            Self::ToggleZoom => "zoom",
            Self::MarkFinished => "mark-finished",
            Self::DetectSilences => "silence-detect",
            Self::ListSilences => "silence-list",
            Self::PreviousSilence => "silence-prev",
            Self::NextSilence => "silence-next",
            Self::JumpToSilence { .. } => "silence-goto",
            Self::SetSilenceJump { .. } => "silence-jump",
            Self::ToggleSilenceJump => "silence-jump-toggle",
            Self::ReduceSilences { .. } => "silence-reduce",
        }
    }
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Values the command line inherits from `config.toml`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActionDefaults {
    /// `playback.jump_seconds`.
    pub jump: Secs,
    /// `playback.volume_step`.
    pub volume_step: i64,
}

impl ActionDefaults {
    pub fn new(jump_seconds: f64, volume_step: i64) -> Self {
        Self {
            jump: Secs::new(jump_seconds),
            volume_step,
        }
    }
}

/// Parse one command line into one action.
///
/// Control words (`quit`, `help`, `status`) belong to the session driver, not
/// to playback, so they are rejected here.
pub fn parse_action(line: &str, defaults: &ActionDefaults) -> Result<Action, ActionParseError> {
    let line = line.trim();
    if line.is_empty() {
        return Err(ActionParseError::new("empty command"));
    }

    let mut parts = line.split_whitespace();
    let verb = parts
        .next()
        .expect("checked non-empty")
        .to_ascii_lowercase();
    let args: Vec<&str> = parts.collect();

    match verb.as_str() {
        "play" => no_args(&verb, &args, Action::Play),
        "pause" => no_args(&verb, &args, Action::Pause),
        "play-pause" | "toggle" | "pp" => no_args(&verb, &args, Action::PlayPause),
        "stop" => no_args(&verb, &args, Action::Stop),
        "seek" | "goto" => {
            let value = one_arg(&verb, &args)?;
            Ok(Action::Seek {
                position: parse_position(value).map_err(ActionParseError::from)?,
            })
        }
        "jump" => {
            let value = one_arg(&verb, &args)?;
            let by = parse_offset(value).map_err(ActionParseError::from)?;
            Ok(Action::Jump { by: by.as_secs() })
        }
        "back" | "jump-back" => jump_relative(&verb, &args, -1.0, defaults),
        "forward" | "jump-forward" => jump_relative(&verb, &args, 1.0, defaults),
        "rate" | "speed" => {
            let value = one_arg(&verb, &args)?;
            parse_rate(value)
        }
        "faster" => no_args(
            &verb,
            &args,
            Action::AdjustRate {
                delta: DEFAULT_RATE_STEP,
            },
        ),
        "slower" => no_args(
            &verb,
            &args,
            Action::AdjustRate {
                delta: -DEFAULT_RATE_STEP,
            },
        ),
        "normal" | "reset-speed" => no_args(&verb, &args, Action::SetRate { rate: 1.0 }),
        "volume" => {
            let value = one_arg(&verb, &args)?;
            parse_volume(value)
        }
        "volume-up" | "volup" => no_args(
            &verb,
            &args,
            Action::AdjustVolume {
                delta: defaults.volume_step,
            },
        ),
        "volume-down" | "voldown" => no_args(
            &verb,
            &args,
            Action::AdjustVolume {
                delta: -defaults.volume_step,
            },
        ),
        "mute" => parse_mute(&args),
        "loop" => parse_loop(&args),
        "zoom" => no_args(&verb, &args, Action::ToggleZoom),
        "mark" | "mark-finished" => no_args(&verb, &args, Action::MarkFinished),
        "silence-detect" | "detect-silences" => no_args(&verb, &args, Action::DetectSilences),
        "silence-list" | "silences" | "list-silences" => {
            no_args(&verb, &args, Action::ListSilences)
        }
        "silence-prev" | "prev-silence" | "previous-silence" => {
            no_args(&verb, &args, Action::PreviousSilence)
        }
        "silence-next" | "next-silence" => no_args(&verb, &args, Action::NextSilence),
        "silence-goto" | "silence-jump-to" => {
            let value = one_arg(&verb, &args)?;
            let index = value
                .parse::<usize>()
                .map_err(|_| ActionParseError::new(format!("{value:?} is not a silence number")))?;
            if index == 0 {
                return Err(ActionParseError::new("silence numbers start at 1"));
            }
            Ok(Action::JumpToSilence { index })
        }
        "silence-jump" => parse_silence_jump(&args),
        "silence-reduce" | "reduce-silences" => parse_reduce(&verb, &args),
        other => Err(ActionParseError::new(format!(
            "unknown command {other:?}; type `help` for the command list"
        ))),
    }
}

fn no_args(verb: &str, args: &[&str], action: Action) -> Result<Action, ActionParseError> {
    if args.is_empty() {
        Ok(action)
    } else {
        Err(ActionParseError::new(format!(
            "{verb} does not take an argument"
        )))
    }
}

fn one_arg<'a>(verb: &str, args: &'a [&str]) -> Result<&'a str, ActionParseError> {
    match args {
        [value] => Ok(*value),
        [] => Err(ActionParseError::new(format!("{verb} needs a value"))),
        _ => Err(ActionParseError::new(format!(
            "{verb} takes exactly one value"
        ))),
    }
}

fn jump_relative(
    verb: &str,
    args: &[&str],
    direction: f64,
    defaults: &ActionDefaults,
) -> Result<Action, ActionParseError> {
    let seconds = match args {
        [] => defaults.jump.as_f64(),
        [value] => parse_offset(value)
            .map_err(ActionParseError::from)?
            .as_secs()
            .as_f64()
            .abs(),
        _ => {
            return Err(ActionParseError::new(format!(
                "{verb} takes at most one number of seconds"
            )))
        }
    };
    Ok(Action::Jump {
        by: Secs::new(direction * seconds),
    })
}

fn parse_rate(value: &str) -> Result<Action, ActionParseError> {
    let rate = value
        .parse::<f64>()
        .map_err(|_| ActionParseError::new(format!("{value:?} is not a rate")))?;
    if !rate.is_finite() || rate == 0.0 {
        return Err(ActionParseError::new("rate must be a non-zero number"));
    }
    if value.starts_with('+') || value.starts_with('-') {
        return Ok(Action::AdjustRate { delta: rate });
    }
    if !(MIN_RATE..=MAX_RATE).contains(&rate) {
        return Err(ActionParseError::new(format!(
            "rate must be between {MIN_RATE} and {MAX_RATE}"
        )));
    }
    Ok(Action::SetRate { rate })
}

fn parse_volume(value: &str) -> Result<Action, ActionParseError> {
    let volume = value
        .parse::<i64>()
        .map_err(|_| ActionParseError::new(format!("{value:?} is not a volume")))?;
    if value.starts_with('+') || value.starts_with('-') {
        return Ok(Action::AdjustVolume { delta: volume });
    }
    if !(0..=100).contains(&volume) {
        return Err(ActionParseError::new(
            "volume must be between 0 and 100, or +N/-N for a step",
        ));
    }
    Ok(Action::SetVolume { volume })
}

fn parse_mute(args: &[&str]) -> Result<Action, ActionParseError> {
    match args {
        [] => Ok(Action::ToggleMute),
        [value] => match value.to_ascii_lowercase().as_str() {
            "on" | "true" | "1" => Ok(Action::SetMute { muted: true }),
            "off" | "false" | "0" => Ok(Action::SetMute { muted: false }),
            "toggle" => Ok(Action::ToggleMute),
            _ => Err(ActionParseError::new(
                "mute takes on, off or toggle (default toggle)",
            )),
        },
        _ => Err(ActionParseError::new("mute takes at most one argument")),
    }
}

fn parse_loop(args: &[&str]) -> Result<Action, ActionParseError> {
    match args {
        [value]
            if matches!(
                value.to_ascii_lowercase().as_str(),
                "off" | "clear" | "none"
            ) =>
        {
            Ok(Action::ClearLoop)
        }
        [value] if value.eq_ignore_ascii_case("start") => Ok(Action::MarkLoopStart),
        [value] if value.eq_ignore_ascii_case("end") => Ok(Action::MarkLoopEnd),
        [start, end] => {
            let start = parse_position(start).map_err(ActionParseError::from)?;
            let end = parse_position(end).map_err(ActionParseError::from)?;
            if end <= start {
                return Err(ActionParseError::new("loop end must be after loop start"));
            }
            Ok(Action::SetLoop { start, end })
        }
        [] => Err(ActionParseError::new(
            "loop needs `START END`, `start`, `end` or `off`",
        )),
        _ => Err(ActionParseError::new(
            "loop takes either two positions or start/end/off",
        )),
    }
}

fn parse_silence_jump(args: &[&str]) -> Result<Action, ActionParseError> {
    match args {
        [] => Ok(Action::ToggleSilenceJump),
        [value] => match value.to_ascii_lowercase().as_str() {
            "on" | "true" | "1" => Ok(Action::SetSilenceJump { enabled: true }),
            "off" | "false" | "0" => Ok(Action::SetSilenceJump { enabled: false }),
            "toggle" => Ok(Action::ToggleSilenceJump),
            _ => Err(ActionParseError::new(
                "silence-jump takes on, off or toggle (default toggle)",
            )),
        },
        _ => Err(ActionParseError::new(
            "silence-jump takes at most one argument",
        )),
    }
}

fn parse_reduce(verb: &str, args: &[&str]) -> Result<Action, ActionParseError> {
    match args {
        [] => Ok(Action::ReduceSilences { max_seconds: None }),
        [value] => {
            let seconds = value.parse::<f64>().map_err(|_| {
                ActionParseError::new(format!("{value:?} is not a number of seconds"))
            })?;
            if !seconds.is_finite() || seconds <= 0.0 {
                return Err(ActionParseError::new(
                    "the reduced silence length must be a positive number of seconds",
                ));
            }
            Ok(Action::ReduceSilences {
                max_seconds: Some(Secs::new(seconds)),
            })
        }
        _ => Err(ActionParseError::new(format!(
            "{verb} takes at most one number of seconds"
        ))),
    }
}

/// A command line that cannot be turned into an action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionParseError {
    message: String,
}

impl ActionParseError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl From<crate::duration::DurationError> for ActionParseError {
    fn from(error: crate::duration::DurationError) -> Self {
        Self::new(error.to_string())
    }
}

impl fmt::Display for ActionParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ActionParseError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn defaults() -> ActionDefaults {
        ActionDefaults::new(4.0, 20)
    }

    fn action(input: &str) -> Action {
        parse_action(input, &defaults()).expect("valid action")
    }

    #[test]
    fn parses_transport_and_toggle_spellings() {
        assert_eq!(action("play"), Action::Play);
        assert_eq!(action("pause"), Action::Pause);
        assert_eq!(action("play-pause"), Action::PlayPause);
        assert_eq!(action("toggle"), Action::PlayPause);
        assert_eq!(action("pp"), Action::PlayPause);
        assert_eq!(action("stop"), Action::Stop);
        assert_eq!(action("  PLAY  "), Action::Play);
    }

    #[test]
    fn parses_absolute_seek_and_relative_jump() {
        assert_eq!(
            action("seek 1:02:03.456"),
            Action::Seek {
                position: Millis::new(3_723_456.0)
            }
        );
        assert_eq!(
            action("goto 2:00"),
            Action::Seek {
                position: Millis::new(120_000.0)
            }
        );
        assert_eq!(
            action("jump -2.5"),
            Action::Jump {
                by: Secs::new(-2.5)
            }
        );
        assert_eq!(
            action("back"),
            Action::Jump {
                by: Secs::new(-4.0)
            }
        );
        assert_eq!(action("forward 1.5"), Action::Jump { by: Secs::new(1.5) });
        assert_eq!(
            action("jump-back 3"),
            Action::Jump {
                by: Secs::new(-3.0)
            }
        );
    }

    #[test]
    fn parses_rates_set_adjust_and_presets() {
        assert_eq!(action("rate 1.5"), Action::SetRate { rate: 1.5 });
        assert_eq!(action("speed 0.75"), Action::SetRate { rate: 0.75 });
        assert_eq!(action("rate +0.25"), Action::AdjustRate { delta: 0.25 });
        assert_eq!(action("rate -0.5"), Action::AdjustRate { delta: -0.5 });
        assert_eq!(action("faster"), Action::AdjustRate { delta: 0.25 });
        assert_eq!(action("slower"), Action::AdjustRate { delta: -0.25 });
        assert_eq!(action("normal"), Action::SetRate { rate: 1.0 });
        assert_eq!(action("reset-speed"), Action::SetRate { rate: 1.0 });
    }

    #[test]
    fn parses_volume_set_adjust_and_steps() {
        assert_eq!(action("volume 80"), Action::SetVolume { volume: 80 });
        assert_eq!(action("volume +20"), Action::AdjustVolume { delta: 20 });
        assert_eq!(action("volume -5"), Action::AdjustVolume { delta: -5 });
        assert_eq!(action("volume-up"), Action::AdjustVolume { delta: 20 });
        assert_eq!(action("voldown"), Action::AdjustVolume { delta: -20 });
        assert_eq!(action("zoom"), Action::ToggleZoom);
    }

    #[test]
    fn parses_mute_and_loop_forms() {
        assert_eq!(action("mute"), Action::ToggleMute);
        assert_eq!(action("mute on"), Action::SetMute { muted: true });
        assert_eq!(action("mute off"), Action::SetMute { muted: false });
        assert_eq!(action("mute toggle"), Action::ToggleMute);
        assert_eq!(action("loop start"), Action::MarkLoopStart);
        assert_eq!(action("loop end"), Action::MarkLoopEnd);
        assert_eq!(action("loop off"), Action::ClearLoop);
        assert_eq!(action("loop clear"), Action::ClearLoop);
        assert_eq!(
            action("loop 1:00 1:05"),
            Action::SetLoop {
                start: Millis::new(60_000.0),
                end: Millis::new(65_000.0),
            }
        );
    }

    #[test]
    fn parses_silence_commands() {
        assert_eq!(action("silence-detect"), Action::DetectSilences);
        assert_eq!(action("detect-silences"), Action::DetectSilences);
        assert_eq!(action("silences"), Action::ListSilences);
        assert_eq!(action("silence-list"), Action::ListSilences);
        assert_eq!(action("silence-prev"), Action::PreviousSilence);
        assert_eq!(action("prev-silence"), Action::PreviousSilence);
        assert_eq!(action("silence-next"), Action::NextSilence);
        assert_eq!(action("silence-goto 2"), Action::JumpToSilence { index: 2 });
        assert_eq!(action("silence-jump"), Action::ToggleSilenceJump);
        assert_eq!(
            action("silence-jump on"),
            Action::SetSilenceJump { enabled: true }
        );
        assert_eq!(
            action("silence-jump off"),
            Action::SetSilenceJump { enabled: false }
        );
        assert_eq!(
            action("silence-reduce"),
            Action::ReduceSilences { max_seconds: None }
        );
        assert_eq!(
            action("silence-reduce 0.4"),
            Action::ReduceSilences {
                max_seconds: Some(Secs::new(0.4))
            }
        );
    }

    #[test]
    fn rejects_unknown_and_malformed_commands() {
        for input in [
            "",
            "wobble",
            "play now",
            "seek",
            "seek nope",
            "jump",
            "rate 0",
            "rate 9",
            "rate fast",
            "volume",
            "volume 101",
            "volume loud",
            "mute maybe",
            "loop",
            "loop 1:00",
            "loop 5:00 4:00",
            "silence-jump maybe",
            "silence-goto 0",
            "silence-goto two",
            "silence-reduce 0",
            "silence-reduce fast",
        ] {
            assert!(
                parse_action(input, &defaults()).is_err(),
                "expected {input:?} to be rejected"
            );
        }
    }

    #[test]
    fn an_error_names_the_offending_command() {
        let error = parse_action("wobble", &defaults()).expect_err("unknown");
        assert!(error.to_string().contains("wobble"), "{error}");
    }
}
