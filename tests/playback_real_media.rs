//! Real playback against the committed FLAC corpus.
//!
//! These tests are feature-gated because mpv is a runtime dependency:
//!
//! ```sh
//! cargo test --features real-media -- --nocapture
//! ```

#![cfg(feature = "real-media")]

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command as ProcessCommand, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;
use tempfile::TempDir;

use stenora::action::Action;
use stenora::config::ConfigPaths;
use stenora::engine::{Command, Engine, Event, PlaybackState};
use stenora::player::{MpvPlayer, Player, PlayerCommand};
use stenora::time::Millis;

fn media(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join("media")
        .join(name)
}

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_stenora")
}

fn runtime_dir() -> PathBuf {
    ConfigPaths::runtime_dir().expect("runtime directory")
}

fn player() -> MpvPlayer {
    MpvPlayer::launch(Path::new("mpv"), &runtime_dir())
        .expect("mpv should be installed for real-media tests")
}

fn open(name: &str) -> Engine<MpvPlayer> {
    let mut engine = Engine::new(player(), 100);
    engine
        .handle(Command::Open(media(name)))
        .expect("open real media");
    wait_for(&mut engine, Duration::from_secs(5), |event| {
        matches!(event, Event::Duration { .. })
    });
    engine
}

fn wait_for<F>(engine: &mut Engine<MpvPlayer>, timeout: Duration, mut predicate: F) -> Vec<Event>
where
    F: FnMut(&Event) -> bool,
{
    let deadline = Instant::now() + timeout;
    let mut seen = Vec::new();
    while Instant::now() < deadline {
        let events = engine.handle(Command::Poll).expect("poll real player");
        for event in events {
            let matched = predicate(&event);
            seen.push(event);
            if matched {
                return seen;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out; status: {:?}; events: {seen:?}", engine.status());
}

fn collect_for(engine: &mut Engine<MpvPlayer>, duration: Duration) -> Vec<Event> {
    let deadline = Instant::now() + duration;
    let mut seen = Vec::new();
    while Instant::now() < deadline {
        seen.extend(engine.handle(Command::Poll).expect("poll real player"));
        std::thread::sleep(Duration::from_millis(5));
    }
    seen
}

#[test]
fn reports_duration_position_and_end_of_file() {
    let mut engine = open("tone-3s.flac");
    let status = engine.status();
    let duration = status.duration_ms.expect("duration");
    assert!((duration - 3_000.0).abs() < 25.0, "duration {duration}");

    let seek = engine
        .handle(Command::Action(Action::Seek {
            position: Millis::new(2_500.0),
        }))
        .expect("seek");
    assert!(seek.contains(&Event::Position {
        position_ms: 2_500.0,
        duration_ms: Some(duration),
    }));

    let events = wait_for(&mut engine, Duration::from_secs(5), |event| {
        matches!(event, Event::Ended { .. })
    });
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Event::Ended { reason } if reason == "eof")),
        "{events:?}"
    );
    assert_eq!(engine.status().state, PlaybackState::Ended);
    assert!((engine.status().position_ms - 3_000.0).abs() < 25.0);

    // Seeking after end reloads the file rather than leaving the controls
    // broken.
    let replay = engine
        .handle(Command::Action(Action::Seek {
            position: Millis::new(1_000.0),
        }))
        .expect("seek after end");
    assert!(
        replay.iter().any(
            |event| matches!(event, Event::State { state } if *state == PlaybackState::Playing)
        ),
        "{replay:?}"
    );
    assert_eq!(engine.status().state, PlaybackState::Playing);
    assert!((engine.status().position_ms - 1_000.0).abs() < 25.0);
}

#[test]
fn play_pause_and_stop_act_on_the_real_player() {
    let mut engine = open("tone-6s.flac");

    engine
        .handle(Command::Action(Action::Pause))
        .expect("pause");
    std::thread::sleep(Duration::from_millis(150));
    let paused_at = engine.status().position_ms;
    let after = collect_for(&mut engine, Duration::from_millis(300));
    let moved = after.iter().any(|event| {
        matches!(event, Event::Position { position_ms, .. } if (*position_ms - paused_at).abs() > 300.0)
    });
    assert!(
        !moved,
        "position should not advance while paused: {after:?}"
    );

    engine
        .handle(Command::Action(Action::PlayPause))
        .expect("resume");
    wait_for(
        &mut engine,
        Duration::from_secs(2),
        |event| matches!(event, Event::Position { position_ms, .. } if *position_ms > paused_at + 200.0),
    );

    let stopped = engine.handle(Command::Action(Action::Stop)).expect("stop");
    assert!(
        stopped.iter().any(
            |event| matches!(event, Event::State { state } if *state == PlaybackState::Stopped)
        ),
        "{stopped:?}"
    );
    assert_eq!(engine.status().position_ms, 0.0);
}

#[test]
fn play_after_stop_reloads_the_file() {
    let mut engine = open("tone-6s.flac");
    engine.handle(Command::Action(Action::Stop)).expect("stop");
    assert_eq!(engine.status().state, PlaybackState::Stopped);

    let played = engine
        .handle(Command::Action(Action::Play))
        .expect("play after stop");
    assert!(
        played.iter().any(
            |event| matches!(event, Event::State { state } if *state == PlaybackState::Playing)
        ),
        "{played:?}"
    );

    let seek = engine
        .handle(Command::Action(Action::Seek {
            position: Millis::new(1_000.0),
        }))
        .expect("seek after reload");
    assert!(!seek.is_empty());

    wait_for(
        &mut engine,
        Duration::from_secs(2),
        |event| matches!(event, Event::Position { position_ms, .. } if *position_ms >= 1_000.0),
    );
}

#[test]
fn changing_speed_preserves_pitch() {
    let mut player = player();
    player.load(&media("tone-6s.flac")).expect("load");

    let correction: Option<bool> = player
        .query("audio-pitch-correction")
        .expect("read audio-pitch-correction");
    assert_eq!(correction, Some(true));

    player
        .execute(PlayerCommand::SetSpeed(1.5))
        .expect("set speed");
    let speed: Option<f64> = player.query("speed").expect("read speed");
    let pitch: Option<f64> = player.query("pitch").expect("read pitch");
    assert!((speed.expect("speed") - 1.5).abs() < 0.001, "{speed:?}");
    assert!((pitch.expect("pitch") - 1.0).abs() < 0.001, "{pitch:?}");
}

#[test]
fn a_loop_wraps_back_to_its_start() {
    let mut engine = open("tone-6s.flac");
    engine
        .handle(Command::Action(Action::SetLoop {
            start: Millis::new(1_000.0),
            end: Millis::new(2_000.0),
        }))
        .expect("set loop");
    engine
        .handle(Command::Action(Action::Seek {
            position: Millis::new(1_800.0),
        }))
        .expect("seek into loop");

    let events = wait_for(
        &mut engine,
        Duration::from_secs(4),
        |event| matches!(event, Event::Position { position_ms, .. } if *position_ms < 1_500.0),
    );
    assert!(
        events.iter().any(
            |event| matches!(event, Event::Position { position_ms, .. } if *position_ms < 1_500.0)
        ),
        "loop should wrap to around 1.0s: {events:?}"
    );

    engine
        .handle(Command::Action(Action::ClearLoop))
        .expect("clear loop");
}

#[test]
fn the_player_and_socket_are_removed_on_normal_exit() {
    let player = player();
    let socket = player.socket_path().to_path_buf();
    let pid = player.pid().expect("pid");
    assert!(socket.exists(), "control socket should exist");

    drop(player);

    assert!(!socket.exists(), "control socket should be removed");
    assert!(!process_exists(pid), "mpv process {pid} should be gone");
}

#[test]
fn the_player_and_socket_are_removed_when_a_panic_unwinds() {
    let expected = std::sync::Arc::new(std::sync::Mutex::new(None));
    let capture = std::sync::Arc::clone(&expected);

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let player = player();
        let socket = player.socket_path().to_path_buf();
        let pid = player.pid().expect("pid");
        *capture.lock().expect("capture lock") = Some((socket, pid));
        panic!("intentional panic for cleanup test");
    }));
    assert!(result.is_err(), "the panic should unwind");

    let (socket, pid) = expected
        .lock()
        .expect("capture lock")
        .take()
        .expect("player details");
    assert!(!socket.exists(), "control socket should be removed");
    assert!(!process_exists(pid), "mpv process {pid} should be gone");
}

fn process_exists(pid: u32) -> bool {
    // Give the child a moment to be reaped on slow machines.
    for _ in 0..50 {
        if !Path::new(&format!("/proc/{pid}")).exists() {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
}

#[test]
fn play_renders_a_status_line_and_serve_emits_newline_delimited_json() {
    let play = run_cli(&["play"], "seek 2\nstatus\nquit\n");
    assert_eq!(play.status.code(), Some(0), "{play:?}");
    let stdout = String::from_utf8(play.stdout).expect("utf-8");
    assert!(stdout.contains("tone-3s.flac"), "{stdout}");
    assert!(stdout.contains("00:02.000 / 00:03.000"), "{stdout}");
    assert!(stdout.contains("state: playing"), "{stdout}");

    let serve = run_cli(&["serve"], "seek 2.5\n");
    assert_eq!(serve.status.code(), Some(0), "{serve:?}");
    let stdout = String::from_utf8(serve.stdout).expect("utf-8");
    let events: Vec<Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect("valid NDJSON line"))
        .collect();
    let kinds: Vec<&str> = events
        .iter()
        .filter_map(|event| event.get("event").and_then(Value::as_str))
        .collect();
    for expected in ["file", "state", "duration", "position", "ended"] {
        assert!(
            kinds.contains(&expected),
            "serve should emit {expected}; got {kinds:?}"
        );
    }
    assert!(
        events.iter().any(|event| {
            event.get("event").and_then(Value::as_str) == Some("ended")
                && event.get("reason").and_then(Value::as_str) == Some("eof")
        }),
        "serve should report end of file: {events:?}"
    );
}

fn run_cli(args: &[&str], input: &str) -> std::process::Output {
    let home = TempDir::new().expect("temp home");
    let file = media("tone-3s.flac");
    let mut child = ProcessCommand::new(bin())
        .args(args)
        .arg(&file)
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("XDG_DATA_HOME", home.path().join("data"))
        .env("HOME", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn stenora");
    // Let mpv report the duration before a scripted status request; a user
    // naturally takes longer than this to type.
    std::thread::sleep(Duration::from_millis(500));
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write commands");
    child.wait_with_output().expect("wait for stenora")
}

#[test]
fn latency_budgets_are_measured_and_met() {
    let mut engine = open("tone-6s.flac");

    let mut action_latencies = Vec::new();
    for index in 0..40 {
        let volume = 20 + (index % 10) * 5;
        let started = Instant::now();
        engine
            .handle(Command::Action(Action::SetVolume { volume }))
            .expect("volume");
        action_latencies.push(started.elapsed());
    }

    let mut seek_latencies = Vec::new();
    for index in 0..20 {
        let target = 500.0 + f64::from(index % 5) * 1_000.0;
        let started = Instant::now();
        engine
            .handle(Command::Action(Action::Seek {
                position: Millis::new(target),
            }))
            .expect("seek");
        seek_latencies.push(started.elapsed());
    }

    let mut observable_latencies = Vec::new();
    for index in 0..5 {
        let target = 500.0 + f64::from(index) * 800.0;
        let started = Instant::now();
        engine
            .handle(Command::Action(Action::Seek {
                position: Millis::new(target),
            }))
            .expect("seek");
        let mut observed = false;
        while started.elapsed() < Duration::from_secs(2) {
            let events = engine.handle(Command::Poll).expect("poll");
            if events.iter().any(|event| {
                matches!(
                    event,
                    Event::Position { position_ms, .. }
                        if *position_ms >= target && *position_ms < target + 1_000.0
                )
            }) {
                observable_latencies.push(started.elapsed());
                observed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(observed, "no post-seek position event for {target} ms");
    }

    let action_p95 = percentile(&mut action_latencies, 95);
    let seek_p95 = percentile(&mut seek_latencies, 95);
    let observable_p95 = percentile(&mut observable_latencies, 95);
    eprintln!(
        "latency: action p95 {:.2} ms (max {:.2} ms); seek command p95 {:.2} ms; \
         seek observable p95 {:.2} ms (max {:.2} ms)",
        millis(action_p95),
        millis(*action_latencies.last().expect("samples")),
        millis(seek_p95),
        millis(observable_p95),
        millis(*observable_latencies.last().expect("samples")),
    );

    // Budgets from docs/notes/playback-latency.md.
    assert!(
        action_p95 < Duration::from_millis(50),
        "action p95 {:.2} ms exceeds 50 ms",
        millis(action_p95)
    );
    assert!(
        seek_p95 < Duration::from_millis(200),
        "seek command p95 {:.2} ms exceeds 200 ms",
        millis(seek_p95)
    );
    assert!(
        observable_p95 < Duration::from_millis(500),
        "observable seek p95 {:.2} ms exceeds 500 ms",
        millis(observable_p95)
    );
}

fn percentile(samples: &mut [Duration], percent: usize) -> Duration {
    samples.sort();
    let index = (samples.len() * percent / 100).min(samples.len() - 1);
    samples[index]
}

fn millis(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

// ---------------------------------------------------------------------------
// The LibreOffice protocol against a real session
// ---------------------------------------------------------------------------

fn free_port() -> u16 {
    TcpListener::bind(("127.0.0.1", 0))
        .expect("ephemeral port")
        .local_addr()
        .expect("address")
        .port()
}

fn home_with_protocol(port: u16) -> TempDir {
    let home = TempDir::new().expect("temp home");
    let config_dir = home.path().join("config").join("stenora");
    fs::create_dir_all(&config_dir).expect("config dir");
    fs::write(
        config_dir.join("config.toml"),
        format!("[protocol]\nserver = \"127.0.0.1\"\nport = {port}\n"),
    )
    .expect("config");
    home
}

fn spawn_session(home: &TempDir) -> Child {
    ProcessCommand::new(bin())
        .arg("play")
        .arg(media("tone-6s.flac"))
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("XDG_DATA_HOME", home.path().join("data"))
        .env("HOME", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn stenora")
}

fn wait_for_listener(port: u16) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return;
        }
        assert!(Instant::now() < deadline, "protocol listener did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn request(port: u16, bytes: &[u8]) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream.write_all(bytes).expect("write request");
    stream
        .shutdown(std::net::Shutdown::Write)
        .expect("shutdown write");
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply).expect("read reply");
    String::from_utf8(reply).expect("utf-8 reply")
}

#[test]
fn a_real_session_serves_timestamps_length_frames_and_transport_requests() {
    let port = free_port();
    let home = home_with_protocol(port);
    let mut child = spawn_session(&home);
    wait_for_listener(port);

    // Let playback leave position zero; timestamps are wire-silent there.
    std::thread::sleep(Duration::from_millis(700));

    let timestamp = request(port, b"get_time\n");
    assert!(timestamp.starts_with('('), "timestamp reply: {timestamp:?}");
    assert!(
        timestamp.ends_with("TextBgColour\n\n"),
        "complete stamp block: {timestamp:?}"
    );

    let length = request(port, b"get_length\n");
    assert_eq!(length, "00:06\n");

    let frame = request(port, b"get_frameno\n");
    assert!(
        frame.trim_end().parse::<u64>().is_ok(),
        "frame reply: {frame:?}"
    );

    assert_eq!(request(port, b"frobnicate\n"), "Invalid request\n");

    let paused = request(port, b"pause\n");
    assert!(paused.starts_with("pausing at "), "{paused:?}");

    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn the_equaliser_filter_chain_is_installed_on_mpv() {
    let mut player = player();
    player
        .execute(PlayerCommand::SetAudioFilter(Some(
            "lavfi=[highpass=f=100,equalizer=f=50:width_type=o:width=1:g=-6]".to_string(),
        )))
        .expect("set af");
    let chain: Option<Value> = player.query("af").expect("read af");
    let chain = chain.expect("af is set").to_string();
    assert!(chain.contains("highpass=f=100"), "{chain}");
    assert!(chain.contains("equalizer=f=50"), "{chain}");

    player
        .execute(PlayerCommand::SetAudioFilter(None))
        .expect("clear af");
    let cleared: Option<Value> = player.query("af").expect("read af");
    let cleared = cleared.unwrap_or(Value::Null).to_string();
    assert!(
        cleared == "[]" || cleared == "null",
        "af should be empty: {cleared}"
    );
}

#[test]
fn a_second_session_warns_and_continues_without_the_protocol() {
    let port = free_port();
    let first_home = home_with_protocol(port);
    let mut first = spawn_session(&first_home);
    wait_for_listener(port);

    let second_home = home_with_protocol(port);
    let mut second = spawn_session(&second_home);
    // Give the second process time to launch mpv and attempt the bind.
    std::thread::sleep(Duration::from_millis(1200));
    assert!(
        second.try_wait().expect("second status").is_none(),
        "the second session must keep running without the protocol"
    );
    let _ = second.kill();
    let output = second.wait_with_output().expect("second stderr");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("LibreOffice protocol is disabled"),
        "the second session must warn and continue: {stderr}"
    );
    assert!(
        stderr.contains(&port.to_string()),
        "the warning should name the port: {stderr}"
    );

    let _ = first.kill();
    let _ = first.wait();
}
