//! The LibreOffice extension protocol.
//!
//! The wire contract is fixed by `docs/protocol.md` and replayable through
//! `fixtures/protocol/transcripts.json`. This module owns the byte-level
//! request handling; the `server` submodule owns the TCP listener and [`Protocol`] joins
//! the two to a live [`Engine`].
//!
//! The reference handler is the oracle, including its quirks. Where Stenora
//! deliberately differs (crash paths are closed instead of left open, the
//! zero-offset timecode modal is not shown), the decision is recorded in
//! `docs/protocol.md` §13.
//!
//! Ticket 08 covers the playback and timestamp surface. Commands owned by
//! ticket 09 (linking, speakers, pedals, invoices and the remaining reads)
//! are recognised so they close silently instead of being answered with
//! `Invalid request`; their real behaviour lands with that ticket.

mod server;

pub use server::{Inbound, ProtocolServer};

use std::fmt;

use crate::action::Action;
use crate::clock::Clock;
use crate::config::TimeDisplay;
use crate::domain::{JobStore, StoreError};
use crate::engine::{Command, Engine, Event, PlaybackState};
use crate::player::Player;
use crate::style::{resolve_style, StyleStore, StyleType};
use crate::time::{Millis, Secs};
use crate::timestamp::format_timestamp;

/// The reference's reply to a request whose command is unrecognised.
pub const INVALID_REQUEST: &[u8] = b"Invalid request\n";

/// Settings the protocol handler inherits from `config.toml`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProtocolSettings {
    /// `playback.jump_seconds`, used by `back` and `forward`.
    pub jump: Secs,
    /// `playback.volume_step`, used by `volup` and `voldown`.
    pub volume_step: i64,
    /// `playback.instant_loop_seconds`.
    pub instant_loop_seconds: Secs,
    /// `playback.instant_loop_speed`.
    pub instant_loop_speed: f64,
    /// `playback.instant_speed`, toggled by `speed`.
    pub instant_speed: f64,
    /// `timestamps.time_display`, used by `get_length` and the `pause` reply.
    pub time_display: TimeDisplay,
}

impl Default for ProtocolSettings {
    fn default() -> Self {
        Self {
            jump: Secs::new(4.0),
            volume_step: 20,
            instant_loop_seconds: Secs::new(10.0),
            instant_loop_speed: 1.0,
            instant_speed: 0.75,
            time_display: TimeDisplay::Hours,
        }
    }
}

/// One request's view of the session.
///
/// Positions are milliseconds, matching the reference's macro path. A
/// negative position means "nothing playing", exactly as GStreamer reports
/// it; `stopped_length_ms` is the retained length the reference uses as the
/// stopped fallback.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub state: PlaybackState,
    pub position_ms: f64,
    pub stopped_length_ms: f64,
    /// `running_length` in whole seconds; zero when the file is not loaded.
    pub running_length_s: i64,
    pub timecode_diff_ms: i64,
    pub client_id: i64,
    pub rate: f64,
    pub loop_active: bool,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            state: PlaybackState::Idle,
            position_ms: -1.0,
            stopped_length_ms: 0.0,
            running_length_s: 0,
            timecode_diff_ms: 0,
            client_id: 0,
            rate: 1.0,
            loop_active: false,
        }
    }
}

/// State that survives across requests.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RuntimeState {
    /// The reference's `style_id_override`; `0` means no override.
    pub style_override: i64,
    /// The reference's `backup_rate`, restored by a second `speed` toggle.
    pub backup_rate: Option<f64>,
}

/// What one request produces.
#[derive(Debug, Clone, PartialEq)]
pub struct RequestOutcome {
    /// Bytes to send. `None` closes the connection silently.
    pub reply: Option<Vec<u8>>,
    /// Actions the session should dispatch, in order.
    pub actions: Vec<Action>,
    /// A new timestamp-style override, when `timestamp<N>` was requested.
    pub style_override: Option<i64>,
}

impl RequestOutcome {
    fn silent() -> Self {
        Self {
            reply: None,
            actions: Vec::new(),
            style_override: None,
        }
    }

    fn text(reply: impl Into<Vec<u8>>) -> Self {
        Self {
            reply: Some(reply.into()),
            actions: Vec::new(),
            style_override: None,
        }
    }
}

/// A failure while answering a request.
#[derive(Debug)]
pub enum ProtocolError {
    Store(StoreError),
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(error) => write!(f, "cannot resolve the timestamp style: {error}"),
        }
    }
}

impl std::error::Error for ProtocolError {}

impl From<StoreError> for ProtocolError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

/// Answer one request exactly as the 8.6.0 reference handler does.
///
/// `request` is the raw UTF-8 request; the handler strips it and treats the
/// first line as the command, exactly like the reference. The snapshot is the
/// pre-request state: replies are computed before any returned action is
/// dispatched.
pub fn handle_request(
    request: &str,
    snapshot: &Snapshot,
    runtime: &mut RuntimeState,
    styles: &dyn StyleStore,
    settings: &ProtocolSettings,
) -> Result<RequestOutcome, ProtocolError> {
    let data = request.trim();
    let Some(command) = data.lines().next() else {
        // Python: `data.splitlines()` is empty and the unpack raises. Stenora
        // closes the connection without replying (docs/protocol.md §13).
        return Ok(RequestOutcome::silent());
    };

    if let Some(argument) = command.strip_prefix("seek") {
        return Ok(seek(argument, snapshot));
    }
    if let Some(argument) = command.strip_prefix("timestamp") {
        return Ok(select_style(argument, runtime));
    }
    if command.starts_with("speaker") {
        // Ticket 09: the request is understood but not answered yet.
        return Ok(RequestOutcome::silent());
    }

    match command {
        "get_time" | "get_timeB" => {
            timestamp_reply(StyleType::Timestamp, snapshot, runtime, styles, false)
        }
        "get_timecode" => timestamp_reply(StyleType::Timestamp, snapshot, runtime, styles, true),
        "get_unclear" => timestamp_reply(StyleType::Unclear, snapshot, runtime, styles, false),
        "get_unclearends" => {
            timestamp_reply(StyleType::Unclearends, snapshot, runtime, styles, false)
        }
        "get_user1" => timestamp_reply(StyleType::User1, snapshot, runtime, styles, false),
        "get_user2" => timestamp_reply(StyleType::User2, snapshot, runtime, styles, false),
        "get_user3" => timestamp_reply(StyleType::User3, snapshot, runtime, styles, false),
        "get_frameno" => Ok(frame_number(snapshot)),
        "get_length" => Ok(RequestOutcome::text(format!(
            "{}\n",
            calc_timestamp(snapshot.running_length_s as f64, settings.time_display)
        ))),
        "pause" => Ok(pause(snapshot, settings)),
        "back" => Ok(jump(snapshot, Secs::new(-settings.jump.as_f64()))),
        "forward" => Ok(jump(snapshot, settings.jump)),
        "faster" => Ok(rate_step(snapshot, 0.10, RateBounds::Faster)),
        "slower" => Ok(rate_step(snapshot, -0.10, RateBounds::Slower)),
        "normal" => Ok(reset_rate(snapshot)),
        "voldown" => Ok(volume_step(-settings.volume_step)),
        "volup" => Ok(volume_step(settings.volume_step)),
        "loop" => Ok(instant_loop(snapshot, runtime, settings)),
        "speed" => Ok(instant_speed(snapshot, runtime, settings)),
        // Fire-and-forget commands owned by later tickets. The reference
        // sends nothing for these, so closing silently is wire-identical.
        "zoom" | "mark" | "trackon" | "trackoff" | "monitor" | "shortcuts" | "pedal1"
        | "pedal2" | "pedal3" | "pedal4" => Ok(RequestOutcome::silent()),
        // Commands owned by ticket 09 and ticket 16 that normally reply. Until
        // those tickets land, a silent close keeps a macro from inserting an
        // "Invalid request" string into Writer.
        "filename" | "link" | "load" | "invoice" | "client" | "invoicenumber" | "get_pedals"
        | "get_shortcuts" | "get_Shortcut" => Ok(RequestOutcome::silent()),
        _ => Ok(RequestOutcome::text(INVALID_REQUEST.to_vec())),
    }
}

/// The reference guards transport and speed commands on the player being
/// PLAYING or PAUSED.
fn is_active(state: PlaybackState) -> bool {
    matches!(state, PlaybackState::Playing | PlaybackState::Paused)
}

fn timestamp_reply(
    style_type: StyleType,
    snapshot: &Snapshot,
    runtime: &RuntimeState,
    styles: &dyn StyleStore,
    apply_timecode: bool,
) -> Result<RequestOutcome, ProtocolError> {
    let mut ptime = effective_ptime(snapshot);
    if ptime <= 0.0 {
        // Position zero and "nothing loaded" are wire-silent in the reference.
        return Ok(RequestOutcome::silent());
    }
    if apply_timecode {
        ptime += snapshot.timecode_diff_ms as f64;
    }

    let resolution = resolve_style(
        styles,
        style_type,
        runtime.style_override,
        Some(snapshot.client_id),
    )?;
    let stamp = format_timestamp(Millis::new(ptime), &resolution.style);
    Ok(RequestOutcome::text(stamp.stamp_string.into_bytes()))
}

fn seek(argument: &str, snapshot: &Snapshot) -> RequestOutcome {
    let Ok(seconds) = argument.trim().parse::<i64>() else {
        // The reference raises ValueError before sending anything.
        return RequestOutcome::silent();
    };
    // `int(sk_time - timecode_diff/1000)` truncates toward zero.
    let target = (seconds as f64 - snapshot.timecode_diff_ms as f64 / 1000.0).trunc() as i64;
    // The reference has no lower clamp; OnSeek itself ignores a target <= 0.
    // A target at or past the length is ignored.
    if target > 0 && target < snapshot.running_length_s {
        RequestOutcome {
            reply: None,
            actions: vec![Action::Seek {
                position: Millis::new(target as f64 * 1000.0),
            }],
            style_override: None,
        }
    } else {
        RequestOutcome::silent()
    }
}

fn select_style(argument: &str, runtime: &mut RuntimeState) -> RequestOutcome {
    let Ok(style_id) = argument.trim().parse::<i64>() else {
        // The reference raises ValueError before sending anything.
        return RequestOutcome::silent();
    };
    runtime.style_override = style_id;
    RequestOutcome {
        reply: Some(b"Ok\n".to_vec()),
        actions: Vec::new(),
        style_override: Some(style_id),
    }
}

fn frame_number(snapshot: &Snapshot) -> RequestOutcome {
    // The reference falls back to 25 fps when the player has not reported a
    // video frame rate. Stenora does not observe one yet.
    let fps = 25.0;
    // A negative position means nothing is loaded; GStreamer's position query
    // then rounds to frame zero rather than a negative frame.
    let seconds = if snapshot.position_ms < 0.0 {
        0.0
    } else {
        snapshot.position_ms / 1000.0
    };
    // Python's round() is half-to-even.
    let frame = (seconds * fps).round_ties_even() as i64;
    RequestOutcome::text(format!("{frame}\n"))
}

fn pause(snapshot: &Snapshot, settings: &ProtocolSettings) -> RequestOutcome {
    // Quirk 9.1: the reference passes milliseconds to a seconds formatter.
    let at = calc_timestamp(effective_ptime(snapshot), settings.time_display);
    let mut outcome = RequestOutcome::text(format!("pausing at {at}\n"));
    if is_active(snapshot.state) {
        // OnPause toggles: pause when playing, resume when paused.
        outcome.actions.push(Action::PlayPause);
    }
    outcome
}

fn jump(snapshot: &Snapshot, by: Secs) -> RequestOutcome {
    if !is_active(snapshot.state) {
        return RequestOutcome::silent();
    }
    RequestOutcome {
        reply: None,
        actions: vec![Action::Jump { by }],
        style_override: None,
    }
}

enum RateBounds {
    Faster,
    Slower,
}

fn rate_step(snapshot: &Snapshot, delta: f64, bounds: RateBounds) -> RequestOutcome {
    if !is_active(snapshot.state) {
        return RequestOutcome::silent();
    }
    let target = match bounds {
        // OnFast only raises the rate while it is below 2.0.
        RateBounds::Faster if snapshot.rate < 2.0 => snapshot.rate + delta,
        // OnSlow only lowers the rate while it is above 0.6.
        RateBounds::Slower if snapshot.rate > 0.6 => snapshot.rate + delta,
        _ => snapshot.rate,
    };
    let mut outcome = RequestOutcome::silent();
    if (target - snapshot.rate).abs() > f64::EPSILON {
        outcome.actions.push(Action::SetRate { rate: target });
    }
    outcome
}

fn reset_rate(snapshot: &Snapshot) -> RequestOutcome {
    if !is_active(snapshot.state) {
        return RequestOutcome::silent();
    }
    RequestOutcome {
        reply: None,
        actions: vec![Action::SetRate { rate: 1.0 }],
        style_override: None,
    }
}

fn volume_step(delta: i64) -> RequestOutcome {
    RequestOutcome {
        reply: None,
        actions: vec![Action::AdjustVolume { delta }],
        style_override: None,
    }
}

fn instant_loop(
    snapshot: &Snapshot,
    runtime: &mut RuntimeState,
    settings: &ProtocolSettings,
) -> RequestOutcome {
    if !is_active(snapshot.state) {
        return RequestOutcome::silent();
    }

    if snapshot.loop_active {
        // A second `loop` cancels the active loop.
        let mut outcome = RequestOutcome {
            reply: None,
            actions: vec![Action::ClearLoop],
            style_override: None,
        };
        if settings.instant_loop_speed != 1.0 {
            if let Some(rate) = runtime.backup_rate.take() {
                outcome.actions.push(Action::SetRate { rate });
            }
        }
        return outcome;
    }

    let end = snapshot.position_ms;
    let start = (end - settings.instant_loop_seconds.as_millis().as_f64()).max(0.0);
    if end <= 0.0 || start >= end {
        return RequestOutcome::silent();
    }

    let mut outcome = RequestOutcome {
        reply: None,
        actions: vec![
            Action::SetLoop {
                start: Millis::new(start),
                end: Millis::new(end),
            },
            Action::Seek {
                position: Millis::new(start),
            },
        ],
        style_override: None,
    };
    if (settings.instant_loop_speed - snapshot.rate).abs() > f64::EPSILON {
        runtime.backup_rate = Some(snapshot.rate);
        outcome.actions.push(Action::SetRate {
            rate: settings.instant_loop_speed,
        });
    }
    outcome
}

fn instant_speed(
    snapshot: &Snapshot,
    runtime: &mut RuntimeState,
    settings: &ProtocolSettings,
) -> RequestOutcome {
    if !is_active(snapshot.state) {
        return RequestOutcome::silent();
    }

    let target = if (snapshot.rate - settings.instant_speed).abs() > f64::EPSILON {
        runtime.backup_rate = Some(snapshot.rate);
        settings.instant_speed
    } else {
        runtime.backup_rate.take().unwrap_or(1.0)
    };

    let mut outcome = RequestOutcome::silent();
    if (target - snapshot.rate).abs() > f64::EPSILON {
        outcome.actions.push(Action::SetRate { rate: target });
    }
    outcome
}

/// The reference's stopped-length substitution, applied before every
/// position-dependent reply.
pub fn effective_ptime(snapshot: &Snapshot) -> f64 {
    if snapshot.position_ms < 0.0 && snapshot.stopped_length_ms > 0.0 {
        snapshot.stopped_length_ms
    } else {
        snapshot.position_ms
    }
}

/// The reference's `calc_Timestamp`: seconds, truncated, rendered with the
/// configured time display.
pub fn calc_timestamp(ctime: f64, display: TimeDisplay) -> String {
    let sec = ctime as i64;
    let (minutes_total, seconds) = divmod(sec, 60);
    let (hours, minutes) = divmod(minutes_total, 60);
    if hours > 0 {
        match display {
            TimeDisplay::Hours => format!("{hours:02}:{minutes:02}:{seconds:02}"),
            TimeDisplay::Minutes => format!("{minutes_total:02}:{seconds:02}"),
        }
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

fn divmod(value: i64, divisor: i64) -> (i64, i64) {
    (value.div_euclid(divisor), value.rem_euclid(divisor))
}

/// The live protocol: a listener plus the handler that answers against one
/// engine.
pub struct Protocol {
    server: ProtocolServer,
    styles: Box<dyn StyleStore>,
    settings: ProtocolSettings,
    runtime: RuntimeState,
}

impl Protocol {
    pub fn new(
        server: ProtocolServer,
        styles: Box<dyn StyleStore>,
        settings: ProtocolSettings,
    ) -> Self {
        Self {
            server,
            styles,
            settings,
            runtime: RuntimeState::default(),
        }
    }

    /// Adopt the newly opened file's stored style override, as the reference
    /// does when it loads a job's `Style_id`.
    pub fn on_file_opened<P: Player, S: JobStore, C: Clock>(&mut self, engine: &Engine<P, S, C>) {
        // The reference only pushes a file's style id into the spin control
        // when it is non-zero; otherwise the previous selection persists.
        if let Some(style_id) = engine
            .current_job_settings()
            .map(|settings| settings.style_id)
            .filter(|style_id| *style_id != 0)
        {
            self.runtime.style_override = style_id;
        }
    }

    /// Answer every request waiting on the listener.
    pub fn poll<P: Player, S: JobStore, C: Clock>(
        &mut self,
        engine: &mut Engine<P, S, C>,
    ) -> Vec<Event> {
        let mut events = Vec::new();

        while let Some(inbound) = self.server.try_recv() {
            let snapshot = self.snapshot(engine);
            let outcome = handle_request(
                &inbound.request,
                &snapshot,
                &mut self.runtime,
                self.styles.as_ref(),
                &self.settings,
            );

            let reply = match outcome {
                Ok(outcome) => {
                    if let Some(style_id) = outcome.style_override {
                        if let Err(error) = engine.handle(Command::SetStyleOverride(style_id)) {
                            events.push(Event::Notice {
                                message: format!("cannot store the timestamp style: {error}"),
                            });
                        }
                    }
                    for action in outcome.actions {
                        match engine.handle(Command::Action(action)) {
                            Ok(produced) => events.extend(produced),
                            Err(error) => events.push(Event::Notice {
                                message: format!(
                                    "the Writer request could not act on playback: {error}"
                                ),
                            }),
                        }
                    }
                    outcome.reply
                }
                Err(error) => {
                    events.push(Event::Notice {
                        message: error.to_string(),
                    });
                    None
                }
            };

            inbound.respond(reply);
        }

        events
    }

    fn snapshot<P: Player, S: JobStore, C: Clock>(&self, engine: &Engine<P, S, C>) -> Snapshot {
        let status = engine.status();
        let job = engine.current_job_settings();
        let state = status.state;
        let loaded = is_active(state);
        let duration = status.duration_ms.unwrap_or(0.0);

        Snapshot {
            state,
            // The reference's GStreamer position query is negative whenever a
            // file is not loaded; the duration is then the retained
            // stopped length.
            position_ms: if loaded { status.position_ms } else { -1.0 },
            stopped_length_ms: if loaded { 0.0 } else { duration },
            running_length_s: if loaded {
                (duration / 1000.0) as i64
            } else {
                0
            },
            timecode_diff_ms: job.map(|job| job.timecode_diff_ms).unwrap_or_default(),
            client_id: job.map(|job| job.client_id).unwrap_or_default(),
            rate: status.rate,
            loop_active: status.loop_start_ms.is_some() && status.loop_end_ms.is_some(),
        }
    }
}

#[cfg(test)]
mod tests;
