//! The screen's state, independent of the terminal.
//!
//! `TransportView` holds what the engine reports; `PanelsView` and the overlay
//! state hold what the interface itself owns. The renderer reads only these
//! values and the event loop is the only writer, which keeps snapshot tests
//! free of a terminal.

use std::path::{Path, PathBuf};

use ratatui::layout::Rect;

use std::sync::Arc;

use crate::action::ActionDefaults;
use crate::config::LayoutConfig;
use crate::domain::{QueueEntry, RecentEntry, Silence};
use crate::engine::{Event, PlaybackState, QueueOrder, Status, StyleView};
use crate::keymap::{Key, KeyResult, KeySession, Keymap, Mode};
use crate::notify::{NoopNotifier, Notifier};
use crate::style::{StampKind, StyleResolution};
use crate::time::Millis;

use super::browser::{BrowserActivation, FileBrowser};
use super::clients::{ClientForm, ClientsOverlay};
use super::command::{self, Suggestion};
use super::input::{InputEdit, TextInput};
use super::stamps::{StampForm, StampsOverlay};
use super::state::{GlobalTab, PaneId, PaneState, UtilTab};
use super::theme::Theme;

/// How many recent messages the view retains.
const MESSAGE_LIMIT: usize = 200;

/// The focusable panes. `PaneId` owns the navigation methods; `Pane` remains
/// the name the rest of the interface uses.
pub use super::state::PaneId as Pane;

/// The equaliser presets the deck cycles through.
pub const EQ_PRESETS: &[&str] = &[
    "Default",
    "Flat",
    "Voice_Frequency",
    "Male_Voice",
    "Female_Voice",
    "Male_and_Female_Voices",
    "Telephone",
    "Headphones",
    "Live",
    "Bass",
    "Treble",
];

/// One clickable region drawn by the renderer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiHit {
    pub rect: Rect,
    pub action: UiAction,
}

/// A pointer action that does not belong to the playback vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiAction {
    Global(GlobalTab),
    TabNext,
    TabPrevious,
    EditMode,
    ToggleMinimal,
    Play,
    Pause,
    Stop,
    PlayPause,
    PrevFile,
    NextFile,
    SpeedCycle,
    SeekBar,
    VolumeBar,
    ToggleLoop,
    CycleEq,
    ToggleSilenceJump,
    ToggleVisible(PaneId),
    ToggleCollapse(PaneId),
    ShowAllPanes,
    FocusPane(PaneId),
    Util(UtilTab),
    ToggleHelp,
    OpenPalette,
    StampLine,
    NextPane,
    QueueItem(usize),
    SilenceItem(usize),
    RecentItem(usize),
    LogItem(usize),
    FileItem(usize),
    SettingItem(usize),
    PaletteItem(usize),
    BrowserItem(usize),
}

/// One runtime setting in the Settings tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingId {
    StatusPane,
    RecentPane,
    LogTab,
    WhichKey,
    Mouse,
    Waveform,
    Minimal,
}

/// A Settings-tab row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingItem {
    pub id: SettingId,
    pub label: &'static str,
    pub on: bool,
}

/// A Files-tab row, assembled from the current job, queue and recent lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRow {
    pub path: PathBuf,
    pub name: String,
    pub position: String,
    pub status: String,
    pub current: bool,
    /// The job's client for the `#id Name` chip; `None` shows nothing.
    pub client: Option<crate::style::ClientOption>,
}

/// Everything the transport screen displays.
#[derive(Debug, Clone, PartialEq)]
pub struct TransportView {
    pub file: Option<String>,
    pub state: PlaybackState,
    /// The active input mode.
    pub mode: Mode,
    pub position_ms: f64,
    pub duration_ms: Option<f64>,
    pub rate: f64,
    pub volume: i64,
    pub muted: bool,
    pub loop_start_ms: Option<f64>,
    pub loop_end_ms: Option<f64>,
    pub silence_jump: bool,
    /// The active equaliser preset.
    pub eq_preset: String,
    /// Whether the 15 equaliser bands are active.
    pub eq_enabled: bool,
    pub eq_modified: bool,
    pub eq_high_pass: bool,
    pub eq_low_pass: bool,
    pub eq_notch: bool,
    /// The action most recently dispatched, whatever its source.
    pub last_action: Option<String>,
    /// Decoded waveform peaks and the file they belong to.
    pub peaks: Option<Vec<u8>>,
    pub peaks_file: Option<String>,
    /// The last command received from the LibreOffice extension.
    pub last_extension_request: Option<String>,
    /// Whether the Writer listener is running.
    pub extension_connected: bool,
    /// Recent notices and state changes, oldest first.
    pub messages: Vec<String>,
}

impl TransportView {
    /// A screen with nothing loaded.
    pub fn new() -> Self {
        Self {
            file: None,
            state: PlaybackState::Idle,
            mode: Mode::Normal,
            position_ms: 0.0,
            duration_ms: None,
            rate: 1.0,
            volume: 100,
            muted: false,
            loop_start_ms: None,
            loop_end_ms: None,
            silence_jump: false,
            eq_preset: "Default".to_string(),
            eq_enabled: false,
            eq_modified: false,
            eq_high_pass: false,
            eq_low_pass: false,
            eq_notch: false,
            peaks: None,
            peaks_file: None,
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

    /// The active equaliser preset and any enabled filters.
    pub fn eq_label(&self) -> String {
        crate::eq::status_label(
            &self.eq_preset,
            self.eq_enabled,
            self.eq_modified,
            self.eq_high_pass,
            self.eq_low_pass,
            self.eq_notch,
        )
    }
}

impl Default for TransportView {
    fn default() -> Self {
        Self::new()
    }
}

/// The queue, recent and log panes.
#[derive(Debug, Clone, PartialEq)]
pub struct PanelsView {
    pub queue: Vec<QueueEntry>,
    pub queue_position: usize,
    pub queue_order: QueueOrder,
    pub queue_play_through: bool,
    pub queue_selected: usize,
    pub recent: Vec<RecentEntry>,
    pub recent_selected: usize,
    /// Registered silences for the loaded file, in jump order.
    pub silences: Vec<Silence>,
    pub silences_selected: usize,
    pub focus: Pane,
    /// Lines scrolled up from the newest log entry.
    pub log_offset: usize,
}

impl PanelsView {
    pub fn new() -> Self {
        Self {
            queue: Vec::new(),
            queue_position: 0,
            queue_order: QueueOrder::Sequential,
            queue_play_through: false,
            queue_selected: 0,
            recent: Vec::new(),
            recent_selected: 0,
            silences: Vec::new(),
            silences_selected: 0,
            focus: Pane::Status,
            log_offset: 0,
        }
    }
}

impl Default for PanelsView {
    fn default() -> Self {
        Self::new()
    }
}

/// Help-overlay scroll and search state. `search` holds the query while
/// `searching` is true the input line is being edited; a non-empty query
/// filters (and highlights) the help lines even after the input is closed
/// with Enter, until Esc clears it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HelpOverlay {
    pub scroll: usize,
    pub search: TextInput,
    pub searching: bool,
}

/// The application state the event loop owns.
#[derive(Debug, Clone)]
pub struct App {
    pub view: TransportView,
    pub panels: PanelsView,
    pub theme: Theme,
    pub layout: LayoutConfig,
    pub keymap: Keymap,
    pub keys: KeySession,
    pub quit: bool,
    pub dirty: bool,
    pub browser: Option<FileBrowser>,
    pub help: Option<HelpOverlay>,
    pub command: TextInput,
    pub search: TextInput,
    pub search_filter: Option<String>,
    pub command_suggestions: Vec<Suggestion>,
    pub completion_index: Option<usize>,
    /// Command-palette sub-mode: `false` = insert (typing), `true` = normal
    /// (`j`/`k` scroll the suggestions, `i` returns to insert, `esc` closes).
    pub palette_normal: bool,
    /// Directory the browser starts in when no file is open. Set from
    /// `--start-dir` / `STENORA_START_DIR` (the LibreOffice `StStart` macro
    /// passes the Writer document's folder), falling back to the process
    /// working directory and then `$HOME`.
    pub start_dir: Option<PathBuf>,
    pub mouse_enabled: bool,
    /// Desktop notifications for recoverable errors. Tests use a fake or
    /// noop backend; the real TUI installs the system notifier.
    pub notifier: Arc<dyn Notifier>,
    /// A requested capture change the event loop must apply to the terminal.
    pub pending_mouse: Option<bool>,
    pub defaults: ActionDefaults,
    // ── reference interface state ──────────────────────────────────────
    pub global: GlobalTab,
    pub util: UtilTab,
    pub panes: [PaneState; 2],
    pub minimal: bool,
    pub show_wave: bool,
    pub hits: Vec<UiHit>,
    pub pane_rects: [Rect; 2],
    pub files_selected: usize,
    pub settings_selected: usize,
    pub browser_rect: Option<Rect>,
    pub help_rect: Option<Rect>,
    pub palette_rect: Option<Rect>,
    pub stamps: Option<StampsOverlay>,
    pub style_views: std::collections::HashMap<StampKind, StyleView>,
    pub stamp_form: Option<StampForm>,
    pub stamps_rect: Option<Rect>,
    /// Clients known to the engine, ordered by id, for `:clients`.
    pub clients: Vec<crate::style::ClientOption>,
    /// The `:clients` overlay marker, when open.
    pub clients_overlay: Option<ClientsOverlay>,
    /// The unified `:clients` form (list + add/rename).
    pub client_form: Option<ClientForm>,
    pub clients_rect: Option<Rect>,
    /// A client id to select on the next refreshed list.
    pub pending_client_select: Option<i64>,
    /// The current job's client, as last reported by the engine (`:stamps`
    /// view). Drives the stamps title and the current Files-row chip.
    pub current_client: Option<crate::style::ClientOption>,
}

impl App {
    /// Build the screen with the default vim keymap.
    pub fn new(theme: Theme, layout: LayoutConfig, extension_connected: bool) -> Self {
        Self::with_keymap(theme, layout, extension_connected, Keymap::default())
    }

    pub fn with_keymap(
        theme: Theme,
        layout: LayoutConfig,
        extension_connected: bool,
        keymap: Keymap,
    ) -> Self {
        let mut view = TransportView::new();
        view.extension_connected = extension_connected;
        let mouse_enabled = layout.mouse;
        Self {
            view,
            panels: PanelsView::new(),
            theme,
            layout,
            keymap,
            keys: KeySession::new(),
            quit: false,
            dirty: true,
            browser: None,
            help: None,
            command: TextInput::new(),
            search: TextInput::new(),
            search_filter: None,
            command_suggestions: Vec::new(),
            completion_index: None,
            palette_normal: false,
            start_dir: None,
            mouse_enabled,
            notifier: Arc::new(NoopNotifier),
            pending_mouse: None,
            defaults: ActionDefaults::default(),
            global: GlobalTab::Transcription,
            util: UtilTab::Status,
            panes: [
                if layout.show_status {
                    PaneState::visible()
                } else {
                    PaneState::hidden()
                },
                PaneState::visible(),
            ],
            minimal: false,
            show_wave: true,
            hits: Vec::new(),
            pane_rects: [Rect::default(); 2],
            files_selected: 0,
            settings_selected: 0,
            browser_rect: None,
            help_rect: None,
            palette_rect: None,
            stamps: None,
            style_views: std::collections::HashMap::new(),
            stamp_form: None,
            stamps_rect: None,
            clients: Vec::new(),
            clients_overlay: None,
            client_form: None,
            clients_rect: None,
            pending_client_select: None,
            current_client: None,
        }
    }

    /// Use the same action defaults the keymap and command line were built
    /// with.
    pub fn set_defaults(&mut self, defaults: ActionDefaults) {
        self.defaults = defaults;
    }

    /// Feed one pressed key through the keymap and keep the visible mode in
    /// sync with the session.
    pub fn press_key(&mut self, key: Key) -> KeyResult {
        let outcome = self.keys.press(key, &self.keymap);
        self.dirty = true;

        if self.view.mode != self.keys.mode() {
            self.view.mode = self.keys.mode();
            self.push_message(format!("mode: {}", self.view.mode.label()));
            match self.view.mode {
                Mode::Command => self.begin_command(),
                Mode::Search => self.begin_search(),
                _ => {}
            }
        }
        outcome
    }

    /// The which-key line for a pending prefix or count, if any.
    pub fn which_key_hint(&self) -> Option<String> {
        if self.keys.pending().is_empty() && self.keys.count().is_none() {
            return None;
        }

        let mut text = String::new();
        if let Some(count) = self.keys.count() {
            text.push_str(&format!("{count} "));
        }
        text.push_str(&self.keys.pending().to_string());

        let continuations = self.keys.continuations(&self.keymap);
        if continuations.is_empty() {
            if self.keys.count().is_some() {
                text.push_str("  type a motion");
            }
            return Some(text);
        }

        if self.layout.show_which_key {
            text.push_str("   ");
            let labels: Vec<String> = continuations
                .iter()
                .map(|continuation| match &continuation.action {
                    Some(action) => format!("{} {}", continuation.key, action.label()),
                    None => continuation.key.to_string(),
                })
                .collect();
            text.push_str(&labels.join("   "));
            text.push_str("   esc cancel");
        } else {
            text.push_str("   ...");
        }
        Some(text)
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
        self.view.eq_preset = status.eq_preset.clone();
        self.view.eq_enabled = status.eq_enabled;
        self.view.eq_modified = status.eq_modified;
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
                // The in-effect client for a new file is only known once the
                // Styles view (or a queue/recent refresh) lands; don't show
                // the previous file's client on this row.
                self.current_client = None;
                // Peaks from the previous file are never drawn for this one.
                self.view.peaks = None;
                self.view.peaks_file = None;
                // The engine unchecks silence jumping for a new file; mirror
                // that here so the indicator can never outlive its file.
                self.view.silence_jump = false;
                // Silences belong to one file; a new file clears the table
                // until its registered set is listed or detected.
                self.panels.silences.clear();
                self.panels.silences_selected = 0;
                self.push_message(format!("file: {path}"));
            }
            Event::Peaks { path, peaks } => {
                // Stale peaks for another file are ignored, not drawn.
                if self.view.file.as_deref() == Some(path.as_str()) {
                    self.view.peaks = Some(peaks.clone());
                    self.view.peaks_file = Some(path.clone());
                }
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
            Event::SilenceDetectStarted { path } => {
                self.push_message(format!(
                    "silence detection started: {path} (running in background)"
                ));
            }
            Event::SilenceDetected { silence, .. } => {
                self.push_message(crate::silence::format_silence_progress(silence));
            }
            Event::SilenceDetectionFinished { silences, .. } => {
                self.set_silences(silences.clone());
                for line in crate::silence::format_silence_summary(silences) {
                    self.push_message(line);
                }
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
                self.set_silences(silences.clone());
                self.push_message(format!("silences: {} registered", silences.len()));
            }
            Event::Equalizer {
                preset,
                enabled,
                modified,
                high_pass,
                low_pass,
                notch,
                ..
            } => {
                self.view.eq_preset = preset.clone();
                self.view.eq_enabled = *enabled;
                self.view.eq_modified = *modified;
                self.view.eq_high_pass = *high_pass;
                self.view.eq_low_pass = *low_pass;
                self.view.eq_notch = *notch;
                self.push_message(format!("equaliser: {}", self.view.eq_label()));
            }
            Event::EqPresets { presets } => {
                self.push_message(format!("eq presets: {}", presets.join(", ")));
            }
            Event::Queue { state } => {
                let was_empty = self.panels.queue.is_empty();
                self.panels.queue = state.entries.clone();
                self.panels.queue_position = state.position;
                self.panels.queue_order = state.order;
                self.panels.queue_play_through = state.play_through;
                if state.position > 0
                    && (was_empty || self.panels.queue_selected >= state.entries.len())
                {
                    self.panels.queue_selected = state.position - 1;
                }
                self.normalize_selections();
                self.push_message(format!(
                    "job queue: {} entries ({} remaining, {})",
                    state.entries.len(),
                    state.remaining,
                    state.order
                ));
            }
            Event::Recent { entries } => {
                self.panels.recent = entries.clone();
                self.normalize_selections();
            }
            Event::SilenceSkip { from_ms, to_ms } => {
                self.push_message(format!(
                    "silence: skipped {} -> {}",
                    Millis::new(*from_ms).format_clock(),
                    Millis::new(*to_ms).format_clock()
                ));
                if let Err(error) = self.notifier.notify("Stenora", "jumped silence") {
                    self.push_message(format!("desktop notification unavailable: {error}"));
                }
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
            Event::Styles { view } => {
                self.style_views.insert(view.kind, view.clone());
                self.current_client = view.client.clone();
                if !view.clients.is_empty() {
                    self.clients = view.clients.clone();
                }
                // The overlay's kind tracks the view the engine just sent,
                // so after create/delete the new row is what is shown.
                if self.stamps.is_none() {
                    self.stamps = Some(StampsOverlay::new(view.kind));
                }
                self.push_message(format!(
                    "style {} {} #{} ({})",
                    view.kind,
                    view.resolution.style_type,
                    view.resolution
                        .style_id
                        .map(|id| id.to_string())
                        .unwrap_or_else(|| "generated".to_string()),
                    view.resolution.resolved_from.as_str()
                ));
            }
            Event::StyleCreated {
                style_type,
                style_id,
            } => {
                self.push_message(format!("created {style_type} style {style_id}"));
            }
            Event::StyleDeleted {
                style_type,
                style_id,
            } => {
                self.push_message(format!("deleted {style_type} style {style_id}"));
            }
            Event::Clients { clients } => {
                self.clients = clients.clone();
                let select = self.pending_client_select.take();
                if let Some(form) = self.client_form.as_mut() {
                    // A refreshed list after an add selects the new row.
                    if select.is_some() {
                        form.name.clear();
                        form.editing = false;
                        form.rename_target = None;
                    }
                    form.set_clients(clients.clone(), select);
                }
                self.push_message(format!("clients: {} entries", clients.len()));
            }
            Event::ClientAdded { client_id, name } => {
                self.pending_client_select = Some(*client_id);
                self.push_message(format!("added client #{client_id} {name}"));
            }
            Event::ClientRenamed { client_id, name } => {
                self.pending_client_select = Some(*client_id);
                self.push_message(format!("renamed client #{client_id} {name}"));
            }
            Event::ClientDeleted {
                client_id,
                name,
                detached,
                detached_recents,
            } => {
                if self
                    .current_client
                    .as_ref()
                    .is_some_and(|client| client.client_id == *client_id)
                {
                    self.current_client = None;
                }
                for entry in self.panels.queue.iter_mut() {
                    if entry.client_id == *client_id {
                        entry.client_id = 0;
                    }
                }
                for entry in self.panels.recent.iter_mut() {
                    if entry.client_id == *client_id {
                        entry.client_id = 0;
                    }
                }
                self.push_message(format!(
                    "deleted client #{client_id} {name} (detached {detached}, {detached_recents} recent(s))"
                ));
            }
            Event::ClientAssigned {
                client_id,
                name,
                path,
            } => {
                let option = Some(crate::style::ClientOption {
                    client_id: *client_id,
                    name: name.clone(),
                });
                if self
                    .view
                    .file
                    .as_deref()
                    .is_some_and(|file| Self::same_path(file, path))
                {
                    self.current_client = option.clone();
                }
                for entry in self.panels.queue.iter_mut() {
                    if Self::same_path(&entry.filename.to_string_lossy(), path) {
                        entry.client_id = *client_id;
                    }
                }
                for entry in self.panels.recent.iter_mut() {
                    if Self::same_path(&entry.filename.to_string_lossy(), path) {
                        entry.client_id = *client_id;
                    }
                }
                self.push_message(format!("assigned #{client_id} {name} \u{2192} {path}"));
            }
            Event::ClientUnassigned { path } => {
                if self
                    .view
                    .file
                    .as_deref()
                    .is_some_and(|file| Self::same_path(file, path))
                {
                    self.current_client = None;
                }
                for entry in self.panels.queue.iter_mut() {
                    if Self::same_path(&entry.filename.to_string_lossy(), path) {
                        entry.client_id = 0;
                    }
                }
                for entry in self.panels.recent.iter_mut() {
                    if Self::same_path(&entry.filename.to_string_lossy(), path) {
                        entry.client_id = 0;
                    }
                }
                self.push_message(format!("{path} \u{2192} (unassigned)"));
            }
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

    /// Record a recoverable error, show a desktop notification, and log it
    /// in-app when the notification backend itself is unavailable.
    pub fn report_error(&mut self, message: impl Into<String>) {
        let message = message.into();
        self.push_message(message.clone());
        if let Err(error) = self.notifier.notify("Stenora", &message) {
            self.push_message(format!("desktop notification unavailable: {error}"));
        }
    }

    // ------------------------------------------------------------------
    // Panels
    // ------------------------------------------------------------------

    /// The queue rows visible under the current search filter.
    pub fn queue_indices(&self) -> Vec<usize> {
        self.panels
            .queue
            .iter()
            .enumerate()
            .filter(|(_, entry)| self.matches_filter(&entry.filename.to_string_lossy()))
            .map(|(index, _)| index)
            .collect()
    }

    /// The recent rows visible under the current search filter.
    pub fn recent_indices(&self) -> Vec<usize> {
        self.panels
            .recent
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                self.matches_filter(&entry.filename.to_string_lossy())
                    || self.matches_filter(&entry.position)
            })
            .map(|(index, _)| index)
            .collect()
    }

    /// The selected queue path after filtering.
    pub fn selected_queue_path(&self) -> Option<PathBuf> {
        let indices = self.queue_indices();
        indices
            .get(self.panels.queue_selected)
            .and_then(|index| self.panels.queue.get(*index))
            .map(|entry| entry.filename.clone())
    }

    /// The selected recent entry after filtering.
    pub fn selected_recent(&self) -> Option<&RecentEntry> {
        let indices = self.recent_indices();
        indices
            .get(self.panels.recent_selected)
            .and_then(|index| self.panels.recent.get(*index))
    }

    /// The selected recent path after filtering.
    pub fn selected_recent_path(&self) -> Option<PathBuf> {
        self.selected_recent().map(|entry| entry.filename.clone())
    }

    /// The state of one workspace pane.
    pub fn pane(&self, pane: Pane) -> PaneState {
        self.panes[pane.index()]
    }

    pub fn pane_mut(&mut self, pane: Pane) -> &mut PaneState {
        &mut self.panes[pane.index()]
    }

    /// Show a pane, making it focusable again.
    pub fn show_pane(&mut self, pane: Pane) {
        self.pane_mut(pane).visible = true;
        self.dirty = true;
    }

    /// Cycle the focus through the panes that are currently visible.
    fn visible_focus(&self, forward: bool) -> Pane {
        let visible: Vec<Pane> = Pane::FOCUS_ORDER
            .iter()
            .copied()
            .filter(|pane| self.pane(*pane).visible)
            .collect();
        if visible.is_empty() {
            return Pane::Status;
        }
        let current = visible
            .iter()
            .position(|pane| *pane == self.panels.focus)
            .unwrap_or(0);
        let next = if forward {
            (current + 1) % visible.len()
        } else {
            (current + visible.len() - 1) % visible.len()
        };
        visible[next]
    }

    /// Focus the next pane.
    pub fn focus_next(&mut self) {
        self.panels.focus = self.visible_focus(true);
        self.dirty = true;
        self.push_message(format!("focus: {}", self.panels.focus.label()));
    }

    /// Focus the previous pane.
    pub fn focus_previous(&mut self) {
        self.panels.focus = self.visible_focus(false);
        self.dirty = true;
        self.push_message(format!("focus: {}", self.panels.focus.label()));
    }

    /// Focus one pane explicitly. A hidden pane is shown first.
    pub fn focus(&mut self, pane: Pane) {
        self.show_pane(pane);
        self.panels.focus = pane;
        self.dirty = true;
        self.push_message(format!("focus: {}", pane.label()));
    }

    /// Focus a pane without adding a log entry, for pointer gestures where
    /// the gesture itself is the message.
    pub fn focus_quietly(&mut self, pane: Pane) {
        if !self.pane(pane).visible {
            self.pane_mut(pane).visible = true;
        }
        if self.panels.focus != pane {
            self.panels.focus = pane;
        }
        self.dirty = true;
    }

    /// Focus the utility pane and select one of its sub-tabs.
    pub fn focus_util(&mut self, util: UtilTab) {
        if util == UtilTab::Log && !self.layout.show_log {
            self.layout.show_log = true;
        }
        self.util = util;
        self.focus(Pane::Status);
    }

    /// Move the cursor by `delta` rows — lexi-tui's `nav()`.
    ///
    /// `j`/`Down` is `nav(+1)`, `k`/`Up` is `nav(-1)`. The destination
    /// depends on the global tab first, then the focused pane and its
    /// sub-tab, exactly as in lexi-tui. In the log, `nav(+1)` moves
    /// toward the newest line (down) and `nav(-1)` toward older lines,
    /// matching a cursor moving down/up through the messages.
    pub fn nav(&mut self, delta: isize) {
        match self.global {
            GlobalTab::Files => self.move_file_selection(delta),
            GlobalTab::Settings => self.move_setting_selection(delta),
            GlobalTab::About => {}
            GlobalTab::Transcription => {
                if self.minimal {
                    return;
                }
                match self.panels.focus {
                    Pane::Recent => {
                        self.panels.recent_selected = step_selection(
                            self.panels.recent_selected,
                            self.recent_indices().len(),
                            delta,
                        )
                    }
                    Pane::Status => match self.util {
                        UtilTab::Queue => {
                            self.panels.queue_selected = step_selection(
                                self.panels.queue_selected,
                                self.queue_indices().len(),
                                delta,
                            )
                        }
                        UtilTab::Silences => {
                            self.panels.silences_selected = step_selection(
                                self.panels.silences_selected,
                                self.panels.silences.len(),
                                delta,
                            )
                        }
                        UtilTab::Log => self.scroll_log(-delta),
                        UtilTab::Status => {}
                    },
                }
            }
        }
        self.dirty = true;
    }

    /// Legacy name for the snapshot tests: visible `j/k` movement.
    pub fn move_selection(&mut self, delta: isize) {
        self.nav(delta);
    }

    /// Jump to the first row (`gg`) or the last row (`G`).
    pub fn nav_edge(&mut self, bottom: bool) {
        self.nav(if bottom { 100_000 } else { -100_000 });
    }

    /// Select the first row, or the top of the log.
    pub fn selection_top(&mut self) {
        self.nav_edge(false);
    }

    /// Select the last row, or the bottom of the log.
    pub fn selection_bottom(&mut self) {
        self.nav_edge(true);
    }

    /// `h`/`l`: move between the sub-tabs of the focused pane, or between
    /// the global tabs when outside the transcription workspace.
    pub fn sub_tab(&mut self, forward: bool) {
        if self.global != GlobalTab::Transcription {
            self.cycle_global(forward);
            return;
        }
        if self.minimal {
            return;
        }
        match self.panels.focus {
            Pane::Status => self.cycle_util(forward),
            Pane::Recent => {}
        }
        self.dirty = true;
    }

    /// Scroll the log by `delta` lines; positive means older.
    pub fn scroll_log(&mut self, delta: isize) {
        let offset = self.panels.log_offset as isize + delta;
        let maximum = self.view.messages.len().saturating_sub(1) as isize;
        self.panels.log_offset = offset.clamp(0, maximum) as usize;
        self.dirty = true;
    }

    /// Scroll the log by a page, approximated from the configured height.
    pub fn scroll_log_page(&mut self, up: bool) {
        let page = usize::try_from(self.layout.log_height).unwrap_or(8).max(1);
        self.scroll_log(if up { page as isize } else { -(page as isize) });
    }

    // ------------------------------------------------------------------
    // Global tabs, panes and the reference layout
    // ------------------------------------------------------------------

    /// Switch to a global tab.
    pub fn set_global(&mut self, tab: GlobalTab) {
        if self.global != tab {
            self.global = tab;
            self.push_message(format!("tab: {}", tab.title()));
            self.dirty = true;
        }
    }

    /// Cycle the global tabs.
    pub fn cycle_global(&mut self, forward: bool) {
        let tab = if forward {
            self.global.next()
        } else {
            self.global.previous()
        };
        self.set_global(tab);
    }

    /// Cycle the Status pane's sub-tabs.
    pub fn cycle_util(&mut self, forward: bool) {
        let next = if forward {
            self.util.next()
        } else {
            self.util.previous()
        };
        self.focus_util(next);
        self.dirty = true;
    }

    /// Show or hide a workspace pane.
    pub fn toggle_pane_visible(&mut self, pane: Pane) {
        {
            let state = self.pane_mut(pane);
            state.visible = !state.visible;
            if !state.visible {
                state.collapsed = false;
            }
        }
        if !self.pane(self.panels.focus).visible {
            self.panels.focus = self.visible_focus(true);
        }
        self.push_message(format!(
            "pane {}: {}",
            pane.label(),
            if self.pane(pane).visible {
                "visible"
            } else {
                "hidden"
            }
        ));
        self.dirty = true;
    }

    /// Collapse or expand a pane.
    pub fn toggle_pane_collapse(&mut self, pane: Pane) {
        self.show_pane(pane);
        let collapsed = {
            let state = self.pane_mut(pane);
            state.collapsed = !state.collapsed;
            state.collapsed
        };
        self.push_message(format!(
            "pane {}: {}",
            pane.label(),
            if collapsed { "collapsed" } else { "expanded" }
        ));
        self.dirty = true;
    }

    /// Bring every pane back.
    pub fn show_all_panes(&mut self) {
        for pane in [Pane::Status, Pane::Recent] {
            self.pane_mut(pane).visible = true;
            self.pane_mut(pane).collapsed = false;
        }
        self.dirty = true;
    }

    /// Toggle the minimal playback-only view.
    pub fn toggle_minimal(&mut self) {
        self.minimal = !self.minimal;
        self.push_message(format!(
            "minimal view: {}",
            if self.minimal { "on" } else { "off" }
        ));
        self.dirty = true;
    }

    /// Cycle Normal → Insert → Visual → Normal. The reference's mode chip is
    /// clickable even though text entry still belongs to the Writer extension.
    pub fn cycle_mode(&mut self) {
        let mode = match self.keys.mode() {
            Mode::Normal => Mode::Insert,
            Mode::Insert => Mode::Visual,
            Mode::Visual | Mode::Command | Mode::Search => Mode::Normal,
        };
        self.keys.set_mode(mode);
        self.view.mode = mode;
        self.push_message(format!("mode: {}", mode.label()));
        self.dirty = true;
    }

    /// Open the command palette.
    pub fn open_palette(&mut self) {
        self.keys.set_mode(Mode::Command);
        self.view.mode = Mode::Command;
        self.begin_command();
        self.dirty = true;
    }

    /// Replace the command line with one completion candidate.
    pub fn apply_palette(&mut self, index: usize) {
        let Some(suggestion) = self.command_suggestions.get(index).cloned() else {
            return;
        };
        command::apply(&mut self.command, &suggestion.value);
        self.completion_index = Some(index);
        self.refresh_command_suggestions();
        self.dirty = true;
    }

    /// The command-palette rows.
    pub fn palette_items(&self) -> Vec<Suggestion> {
        self.command_suggestions.clone()
    }

    /// The runtime settings shown in the Settings tab.
    pub fn settings(&self) -> Vec<SettingItem> {
        vec![
            SettingItem {
                id: SettingId::StatusPane,
                label: "Status pane visible",
                on: self.pane(Pane::Status).visible,
            },
            SettingItem {
                id: SettingId::RecentPane,
                label: "Recent pane visible",
                on: self.pane(Pane::Recent).visible,
            },
            SettingItem {
                id: SettingId::LogTab,
                label: "Log tab in the status pane",
                on: self.layout.show_log,
            },
            SettingItem {
                id: SettingId::WhichKey,
                label: "Which-key hints",
                on: self.layout.show_which_key,
            },
            SettingItem {
                id: SettingId::Mouse,
                label: "Mouse capture",
                on: self.mouse_enabled,
            },
            SettingItem {
                id: SettingId::Waveform,
                label: "Deck waveform",
                on: self.show_wave,
            },
            SettingItem {
                id: SettingId::Minimal,
                label: "Minimal view",
                on: self.minimal,
            },
        ]
    }

    /// The setting under a row index.
    pub fn selected_setting(&self) -> Option<SettingItem> {
        self.settings().get(self.settings_selected).cloned()
    }

    pub fn move_setting_selection(&mut self, delta: isize) {
        let len = self.settings().len();
        self.settings_selected = step_selection(self.settings_selected, len, delta);
        self.dirty = true;
    }

    pub fn setting_top(&mut self) {
        self.settings_selected = 0;
        self.dirty = true;
    }

    pub fn setting_bottom(&mut self) {
        self.settings_selected = self.settings().len().saturating_sub(1);
        self.dirty = true;
    }

    /// Flip one runtime setting.
    pub fn toggle_setting(&mut self, index: usize) {
        let Some(setting) = self.settings().get(index).cloned() else {
            return;
        };
        self.settings_selected = index;
        match setting.id {
            SettingId::StatusPane => self.toggle_pane_visible(Pane::Status),
            SettingId::RecentPane => self.toggle_pane_visible(Pane::Recent),
            SettingId::LogTab => {
                self.layout.show_log = !self.layout.show_log;
                if !self.layout.show_log && self.util == UtilTab::Log {
                    self.util = UtilTab::Status;
                }
                self.push_message(format!(
                    "log tab: {}",
                    if self.layout.show_log { "on" } else { "off" }
                ));
            }
            SettingId::WhichKey => {
                self.layout.show_which_key = !self.layout.show_which_key;
                self.push_message(format!(
                    "which-key hints: {}",
                    if self.layout.show_which_key {
                        "on"
                    } else {
                        "off"
                    }
                ));
            }
            SettingId::Mouse => self.request_mouse(None),
            SettingId::Waveform => {
                self.show_wave = !self.show_wave;
                self.push_message(format!(
                    "deck waveform: {}",
                    if self.show_wave { "on" } else { "off" }
                ));
            }
            SettingId::Minimal => self.toggle_minimal(),
        }
        self.dirty = true;
    }

    /// Whether two paths spell the same job (plain or `file://`).
    fn same_path(left: &str, right: &str) -> bool {
        let left = left.strip_prefix("file://").unwrap_or(left);
        let right = right.strip_prefix("file://").unwrap_or(right);
        left == right
    }

    /// The `#id Name` chip text for `client_id`, or `None` when unassigned
    /// (unassigned shows nothing, never `—` or a placeholder id).
    pub fn client_chip(&self, client_id: i64) -> Option<String> {
        self.client_for_id(client_id)
            .map(|client| format!("#{} {}", client.client_id, client.name))
    }

    /// Look up a client name for the `#id Name` chip; `0` or an unknown id
    /// shows nothing (unassigned is visibly absent, not a value).
    fn client_for_id(&self, client_id: i64) -> Option<crate::style::ClientOption> {
        if client_id == 0 {
            return None;
        }
        self.clients
            .iter()
            .find(|client| client.client_id == client_id)
            .cloned()
            .or_else(|| {
                self.current_client
                    .clone()
                    .filter(|client| client.client_id == client_id)
            })
    }

    /// The client for a path, from the queue/recent maps or the current job.
    fn client_for_path(&self, path: &Path) -> Option<crate::style::ClientOption> {
        for entry in &self.panels.queue {
            if entry.filename == path {
                if let Some(client) = self.client_for_id(entry.client_id) {
                    return Some(client);
                }
            }
        }
        for entry in &self.panels.recent {
            if entry.filename == path {
                if let Some(client) = self.client_for_id(entry.client_id) {
                    return Some(client);
                }
            }
        }
        if self
            .view
            .file
            .as_deref()
            .is_some_and(|file| Self::same_path(file, &path.to_string_lossy()))
        {
            return self.current_client.clone();
        }
        None
    }

    /// The Files-tab rows: the current job first, then queue and recent files.
    pub fn file_rows(&self) -> Vec<FileRow> {
        let mut rows: Vec<FileRow> = Vec::new();
        let mut seen: Vec<PathBuf> = Vec::new();

        if let Some(path) = self.view.file.as_ref().map(PathBuf::from) {
            let current = self.view.state_label().to_ascii_lowercase();
            let client = self.client_for_path(&path);
            rows.push(FileRow {
                name: file_name(&path),
                path: path.clone(),
                position: self.view.position_label(),
                status: current,
                current: true,
                client,
            });
            seen.push(path);
        }

        for entry in &self.panels.queue {
            if seen.contains(&entry.filename) {
                continue;
            }
            let status = entry
                .status
                .map(|status| status.label())
                .unwrap_or_else(|| "queued".to_string());
            rows.push(FileRow {
                name: file_name(&entry.filename),
                path: entry.filename.clone(),
                position: "--:--.---".to_string(),
                status,
                client: self.client_for_id(entry.client_id),
                current: false,
            });
            seen.push(entry.filename.clone());
        }

        for entry in &self.panels.recent {
            if seen.contains(&entry.filename) {
                continue;
            }
            rows.push(FileRow {
                name: file_name(&entry.filename),
                path: entry.filename.clone(),
                position: entry.position.clone(),
                status: "recent".to_string(),
                client: self.client_for_id(entry.client_id),
                current: false,
            });
            seen.push(entry.filename.clone());
        }

        rows.retain(|row| {
            self.matches_filter(&row.name)
                || self.matches_filter(&row.position)
                || self.matches_filter(&row.status)
        });
        rows
    }

    /// The Files-tab selection.
    pub fn selected_file(&self) -> Option<FileRow> {
        let rows = self.file_rows();
        rows.get(self.files_selected).cloned()
    }

    pub fn move_file_selection(&mut self, delta: isize) {
        let len = self.file_rows().len();
        self.files_selected = step_selection(self.files_selected, len, delta);
        self.dirty = true;
    }

    pub fn file_top(&mut self) {
        self.files_selected = 0;
        self.dirty = true;
    }

    pub fn file_bottom(&mut self) {
        self.files_selected = self.file_rows().len().saturating_sub(1);
        self.dirty = true;
    }

    /// The queue/log/recent rows, clamped after data changes.
    pub fn normalize_file_selection(&mut self) {
        self.files_selected = clamp_selection(self.files_selected, self.file_rows().len());
        self.settings_selected = clamp_selection(self.settings_selected, self.settings().len());
    }

    /// Set the search filter and reset both selections to the first row.
    pub fn set_search_filter(&mut self, filter: Option<String>) {
        self.search_filter = filter.filter(|text| !text.trim().is_empty());
        self.panels.queue_selected = 0;
        self.panels.recent_selected = 0;
        self.normalize_selections();
        match &self.search_filter {
            Some(filter) => self.push_message(format!("filter: {filter}")),
            None => self.push_message("filter: off".to_string()),
        }
    }

    fn matches_filter(&self, text: &str) -> bool {
        match &self.search_filter {
            Some(filter) => text.to_lowercase().contains(&filter.trim().to_lowercase()),
            None => true,
        }
    }

    fn normalize_selections(&mut self) {
        self.panels.queue_selected =
            clamp_selection(self.panels.queue_selected, self.queue_indices().len());
        self.panels.recent_selected =
            clamp_selection(self.panels.recent_selected, self.recent_indices().len());
        self.panels.silences_selected =
            clamp_selection(self.panels.silences_selected, self.panels.silences.len());
        self.normalize_file_selection();
    }

    // ------------------------------------------------------------------
    // Command and search input
    // ------------------------------------------------------------------

    /// Edit the command line. The caller executes a submitted line.
    pub fn edit_command(&mut self, key: Key) -> InputEdit {
        let outcome = self.command.edit(key);
        match outcome {
            InputEdit::Edited => {
                self.completion_index = None;
                self.refresh_command_suggestions();
            }
            InputEdit::Complete => self.complete_command(),
            InputEdit::Submit | InputEdit::Cancel => {}
        }
        self.dirty = true;
        outcome
    }

    /// The text of the command being edited.
    pub fn command_text(&self) -> &str {
        self.command.text()
    }

    /// Record a submitted command in history and leave command mode.
    pub fn finish_command(&mut self, submitted: &str) {
        self.command.remember(submitted);
        self.leave_input_mode();
    }

    /// Edit the search prompt.
    pub fn edit_search(&mut self, key: Key) -> InputEdit {
        let outcome = self.search.edit(key);
        self.dirty = true;
        outcome
    }

    /// Apply the submitted search text and leave search mode.
    pub fn finish_search(&mut self) {
        let filter = self.search.text().trim().to_string();
        self.set_search_filter((!filter.is_empty()).then_some(filter));
        self.leave_input_mode();
    }

    /// Abandon the search prompt without changing the filter.
    pub fn cancel_search(&mut self) {
        self.leave_input_mode();
    }

    /// Leave command or search mode and return to normal bindings.
    pub fn leave_input_mode(&mut self) {
        self.command_suggestions.clear();
        self.completion_index = None;
        self.palette_normal = false;
        self.keys.set_mode(Mode::Normal);
        self.view.mode = Mode::Normal;
        self.dirty = true;
    }

    fn begin_command(&mut self) {
        self.command.begin("");
        self.completion_index = None;
        self.palette_normal = false;
        self.refresh_command_suggestions();
    }

    /// Move the highlighted command-palette suggestion by `delta` rows.
    pub fn palette_move(&mut self, delta: isize) {
        if self.command_suggestions.is_empty() {
            return;
        }
        let len = self.command_suggestions.len();
        // The renderer highlights row 0 when nothing is selected yet.
        let base = self.completion_index.unwrap_or(0) as isize;
        let index = (base + delta).clamp(0, len as isize - 1) as usize;
        self.completion_index = Some(index);
        self.dirty = true;
    }

    /// Enter in the palette: accept the highlighted suggestion when the
    /// typed token is only a prefix of it, otherwise return the line to
    /// submit. Returns `Some(line)` to submit, or `None` when the line was
    /// completed in place and the palette should stay open (so e.g.
    /// `uti<enter>` becomes `util` instead of `unknown command "uti"`).
    pub fn palette_enter(&mut self) -> Option<String> {
        self.refresh_command_suggestions();
        if self.command_suggestions.is_empty() {
            return Some(self.command_text().to_string());
        }
        let (start, end) = super::input::token_range(self.command_text(), self.command.cursor());
        let token = self.command_text()[start..end].to_string();
        let before = self.command_text()[..start].trim_end().to_string();
        if token.is_empty() && before.is_empty() {
            return Some(self.command_text().to_string());
        }
        // An exact token (or any exact suggestion) submits as typed.
        if self
            .command_suggestions
            .iter()
            .any(|suggestion| suggestion.value == token)
        {
            return Some(self.command_text().to_string());
        }
        let index = self
            .completion_index
            .unwrap_or(0)
            .min(self.command_suggestions.len() - 1);
        self.apply_palette(index);
        None
    }

    fn begin_search(&mut self) {
        let prefill = self.search_filter.clone().unwrap_or_default();
        self.search.begin(&prefill);
        self.completion_index = None;
    }

    fn refresh_command_suggestions(&mut self) {
        self.command_suggestions = command::suggestions(self.command.text(), self.command.cursor());
    }

    fn complete_command(&mut self) {
        if self.command_suggestions.is_empty() {
            self.refresh_command_suggestions();
        }
        if self.command_suggestions.is_empty() {
            return;
        }
        let index = match self.completion_index {
            Some(index) if index + 1 < self.command_suggestions.len() => index + 1,
            _ => 0,
        };
        self.completion_index = Some(index);
        let value = self.command_suggestions[index].value.clone();
        command::apply(&mut self.command, &value);
        self.refresh_command_suggestions();
        // After entering a directory, start again at the first child rather
        // than continuing at the second candidate.
        if value.ends_with('/') {
            self.completion_index = None;
        }
    }

    // ------------------------------------------------------------------
    // File browser
    // ------------------------------------------------------------------

    /// Set the browser's fallback start directory (see `start_dir`).
    pub fn set_start_dir(&mut self, start_dir: Option<PathBuf>) {
        self.start_dir = start_dir.filter(|dir| dir.is_dir());
    }

    /// Open the browser at a path, the current file's directory, the
    /// configured start directory, the working directory, or home.
    pub fn open_browser(&mut self, path: Option<PathBuf>) {
        self.browser = Some(match path {
            Some(path) if path.is_file() => FileBrowser::new(
                path.parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| PathBuf::from(".")),
            ),
            Some(path) => FileBrowser::new(path),
            None => FileBrowser::for_current_file_starting_at(
                self.view.file.as_deref().map(Path::new),
                self.start_dir.as_deref(),
            ),
        });
        self.dirty = true;
    }

    /// Close the browser without opening a file.
    pub fn close_browser(&mut self) {
        self.browser = None;
        self.dirty = true;
    }

    /// Move the browser selection.
    pub fn browser_move(&mut self, delta: isize) {
        if let Some(browser) = self.browser.as_mut() {
            browser.move_by(delta);
            self.dirty = true;
        }
    }

    /// Select the first or last browser entry.
    pub fn browser_edge(&mut self, bottom: bool) {
        if let Some(browser) = self.browser.as_mut() {
            if bottom {
                browser.bottom();
            } else {
                browser.top();
            }
            self.dirty = true;
        }
    }

    /// Move the browser to its parent directory.
    pub fn browser_parent(&mut self) {
        if let Some(browser) = self.browser.as_mut() {
            browser.parent();
            self.dirty = true;
        }
    }

    /// Toggle dotfiles in the browser.
    pub fn browser_toggle_hidden(&mut self) {
        if let Some(browser) = self.browser.as_mut() {
            browser.toggle_hidden();
            self.dirty = true;
        }
    }

    /// Activate the browser selection, returning a file when one was chosen.
    pub fn browser_activate(&mut self) -> Option<PathBuf> {
        let activation = self.browser.as_mut().and_then(FileBrowser::activate);
        self.dirty = true;
        match activation {
            Some(BrowserActivation::Selected(path)) => {
                self.browser = None;
                Some(path)
            }
            Some(BrowserActivation::Navigated) | None => None,
        }
    }

    // ------------------------------------------------------------------
    // Help and mouse
    // ------------------------------------------------------------------

    /// Show or hide the help overlay.
    pub fn toggle_help(&mut self) {
        self.help = match self.help {
            Some(_) => None,
            None => Some(HelpOverlay::default()),
        };
        self.dirty = true;
    }

    /// Whether the help search input is being edited.
    pub fn help_searching(&self) -> bool {
        self.help.as_ref().is_some_and(|help| help.searching)
    }

    /// The current help search query (empty when unfiltered).
    pub fn help_search_query(&self) -> &str {
        self.help
            .as_ref()
            .map(|help| help.search.text())
            .unwrap_or_default()
    }

    /// Open the help search input (`/` or Ctrl+F), keeping any query so it
    /// can be edited in place.
    pub fn open_help_search(&mut self) {
        if let Some(help) = self.help.as_mut() {
            let query = help.search.text().to_string();
            help.search.begin(&query);
            help.searching = true;
            help.scroll = 0;
            self.dirty = true;
        }
    }

    /// Feed one key to the help search input. Enter keeps the filter and
    /// returns to scrolling; Esc cancels and clears the filter.
    pub fn edit_help_search(&mut self, key: Key) -> InputEdit {
        let outcome = match self.help.as_mut() {
            Some(help) => {
                let outcome = help.search.edit(key);
                match outcome {
                    InputEdit::Cancel => {
                        help.search.begin("");
                        help.searching = false;
                        help.scroll = 0;
                    }
                    InputEdit::Submit => {
                        help.searching = false;
                        help.scroll = 0;
                    }
                    InputEdit::Edited | InputEdit::Complete => {
                        help.scroll = 0;
                    }
                }
                outcome
            }
            None => InputEdit::Edited,
        };
        self.dirty = true;
        outcome
    }

    /// Clear the help search filter, staying in the overlay. Returns true
    /// when a filter was active (so Esc clears before it closes help).
    pub fn clear_help_search(&mut self) -> bool {
        match self.help.as_mut() {
            Some(help) if help.searching || !help.search.text().is_empty() => {
                help.search.begin("");
                help.searching = false;
                help.scroll = 0;
                self.dirty = true;
                true
            }
            _ => false,
        }
    }

    /// Scroll the help overlay.
    pub fn scroll_help(&mut self, delta: isize) {
        let maximum = self.help_max_scroll() as isize;
        if let Some(help) = self.help.as_mut() {
            let offset = help.scroll as isize + delta;
            help.scroll = offset.clamp(0, maximum) as usize;
            self.dirty = true;
        }
    }

    /// Jump to the first or last page of the help content.
    pub fn help_edge(&mut self, bottom: bool) {
        let offset = if bottom { self.help_max_scroll() } else { 0 };
        if let Some(help) = self.help.as_mut() {
            help.scroll = offset;
            self.dirty = true;
        }
    }

    /// The last line of help can be scrolled to the top; the renderer
    /// truncates whatever follows.
    fn help_max_scroll(&self) -> usize {
        super::ui::help_line_count(self).saturating_sub(1)
    }

    /// Ask the event loop to change mouse capture.
    pub fn request_mouse(&mut self, enabled: Option<bool>) {
        let enabled = enabled.unwrap_or(!self.mouse_enabled);
        self.pending_mouse = Some(enabled);
        self.dirty = true;
    }

    /// Record the capture state the terminal now has.
    pub fn set_mouse_state(&mut self, enabled: bool) {
        self.mouse_enabled = enabled;
        self.push_message(format!(
            "mouse capture: {}",
            if enabled {
                "on"
            } else {
                "off (text selection works)"
            }
        ));
    }

    /// Replace the silences table for the loaded file, keeping the cursor
    /// valid. Used by the `silences` list, detection completion and the
    /// automatic refresh when a file opens.
    fn set_silences(&mut self, silences: Vec<Silence>) {
        self.panels.silences = silences;
        self.panels.silences_selected =
            clamp_selection(self.panels.silences_selected, self.panels.silences.len());
    }

    /// The selected silence table row, if any.
    pub fn selected_silence(&self) -> Option<Silence> {
        self.panels
            .silences
            .get(self.panels.silences_selected)
            .copied()
    }

    /// The silence-jump indicator label, matching the engine flag.
    pub fn silence_jump_label(&self) -> &'static str {
        if self.view.silence_jump {
            "Silence: On"
        } else {
            "Silence: Off"
        }
    }

    // ------------------------------------------------------------------
    // Stamps overlay and creation form
    // ------------------------------------------------------------------

    /// Open the stamps form for one kind, cloned from the resolved style
    /// (never a blank form; the generated default when the engine has not
    /// answered yet).
    pub fn open_stamps(&mut self, kind: StampKind) {
        let clients = self
            .style_views
            .get(&kind)
            .map(|view| {
                view.clients
                    .iter()
                    .map(|c| (c.client_id, c.name.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let resolution = self
            .style_views
            .get(&kind)
            .map(|view| view.resolution.clone());
        let resolution = match resolution {
            Some(resolution) => resolution,
            None => crate::style::generated_default(kind.style_type(), Vec::new()),
        };
        self.stamps = Some(StampsOverlay::new(kind));
        self.stamp_form = Some(StampForm::from_resolution(kind, &resolution, clients));
        self.dirty = true;
    }

    /// Close the stamps form (and abandon any open form with it).
    pub fn close_stamps(&mut self) {
        self.stamps = None;
        self.stamp_form = None;
        self.dirty = true;
    }

    /// Open `:clients` with the fresh list plus the add/rename form.
    pub fn open_clients(&mut self) {
        self.clients_overlay = Some(ClientsOverlay::new());
        self.client_form = Some(ClientForm::new(self.clients.clone()));
        self.dirty = true;
    }

    /// Close `:clients`, abandoning any open form, edit and confirmation.
    pub fn close_clients(&mut self) {
        self.clients_overlay = None;
        self.client_form = None;
        self.pending_client_select = None;
        self.dirty = true;
    }

    /// The view for the overlay's current kind, when the engine has sent it.
    pub fn current_style_view(&self) -> Option<&StyleView> {
        self.stamps
            .as_ref()
            .and_then(|overlay| self.style_views.get(&overlay.kind))
    }

    /// The resolved style for a kind, when cached.
    pub fn cached_resolution(&self, kind: StampKind) -> Option<&StyleResolution> {
        self.style_views.get(&kind).map(|view| &view.resolution)
    }

    fn push_message(&mut self, message: String) {
        if self.panels.log_offset > 0 {
            self.panels.log_offset = self.panels.log_offset.saturating_add(1);
        }
        self.view.messages.push(message);
        if self.view.messages.len() > MESSAGE_LIMIT {
            self.view.messages.drain(0..MESSAGE_LIMIT / 2);
        }
    }
}

fn clamp_selection(selected: usize, len: usize) -> usize {
    if len == 0 {
        0
    } else {
        selected.min(len - 1)
    }
}

fn step_selection(selected: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    (selected as isize + delta).clamp(0, len as isize - 1) as usize
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string())
}
