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
//! The handler covers the complete 8.6.0 command set: playback and timestamps,
//! document linking and loading, speakers and phrases, pedal enumeration, the
//! invoice/client reads and the shortcut state. Database work the Writer
//! macros drive directly lives behind [`WriterData`]; linking and loading are
//! returned as session updates so the engine remains the only writer of
//! playback state.

mod server;
mod speaker;
pub mod writer;

pub use server::{Inbound, ProtocolServer};
pub use speaker::{SpeakerRow, SpeakerTable};
pub use writer::{ClientRecord, EmptyWriterData, FinishedJob, InvoiceInfo, WriterData};

use std::fmt;
use std::path::PathBuf;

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

/// The reference `GetPedalList` output for the shipped defaults.
pub const DEFAULT_PEDAL_LISTING: &str = "\
Pedal event Id             No pedal defined\n\
\n\
Pedal 1                    Jump Back\n\
Pedal 2                    Play/Pause\n\
Pedal 3                    Jump Forward\n\
Pedal 4                    *Pedal De-activated*\n\
\n\
Alt  + Pedal 1             *Pedal De-activated*\n\
Alt  + Pedal 2             *Pedal De-activated*\n\
Alt  + Pedal 3             *Pedal De-activated*\n\
\n\
Ctrl + Pedal 1             *Pedal De-activated*\n\
Ctrl + Pedal 2             *Pedal De-activated*\n\
Ctrl + Pedal 3             *Pedal De-activated*\n\
\n\
Shft + Pedal 1             *Pedal De-activated*\n\
Shft + Pedal 2             *Pedal De-activated*\n\
Shft + Pedal 3             *Pedal De-activated*\n";

/// Settings the protocol handler inherits from configuration.
#[derive(Debug, Clone, PartialEq)]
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
    /// `playback.autosave_format`, used when the client has no `Doc_format`.
    pub autosave_format: String,
    /// The rendered `get_pedals` block for the configured bindings.
    pub pedal_listing: String,
    /// The `shortcuts.txt` path shown by `get_shortcuts`.
    pub shortcuts_file: String,
    /// `monitoring.enabled` at session start.
    pub shortcuts_enabled: bool,
    /// Whether monitored logging is running at session start.
    pub monitor_running: bool,
    /// `monitoring.track_keys`: characters that fire a timestamp.
    pub track_keys: Vec<String>,
    /// `macros.hotkeys`: the timestamp macro each tracked key fires.
    pub track_macros: Vec<String>,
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
            autosave_format: ".odt".to_string(),
            pedal_listing: DEFAULT_PEDAL_LISTING.to_string(),
            shortcuts_file: "shortcuts.txt".to_string(),
            shortcuts_enabled: false,
            monitor_running: false,
            track_keys: vec!["None".to_string(); 3],
            track_macros: vec!["None".to_string(); 3],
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
    /// The media the session currently has loaded; `None` means no media.
    pub media_path: Option<String>,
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
            media_path: None,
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
    /// `SHORTCUTS`/`self.shortcuts_enabled`: whether text replacement is on.
    pub shortcuts_enabled: bool,
    /// `self.monitor_listener`: whether monitored logging is running.
    pub monitor_running: bool,
    /// Whether the extension's `XKeyHandler` tracker is installed. The
    /// reference's X11 listener is gone; the extension owns the real tracker.
    pub tracking_running: bool,
    /// The last expansion, reported by `get_Shortcut`; `None` before the first
    /// one (the reference raises there and never replies).
    pub last_shortcut: Option<(String, String)>,
}

/// A document pairing the `link` command wants the engine to store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentUpdate {
    /// Store this decoded name.
    Set(String),
    /// Clear the pairing (the `Unlink` sentinel).
    Clear,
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
    /// A document pairing to store on the current job (`link`).
    pub document: Option<DocumentUpdate>,
    /// A file to open and play before the reply is read (`load`).
    pub open: Option<PathBuf>,
    /// A zero-based pedal slot whose binding should be dispatched.
    pub pedal: Option<usize>,
    /// A non-fatal session notice produced by this request.
    pub notice: Option<String>,
}

impl RequestOutcome {
    fn silent() -> Self {
        Self {
            reply: None,
            actions: Vec::new(),
            style_override: None,
            document: None,
            open: None,
            pedal: None,
            notice: None,
        }
    }

    fn text(reply: impl Into<Vec<u8>>) -> Self {
        Self {
            reply: Some(reply.into()),
            ..Self::silent()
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

/// Everything one request can read or change.
pub struct RequestContext<'a> {
    pub snapshot: &'a Snapshot,
    pub runtime: &'a mut RuntimeState,
    pub styles: &'a dyn StyleStore,
    pub data: &'a mut dyn WriterData,
    pub speakers: &'a SpeakerTable,
    pub settings: &'a ProtocolSettings,
}

/// Answer one request exactly as the 8.6.0 reference handler does.
///
/// `request` is the raw UTF-8 request; the handler strips it and treats the
/// first line as the command, exactly like the reference. The snapshot is the
/// pre-request state: replies are computed before any returned action is
/// dispatched.
pub fn handle_request(
    request: &str,
    context: &mut RequestContext<'_>,
) -> Result<RequestOutcome, ProtocolError> {
    let data = request.trim();
    let Some(command) = data.lines().next() else {
        // Python: `data.splitlines()` is empty and the unpack raises. Stenora
        // closes the connection without replying (docs/protocol.md §13).
        return Ok(RequestOutcome::silent());
    };

    if let Some(argument) = command.strip_prefix("seek") {
        return Ok(seek(argument, context.snapshot));
    }
    if let Some(argument) = command.strip_prefix("timestamp") {
        return Ok(select_style(argument, context.runtime));
    }
    if command.starts_with("speaker") {
        return Ok(speaker(command, context));
    }

    match command {
        "get_time" | "get_timeB" => timestamp_reply(
            StyleType::Timestamp,
            context.snapshot,
            context.runtime,
            context.styles,
            false,
        ),
        "get_timecode" => timestamp_reply(
            StyleType::Timestamp,
            context.snapshot,
            context.runtime,
            context.styles,
            true,
        ),
        "get_unclear" => timestamp_reply(
            StyleType::Unclear,
            context.snapshot,
            context.runtime,
            context.styles,
            false,
        ),
        "get_unclearends" => timestamp_reply(
            StyleType::Unclearends,
            context.snapshot,
            context.runtime,
            context.styles,
            false,
        ),
        "get_user1" => timestamp_reply(
            StyleType::User1,
            context.snapshot,
            context.runtime,
            context.styles,
            false,
        ),
        "get_user2" => timestamp_reply(
            StyleType::User2,
            context.snapshot,
            context.runtime,
            context.styles,
            false,
        ),
        "get_user3" => timestamp_reply(
            StyleType::User3,
            context.snapshot,
            context.runtime,
            context.styles,
            false,
        ),
        "get_frameno" => Ok(frame_number(context.snapshot)),
        "get_length" => Ok(RequestOutcome::text(format!(
            "{}\n",
            calc_timestamp(
                context.snapshot.running_length_s as f64,
                context.settings.time_display
            )
        ))),
        "pause" => Ok(pause(context.snapshot, context.settings)),
        "back" => Ok(jump(
            context.snapshot,
            Secs::new(-context.settings.jump.as_f64()),
        )),
        "forward" => Ok(jump(context.snapshot, context.settings.jump)),
        "faster" => Ok(rate_step(context.snapshot, 0.10, RateBounds::Faster)),
        "slower" => Ok(rate_step(context.snapshot, -0.10, RateBounds::Slower)),
        "normal" => Ok(reset_rate(context.snapshot)),
        "voldown" => Ok(volume_step(-context.settings.volume_step)),
        "volup" => Ok(volume_step(context.settings.volume_step)),
        "loop" => Ok(instant_loop(
            context.snapshot,
            context.runtime,
            context.settings,
        )),
        "speed" => Ok(instant_speed(
            context.snapshot,
            context.runtime,
            context.settings,
        )),
        "filename" => filename(context),
        "link" => Ok(link(data)),
        "load" => load(data, context),
        "invoice" => invoice(context),
        "client" => client(context),
        "invoicenumber" => invoice_number(context),
        "get_pedals" => Ok(RequestOutcome::text(context.settings.pedal_listing.clone())),
        "get_shortcuts" => Ok(shortcuts(context.runtime, context.settings)),
        "get_monitoring" => Ok(monitoring_settings(context.runtime, context.settings)),
        "get_Shortcut" => Ok(last_shortcut(context.runtime)),
        "zoom" => Ok(RequestOutcome {
            actions: vec![Action::ToggleZoom],
            ..RequestOutcome::silent()
        }),
        // `trackon`/`trackoff` report the extension's key tracker, which sends
        // its own timestamps. Stenora only records the state for the session
        // status; it never captures keys itself (ADR-0005).
        "trackon" => {
            context.runtime.tracking_running = true;
            Ok(RequestOutcome {
                notice: Some("Writer key tracking is on".to_string()),
                ..RequestOutcome::silent()
            })
        }
        "trackoff" => {
            context.runtime.tracking_running = false;
            Ok(RequestOutcome {
                notice: Some("Writer key tracking is off".to_string()),
                ..RequestOutcome::silent()
            })
        }
        "monitor" => {
            context.runtime.monitor_running = !context.runtime.monitor_running;
            let state = if context.runtime.monitor_running {
                "on"
            } else {
                "off"
            };
            Ok(RequestOutcome {
                notice: Some(format!("monitored logging is {state}")),
                ..RequestOutcome::silent()
            })
        }
        "shortcuts" => {
            context.runtime.shortcuts_enabled = !context.runtime.shortcuts_enabled;
            let state = if context.runtime.shortcuts_enabled {
                "on"
            } else {
                "off"
            };
            Ok(RequestOutcome {
                notice: Some(format!("text shortcuts are {state}")),
                ..RequestOutcome::silent()
            })
        }
        // The extension sends one finished sentence and the session stamps it
        // with the audio position at the moment the sentence ended.
        "sentence" => Ok(store_sentence(data, context)),
        // The extension's search dialog asks the session for this file's
        // sentences; selecting one sends the ordinary `seek<N>` command.
        "search" => search_sentences(data, context),
        // The extension expands shortcuts locally but reports each one so
        // the shipped `fsShortcut` macro's `get_Shortcut` still answers.
        "shortcut" => Ok(record_shortcut(data, context.runtime)),
        "mark" => Ok(RequestOutcome {
            actions: vec![Action::MarkFinished],
            ..RequestOutcome::silent()
        }),
        "pedal1" => Ok(synthetic_pedal(0)),
        "pedal2" => Ok(synthetic_pedal(1)),
        "pedal3" => Ok(synthetic_pedal(2)),
        "pedal4" => Ok(synthetic_pedal(3)),
        _ => Ok(RequestOutcome::text(INVALID_REQUEST.to_vec())),
    }
}

/// `link`: always replies `Ok`; a second line stores (or clears) the pairing.
fn link(data: &str) -> RequestOutcome {
    let document = data.lines().nth(1).map(unquote).map(|document| {
        if document == "Unlink" {
            DocumentUpdate::Clear
        } else {
            DocumentUpdate::Set(document)
        }
    });
    RequestOutcome {
        reply: Some(b"Ok\n".to_vec()),
        document,
        ..RequestOutcome::silent()
    }
}

/// `load`: find the job whose stored document contains the decoded name.
fn load(data: &str, context: &RequestContext<'_>) -> Result<RequestOutcome, ProtocolError> {
    let Some(document) = data.lines().nth(1) else {
        // The reference raises UnboundLocalError and never replies.
        return Ok(RequestOutcome::silent());
    };
    let document = unquote(document);
    let audio = context.data.audio_for_document(&document)?;

    let Some(audio) = audio else {
        return Ok(RequestOutcome::text(
            "Stenora - No linked audio found for this Document\n",
        ));
    };
    if context.snapshot.media_path.as_deref() == Some(audio.to_string_lossy().as_ref()) {
        return Ok(RequestOutcome::text("Linked audio is already loaded\n"));
    }

    Ok(RequestOutcome {
        reply: Some(format!("{}\nLoaded\n", audio.display()).into_bytes()),
        open: Some(audio),
        ..RequestOutcome::silent()
    })
}

/// `filename`: the master audio path and the client's save-as format.
fn filename(context: &RequestContext<'_>) -> Result<RequestOutcome, ProtocolError> {
    let path = context.snapshot.media_path.clone().unwrap_or_default();
    let client_format = context
        .data
        .client(context.snapshot.client_id)?
        .map(|client| client.doc_format)
        .unwrap_or_default();
    let format = if client_format.is_empty() {
        context.settings.autosave_format.clone()
    } else {
        client_format
    };
    Ok(RequestOutcome::text(format!("{path}\n{format}\n")))
}

/// `invoice`: one line per finished job plus the totals and `END` rows.
fn invoice(context: &RequestContext<'_>) -> Result<RequestOutcome, ProtocolError> {
    let jobs = context.data.finished_jobs(context.snapshot.client_id)?;
    if jobs.is_empty() {
        return Ok(RequestOutcome {
            notice: Some("invoice request failed: the client has no finished jobs".to_string()),
            ..RequestOutcome::silent()
        });
    }
    let Some(invoice) = context.data.invoice_info()? else {
        return Ok(RequestOutcome {
            notice: Some("invoice request failed: no Invoices row".to_string()),
            ..RequestOutcome::silent()
        });
    };
    match writer::invoice_lines(&jobs, &invoice) {
        Some(text) => Ok(RequestOutcome::text(text)),
        None => Ok(RequestOutcome::silent()),
    }
}

/// `client`: the eight-line block, or silence when the client id is unknown.
fn client(context: &RequestContext<'_>) -> Result<RequestOutcome, ProtocolError> {
    match context.data.client(context.snapshot.client_id)? {
        Some(record) => Ok(RequestOutcome::text(record.block())),
        None => Ok(RequestOutcome {
            notice: Some(format!(
                "client request failed: no client with id {}",
                context.snapshot.client_id
            )),
            ..RequestOutcome::silent()
        }),
    }
}

/// `invoicenumber`: reply with the current number, then increment it.
fn invoice_number(context: &mut RequestContext<'_>) -> Result<RequestOutcome, ProtocolError> {
    let number = context.data.next_invoice_number()?;
    Ok(RequestOutcome::text(format!("{number}\n")))
}

/// `get_shortcuts`: the shortcuts file and whether monitoring is running.
fn shortcuts(runtime: &RuntimeState, settings: &ProtocolSettings) -> RequestOutcome {
    let monitoring = if runtime.monitor_running {
        "True"
    } else {
        "False"
    };
    if runtime.shortcuts_enabled {
        RequestOutcome::text(format!("{}\n{monitoring}\n", settings.shortcuts_file))
    } else {
        RequestOutcome::text(format!("Shortcuts Disabled\n{monitoring}\n"))
    }
}

/// `sentence`: store one finished sentence at the current audio position.
///
/// The reply stays silent, like the reference's fire-and-forget monitor
/// insert. Without a loaded file there is nowhere to attach the sentence, so
/// the request is dropped exactly as the reference drops typing when
/// `currentlyplaying` is empty.
fn store_sentence(data: &str, context: &mut RequestContext<'_>) -> RequestOutcome {
    let Some(sentence) = data.lines().nth(1).map(str::trim) else {
        return RequestOutcome::silent();
    };
    if sentence.is_empty() {
        return RequestOutcome::silent();
    }
    let Some(media_path) = context.snapshot.media_path.as_deref() else {
        return RequestOutcome::silent();
    };
    if context.snapshot.position_ms < 0.0 {
        return RequestOutcome::silent();
    }
    let timestamp = calc_timestamp(
        context.snapshot.position_ms / 1000.0,
        context.settings.time_display,
    );
    match context
        .data
        .record_sentence(std::path::Path::new(media_path), &timestamp, sentence)
    {
        Ok(()) => RequestOutcome::silent(),
        Err(error) => RequestOutcome {
            notice: Some(format!("cannot store the monitored sentence: {error}")),
            ..RequestOutcome::silent()
        },
    }
}

/// `search`: reply with matching sentences as `<timestamp>\t<words>` lines.
fn search_sentences(
    data: &str,
    context: &mut RequestContext<'_>,
) -> Result<RequestOutcome, ProtocolError> {
    let query = data.lines().nth(1).map(str::trim).unwrap_or_default();
    let Some(media_path) = context.snapshot.media_path.as_deref() else {
        return Ok(RequestOutcome::text("No audio loaded\n"));
    };
    let sentences = context
        .data
        .search_sentences(std::path::Path::new(media_path), query)?;
    let mut reply = String::new();
    for sentence in sentences {
        reply.push_str(&sentence.timestamp);
        reply.push('\t');
        reply.push_str(&sentence.words);
        reply.push('\n');
    }
    Ok(RequestOutcome::text(reply))
}

/// `get_monitoring`: the extension's configuration for its key handler.
///
/// One value per line so the extension needs no TOML parser: shortcuts file,
/// shortcuts flag, monitor flag, tracker flag, the three tracked characters,
/// and the three timestamp macros they fire.
fn monitoring_settings(runtime: &RuntimeState, settings: &ProtocolSettings) -> RequestOutcome {
    let boolean = |value: bool| if value { "True" } else { "False" };
    let keys = (0..3)
        .map(|index| {
            settings
                .track_keys
                .get(index)
                .map(String::as_str)
                .unwrap_or("None")
        })
        .collect::<Vec<_>>()
        .join("|");
    let macros = (0..3)
        .map(|index| {
            settings
                .track_macros
                .get(index)
                .map(String::as_str)
                .unwrap_or("None")
        })
        .collect::<Vec<_>>()
        .join("|");
    RequestOutcome::text(format!(
        "{}\n{}\n{}\n{}\n{}\n{}\n",
        settings.shortcuts_file,
        boolean(runtime.shortcuts_enabled),
        boolean(runtime.monitor_running),
        boolean(runtime.tracking_running),
        keys,
        macros
    ))
}

/// `shortcut`: record an expansion performed inside the document.
///
/// The extension expands text itself (ADR-0005); this command keeps the
/// session's `get_Shortcut` answer current for the shipped macro.
fn record_shortcut(data: &str, runtime: &mut RuntimeState) -> RequestOutcome {
    let Some(expansion) = data.lines().nth(1) else {
        return RequestOutcome::silent();
    };
    if let Some((abbreviation, text)) = expansion.split_once('|') {
        runtime.last_shortcut = Some((
            abbreviation.to_string(),
            text.replace("\\n", "\n").replace("\\t", "\t"),
        ));
    }
    RequestOutcome::silent()
}

/// `get_Shortcut`: the last abbreviation expansion.
fn last_shortcut(runtime: &RuntimeState) -> RequestOutcome {
    match &runtime.last_shortcut {
        Some((abbreviation, expansion)) => {
            RequestOutcome::text(format!("{abbreviation}|{expansion}\n"))
        }
        // Before the first expansion the reference raises and never replies.
        None => RequestOutcome::silent(),
    }
}

/// `speaker<N>`: insert a phrase with an optional timestamp and style.
fn speaker(command: &str, context: &mut RequestContext<'_>) -> RequestOutcome {
    let Ok(index) = command[7..].parse::<i64>() else {
        return RequestOutcome::silent();
    };
    // Python would wrap a negative index to the end of the list; Stenora
    // deliberately treats it as unknown (docs/protocol.md §13).
    let Ok(index) = usize::try_from(index) else {
        return RequestOutcome::text("Unknown Speaker\n");
    };
    let Some(row) = context.speakers.row(index) else {
        return RequestOutcome::text("Unknown Speaker\n");
    };
    let Some(row_style) = row.style_id else {
        return RequestOutcome::text("Unknown Speaker\n");
    };

    let saved_override = context.runtime.style_override;
    if row_style != 0 {
        context.runtime.style_override = row_style;
    }

    let stamp = resolve_style(
        context.styles,
        StyleType::Timestamp,
        context.runtime.style_override,
        Some(context.snapshot.client_id),
    )
    .map(|resolution| {
        format_timestamp(
            Millis::new(effective_ptime(context.snapshot)),
            &resolution.style,
        )
    });

    // The reference restores the override before replying and turns every
    // failure in this block into "Unknown Speaker".
    context.runtime.style_override = saved_override;
    let Ok(stamp) = stamp else {
        return RequestOutcome::text("Unknown Speaker\n");
    };

    let stamp_string = if row.timestamp {
        stamp.stamp_string
    } else {
        // Quirk: removing the timestamp leaves the leading blank line and
        // keeps the attribute lines.
        stamp.stamp_string.replace(&stamp.timestamp, "")
    };
    let extend = if row.extend { "Extend" } else { "" };
    RequestOutcome::text(format!("{}\n{stamp_string}{extend}\n", row.phrase))
}

/// `pedalN`: ask the engine to dispatch that configured pedal slot.
fn synthetic_pedal(index: usize) -> RequestOutcome {
    RequestOutcome {
        pedal: Some(index),
        ..RequestOutcome::silent()
    }
}

/// `urllib.parse.unquote`: percent-decode UTF-8, leaving `+` as a plus sign.
fn unquote(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
            {
                output.push(high * 16 + low);
                index += 3;
                continue;
            }
        }
        output.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&output).into_owned()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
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
            actions: vec![Action::Seek {
                position: Millis::new(target as f64 * 1000.0),
            }],
            ..RequestOutcome::silent()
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
        style_override: Some(style_id),
        ..RequestOutcome::silent()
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
        actions: vec![Action::Jump { by }],
        ..RequestOutcome::silent()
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
        actions: vec![Action::SetRate { rate: 1.0 }],
        ..RequestOutcome::silent()
    }
}

fn volume_step(delta: i64) -> RequestOutcome {
    RequestOutcome {
        actions: vec![Action::AdjustVolume { delta }],
        ..RequestOutcome::silent()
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
            actions: vec![Action::ClearLoop],
            ..RequestOutcome::silent()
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
        actions: vec![
            Action::SetLoop {
                start: Millis::new(start),
                end: Millis::new(end),
            },
            Action::Seek {
                position: Millis::new(start),
            },
        ],
        ..RequestOutcome::silent()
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
    data: Box<dyn WriterData>,
    speakers: SpeakerTable,
    settings: ProtocolSettings,
    runtime: RuntimeState,
    /// The command line of the most recent request, for the TUI status area.
    last_request: Option<String>,
}

impl Protocol {
    pub fn new(
        server: ProtocolServer,
        styles: Box<dyn StyleStore>,
        data: Box<dyn WriterData>,
        speakers: SpeakerTable,
        settings: ProtocolSettings,
    ) -> Self {
        Self {
            server,
            styles,
            data,
            speakers,
            runtime: RuntimeState {
                shortcuts_enabled: settings.shortcuts_enabled,
                monitor_running: settings.monitor_running,
                ..RuntimeState::default()
            },
            settings,
            last_request: None,
        }
    }

    /// The command line of the most recent Writer request, for the TUI status
    /// area.
    pub fn last_request(&self) -> Option<&str> {
        self.last_request.as_deref()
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

    /// Record the last text expansion for `get_Shortcut`. Monitoring moves
    /// into the LibreOffice extension (ADR-0005), which reports it here.
    pub fn record_shortcut(
        &mut self,
        abbreviation: impl Into<String>,
        expansion: impl Into<String>,
    ) {
        self.runtime.last_shortcut = Some((abbreviation.into(), expansion.into()));
    }

    /// Answer every request waiting on the listener.
    pub fn poll<P: Player, S: JobStore, C: Clock>(
        &mut self,
        engine: &mut Engine<P, S, C>,
    ) -> Vec<Event> {
        let mut events = Vec::new();

        while let Some(inbound) = self.server.try_recv() {
            self.last_request = inbound.request.trim().lines().next().map(str::to_string);
            let snapshot = self.snapshot(engine);
            let outcome = {
                let mut context = RequestContext {
                    snapshot: &snapshot,
                    runtime: &mut self.runtime,
                    styles: self.styles.as_ref(),
                    data: self.data.as_mut(),
                    speakers: &self.speakers,
                    settings: &self.settings,
                };
                handle_request(&inbound.request, &mut context)
            };

            let reply = match outcome {
                Ok(outcome) => {
                    if let Some(document) = outcome.document {
                        let document = match document {
                            DocumentUpdate::Set(document) => document,
                            DocumentUpdate::Clear => String::new(),
                        };
                        match engine.handle(Command::SetDocument(document)) {
                            Ok(produced) => events.extend(produced),
                            Err(error) => events.push(Event::Notice {
                                message: format!("cannot store the linked document: {error}"),
                            }),
                        }
                    }
                    if let Some(style_id) = outcome.style_override {
                        if let Err(error) = engine.handle(Command::SetStyleOverride(style_id)) {
                            events.push(Event::Notice {
                                message: format!("cannot store the timestamp style: {error}"),
                            });
                        }
                    }
                    if let Some(path) = outcome.open {
                        match engine.handle(Command::Open(path)) {
                            Ok(produced) => {
                                events.extend(produced);
                                self.on_file_opened(engine);
                            }
                            Err(error) => events.push(Event::Notice {
                                message: format!(
                                    "the Writer request could not load the file: {error}"
                                ),
                            }),
                        }
                    }
                    if let Some(index) = outcome.pedal {
                        match engine.handle(Command::SyntheticPedal(index)) {
                            Ok(produced) => events.extend(produced),
                            Err(error) => events.push(Event::Notice {
                                message: format!(
                                    "the Writer pedal request could not act on playback: {error}"
                                ),
                            }),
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
                    if let Some(message) = outcome.notice {
                        events.push(Event::Notice { message });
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
            timecode_diff_ms: job
                .as_ref()
                .map(|job| job.timecode_diff_ms)
                .unwrap_or_default(),
            client_id: job.as_ref().map(|job| job.client_id).unwrap_or_default(),
            rate: status.rate,
            loop_active: status.loop_start_ms.is_some() && status.loop_end_ms.is_some(),
            media_path: status.path.clone(),
        }
    }
}

#[cfg(test)]
mod tests;
