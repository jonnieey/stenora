use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::Value;
use tempfile::TempDir;

use super::*;
use crate::clock::SystemClock;
use crate::engine::{Command, EngineSettings};
use crate::player::{Player, PlayerCommand, PlayerError, PlayerEvent};
use crate::store::{SqliteJobStore, SqliteStyleStore};
use crate::style::EmptyStyleStore;
use crate::timestamp::StampStyle;

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

#[derive(Default)]
struct MemoryStore {
    styles: HashMap<(StyleType, i64), StampStyle>,
}

impl MemoryStore {
    fn with_style(mut self, style_type: StyleType, style_id: i64, prefix: &str) -> Self {
        self.styles
            .insert((style_type, style_id), style(prefix, "Normal", "Normal"));
        self
    }
}

impl StyleStore for MemoryStore {
    fn style(
        &self,
        style_type: StyleType,
        style_id: i64,
    ) -> Result<Option<StampStyle>, StoreError> {
        Ok(self.styles.get(&(style_type, style_id)).cloned())
    }

    fn client_style(
        &self,
        _client_id: i64,
        _style_type: StyleType,
    ) -> Result<crate::style::ClientStyle, StoreError> {
        Ok(crate::style::ClientStyle::MissingClient)
    }
}

fn style(prefix: &str, weight: &str, slant: &str) -> StampStyle {
    StampStyle {
        prefix: prefix.to_string(),
        suffix: ")".to_string(),
        delimiter: ":".to_string(),
        weight: weight.to_string(),
        slant: slant.to_string(),
        underline: "Normal".to_string(),
        font: String::new(),
        fontsize: 0,
        textcolour: String::new(),
        bgcolour: String::new(),
        format: 0,
        hmformat: 0,
        precision: 1,
    }
}

/// Build a database with the exact rows the transcript corpus was recorded
/// against.
fn seeded_database() -> (TempDir, SqliteStyleStore, SqliteJobStore) {
    let directory = TempDir::new().expect("temp dir");
    let path = directory.path().join("fixture.db");
    let connection = Connection::open(&path).expect("create fixture");
    connection
        .execute_batch(include_str!("../../fixtures/db/schema.sql"))
        .expect("schema");
    connection
        .execute_batch(include_str!("../../fixtures/db/seed.sql"))
        .expect("seed");
    drop(connection);

    let styles = SqliteStyleStore::open_read_only(&path).expect("style store");
    let data = SqliteJobStore::open(&path).expect("writer data");
    (directory, styles, data)
}

fn seeded_store() -> (TempDir, SqliteStyleStore) {
    let (directory, styles, _data) = seeded_database();
    (directory, styles)
}

/// A separate fixture with the one finished job removed, replaying the
/// `invoice-no-finished-jobs` precondition.
fn database_without_finished_jobs() -> (TempDir, SqliteJobStore) {
    let directory = TempDir::new().expect("temp dir");
    let path = directory.path().join("fixture.db");
    let connection = Connection::open(&path).expect("fixture");
    connection
        .execute_batch(include_str!("../../fixtures/db/schema.sql"))
        .expect("schema");
    connection
        .execute_batch(include_str!("../../fixtures/db/seed.sql"))
        .expect("seed");
    connection
        .execute("DELETE FROM Stenora WHERE Status = 2", [])
        .expect("remove finished jobs");
    drop(connection);
    let data = SqliteJobStore::open(&path).expect("writer data");
    (directory, data)
}

fn playing(position_ms: f64) -> Snapshot {
    Snapshot {
        state: PlaybackState::Playing,
        position_ms,
        running_length_s: 3_723,
        client_id: 1,
        ..Snapshot::default()
    }
}

fn handle_full(
    request: &str,
    snapshot: &Snapshot,
    runtime: &mut RuntimeState,
    styles: &dyn StyleStore,
    data: &mut dyn WriterData,
    speakers: &SpeakerTable,
    settings: &ProtocolSettings,
) -> RequestOutcome {
    let mut context = RequestContext {
        snapshot,
        runtime,
        styles,
        data,
        speakers,
        settings,
    };
    handle_request(request, &mut context).expect("handled")
}

fn handle_with(
    request: &str,
    snapshot: &Snapshot,
    runtime: &mut RuntimeState,
    styles: &dyn StyleStore,
) -> RequestOutcome {
    handle_full(
        request,
        snapshot,
        runtime,
        styles,
        &mut EmptyWriterData,
        &SpeakerTable::default(),
        &ProtocolSettings::default(),
    )
}

fn handle(request: &str, snapshot: &Snapshot) -> RequestOutcome {
    let mut runtime = RuntimeState::default();
    handle_with(request, snapshot, &mut runtime, &EmptyStyleStore)
}

// ---------------------------------------------------------------------------
// The replay corpus
// ---------------------------------------------------------------------------

fn corpus() -> Value {
    serde_json::from_str(include_str!("../../fixtures/protocol/transcripts.json"))
        .expect("corpus parses")
}

fn snapshot_from_case(case: &Value) -> Snapshot {
    let preconditions = &case["preconditions"];
    let position_ns = preconditions["position_ns"]
        .as_i64()
        .unwrap_or(-1_000_000_000);
    let stopped_length_ms = preconditions["stopped_length_ms"].as_f64().unwrap_or(0.0);
    let running_length_s = preconditions["running_length_s"].as_i64().unwrap_or(0);
    let state = if position_ns < 0 {
        if stopped_length_ms > 0.0 {
            PlaybackState::Stopped
        } else {
            PlaybackState::Idle
        }
    } else {
        PlaybackState::Playing
    };

    Snapshot {
        state,
        position_ms: position_ns as f64 / 1_000_000.0,
        stopped_length_ms,
        running_length_s,
        timecode_diff_ms: preconditions["timecode_diff_ms"].as_i64().unwrap_or(0),
        // The corpus's mocked database always has client 1 selected unless a
        // case overrides the client id.
        client_id: preconditions["client_id"].as_i64().unwrap_or(1),
        rate: 1.0,
        loop_active: false,
        media_path: preconditions["currentlyplaying"]
            .as_str()
            .filter(|path| !path.is_empty())
            .map(str::to_string),
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_i64().unwrap_or(0) != 0,
        Value::String(value) => !value.is_empty() && value != "False" && value != "0",
        Value::Null => false,
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn runtime_from_case(case: &Value) -> RuntimeState {
    let preconditions = &case["preconditions"];
    let last_shortcut = match (
        preconditions["shortcut_chars"].as_str(),
        preconditions["shortcut"].as_str(),
    ) {
        (Some(abbreviation), Some(expansion)) => {
            Some((abbreviation.to_string(), expansion.to_string()))
        }
        _ => None,
    };
    RuntimeState {
        style_override: preconditions["style_id_override"].as_i64().unwrap_or(0),
        backup_rate: None,
        shortcuts_enabled: truthy(&preconditions["shortcuts_enabled"]),
        monitor_running: truthy(&preconditions["monitor_listener"]),
        tracking_running: false,
        last_shortcut,
    }
}

fn corpus_settings() -> ProtocolSettings {
    ProtocolSettings {
        shortcuts_file: "/example/stenora/shortcuts.txt".to_string(),
        ..ProtocolSettings::default()
    }
}

#[test]
fn every_corpus_case_is_byte_identical() {
    let (_directory, styles, mut data) = seeded_database();
    let (_no_finished_directory, mut no_finished_jobs) = database_without_finished_jobs();
    let corpus = corpus();
    let cases = corpus["cases"].as_array().expect("cases");
    let settings = corpus_settings();
    let speakers = SpeakerTable::default();
    let mut exercised = 0;

    for case in cases {
        let name = case["name"].as_str().expect("name");
        let request = case["request"].as_str().expect("request");
        let snapshot = snapshot_from_case(case);
        let mut runtime = runtime_from_case(case);
        let writer: &mut dyn WriterData = if truthy(&case["preconditions"]["no_finished_jobs"]) {
            &mut no_finished_jobs
        } else {
            &mut data
        };

        let mut context = RequestContext {
            snapshot: &snapshot,
            runtime: &mut runtime,
            styles: &styles,
            data: writer,
            speakers: &speakers,
            settings: &settings,
        };
        let outcome =
            handle_request(request, &mut context).unwrap_or_else(|error| panic!("{name}: {error}"));

        let expected = case["response"].as_str().map(str::as_bytes);
        assert_eq!(
            outcome.reply.as_deref(),
            expected,
            "{name}: request {request:?}"
        );
        assert_corpus_actions(name, case, &outcome.actions);
        assert_corpus_document_update(request, &outcome);
        assert_corpus_load(case, &outcome);
        assert_corpus_pedal(request, &outcome);
        if let Some(argument) = request.trim().strip_prefix("timestamp") {
            if let Ok(selected) = argument.trim().parse::<i64>() {
                assert_eq!(outcome.style_override, Some(selected), "{name}");
                assert_eq!(runtime.style_override, selected, "{name}");
            }
        }
        exercised += 1;
    }

    assert_eq!(
        exercised,
        corpus["meta"]["case_count"].as_u64().expect("case count") as usize,
        "the corpus changed; update the replay deliberately"
    );
}

fn assert_corpus_document_update(request: &str, outcome: &RequestOutcome) {
    if !request.trim().starts_with("link") {
        return;
    }
    // The corpus records the request, not the stored value, so derive the
    // expected update from the document-name convention itself.
    let expected = request
        .trim()
        .lines()
        .nth(1)
        .map(super::unquote)
        .map(|document| {
            if document == "Unlink" {
                DocumentUpdate::Clear
            } else {
                DocumentUpdate::Set(document)
            }
        });
    assert_eq!(outcome.document, expected, "{request:?}");
}

fn assert_corpus_pedal(request: &str, outcome: &RequestOutcome) {
    let command = request.trim();
    let expected = command
        .strip_prefix("pedal")
        .and_then(|index| index.parse::<usize>().ok())
        .and_then(|number| number.checked_sub(1));
    if command.starts_with("pedal") {
        assert_eq!(outcome.pedal, expected, "{request:?}");
    }
}

fn assert_corpus_load(case: &Value, outcome: &RequestOutcome) {
    // `player_calls` records the URI the reference loaded; the reply itself
    // starts with the same path.
    let expected = case["player_calls"]
        .as_array()
        .and_then(|calls| calls.iter().find(|call| call[0].as_str() == Some("uri")))
        .and_then(|call| call[1].as_str())
        .map(PathBuf::from);
    let name = case["name"].as_str().unwrap_or_default();
    assert_eq!(outcome.open, expected, "{name}");
}

/// The corpus records the handler's side effects as `method_calls`; check the
/// actions the reference took, not only its reply bytes.
fn assert_corpus_actions(name: &str, case: &Value, actions: &[Action]) {
    let calls = case["method_calls"].as_array().expect("method_calls");
    for call in calls {
        let call = call.as_str().expect("method call");
        let expected: Vec<Action> = match call {
            "OnPause(None)" => vec![Action::PlayPause],
            "OnBack(None)" => vec![Action::Jump {
                by: Secs::new(-4.0),
            }],
            "OnForward(None)" => vec![Action::Jump { by: Secs::new(4.0) }],
            "OnFast(None)" => vec![Action::SetRate { rate: 1.1 }],
            "OnSlow(None)" => vec![Action::SetRate { rate: 0.9 }],
            "OnNorm(None)" => vec![Action::SetRate { rate: 1.0 }],
            "MacroVolume(20)" => vec![Action::AdjustVolume { delta: 20 }],
            "MacroVolume(-20)" => vec![Action::AdjustVolume { delta: -20 }],
            "InstantLoop(None)" => vec![
                Action::SetLoop {
                    start: Millis::new(110_000.0),
                    end: Millis::new(120_000.0),
                },
                Action::Seek {
                    position: Millis::new(110_000.0),
                },
            ],
            "InstantSpeed(None)" => vec![Action::SetRate { rate: 0.75 }],
            "OnStyleid(None)" => Vec::new(),
            "Ontimezoom(None)" => vec![Action::ToggleZoom],
            // Loading is a session operation, asserted through `open`; the
            // pair is the reference's stop-then-play.
            "OnStop(None)" | "OnPlay(None)" => Vec::new(),
            "OnMarkasFinished(None)" => vec![Action::MarkFinished],
            "OnMonitorInput(None)" => Vec::new(),
            other if other.starts_with("OnSeek(") => {
                let nanos: i64 = other[7..other.len() - 1]
                    .parse()
                    .unwrap_or_else(|_| panic!("{name}: cannot parse {other}"));
                if nanos <= 0 {
                    // OnSeek returns immediately for a non-positive target;
                    // no player action is observable.
                    Vec::new()
                } else {
                    vec![Action::Seek {
                        position: Millis::new(nanos as f64 / 1_000_000.0),
                    }]
                }
            }
            other => panic!("{name}: unhandled reference call {other}"),
        };
        assert_eq!(actions, expected, "{name}: {call}");
    }
}

// ---------------------------------------------------------------------------
// Timestamp requests
// ---------------------------------------------------------------------------

#[test]
fn the_seeded_styles_produce_the_reference_stamp_blocks() {
    let (_directory, store) = seeded_store();
    let snapshot = playing(120_000.0);
    let mut runtime = RuntimeState::default();

    let time = handle_with("get_time\n", &snapshot, &mut runtime, &store);
    assert_eq!(
        time.reply.as_deref(),
        Some(b"(02:00)\nNormal\nNormal\nNormal\nTextColour\n\nTextBgColour\n\n".as_slice())
    );

    let unclear = handle_with("get_unclear\n", &snapshot, &mut runtime, &store);
    assert_eq!(
        unclear.reply.as_deref(),
        Some(b"[Unclear 02:00]\nNormal\nItalic\nNormal\nTextColour\n\nTextBgColour\n\n".as_slice())
    );

    let unclearends = handle_with("get_unclearends\n", &snapshot, &mut runtime, &store);
    assert_eq!(
        unclearends.reply.as_deref(),
        Some(b"[unclear 02:00]\nNormal\nItalic\nNormal\nTextColour\n\nTextBgColour\n\n".as_slice())
    );
}

#[test]
fn a_missing_user_style_uses_the_generated_default() {
    let snapshot = playing(120_000.0);
    let outcome = handle("get_user2\n", &snapshot);
    assert_eq!(
        outcome.reply.as_deref(),
        Some(b"(User2 02:00)\nNormal\nNormal\nNormal\nTextColour\n\nTextBgColour\n\n".as_slice())
    );
}

#[test]
fn a_selected_style_override_applies_to_later_timestamps() {
    let store = MemoryStore::default().with_style(StyleType::Timestamp, 3, "(Override ");
    let mut runtime = RuntimeState::default();
    let snapshot = playing(2_000.0);

    let selected = handle_with("timestamp3\n", &snapshot, &mut runtime, &store);
    assert_eq!(selected.reply.as_deref(), Some(b"Ok\n".as_slice()));
    assert_eq!(selected.style_override, Some(3));
    assert_eq!(runtime.style_override, 3);

    let stamped = handle_with("get_time\n", &snapshot, &mut runtime, &store);
    assert_eq!(
        stamped.reply.as_deref(),
        Some(
            b"(Override 00:02)\nNormal\nNormal\nNormal\nTextColour\n\nTextBgColour\n\n".as_slice()
        )
    );
}

#[test]
fn a_missing_override_falls_back_silently_to_the_seeded_style_zero() {
    let (_directory, store) = seeded_store();
    let mut runtime = RuntimeState {
        style_override: 9,
        ..RuntimeState::default()
    };
    let outcome = handle_with("get_time\n", &playing(120_000.0), &mut runtime, &store);
    assert_eq!(
        outcome.reply.as_deref(),
        Some(b"(02:00)\nNormal\nNormal\nNormal\nTextColour\n\nTextBgColour\n\n".as_slice())
    );
}

#[test]
fn position_zero_and_no_media_are_wire_silent() {
    let zero = playing(0.0);
    assert!(handle("get_time\n", &zero).reply.is_none());
    assert!(handle("get_unclear\n", &zero).reply.is_none());

    let idle = Snapshot {
        position_ms: -1_000.0,
        ..Snapshot::default()
    };
    assert!(handle("get_time\n", &idle).reply.is_none());
}

#[test]
fn the_retained_stopped_length_is_used_when_the_position_is_negative() {
    let (_directory, store) = seeded_store();
    let stopped = Snapshot {
        state: PlaybackState::Stopped,
        position_ms: -1.0,
        stopped_length_ms: 120_000.0,
        running_length_s: 0,
        client_id: 1,
        ..Snapshot::default()
    };
    let mut runtime = RuntimeState::default();
    let outcome = handle_with("get_time\n", &stopped, &mut runtime, &store);
    assert_eq!(
        outcome.reply.as_deref(),
        Some(b"(02:00)\nNormal\nNormal\nNormal\nTextColour\n\nTextBgColour\n\n".as_slice())
    );
}

#[test]
fn timecode_applies_the_stored_offset_and_zero_offset_is_a_plain_timestamp() {
    let (_directory, store) = seeded_store();
    let mut runtime = RuntimeState::default();

    let mut offset = playing(3_599_500.0);
    offset.timecode_diff_ms = 500;
    let timecoded = handle_with("get_timecode\n", &offset, &mut runtime, &store);
    assert_eq!(
        timecoded.reply.as_deref(),
        Some(b"(01:00:00)\nNormal\nNormal\nNormal\nTextColour\n\nTextBgColour\n\n".as_slice())
    );

    let plain = playing(120_000.0);
    let timecode_zero = handle_with("get_timecode\n", &plain, &mut runtime, &store);
    assert_eq!(
        timecode_zero.reply.as_deref(),
        Some(b"(02:00)\nNormal\nNormal\nNormal\nTextColour\n\nTextBgColour\n\n".as_slice())
    );
}

#[test]
fn the_timecode_offset_is_not_applied_to_ordinary_timestamps() {
    let (_directory, store) = seeded_store();
    let mut snapshot = playing(120_000.0);
    snapshot.timecode_diff_ms = 5_000;
    let mut runtime = RuntimeState::default();

    let outcome = handle_with("get_time\n", &snapshot, &mut runtime, &store);
    assert_eq!(
        outcome.reply.as_deref(),
        Some(b"(02:00)\nNormal\nNormal\nNormal\nTextColour\n\nTextBgColour\n\n".as_slice())
    );
}

// ---------------------------------------------------------------------------
// Length, frame number and transport
// ---------------------------------------------------------------------------

#[test]
fn length_uses_the_reference_seconds_formatter_and_time_display() {
    let hours = Snapshot {
        running_length_s: 3_723,
        ..Snapshot::default()
    };
    assert_eq!(
        handle("get_length\n", &hours).reply.as_deref(),
        Some(b"01:02:03\n".as_slice())
    );

    let minutes = Snapshot {
        running_length_s: 750,
        ..Snapshot::default()
    };
    assert_eq!(
        handle("get_length\n", &minutes).reply.as_deref(),
        Some(b"12:30\n".as_slice())
    );

    let settings = ProtocolSettings {
        time_display: TimeDisplay::Minutes,
        ..ProtocolSettings::default()
    };
    let outcome = handle_full(
        "get_length\n",
        &hours,
        &mut RuntimeState::default(),
        &EmptyStyleStore,
        &mut EmptyWriterData,
        &SpeakerTable::default(),
        &settings,
    );
    assert_eq!(outcome.reply.as_deref(), Some(b"62:03\n".as_slice()));
}

#[test]
fn frame_numbers_use_the_25_fps_fallback_and_always_reply() {
    assert_eq!(
        handle("get_frameno\n", &playing(120_000.0))
            .reply
            .as_deref(),
        Some(b"3000\n".as_slice())
    );
    assert_eq!(
        handle("get_frameno\n", &playing(0.0)).reply.as_deref(),
        Some(b"0\n".as_slice())
    );
    assert_eq!(
        handle("get_frameno\n", &Snapshot::default())
            .reply
            .as_deref(),
        Some(b"0\n".as_slice())
    );
}

#[test]
fn pause_replies_with_milliseconds_reinterpreted_as_seconds() {
    let outcome = handle("pause\n", &playing(120_000.0));
    assert_eq!(
        outcome.reply.as_deref(),
        Some(b"pausing at 33:20:00\n".as_slice())
    );
    assert_eq!(outcome.actions, vec![Action::PlayPause]);
}

#[test]
fn transport_commands_map_to_one_action_vocabulary() {
    let snapshot = playing(120_000.0);

    assert_eq!(
        handle("back\n", &snapshot).actions,
        vec![Action::Jump {
            by: Secs::new(-4.0)
        }]
    );
    assert_eq!(
        handle("forward\n", &snapshot).actions,
        vec![Action::Jump { by: Secs::new(4.0) }]
    );
    assert_eq!(
        handle("faster\n", &snapshot).actions,
        vec![Action::SetRate { rate: 1.1 }]
    );
    assert_eq!(
        handle("slower\n", &snapshot).actions,
        vec![Action::SetRate { rate: 0.9 }]
    );
    assert_eq!(
        handle("normal\n", &snapshot).actions,
        vec![Action::SetRate { rate: 1.0 }]
    );
    assert_eq!(
        handle("volup\n", &snapshot).actions,
        vec![Action::AdjustVolume { delta: 20 }]
    );
    assert_eq!(
        handle("voldown\n", &snapshot).actions,
        vec![Action::AdjustVolume { delta: -20 }]
    );
}

#[test]
fn faster_stops_at_two_and_slower_stops_at_point_six() {
    let fast = Snapshot {
        rate: 2.0,
        ..playing(1_000.0)
    };
    assert!(handle("faster\n", &fast).actions.is_empty());

    let slow = Snapshot {
        rate: 0.6,
        ..playing(1_000.0)
    };
    assert!(handle("slower\n", &slow).actions.is_empty());
}

#[test]
fn instant_loop_starts_and_cancels_a_loop() {
    let snapshot = Snapshot {
        position_ms: 120_000.0,
        ..playing(120_000.0)
    };
    let started = handle("loop\n", &snapshot);
    assert_eq!(
        started.actions,
        vec![
            Action::SetLoop {
                start: Millis::new(110_000.0),
                end: Millis::new(120_000.0)
            },
            Action::Seek {
                position: Millis::new(110_000.0)
            }
        ]
    );

    let active = Snapshot {
        loop_active: true,
        ..snapshot
    };
    assert_eq!(handle("loop\n", &active).actions, vec![Action::ClearLoop]);
}

#[test]
fn instant_speed_toggles_between_the_configured_rate_and_the_previous_one() {
    let mut runtime = RuntimeState::default();
    let snapshot = playing(60_000.0);

    let slowed = handle_with("speed\n", &snapshot, &mut runtime, &EmptyStyleStore);
    assert_eq!(slowed.actions, vec![Action::SetRate { rate: 0.75 }]);
    assert_eq!(runtime.backup_rate, Some(1.0));

    let mut slowed_snapshot = snapshot;
    slowed_snapshot.rate = 0.75;
    let restored = handle_with("speed\n", &slowed_snapshot, &mut runtime, &EmptyStyleStore);
    assert_eq!(restored.actions, vec![Action::SetRate { rate: 1.0 }]);
    assert_eq!(runtime.backup_rate, None);
}

#[test]
fn seek_uses_seconds_truncates_the_timecode_and_respects_the_length() {
    assert_eq!(
        handle("seek90\n", &playing(120_000.0)).actions,
        vec![Action::Seek {
            position: Millis::new(90_000.0)
        }]
    );

    let mut offset = playing(120_000.0);
    offset.timecode_diff_ms = 1_500;
    assert_eq!(
        handle("seek90\n", &offset).actions,
        vec![Action::Seek {
            position: Millis::new(88_000.0)
        }]
    );

    assert!(handle("seek5000\n", &playing(120_000.0)).actions.is_empty());
    assert!(handle("seek0\n", &offset).actions.is_empty());
    assert!(handle("seek-5\n", &playing(120_000.0)).actions.is_empty());
}

#[test]
fn commands_do_nothing_when_nothing_is_playing() {
    let stopped = Snapshot {
        state: PlaybackState::Stopped,
        position_ms: -1.0,
        stopped_length_ms: 120_000.0,
        ..Snapshot::default()
    };
    for command in [
        "back\n",
        "forward\n",
        "faster\n",
        "slower\n",
        "normal\n",
        "loop\n",
        "speed\n",
    ] {
        assert!(
            handle(command, &stopped).actions.is_empty(),
            "{command:?} should not act on a stopped session"
        );
    }
    // Volume is not guarded on playback state in the reference.
    assert_eq!(
        handle("voldown\n", &stopped).actions,
        vec![Action::AdjustVolume { delta: -20 }]
    );
    // `pause` still replies, matching the reference, but does not toggle.
    let paused = handle("pause\n", &stopped);
    assert_eq!(
        paused.reply.as_deref(),
        Some(b"pausing at 33:20:00\n".as_slice())
    );
    assert!(paused.actions.is_empty());
}

// ---------------------------------------------------------------------------
// Rejections and deliberate deviations
// ---------------------------------------------------------------------------

#[test]
fn unknown_requests_are_rejected_exactly_like_the_reference() {
    for request in [
        "frobnicate\n",
        "frobnicate\nfile:///example.odt\n",
        "get_timeEXTRA\n",
    ] {
        assert_eq!(
            handle(request, &playing(1_000.0)).reply.as_deref(),
            Some(b"Invalid request\n".as_slice()),
            "{request:?}"
        );
    }
}

#[test]
fn empty_and_malformed_parameterised_requests_close_silently() {
    for request in [
        "",
        "\n",
        "   ",
        "timestampfoo\n",
        "seekfoo\n",
        "timestamp\n",
    ] {
        assert!(
            handle(request, &playing(1_000.0)).reply.is_none(),
            "{request:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Linking, speakers, pedals and the remaining reads
// ---------------------------------------------------------------------------

#[test]
fn link_percent_decodes_stores_and_clears_the_document_name() {
    let linked = handle(
        "link\nfile:///home/example/docs/Interview%20One.odt\nWords 12\n",
        &playing(1_000.0),
    );
    assert_eq!(linked.reply.as_deref(), Some(b"Ok\n".as_slice()));
    assert_eq!(
        linked.document,
        Some(DocumentUpdate::Set(
            "file:///home/example/docs/Interview One.odt".to_string()
        ))
    );

    let unlinked = handle("link\nUnlink\n", &playing(1_000.0));
    assert_eq!(unlinked.reply.as_deref(), Some(b"Ok\n".as_slice()));
    assert_eq!(unlinked.document, Some(DocumentUpdate::Clear));

    let no_document = handle("link\n", &playing(1_000.0));
    assert_eq!(no_document.reply.as_deref(), Some(b"Ok\n".as_slice()));
    assert_eq!(no_document.document, None);
}

#[test]
fn a_plus_is_literal_in_a_document_name() {
    let linked = handle("link\nA+B%20C.odt\n", &playing(1_000.0));
    assert_eq!(
        linked.document,
        Some(DocumentUpdate::Set("A+B C.odt".to_string()))
    );
}

#[test]
fn load_reports_the_three_reference_outcomes() {
    let (_directory, _styles, mut data) = seeded_database();
    let settings = corpus_settings();
    let speakers = SpeakerTable::default();

    let found = handle_full(
        "load\nInterview%20One%20-%20Example%20Client%20Ltd.odt\n",
        &Snapshot::default(),
        &mut RuntimeState::default(),
        &EmptyStyleStore,
        &mut data,
        &speakers,
        &settings,
    );
    assert_eq!(
        found.reply.as_deref(),
        Some(b"/home/example/audio/interview-001.mp3\nLoaded\n".as_slice())
    );
    assert_eq!(
        found.open,
        Some(PathBuf::from("/home/example/audio/interview-001.mp3"))
    );

    let mut already_loaded = playing(1_000.0);
    already_loaded.media_path = Some("/home/example/audio/interview-001.mp3".to_string());
    let already = handle_full(
        "load\nInterview%20One%20-%20Example%20Client%20Ltd.odt\n",
        &already_loaded,
        &mut RuntimeState::default(),
        &EmptyStyleStore,
        &mut data,
        &speakers,
        &settings,
    );
    assert_eq!(
        already.reply.as_deref(),
        Some(b"Linked audio is already loaded\n".as_slice())
    );
    assert_eq!(already.open, None);

    let missing = handle_full(
        "load\nNo%20Such%20Document.odt\n",
        &Snapshot::default(),
        &mut RuntimeState::default(),
        &EmptyStyleStore,
        &mut data,
        &speakers,
        &settings,
    );
    assert_eq!(
        missing.reply.as_deref(),
        Some(b"Stenora - No linked audio found for this Document\n".as_slice())
    );

    let no_line = handle_full(
        "load\n",
        &Snapshot::default(),
        &mut RuntimeState::default(),
        &EmptyStyleStore,
        &mut data,
        &speakers,
        &settings,
    );
    assert!(no_line.reply.is_none());
    assert_eq!(no_line.open, None);
}

#[test]
fn a_speaker_temporarily_applies_its_style_and_restores_the_override() {
    let store = MemoryStore::default().with_style(StyleType::Timestamp, 1, "(Row ");
    let speakers = SpeakerTable::parse("Interviewer||True||1||True\n");
    let mut runtime = RuntimeState {
        style_override: 0,
        ..RuntimeState::default()
    };

    let outcome = handle_full(
        "speaker0\n",
        &playing(120_000.0),
        &mut runtime,
        &store,
        &mut EmptyWriterData,
        &speakers,
        &ProtocolSettings::default(),
    );

    assert_eq!(
        outcome.reply.as_deref(),
        Some(
            b"Interviewer\n(Row 02:00)\nNormal\nNormal\nNormal\nTextColour\n\nTextBgColour\n\nExtend\n"
                .as_slice()
        )
    );
    assert_eq!(runtime.style_override, 0);
}

#[test]
fn a_missing_timestamp_keeps_the_leading_blank_line_and_attributes() {
    let speakers = SpeakerTable::parse("Laughs||False||0||False\n");
    let outcome = handle_full(
        "speaker0\n",
        &playing(120_000.0),
        &mut RuntimeState::default(),
        &EmptyStyleStore,
        &mut EmptyWriterData,
        &speakers,
        &ProtocolSettings::default(),
    );
    assert_eq!(
        outcome.reply.as_deref(),
        Some(b"Laughs\n\nNormal\nNormal\nNormal\nTextColour\n\nTextBgColour\n\n\n".as_slice())
    );
}

#[test]
fn an_unknown_speaker_or_malformed_index_is_answered_like_the_reference() {
    assert_eq!(
        handle("speaker99\n", &playing(120_000.0)).reply.as_deref(),
        Some(b"Unknown Speaker\n".as_slice())
    );
    assert_eq!(
        handle("speaker-1\n", &playing(120_000.0)).reply.as_deref(),
        Some(b"Unknown Speaker\n".as_slice()),
        "a negative index is a deliberate deviation"
    );
    assert!(handle("speakerfoo\n", &playing(120_000.0)).reply.is_none());
}

#[test]
fn a_local_expansion_is_recorded_for_get_shortcut() {
    let mut runtime = RuntimeState::default();
    let outcome = handle_full(
        "shortcut\nbtw|by the way\n",
        &Snapshot::default(),
        &mut runtime,
        &EmptyStyleStore,
        &mut EmptyWriterData,
        &SpeakerTable::default(),
        &ProtocolSettings::default(),
    );
    assert!(outcome.reply.is_none());
    assert_eq!(
        runtime.last_shortcut,
        Some(("btw".to_string(), "by the way".to_string()))
    );

    let reply = handle_full(
        "get_Shortcut\n",
        &Snapshot::default(),
        &mut runtime,
        &EmptyStyleStore,
        &mut EmptyWriterData,
        &SpeakerTable::default(),
        &ProtocolSettings::default(),
    );
    assert_eq!(reply.reply.as_deref(), Some(b"btw|by the way\n".as_slice()));
}

#[test]
fn get_monitoring_reports_the_extension_configuration() {
    let settings = ProtocolSettings {
        shortcuts_file: "/example/shortcuts.txt".to_string(),
        shortcuts_enabled: true,
        monitor_running: true,
        track_keys: vec![".".to_string(), "?".to_string(), "None".to_string()],
        track_macros: vec!["S".to_string(), "B".to_string(), "None".to_string()],
        ..ProtocolSettings::default()
    };
    let mut runtime = RuntimeState {
        shortcuts_enabled: true,
        monitor_running: true,
        tracking_running: true,
        ..RuntimeState::default()
    };
    let outcome = handle_full(
        "get_monitoring\n",
        &Snapshot::default(),
        &mut runtime,
        &EmptyStyleStore,
        &mut EmptyWriterData,
        &SpeakerTable::default(),
        &settings,
    );
    assert_eq!(
        outcome.reply.as_deref(),
        Some(b"/example/shortcuts.txt\nTrue\nTrue\nTrue\n.|?|None\nS|B|None\n".as_slice())
    );
}

#[test]
fn a_finished_sentence_is_stored_with_the_current_audio_position() {
    let (_directory, styles, mut data) = seeded_database();
    let snapshot = Snapshot {
        media_path: Some("/media/interview.flac".to_string()),
        position_ms: 65_000.0,
        ..playing(65_000.0)
    };
    let mut runtime = RuntimeState::default();
    let settings = ProtocolSettings::default();

    let outcome = handle_full(
        "sentence\nHello there.\n",
        &snapshot,
        &mut runtime,
        &styles,
        &mut data,
        &SpeakerTable::default(),
        &settings,
    );
    assert!(outcome.reply.is_none(), "monitor insert is fire-and-forget");

    let stored = data
        .sentences(Path::new("/media/interview.flac"))
        .expect("sentences");
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].timestamp, "01:05");
    assert_eq!(stored[0].words, "Hello there.");

    // No loaded audio or no position means the sentence is dropped.
    let idle = Snapshot::default();
    handle_full(
        "sentence\nLost sentence.\n",
        &idle,
        &mut runtime,
        &styles,
        &mut data,
        &SpeakerTable::default(),
        &settings,
    );
    assert_eq!(
        data.sentences(Path::new("/media/interview.flac"))
            .expect("sentences")
            .len(),
        1
    );
}

#[test]
fn searching_sentences_returns_timestamp_and_words_for_the_loaded_file() {
    let (_directory, styles, mut data) = seeded_database();
    let snapshot = Snapshot {
        media_path: Some("/media/interview.flac".to_string()),
        position_ms: 5_000.0,
        ..playing(5_000.0)
    };
    let mut runtime = RuntimeState::default();
    let settings = ProtocolSettings::default();
    for (position, text) in [
        (5_000.0, "Hello there."),
        (90_000.0, "The quick brown fox."),
    ] {
        let at = Snapshot {
            position_ms: position,
            ..snapshot.clone()
        };
        handle_full(
            &format!("sentence\n{text}\n"),
            &at,
            &mut runtime,
            &styles,
            &mut data,
            &SpeakerTable::default(),
            &settings,
        );
    }

    let found = handle_full(
        "search\nQUICK\n",
        &snapshot,
        &mut runtime,
        &styles,
        &mut data,
        &SpeakerTable::default(),
        &settings,
    );
    assert_eq!(
        found.reply.as_deref(),
        Some(b"01:30\tThe quick brown fox.\n".as_slice())
    );

    let all = handle_full(
        "search\n\n",
        &snapshot,
        &mut runtime,
        &styles,
        &mut data,
        &SpeakerTable::default(),
        &settings,
    );
    assert_eq!(
        all.reply.as_deref(),
        Some(b"00:05\tHello there.\n01:30\tThe quick brown fox.\n".as_slice())
    );
}

#[test]
fn get_pedals_returns_the_configured_listing() {
    let settings = ProtocolSettings {
        pedal_listing: "configured pedals\n".to_string(),
        ..ProtocolSettings::default()
    };
    let outcome = handle_full(
        "get_pedals\n",
        &Snapshot::default(),
        &mut RuntimeState::default(),
        &EmptyStyleStore,
        &mut EmptyWriterData,
        &SpeakerTable::default(),
        &settings,
    );
    assert_eq!(
        outcome.reply.as_deref(),
        Some(b"configured pedals\n".as_slice())
    );
}

#[test]
fn shortcuts_report_session_state_and_the_last_expansion() {
    let mut runtime = RuntimeState {
        shortcuts_enabled: true,
        monitor_running: false,
        ..RuntimeState::default()
    };
    let settings = corpus_settings();
    let enabled = handle_full(
        "get_shortcuts\n",
        &Snapshot::default(),
        &mut runtime,
        &EmptyStyleStore,
        &mut EmptyWriterData,
        &SpeakerTable::default(),
        &settings,
    );
    assert_eq!(
        enabled.reply.as_deref(),
        Some(b"/example/stenora/shortcuts.txt\nFalse\n".as_slice())
    );

    runtime.monitor_running = true;
    assert_eq!(
        handle_full(
            "get_shortcuts\n",
            &Snapshot::default(),
            &mut runtime,
            &EmptyStyleStore,
            &mut EmptyWriterData,
            &SpeakerTable::default(),
            &settings,
        )
        .reply
        .as_deref(),
        Some(b"/example/stenora/shortcuts.txt\nTrue\n".as_slice())
    );

    assert!(handle_full(
        "get_Shortcut\n",
        &Snapshot::default(),
        &mut runtime,
        &EmptyStyleStore,
        &mut EmptyWriterData,
        &SpeakerTable::default(),
        &settings,
    )
    .reply
    .is_none());

    runtime.last_shortcut = Some(("q".to_string(), "Question".to_string()));
    assert_eq!(
        handle_full(
            "get_Shortcut\n",
            &Snapshot::default(),
            &mut runtime,
            &EmptyStyleStore,
            &mut EmptyWriterData,
            &SpeakerTable::default(),
            &settings,
        )
        .reply
        .as_deref(),
        Some(b"q|Question\n".as_slice())
    );
}

#[test]
fn invoicenumber_returns_the_current_number_and_increments_it() {
    let (_directory, _styles, mut data) = seeded_database();
    let settings = corpus_settings();
    let mut runtime = RuntimeState::default();

    let first = handle_full(
        "invoicenumber\n",
        &Snapshot::default(),
        &mut runtime,
        &EmptyStyleStore,
        &mut data,
        &SpeakerTable::default(),
        &settings,
    );
    assert_eq!(first.reply.as_deref(), Some(b"10000\n".as_slice()));

    let second = handle_full(
        "invoicenumber\n",
        &Snapshot::default(),
        &mut runtime,
        &EmptyStyleStore,
        &mut data,
        &SpeakerTable::default(),
        &settings,
    );
    assert_eq!(second.reply.as_deref(), Some(b"10001\n".as_slice()));
}

#[test]
fn filename_prefers_the_client_format_over_the_fallback() {
    let (directory, _styles, mut data) = seeded_database();
    let connection = Connection::open(directory.path().join("fixture.db")).expect("fixture");
    connection
        .execute(
            "UPDATE Clients SET Doc_format = '.docx' WHERE Client_id = 1",
            [],
        )
        .expect("client format");
    drop(connection);

    let settings = corpus_settings();
    let mut snapshot = playing(1_000.0);
    snapshot.media_path = Some("/home/example/audio/interview-001.mp3".to_string());
    let outcome = handle_full(
        "filename\n",
        &snapshot,
        &mut RuntimeState::default(),
        &EmptyStyleStore,
        &mut data,
        &SpeakerTable::default(),
        &settings,
    );
    assert_eq!(
        outcome.reply.as_deref(),
        Some(b"/home/example/audio/interview-001.mp3\n.docx\n".as_slice())
    );
}

#[test]
fn zoom_toggles_a_session_action_without_a_reply() {
    let outcome = handle("zoom\n", &Snapshot::default());
    assert_eq!(outcome.actions, vec![Action::ToggleZoom]);
    assert!(outcome.reply.is_none());
}

// ---------------------------------------------------------------------------
// The TCP server
// ---------------------------------------------------------------------------

#[derive(Default)]
struct SharedPlayerState {
    events: VecDeque<PlayerEvent>,
    commands: Vec<PlayerCommand>,
}

#[derive(Clone, Default)]
struct SharedPlayer(Rc<RefCell<SharedPlayerState>>);

impl SharedPlayer {
    fn push(&self, event: PlayerEvent) {
        self.0.borrow_mut().events.push_back(event);
    }

    fn commands(&self) -> Vec<PlayerCommand> {
        self.0.borrow().commands.clone()
    }
}

impl Player for SharedPlayer {
    fn load(&mut self, path: &std::path::Path) -> Result<(), PlayerError> {
        self.0.borrow_mut().commands.push(PlayerCommand::Load {
            path: path.to_path_buf(),
        });
        Ok(())
    }

    fn execute(&mut self, command: PlayerCommand) -> Result<(), PlayerError> {
        self.0.borrow_mut().commands.push(command);
        Ok(())
    }

    fn poll(&mut self) -> Result<Vec<PlayerEvent>, PlayerError> {
        Ok(self.0.borrow_mut().events.drain(..).collect())
    }

    fn shutdown(&mut self) -> Result<(), PlayerError> {
        Ok(())
    }
}

fn start_engine() -> Engine<SharedPlayer> {
    start_engine_with_duration().0
}

fn start_engine_with_duration() -> (Engine<SharedPlayer>, SharedPlayer) {
    let player = SharedPlayer::default();
    let mut engine = Engine::new(player.clone(), 100);
    engine
        .handle(Command::Open(PathBuf::from("/media/tone.flac")))
        .expect("open");
    player.push(PlayerEvent::Duration(Some(Millis::new(600_000.0))));
    engine.handle(Command::Poll).expect("duration");
    engine
        .handle(Command::Action(Action::Seek {
            position: Millis::new(3_000.0),
        }))
        .expect("seek");
    (engine, player)
}

fn exchange(address: std::net::SocketAddr, request: &[u8]) -> thread::JoinHandle<Vec<u8>> {
    let request = request.to_vec();
    thread::spawn(move || {
        let mut stream = TcpStream::connect(address).expect("connect");
        stream.write_all(&request).expect("write request");
        stream
            .shutdown(std::net::Shutdown::Write)
            .expect("shutdown write");
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("read reply");
        response
    })
}

fn pump_until<P: Player, S: JobStore, C: Clock>(
    protocol: &mut Protocol,
    engine: &mut Engine<P, S, C>,
    client: thread::JoinHandle<Vec<u8>>,
) -> Vec<u8> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !client.is_finished() {
        let _ = protocol.poll(engine);
        assert!(Instant::now() < deadline, "protocol reply timed out");
        thread::sleep(Duration::from_millis(2));
    }
    client.join().expect("client")
}

#[test]
fn the_server_answers_one_request_per_connection_on_loopback() {
    let server = ProtocolServer::bind("127.0.0.1", 0).expect("bind");
    assert!(server.local_addr().ip().is_loopback());
    let address = server.local_addr();
    let mut protocol = Protocol::new(
        server,
        Box::new(EmptyStyleStore),
        Box::new(EmptyWriterData),
        SpeakerTable::default(),
        ProtocolSettings::default(),
    );
    let mut engine = start_engine();

    let client = exchange(address, b"get_time\n");
    let response = pump_until(&mut protocol, &mut engine, client);
    assert_eq!(
        response,
        b"(00:03)\nNormal\nNormal\nNormal\nTextColour\n\nTextBgColour\n\n"
    );

    // A new connection gets a fresh request; the first one was closed.
    let client = exchange(address, b"frobnicate\n");
    let response = pump_until(&mut protocol, &mut engine, client);
    assert_eq!(response, b"Invalid request\n");
}

#[test]
fn a_pause_request_acts_on_the_session_and_still_replies() {
    let server = ProtocolServer::bind("127.0.0.1", 0).expect("bind");
    let address = server.local_addr();
    let mut protocol = Protocol::new(
        server,
        Box::new(EmptyStyleStore),
        Box::new(EmptyWriterData),
        SpeakerTable::default(),
        ProtocolSettings::default(),
    );
    let mut engine = start_engine();

    let client = exchange(address, b"pause\n");
    let response = pump_until(&mut protocol, &mut engine, client);
    assert_eq!(response, b"pausing at 50:00\n");
    assert_eq!(engine.status().state, PlaybackState::Paused);
}

#[test]
fn a_seek_request_acts_on_the_session_without_reviving_the_connection() {
    let server = ProtocolServer::bind("127.0.0.1", 0).expect("bind");
    let address = server.local_addr();
    let mut protocol = Protocol::new(
        server,
        Box::new(EmptyStyleStore),
        Box::new(EmptyWriterData),
        SpeakerTable::default(),
        ProtocolSettings::default(),
    );
    let (mut engine, player) = start_engine_with_duration();

    let client = exchange(address, b"seek90\n");
    let response = pump_until(&mut protocol, &mut engine, client);
    assert!(response.is_empty());
    assert_eq!(engine.status().position_ms, 90_000.0);
    assert!(
        player
            .commands()
            .contains(&PlayerCommand::SeekAbsolute(Millis::new(90_000.0))),
        "the seek must reach the player: {:?}",
        player.commands()
    );
}

#[test]
fn a_second_listener_on_the_same_port_fails_to_bind() {
    let first = ProtocolServer::bind("127.0.0.1", 0).expect("first bind");
    let error = match ProtocolServer::bind("127.0.0.1", first.local_addr().port()) {
        Ok(_) => panic!("the second listener must not bind"),
        Err(error) => error,
    };
    assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
}

#[test]
fn a_non_loopback_address_is_refused() {
    assert!(ProtocolServer::bind("0.0.0.0", 0).is_err());
    assert!(ProtocolServer::bind("192.0.2.1", 0).is_err());
}

#[test]
fn localhost_prefers_ipv4_for_the_af_inet_macros() {
    let server = ProtocolServer::bind("localhost", 0).expect("bind localhost");
    let address = server.local_addr();
    assert!(address.is_ipv4(), "{address}");
    assert_eq!(address.ip().to_string(), "127.0.0.1");
}

#[test]
fn the_port_can_be_reused_immediately() {
    let first = ProtocolServer::bind("127.0.0.1", 0).expect("first bind");
    let port = first.local_addr().port();
    drop(first);
    let second = ProtocolServer::bind("127.0.0.1", port).expect("rebind the same port");
    assert_eq!(second.local_addr().port(), port);
}

#[test]
fn the_server_survives_an_empty_or_undecodable_connection() {
    let server = ProtocolServer::bind("127.0.0.1", 0).expect("bind");
    let address = server.local_addr();
    let mut protocol = Protocol::new(
        server,
        Box::new(EmptyStyleStore),
        Box::new(EmptyWriterData),
        SpeakerTable::default(),
        ProtocolSettings::default(),
    );
    let mut engine = start_engine();

    let empty = exchange(address, b"");
    let response = pump_until(&mut protocol, &mut engine, empty);
    assert!(response.is_empty());

    let client = exchange(address, b"get_time\n");
    let response = pump_until(&mut protocol, &mut engine, client);
    assert!(!response.is_empty(), "the listener is still serving");
}

#[test]
fn after_end_of_file_the_retained_length_still_answers_timestamps() {
    let server = ProtocolServer::bind("127.0.0.1", 0).expect("bind");
    let address = server.local_addr();
    let mut protocol = Protocol::new(
        server,
        Box::new(EmptyStyleStore),
        Box::new(EmptyWriterData),
        SpeakerTable::default(),
        ProtocolSettings::default(),
    );
    let (mut engine, player) = start_engine_with_duration();
    player.push(PlayerEvent::EndFile {
        reason: crate::player::EndReason::Eof,
        message: None,
    });
    engine.handle(Command::Poll).expect("end of file");
    assert_eq!(engine.status().state, PlaybackState::Ended);

    let client = exchange(address, b"get_time\n");
    let response = pump_until(&mut protocol, &mut engine, client);
    assert_eq!(
        response,
        b"(10:00)\nNormal\nNormal\nNormal\nTextColour\n\nTextBgColour\n\n"
    );
}

#[derive(Default)]
struct OneJobStore {
    job: Option<crate::domain::Job>,
}

impl crate::domain::JobStore for OneJobStore {
    fn job(
        &self,
        _path: &std::path::Path,
    ) -> Result<Option<crate::domain::Job>, crate::domain::StoreError> {
        Ok(self.job.clone())
    }

    fn save_job(&mut self, job: &crate::domain::Job) -> Result<(), crate::domain::StoreError> {
        self.job = Some(job.clone());
        Ok(())
    }

    fn record_recent(
        &mut self,
        _entry: &crate::domain::RecentEntry,
        _max_entries: usize,
    ) -> Result<(), crate::domain::StoreError> {
        Ok(())
    }

    fn recent(
        &self,
        _limit: usize,
    ) -> Result<Vec<crate::domain::RecentEntry>, crate::domain::StoreError> {
        Ok(Vec::new())
    }

    fn silences(
        &self,
        _path: &std::path::Path,
    ) -> Result<Vec<crate::domain::Silence>, crate::domain::StoreError> {
        Ok(Vec::new())
    }

    fn replace_silences(
        &mut self,
        _path: &std::path::Path,
        _silences: &[crate::domain::Silence],
    ) -> Result<(), crate::domain::StoreError> {
        Ok(())
    }

    fn queue(&self) -> Result<Vec<crate::domain::QueueEntry>, crate::domain::StoreError> {
        Ok(Vec::new())
    }

    fn add_to_queue(
        &mut self,
        _path: &std::path::Path,
    ) -> Result<crate::domain::QueueAddOutcome, crate::domain::StoreError> {
        Ok(crate::domain::QueueAddOutcome::Added)
    }

    fn remove_from_queue(
        &mut self,
        _path: &std::path::Path,
    ) -> Result<usize, crate::domain::StoreError> {
        Ok(0)
    }

    fn clear_queue(&mut self) -> Result<usize, crate::domain::StoreError> {
        Ok(0)
    }

    fn delete_job(&mut self, _path: &std::path::Path) -> Result<bool, crate::domain::StoreError> {
        Ok(false)
    }
}

#[test]
fn a_nonzero_file_style_becomes_the_override_but_zero_keeps_the_current_one() {
    let mut job = crate::domain::Job::new(PathBuf::from("/media/tone.flac"));
    job.style_id = 7;
    let mut engine = Engine::with_jobs(
        SharedPlayer::default(),
        100,
        OneJobStore { job: Some(job) },
        crate::clock::SystemClock::new(),
        crate::engine::EngineSettings::default(),
    );
    engine
        .handle(Command::Open(PathBuf::from("/media/tone.flac")))
        .expect("open");

    let server = ProtocolServer::bind("127.0.0.1", 0).expect("bind");
    let mut protocol = Protocol::new(
        server,
        Box::new(EmptyStyleStore),
        Box::new(EmptyWriterData),
        SpeakerTable::default(),
        ProtocolSettings::default(),
    );

    protocol.on_file_opened(&engine);
    assert_eq!(protocol.runtime.style_override, 7);

    // A file with no stored style leaves the previous selection alone, as the
    // reference's spin control does.
    let mut other = crate::domain::Job::new(PathBuf::from("/media/tone.flac"));
    other.style_id = 0;
    let mut engine = Engine::with_jobs(
        SharedPlayer::default(),
        100,
        OneJobStore { job: Some(other) },
        crate::clock::SystemClock::new(),
        crate::engine::EngineSettings::default(),
    );
    engine
        .handle(Command::Open(PathBuf::from("/media/tone.flac")))
        .expect("open");
    protocol.on_file_opened(&engine);
    assert_eq!(protocol.runtime.style_override, 7);
}

#[test]
fn a_link_request_persists_the_document_on_the_current_job() {
    let (directory, _styles, _data) = seeded_database();
    let path = directory.path().join("fixture.db");
    let engine_store = SqliteJobStore::open(&path).expect("engine store");
    let styles = SqliteStyleStore::open_read_only(&path).expect("styles");
    let data = SqliteJobStore::open(&path).expect("writer data");

    let mut engine = Engine::with_jobs(
        SharedPlayer::default(),
        100,
        engine_store,
        SystemClock::new(),
        EngineSettings::default(),
    );
    engine
        .handle(Command::Open(PathBuf::from("/media/tone.flac")))
        .expect("open");

    let server = ProtocolServer::bind("127.0.0.1", 0).expect("bind");
    let address = server.local_addr();
    let mut protocol = Protocol::new(
        server,
        Box::new(styles),
        Box::new(data),
        SpeakerTable::default(),
        ProtocolSettings::default(),
    );

    let client = exchange(address, b"link\nfile:///docs/Interview%20One.odt\n");
    let response = pump_until(&mut protocol, &mut engine, client);
    assert_eq!(response, b"Ok\n");
    assert_eq!(
        engine.current_job_settings().expect("job").document,
        "file:///docs/Interview One.odt"
    );
    let reader = SqliteJobStore::open_read_only(&path).expect("reader");
    assert_eq!(
        reader
            .job(Path::new("/media/tone.flac"))
            .expect("read")
            .expect("job")
            .document,
        "file:///docs/Interview One.odt"
    );

    let client = exchange(address, b"link\nUnlink\n");
    let response = pump_until(&mut protocol, &mut engine, client);
    assert_eq!(response, b"Ok\n");
    assert_eq!(
        reader
            .job(Path::new("/media/tone.flac"))
            .expect("read")
            .expect("job")
            .document,
        ""
    );
}

#[test]
fn a_load_request_starts_the_linked_audio() {
    let (directory, _styles, _data) = seeded_database();
    let path = directory.path().join("fixture.db");
    let engine_store = SqliteJobStore::open(&path).expect("engine store");
    let styles = SqliteStyleStore::open_read_only(&path).expect("styles");
    let data = SqliteJobStore::open(&path).expect("writer data");

    let mut engine = Engine::with_jobs(
        SharedPlayer::default(),
        100,
        engine_store,
        SystemClock::new(),
        EngineSettings::default(),
    );
    engine
        .handle(Command::Open(PathBuf::from("/media/tone.flac")))
        .expect("open");

    let server = ProtocolServer::bind("127.0.0.1", 0).expect("bind");
    let address = server.local_addr();
    let mut protocol = Protocol::new(
        server,
        Box::new(styles),
        Box::new(data),
        SpeakerTable::default(),
        ProtocolSettings::default(),
    );

    let client = exchange(
        address,
        b"load\nInterview%20One%20-%20Example%20Client%20Ltd.odt\n",
    );
    let response = pump_until(&mut protocol, &mut engine, client);
    assert_eq!(response, b"/home/example/audio/interview-001.mp3\nLoaded\n");
    assert_eq!(
        engine.status().path.as_deref(),
        Some("/home/example/audio/interview-001.mp3")
    );
    assert_eq!(engine.status().state, PlaybackState::Playing);
}

#[test]
fn calc_timestamp_matches_the_reference_for_negative_values() {
    assert_eq!(calc_timestamp(-1.0, TimeDisplay::Hours), "59:59");
    assert_eq!(calc_timestamp(7_500.0, TimeDisplay::Hours), "02:05:00");
    assert_eq!(calc_timestamp(7_500.0, TimeDisplay::Minutes), "125:00");
    assert_eq!(calc_timestamp(65.9, TimeDisplay::Hours), "01:05");
}

#[test]
fn a_corpus_case_can_look_up_a_file_less_style() {
    // Guards the fixture: missing User rows must fall through to the
    // generated default rather than silently borrowing Timestamp style 0.
    let (_directory, store) = seeded_store();
    let resolution = resolve_style(&store, StyleType::User1, 0, Some(1)).expect("resolve");
    assert_eq!(
        resolution.resolved_from,
        crate::style::ResolvedFrom::GeneratedDefault
    );
    assert_eq!(resolution.style.prefix, "(User1 ");
}
