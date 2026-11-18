//! The keyboard-first terminal interface.
//!
//! The deck is always visible; the tabs, panes and overlays render on top.
//! Every pointer action has a keyboard equivalent, and mouse capture can be
//! turned off at runtime so the terminal keeps its own text selection.

mod app;
mod browser;
mod clients;
mod command;
mod input;
mod stamps;
mod state;
#[cfg(test)]
mod tests;
mod theme;
mod ui;

pub use clients::{ClientForm, ClientsOverlay};
pub use stamps::{StampForm, StampsOverlay};

use std::io::{self, Stdout};
use std::panic;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crossterm::cursor::{Hide, Show};
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event as TerminalEvent, KeyEvent, KeyEventKind,
    MouseButton, MouseEvent, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;

use crate::action::{Action, ActionDefaults};
use crate::clock::Clock;
use crate::config::LayoutConfig;
use crate::domain::JobStore;
use crate::duration::parse_position;
use crate::engine::{Command, Engine, EngineError};
use crate::keymap::{self, Key, KeyAction, KeyKind, KeyResult, Keymap, Mode, ScreenAction};
use crate::player::Player;
use crate::proto::Protocol;
use crate::time::Millis;

pub use app::{App, Pane, PanelsView, TransportView};
pub use browser::FileBrowser;
pub use command::UiCommand;
pub use state::{GlobalTab, PaneId, UtilTab};
pub use theme::Theme;

/// How often the screen asks the engine for new playback observations.
const TICK: Duration = Duration::from_millis(50);

/// The number of rows a wheel notch or pane page moves.
const PAGE_ROWS: usize = 8;

/// The settings the screen inherits from configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct TuiOptions {
    pub theme: Theme,
    pub layout: LayoutConfig,
    pub keymap: Keymap,
    pub defaults: ActionDefaults,
    /// Non-fatal problems to show in the status area and log pane once the
    /// screen starts (for example rejected key bindings).
    pub notices: Vec<String>,
    /// Browser start directory (the Writer document's folder when launched
    /// via LibreOffice's `StStart` macro).
    pub start_dir: Option<PathBuf>,
}

/// Run the terminal interface until the user quits.
///
/// The terminal is restored on every exit path, including a panic, and the
/// engine's accumulated job statistics are written before returning.
pub fn run<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    mut protocol: Option<&mut Protocol>,
    file: Option<PathBuf>,
    options: TuiOptions,
) -> Result<(), TuiError> {
    let mut app = App::with_keymap(
        options.theme,
        options.layout,
        protocol.is_some(),
        options.keymap.clone(),
    );
    app.set_defaults(options.defaults);
    app.notifier = std::sync::Arc::new(crate::notify::SystemNotifier);
    app.set_start_dir(options.start_dir.clone());
    for notice in &options.notices {
        app.report(notice.clone());
    }

    if let Some(path) = file {
        open_file(engine, &mut app, path)?;
    }
    if let Some(protocol) = protocol.as_deref_mut() {
        protocol.on_file_opened(engine);
    }
    // Clients are fetched up-front so the `#id Name` row chips render
    // before `:stamps` or `:clients` has been opened.
    for command in [
        Command::Status,
        Command::Action(Action::QueueList),
        Command::Recent,
        Command::Clients,
    ] {
        match engine.handle(command) {
            Ok(events) => app.apply_events(&events),
            Err(error) => app.report_error(error.to_string()),
        }
    }

    install_panic_hook();
    let mut terminal = TerminalGuard::start(app.mouse_enabled)?;
    let outcome = event_loop(&mut terminal, engine, &mut protocol, &mut app);
    // Releasing mouse capture belongs to the guard, but an early error path
    // still has to restore it before leaving raw mode.
    let closed = engine.handle(Command::Close).map_err(TuiError::from);
    let restored = terminal.restore();

    outcome?;
    restored?;
    closed?;
    Ok(())
}

fn event_loop<P: Player, S: JobStore, C: Clock>(
    terminal: &mut TerminalGuard,
    engine: &mut Engine<P, S, C>,
    protocol: &mut Option<&mut Protocol>,
    app: &mut App,
) -> Result<(), TuiError> {
    let mut peak_worker = crate::peaks::PeakWorker::new();
    loop {
        ensure_peaks_job(&mut peak_worker, app);
        drain_peak_results(&mut peak_worker, engine, app)?;

        if let Some(protocol) = protocol.as_deref_mut() {
            let events = protocol.poll(engine);
            app.apply_events(&events);
            app.note_extension_request(protocol.last_request());
        }

        let polled = engine.handle(Command::Poll)?;
        app.apply_events(&polled);
        if let Some(action) = engine.last_action() {
            app.note_action(action.name());
        }

        if app.quit {
            break;
        }
        apply_pending_mouse(terminal, app)?;
        redraw_if_dirty(terminal, app)?;

        if event::poll(TICK)? {
            match event::read()? {
                TerminalEvent::Key(key) if key.kind == KeyEventKind::Press => {
                    handle_input(engine, app, key)?;
                    // A queue step or browser choice may have opened a file.
                    if let Some(protocol) = protocol.as_deref_mut() {
                        protocol.on_file_opened(engine);
                    }
                }
                // ratatui re-queries the terminal size on every draw; marking
                // the view dirty is enough to reflow without a stale frame.
                TerminalEvent::Resize(_, _) => app.dirty = true,
                TerminalEvent::Mouse(mouse) if app.mouse_enabled => {
                    handle_mouse(engine, app, mouse)?;
                }
                _ => {}
            }
        }
        apply_pending_mouse(terminal, app)?;
        redraw_if_dirty(terminal, app)?;
    }
    Ok(())
}

/// Start a peaks job for the current file when none is running and no cached
/// peaks are already shown. Runs regardless of the waveform toggle so peaks
/// are ready when the user turns it on.
fn ensure_peaks_job(worker: &mut crate::peaks::PeakWorker, app: &App) {
    let Some(file) = app.view.file.as_deref() else {
        return;
    };
    if app.view.peaks_file.as_deref() == Some(file) {
        return;
    }
    if worker.failed(file) {
        return;
    }
    if worker.current_path() == Some(file) {
        return;
    }
    worker.start(PathBuf::from(file), app.view.duration_ms);
}

/// Persist finished jobs and log one notice for a failure. Failures are never
/// cached and never stall or crash the session; stale results are cached by
/// the engine but not displayed.
fn drain_peak_results<P: Player, S: JobStore, C: Clock>(
    worker: &mut crate::peaks::PeakWorker,
    engine: &mut Engine<P, S, C>,
    app: &mut App,
) -> Result<(), TuiError> {
    for result in worker.poll() {
        match result {
            crate::peaks::PeakResult::Ready {
                path,
                fingerprint,
                peaks,
            } => {
                match engine.handle(Command::StorePeaks {
                    path: PathBuf::from(&path),
                    fingerprint,
                    peaks,
                }) {
                    Ok(events) => app.apply_events(&events),
                    Err(error) => app.report_error(error.to_string()),
                }
            }
            crate::peaks::PeakResult::Failed { path, message } => {
                worker.mark_failed(&path);
                if app.view.file.as_deref() == Some(path.as_str()) {
                    app.report(format!("waveform peaks unavailable: {message}"));
                }
            }
        }
    }
    Ok(())
}

fn redraw_if_dirty(terminal: &mut TerminalGuard, app: &mut App) -> Result<(), TuiError> {
    if app.dirty {
        terminal.terminal.autoresize()?;
        terminal.terminal.draw(|frame| ui::draw(frame, app))?;
        app.dirty = false;
    }
    Ok(())
}

fn apply_pending_mouse(terminal: &mut TerminalGuard, app: &mut App) -> Result<(), TuiError> {
    if let Some(enabled) = app.pending_mouse.take() {
        terminal.set_mouse(enabled)?;
        app.set_mouse_state(enabled);
    }
    Ok(())
}

fn handle_input<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
    event: KeyEvent,
) -> Result<(), TuiError> {
    let Some(key) = Key::from_event(event) else {
        return Ok(());
    };

    // Text entry modes consume ordinary characters, but Ctrl+C always quits.
    if key.ctrl && key.kind == KeyKind::Char('c') {
        app.quit = true;
        return Ok(());
    }

    if app.help.is_some() {
        handle_help_key(app, key);
        return Ok(());
    }
    if app.stamp_form.is_some() || app.stamps.is_some() {
        handle_stamp_form_key(engine, app, key)?;
        return Ok(());
    }
    if app.client_form.is_some() || app.clients_overlay.is_some() {
        handle_client_form_key(engine, app, key)?;
        return Ok(());
    }
    if app.browser.is_some() {
        handle_browser_key(engine, app, key)?;
        return Ok(());
    }

    match app.view.mode {
        Mode::Command => handle_command_key(engine, app, key),
        Mode::Search => {
            handle_search_key(app, key);
            Ok(())
        }
        _ => handle_key(engine, app, key),
    }
}

fn handle_key<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
    key: Key,
) -> Result<(), TuiError> {
    let outcome = app.press_key(key);
    match outcome {
        KeyResult::Pending | KeyResult::Cancelled => {}
        KeyResult::Unbound { sequence } => {
            // In insert mode an unbound character is ordinary text; there is
            // no text field yet, so it stays silent. In normal mode an
            // unknown sequence is worth reporting.
            if app.view.mode == Mode::Normal {
                app.report(format!("unbound key sequence: {sequence}"));
            }
        }
        KeyResult::Resolved { action, count } => dispatch_key_action(engine, app, action, count)?,
    }
    Ok(())
}

fn dispatch_key_action<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
    action: KeyAction,
    count: u32,
) -> Result<(), TuiError> {
    match action {
        KeyAction::Quit => app.quit = true,
        KeyAction::Mode(_) => {
            // `press_key` already moved the session and the visible mode.
        }
        KeyAction::Timestamp(kind) => {
            let label = format!("timestamp-{}", kind.as_str());
            app.note_action(&label);
            // The extension owns insertion; a keyboard timestamp shows the
            // current position so the user can confirm what Writer will add.
            app.report(format!("{label} at {}", app.view.position_label()));
        }
        KeyAction::Playback(action) => {
            for action in keymap::repeat_action(action, count) {
                dispatch_action(engine, app, action)?;
            }
        }
        KeyAction::Screen(action) => dispatch_screen_action(engine, app, action, count)?,
    }
    Ok(())
}

fn dispatch_screen_action<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
    action: ScreenAction,
    count: u32,
) -> Result<(), TuiError> {
    let count = count.max(1) as usize;
    match action {
        ScreenAction::FocusNext => {
            for _ in 0..count {
                app.focus_next();
            }
        }
        ScreenAction::FocusPrevious => {
            for _ in 0..count {
                app.focus_previous();
            }
        }
        ScreenAction::Up => app.nav(-(count as isize)),
        ScreenAction::Down => app.nav(count as isize),
        ScreenAction::Top => app.nav_edge(false),
        ScreenAction::Bottom => app.nav_edge(true),
        ScreenAction::Activate => activate_pane(engine, app)?,
        ScreenAction::Remove => remove_selected(engine, app)?,
        ScreenAction::Browse => app.open_browser(None),
        ScreenAction::Help => app.toggle_help(),
        ScreenAction::ScrollUp => app.scroll_log(count as isize),
        ScreenAction::ScrollDown => app.scroll_log(-(count as isize)),
        // Ctrl+D / Ctrl+U half-page, like lexi-tui's nav(±10).
        ScreenAction::PageUp => app.nav(-(count as isize) * 10),
        ScreenAction::PageDown => app.nav(count as isize * 10),
        ScreenAction::Refresh => {
            refresh_lists(engine, app, true)?;
            app.report("panels refreshed".to_string());
        }
        ScreenAction::ToggleMouse => app.request_mouse(None),
        // ── reference layout ──────────────────────────────────────────
        ScreenAction::Global(tab) => app.set_global(tab),
        ScreenAction::TabNext => app.cycle_global(true),
        ScreenAction::TabPrevious => app.cycle_global(false),
        ScreenAction::UtilNext => app.sub_tab(true),
        ScreenAction::UtilPrevious => app.sub_tab(false),
        ScreenAction::TogglePane(pane) => app.toggle_pane_visible(pane),
        ScreenAction::CollapsePane => app.toggle_pane_collapse(app.panels.focus),
        ScreenAction::ShowAllPanes => app.show_all_panes(),
        ScreenAction::Minimal => app.toggle_minimal(),
        ScreenAction::Palette => app.open_palette(),
        ScreenAction::CycleEq => cycle_eq(engine, app)?,
        ScreenAction::AssignClient => assign_selected_client(engine, app)?,
    }
    Ok(())
}

fn dispatch_action<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
    action: Action,
) -> Result<(), TuiError> {
    app.note_action(action.name());
    match engine.handle(Command::Action(action)) {
        Ok(events) => {
            let opened_file = events
                .iter()
                .any(|event| matches!(event, crate::engine::Event::File { .. }));
            app.apply_events(&events);
            // Recent entries change when a job opens or finalises; asking for
            // the list is cheap and keeps the pane current.
            app.apply_events(&engine.handle(Command::Recent)?);
            // A queue step may have opened a new file: its registered
            // silences belong to that file, so refresh the table.
            if opened_file {
                refresh_silences(engine, app);
            }
        }
        // Recoverable: a failing action (including a player failure) must
        // not close the app; report it and keep the session alive.
        Err(error) => app.report_error(error.to_string()),
    }
    Ok(())
}

/// Populate the silences table for the loaded file without spamming the log:
/// only `Silences` events are applied, so an empty set stays empty and no
/// "no silences" notice is shown on every open.
fn refresh_silences<P: Player, S: JobStore, C: Clock>(engine: &mut Engine<P, S, C>, app: &mut App) {
    if app.view.file.is_none() {
        return;
    }
    if let Ok(events) = engine.handle(Command::Action(Action::ListSilences)) {
        let list: Vec<crate::engine::Event> = events
            .into_iter()
            .filter(|event| matches!(event, crate::engine::Event::Silences { .. }))
            .collect();
        app.apply_events(&list);
    }
}

fn open_file<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
    path: PathBuf,
) -> Result<(), TuiError> {
    match engine.handle(Command::Open(path)) {
        Ok(events) => {
            app.apply_events(&events);
            refresh_lists(engine, app, true)?;
            refresh_silences(engine, app);
        }
        // Recoverable: mpv refusing the file (for example a .txt) must not
        // close the app; report it and keep the session alive.
        Err(error) => app.report_error(error.to_string()),
    }
    Ok(())
}

/// Resume the client recorded with a recent entry.
///
/// The recent row was stamped at play time; it wins over the current
/// `Stenora` assignment. A NULL/unassigned entry resumes unassigned, and a
/// recorded id that no longer exists also resumes unassigned (the row is
/// left as-is). Styles then resolve with the restored client.
fn resume_client_from_recent<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
    path: &Path,
    recorded: i64,
) -> Result<(), TuiError> {
    // Refresh the client list so the dangling check is current.
    if let Ok(events) = engine.handle(Command::Clients) {
        app.apply_events(&events);
    }
    let exists = recorded != 0
        && app
            .clients
            .iter()
            .any(|client| client.client_id == recorded);
    let current = engine
        .current_job_settings()
        .map(|settings| settings.client_id)
        .unwrap_or(0);
    if exists {
        if current != recorded {
            match engine.handle(Command::AssignClient {
                client: recorded.to_string(),
                files: vec![path.to_path_buf()],
            }) {
                Ok(events) => app.apply_events(&events),
                Err(error) => app.report_error(error.to_string()),
            }
        }
    } else if current != 0 {
        match engine.handle(Command::UnassignJobs {
            files: vec![path.to_path_buf()],
        }) {
            Ok(events) => app.apply_events(&events),
            Err(error) => app.report_error(error.to_string()),
        }
    }
    refresh_lists(engine, app, true)?;
    Ok(())
}

fn refresh_lists<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
    queue_too: bool,
) -> Result<(), TuiError> {
    if queue_too {
        match engine.handle(Command::Action(Action::QueueList)) {
            Ok(events) => app.apply_events(&events),
            Err(error) => app.report_error(error.to_string()),
        }
    }
    match engine.handle(Command::Recent) {
        Ok(events) => app.apply_events(&events),
        Err(error) => app.report_error(error.to_string()),
    }
    Ok(())
}

fn activate_pane<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
) -> Result<(), TuiError> {
    match app.global {
        GlobalTab::Files => {
            if let Some(row) = app.selected_file() {
                open_file(engine, app, row.path)?;
            } else {
                app.report("the file list is empty".to_string());
            }
            return Ok(());
        }
        GlobalTab::Settings => {
            app.toggle_setting(app.settings_selected);
            return Ok(());
        }
        GlobalTab::About => return Ok(()),
        GlobalTab::Transcription => {}
    }

    match app.panels.focus {
        Pane::Status => match app.util {
            UtilTab::Queue => {
                if let Some(path) = app.selected_queue_path() {
                    open_file(engine, app, path)?;
                } else {
                    app.report("the queue has no selected entry".to_string());
                }
            }
            UtilTab::Silences => {
                if let Some(silence) = app.selected_silence() {
                    let index = app.panels.silences_selected + 1;
                    dispatch_action(engine, app, Action::JumpToSilence { index })?;
                    app.report(format!("silence {} at {}", index, silence.start_text()));
                } else {
                    app.report("the silences list is empty".to_string());
                }
            }
            UtilTab::Log => app.report("the log has no row to open".to_string()),
            UtilTab::Status => {}
        },
        Pane::Recent => {
            if let Some(entry) = app.selected_recent().cloned() {
                let resume = parse_position(&entry.position).ok();
                let target = entry.filename.clone();
                let recorded_client = entry.client_id;
                open_file(engine, app, target.clone())?;
                resume_client_from_recent(engine, app, &target, recorded_client)?;
                if let Some(position) = resume {
                    dispatch_action(engine, app, Action::Seek { position })?;
                }
            } else {
                app.report("the recent list has no selected entry".to_string());
            }
        }
    }
    Ok(())
}

fn remove_selected<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
) -> Result<(), TuiError> {
    match app.global {
        GlobalTab::Files => {
            if let Some(row) = app.selected_file() {
                dispatch_action(
                    engine,
                    app,
                    Action::QueueRemove {
                        path: Some(row.path),
                    },
                )?;
            } else {
                app.report("there is no file selected".to_string());
            }
            return Ok(());
        }
        GlobalTab::Transcription => {}
        _ => {}
    }

    match app.panels.focus {
        Pane::Status if app.util == UtilTab::Queue => {
            if let Some(path) = app.selected_queue_path() {
                dispatch_action(engine, app, Action::QueueRemove { path: Some(path) })?;
            } else {
                app.report("the queue has no selected entry".to_string());
            }
        }
        Pane::Status => app.report("nothing to remove here".to_string()),
        Pane::Recent => app
            .report("recent entries are removed with :delete-job FILE or `db delete`".to_string()),
    }
    Ok(())
}

/// `C`: cycle the focused Files/Queue row through clients
/// (`None -> first -> ... -> last -> unassigned`).
fn assign_selected_client<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
) -> Result<(), TuiError> {
    let Some(path) = selected_assign_path(app) else {
        app.report("no file selected to assign".to_string());
        return Ok(());
    };
    if app.clients.is_empty() {
        app.report("no clients yet: use :clients to add one before assigning".to_string());
        return Ok(());
    }
    let current = current_assignment(app, &path);
    let order: Vec<i64> = app.clients.iter().map(|client| client.client_id).collect();
    let next = match current {
        None => Some(order[0]),
        Some(current_id) => match order.iter().position(|id| *id == current_id) {
            Some(index) if index + 1 < order.len() => Some(order[index + 1]),
            _ => None,
        },
    };
    match next {
        Some(client_id) => match engine.handle(Command::AssignClient {
            client: client_id.to_string(),
            files: vec![path],
        }) {
            Ok(events) => {
                app.apply_events(&events);
                refresh_lists(engine, app, true)?;
            }
            Err(error) => app.report_error(error.to_string()),
        },
        None => match engine.handle(Command::UnassignJobs { files: vec![path] }) {
            Ok(events) => {
                app.apply_events(&events);
                refresh_lists(engine, app, true)?;
            }
            Err(error) => app.report_error(error.to_string()),
        },
    }
    Ok(())
}

fn selected_assign_path(app: &App) -> Option<PathBuf> {
    match app.global {
        GlobalTab::Files => app.selected_file().map(|row| row.path),
        GlobalTab::Transcription => match app.panels.focus {
            Pane::Status => {
                if app.util == UtilTab::Queue {
                    app.selected_queue_path()
                } else {
                    // The current file is the Files/Queue row when the
                    // Status/Queue sub-tab is not shown.
                    app.view.file.clone().map(PathBuf::from)
                }
            }
            Pane::Recent => app.selected_recent_path(),
        },
        _ => None,
    }
}

fn current_assignment(app: &App, path: &PathBuf) -> Option<i64> {
    for entry in &app.panels.queue {
        if entry.filename == *path && entry.client_id != 0 {
            return Some(entry.client_id);
        }
    }
    for entry in &app.panels.recent {
        if entry.filename == *path && entry.client_id != 0 {
            return Some(entry.client_id);
        }
    }
    if app.view.file.as_deref() == Some(path.to_string_lossy().as_ref()) {
        return app.current_client.as_ref().map(|client| client.client_id);
    }
    None
}

// ---------------------------------------------------------------------------
// Command line and search
// ---------------------------------------------------------------------------

fn handle_command_key<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
    key: Key,
) -> Result<(), TuiError> {
    let plain = !key.ctrl && !key.alt;
    let submit = |engine: &mut Engine<P, S, C>, app: &mut App| -> Result<(), TuiError> {
        // Enter first accepts the highlighted suggestion when the typed
        // token is only a prefix of it (`uti<enter>` -> `util`); a second
        // Enter (or an exact token) submits the completed line.
        if let Some(line) = app.palette_enter() {
            app.finish_command(&line);
            execute_command(engine, app, &line)?;
        }
        Ok(())
    };

    // Palette normal mode (Esc from insert): `j`/`k` scroll the
    // suggestions, `i` returns to insert (typing), `esc` closes, Enter
    // accepts / runs the highlighted suggestion.
    if app.palette_normal {
        match key.kind {
            KeyKind::Esc => app.leave_input_mode(),
            KeyKind::Char('i') if plain => {
                app.palette_normal = false;
                app.dirty = true;
            }
            KeyKind::Char('j') if plain => app.palette_move(1),
            KeyKind::Char('k') if plain => app.palette_move(-1),
            KeyKind::Down => app.palette_move(1),
            KeyKind::Up => app.palette_move(-1),
            KeyKind::Enter => submit(engine, app)?,
            KeyKind::Tab => {
                app.edit_command(key);
            }
            _ => {}
        }
        return Ok(());
    }

    if key.kind == KeyKind::Esc {
        app.palette_normal = true;
        app.dirty = true;
        return Ok(());
    }

    // Up/down (and lexi-tui's Ctrl+J/K, Ctrl+N/P) walk the completion list
    // while it is showing; Tab completes in the editor. Plain j/k type into
    // the query in insert mode, exactly as in lexi-tui's key_palette.
    let down =
        key.kind == KeyKind::Down || (key.ctrl && matches!(key.kind, KeyKind::Char('j' | 'n')));
    let up = key.kind == KeyKind::Up || (key.ctrl && matches!(key.kind, KeyKind::Char('k' | 'p')));
    if down && !app.command_suggestions.is_empty() {
        app.palette_move(1);
        return Ok(());
    }
    if up && !app.command_suggestions.is_empty() {
        app.palette_move(-1);
        return Ok(());
    }
    match app.edit_command(key) {
        input::InputEdit::Edited | input::InputEdit::Complete => {}
        input::InputEdit::Cancel => {
            // Esc is handled above (insert -> normal, normal -> close).
            app.palette_normal = true;
            app.dirty = true;
        }
        input::InputEdit::Submit => submit(engine, app)?,
    }
    Ok(())
}

fn execute_command<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
    line: &str,
) -> Result<(), TuiError> {
    let command = match command::parse(line, &app.defaults) {
        Ok(command) => command,
        Err(error) => {
            app.report(format!("command: {error}"));
            return Ok(());
        }
    };

    match command {
        UiCommand::Actions(actions) => {
            for action in actions {
                dispatch_action(engine, app, action)?;
            }
        }
        UiCommand::Open(path) => open_file(engine, app, path)?,
        UiCommand::Browse(path) => app.open_browser(path),
        UiCommand::Recent => app.apply_events(&engine.handle(Command::Recent)?),
        UiCommand::Focus(pane) => app.focus(pane),
        UiCommand::Global(tab) => app.set_global(tab),
        UiCommand::GlobalNext => app.cycle_global(true),
        UiCommand::GlobalPrevious => app.cycle_global(false),
        UiCommand::Util(util) => app.focus_util(util),
        UiCommand::PaneVisible(pane, visible) => match visible {
            Some(true) => app.show_pane(pane),
            Some(false) => {
                if app.pane(pane).visible {
                    app.toggle_pane_visible(pane);
                }
            }
            None => app.toggle_pane_visible(pane),
        },
        UiCommand::PaneCollapse(pane) => app.toggle_pane_collapse(pane),
        UiCommand::ShowAllPanes => app.show_all_panes(),
        UiCommand::Minimal => app.toggle_minimal(),
        UiCommand::Mouse(enabled) => app.request_mouse(enabled),
        UiCommand::Help => {
            if app.help.is_none() {
                app.toggle_help();
            }
        }
        UiCommand::Stamps { kind, action } => {
            use command::StampsAction;
            let explicit_kind = kind;
            let kind = kind
                .or_else(|| app.stamps.as_ref().map(|overlay| overlay.kind))
                .unwrap_or(crate::style::StampKind::Standard);
            match action {
                StampsAction::Show | StampsAction::New => {
                    // One surface: always the editable form, cloned from the
                    // fresh resolution. `new` is kept as a harmless alias.
                    request_styles(engine, app, kind)?;
                    app.open_stamps(kind);
                }
                StampsAction::Delete(id) => {
                    // An explicit kind always wins; without one, the open
                    // overlay's kind (already resolved into `kind` above).
                    let current = explicit_kind.unwrap_or(kind);
                    match engine.handle(Command::DeleteStyle {
                        kind: current,
                        style_id: id,
                    }) {
                        Ok(events) => {
                            app.apply_events(&events);
                            app.open_stamps(current);
                            request_styles(engine, app, current)?;
                        }
                        Err(error) => app.report_error(error.to_string()),
                    }
                }
            }
        }
        UiCommand::Clients => match engine.handle(Command::Clients) {
            Ok(events) => {
                app.apply_events(&events);
                app.open_clients();
            }
            Err(error) => app.report_error(error.to_string()),
        },
        UiCommand::ClientAssign { client, files } => {
            match engine.handle(Command::AssignClient { client, files }) {
                Ok(events) => {
                    app.apply_events(&events);
                    refresh_lists(engine, app, true)?;
                }
                Err(error) => app.report_error(error.to_string()),
            }
        }
        UiCommand::ClientUnassign { files } => match engine.handle(Command::UnassignJobs { files })
        {
            Ok(events) => {
                app.apply_events(&events);
                refresh_lists(engine, app, true)?;
            }
            Err(error) => app.report_error(error.to_string()),
        },
        UiCommand::Quit => app.quit = true,
    }
    Ok(())
}

fn handle_search_key(app: &mut App, key: Key) {
    match app.edit_search(key) {
        input::InputEdit::Submit => app.finish_search(),
        input::InputEdit::Cancel => app.cancel_search(),
        input::InputEdit::Edited | input::InputEdit::Complete => {}
    }
}

// ---------------------------------------------------------------------------
// Browser and help overlays
// ---------------------------------------------------------------------------

fn handle_browser_key<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
    key: Key,
) -> Result<(), TuiError> {
    let plain = !key.ctrl && !key.alt;
    match key.kind {
        KeyKind::Esc => app.close_browser(),
        KeyKind::Char('q') if plain => app.close_browser(),
        KeyKind::Char('j') if plain => app.browser_move(1),
        KeyKind::Down => app.browser_move(1),
        KeyKind::Char('k') if plain => app.browser_move(-1),
        KeyKind::Up => app.browser_move(-1),
        KeyKind::Char('g') if plain => app.browser_edge(false),
        KeyKind::Home => app.browser_edge(false),
        KeyKind::Char('G') if plain => app.browser_edge(true),
        KeyKind::End => app.browser_edge(true),
        KeyKind::Char('h') if plain => app.browser_parent(),
        KeyKind::Left => app.browser_parent(),
        KeyKind::Char('l') | KeyKind::Char(' ') | KeyKind::Enter | KeyKind::Right => {
            if let Some(path) = app.browser_activate() {
                open_file(engine, app, path)?;
            }
        }
        KeyKind::Char('a') if plain => {
            let selected = app.browser.as_ref().and_then(|browser| {
                browser
                    .selected_entry()
                    .map(|entry| (entry.path.clone(), entry.is_dir))
            });
            match selected {
                Some((path, false)) => {
                    dispatch_action(engine, app, Action::QueueAdd { paths: vec![path] })?;
                }
                Some((_, true)) => {
                    app.report("queue add needs a file, not a directory".to_string())
                }
                None => app.report("the browser has no selected entry".to_string()),
            }
        }
        KeyKind::Char('.') if plain => app.browser_toggle_hidden(),
        KeyKind::PageUp => app.browser_move(-(PAGE_ROWS as isize)),
        KeyKind::PageDown => app.browser_move(PAGE_ROWS as isize),
        KeyKind::Char('r') if plain => {
            if let Some(browser) = app.browser.as_mut() {
                browser.refresh();
                app.dirty = true;
            }
        }
        _ => {}
    }
    Ok(())
}

fn delete_stamp_style<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
) -> Result<(), TuiError> {
    let kind = match app.stamp_form.as_ref().map(|form| form.kind) {
        Some(kind) => kind,
        None => match app.stamps.as_ref().map(|o| o.kind) {
            Some(kind) => kind,
            None => return Ok(()),
        },
    };
    let Some(view) = app.style_views.get(&kind).cloned() else {
        app.report("stamps: the style is still loading".to_string());
        return Ok(());
    };
    let Some(id) = view.resolution.style_id else {
        app.report("cannot delete the generated default".to_string());
        return Ok(());
    };
    match engine.handle(Command::DeleteStyle { kind, style_id: id }) {
        Ok(events) => {
            app.apply_events(&events);
            request_styles(engine, app, kind)?;
            app.open_stamps(kind);
        }
        Err(error) => app.report_error(error.to_string()),
    }
    Ok(())
}

fn handle_stamp_form_key<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
    key: Key,
) -> Result<(), TuiError> {
    let plain = !key.ctrl && !key.alt;
    let editing = app.stamp_form.as_ref().is_some_and(|form| form.editing);
    if editing {
        match key.kind {
            KeyKind::Esc => {
                if let Some(form) = app.stamp_form.as_mut() {
                    form.cancel_edit();
                }
                app.dirty = true;
            }
            KeyKind::Enter => {
                if let Some(form) = app.stamp_form.as_mut() {
                    form.commit_edit();
                }
                app.dirty = true;
            }
            KeyKind::Backspace => {
                if let Some(form) = app.stamp_form.as_mut() {
                    form.edit_buffer.pop();
                }
                app.dirty = true;
            }
            KeyKind::Char(character) if plain => {
                if let Some(form) = app.stamp_form.as_mut() {
                    form.edit_buffer.push(character);
                }
                app.dirty = true;
            }
            // Space normalizes to KeyKind::Space (keymap::Key::from_event).
            KeyKind::Space if plain => {
                if let Some(form) = app.stamp_form.as_mut() {
                    form.edit_buffer.push(' ');
                }
                app.dirty = true;
            }
            _ => {}
        }
        return Ok(());
    }
    match key.kind {
        KeyKind::Esc => {
            app.close_stamps();
        }
        KeyKind::Char('q') if plain => {
            app.close_stamps();
        }
        KeyKind::Char('g') | KeyKind::Home if plain => {
            if let Some(form) = app.stamp_form.as_mut() {
                form.focus = 0;
            }
            app.dirty = true;
        }
        KeyKind::Char('G') | KeyKind::End if plain => {
            if let Some(form) = app.stamp_form.as_mut() {
                form.focus = stamps::FOCUS_COUNT - 1;
            }
            app.dirty = true;
        }
        KeyKind::Char('d') if plain => {
            delete_stamp_style(engine, app)?;
        }
        KeyKind::Char('j') if plain => {
            if let Some(form) = app.stamp_form.as_mut() {
                form.move_focus(1);
            }
            app.dirty = true;
        }
        KeyKind::Char('k') if plain => {
            if let Some(form) = app.stamp_form.as_mut() {
                form.move_focus(-1);
            }
            app.dirty = true;
        }
        KeyKind::Down => {
            if let Some(form) = app.stamp_form.as_mut() {
                form.move_focus(1);
            }
            app.dirty = true;
        }
        KeyKind::Up => {
            if let Some(form) = app.stamp_form.as_mut() {
                form.move_focus(-1);
            }
            app.dirty = true;
        }
        KeyKind::Char('i') | KeyKind::Enter => {
            if key.kind == KeyKind::Enter {
                save_stamp_form(engine, app)?;
            } else if let Some(form) = app.stamp_form.as_mut() {
                if form.is_save_field() {
                    form.cycle_reference_value();
                } else {
                    form.begin_edit();
                }
                app.dirty = true;
            }
        }
        KeyKind::Char(' ') | KeyKind::Space if plain => {
            if let Some(form) = app.stamp_form.as_mut() {
                form.cycle_reference_value();
            }
            app.dirty = true;
        }
        KeyKind::Char('u') if plain => {
            if let Some(form) = app.stamp_form.as_mut() {
                form.use_now = !form.use_now;
            }
            app.dirty = true;
        }
        KeyKind::Char('a') if plain => {
            if let Some(form) = app.stamp_form.as_mut() {
                form.cycle_client();
            }
            app.dirty = true;
        }
        _ => {}
    }
    Ok(())
}

fn save_stamp_form<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
) -> Result<(), TuiError> {
    let Some(form) = app.stamp_form.clone() else {
        return Ok(());
    };
    match form.validate() {
        Ok(style) => {
            let command = Command::CreateStyle {
                kind: form.kind,
                style,
                use_now: form.use_now,
                assign_client: form.assign_client,
            };
            match engine.handle(command) {
                Ok(events) => {
                    app.apply_events(&events);
                    let failed = events.iter().any(|event| matches!(
                        event,
                        crate::engine::Event::Notice { message } if message.starts_with("create style refused") || message.starts_with("assign to client refused")
                    ));
                    if !failed {
                        // Stay on the unified form with the saved values;
                        // refresh the origin snapshot so the dirty dot clears.
                        request_styles(engine, app, form.kind)?;
                        if let Some(form) = app.stamp_form.as_mut() {
                            let clients = app
                                .style_views
                                .get(&form.kind)
                                .map(|view| {
                                    view.clients
                                        .iter()
                                        .map(|c| (c.client_id, c.name.clone()))
                                        .collect()
                                })
                                .unwrap_or_default();
                            form.client_choices = clients;
                            form.mark_saved();
                        }
                        app.dirty = true;
                    }
                }
                Err(error) => app.report_error(error.to_string()),
            }
        }
        Err(message) => {
            if let Some(form) = app.stamp_form.as_mut() {
                form.error = Some(message);
            }
            app.dirty = true;
        }
    }
    Ok(())
}

fn request_styles<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
    kind: crate::style::StampKind,
) -> Result<(), TuiError> {
    match engine.handle(Command::Styles { kind }) {
        Ok(events) => app.apply_events(&events),
        Err(error) => app.report_error(error.to_string()),
    }
    Ok(())
}

fn handle_client_form_key<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
    key: Key,
) -> Result<(), TuiError> {
    let plain = !key.ctrl && !key.alt;
    // Inline delete confirmation wins over everything else on the surface.
    if app
        .client_form
        .as_ref()
        .is_some_and(|form| form.confirm_delete.is_some())
    {
        match key.kind {
            KeyKind::Esc => {
                if let Some(form) = app.client_form.as_mut() {
                    form.cancel_delete();
                }
                app.dirty = true;
            }
            KeyKind::Enter | KeyKind::Char('y') | KeyKind::Char('Y') => {
                let id = app
                    .client_form
                    .as_ref()
                    .and_then(|form| form.confirm_delete.as_ref().map(|(id, _)| *id));
                if let Some(client_id) = id {
                    confirm_delete_client(engine, app, client_id)?;
                }
            }
            _ => {}
        }
        return Ok(());
    }
    let editing = app.client_form.as_ref().is_some_and(|form| form.editing);
    if editing {
        match key.kind {
            KeyKind::Esc => {
                if let Some(form) = app.client_form.as_mut() {
                    form.cancel_edit();
                }
                app.dirty = true;
            }
            KeyKind::Enter => {
                save_client_form(engine, app)?;
            }
            KeyKind::Backspace => {
                if let Some(form) = app.client_form.as_mut() {
                    form.name.pop();
                }
                app.dirty = true;
            }
            KeyKind::Char(character) if plain => {
                if let Some(form) = app.client_form.as_mut() {
                    form.name.push(character);
                }
                app.dirty = true;
            }
            KeyKind::Space if plain => {
                if let Some(form) = app.client_form.as_mut() {
                    form.name.push(' ');
                }
                app.dirty = true;
            }
            _ => {}
        }
        return Ok(());
    }
    match key.kind {
        KeyKind::Esc => app.close_clients(),
        KeyKind::Char('q') if plain => app.close_clients(),
        KeyKind::Char('j') if plain => {
            if let Some(form) = app.client_form.as_mut() {
                form.move_selection(1);
            }
            app.dirty = true;
        }
        KeyKind::Char('k') if plain => {
            if let Some(form) = app.client_form.as_mut() {
                form.move_selection(-1);
            }
            app.dirty = true;
        }
        KeyKind::Down => {
            if let Some(form) = app.client_form.as_mut() {
                form.move_selection(1);
            }
            app.dirty = true;
        }
        KeyKind::Up => {
            if let Some(form) = app.client_form.as_mut() {
                form.move_selection(-1);
            }
            app.dirty = true;
        }
        KeyKind::Enter => {
            save_client_form(engine, app)?;
        }
        KeyKind::Char('i') if plain => {
            if let Some(form) = app.client_form.as_mut() {
                form.begin_add();
            }
            app.dirty = true;
        }
        KeyKind::Char('r') if plain => {
            if let Some(form) = app.client_form.as_mut() {
                form.begin_rename();
            }
            app.dirty = true;
        }
        KeyKind::Char('d') if plain => {
            if let Some(form) = app.client_form.as_mut() {
                form.request_delete();
            }
            app.dirty = true;
        }
        _ => {}
    }
    Ok(())
}

fn save_client_form<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
) -> Result<(), TuiError> {
    let Some(form) = app.client_form.clone() else {
        return Ok(());
    };
    let name = form.name.clone();
    let command = match form.rename_target {
        Some(client_id) => Command::RenameClient { client_id, name },
        None => Command::AddClient { name },
    };
    match engine.handle(command) {
        Ok(events) => {
            let refused = events.iter().any(|event| {
                matches!(event, crate::engine::Event::Notice { message }
                    if message.starts_with("add client refused")
                        || message.starts_with("rename client refused"))
            });
            if refused {
                // Stay in edit mode; the engine's notice names the rule.
                if let Some(form) = app.client_form.as_mut() {
                    let message = events.iter().find_map(|event| match event {
                        crate::engine::Event::Notice { message }
                            if message.starts_with("add client refused")
                                || message.starts_with("rename client refused") =>
                        {
                            Some(message.clone())
                        }
                        _ => None,
                    });
                    if let Some(message) = message {
                        let reason = message
                            .split_once(": ")
                            .map(|(_, reason)| reason.to_string())
                            .unwrap_or(message);
                        form.error = Some(reason);
                    }
                    form.editing = true;
                }
            } else if let Some(form) = app.client_form.as_mut() {
                form.commit_edit();
            }
            app.apply_events(&events);
            app.dirty = true;
        }
        Err(error) => app.report_error(error.to_string()),
    }
    Ok(())
}

fn confirm_delete_client<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
    client_id: i64,
) -> Result<(), TuiError> {
    // Clear the confirmation first; the delete only happens because the
    // user pressed y/Enter on this keypress.
    if let Some(form) = app.client_form.as_mut() {
        form.confirm_delete = None;
    }
    match engine.handle(Command::DeleteClient { client_id }) {
        Ok(events) => {
            app.apply_events(&events);
            // The window stays open and shows the updated list.
            app.dirty = true;
        }
        Err(error) => app.report_error(error.to_string()),
    }
    Ok(())
}

fn handle_help_key(app: &mut App, key: Key) {
    // While editing the search query, keys are text input (j/k type, they
    // do not scroll); Enter applies, Esc cancels and clears.
    if app.help_searching() {
        app.edit_help_search(key);
        return;
    }
    let plain = !key.ctrl && !key.alt;
    let ctrl_f =
        key.ctrl && !key.alt && matches!(key.kind, KeyKind::Char('f') | KeyKind::Char('F'));
    match key.kind {
        KeyKind::Char('/') if plain => app.open_help_search(),
        _ if ctrl_f => app.open_help_search(),
        KeyKind::Esc | KeyKind::Char('q') | KeyKind::Char('?') => {
            // First Esc clears an applied filter; the next one closes.
            if !app.clear_help_search() {
                app.toggle_help()
            }
        }
        KeyKind::Char('j') if plain => app.scroll_help(1),
        KeyKind::Down => app.scroll_help(1),
        KeyKind::Char('k') if plain => app.scroll_help(-1),
        KeyKind::Up => app.scroll_help(-1),
        KeyKind::PageDown => app.scroll_help(PAGE_ROWS as isize),
        KeyKind::PageUp => app.scroll_help(-(PAGE_ROWS as isize)),
        KeyKind::Char('g') | KeyKind::Home if plain => app.help_edge(false),
        KeyKind::Char('G') | KeyKind::End if plain => app.help_edge(true),
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Mouse
// ---------------------------------------------------------------------------

fn handle_mouse<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
    mouse: MouseEvent,
) -> Result<(), TuiError> {
    let (x, y) = (mouse.column, mouse.row);

    if let Some(rect) = app.browser_rect {
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) && contains(rect, x, y) {
            click_browser(app, rect, y);
            return Ok(());
        }
    }
    if let Some(rect) = app.help_rect {
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) && contains(rect, x, y) {
            app.scroll_help(PAGE_ROWS as isize);
            return Ok(());
        }
    }
    if app.view.mode == Mode::Command {
        if let Some(rect) = app.palette_rect {
            if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) && contains(rect, x, y)
            {
                click_palette(app, rect, y);
                return Ok(());
            }
        }
    }

    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            if let Some(hit) = hit_at(app, x, y).cloned() {
                handle_hit(engine, app, hit, x)?;
            }
        }
        MouseEventKind::ScrollUp => scroll_at(app, x, y, -3),
        MouseEventKind::ScrollDown => scroll_at(app, x, y, 3),
        _ => {}
    }
    Ok(())
}

fn contains(rect: Rect, x: u16, y: u16) -> bool {
    rect.width > 0
        && rect.height > 0
        && x >= rect.x
        && x < rect.x.saturating_add(rect.width)
        && y >= rect.y
        && y < rect.y.saturating_add(rect.height)
}

fn hit_at(app: &App, x: u16, y: u16) -> Option<&app::UiHit> {
    app.hits.iter().rev().find(|hit| contains(hit.rect, x, y))
}

fn handle_hit<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
    hit: app::UiHit,
    column: u16,
) -> Result<(), TuiError> {
    use app::UiAction;
    match hit.action {
        UiAction::Global(tab) => app.set_global(tab),
        UiAction::TabNext => app.cycle_global(true),
        UiAction::TabPrevious => app.cycle_global(false),
        UiAction::EditMode => app.cycle_mode(),
        UiAction::ToggleMinimal => app.toggle_minimal(),
        UiAction::Play => dispatch_action(engine, app, Action::Play)?,
        UiAction::Pause => dispatch_action(engine, app, Action::Pause)?,
        UiAction::Stop => dispatch_action(engine, app, Action::Stop)?,
        UiAction::PlayPause => dispatch_action(engine, app, Action::PlayPause)?,
        UiAction::PrevFile => dispatch_action(engine, app, Action::QueuePrevious)?,
        UiAction::NextFile => dispatch_action(engine, app, Action::QueueNext)?,
        UiAction::SpeedCycle => cycle_rate(engine, app)?,
        UiAction::SeekBar => seek_from_rect(engine, app, hit.rect, column)?,
        UiAction::VolumeBar => set_volume_from_rect(app, hit.rect, column),
        UiAction::ToggleLoop => dispatch_action(
            engine,
            app,
            if app.view.loop_start_ms.is_some() {
                Action::ClearLoop
            } else {
                Action::InstantLoop {
                    seconds: crate::time::Secs::new(10.0),
                }
            },
        )?,
        UiAction::CycleEq => cycle_eq(engine, app)?,
        UiAction::ToggleSilenceJump => dispatch_action(engine, app, Action::ToggleSilenceJump)?,
        UiAction::ToggleVisible(pane) => app.toggle_pane_visible(pane),
        UiAction::ToggleCollapse(pane) => app.toggle_pane_collapse(pane),
        UiAction::ShowAllPanes => app.show_all_panes(),
        UiAction::FocusPane(pane) => app.focus_quietly(pane),
        UiAction::Util(util) => app.focus_util(util),
        UiAction::ToggleHelp => app.toggle_help(),
        UiAction::OpenPalette => app.open_palette(),
        UiAction::StampLine => dispatch_key_action(
            engine,
            app,
            KeyAction::Timestamp(crate::style::StampKind::Standard),
            1,
        )?,
        UiAction::NextPane => app.focus_next(),
        UiAction::QueueItem(index) => {
            app.focus_quietly(Pane::Status);
            app.focus_util(UtilTab::Queue);
            app.panels.queue_selected = index;
            app.dirty = true;
        }
        UiAction::SilenceItem(index) => {
            app.focus_quietly(Pane::Status);
            app.focus_util(UtilTab::Silences);
            app.panels.silences_selected = index;
            app.dirty = true;
        }
        UiAction::RecentItem(index) => {
            app.focus_quietly(Pane::Recent);
            app.panels.recent_selected = index;
            app.dirty = true;
        }
        UiAction::LogItem(_) => {
            app.focus_quietly(Pane::Status);
            app.focus_util(UtilTab::Log);
            app.dirty = true;
        }
        UiAction::FileItem(index) => {
            app.files_selected = index;
            app.dirty = true;
        }
        UiAction::SettingItem(index) => app.toggle_setting(index),
        UiAction::PaletteItem(index) => app.apply_palette(index),
        UiAction::BrowserItem(index) => {
            if let Some(browser) = app.browser.as_mut() {
                browser.selected = index.min(browser.entries.len().saturating_sub(1));
                app.dirty = true;
            }
        }
    }
    Ok(())
}

fn cycle_rate<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
) -> Result<(), TuiError> {
    let rates = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];
    let next = rates
        .iter()
        .copied()
        .cycle()
        .find(|rate| *rate > app.view.rate)
        .unwrap_or(0.5);
    dispatch_action(
        engine,
        app,
        Action::AdjustRate {
            delta: next - app.view.rate,
        },
    )
}

/// Cycle the deck's EQ through the shipped presets.
fn cycle_eq<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
) -> Result<(), TuiError> {
    let presets = app::EQ_PRESETS;
    let current = app.view.eq_preset.clone();
    let next = presets
        .iter()
        .copied()
        .cycle()
        .skip_while(|name| *name != current)
        .nth(1)
        .unwrap_or("Default");
    dispatch_action(
        engine,
        app,
        Action::SelectEqPreset {
            name: next.to_string(),
        },
    )
}

fn seek_from_rect<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
    rect: Rect,
    column: u16,
) -> Result<(), TuiError> {
    let Some(duration) = app.view.duration_ms else {
        app.report("cannot seek: the file length is not known yet".to_string());
        return Ok(());
    };
    let position = rect_position(rect, column, duration);
    dispatch_action(engine, app, Action::Seek { position })
}

fn set_volume_from_rect(app: &mut App, rect: Rect, column: u16) {
    let ratio = rect_ratio(rect, column);
    let volume = (ratio * 100.0).round() as i64;
    app.report(format!("volume {volume}%"));
}

/// Map a click column on a deck rect to a playback position. Kept for
/// snapshot tests; the deck seek path uses `rect_position`.
#[allow(dead_code)]
fn gauge_position(gauge: Rect, x: u16, duration_ms: f64) -> Millis {
    rect_position(gauge, x, duration_ms)
}

fn rect_position(rect: Rect, x: u16, duration_ms: f64) -> Millis {
    let width = rect.width.saturating_sub(1).max(1);
    let ratio = f64::from(x.saturating_sub(rect.x)) / f64::from(width);
    Millis::new(duration_ms * ratio.clamp(0.0, 1.0))
}

fn rect_ratio(rect: Rect, x: u16) -> f64 {
    let width = rect.width.saturating_sub(1).max(1);
    (f64::from(x.saturating_sub(rect.x)) / f64::from(width)).clamp(0.0, 1.0)
}

fn scroll_at(app: &mut App, x: u16, y: u16, delta: isize) {
    for pane in Pane::ALL {
        if contains(app.pane_rects[pane.index()], x, y) {
            app.focus_quietly(pane);
            break;
        }
    }
    if app.browser_rect.is_some_and(|rect| contains(rect, x, y)) {
        app.browser_move(delta);
    } else if app.help_rect.is_some_and(|rect| contains(rect, x, y)) {
        app.scroll_help(delta);
    } else {
        // Wheel is nav(±3), exactly like j/k.
        app.nav(delta);
    }
}

fn click_palette(app: &mut App, rect: Rect, y: u16) {
    let inner = inner_rect(rect);
    if y < inner.y + 2 {
        return;
    }
    let row = usize::from(y - inner.y - 2);
    if row < app.command_suggestions.len() {
        app.apply_palette(row);
    }
}

fn click_browser(app: &mut App, rect: Rect, y: u16) {
    let inner = inner_rect(rect);
    let Some(browser) = app.browser.as_mut() else {
        return;
    };
    if y < inner.y || y >= inner.bottom() || inner.height == 0 {
        return;
    }
    let row = usize::from(y - inner.y);
    let height = usize::from(inner.height);
    let start = browser.window_start(height);
    if !browser.entries.is_empty() {
        browser.selected = (start + row).min(browser.entries.len() - 1);
        app.dirty = true;
    }
}

/// Legacy list-click helper used by the snapshot tests.
#[allow(dead_code)]
fn click_list(app: &mut App, rect: Rect, y: u16, queue: bool) {
    let inner = inner_rect(rect);
    if y < inner.y || y >= inner.bottom() || inner.height == 0 {
        return;
    }
    let row = usize::from(y - inner.y);
    let height = usize::from(inner.height);
    if queue {
        app.focus_quietly(Pane::Status);
        app.focus_util(UtilTab::Queue);
        let len = app.queue_indices().len();
        if len == 0 {
            return;
        }
        let selected = app.panels.queue_selected.min(len - 1);
        let start = browser::window_start(selected, len, height);
        app.panels.queue_selected = (start + row).min(len - 1);
    } else {
        app.focus_quietly(Pane::Recent);
        let len = app.recent_indices().len();
        if len == 0 {
            return;
        }
        let selected = app.panels.recent_selected.min(len - 1);
        let start = browser::window_start(selected, len, height);
        app.panels.recent_selected = (start + row).min(len - 1);
    }
    app.dirty = true;
}

fn inner_rect(rect: Rect) -> Rect {
    Rect::new(
        rect.x.saturating_add(1),
        rect.y.saturating_add(1),
        rect.width.saturating_sub(2),
        rect.height.saturating_sub(2),
    )
}

// ---------------------------------------------------------------------------
// Terminal lifetime
// ---------------------------------------------------------------------------

/// The terminal while the screen owns it.
struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<Stdout>>,
    restored: bool,
    mouse: bool,
}

impl TerminalGuard {
    fn start(mouse: bool) -> io::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        if let Err(error) = execute!(stdout, EnterAlternateScreen, Hide) {
            let _ = disable_raw_mode();
            return Err(error);
        }
        if mouse {
            if let Err(error) = execute!(io::stdout(), EnableMouseCapture) {
                let _ = execute!(io::stdout(), LeaveAlternateScreen, Show);
                let _ = disable_raw_mode();
                return Err(error);
            }
        }
        match Terminal::new(CrosstermBackend::new(io::stdout())) {
            Ok(terminal) => Ok(Self {
                terminal,
                restored: false,
                mouse,
            }),
            Err(error) => {
                let _ = execute!(io::stdout(), LeaveAlternateScreen, Show);
                if mouse {
                    let _ = execute!(io::stdout(), DisableMouseCapture);
                }
                let _ = disable_raw_mode();
                Err(error)
            }
        }
    }

    fn set_mouse(&mut self, enabled: bool) -> io::Result<()> {
        if enabled == self.mouse {
            return Ok(());
        }
        if enabled {
            execute!(self.terminal.backend_mut(), EnableMouseCapture)?;
        } else {
            execute!(self.terminal.backend_mut(), DisableMouseCapture)?;
        }
        self.mouse = enabled;
        Ok(())
    }

    fn restore(&mut self) -> io::Result<()> {
        if self.restored {
            return Ok(());
        }
        self.restored = true;
        // Try every step even if an earlier one fails, so a partially broken
        // terminal is still handed back as usable as we can make it.
        let mouse = if self.mouse {
            execute!(self.terminal.backend_mut(), DisableMouseCapture)
        } else {
            Ok(())
        };
        let raw = disable_raw_mode();
        let screen = execute!(self.terminal.backend_mut(), LeaveAlternateScreen, Show);
        let cursor = self.terminal.show_cursor();
        mouse?;
        raw?;
        screen?;
        cursor
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

/// Make a panic restore the terminal before the message is printed.
///
/// The guard's `Drop` runs during unwinding too, but the default hook prints
/// while the screen is still in the alternate buffer. Restoring first keeps
/// the panic visible on the user's terminal.
fn install_panic_hook() {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            let _ = disable_raw_mode();
            let _ = execute!(
                io::stdout(),
                DisableMouseCapture,
                LeaveAlternateScreen,
                Show
            );
            previous(info);
        }));
    });
}

/// A failure that ends the terminal session.
#[derive(Debug)]
pub enum TuiError {
    Io(io::Error),
    Engine(EngineError),
}

impl std::fmt::Display for TuiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "terminal error: {error}"),
            Self::Engine(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for TuiError {}

impl From<io::Error> for TuiError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<EngineError> for TuiError {
    fn from(error: EngineError) -> Self {
        Self::Engine(error)
    }
}
