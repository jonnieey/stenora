//! The single verb vocabulary for playback.
//!
//! Keyboard bindings, pedal bindings, `:` commands and protocol handlers all
//! resolve to one [`Action`], and the engine has one dispatcher for it. This
//! module only describes the vocabulary and parses the command-line spelling;
//! it performs no I/O and never touches the player.

use std::fmt;
use std::path::PathBuf;

use crate::duration::{parse_offset, parse_percent, parse_position, Percent};
use crate::eq::{EqFilter, MAX_GAIN_DB, MIN_GAIN_DB};
use crate::time::{Millis, Secs};

/// The slowest and fastest rates the command line accepts.
///
/// The reference's `INSTANTSPEED` (0.75) and ordinary notches sit well inside
/// this range. mpv itself accepts 0.01–100; keeping a narrower range keeps a
/// stray `rate 100` from making the audio unintelligible.
pub const MIN_RATE: f64 = 0.1;
pub const MAX_RATE: f64 = 4.0;

/// One `faster`/`slower` notch.
pub const DEFAULT_RATE_STEP: f64 = 0.10;

/// One playback command.
///
/// `Jump` uses a signed offset so backward and forward jumps cannot drift into
/// two separately implemented actions. `Set*` and `Adjust*` are separate
/// because an absolute value and a delta have different failure modes.
#[derive(Debug, Clone, PartialEq)]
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
    /// Seek to the beginning of the file.
    SeekStart,
    /// Seek to the end of the file.
    SeekEnd,
    /// Seek to an absolute percentage of the file duration.
    SeekPercent { percent: f64 },
    /// Jump by a signed offset from the current position.
    Jump { by: Secs },
    /// Jump by a signed percentage of the file duration.
    JumpPercent { percent: f64 },
    /// Step one video frame forward or backward (25 fps fallback).
    StepFrame { forward: bool },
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
    /// Mark the last `seconds` as a loop and jump to its start, or clear an
    /// active loop.
    InstantLoop { seconds: Secs },
    /// Remove the loop points.
    ClearLoop,
    /// Toggle the enlarged time display requested by the Writer zoom macro.
    ToggleZoom,
    /// Mark the current job finished (the Writer `mark` macro).
    MarkFinished,
    /// Detect silences in the current file and register them.
    ///
    /// `min_seconds` (2–120) and `db_modifier` (−8–5) mirror the reference's
    /// `TestSilence` dialog fields; `None` falls back to the
    /// `silence.min_duration_seconds` / `silence.db_modifier` config values.
    DetectSilences {
        min_seconds: Option<i64>,
        db_modifier: Option<i64>,
    },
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
    /// Turn the 15-band equaliser on or off.
    SetEqualizer { enabled: bool },
    /// Flip the 15-band equaliser.
    ToggleEqualizer,
    /// Load a named equaliser preset.
    SelectEqPreset { name: String },
    /// List the available equaliser preset names.
    ListEqPresets,
    /// Set one band gain in dB. `band` is 1-based.
    SetEqGain { band: usize, gain: f64 },
    /// Add to one band gain, clamped to the documented range.
    AdjustEqGain { band: usize, delta: f64 },
    /// Turn one equaliser filter on or off.
    SetEqFilter { filter: EqFilter, enabled: bool },
    /// Flip one equaliser filter.
    ToggleEqFilter { filter: EqFilter },
    /// Add files to the job queue. An empty list adds the current file.
    QueueAdd { paths: Vec<PathBuf> },
    /// List the queued files with their job status.
    QueueList,
    /// Remove a file from the queue; `None` removes the current file.
    QueueRemove { path: Option<PathBuf> },
    /// Remove every entry from the queue.
    QueueClear,
    /// Move to the next queued file.
    QueueNext,
    /// Move to the previous queued file.
    QueuePrevious,
    /// Play the queue in order, starting after the current entry.
    QueuePlay,
    /// Play the queue in random order.
    QueueRandom,
    /// Delete a job record (and, through the legacy cascade, its queue entry).
    /// `None` deletes the current job.
    DeleteJob { path: Option<PathBuf> },
}

impl Action {
    /// The stable name used in logs and status lines.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Play => "play",
            Self::Pause => "pause",
            Self::PlayPause => "play-pause",
            Self::Stop => "stop",
            Self::Seek { .. } => "seek",
            Self::SeekStart => "seek-start",
            Self::SeekEnd => "seek-end",
            Self::SeekPercent { .. } => "seek",
            Self::Jump { .. } => "jump",
            Self::JumpPercent { .. } => "jump",
            Self::StepFrame { .. } => "step-frame",
            Self::SetRate { rate } if *rate == 1.0 => "reset-rate",
            Self::SetRate { .. } => "set-rate",
            Self::AdjustRate { .. } => "adjust-rate",
            Self::SetVolume { .. } => "set-volume",
            Self::AdjustVolume { .. } => "adjust-volume",
            Self::SetMute { .. } => "set-mute",
            Self::ToggleMute => "toggle-mute",
            Self::SetLoop { .. } => "set-loop",
            Self::MarkLoopStart => "loop-start",
            Self::MarkLoopEnd => "loop-end",
            Self::InstantLoop { .. } => "instant-loop",
            Self::ClearLoop => "loop-clear",
            Self::ToggleZoom => "zoom",
            Self::MarkFinished => "mark-finished",
            Self::DetectSilences { .. } => "silence-detect",
            Self::ListSilences => "silence-list",
            Self::PreviousSilence => "silence-prev",
            Self::NextSilence => "silence-next",
            Self::JumpToSilence { .. } => "silence-goto",
            Self::SetSilenceJump { .. } => "silence-jump",
            Self::ToggleSilenceJump => "silence-jump-toggle",
            Self::ReduceSilences { .. } => "silence-reduce",
            Self::SetEqualizer { .. } => "eq-on",
            Self::ToggleEqualizer => "eq-toggle",
            Self::SelectEqPreset { .. } => "eq-preset",
            Self::ListEqPresets => "eq-presets",
            Self::SetEqGain { .. } => "eq-gain",
            Self::AdjustEqGain { .. } => "eq-adjust",
            Self::SetEqFilter { .. } => "eq-filter",
            Self::ToggleEqFilter { .. } => "eq-filter-toggle",
            Self::QueueAdd { .. } => "queue-add",
            Self::QueueList => "queue-list",
            Self::QueueRemove { .. } => "queue-remove",
            Self::QueueClear => "queue-clear",
            Self::QueueNext => "queue-next",
            Self::QueuePrevious => "queue-prev",
            Self::QueuePlay => "queue-play",
            Self::QueueRandom => "queue-random",
            Self::DeleteJob { .. } => "delete-job",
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
    /// `playback.long_jump_seconds`.
    pub long_jump: Secs,
    /// `playback.volume_step`.
    pub volume_step: i64,
    /// `playback.rate_step`: one faster/slower notch.
    pub rate_step: f64,
    /// `playback.instant_loop_seconds`.
    pub instant_loop: Secs,
}

impl ActionDefaults {
    /// The defaults shared by the command line, pedal and keymap.
    ///
    /// The long jump and instant loop start at the shipped configuration
    /// values; callers that have read `config.toml` override them with
    /// [`Self::with_long_jump`] and [`Self::with_instant_loop`].
    pub fn new(jump_seconds: f64, volume_step: i64) -> Self {
        Self {
            jump: Secs::new(jump_seconds),
            long_jump: Secs::new(10.0),
            volume_step,
            rate_step: DEFAULT_RATE_STEP,
            instant_loop: Secs::new(10.0),
        }
    }

    pub fn with_rate_step(mut self, rate_step: f64) -> Self {
        self.rate_step = rate_step;
        self
    }

    pub fn with_long_jump(mut self, seconds: f64) -> Self {
        self.long_jump = Secs::new(seconds);
        self
    }

    pub fn with_instant_loop(mut self, seconds: f64) -> Self {
        self.instant_loop = Secs::new(seconds);
        self
    }
}

impl Default for ActionDefaults {
    fn default() -> Self {
        Self::new(4.0, 20)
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
        "seek" | "goto" => parse_seek(&verb, &args),
        "seek-start" | "start" => no_args(&verb, &args, Action::SeekStart),
        "seek-end" | "end" => no_args(&verb, &args, Action::SeekEnd),
        "jump" => parse_jump(&verb, &args),
        "back" | "jump-back" => jump_relative(&verb, &args, -1.0, defaults.jump),
        "forward" | "jump-forward" => jump_relative(&verb, &args, 1.0, defaults.jump),
        "long-jump-back" | "long-back" => jump_relative(&verb, &args, -1.0, defaults.long_jump),
        "long-jump-forward" | "long-forward" => {
            jump_relative(&verb, &args, 1.0, defaults.long_jump)
        }
        "step-frame-back" | "frame-back" => {
            no_args(&verb, &args, Action::StepFrame { forward: false })
        }
        "step-frame-forward" | "frame-forward" => {
            no_args(&verb, &args, Action::StepFrame { forward: true })
        }
        "rate" | "speed" => {
            let value = one_arg(&verb, &args)?;
            parse_rate(value)
        }
        "faster" | "speed-up" => no_args(
            &verb,
            &args,
            Action::AdjustRate {
                delta: defaults.rate_step,
            },
        ),
        "slower" | "speed-down" => no_args(
            &verb,
            &args,
            Action::AdjustRate {
                delta: -defaults.rate_step,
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
        "instant-loop" => no_args(
            &verb,
            &args,
            Action::InstantLoop {
                seconds: defaults.instant_loop,
            },
        ),
        "loop" => parse_loop(&args),
        "loop-start" => no_args(&verb, &args, Action::MarkLoopStart),
        "loop-end" => no_args(&verb, &args, Action::MarkLoopEnd),
        "loop-clear" => no_args(&verb, &args, Action::ClearLoop),
        "zoom" => no_args(&verb, &args, Action::ToggleZoom),
        "mark" | "mark-finished" => no_args(&verb, &args, Action::MarkFinished),
        "silence-detect" | "detect-silences" => parse_silence_detect(&args),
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
        "eq" | "equaliser" | "equalizer" => parse_eq(&args),
        "queue" => parse_queue_command(&args),
        "queue-add" | "queue-add-current" => Ok(Action::QueueAdd {
            paths: args.iter().map(PathBuf::from).collect(),
        }),
        "queue-list" | "queues" => no_args(&verb, &args, Action::QueueList),
        "queue-remove" => parse_queue_remove(&args),
        "queue-clear" => no_args(&verb, &args, Action::QueueClear),
        "queue-next" | "next-job" => no_args(&verb, &args, Action::QueueNext),
        "queue-prev" | "queue-previous" | "prev-job" => {
            no_args(&verb, &args, Action::QueuePrevious)
        }
        "queue-play" | "play-queue" => no_args(&verb, &args, Action::QueuePlay),
        "queue-random" | "random-queue" => no_args(&verb, &args, Action::QueueRandom),
        "delete-job" | "job-delete" => parse_delete_job(&args),
        other => Err(ActionParseError::new(format!(
            "unknown command {other:?}; type `help` for the command list"
        ))),
    }
}

fn parse_queue_command(args: &[&str]) -> Result<Action, ActionParseError> {
    let Some((verb, rest)) = args.split_first() else {
        return Ok(Action::QueueList);
    };
    match verb.to_ascii_lowercase().as_str() {
        "list" => no_args("queue list", rest, Action::QueueList),
        "add" => Ok(Action::QueueAdd {
            paths: rest.iter().map(PathBuf::from).collect(),
        }),
        "remove" | "rm" => parse_queue_remove(rest),
        "clear" => no_args("queue clear", rest, Action::QueueClear),
        "next" => no_args("queue next", rest, Action::QueueNext),
        "prev" | "previous" => no_args("queue prev", rest, Action::QueuePrevious),
        "play" => no_args("queue play", rest, Action::QueuePlay),
        "random" => no_args("queue random", rest, Action::QueueRandom),
        other => Err(ActionParseError::new(format!(
            "unknown queue command {other:?}; try add, list, remove, clear, next, prev, play or random"
        ))),
    }
}

fn parse_queue_remove(args: &[&str]) -> Result<Action, ActionParseError> {
    match args {
        [] => Ok(Action::QueueRemove { path: None }),
        [path] => Ok(Action::QueueRemove {
            path: Some(PathBuf::from(path)),
        }),
        _ => Err(ActionParseError::new("queue remove takes at most one file")),
    }
}

fn parse_delete_job(args: &[&str]) -> Result<Action, ActionParseError> {
    match args {
        [] => Ok(Action::DeleteJob { path: None }),
        [path] => Ok(Action::DeleteJob {
            path: Some(PathBuf::from(path)),
        }),
        _ => Err(ActionParseError::new("delete-job takes at most one file")),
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

fn parse_seek(verb: &str, args: &[&str]) -> Result<Action, ActionParseError> {
    let value = one_arg(verb, args)?;
    if value.ends_with('%') {
        return match parse_percent(value).map_err(ActionParseError::from)? {
            Percent::Absolute(percent) => Ok(Action::SeekPercent { percent }),
            Percent::Relative(percent) => Ok(Action::JumpPercent { percent }),
        };
    }
    if value.starts_with('+') || value.starts_with('-') {
        let by = parse_offset(value).map_err(ActionParseError::from)?;
        return Ok(Action::Jump { by: by.as_secs() });
    }
    Ok(Action::Seek {
        position: parse_position(value).map_err(ActionParseError::from)?,
    })
}

fn parse_jump(verb: &str, args: &[&str]) -> Result<Action, ActionParseError> {
    let value = one_arg(verb, args)?;
    if value.ends_with('%') {
        let percent = match parse_percent(value).map_err(ActionParseError::from)? {
            Percent::Absolute(percent) | Percent::Relative(percent) => percent,
        };
        return Ok(Action::JumpPercent { percent });
    }
    let by = parse_offset(value).map_err(ActionParseError::from)?;
    Ok(Action::Jump { by: by.as_secs() })
}

fn jump_relative(
    verb: &str,
    args: &[&str],
    direction: f64,
    default: Secs,
) -> Result<Action, ActionParseError> {
    let seconds = match args {
        [] => default.as_f64(),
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

fn parse_silence_detect(args: &[&str]) -> Result<Action, ActionParseError> {
    let (min_seconds, db_modifier) = match args {
        [] => (None, None),
        [min] => (Some(parse_min_seconds(min)?), None),
        [min, modifier] => (
            Some(parse_min_seconds(min)?),
            Some(parse_db_modifier(modifier)?),
        ),
        _ => {
            return Err(ActionParseError::new(
                "silence-detect takes at most two arguments: [min seconds] [dB modifier]",
            ));
        }
    };
    Ok(Action::DetectSilences {
        min_seconds,
        db_modifier,
    })
}

/// The reference's `TestSilence.secs` spin control: 2–120 seconds.
fn parse_min_seconds(value: &str) -> Result<i64, ActionParseError> {
    let seconds = value.parse::<i64>().map_err(|_| {
        ActionParseError::new(format!("{value:?} is not a whole number of seconds"))
    })?;
    if !(2..=120).contains(&seconds) {
        return Err(ActionParseError::new(
            "minimum silence length must be between 2 and 120 seconds",
        ));
    }
    Ok(seconds)
}

/// The reference's `TestSilence.db` spin control: −8…5 dB around the mean.
fn parse_db_modifier(value: &str) -> Result<i64, ActionParseError> {
    let modifier = value.parse::<i64>().map_err(|_| {
        ActionParseError::new(format!("{value:?} is not a whole number of decibels"))
    })?;
    if !(-8..=5).contains(&modifier) {
        return Err(ActionParseError::new(
            "dB modifier must be between -8 and 5",
        ));
    }
    Ok(modifier)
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

/// Parse the `eq` command family.
///
/// The spelling is deliberately close to the equaliser dialog:
/// `eq preset Default`, `eq gain 1 -16`, `eq hpf on`, `eq notch toggle`.
fn parse_eq(args: &[&str]) -> Result<Action, ActionParseError> {
    let Some((verb, rest)) = args.split_first() else {
        return Ok(Action::ListEqPresets);
    };
    let verb = verb.to_ascii_lowercase();
    match verb.as_str() {
        "list" | "presets" | "names" => no_args("eq list", rest, Action::ListEqPresets),
        "on" | "enable" => no_args("eq on", rest, Action::SetEqualizer { enabled: true }),
        "off" | "disable" => no_args("eq off", rest, Action::SetEqualizer { enabled: false }),
        "toggle" => no_args("eq toggle", rest, Action::ToggleEqualizer),
        "preset" => {
            let name = one_arg("eq preset", rest)?;
            Ok(Action::SelectEqPreset {
                name: name.to_string(),
            })
        }
        "gain" | "set" => {
            let (band, value) = band_and_value("eq gain", rest)?;
            let gain = value
                .parse::<f64>()
                .map_err(|_| ActionParseError::new(format!("{value:?} is not a gain in dB")))?;
            if !gain.is_finite() || !(MIN_GAIN_DB..=MAX_GAIN_DB).contains(&gain) {
                return Err(ActionParseError::new(format!(
                    "equaliser gain must be between {MIN_GAIN_DB} and {MAX_GAIN_DB} dB"
                )));
            }
            Ok(Action::SetEqGain { band, gain })
        }
        "adjust" | "boost" | "cut" => {
            let (band, value) = band_and_value("eq adjust", rest)?;
            let mut delta = value
                .parse::<f64>()
                .map_err(|_| ActionParseError::new(format!("{value:?} is not a gain in dB")))?;
            if !delta.is_finite() {
                return Err(ActionParseError::new("the gain step must be a number"));
            }
            if verb == "cut" {
                delta = -delta.abs();
            }
            Ok(Action::AdjustEqGain { band, delta })
        }
        "highpass" | "high-pass" | "hpf" | "hp" => {
            parse_filter_switch(EqFilter::HighPass, "eq highpass", rest)
        }
        "lowpass" | "low-pass" | "lpf" | "lp" => {
            parse_filter_switch(EqFilter::LowPass, "eq lowpass", rest)
        }
        "notch" => parse_filter_switch(EqFilter::Notch, "eq notch", rest),
        // `eq Bass` is a convenient spelling of `eq preset Bass`.
        other => {
            if rest.is_empty() && !other.is_empty() {
                Ok(Action::SelectEqPreset {
                    name: args[0].to_string(),
                })
            } else {
                Err(ActionParseError::new(format!(
                    "unknown eq command {:?}; use on, off, toggle, list, preset, gain, adjust, highpass, lowpass or notch",
                    args[0]
                )))
            }
        }
    }
}

fn parse_filter_switch(
    filter: EqFilter,
    verb: &str,
    args: &[&str],
) -> Result<Action, ActionParseError> {
    match args {
        [] => Ok(Action::ToggleEqFilter { filter }),
        [value] => match value.to_ascii_lowercase().as_str() {
            "on" | "true" | "1" => Ok(Action::SetEqFilter {
                filter,
                enabled: true,
            }),
            "off" | "false" | "0" => Ok(Action::SetEqFilter {
                filter,
                enabled: false,
            }),
            "toggle" => Ok(Action::ToggleEqFilter { filter }),
            _ => Err(ActionParseError::new(format!(
                "{verb} takes on, off or toggle (default toggle)"
            ))),
        },
        _ => Err(ActionParseError::new(format!(
            "{verb} takes at most one argument"
        ))),
    }
}

fn band_and_value<'a>(verb: &str, args: &'a [&str]) -> Result<(usize, &'a str), ActionParseError> {
    match args {
        [band, value] => {
            let band = band
                .parse::<usize>()
                .map_err(|_| ActionParseError::new(format!("{band:?} is not a band number")))?;
            if !(1..=15).contains(&band) {
                return Err(ActionParseError::new(
                    "equaliser bands are numbered 1 to 15",
                ));
            }
            Ok((band, value))
        }
        _ => Err(ActionParseError::new(format!(
            "{verb} needs a band number (1-15) and a gain in dB"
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

    fn action_result(input: &str) -> Result<Action, ActionParseError> {
        parse_action(input, &defaults())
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
    fn parses_relative_and_percentage_seeks() {
        assert_eq!(
            action("seek +200"),
            Action::Jump {
                by: Secs::new(200.0)
            }
        );
        assert_eq!(
            action("seek -200"),
            Action::Jump {
                by: Secs::new(-200.0)
            }
        );
        assert_eq!(
            action("seek +1:02:22"),
            Action::Jump {
                by: Secs::new(3_742.0)
            }
        );
        assert_eq!(action("seek 50%"), Action::SeekPercent { percent: 50.0 });
        assert_eq!(action("seek 12.5%"), Action::SeekPercent { percent: 12.5 });
        assert_eq!(action("seek +25%"), Action::JumpPercent { percent: 25.0 });
        assert_eq!(action("seek -25%"), Action::JumpPercent { percent: -25.0 });
        assert_eq!(action("jump 25%"), Action::JumpPercent { percent: 25.0 });
        assert_eq!(action("jump -25%"), Action::JumpPercent { percent: -25.0 });
    }

    #[test]
    fn parses_long_jumps_frame_steps_and_seek_edges() {
        assert_eq!(
            action("long-jump-back"),
            Action::Jump {
                by: Secs::new(-10.0)
            }
        );
        assert_eq!(
            action("long-jump-forward"),
            Action::Jump {
                by: Secs::new(10.0)
            }
        );
        assert_eq!(
            action("step-frame-back"),
            Action::StepFrame { forward: false }
        );
        assert_eq!(
            action("step-frame-forward"),
            Action::StepFrame { forward: true }
        );
        assert_eq!(action("seek-start"), Action::SeekStart);
        assert_eq!(action("seek-end"), Action::SeekEnd);
        assert_eq!(
            action("instant-loop"),
            Action::InstantLoop {
                seconds: Secs::new(10.0)
            }
        );
    }

    #[test]
    fn parses_rates_set_adjust_and_presets() {
        assert_eq!(action("rate 1.5"), Action::SetRate { rate: 1.5 });
        assert_eq!(action("speed 0.75"), Action::SetRate { rate: 0.75 });
        assert_eq!(action("rate +0.25"), Action::AdjustRate { delta: 0.25 });
        assert_eq!(action("rate -0.5"), Action::AdjustRate { delta: -0.5 });
        assert_eq!(
            action("faster"),
            Action::AdjustRate {
                delta: DEFAULT_RATE_STEP
            }
        );
        assert_eq!(
            action("slower"),
            Action::AdjustRate {
                delta: -DEFAULT_RATE_STEP
            }
        );
        assert_eq!(
            action("speed-up"),
            Action::AdjustRate {
                delta: DEFAULT_RATE_STEP
            }
        );
        assert_eq!(
            action("speed-down"),
            Action::AdjustRate {
                delta: -DEFAULT_RATE_STEP
            }
        );
        assert_eq!(action("normal"), Action::SetRate { rate: 1.0 });
        assert_eq!(action("reset-speed"), Action::SetRate { rate: 1.0 });
    }

    #[test]
    fn a_rate_of_one_is_the_reset_name_not_the_set_name() {
        assert_eq!(Action::SetRate { rate: 1.0 }.name(), "reset-rate");
        assert_eq!(Action::SetRate { rate: 1.5 }.name(), "set-rate");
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
    fn silence_detect_takes_optional_length_and_modifier() {
        assert_eq!(
            action("silence-detect"),
            Action::DetectSilences {
                min_seconds: None,
                db_modifier: None
            }
        );
        assert_eq!(
            action("silence-detect 3"),
            Action::DetectSilences {
                min_seconds: Some(3),
                db_modifier: None
            }
        );
        assert_eq!(
            action("silence-detect 3 -5"),
            Action::DetectSilences {
                min_seconds: Some(3),
                db_modifier: Some(-5)
            }
        );
    }

    #[test]
    fn silence_detect_rejects_out_of_range_values() {
        for bad in [
            "silence-detect 1",
            "silence-detect 121",
            "silence-detect 5 -9",
            "silence-detect 5 6",
            "silence-detect nope",
            "silence-detect 5 -3 extra",
        ] {
            assert!(action_result(bad).is_err(), "expected error for {bad:?}");
        }
    }

    #[test]
    fn parses_silence_commands() {
        assert_eq!(
            action("silence-detect"),
            Action::DetectSilences {
                min_seconds: None,
                db_modifier: None
            }
        );
        assert_eq!(
            action("detect-silences"),
            Action::DetectSilences {
                min_seconds: None,
                db_modifier: None
            }
        );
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
    fn parses_equaliser_commands() {
        assert_eq!(action("eq"), Action::ListEqPresets);
        assert_eq!(action("eq list"), Action::ListEqPresets);
        assert_eq!(action("eq on"), Action::SetEqualizer { enabled: true });
        assert_eq!(action("eq off"), Action::SetEqualizer { enabled: false });
        assert_eq!(action("eq toggle"), Action::ToggleEqualizer);
        assert_eq!(
            action("eq preset Bass"),
            Action::SelectEqPreset {
                name: "Bass".to_string()
            }
        );
        assert_eq!(
            action("eq Bass"),
            Action::SelectEqPreset {
                name: "Bass".to_string()
            }
        );
        assert_eq!(
            action("eq gain 1 -16"),
            Action::SetEqGain {
                band: 1,
                gain: -16.0
            }
        );
        assert_eq!(
            action("eq adjust 3 +2.5"),
            Action::AdjustEqGain {
                band: 3,
                delta: 2.5
            }
        );
        assert_eq!(
            action("eq highpass"),
            Action::ToggleEqFilter {
                filter: EqFilter::HighPass
            }
        );
        assert_eq!(
            action("eq lpf off"),
            Action::SetEqFilter {
                filter: EqFilter::LowPass,
                enabled: false
            }
        );
        assert_eq!(
            action("eq notch on"),
            Action::SetEqFilter {
                filter: EqFilter::Notch,
                enabled: true
            }
        );
    }

    #[test]
    fn rejects_bad_equaliser_commands() {
        for input in [
            "eq gain 0 1",
            "eq gain 16 1",
            "eq gain 1 31",
            "eq gain 1 nope",
            "eq adjust 1 nope",
            "eq highpass maybe",
            "eq nope extra",
        ] {
            assert!(
                parse_action(input, &defaults()).is_err(),
                "expected {input:?} to be rejected"
            );
        }
    }

    #[test]
    fn parses_queue_and_delete_commands() {
        assert_eq!(action("queue-add"), Action::QueueAdd { paths: Vec::new() });
        assert_eq!(
            action("queue add a.flac b.flac"),
            Action::QueueAdd {
                paths: vec![PathBuf::from("a.flac"), PathBuf::from("b.flac")]
            }
        );
        assert_eq!(action("queue"), Action::QueueList);
        assert_eq!(action("queue list"), Action::QueueList);
        assert_eq!(action("queue-remove"), Action::QueueRemove { path: None });
        assert_eq!(
            action("queue remove a.flac"),
            Action::QueueRemove {
                path: Some(PathBuf::from("a.flac"))
            }
        );
        assert_eq!(action("queue-clear"), Action::QueueClear);
        assert_eq!(action("queue-next"), Action::QueueNext);
        assert_eq!(action("next-job"), Action::QueueNext);
        assert_eq!(action("queue-prev"), Action::QueuePrevious);
        assert_eq!(action("queue-play"), Action::QueuePlay);
        assert_eq!(action("queue-random"), Action::QueueRandom);
        assert_eq!(action("delete-job"), Action::DeleteJob { path: None });
        assert_eq!(
            action("delete-job a.flac"),
            Action::DeleteJob {
                path: Some(PathBuf::from("a.flac"))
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
            "queue wobble",
            "queue remove a b",
            "delete-job a b",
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
