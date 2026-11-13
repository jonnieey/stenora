//! The foreground session loop shared by `play` and `serve`.
//!
//! `play` renders human lines and prints a prompt; `serve` emits one JSON
//! object per line and never prints a prompt, so its output can be piped
//! directly into a script. Both feed the same parsed [`crate::action::Action`]s to the same
//! engine.

use std::fmt;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use crate::action::{parse_action, ActionDefaults};
use crate::clock::Clock;
use crate::domain::JobStore;
use crate::engine::{Command, Engine, EngineError, Event, PlaybackState, QueueState, Status};
use crate::player::Player;
use crate::proto::Protocol;
use crate::time::Millis;

/// How the session renders itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Human-readable command line (`stenora play FILE`).
    Interactive,
    /// Newline-delimited JSON (`stenora serve FILE`).
    Serve,
}

/// Run a session until the user quits, the input closes, or (for `serve`)
/// playback ends.
///
/// The accumulated job record is written on every exit path, including a
/// closed output pipe and an end-of-file in `serve` mode.
///
/// Protocol requests are answered between input polls; the listener itself is
/// optional so a session starts normally when port 5005 is already in use.
pub fn run<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    mode: Mode,
    path: PathBuf,
    defaults: ActionDefaults,
    protocol: Option<&mut Protocol>,
) -> Result<(), SessionError> {
    let outcome = run_inner(engine, mode, path, defaults, protocol);
    let closed = engine
        .handle(Command::Close)
        .map(|_| ())
        .map_err(SessionError::from);

    match (outcome, closed) {
        (Err(error), _) => Err(error),
        (Ok(()), Err(error)) => Err(error),
        (Ok(()), Ok(())) => Ok(()),
    }
}

fn run_inner<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    mode: Mode,
    path: PathBuf,
    defaults: ActionDefaults,
    mut protocol: Option<&mut Protocol>,
) -> Result<(), SessionError> {
    let interactive = mode == Mode::Interactive;
    let stdout_is_terminal = io::stdout().is_terminal();
    let mut input_open = true;
    let receiver = spawn_input();

    let opened = engine.handle(Command::Open(path))?;
    if let Some(protocol) = protocol.as_deref_mut() {
        protocol.on_file_opened(engine);
    }
    let mut summary = render_events(mode, opened)?;
    if mode == Mode::Serve {
        if let Some(error) = summary.error {
            return Err(SessionError::Playback(error));
        }
        if finished(&summary, engine) {
            return Ok(());
        }
    }

    if interactive && stdout_is_terminal {
        prompt()?;
    }

    loop {
        if let Some(protocol) = protocol.as_deref_mut() {
            let requested = protocol.poll(engine);
            let polled = render_events(mode, requested)?;
            summary.ended |= polled.ended;
            if mode == Mode::Serve {
                if let Some(error) = polled.error {
                    return Err(SessionError::Playback(error));
                }
                if finished(&summary, engine) {
                    return Ok(());
                }
            }
        }

        let events = engine.handle(Command::Poll)?;
        let polled = render_events(mode, events)?;
        summary.ended |= polled.ended;
        if mode == Mode::Serve {
            if let Some(error) = polled.error {
                return Err(SessionError::Playback(error));
            }
            if finished(&summary, engine)
                || (!input_open && engine.status().state == PlaybackState::Stopped)
            {
                return Ok(());
            }
        }

        if !input_open {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }

        match receiver.recv_timeout(Duration::from_millis(20)) {
            Ok(Input::Line(line)) => {
                let outcome = handle_line(engine, mode, &line, &defaults)?;
                match outcome {
                    LineOutcome::Continue => {
                        if interactive && stdout_is_terminal {
                            prompt()?;
                        }
                    }
                    LineOutcome::Quit => return Ok(()),
                }
            }
            Ok(Input::Eof) => {
                input_open = false;
                if interactive {
                    return Ok(());
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                input_open = false;
                if interactive {
                    return Ok(());
                }
            }
        }
    }
}

enum Input {
    Line(String),
    Eof,
}

enum LineOutcome {
    Continue,
    Quit,
}

fn spawn_input() -> mpsc::Receiver<Input> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let stdin = io::stdin();
        let mut lock = stdin.lock();
        let mut line = String::new();
        loop {
            line.clear();
            match lock.read_line(&mut line) {
                Ok(0) => {
                    let _ = sender.send(Input::Eof);
                    break;
                }
                Ok(_) => {
                    let line = line.trim_end_matches(['\r', '\n']).to_string();
                    if sender.send(Input::Line(line)).is_err() {
                        break;
                    }
                }
                Err(_) => {
                    let _ = sender.send(Input::Eof);
                    break;
                }
            }
        }
    });
    receiver
}

fn handle_line<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    mode: Mode,
    line: &str,
    defaults: &ActionDefaults,
) -> Result<LineOutcome, SessionError> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(LineOutcome::Continue);
    }

    let verb = trimmed
        .split_whitespace()
        .next()
        .unwrap_or(trimmed)
        .to_ascii_lowercase();

    match verb.as_str() {
        "quit" | "exit" | "q" => Ok(LineOutcome::Quit),
        "help" | "?" => {
            match mode {
                Mode::Interactive => write_line(&help_text(defaults))?,
                Mode::Serve => emit_error("help is not available in serve mode")?,
            }
            Ok(LineOutcome::Continue)
        }
        "status" => {
            let events = engine.handle(Command::Status)?;
            render_events(mode, events)?;
            Ok(LineOutcome::Continue)
        }
        _ => {
            let action = match parse_action(trimmed, defaults) {
                Ok(action) => action,
                Err(error) => {
                    return report_error(mode, &error.to_string()).map(|_| LineOutcome::Continue)
                }
            };
            match engine.handle(Command::Action(action)) {
                Ok(events) => {
                    render_events(mode, events)?;
                    // The prompt REPL has no live status line, so show the
                    // complete state after every action.
                    if mode == Mode::Interactive {
                        let status = engine.handle(Command::Status)?;
                        render_events(mode, status)?;
                    }
                    Ok(LineOutcome::Continue)
                }
                Err(error @ EngineError::Player(_)) => Err(error.into()),
                Err(error) => {
                    report_error(mode, &error.to_string())?;
                    Ok(LineOutcome::Continue)
                }
            }
        }
    }
}

#[derive(Debug, Default)]
struct RenderSummary {
    ended: bool,
    error: Option<String>,
}

/// Whether `serve` should end. End-of-file on the last queued job leaves the
/// engine `Ended`; a play-through advances it back to `Playing`, so the batch
/// continues instead of the stream closing.
fn finished<P: Player, S: JobStore, C: Clock>(
    summary: &RenderSummary,
    engine: &Engine<P, S, C>,
) -> bool {
    summary.ended && engine.status().state != PlaybackState::Playing
}

/// Render a batch of events and report terminal conditions.
fn render_events(mode: Mode, events: Vec<Event>) -> Result<RenderSummary, SessionError> {
    let mut summary = RenderSummary::default();
    for event in events {
        match &event {
            Event::Ended { .. } => summary.ended = true,
            Event::Error { message } => summary.error = Some(message.clone()),
            _ => {}
        }
        match mode {
            Mode::Interactive => render_interactive(&event)?,
            Mode::Serve => emit_json(&event)?,
        }
    }
    Ok(summary)
}

fn render_interactive(event: &Event) -> Result<(), SessionError> {
    let line = match event {
        Event::File { path } => format!("file: {path}"),
        Event::State { state } => format!("state: {state}"),
        Event::Position { .. } => return Ok(()),
        Event::Duration { duration_ms } => {
            format!("duration: {}", Millis::new(*duration_ms).format_clock())
        }
        Event::Rate { rate } => format!("rate: {rate:.2}x"),
        Event::Volume { volume, muted } => {
            if *muted {
                format!("volume: {volume} (muted)")
            } else {
                format!("volume: {volume}")
            }
        }
        Event::Loop { start_ms, end_ms } => match (start_ms, end_ms) {
            (Some(start), Some(end)) => format!(
                "loop: {} - {}",
                Millis::new(*start).format_clock(),
                Millis::new(*end).format_clock()
            ),
            (Some(start), None) => {
                format!("loop start: {}", Millis::new(*start).format_clock())
            }
            _ => "loop: off".to_string(),
        },
        Event::TimeZoom { active } => {
            if *active {
                "zoom: on".to_string()
            } else {
                "zoom: off".to_string()
            }
        }
        Event::Silences { silences } => {
            let mut lines = format!("silences: {} registered", silences.len());
            for silence in silences {
                lines.push_str(&format!(
                    "\n  {} - {}  ({} s, jump {})",
                    silence.start().format_clock(),
                    silence.end().format_clock(),
                    (silence.duration_ms / 1000.0).round() as i64,
                    silence.jump().format_clock()
                ));
            }
            lines
        }
        Event::SilenceDetectStarted { path } => {
            format!("silence detection started: {path} (running in background)")
        }
        Event::SilenceDetected { silence, .. } => crate::silence::format_silence_progress(silence),
        Event::SilenceDetectionFinished { silences, .. } => {
            crate::silence::format_silence_summary(silences).join("\n")
        }
        Event::SilenceJump { enabled } => {
            if *enabled {
                "silence jumping: on".to_string()
            } else {
                "silence jumping: off".to_string()
            }
        }
        Event::SilenceSkip { from_ms, to_ms } => format!(
            "silence: skipped {} -> {}",
            Millis::new(*from_ms).format_clock(),
            Millis::new(*to_ms).format_clock()
        ),
        Event::Equalizer {
            preset,
            enabled,
            modified,
            gains,
            high_pass,
            low_pass,
            notch,
        } => format!(
            "{}  {} bands",
            crate::eq::status_label(preset, *enabled, *modified, *high_pass, *low_pass, *notch),
            gains.len()
        ),
        Event::EqPresets { presets } => format!("eq presets: {}", presets.join(", ")),
        Event::Queue { state } => render_queue(state),
        Event::Recent { entries } => format!("recent: {} entries", entries.len()),
        Event::Peaks { path, peaks } => format!("peaks: {path} ({} buckets)", peaks.len()),
        Event::Ended { reason } => format!("ended: {reason}"),
        Event::Error { message } => format!("error: {message}"),
        Event::Notice { message } => format!("notice: {message}"),
        Event::Styles { view } => format!(
            "style {} {} #{} ({})",
            view.kind,
            view.resolution.style_type,
            view.resolution
                .style_id
                .map(|id| id.to_string())
                .unwrap_or_else(|| "generated".to_string()),
            view.resolution.resolved_from.as_str()
        ),
        Event::StyleCreated {
            style_type,
            style_id,
        } => format!("created {style_type} style {style_id}"),
        Event::StyleDeleted {
            style_type,
            style_id,
        } => format!("deleted {style_type} style {style_id}"),
        Event::Clients { clients } => format!("clients: {} entries", clients.len()),
        Event::ClientAssigned {
            client_id,
            name,
            path,
        } => {
            format!("assigned #{client_id} {name} \u{2192} {path}")
        }
        Event::ClientUnassigned { path } => format!("{path} \u{2192} (unassigned)"),
        Event::ClientAdded { client_id, name } => format!("added client #{client_id} {name}"),
        Event::ClientRenamed { client_id, name } => format!("renamed client #{client_id} {name}"),
        Event::ClientDeleted {
            client_id,
            name,
            detached,
            detached_recents,
        } => format!("deleted client #{client_id} {name} (detached {detached}, {detached_recents} recent(s))"),
        Event::Status { status } => status_line(status),
    };
    write_line(&line)
}

fn render_queue(state: &QueueState) -> String {
    if state.entries.is_empty() {
        return "job queue is empty".to_string();
    }

    let total = state.entries.len();
    let mut header = if state.position > 0 {
        format!("job queue: {} of {total}", state.position)
    } else {
        format!(
            "job queue: {total} {}",
            if total == 1 { "entry" } else { "entries" }
        )
    };
    header.push_str(&format!(" ({} remaining, {}", state.remaining, state.order));
    if state.play_through {
        header.push_str(", play-through");
    }
    header.push(')');

    let mut lines = header;
    for (index, entry) in state.entries.iter().enumerate() {
        let marker = if state.position == index + 1 {
            "*"
        } else {
            " "
        };
        let status = entry
            .status
            .map(|status| status.label())
            .unwrap_or_else(|| "unplayed".to_string());
        lines.push_str(&format!(
            "\n{marker} {:>2}. [{status}] {}",
            index + 1,
            entry.filename.display()
        ));
    }
    lines
}

fn status_line(status: &Status) -> String {
    let duration = status
        .duration_ms
        .map(|duration| Millis::new(duration).format_clock())
        .unwrap_or_else(|| "--:--.---".to_string());
    let mute = if status.muted { " muted" } else { "" };
    let silence_text = if status.silence_jump {
        " silence-skip"
    } else {
        ""
    };
    let loop_text = match (status.loop_start_ms, status.loop_end_ms) {
        (Some(start), Some(end)) => format!(
            " loop {}-{}",
            Millis::new(start).format_clock(),
            Millis::new(end).format_clock()
        ),
        _ => String::new(),
    };
    let eq_text = crate::eq::status_label(
        &status.eq_preset,
        status.eq_enabled,
        status.eq_modified,
        false,
        false,
        false,
    );
    format!(
        "{} / {}  {}  {:.2}x  vol {}{}{}{}  {}",
        Millis::new(status.position_ms).format_clock(),
        duration,
        status.state,
        status.rate,
        status.volume,
        mute,
        loop_text,
        silence_text,
        eq_text
    )
}

fn emit_json(event: &Event) -> Result<(), SessionError> {
    let text =
        serde_json::to_string(event).map_err(|error| SessionError::Json(error.to_string()))?;
    write_line(&text)
}

fn emit_error(message: &str) -> Result<(), SessionError> {
    emit_json(&Event::Error {
        message: message.to_string(),
    })
}

fn report_error(mode: Mode, message: &str) -> Result<(), SessionError> {
    match mode {
        Mode::Interactive => {
            let mut stderr = io::stderr().lock();
            let _ = writeln!(stderr, "error: {message}");
            let _ = stderr.flush();
            Ok(())
        }
        Mode::Serve => emit_error(message),
    }
}

fn write_line(line: &str) -> Result<(), SessionError> {
    let mut stdout = io::stdout().lock();
    match writeln!(stdout, "{line}") {
        Ok(()) => stdout.flush().map_err(output_error),
        Err(error) => Err(output_error(error)),
    }
}

fn prompt() -> Result<(), SessionError> {
    let mut stdout = io::stdout().lock();
    match write!(stdout, "stenora> ") {
        Ok(()) => stdout.flush().map_err(output_error),
        Err(error) => Err(output_error(error)),
    }
}

fn output_error(error: io::Error) -> SessionError {
    if error.kind() == io::ErrorKind::BrokenPipe {
        SessionError::OutputClosed
    } else {
        SessionError::Io(error)
    }
}

fn help_text(defaults: &ActionDefaults) -> String {
    let rate_line = format!(
        "  rate SPEED                 e.g. `rate 1.5`; `rate +{:.2}` steps",
        defaults.rate_step
    );
    [
        "commands:",
        "  play | pause | play-pause | stop",
        "  seek POSITION|PERCENT      absolute/relative seek, e.g. `seek 1:02:03.5`, `seek 50%`, `seek +25%`",
        "  jump OFFSET|PERCENT        relative jump, e.g. `jump -4`, `jump 25%`",
        "  back [SECONDS] | forward [SECONDS]",
        rate_line.as_str(),
        "  faster | slower | normal",
        "  volume N | volume +N | volume -N | volume-up | volume-down",
        "  mute [on|off|toggle]",
        "  loop START END | loop start | loop end | loop off",
        "  silence-detect [MIN_SECONDS DB_MODIFIER]  find and register silences (ffmpeg)",
        "                             uses config.toml silence.min_duration_seconds / db_modifier when omitted (min 2-120, modifier -8..5)",
        "  silences                   list the registered silences",
        "  silence-prev | silence-next  jump to the previous/next silence",
        "  silence-goto N             jump to registered silence N",
        "  silence-jump [on|off|toggle]  skip registered silences while playing",
        "  silence-reduce [SECONDS]  write a reduced copy; the original is kept",
        "  eq on|off|toggle           enable or disable the 15-band equaliser",
        "  eq preset NAME             load a shipped or user preset",
        "  eq list                    list the available presets",
        "  eq gain BAND dB            set one band (1-15) within -70..+30 dB",
        "  eq adjust BAND dB          add to one band, clamped to the range",
        "  eq highpass|lowpass|notch [on|off|toggle]",
        "                             toggle the low/high-pass or notch filter",
        "  queue-add [FILE ...]      add files (default: the current file) to the job queue",
        "  queue | queue-list        list the job queue with statuses",
        "  queue-remove [FILE]       remove a file (default: the current file)",
        "  queue-clear               remove every queued file",
        "  queue-next | queue-prev   move to the next/previous queued file",
        "  queue-play | queue-random play through in order or at random",
        "  delete-job [FILE]         delete a job record and its queue entry",
        "  status",
        "  quit",
    ]
    .join("\n")
}

/// A session failure that must end the process.
#[derive(Debug)]
pub enum SessionError {
    Engine(EngineError),
    Io(io::Error),
    Json(String),
    /// The player reported a fatal error during the session.
    Playback(String),
    /// The consumer of the event stream went away (for example `| head`).
    OutputClosed,
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Engine(error) => write!(f, "{error}"),
            Self::Io(error) => write!(f, "cannot write session output: {error}"),
            Self::Json(error) => write!(f, "cannot render JSON: {error}"),
            Self::Playback(message) => f.write_str(message),
            Self::OutputClosed => f.write_str("output stream closed"),
        }
    }
}

impl std::error::Error for SessionError {}

impl From<EngineError> for SessionError {
    fn from(error: EngineError) -> Self {
        Self::Engine(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::FakePlayer;
    use std::path::PathBuf;

    fn engine() -> Engine<FakePlayer> {
        let mut engine = Engine::new(FakePlayer::new(), 100);
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");
        engine
    }

    #[test]
    fn status_line_shows_position_duration_state_rate_and_volume() {
        let mut engine = engine();
        let events = engine.handle(Command::Status).expect("status");
        let Event::Status { status } = &events[0] else {
            panic!("expected status");
        };
        let line = status_line(status);
        assert!(line.contains("00:00.000 / --:--.---"), "{line}");
        assert!(line.contains("playing"), "{line}");
        assert!(line.contains("1.00x"), "{line}");
        assert!(line.contains("vol 100"), "{line}");
    }

    #[test]
    fn quit_is_a_control_word_not_an_action() {
        let mut engine = engine();
        let defaults = crate::action::ActionDefaults::new(4.0, 20);
        assert!(matches!(
            handle_line(&mut engine, Mode::Interactive, "quit", &defaults),
            Ok(LineOutcome::Quit)
        ));
    }

    #[test]
    fn a_play_through_ended_event_does_not_close_the_stream() {
        let mut engine = engine();
        let ended = RenderSummary {
            ended: true,
            error: None,
        };
        // Play-through has already loaded the next file by the time the
        // caller renders `ended`.
        assert!(!finished(&ended, &engine));

        engine
            .handle(Command::Action(crate::action::Action::Stop))
            .expect("stop");
        assert!(finished(&ended, &engine));
    }
}
