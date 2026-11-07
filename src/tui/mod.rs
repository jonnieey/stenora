//! The keyboard-first terminal interface.
//!
//! Transport, queue, recent and log panes share one screen; the file browser,
//! help and command line are overlays. Every pointer action has a keyboard
//! equivalent, and mouse capture can be turned off at runtime so the terminal
//! keeps its own text selection.

mod app;
mod browser;
mod command;
mod input;
#[cfg(test)]
mod tests;
mod ui;

use std::io::{self, Stdout};
use std::panic;
use std::path::PathBuf;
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
pub use ui::{ScreenLayout, Theme};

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
    for notice in &options.notices {
        app.report(notice.clone());
    }

    if let Some(path) = file {
        open_file(engine, &mut app, path)?;
    }
    if let Some(protocol) = protocol.as_deref_mut() {
        protocol.on_file_opened(engine);
    }
    app.apply_events(&engine.handle(Command::Status)?);
    app.apply_events(&engine.handle(Command::Action(Action::QueueList))?);
    app.apply_events(&engine.handle(Command::Recent)?);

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
    loop {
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
        ScreenAction::Up => app.move_selection(-(count as isize)),
        ScreenAction::Down => app.move_selection(count as isize),
        ScreenAction::Top => app.selection_top(),
        ScreenAction::Bottom => app.selection_bottom(),
        ScreenAction::Activate => activate_pane(engine, app)?,
        ScreenAction::Remove => remove_selected(engine, app)?,
        ScreenAction::Browse => app.open_browser(None),
        ScreenAction::Help => app.toggle_help(),
        ScreenAction::ScrollUp => app.scroll_log(count as isize),
        ScreenAction::ScrollDown => app.scroll_log(-(count as isize)),
        ScreenAction::PageUp => match app.panels.focus {
            Pane::Log => app.scroll_log_page(true),
            _ => app.move_selection(-(PAGE_ROWS as isize)),
        },
        ScreenAction::PageDown => match app.panels.focus {
            Pane::Log => app.scroll_log_page(false),
            _ => app.move_selection(PAGE_ROWS as isize),
        },
        ScreenAction::Refresh => {
            refresh_lists(engine, app, true)?;
            app.report("panels refreshed".to_string());
        }
        ScreenAction::ToggleMouse => app.request_mouse(None),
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
            app.apply_events(&events);
            // Recent entries change when a job opens or finalises; asking for
            // the list is cheap and keeps the pane current.
            app.apply_events(&engine.handle(Command::Recent)?);
        }
        Err(error @ EngineError::Player(_)) => return Err(TuiError::Engine(error)),
        Err(error) => app.report(error.to_string()),
    }
    Ok(())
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
        }
        Err(error @ EngineError::Player(_)) => return Err(TuiError::Engine(error)),
        Err(error) => app.report(error.to_string()),
    }
    Ok(())
}

fn refresh_lists<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
    queue_too: bool,
) -> Result<(), TuiError> {
    if queue_too {
        app.apply_events(&engine.handle(Command::Action(Action::QueueList))?);
    }
    app.apply_events(&engine.handle(Command::Recent)?);
    Ok(())
}

fn activate_pane<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
) -> Result<(), TuiError> {
    match app.panels.focus {
        Pane::Queue => {
            if let Some(path) = app.selected_queue_path() {
                open_file(engine, app, path)?;
            } else {
                app.report("the queue has no selected entry".to_string());
            }
        }
        Pane::Recent => {
            if let Some(entry) = app.selected_recent().cloned() {
                let resume = parse_position(&entry.position).ok();
                open_file(engine, app, entry.filename)?;
                if let Some(position) = resume {
                    dispatch_action(engine, app, Action::Seek { position })?;
                }
            } else {
                app.report("the recent list has no selected entry".to_string());
            }
        }
        Pane::Log => app.report("the log has no row to open".to_string()),
    }
    Ok(())
}

fn remove_selected<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
) -> Result<(), TuiError> {
    match app.panels.focus {
        Pane::Queue => {
            if let Some(path) = app.selected_queue_path() {
                dispatch_action(engine, app, Action::QueueRemove { path: Some(path) })?;
            } else {
                app.report("the queue has no selected entry".to_string());
            }
        }
        Pane::Recent => app
            .report("recent entries are removed with :delete-job FILE or `db delete`".to_string()),
        Pane::Log => app.report("the log cannot remove rows".to_string()),
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Command line and search
// ---------------------------------------------------------------------------

fn handle_command_key<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
    key: Key,
) -> Result<(), TuiError> {
    match app.edit_command(key) {
        input::InputEdit::Edited | input::InputEdit::Complete => {}
        input::InputEdit::Cancel => app.leave_input_mode(),
        input::InputEdit::Submit => {
            let line = app.command_text().to_string();
            app.finish_command(&line);
            execute_command(engine, app, &line)?;
        }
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
        UiCommand::Mouse(enabled) => app.request_mouse(enabled),
        UiCommand::Help => {
            if app.help.is_none() {
                app.toggle_help();
            }
        }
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

fn handle_help_key(app: &mut App, key: Key) {
    match key.kind {
        KeyKind::Esc => app.toggle_help(),
        KeyKind::Char('q') | KeyKind::Char('?') => app.toggle_help(),
        KeyKind::Char('j') | KeyKind::Down => app.scroll_help(1),
        KeyKind::Char('k') | KeyKind::Up => app.scroll_help(-1),
        KeyKind::PageDown => app.scroll_help(PAGE_ROWS as isize),
        KeyKind::PageUp => app.scroll_help(-(PAGE_ROWS as isize)),
        KeyKind::Char('g') | KeyKind::Home => app.help_edge(false),
        KeyKind::Char('G') | KeyKind::End => app.help_edge(true),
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
    let Ok(size) = crossterm::terminal::size() else {
        return Ok(());
    };
    let area = Rect::new(0, 0, size.0, size.1);
    let layout = ui::screen_layout(area, app);
    let (x, y) = (mouse.column, mouse.row);

    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            if let Some(rect) = layout.browser {
                if contains(rect, x, y) {
                    click_browser(app, rect, y);
                    return Ok(());
                }
            }
            if let Some(rect) = layout.help {
                if contains(rect, x, y) {
                    app.scroll_help(PAGE_ROWS as isize);
                    return Ok(());
                }
            }
            if contains(layout.gauge, x, y) {
                seek_from_gauge(engine, app, layout.gauge, x)?;
            } else if contains(layout.queue, x, y) {
                click_list(app, layout.queue, y, true);
            } else if contains(layout.recent, x, y) {
                click_list(app, layout.recent, y, false);
            } else if contains(layout.log, x, y) {
                app.focus_quietly(Pane::Log);
            }
        }
        MouseEventKind::ScrollUp => {
            if layout.browser.is_some_and(|rect| contains(rect, x, y)) {
                app.browser_move(-3);
            } else if layout.help.is_some_and(|rect| contains(rect, x, y)) {
                app.scroll_help(-3);
            } else if contains(layout.log, x, y) {
                app.focus_quietly(Pane::Log);
                app.scroll_log(3);
            } else if contains(layout.queue, x, y) {
                app.focus_quietly(Pane::Queue);
                app.move_selection(-3);
            } else if contains(layout.recent, x, y) {
                app.focus_quietly(Pane::Recent);
                app.move_selection(-3);
            }
        }
        MouseEventKind::ScrollDown => {
            if layout.browser.is_some_and(|rect| contains(rect, x, y)) {
                app.browser_move(3);
            } else if layout.help.is_some_and(|rect| contains(rect, x, y)) {
                app.scroll_help(3);
            } else if contains(layout.log, x, y) {
                app.focus_quietly(Pane::Log);
                app.scroll_log(-3);
            } else if contains(layout.queue, x, y) {
                app.focus_quietly(Pane::Queue);
                app.move_selection(3);
            } else if contains(layout.recent, x, y) {
                app.focus_quietly(Pane::Recent);
                app.move_selection(3);
            }
        }
        _ => {}
    }
    Ok(())
}

fn seek_from_gauge<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
    gauge: Rect,
    x: u16,
) -> Result<(), TuiError> {
    let Some(duration) = app.view.duration_ms else {
        app.report("cannot seek: the file length is not known yet".to_string());
        return Ok(());
    };
    let position = gauge_position(gauge, x, duration);
    dispatch_action(engine, app, Action::Seek { position })
}

/// Map a click column on the gauge to a playback position.
fn gauge_position(gauge: Rect, x: u16, duration_ms: f64) -> Millis {
    let width = gauge.width.saturating_sub(1).max(1);
    let ratio = f64::from(x.saturating_sub(gauge.x)) / f64::from(width);
    Millis::new(duration_ms * ratio.clamp(0.0, 1.0))
}

fn click_list(app: &mut App, rect: Rect, y: u16, queue: bool) {
    let inner = inner_rect(rect);
    if y < inner.y || y >= inner.bottom() || inner.height == 0 {
        return;
    }
    let row = usize::from(y - inner.y);
    let height = usize::from(inner.height);
    if queue {
        app.focus_quietly(Pane::Queue);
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

fn inner_rect(rect: Rect) -> Rect {
    Rect::new(
        rect.x.saturating_add(1),
        rect.y.saturating_add(1),
        rect.width.saturating_sub(2),
        rect.height.saturating_sub(2),
    )
}

fn contains(rect: Rect, x: u16, y: u16) -> bool {
    rect.width > 0
        && rect.height > 0
        && x >= rect.x
        && x < rect.x.saturating_add(rect.width)
        && y >= rect.y
        && y < rect.y.saturating_add(rect.height)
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
