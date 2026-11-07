//! The transport screen's state, independent of the terminal.
//!
//! The renderer reads only this view; the event loop is the only writer. That
//! keeps snapshot tests free of a terminal and makes "what the screen shows"
//! an ordinary value.

use crate::config::LayoutConfig;
use crate::engine::{Event, PlaybackState, Status};
use crate::time::Millis;

use super::ui::Theme;

/// How many recent messages the view retains.
const MESSAGE_LIMIT: usize = 200;

/// Everything the transport screen displays.
#[derive(Debug, Clone, PartialEq)]
pub struct TransportView {
    pub file: Option<String>,
    pub state: PlaybackState,
    pub position_ms: f64,
    pub duration_ms: Option<f64>,
    pub rate: f64,
    pub volume: i64,
    pub muted: bool,
    pub loop_start_ms: Option<f64>,
    pub loop_end_ms: Option<f64>,
    pub silence_jump: bool,
    /// The action most recently dispatched, whatever its source.
    pub last_action: Option<String>,
    /// The last command received from the LibreOffice extension.
    pub last_extension_request: Option<String>,
    /// Whether the Writer listener is running.
    pub extension_connected: bool,
    /// Recent notices and state changes, oldest first. The last entry is the
    /// one the status area shows.
    pub messages: Vec<String>,
}

impl TransportView {
    /// A screen with nothing loaded.
    pub fn new() -> Self {
        Self {
            file: None,
            state: PlaybackState::Idle,
            position_ms: 0.0,
            duration_ms: None,
            rate: 1.0,
            volume: 100,
            muted: false,
            loop_start_ms: None,
            loop_end_ms: None,
            silence_jump: false,
            last_action: None,
            last_extension_request: None,
            extension_connected: false,
            messages: Vec::new(),
        }
    }

    /// The most recent notice or error.
    pub fn last_message(&self) -> Option<&str> {
        self.messages.last().map(String::as_str)
    }

    /// Position as a session clock, or a placeholder when nothing is loaded.
    pub fn position_label(&self) -> String {
        if self.file.is_none() {
            "--:--.---".to_string()
        } else {
            Millis::new(self.position_ms).format_clock()
        }
    }

    /// Total length as a session clock, or a placeholder when it is unknown.
    pub fn duration_label(&self) -> String {
        self.duration_ms
            .map(|duration| Millis::new(duration).format_clock())
            .unwrap_or_else(|| "--:--.---".to_string())
    }

    /// The state as the screen spells it.
    pub fn state_label(&self) -> &'static str {
        match self.state {
            PlaybackState::Idle => "IDLE",
            PlaybackState::Playing => "PLAYING",
            PlaybackState::Paused => "PAUSED",
            PlaybackState::Stopped => "STOPPED",
            PlaybackState::Ended => "ENDED",
        }
    }

    /// Fraction of the file already played, clamped to `0.0..=1.0`.
    pub fn progress_ratio(&self) -> f64 {
        match self.duration_ms {
            Some(duration) if duration > 0.0 => (self.position_ms / duration).clamp(0.0, 1.0),
            _ => 0.0,
        }
    }

    /// The loop points as one line, or "off".
    pub fn loop_label(&self) -> String {
        match (self.loop_start_ms, self.loop_end_ms) {
            (Some(start), Some(end)) => format!(
                "loop {}-{}",
                Millis::new(start).format_clock(),
                Millis::new(end).format_clock()
            ),
            (Some(start), None) => format!("loop start {}", Millis::new(start).format_clock()),
            _ => "loop off".to_string(),
        }
    }
}

impl Default for TransportView {
    fn default() -> Self {
        Self::new()
    }
}

/// The application state the event loop owns.
pub struct App {
    pub view: TransportView,
    pub theme: Theme,
    pub layout: LayoutConfig,
    pub quit: bool,
    pub dirty: bool,
}

impl App {
    pub fn new(theme: Theme, layout: LayoutConfig, extension_connected: bool) -> Self {
        let mut view = TransportView::new();
        view.extension_connected = extension_connected;
        Self {
            view,
            theme,
            layout,
            quit: false,
            dirty: true,
        }
    }

    /// Replace every observable field from an explicit status request.
    pub fn apply_status(&mut self, status: &Status) {
        self.view.file = status.path.clone();
        self.view.state = status.state;
        self.view.position_ms = status.position_ms;
        self.view.duration_ms = status.duration_ms;
        self.view.rate = status.rate;
        self.view.volume = status.volume;
        self.view.muted = status.muted;
        self.view.loop_start_ms = status.loop_start_ms;
        self.view.loop_end_ms = status.loop_end_ms;
        self.view.silence_jump = status.silence_jump;
        self.dirty = true;
    }

    pub fn apply_events(&mut self, events: &[Event]) {
        for event in events {
            self.apply_event(event);
        }
    }

    pub fn apply_event(&mut self, event: &Event) {
        match event {
            Event::File { path } => {
                self.view.file = Some(path.clone());
                self.push_message(format!("file: {path}"));
            }
            Event::State { state } => {
                self.view.state = *state;
                self.push_message(format!("state: {state}"));
            }
            Event::Position {
                position_ms,
                duration_ms,
            } => {
                self.view.position_ms = *position_ms;
                self.view.duration_ms = *duration_ms;
            }
            Event::Duration { duration_ms } => {
                self.view.duration_ms = Some(*duration_ms);
            }
            Event::Rate { rate } => self.view.rate = *rate,
            Event::Volume { volume, muted } => {
                self.view.volume = *volume;
                self.view.muted = *muted;
            }
            Event::Loop { start_ms, end_ms } => {
                self.view.loop_start_ms = *start_ms;
                self.view.loop_end_ms = *end_ms;
            }
            Event::SilenceJump { enabled } => {
                self.view.silence_jump = *enabled;
                self.push_message(if *enabled {
                    "silence jumping: on".to_string()
                } else {
                    "silence jumping: off".to_string()
                });
            }
            Event::TimeZoom { active } => {
                self.push_message(if *active {
                    "zoom: on".to_string()
                } else {
                    "zoom: off".to_string()
                });
            }
            Event::Silences { silences } => {
                self.push_message(format!("silences: {} registered", silences.len()));
            }
            Event::Queue { state } => {
                self.push_message(format!(
                    "job queue: {} entries ({} remaining, {})",
                    state.entries.len(),
                    state.remaining,
                    state.order
                ));
            }
            Event::SilenceSkip { from_ms, to_ms } => {
                self.push_message(format!(
                    "silence: skipped {} -> {}",
                    Millis::new(*from_ms).format_clock(),
                    Millis::new(*to_ms).format_clock()
                ));
            }
            Event::Ended { reason } => {
                self.push_message(format!("ended: {reason}"));
            }
            Event::Error { message } => {
                self.push_message(format!("error: {message}"));
            }
            Event::Notice { message } => {
                self.push_message(message.clone());
            }
            Event::Status { status } => self.apply_status(status),
        }
        self.dirty = true;
    }

    /// Record an action that was dispatched.
    pub fn note_action(&mut self, name: &str) {
        if self.view.last_action.as_deref() != Some(name) {
            self.view.last_action = Some(name.to_string());
            self.dirty = true;
        }
    }

    /// Record the last request the LibreOffice extension made.
    pub fn note_extension_request(&mut self, request: Option<&str>) {
        let Some(request) = request else {
            return;
        };
        if self.view.last_extension_request.as_deref() != Some(request) {
            self.view.last_extension_request = Some(request.to_string());
            self.dirty = true;
        }
    }

    /// Show a local failure that never produced an engine event.
    pub fn report(&mut self, message: impl Into<String>) {
        self.push_message(message.into());
    }

    fn push_message(&mut self, message: String) {
        self.view.messages.push(message);
        if self.view.messages.len() > MESSAGE_LIMIT {
            self.view.messages.drain(0..MESSAGE_LIMIT / 2);
        }
    }
}
