//! The keyboard-first terminal interface.
//!
//! Ticket 12 provides the transport screen: file, position, length, progress,
//! playback state, the last action, the last LibreOffice request and recent
//! messages. Configurable keymaps, panels and the command palette arrive with
//! later tickets; the fixed transport keys here are the interim surface.

mod app;
#[cfg(test)]
mod tests;
mod ui;

use std::io::{self, Stdout};
use std::panic;
use std::path::PathBuf;
use std::time::Duration;

use crossterm::cursor::{Hide, Show};
use crossterm::event::{
    self, Event as TerminalEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

use crate::action::Action;
use crate::clock::Clock;
use crate::config::LayoutConfig;
use crate::domain::JobStore;
use crate::engine::{Command, Engine, EngineError};
use crate::player::Player;
use crate::proto::Protocol;
use crate::time::Secs;

pub use app::{App, TransportView};
pub use ui::Theme;

/// How often the screen asks the engine for new playback observations.
const TICK: Duration = Duration::from_millis(50);

/// The settings the screen inherits from configuration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TuiOptions {
    pub theme: Theme,
    pub layout: LayoutConfig,
    /// `playback.jump_seconds`.
    pub jump: Secs,
    /// `playback.long_jump_seconds`.
    pub long_jump: Secs,
}

/// Run the transport screen until the user quits.
///
/// The terminal is restored on every exit path, including a panic, and the
/// engine's accumulated job statistics are written before returning.
pub fn run<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    mut protocol: Option<&mut Protocol>,
    file: Option<PathBuf>,
    options: TuiOptions,
) -> Result<(), TuiError> {
    let mut app = App::new(options.theme, options.layout, protocol.is_some());

    if let Some(path) = file {
        let events = engine.handle(Command::Open(path))?;
        app.apply_events(&events);
    }
    if let Some(protocol) = protocol.as_deref_mut() {
        protocol.on_file_opened(engine);
    }
    let status = engine.handle(Command::Status)?;
    app.apply_events(&status);

    install_panic_hook();
    let mut terminal = TerminalGuard::start()?;
    let outcome = event_loop(&mut terminal, engine, &mut protocol, &mut app, options);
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
    options: TuiOptions,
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
        redraw_if_dirty(terminal, app)?;

        if event::poll(TICK)? {
            match event::read()? {
                TerminalEvent::Key(key) if key.kind == KeyEventKind::Press => {
                    handle_key(engine, app, key, options)?;
                }
                // ratatui re-queries the terminal size on every draw; marking
                // the view dirty is enough to reflow without a stale frame.
                TerminalEvent::Resize(_, _) => app.dirty = true,
                _ => {}
            }
        }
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

fn handle_key<P: Player, S: JobStore, C: Clock>(
    engine: &mut Engine<P, S, C>,
    app: &mut App,
    key: KeyEvent,
    options: TuiOptions,
) -> Result<(), TuiError> {
    let action = match (key.code, key.modifiers) {
        (KeyCode::Char('q'), _)
        | (KeyCode::Esc, _)
        | (KeyCode::Char('c' | 'C'), KeyModifiers::CONTROL) => {
            app.quit = true;
            return Ok(());
        }
        (KeyCode::Char(' '), _) => Action::PlayPause,
        (KeyCode::Char('s'), _) => Action::Stop,
        (KeyCode::Char('h'), _) => Action::Jump {
            by: Secs::new(-options.jump.as_f64()),
        },
        (KeyCode::Char('l'), _) => Action::Jump { by: options.jump },
        (KeyCode::Char('H'), _) => Action::Jump {
            by: Secs::new(-options.long_jump.as_f64()),
        },
        (KeyCode::Char('L'), _) => Action::Jump {
            by: options.long_jump,
        },
        _ => return Ok(()),
    };

    app.note_action(action.name());
    match engine.handle(Command::Action(action)) {
        Ok(events) => app.apply_events(&events),
        Err(error @ EngineError::Player(_)) => return Err(TuiError::Engine(error)),
        Err(error) => app.report(error.to_string()),
    }
    Ok(())
}

/// The terminal while the screen owns it.
struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<Stdout>>,
    restored: bool,
}

impl TerminalGuard {
    fn start() -> io::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        if let Err(error) = execute!(stdout, EnterAlternateScreen, Hide) {
            let _ = disable_raw_mode();
            return Err(error);
        }
        match Terminal::new(CrosstermBackend::new(io::stdout())) {
            Ok(terminal) => Ok(Self {
                terminal,
                restored: false,
            }),
            Err(error) => {
                let _ = execute!(io::stdout(), LeaveAlternateScreen, Show);
                let _ = disable_raw_mode();
                Err(error)
            }
        }
    }

    fn restore(&mut self) -> io::Result<()> {
        if self.restored {
            return Ok(());
        }
        self.restored = true;
        // Try every step even if an earlier one fails, so a partially broken
        // terminal is still handed back as usable as we can make it.
        let raw = disable_raw_mode();
        let screen = execute!(self.terminal.backend_mut(), LeaveAlternateScreen, Show);
        let cursor = self.terminal.show_cursor();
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
            let _ = execute!(io::stdout(), LeaveAlternateScreen, Show);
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
