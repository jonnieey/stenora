//! Rendering for the transport screen, panels and overlays.
//!
//! `draw` is a pure function of [`App`], so ratatui's test backend can snapshot
//! every state without a terminal. `screen_layout` returns the same rectangles
//! the mouse layer uses, so a click and a key always address the same pane.

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Gauge, Paragraph};
use ratatui::Frame;

use crate::config::ColourConfig;

use super::app::{App, Pane};
use super::browser::window_start;
use super::command::COMMANDS;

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

/// The rectangles the screen and the mouse layer share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenLayout {
    pub header: Rect,
    pub transport: Rect,
    /// The progress gauge row inside the transport block.
    pub gauge: Rect,
    pub status: Rect,
    pub queue: Rect,
    pub recent: Rect,
    pub log: Rect,
    pub footer: Rect,
    pub browser: Option<Rect>,
    pub help: Option<Rect>,
    pub command: Option<Rect>,
    pub search: Option<Rect>,
}

/// Compute every rectangle for one terminal area.
pub fn screen_layout(area: Rect, app: &App) -> ScreenLayout {
    let height = area.height;
    let header_h = 3.min(height);
    let transport_h = 6.min(height.saturating_sub(header_h));
    let footer_h = 1.min(height.saturating_sub(header_h + transport_h));
    let status_h = if app.layout.show_status {
        5.min(
            height
                .saturating_sub(header_h + transport_h + footer_h)
                .saturating_sub(2),
        )
    } else {
        0
    };
    let available = height.saturating_sub(header_h + transport_h + status_h + footer_h);
    let log_h = if app.layout.show_log {
        let configured = u16::try_from(app.layout.log_height).unwrap_or(8);
        configured.min(available.saturating_sub(4))
    } else {
        0
    };
    let body_h = available.saturating_sub(log_h);

    let mut y = area.y;
    let header = Rect::new(area.x, y, area.width, header_h);
    y = y.saturating_add(header_h);
    let transport = Rect::new(area.x, y, area.width, transport_h);
    y = y.saturating_add(transport_h);
    let status = Rect::new(area.x, y, area.width, status_h);
    y = y.saturating_add(status_h);
    let body = Rect::new(area.x, y, area.width, body_h);
    y = y.saturating_add(body_h);
    let log = Rect::new(area.x, y, area.width, log_h);
    y = y.saturating_add(log_h);
    let footer = Rect::new(area.x, y, area.width, footer_h);

    let half = body.width / 2;
    let queue = Rect::new(body.x, body.y, half, body.height);
    let recent = Rect::new(body.x + half, body.y, body.width - half, body.height);

    let inner = block(" Transport ", &app.theme).inner(transport);
    let gauge = Rect::new(
        inner.x,
        inner
            .y
            .saturating_add(1)
            .min(inner.bottom().saturating_sub(1)),
        inner.width,
        u16::from(inner.height > 1),
    );

    let browser = app.browser.as_ref().map(|_| centered(area, 78, 76));
    let help = app.help.as_ref().map(|_| centered(area, 84, 82));
    let command = (app.view.mode == crate::keymap::Mode::Command).then(|| {
        let command_height = (area.height * 2 / 5).clamp(6, 14).min(area.height);
        let width = (area.width * 90 / 100).max(20).min(area.width);
        Rect::new(
            area.x + (area.width - width) / 2,
            area.y + area.height.saturating_sub(command_height + footer_h),
            width,
            command_height,
        )
    });
    let search = (app.view.mode == crate::keymap::Mode::Search).then(|| {
        let width = (area.width * 90 / 100).max(20).min(area.width);
        let y = footer.y.saturating_sub(3).max(area.y);
        Rect::new(area.x + (area.width - width) / 2, y, width, 3.min(height))
    });

    ScreenLayout {
        header,
        transport,
        gauge,
        status,
        queue,
        recent,
        log,
        footer,
        browser,
        help,
        command,
        search,
    }
}

fn centered(area: Rect, width_percent: u16, height_percent: u16) -> Rect {
    let width = (area.width * width_percent / 100).max(20).min(area.width);
    let height = (area.height * height_percent / 100).max(5).min(area.height);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}

/// Draw the whole screen.
pub fn draw(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let layout = screen_layout(area, app);

    draw_header(frame, layout.header, app);
    draw_transport(frame, layout.transport, app);
    if app.layout.show_status && layout.status.height > 0 {
        draw_status(frame, layout.status, app);
    }
    draw_queue(frame, layout.queue, app);
    draw_recent(frame, layout.recent, app);
    if app.layout.show_log && layout.log.height > 0 {
        draw_messages(frame, layout.log, app);
    }
    draw_footer(frame, layout.footer, app);

    if let Some(rect) = layout.command {
        draw_command(frame, rect, app);
    }
    if let Some(rect) = layout.search {
        draw_search(frame, rect, app);
    }
    if let Some(rect) = layout.browser {
        draw_browser(frame, rect, app);
    }
    if let Some(rect) = layout.help {
        draw_help(frame, rect, app);
    }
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

fn pane_block(title: String, focused: bool, theme: &Theme) -> Block<'static> {
    let style = if focused {
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.panel)
    };
    Block::default()
        .borders(Borders::ALL)
        .border_style(style)
        .title(Span::styled(
            title,
            Style::default()
                .fg(if focused { theme.accent } else { theme.panel })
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
    if inner.height == 0 {
        return;
    }

    let rows = ratatui::layout::Layout::vertical([
        ratatui::layout::Constraint::Length(1),
        ratatui::layout::Constraint::Length(1),
        ratatui::layout::Constraint::Length(1),
        ratatui::layout::Constraint::Min(0),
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
            "{:.2}x   vol {}{}   {}{}   {}",
            app.view.rate,
            app.view.volume,
            mute,
            app.view.loop_label(),
            silence,
            app.view.eq_label()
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
            label("   Last action  "),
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

fn draw_queue(frame: &mut Frame, area: Rect, app: &App) {
    let theme = app.theme;
    let focused = app.panels.focus == Pane::Queue;
    let title = format!(
        " Queue ({}){} ",
        app.panels.queue.len(),
        if focused { "  *" } else { "" }
    );
    let outer = pane_block(title, focused, &theme);
    let inner = outer.inner(area);
    frame.render_widget(outer, area);
    if inner.height == 0 {
        return;
    }

    let indices = app.queue_indices();
    if indices.is_empty() {
        let message = if app.search_filter.is_some() {
            "no queue entries match the filter"
        } else {
            "queue is empty   :queue add FILE   e browse"
        };
        frame.render_widget(
            Paragraph::new(Span::styled(message, Style::default().fg(Color::DarkGray))),
            inner,
        );
        return;
    }

    let height = usize::from(inner.height);
    let selected = app.panels.queue_selected.min(indices.len() - 1);
    let start = window_start(selected, indices.len(), height);
    let lines: Vec<Line> = indices
        .iter()
        .enumerate()
        .skip(start)
        .take(height)
        .map(|(row, source)| {
            let entry = &app.panels.queue[*source];
            let current = app.panels.queue_position > 0
                && *source == app.panels.queue_position.saturating_sub(1);
            let marker = if row == selected {
                ">"
            } else if current {
                "*"
            } else {
                " "
            };
            let status = entry
                .status
                .map(|status| status.label())
                .unwrap_or_else(|| "new".to_string());
            let name = file_name(&entry.filename);
            let style = if row == selected {
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.text_on_dark)
            };
            Line::from(Span::styled(format!("{marker} {status:<12} {name}"), style))
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_recent(frame: &mut Frame, area: Rect, app: &App) {
    let theme = app.theme;
    let focused = app.panels.focus == Pane::Recent;
    let title = format!(
        " Recent ({}){} ",
        app.panels.recent.len(),
        if focused { "  *" } else { "" }
    );
    let outer = pane_block(title, focused, &theme);
    let inner = outer.inner(area);
    frame.render_widget(outer, area);
    if inner.height == 0 {
        return;
    }

    let indices = app.recent_indices();
    if indices.is_empty() {
        let message = if app.search_filter.is_some() {
            "no recent files match the filter"
        } else {
            "no recent files yet"
        };
        frame.render_widget(
            Paragraph::new(Span::styled(message, Style::default().fg(Color::DarkGray))),
            inner,
        );
        return;
    }

    let height = usize::from(inner.height);
    let selected = app.panels.recent_selected.min(indices.len() - 1);
    let start = window_start(selected, indices.len(), height);
    let lines: Vec<Line> = indices
        .iter()
        .enumerate()
        .skip(start)
        .take(height)
        .map(|(row, source)| {
            let entry = &app.panels.recent[*source];
            let marker = if row == selected { ">" } else { " " };
            let style = if row == selected {
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.text_on_dark)
            };
            Line::from(Span::styled(
                format!(
                    "{marker} {:<8} {}",
                    entry.position,
                    file_name(&entry.filename)
                ),
                style,
            ))
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_messages(frame: &mut Frame, area: Rect, app: &App) {
    let theme = app.theme;
    let focused = app.panels.focus == Pane::Log;
    let offset = app.panels.log_offset.min(app.view.messages.len());
    let title = format!(
        " Log ({}){}{} ",
        app.view.messages.len(),
        if focused { "  *" } else { "" },
        if offset > 0 {
            format!("  +{offset}")
        } else {
            String::new()
        }
    );
    let outer = pane_block(title, focused, &theme);
    let inner = outer.inner(area);
    frame.render_widget(outer, area);
    if inner.height == 0 {
        return;
    }

    let capacity = usize::from(inner.height);
    let end = app.view.messages.len().saturating_sub(offset);
    let start = end.saturating_sub(capacity);
    let messages: Vec<Line> = if app.view.messages.is_empty() {
        vec![Line::from(Span::styled(
            "no messages yet",
            Style::default().fg(Color::DarkGray),
        ))]
    } else {
        app.view.messages[start..end]
            .iter()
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
        Some(pending) => format!(
            " {}   {}   focus {}",
            app.view.mode.label(),
            pending,
            app.panels.focus.label()
        ),
        None => format!(
            " {}   {}   focus {}",
            app.view.mode.label(),
            app.keymap.hint(app.view.mode),
            app.panels.focus.label()
        ),
    };
    let filter = app
        .search_filter
        .as_ref()
        .map(|filter| format!("   filter: {filter}"))
        .unwrap_or_default();
    let mouse = if app.mouse_enabled {
        String::new()
    } else {
        "   mouse off".to_string()
    };
    let paragraph = Paragraph::new(format!("{hints}{filter}{mouse}"))
        .style(Style::default().fg(theme.text_on_dark).bg(theme.panel));
    frame.render_widget(paragraph, area);
}

fn draw_command(frame: &mut Frame, area: Rect, app: &App) {
    let theme = app.theme;
    frame.render_widget(Clear, area);
    let block = pane_block(" Command ".to_string(), true, &theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let text = app.command.text();
    let cursor = app.command.cursor().min(text.len());
    let line = Line::from(vec![
        Span::styled(":", Style::default().fg(theme.accent)),
        Span::styled(
            text[..cursor].to_string(),
            Style::default().fg(theme.text_on_dark),
        ),
        Span::styled("|", Style::default().fg(theme.accent)),
        Span::styled(
            text[cursor..].to_string(),
            Style::default().fg(theme.text_on_dark),
        ),
    ]);

    let mut lines = vec![line];
    if text.trim().is_empty() {
        lines.push(Line::from(Span::styled(
            "tab complete   up/down history   enter run   esc cancel",
            Style::default().fg(Color::DarkGray),
        )));
    } else {
        let height = usize::from(inner.height).saturating_sub(1);
        for (index, suggestion) in app.command_suggestions.iter().take(height).enumerate() {
            let style = if Some(index) == app.completion_index {
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.text_on_dark)
            };
            lines.push(Line::from(Span::styled(
                format!("{:<20} {}", suggestion.value, suggestion.description),
                style,
            )));
        }
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_search(frame: &mut Frame, area: Rect, app: &App) {
    let theme = app.theme;
    frame.render_widget(Clear, area);
    let block = pane_block(" Search ".to_string(), true, &theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let text = app.search.text();
    let cursor = app.search.cursor().min(text.len());
    let line = Line::from(vec![
        Span::styled("/", Style::default().fg(theme.accent)),
        Span::styled(
            text[..cursor].to_string(),
            Style::default().fg(theme.text_on_dark),
        ),
        Span::styled("|", Style::default().fg(theme.accent)),
        Span::styled(
            text[cursor..].to_string(),
            Style::default().fg(theme.text_on_dark),
        ),
        Span::styled(
            "    enter filter   esc cancel",
            Style::default().fg(Color::DarkGray),
        ),
    ]);
    frame.render_widget(Paragraph::new(line), inner);
}

fn draw_browser(frame: &mut Frame, area: Rect, app: &App) {
    let theme = app.theme;
    let Some(browser) = app.browser.as_ref() else {
        return;
    };
    frame.render_widget(Clear, area);
    let title = format!(" File browser  {} ", browser.directory.display());
    let block = pane_block(title, true, &theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height == 0 {
        return;
    }

    let height = usize::from(inner.height);
    let start = browser.window_start(height);
    let visible = browser.entries.iter().enumerate().skip(start).take(height);
    let lines: Vec<Line> = visible
        .map(|(index, entry)| {
            let marker = if index == browser.selected { ">" } else { " " };
            let suffix = if entry.is_dir { "/" } else { "" };
            let style = if index == browser.selected {
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else if entry.is_dir {
                Style::default().fg(theme.panel)
            } else {
                Style::default().fg(theme.text_on_dark)
            };
            Line::from(Span::styled(
                format!("{marker} {}{suffix}", entry.name),
                style,
            ))
        })
        .collect();

    let mut lines = lines;
    if let Some(error) = &browser.error {
        lines.insert(
            0,
            Line::from(Span::styled(error.clone(), Style::default().fg(Color::Red))),
        );
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_help(frame: &mut Frame, area: Rect, app: &App) {
    let theme = app.theme;
    let Some(help) = app.help.as_ref() else {
        return;
    };
    frame.render_widget(Clear, area);
    let block = pane_block(" Help   j/k scroll   esc close ".to_string(), true, &theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height == 0 {
        return;
    }

    let height = usize::from(inner.height);
    let lines: Vec<Line> = help_lines(app)
        .into_iter()
        .skip(help.scroll)
        .take(height)
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

/// Number of lines in the help content, used to bound scrolling.
pub(crate) fn help_line_count(app: &App) -> usize {
    help_lines(app).len()
}

fn help_lines(app: &App) -> Vec<Line<'static>> {
    let theme = app.theme;
    let heading = |text: &'static str| {
        Line::from(Span::styled(
            text,
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ))
    };
    let body =
        |text: String| Line::from(Span::styled(text, Style::default().fg(theme.text_on_dark)));

    let mut lines = vec![
        heading("MODES"),
        body("  NORMAL   transport, panels and prefixes".to_string()),
        body("  INSERT   text entry for the document".to_string()),
        body("  VISUAL   selection mode".to_string()),
        body("  COMMAND  : screen commands and playback actions".to_string()),
        body("  SEARCH   / filter the queue and recent panes".to_string()),
        body(String::new()),
        heading("PANELS"),
        body("  tab / shift+tab   focus the next or previous pane".to_string()),
        body("  j / k / up / down move the selection or scroll the log".to_string()),
        body("  g / G / home/end  first or last row".to_string()),
        body("  enter             open the selected queue or recent file".to_string()),
        body("  d / delete        remove the selected queue entry".to_string()),
        body("  e                 open the keyboard file browser".to_string()),
        body("  R                 reload queue and recent lists".to_string()),
        body(String::new()),
        heading("FILE BROWSER"),
        body("  j/k or up/down    move    enter or l  open a directory or choose a file".to_string()),
        body("  h or left         parent  .          toggle dotfiles".to_string()),
        body("  a                 add the selected file to the queue".to_string()),
        body("  esc or q          close".to_string()),
        body(String::new()),
        heading("MOUSE"),
        body("  click progress    seek    click a list row  focus and select".to_string()),
        body("  wheel             scroll the pane under the pointer".to_string()),
        body("  ctrl+t            capture on/off; off keeps text selection working".to_string()),
        body("  Every mouse action has a keyboard equivalent: :seek POS, tab + j/k + enter, page keys.".to_string()),
        body(String::new()),
        heading("KEY SEQUENCES"),
    ];

    for (mode, sequence, action) in app.keymap.bindings() {
        lines.push(body(format!(
            "  {:<8} {:<18} {}",
            mode.label(),
            sequence.to_string(),
            action.label()
        )));
    }

    lines.push(body(String::new()));
    lines.push(heading("COMMANDS"));
    for (verb, description) in COMMANDS {
        lines.push(body(format!("  :{verb:<18} {description}")));
    }
    lines.push(body(String::new()));
    lines.push(body(
        "  A bare position is a seek: :12:30. Quotes keep paths with spaces: :open \"a file.flac\"."
            .to_string(),
    ));
    lines
}

fn file_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string())
}
