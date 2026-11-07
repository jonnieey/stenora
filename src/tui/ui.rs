//! Rendering for the transport screen.
//!
//! `draw` is a pure function of [`App`], so ratatui's test backend can snapshot
//! every state without a terminal.

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Gauge, Paragraph};
use ratatui::Frame;

use crate::config::ColourConfig;

use super::app::App;

/// The resolved theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub accent: Color,
    pub panel: Color,
    pub text_on_light: Color,
    pub text_on_dark: Color,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            accent: Color::Yellow,
            panel: Color::Rgb(218, 165, 32),
            text_on_light: Color::Black,
            text_on_dark: Color::White,
        }
    }
}

impl From<&ColourConfig> for Theme {
    fn from(colours: &ColourConfig) -> Self {
        Self {
            accent: parse_colour(&colours.accent),
            panel: parse_colour(&colours.panel),
            text_on_light: parse_colour(&colours.text_on_light),
            text_on_dark: parse_colour(&colours.text_on_dark),
        }
    }
}

/// Map a configured colour name to a terminal colour.
///
/// Unknown names fall back to the terminal's default colour rather than
/// failing: a typo in `tui.toml` must never stop a transcription session.
fn parse_colour(name: &str) -> Color {
    let name = name.trim().to_ascii_lowercase();
    match name.as_str() {
        "black" => Color::Black,
        "red" => Color::Red,
        "green" => Color::Green,
        "yellow" => Color::Yellow,
        "blue" => Color::Blue,
        "magenta" | "purple" => Color::Magenta,
        "cyan" => Color::Cyan,
        "gray" | "grey" => Color::Gray,
        "darkgray" | "darkgrey" => Color::DarkGray,
        "lightred" => Color::LightRed,
        "lightgreen" => Color::LightGreen,
        "lightyellow" => Color::LightYellow,
        "lightblue" => Color::LightBlue,
        "lightmagenta" => Color::LightMagenta,
        "lightcyan" => Color::LightCyan,
        "white" => Color::White,
        // The reference's SUBCOLOUR uses the CSS name goldenrod.
        "goldenrod" => Color::Rgb(218, 165, 32),
        "orange" => Color::Rgb(255, 165, 0),
        "reset" | "default" => Color::Reset,
        _ => name
            .parse::<u8>()
            .map(Color::Indexed)
            .unwrap_or(Color::Reset),
    }
}

/// Draw the whole screen.
pub fn draw(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let status_height = if app.layout.show_status { 6 } else { 0 };
    let log_height = if app.layout.show_log {
        u16::try_from(app.layout.log_height).unwrap_or(8)
    } else {
        0
    };

    let rows = Layout::vertical([
        Constraint::Length(3),
        Constraint::Length(9),
        Constraint::Length(status_height),
        Constraint::Min(log_height),
        Constraint::Length(1),
    ])
    .split(area);

    draw_header(frame, rows[0], app);
    draw_transport(frame, rows[1], app);
    if app.layout.show_status {
        draw_status(frame, rows[2], app);
    }
    if app.layout.show_log {
        draw_messages(frame, rows[3], app);
    }
    draw_footer(frame, rows[4], app);
}

fn block(title: &'static str, theme: &Theme) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.panel))
        .title(Span::styled(
            title,
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ))
}

fn draw_header(frame: &mut Frame, area: Rect, app: &App) {
    let theme = app.theme;
    let file = app
        .view
        .file
        .clone()
        .unwrap_or_else(|| "No file loaded".to_string());
    let line = Line::from(vec![
        Span::styled(" File  ", Style::default().fg(theme.panel)),
        Span::styled(file, Style::default().fg(theme.text_on_dark)),
    ]);
    let paragraph = Paragraph::new(line).block(block(" Stenora ", &theme));
    frame.render_widget(paragraph, area);
}

fn draw_transport(frame: &mut Frame, area: Rect, app: &App) {
    let theme = app.theme;
    let outer = block(" Transport ", &theme);
    let inner = outer.inner(area);
    frame.render_widget(outer, area);

    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .split(inner);

    let state_style = match app.view.state {
        crate::engine::PlaybackState::Playing => Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
        crate::engine::PlaybackState::Paused => Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
        crate::engine::PlaybackState::Stopped => {
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
        }
        crate::engine::PlaybackState::Ended => Style::default()
            .fg(Color::Magenta)
            .add_modifier(Modifier::BOLD),
        crate::engine::PlaybackState::Idle => Style::default()
            .fg(Color::DarkGray)
            .add_modifier(Modifier::BOLD),
    };

    let clock = Line::from(vec![
        Span::styled(
            app.view.position_label(),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" / ", Style::default().fg(theme.panel)),
        Span::styled(
            app.view.duration_label(),
            Style::default().fg(theme.text_on_dark),
        ),
        Span::raw("    "),
        Span::styled(app.view.state_label(), state_style),
    ]);
    frame.render_widget(Paragraph::new(clock), rows[0]);

    let ratio = app.view.progress_ratio();
    let gauge = Gauge::default()
        .gauge_style(Style::default().fg(theme.accent))
        .ratio(ratio)
        .label(format!("{:>5.1}%", ratio * 100.0));
    frame.render_widget(gauge, rows[1]);

    let mute = if app.view.muted { "  muted" } else { "" };
    let silence = if app.view.silence_jump {
        "  silence-skip"
    } else {
        ""
    };
    let meta = Line::from(vec![Span::styled(
        format!(
            "{:.2}x   vol {}{}   {}{}",
            app.view.rate,
            app.view.volume,
            mute,
            app.view.loop_label(),
            silence
        ),
        Style::default().fg(theme.text_on_dark),
    )]);
    frame.render_widget(Paragraph::new(meta), rows[2]);
}

fn draw_status(frame: &mut Frame, area: Rect, app: &App) {
    let theme = app.theme;
    let value = |text: String| Span::styled(text, Style::default().fg(theme.text_on_dark));
    let label = |text: &'static str| Span::styled(text, Style::default().fg(theme.panel));

    let extension = if app.view.extension_connected {
        app.view
            .last_extension_request
            .clone()
            .unwrap_or_else(|| "waiting for Writer".to_string())
    } else {
        "not listening".to_string()
    };
    let message = app.view.last_message().unwrap_or("none").to_string();

    let lines = vec![
        Line::from(vec![
            label(" Mode         "),
            value(app.view.mode.label().to_string()),
        ]),
        Line::from(vec![
            label(" Last action  "),
            value(
                app.view
                    .last_action
                    .clone()
                    .unwrap_or_else(|| "none".to_string()),
            ),
        ]),
        Line::from(vec![label(" Extension    "), value(extension)]),
        Line::from(vec![label(" Message      "), value(message)]),
    ];
    frame.render_widget(Paragraph::new(lines).block(block(" Status ", &theme)), area);
}

fn draw_messages(frame: &mut Frame, area: Rect, app: &App) {
    let theme = app.theme;
    let outer = block(" Messages ", &theme);
    let inner = outer.inner(area);
    frame.render_widget(outer, area);

    let capacity = usize::from(inner.height);
    let messages: Vec<Line> = if app.view.messages.is_empty() {
        vec![Line::from(Span::styled(
            "no messages yet",
            Style::default().fg(Color::DarkGray),
        ))]
    } else {
        app.view
            .messages
            .iter()
            .rev()
            .take(capacity)
            .rev()
            .map(|message| {
                Line::from(Span::styled(
                    message.clone(),
                    Style::default().fg(theme.text_on_dark),
                ))
            })
            .collect()
    };
    frame.render_widget(Paragraph::new(messages), inner);
}

fn draw_footer(frame: &mut Frame, area: Rect, app: &App) {
    let theme = app.theme;
    let hints = match app.which_key_hint() {
        Some(pending) => format!(" {}   {}", app.view.mode.label(), pending),
        None => format!(
            " {}   {}",
            app.view.mode.label(),
            app.keymap.hint(app.view.mode)
        ),
    };
    let paragraph =
        Paragraph::new(hints).style(Style::default().fg(theme.text_on_dark).bg(theme.panel));
    frame.render_widget(paragraph, area);
}
