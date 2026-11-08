//! mpv over its JSON IPC socket.
//!
//! mpv is launched with `--idle`, `--no-video`, `--no-config` and
//! `--audio-pitch-correction=yes`. The socket lives in the per-OS runtime
//! directory under a process-specific name. Both the child and the socket are
//! removed by `Drop`, so a normal return and a panic unwind leave nothing
//! behind.

use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use super::{EndReason, Player, PlayerCommand, PlayerError, PlayerEvent};
use crate::time::Millis;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const READ_TIMEOUT: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(10);

static SOCKET_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A live mpv subprocess and its control socket.
pub struct MpvPlayer {
    child: Option<Child>,
    writer: UnixStream,
    reader: BufReader<UnixStream>,
    socket: PathBuf,
    cleanup_dir: Option<PathBuf>,
    next_request: u64,
    pending: VecDeque<PlayerEvent>,
    partial: Vec<u8>,
    closed: bool,
    file_loaded: bool,
    ignore_positions_until: Option<Instant>,
}

impl MpvPlayer {
    /// Start mpv and wait for its IPC socket.
    pub fn launch(binary: &Path, runtime_dir: &Path) -> Result<Self, PlayerError> {
        let (socket, cleanup_dir) = runtime_socket_path(runtime_dir);
        if let Some(parent) = socket.parent() {
            fs::create_dir_all(parent).map_err(|error| PlayerError::NotReady {
                socket: socket.clone(),
                detail: format!("cannot create {}: {error}", parent.display()),
            })?;
        }
        // The name is process-specific, but a previous run may have crashed
        // before removing it.
        let _ = fs::remove_file(&socket);

        let mut child = Command::new(binary)
            .arg("--idle=yes")
            .arg("--no-video")
            .arg("--no-config")
            .arg("--audio-pitch-correction=yes")
            .arg(format!("--input-ipc-server={}", socket.display()))
            .arg("--keep-open=no")
            .arg("--no-terminal")
            .arg("--really-quiet")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|source| match source.kind() {
                std::io::ErrorKind::NotFound => PlayerError::MissingBinary {
                    binary: binary.to_path_buf(),
                },
                _ => PlayerError::Spawn {
                    binary: binary.to_path_buf(),
                    source,
                },
            })?;

        let stream = match connect(&mut child, &socket) {
            Ok(stream) => stream,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = fs::remove_file(&socket);
                if let Some(directory) = &cleanup_dir {
                    let _ = fs::remove_dir(directory);
                }
                return Err(error);
            }
        };
        stream
            .set_read_timeout(Some(READ_TIMEOUT))
            .map_err(|error| PlayerError::ipc(error.to_string()))?;
        let writer = stream
            .try_clone()
            .map_err(|error| PlayerError::ipc(error.to_string()))?;

        let mut player = Self {
            child: Some(child),
            writer,
            reader: BufReader::new(stream),
            socket,
            cleanup_dir,
            next_request: 0,
            pending: VecDeque::new(),
            partial: Vec::new(),
            closed: false,
            file_loaded: false,
            ignore_positions_until: None,
        };

        for (id, property) in [
            (1, "time-pos"),
            (2, "duration"),
            (3, "pause"),
            (4, "speed"),
            (5, "volume"),
            (6, "mute"),
        ] {
            player.request(&[json!("observe_property"), json!(id), json!(property)])?;
        }

        Ok(player)
    }

    /// The control socket, useful for diagnostics and cleanup tests.
    pub fn socket_path(&self) -> &Path {
        &self.socket
    }

    /// The mpv process id, or `None` once the child has been reaped.
    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    /// Read one mpv property directly.
    ///
    /// This is used by the real-media tests to assert pitch correction and is
    /// also the shape later protocol commands need.
    pub fn query<T: DeserializeOwned>(&mut self, property: &str) -> Result<Option<T>, PlayerError> {
        let value = self.request(&[json!("get_property"), json!(property)])?;
        if value.is_null() {
            return Ok(None);
        }
        serde_json::from_value(value)
            .map(Some)
            .map_err(|error| PlayerError::ipc(format!("cannot read {property}: {error}")))
    }

    fn request(&mut self, command: &[Value]) -> Result<Value, PlayerError> {
        self.request_with(command, false)
    }

    /// Seek (and load) invalidate positions already in flight. Keeping those
    /// would make the reported position jump backwards after the command.
    fn request_discarding_positions(&mut self, command: &[Value]) -> Result<Value, PlayerError> {
        self.request_with(command, true)
    }

    fn request_with(
        &mut self,
        command: &[Value],
        discard_positions: bool,
    ) -> Result<Value, PlayerError> {
        if discard_positions {
            self.pending
                .retain(|event| !matches!(event, PlayerEvent::Position(_)));
        }
        self.next_request += 1;
        let id = self.next_request;
        let label = command
            .first()
            .and_then(Value::as_str)
            .unwrap_or("command")
            .to_string();
        let payload = json!({
            "command": command,
            "request_id": id,
        });
        let mut line = payload.to_string();
        line.push('\n');
        self.writer
            .write_all(line.as_bytes())
            .and_then(|_| self.writer.flush())
            .map_err(|error| PlayerError::ipc(error.to_string()))?;

        loop {
            match self.next_line(true)? {
                NextLine::Line(text) => {
                    let value: Value = serde_json::from_str(&text)
                        .map_err(|error| PlayerError::ipc(format!("bad mpv reply: {error}")))?;
                    if value.get("request_id").and_then(Value::as_u64) == Some(id) {
                        let error = value
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("success");
                        if error != "success" {
                            return Err(PlayerError::Mpv {
                                command: label,
                                detail: error.to_string(),
                            });
                        }
                        return Ok(value.get("data").cloned().unwrap_or(Value::Null));
                    }
                    if value.get("event").and_then(Value::as_str) == Some("file-loaded") {
                        self.file_loaded = true;
                    }
                    if let Some(event) = parse_event(&value) {
                        if discard_positions && matches!(event, PlayerEvent::Position(_)) {
                            continue;
                        }
                        self.pending.push_back(event);
                    }
                }
                NextLine::Idle => {
                    return Err(PlayerError::ipc(
                        "blocking read returned without data".to_string(),
                    ));
                }
                NextLine::Eof => {
                    self.closed = true;
                    return Err(PlayerError::ipc(
                        "mpv closed the control connection".to_string(),
                    ));
                }
            }
        }
    }

    fn next_line(&mut self, blocking: bool) -> Result<NextLine, PlayerError> {
        loop {
            if let Some(position) = self.partial.iter().position(|byte| *byte == b'\n') {
                let mut line: Vec<u8> = self.partial.drain(..=position).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(NextLine::Line(String::from_utf8_lossy(&line).into_owned()));
            }

            let chunk = match self.reader.fill_buf() {
                Ok(buffer) => buffer.to_vec(),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    if blocking {
                        return Err(PlayerError::ipc("timed out waiting for mpv".to_string()));
                    }
                    return Ok(NextLine::Idle);
                }
                Err(error) => return Err(PlayerError::ipc(error.to_string())),
            };

            if chunk.is_empty() {
                return Ok(NextLine::Eof);
            }

            if let Some(position) = chunk.iter().position(|byte| *byte == b'\n') {
                self.partial.extend_from_slice(&chunk[..=position]);
                self.reader.consume(position + 1);
            } else {
                self.reader.consume(chunk.len());
                self.partial.extend_from_slice(&chunk);
            }
        }
    }

    fn queue_event(&mut self, value: &Value) {
        if let Some(event) = parse_event(value) {
            self.pending.push_back(event);
        }
    }

    fn set_nonblocking(&self, enabled: bool) -> Result<(), PlayerError> {
        self.reader
            .get_ref()
            .set_nonblocking(enabled)
            .map_err(|error| PlayerError::ipc(error.to_string()))
    }

    fn drain_available(&mut self) -> Result<Vec<PlayerEvent>, PlayerError> {
        let mut events: Vec<PlayerEvent> = self.pending.drain(..).collect();
        self.set_nonblocking(true)?;

        let result = (|| -> Result<(), PlayerError> {
            loop {
                match self.next_line(false)? {
                    NextLine::Line(text) => {
                        let value: Value = serde_json::from_str(&text)
                            .map_err(|error| PlayerError::ipc(format!("bad mpv event: {error}")))?;
                        if let Some(event) = parse_event(&value) {
                            if matches!(event, PlayerEvent::Shutdown) {
                                self.closed = true;
                            }
                            if matches!(event, PlayerEvent::Position(_))
                                && self
                                    .ignore_positions_until
                                    .is_some_and(|until| Instant::now() < until)
                            {
                                continue;
                            }
                            events.push(event);
                        }
                    }
                    NextLine::Idle => break,
                    NextLine::Eof => {
                        if !self.closed {
                            self.closed = true;
                            events.push(PlayerEvent::Shutdown);
                        }
                        break;
                    }
                }
            }
            Ok(())
        })();

        let restore = self.set_nonblocking(false);
        result?;
        restore?;
        Ok(events)
    }

    fn terminate(&mut self) {
        self.closed = true;
        let _ = self.writer.write_all(b"{\"command\":[\"quit\"]}\n");
        let _ = self.writer.flush();

        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_file(&self.socket);
        if let Some(directory) = &self.cleanup_dir {
            let _ = fs::remove_dir(directory);
        }
    }
}

impl MpvPlayer {
    /// Wait until mpv has loaded the file, so an immediate seek cannot race
    /// the loader. Property events observed meanwhile stay queued.
    fn wait_for_file_loaded(&mut self) -> Result<(), PlayerError> {
        loop {
            match self.next_line(true)? {
                NextLine::Line(text) => {
                    let value: Value = serde_json::from_str(&text)
                        .map_err(|error| PlayerError::ipc(format!("bad mpv event: {error}")))?;
                    match value.get("event").and_then(Value::as_str) {
                        Some("file-loaded") => {
                            self.file_loaded = true;
                            return Ok(());
                        }
                        Some("end-file") => {
                            let reason = value
                                .get("reason")
                                .and_then(Value::as_str)
                                .unwrap_or("error");
                            // A stop or quit from the previous file can still
                            // be in flight when a reload starts.
                            if matches!(reason, "stop" | "quit") {
                                continue;
                            }
                            let detail = value
                                .get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("loading failed");
                            self.queue_event(&value);
                            return Err(PlayerError::Mpv {
                                command: "loadfile".to_string(),
                                detail: detail.to_string(),
                            });
                        }
                        _ => self.queue_event(&value),
                    }
                }
                NextLine::Idle => {
                    return Err(PlayerError::ipc(
                        "blocking read returned without data".to_string(),
                    ));
                }
                NextLine::Eof => {
                    self.closed = true;
                    return Err(PlayerError::ipc(
                        "mpv closed the control connection".to_string(),
                    ));
                }
            }
        }
    }
}

impl Player for MpvPlayer {
    fn load(&mut self, path: &Path) -> Result<(), PlayerError> {
        // Drain and discard anything the previous file left behind (notably
        // its `end-file` event) before starting the new one.
        let _ = self.drain_available();
        self.pending.clear();
        self.file_loaded = false;

        self.request_discarding_positions(&[
            json!("loadfile"),
            json!(path.display().to_string()),
            json!("replace"),
        ])?;
        if !self.file_loaded {
            self.wait_for_file_loaded()?;
        }
        // The engine reports position zero for a fresh load; discard any
        // startup position observation (including the previous file's tail).
        self.pending
            .retain(|event| !matches!(event, PlayerEvent::Position(_)));
        self.ignore_positions_until = Some(Instant::now() + Duration::from_millis(120));
        Ok(())
    }

    fn execute(&mut self, command: PlayerCommand) -> Result<(), PlayerError> {
        match command {
            PlayerCommand::Load { path } => self.load(&path),
            PlayerCommand::SetPause(paused) => self
                .request(&[json!("set_property"), json!("pause"), json!(paused)])
                .map(|_| ()),
            PlayerCommand::Stop => self.request(&[json!("stop")]).map(|_| ()),
            PlayerCommand::SeekAbsolute(position) => {
                self.request_discarding_positions(&[
                    json!("seek"),
                    json!(position.as_f64() / 1000.0),
                    json!("absolute+exact"),
                ])?;
                self.ignore_positions_until = Some(Instant::now() + Duration::from_millis(120));
                Ok(())
            }
            PlayerCommand::SetSpeed(speed) => self
                .request(&[json!("set_property"), json!("speed"), json!(speed)])
                .map(|_| ()),
            PlayerCommand::SetVolume(volume) => self
                .request(&[json!("set_property"), json!("volume"), json!(volume)])
                .map(|_| ()),
            PlayerCommand::SetMute(muted) => self
                .request(&[json!("set_property"), json!("mute"), json!(muted)])
                .map(|_| ()),
            PlayerCommand::SetLoop { start, end } => {
                match (start, end) {
                    (Some(start), Some(end)) => {
                        self.request(&[
                            json!("set_property"),
                            json!("ab-loop-a"),
                            json!(start.as_f64() / 1000.0),
                        ])?;
                        self.request(&[
                            json!("set_property"),
                            json!("ab-loop-b"),
                            json!(end.as_f64() / 1000.0),
                        ])?;
                    }
                    _ => {
                        self.request(&[json!("set_property"), json!("ab-loop-a"), json!("no")])?;
                        self.request(&[json!("set_property"), json!("ab-loop-b"), json!("no")])?;
                    }
                }
                Ok(())
            }
            PlayerCommand::SetAudioFilter(chain) => self
                .request(&[
                    json!("set_property"),
                    json!("af"),
                    json!(chain.as_deref().unwrap_or("")),
                ])
                .map(|_| ()),
        }
    }

    fn poll(&mut self) -> Result<Vec<PlayerEvent>, PlayerError> {
        if self.closed {
            return Ok(self.pending.drain(..).collect());
        }

        // Read the socket first: mpv may have queued `end-file` immediately
        // before exiting, and that is more informative than a bare shutdown.
        let mut events = self.drain_available()?;
        if !self.closed {
            let exited = matches!(
                self.child.as_mut().and_then(|child| child.try_wait().ok()),
                Some(Some(_))
            );
            if exited {
                self.closed = true;
                events.push(PlayerEvent::Shutdown);
            }
        }
        Ok(events)
    }

    fn shutdown(&mut self) -> Result<(), PlayerError> {
        self.terminate();
        Ok(())
    }
}

impl Drop for MpvPlayer {
    fn drop(&mut self) {
        self.terminate();
    }
}

enum NextLine {
    Line(String),
    Idle,
    Eof,
}

fn connect(child: &mut Child, socket: &Path) -> Result<UnixStream, PlayerError> {
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    loop {
        match UnixStream::connect(socket) {
            Ok(stream) => return Ok(stream),
            Err(error) => {
                if let Ok(Some(status)) = child.try_wait() {
                    return Err(PlayerError::NotReady {
                        socket: socket.to_path_buf(),
                        detail: format!("mpv exited with {status}"),
                    });
                }
                if Instant::now() >= deadline {
                    return Err(PlayerError::NotReady {
                        socket: socket.to_path_buf(),
                        detail: error.to_string(),
                    });
                }
                std::thread::sleep(POLL_INTERVAL);
            }
        }
    }
}

fn parse_event(value: &Value) -> Option<PlayerEvent> {
    match value.get("event").and_then(Value::as_str)? {
        "property-change" => {
            let name = value.get("name").and_then(Value::as_str)?;
            let data = value.get("data").unwrap_or(&Value::Null);
            match name {
                "time-pos" => data
                    .as_f64()
                    .map(|seconds| PlayerEvent::Position(Millis::new(seconds * 1000.0))),
                "duration" => Some(PlayerEvent::Duration(
                    data.as_f64().map(|seconds| Millis::new(seconds * 1000.0)),
                )),
                "pause" => data.as_bool().map(PlayerEvent::Pause),
                "speed" => data.as_f64().map(PlayerEvent::Speed),
                "volume" => data
                    .as_f64()
                    .map(|volume| PlayerEvent::Volume(volume.round() as i64)),
                "mute" => data.as_bool().map(PlayerEvent::Mute),
                _ => None,
            }
        }
        "end-file" => {
            let reason = match value.get("reason").and_then(Value::as_str) {
                Some("eof") => EndReason::Eof,
                Some("stop") => EndReason::Stop,
                Some("quit") => EndReason::Quit,
                Some("error") => EndReason::Error,
                Some("redirect") => EndReason::Redirect,
                _ => EndReason::Unknown,
            };
            let message = value
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_string);
            Some(PlayerEvent::EndFile { reason, message })
        }
        "shutdown" => Some(PlayerEvent::Shutdown),
        _ => None,
    }
}

fn runtime_socket_path(runtime_dir: &Path) -> (PathBuf, Option<PathBuf>) {
    let name = format!(
        "stenora-mpv-{}-{}.sock",
        std::process::id(),
        SOCKET_COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    let candidate = runtime_dir.join(&name);
    // A Unix socket path is limited to roughly 100 bytes.
    if candidate.as_os_str().len() <= 100 {
        return (candidate, None);
    }

    let fallback = std::env::temp_dir().join(format!("stenora-{}", std::process::id()));
    (fallback.join(name), Some(fallback))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_property_change_events() {
        assert_eq!(
            parse_event(&json!({
                "event": "property-change",
                "name": "time-pos",
                "data": 1.25
            })),
            Some(PlayerEvent::Position(Millis::new(1_250.0)))
        );
        assert_eq!(
            parse_event(&json!({
                "event": "property-change",
                "name": "duration",
                "data": 3.0
            })),
            Some(PlayerEvent::Duration(Some(Millis::new(3_000.0))))
        );
        assert_eq!(
            parse_event(&json!({
                "event": "property-change",
                "name": "duration",
                "data": null
            })),
            Some(PlayerEvent::Duration(None))
        );
        assert_eq!(
            parse_event(&json!({
                "event": "property-change",
                "name": "pause",
                "data": true
            })),
            Some(PlayerEvent::Pause(true))
        );
        assert_eq!(
            parse_event(&json!({
                "event": "property-change",
                "name": "volume",
                "data": 79.6
            })),
            Some(PlayerEvent::Volume(80))
        );
        assert_eq!(
            parse_event(&json!({
                "event": "property-change",
                "name": "mute",
                "data": false
            })),
            Some(PlayerEvent::Mute(false))
        );
    }

    #[test]
    fn maps_file_end_reasons() {
        for (wire, expected) in [
            ("eof", EndReason::Eof),
            ("stop", EndReason::Stop),
            ("quit", EndReason::Quit),
            ("error", EndReason::Error),
            ("redirect", EndReason::Redirect),
            ("something-new", EndReason::Unknown),
        ] {
            assert_eq!(
                parse_event(&json!({ "event": "end-file", "reason": wire })),
                Some(PlayerEvent::EndFile {
                    reason: expected,
                    message: None
                }),
                "{wire}"
            );
        }
    }

    #[test]
    fn ignores_unrelated_events() {
        assert_eq!(parse_event(&json!({ "event": "start-file" })), None);
        assert_eq!(parse_event(&json!({ "event": "file-loaded" })), None);
        assert_eq!(parse_event(&json!({ "event": "log-message" })), None);
        assert_eq!(
            parse_event(&json!({ "event": "shutdown" })),
            Some(PlayerEvent::Shutdown)
        );
    }

    #[test]
    fn socket_paths_are_process_specific_and_unique() {
        let base = std::env::temp_dir();
        let first = runtime_socket_path(&base).0;
        let second = runtime_socket_path(&base).0;
        assert_ne!(first, second);
        assert!(first
            .to_string_lossy()
            .contains(&std::process::id().to_string()));
    }
}
