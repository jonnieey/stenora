//! The screen's state, independent of the terminal.
//!
//! `TransportView` holds what the engine reports; `PanelsView` and the overlay
//! state hold what the interface itself owns. The renderer reads only these
//! values and the event loop is the only writer, which keeps snapshot tests
//! free of a terminal.

use std::path::{Path, PathBuf};

use crate::action::ActionDefaults;
use crate::config::LayoutConfig;
use crate::domain::{QueueEntry, RecentEntry};
use crate::engine::{Event, PlaybackState, QueueOrder, Status};
use crate::keymap::{Key, KeyResult, KeySession, Keymap, Mode};
use crate::time::Millis;

use super::browser::{BrowserActivation, FileBrowser};
use super::command::{self, Suggestion};
use super::input::{InputEdit, TextInput};
use super::ui::Theme;

/// How many recent messages the view retains.
const MESSAGE_LIMIT: usize = 200;

/// The three focusable panes, in cycle order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Queue,
    Recent,
    Log,
}

impl Pane {
    pub fn label(self) -> &'static str {
        match self {
            Self::Queue => "queue",
            Self::Recent => "recent",
            Self::Log => "log",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Queue => Self::Recent,
            Self::Recent => Self::Log,
            Self::Log => Self::Queue,
        }
    }

    pub fn previous(self) -> Self {
        match self {
            Self::Queue => Self::Log,
            Self::Recent => Self::Queue,
            Self::Log => Self::Recent,
        }
    }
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
            focus: Pane::Queue,
            log_offset: 0,
        }
    }
}

impl Default for PanelsView {
    fn default() -> Self {
        Self::new()
    }
}

/// Help-overlay scroll state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HelpOverlay {
    pub scroll: usize,
}

/// The application state the event loop owns.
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
    pub mouse_enabled: bool,
    /// A requested capture change the event loop must apply to the terminal.
    pub pending_mouse: Option<bool>,
    pub defaults: ActionDefaults,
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
            mouse_enabled,
            pending_mouse: None,
            defaults: ActionDefaults::default(),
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

    /// Focus the next pane.
    pub fn focus_next(&mut self) {
        self.panels.focus = self.panels.focus.next();
        self.push_message(format!("focus: {}", self.panels.focus.label()));
    }

    /// Focus the previous pane.
    pub fn focus_previous(&mut self) {
        self.panels.focus = self.panels.focus.previous();
        self.push_message(format!("focus: {}", self.panels.focus.label()));
    }

    /// Focus one pane explicitly.
    pub fn focus(&mut self, pane: Pane) {
        self.panels.focus = pane;
        self.push_message(format!("focus: {}", pane.label()));
    }

    /// Focus a pane without adding a log entry, for pointer gestures where
    /// the gesture itself is the message.
    pub fn focus_quietly(&mut self, pane: Pane) {
        if self.panels.focus != pane {
            self.panels.focus = pane;
        }
        self.dirty = true;
    }

    /// Move the focused list selection or log scroll position.
    pub fn move_selection(&mut self, delta: isize) {
        match self.panels.focus {
            Pane::Queue => {
                self.panels.queue_selected = step_selection(
                    self.panels.queue_selected,
                    self.queue_indices().len(),
                    delta,
                )
            }
            Pane::Recent => {
                self.panels.recent_selected = step_selection(
                    self.panels.recent_selected,
                    self.recent_indices().len(),
                    delta,
                )
            }
            Pane::Log => self.scroll_log(delta),
        }
        self.dirty = true;
    }

    /// Select the first row, or the top of the log.
    pub fn selection_top(&mut self) {
        match self.panels.focus {
            Pane::Queue => self.panels.queue_selected = 0,
            Pane::Recent => self.panels.recent_selected = 0,
            Pane::Log => {
                self.panels.log_offset = self.view.messages.len().saturating_sub(1);
            }
        }
        self.dirty = true;
    }

    /// Select the last row, or the bottom of the log.
    pub fn selection_bottom(&mut self) {
        match self.panels.focus {
            Pane::Queue => {
                self.panels.queue_selected = self.queue_indices().len().saturating_sub(1)
            }
            Pane::Recent => {
                self.panels.recent_selected = self.recent_indices().len().saturating_sub(1)
            }
            Pane::Log => self.panels.log_offset = 0,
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
        self.keys.set_mode(Mode::Normal);
        self.view.mode = Mode::Normal;
        self.dirty = true;
    }

    fn begin_command(&mut self) {
        self.command.begin("");
        self.completion_index = None;
        self.refresh_command_suggestions();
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

    /// Open the browser at a path, the current file's directory, or home.
    pub fn open_browser(&mut self, path: Option<PathBuf>) {
        self.browser = Some(match path {
            Some(path) if path.is_file() => FileBrowser::new(
                path.parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| PathBuf::from(".")),
            ),
            Some(path) => FileBrowser::new(path),
            None => FileBrowser::for_current_file(self.view.file.as_deref().map(Path::new)),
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
