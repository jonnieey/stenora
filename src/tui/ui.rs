//! Rendering for the reference interface.
//!
//! Every clickable element registers a [`UiHit`] while it is drawn, so the
//! mouse layer never has to guess the layout. Visual hierarchy, top to bottom:
//!
//!   1. global tabs            2. playback deck (always visible)
//!   3. workspace              4. footer: mode, key hints, pane eyes
//!
//! `draw` is a pure function of [`App`] apart from the hit registry, so the
//! ratatui test backend can render every state without a terminal.

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use ratatui::Frame;

use crate::domain::total_silence_text;
use crate::engine::PlaybackState;
use crate::keymap::Mode;

use super::app::{App, Pane, UiAction, UiHit};
use super::command::{Suggestion, COMMANDS};
use super::state::{GlobalTab, PaneId, UtilTab};
use super::theme::*;

const BARS: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];

// ───────────────────────────── small helpers ─────────────────────────────

fn sp(text: impl Into<String>, style: Style) -> Span<'static> {
    Span::styled(text.into(), style)
}

fn put_line(
    f: &mut Frame,
    app: &mut App,
    x: u16,
    y: u16,
    line: Line<'static>,
    action: Option<UiAction>,
) -> u16 {
    let w = line.width() as u16;
    let r = Rect::new(x, y, w, 1).intersection(f.area());
    if r.is_empty() {
        return w;
    }
    f.render_widget(Paragraph::new(line), r);
    if let Some(action) = action {
        app.hits.push(UiHit { rect: r, action });
    }
    w
}

fn put(
    f: &mut Frame,
    app: &mut App,
    x: u16,
    y: u16,
    text: &str,
    style: Style,
    action: Option<UiAction>,
) -> u16 {
    put_line(f, app, x, y, Line::from(sp(text, style)), action)
}

/// Left-to-right placement with a 1-cell gap; refuses to overflow `limit`.
fn place(
    f: &mut Frame,
    app: &mut App,
    x: &mut u16,
    limit: u16,
    y: u16,
    line: Line<'static>,
    action: Option<UiAction>,
) -> bool {
    let w = line.width() as u16;
    if *x + w > limit {
        return false;
    }
    put_line(f, app, *x, y, line, action);
    *x += w + 1;
    true
}

/// Right-to-left placement (used for pane header controls and footer toggles).
fn put_right(
    f: &mut Frame,
    app: &mut App,
    rx: &mut u16,
    min_x: u16,
    y: u16,
    line: Line<'static>,
    action: Option<UiAction>,
) -> bool {
    let w = line.width() as u16;
    if *rx < min_x + w {
        return false;
    }
    *rx -= w;
    put_line(f, app, *rx, y, line, action);
    true
}

/// Truncate with an ellipsis and pad to exactly `w` columns.
fn fit(s: &str, w: usize) -> String {
    let n = s.chars().count();
    if n > w {
        let mut t: String = s.chars().take(w.saturating_sub(1)).collect();
        t.push('…');
        t
    } else {
        format!("{s}{}", " ".repeat(w - n))
    }
}

/// Keep the tail of a long path (the file name matters most).
fn shorten(s: &str, w: usize) -> String {
    let n = s.chars().count();
    if n <= w || w < 2 {
        return s.to_string();
    }
    let tail: String = s.chars().skip(n - (w - 1)).collect();
    format!("…{tail}")
}

/// Split the palette's inner width into `(command_width, description_width)`.
/// The command column is exactly as wide as the longest candidate, so every
/// description starts at the same column; the description gets whatever
/// remains, which fits the longest description in the default 72-wide box
/// (e.g. `silence-detect` + `detect silences [min seconds] [dB modifier]`).
fn palette_column_widths(items: &[Suggestion], total: usize) -> (usize, usize) {
    let longest = items
        .iter()
        .map(|c| c.value.chars().count())
        .max()
        .unwrap_or(0)
        .max(1);
    let command = longest + 2;
    let description = total.saturating_sub(command).max(1);
    (command, description)
}

fn slider(w: usize, ratio: f64) -> Vec<Span<'static>> {
    let k = ((w.saturating_sub(1)) as f64 * ratio.clamp(0.0, 1.0)).round() as usize;
    let mut v = Vec::new();
    if k > 0 {
        v.push(sp("━".repeat(k), fg(BLUE)));
    }
    v.push(sp("●", fg(CYAN)));
    if w > k + 1 {
        v.push(sp("─".repeat(w - k - 1), fg(BORDER)));
    }
    v
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 3,
        w,
        h,
    )
}

fn mode_colour(mode: Mode) -> Color {
    match mode {
        Mode::Normal => PURPLE,
        Mode::Insert => GREEN,
        Mode::Visual => Color::Magenta,
        Mode::Search => CYAN,
        Mode::Command => YELLOW,
    }
}

// ───────────────────────────── entry point ─────────────────────────────

pub fn draw(f: &mut Frame, app: &mut App) {
    app.hits.clear();
    app.pane_rects = [Rect::default(); 2];
    app.browser_rect = None;
    app.help_rect = None;
    app.palette_rect = None;
    app.stamps_rect = None;
    app.clients_rect = None;

    let area = f.area();
    f.render_widget(Block::default().style(base()), area);

    let (deck_c, work_c) = if app.minimal {
        (Constraint::Min(7), Constraint::Length(0))
    } else {
        (Constraint::Length(7), Constraint::Min(5))
    };
    let [tabs, deck, work, foot] =
        Layout::vertical([Constraint::Length(2), deck_c, work_c, Constraint::Length(1)])
            .areas(area);

    draw_tabs(f, app, tabs);
    draw_deck(f, app, deck);
    if !app.minimal {
        match app.global {
            GlobalTab::Transcription => draw_transcription(f, app, work),
            GlobalTab::Files => draw_files(f, app, work),
            GlobalTab::Settings => draw_settings(f, app, work),
            GlobalTab::About => draw_about(f, app, work),
        }
    }
    draw_footer(f, app, foot);

    if app.help.is_some() {
        draw_help(f, app, area);
    } else if app.stamps.is_some() {
        draw_stamps(f, app, area);
    } else if app.clients_overlay.is_some() {
        draw_clients(f, app, area);
    } else if app.view.mode == Mode::Command {
        draw_palette(f, app, area);
    } else if app.view.mode == Mode::Search {
        draw_search(f, app, area);
    }
    if app.browser.is_some() {
        draw_browser(f, app, area);
    }
}

// ───────────────────────────── global tabs ─────────────────────────────

fn draw_tabs(f: &mut Frame, app: &mut App, area: Rect) {
    f.render_widget(
        Block::default()
            .borders(Borders::BOTTOM)
            .border_style(fg(app.theme.border)),
        area,
    );
    let y = area.y;
    let mut x = area.x + 1;
    for (i, t) in GlobalTab::ALL.iter().enumerate() {
        let st = if app.global == *t {
            chip(app.theme.accent)
        } else {
            fg(DIM)
        };
        x += put(
            f,
            app,
            x,
            y,
            &format!(" {} {} ", i + 1, t.title()),
            st,
            Some(UiAction::Global(*t)),
        ) + 1;
    }

    let mut rx = area.right().saturating_sub(1);
    let line = Line::from(vec![
        sp("vim-like: ", dim()),
        sp(
            format!("{} ▾", app.view.mode.label()),
            bold(mode_colour(app.view.mode)),
        ),
    ]);
    put_right(f, app, &mut rx, x, y, line, Some(UiAction::EditMode));
    rx = rx.saturating_sub(2);
    if app.minimal {
        put_right(
            f,
            app,
            &mut rx,
            x,
            y,
            Line::from(sp(" MINIMAL ", chip(YELLOW))),
            Some(UiAction::ToggleMinimal),
        );
    }
}

// ───────────────────────────── playback deck ─────────────────────────────

fn draw_deck(f: &mut Frame, app: &mut App, area: Rect) {
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(fg(app.theme.border))
        .style(base());
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.height < 3 || inner.width < 24 {
        return;
    }
    let [path_r, ctl_r, wave_r] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
    ])
    .areas(inner);

    // file path, with the EQ preset chip on the same row.
    //
    // The control row below drops chips that do not fit (silence, speed,
    // volume, loop), so a preset chip placed there — last in the chain —
    // vanished on ordinary terminal widths. The path row is mostly empty
    // on the right, so the EQ chip lives there and survives narrow decks.
    let eq_txt = format!(" EQ: {} ▾ ", shorten(&app.view.eq_preset, 12));
    let eq_w = eq_txt.chars().count() as u16;
    let show_eq = path_r.width >= eq_w + 12;
    let eq_x = if show_eq {
        path_r.right().saturating_sub(eq_w + 1)
    } else {
        path_r.right()
    };
    let mut x = path_r.x + 1;
    x += put(f, app, x, path_r.y, "▤ ", fg(app.theme.blue), None);
    let avail = eq_x.saturating_sub(x + 1) as usize;
    let name = app
        .view
        .file
        .as_ref()
        .map(|path| path.rsplit('/').next().unwrap_or(path).to_string())
        .unwrap_or_else(|| "No file loaded".to_string());
    let path = shorten(&name, avail);
    put(f, app, x, path_r.y, &path, fg(app.theme.fg), None);
    if show_eq {
        put(
            f,
            app,
            eq_x,
            path_r.y,
            &eq_txt,
            btn(),
            Some(UiAction::CycleEq),
        );
    }

    // timing, right-aligned
    let time = Line::from(vec![
        sp(app.view.position_label(), bold(CYAN)),
        sp(" / ", dim()),
        sp(app.view.duration_label(), fg(app.theme.fg)),
        sp(
            format!("  {:.1}%", app.view.progress_ratio() * 100.0),
            fg(CYAN),
        ),
    ]);
    let tw = time.width() as u16;
    let tx = ctl_r.right().saturating_sub(tw + 1);
    put_line(f, app, tx, ctl_r.y, time, None);

    // transport + options, dropping items that do not fit
    let y = ctl_r.y;
    let limit = tx.saturating_sub(1);
    let mut x = ctl_r.x + 1;
    let st = app.view.state;
    let blue = app.theme.blue;
    let border = app.theme.border;
    let b = move |on: bool| if on { chip(blue) } else { btn() };
    let speed = format!(" {:.2}x ▾ ", app.view.rate);
    let vol = (app.view.volume.clamp(0, 100) as f64) / 100.0;
    let vol_txt = format!("{:>3}%", app.view.volume.clamp(0, 100));
    let loop_on = app.view.loop_start_ms.is_some() || app.view.loop_end_ms.is_some();
    let loop_txt = format!(" ↻ Loop: {} ▾ ", if loop_on { "Track" } else { "Off" });
    let silence_on = app.view.silence_jump;
    let silence_txt = format!(" ⏭ {} ▾ ", app.silence_jump_label());
    let sep = move || Line::from(sp("│", fg(border)));

    let _ = place(
        f,
        app,
        &mut x,
        limit,
        y,
        Line::from(sp(" ▶ ", b(st == PlaybackState::Playing))),
        Some(UiAction::Play),
    ) && place(
        f,
        app,
        &mut x,
        limit,
        y,
        Line::from(sp(" ▮▮ ", b(st == PlaybackState::Paused))),
        Some(UiAction::Pause),
    ) && place(
        f,
        app,
        &mut x,
        limit,
        y,
        Line::from(sp(" ■ ", b(st == PlaybackState::Stopped))),
        Some(UiAction::Stop),
    ) && place(
        f,
        app,
        &mut x,
        limit,
        y,
        Line::from(sp(" |◂ ", btn())),
        Some(UiAction::PrevFile),
    ) && place(
        f,
        app,
        &mut x,
        limit,
        y,
        Line::from(sp(" ▸| ", btn())),
        Some(UiAction::NextFile),
    ) && place(f, app, &mut x, limit, y, sep(), None)
        && place(
            f,
            app,
            &mut x,
            limit,
            y,
            Line::from(sp(silence_txt, b(silence_on))),
            Some(UiAction::ToggleSilenceJump),
        )
        && place(f, app, &mut x, limit, y, sep(), None)
        && place(
            f,
            app,
            &mut x,
            limit,
            y,
            Line::from(sp(speed, btn())),
            Some(UiAction::SpeedCycle),
        )
        && place(f, app, &mut x, limit, y, sep(), None)
        && place(
            f,
            app,
            &mut x,
            limit,
            y,
            Line::from(sp("♪", fg(app.theme.blue))),
            None,
        )
        && place(
            f,
            app,
            &mut x,
            limit,
            y,
            Line::from(slider(12, vol)),
            Some(UiAction::VolumeBar),
        )
        && place(
            f,
            app,
            &mut x,
            limit,
            y,
            Line::from(sp(vol_txt, dim())),
            None,
        )
        && place(f, app, &mut x, limit, y, sep(), None)
        && place(
            f,
            app,
            &mut x,
            limit,
            y,
            Line::from(sp(loop_txt, btn())),
            Some(UiAction::ToggleLoop),
        );

    draw_wave(f, app, wave_r);
}

fn draw_wave(f: &mut Frame, app: &mut App, area: Rect) {
    app.hits.push(UiHit {
        rect: area,
        action: UiAction::SeekBar,
    });
    let (cols, rows) = (area.width as usize, area.height as usize);
    if cols == 0 || rows == 0 {
        return;
    }
    let ratio = app.view.progress_ratio();
    let head = ((cols.saturating_sub(1)) as f64 * ratio).round() as usize;

    if !app.show_wave || app.view.file.is_none() || app.view.duration_ms.is_none() {
        let line = Line::from(slider(cols, ratio));
        f.render_widget(
            Paragraph::new(line),
            Rect::new(area.x, area.y + area.height / 2, area.width, 1),
        );
        return;
    }

    // Real decoded peaks replace the dummy envelope in place once ready.
    // Until then the dummy envelope keeps showing; when the waveform toggle
    // is off the slider above is used instead.
    let amps = match (&app.view.peaks, &app.view.peaks_file, &app.view.file) {
        (Some(peaks), Some(peaks_file), Some(file)) if peaks_file == file => {
            crate::peaks::peaks_to_columns(peaks, cols)
        }
        _ => wave_amps(app.view.file.as_deref().unwrap_or(""), cols),
    };
    let half = rows as f32 / 2.0;
    let mut lines = Vec::with_capacity(rows);
    for r in 0..rows {
        let (top, bot) = (r as f32, r as f32 + 1.0);
        let mut spans = Vec::with_capacity(cols);
        for (c, amp) in amps.iter().enumerate() {
            if c == head {
                spans.push(sp("┃", fg(YELLOW)));
                continue;
            }
            let color = if c < head {
                app.theme.blue
            } else {
                app.theme.wave_off
            };
            let a = amp * half;
            let lo = (half - a).max(top);
            let hi = (half + a).min(bot);
            let cov = hi - lo;
            spans.push(if cov <= 0.02 {
                sp(" ", Style::new())
            } else if cov >= 0.98 {
                sp("█", fg(color))
            } else {
                let idx = (cov * 8.0).round().clamp(1.0, 7.0) as usize;
                if lo <= top + 1e-3 {
                    sp(BARS[8 - idx], Style::new().fg(BG).bg(color))
                } else {
                    sp(BARS[idx], fg(color))
                }
            });
        }
        lines.push(Line::from(spans));
    }
    f.render_widget(Paragraph::new(lines), area);
}

fn wave_amps(seed_text: &str, cols: usize) -> Vec<f32> {
    let seed = seed_text.bytes().fold(0u32, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(byte as u32)
    });
    (0..cols)
        .map(|column| {
            let x = column as f32;
            let a = ((x * 0.37 + seed as f32 * 0.001).sin() * 0.5 + 0.5).abs();
            let b = ((x * 0.11 + seed as f32 * 0.003).cos() * 0.5 + 0.5).abs();
            (0.12 + 0.82 * a * b).clamp(0.0, 1.0)
        })
        .collect()
}

// ───────────────────────────── workspace ─────────────────────────────

fn draw_transcription(f: &mut Frame, app: &mut App, area: Rect) {
    let status = app.pane(Pane::Status);
    let recent = app.pane(Pane::Recent);

    if !status.visible && !recent.visible {
        let msg = "All panes hidden. Use the Status / Recent toggles in the footer.";
        let y = area.y + area.height / 2;
        put(
            f,
            app,
            area.x + area.width.saturating_sub(msg.chars().count() as u16) / 2,
            y,
            msg,
            dim(),
            Some(UiAction::ShowAllPanes),
        );
        return;
    }

    let both_collapsed =
        (!status.visible || status.collapsed) && (!recent.visible || recent.collapsed);
    let h = if both_collapsed {
        1.min(area.height)
    } else {
        area.height
    };
    let ua = Rect::new(area.x, area.y, area.width, h);
    let (sa, ra) = match (status.visible, recent.visible) {
        (true, true) => {
            let [a, b] = Layout::horizontal([Constraint::Fill(3), Constraint::Fill(2)]).areas(ua);
            (a, b)
        }
        (true, false) => (ua, Rect::default()),
        (false, true) => (Rect::default(), ua),
        (false, false) => (Rect::default(), Rect::default()),
    };
    if status.visible {
        draw_status_pane(f, app, sa);
    }
    if recent.visible {
        draw_recent_pane(f, app, ra);
    }
}

type HeaderTab = (String, bool, UiAction);
type HeaderExtra = (String, Style, UiAction);

/// Draws a pane border plus a header line holding sub-tabs (left) and
/// controls (right): extras, then the eye (visibility), then the chevron
/// (collapse).
fn pane_shell(
    f: &mut Frame,
    app: &mut App,
    id: PaneId,
    area: Rect,
    tabs: Vec<HeaderTab>,
    extras: Vec<HeaderExtra>,
) -> Option<Rect> {
    if area.is_empty() {
        return None;
    }
    let st = app.pane(id);
    app.pane_rects[id.index()] = area;
    let focused = app.panels.focus == id && !app.minimal && app.global == GlobalTab::Transcription;
    let borders = if st.collapsed {
        Borders::TOP
    } else {
        Borders::ALL
    };
    let block = Block::default()
        .borders(borders)
        .border_type(BorderType::Rounded)
        .border_style(fg(if focused {
            app.theme.accent
        } else {
            app.theme.border
        }))
        .style(base());
    let inner = block.inner(area);
    f.render_widget(block, area);
    app.hits.push(UiHit {
        rect: area,
        action: UiAction::FocusPane(id),
    });

    let y = area.y;
    let mut x = area.x + 2;
    for (label, active, act) in tabs {
        let style = if active {
            chip(app.theme.accent)
        } else {
            fg(DIM)
        };
        x += put(f, app, x, y, &format!(" {label} "), style, Some(act)) + 1;
    }

    let mut rx = area.right().saturating_sub(2);
    let chev = if st.collapsed { " ▸ " } else { " ▾ " };
    put_right(
        f,
        app,
        &mut rx,
        x,
        y,
        Line::from(sp(chev, fg(app.theme.blue))),
        Some(UiAction::ToggleCollapse(id)),
    );
    put_right(
        f,
        app,
        &mut rx,
        x,
        y,
        Line::from(sp(" ◉ ", fg(CYAN))),
        Some(UiAction::ToggleVisible(id)),
    );
    for (text, style, act) in extras.into_iter().rev() {
        if !put_right(
            f,
            app,
            &mut rx,
            x,
            y,
            Line::from(sp(format!(" {text} "), style)),
            Some(act),
        ) {
            break;
        }
    }

    if st.collapsed || inner.height == 0 {
        None
    } else {
        Some(inner)
    }
}

/// Scrolling, selectable, clickable list shared by most panes.
fn draw_list(
    f: &mut Frame,
    app: &mut App,
    area: Rect,
    items: Vec<Line<'static>>,
    selected: usize,
    show_sel: bool,
    action: fn(usize) -> UiAction,
) {
    let h = area.height as usize;
    if h == 0 {
        return;
    }
    let top = if selected >= h { selected + 1 - h } else { 0 };
    for (k, line) in items.into_iter().enumerate().skip(top).take(h) {
        let r = Rect::new(area.x, area.y + (k - top) as u16, area.width, 1);
        let st = if show_sel && k == selected {
            sel()
        } else {
            Style::new()
        };
        f.render_widget(Paragraph::new(line).style(st), r);
        app.hits.push(UiHit {
            rect: r,
            action: action(k),
        });
    }
}

fn empty_hint(f: &mut Frame, app: &mut App, area: Rect, text: &str) {
    put(f, app, area.x + 1, area.y, text, dim(), None);
}

/// The registered silences as a table: a total-duration line, the header and
/// one row per silence. Rows show `HH:MM:SS`-style start/end (via
/// `Silence::start_text`) and the raw duration in seconds to three decimals,
/// as in the TODO example (`01:00:26  01:00:32  8.222`). The top line sums the
/// Duration column so the whole gap length is visible at a glance. Selection
/// and scrolling work like the queue/recent lists: `j/k` move, `Enter` seeks
/// to the row.
fn draw_silences_table(f: &mut Frame, app: &mut App, area: Rect, focused: bool) {
    if area.height == 0 {
        return;
    }
    put_line(
        f,
        app,
        area.x,
        area.y,
        Line::from(vec![
            sp("  Total silence duration: ", dim()),
            sp(total_silence_text(&app.panels.silences), fg(app.theme.fg)),
        ]),
        None,
    );
    if area.height == 1 {
        return;
    }
    let head = Line::from(sp("  silence start | silence end | Duration", dim()));
    f.render_widget(
        Paragraph::new(head),
        Rect::new(area.x, area.y + 1, area.width, 1),
    );
    if app.panels.silences.is_empty() {
        empty_hint(
            f,
            app,
            Rect::new(
                area.x,
                area.y + 2,
                area.width,
                area.height.saturating_sub(2),
            ),
            "No silences registered. Run silence-detect to find them.",
        );
        return;
    }
    let list = Rect::new(
        area.x,
        area.y + 2,
        area.width,
        area.height.saturating_sub(2),
    );
    let selected = app
        .panels
        .silences_selected
        .min(app.panels.silences.len() - 1);
    let items = app
        .panels
        .silences
        .iter()
        .map(|silence| {
            Line::from(vec![sp(
                format!(
                    "  {:>11}  {:>11}  {:>8}",
                    silence.start_text(),
                    silence.end_text(),
                    silence.duration_text()
                ),
                fg(app.theme.fg),
            )])
        })
        .collect();
    draw_list(
        f,
        app,
        list,
        items,
        selected,
        focused,
        UiAction::SilenceItem,
    );
}

fn draw_status_pane(f: &mut Frame, app: &mut App, area: Rect) {
    let u = app.util;
    let mut tabs = vec![
        (
            format!("ⓘ {}", UtilTab::Status.title()),
            u == UtilTab::Status,
            UiAction::Util(UtilTab::Status),
        ),
        (
            format!("☰ {} ({})", UtilTab::Queue.title(), app.panels.queue.len()),
            u == UtilTab::Queue,
            UiAction::Util(UtilTab::Queue),
        ),
        (
            format!(
                "◑ {} ({})",
                UtilTab::Silences.title(),
                app.panels.silences.len()
            ),
            u == UtilTab::Silences,
            UiAction::Util(UtilTab::Silences),
        ),
    ];
    if app.layout.show_log {
        tabs.push((
            format!("◷ {} ({})", UtilTab::Log.title(), app.view.messages.len()),
            u == UtilTab::Log,
            UiAction::Util(UtilTab::Log),
        ));
    }
    let Some(inner) = pane_shell(f, app, PaneId::Status, area, tabs, vec![]) else {
        return;
    };
    let inner = Rect::new(
        inner.x + 1,
        inner.y,
        inner.width.saturating_sub(2),
        inner.height,
    );
    let focused = app.panels.focus == Pane::Status;

    match u {
        UtilTab::Status => {
            let mc = mode_colour(app.view.mode);
            let last_action = app
                .view
                .last_action
                .clone()
                .unwrap_or_else(|| "none".to_string());
            let message = app.view.last_message().unwrap_or("none").to_string();
            let extension = if app.view.extension_connected {
                app.view
                    .last_extension_request
                    .clone()
                    .unwrap_or_else(|| "waiting for Writer".to_string())
            } else {
                "not listening".to_string()
            };
            let rows: Vec<Line<'static>> = vec![
                Line::from(vec![
                    sp("Mode:       ", dim()),
                    sp(format!(" {} ", app.view.mode.label()), chip(mc)),
                    sp("   Last action: ", dim()),
                    sp(last_action, fg(YELLOW)),
                ]),
                Line::from(vec![
                    sp("State:      ", dim()),
                    sp(app.view.state_label().to_string(), fg(CYAN)),
                    sp(
                        format!("   {:.2}x · {}", app.view.rate, app.view.eq_label()),
                        dim(),
                    ),
                ]),
                Line::from(vec![
                    sp("Extension:  ", dim()),
                    sp(extension, fg(app.theme.fg)),
                ]),
                Line::from(vec![
                    sp("Message:    ", dim()),
                    sp(message, fg(app.theme.fg)),
                ]),
                Line::from(""),
                Line::from(vec![
                    sp("Panes:      ", dim()),
                    sp(
                        format!(
                            "{} / {}",
                            if app.pane(Pane::Status).visible {
                                "status"
                            } else {
                                "—"
                            },
                            if app.pane(Pane::Recent).visible {
                                "recent"
                            } else {
                                "—"
                            },
                        ),
                        fg(app.theme.fg),
                    ),
                ]),
            ];
            let n = rows.len() as u16;
            f.render_widget(Paragraph::new(rows), inner);
            if inner.height > n + 1 {
                let y = inner.bottom() - 1;
                let mut x = inner.x;
                x += put(f, app, x, y, " ? ", keycap(), Some(UiAction::ToggleHelp)) + 1;
                x += put(f, app, x, y, "for help", dim(), None) + 2;
                x += put(f, app, x, y, " : ", keycap(), Some(UiAction::OpenPalette)) + 1;
                put(f, app, x, y, "for command menu", dim(), None);
            }
        }
        UtilTab::Queue => {
            let indices = app.queue_indices();
            if indices.is_empty() {
                let hint = if app.search_filter.is_some() {
                    "no queue entries match the filter"
                } else {
                    "Queue is empty. Press Q to add the current file."
                };
                empty_hint(f, app, inner, hint);
            } else {
                let selected = app.panels.queue_selected.min(indices.len() - 1);
                let items = indices
                    .iter()
                    .enumerate()
                    .map(|(row, source)| {
                        let entry = &app.panels.queue[*source];
                        let status = entry
                            .status
                            .map(|status| status.label())
                            .unwrap_or_else(|| "new".to_string());
                        let current = app.panels.queue_position > 0
                            && *source == app.panels.queue_position.saturating_sub(1);
                        {
                            let mut spans = vec![
                                sp(format!("{:>2}  ", row + 1), dim()),
                                sp(if current { "▶ " } else { "  " }, fg(BLUE)),
                                sp(format!("{status:<12} "), fg(YELLOW)),
                                sp(
                                    entry.filename.to_string_lossy().to_string(),
                                    fg(app.theme.fg),
                                ),
                            ];
                            if let Some(chip) = app.client_chip(entry.client_id) {
                                spans.push(sp(format!("  {chip}"), dim()));
                            }
                            Line::from(spans)
                        }
                    })
                    .collect();
                draw_list(f, app, inner, items, selected, focused, UiAction::QueueItem);
            }
        }
        UtilTab::Silences => {
            draw_silences_table(f, app, inner, focused);
        }
        UtilTab::Log => {
            if app.view.messages.is_empty() {
                empty_hint(f, app, inner, "No messages yet.");
            } else {
                let height = inner.height as usize;
                let offset = app.panels.log_offset.min(app.view.messages.len());
                let end = app.view.messages.len().saturating_sub(offset);
                let start = end.saturating_sub(height);
                for (row, index) in (start..end).enumerate() {
                    let message = &app.view.messages[index];
                    let (t, rest) = message.split_at(5.min(message.len()));
                    let line = Line::from(vec![
                        sp(t.to_string(), dim()),
                        sp(rest.to_string(), fg(app.theme.fg)),
                    ]);
                    let rect = Rect::new(inner.x, inner.y + row as u16, inner.width, 1);
                    f.render_widget(Paragraph::new(line), rect);
                    app.hits.push(UiHit {
                        rect,
                        action: UiAction::LogItem(index),
                    });
                }
            }
        }
    }
}

fn draw_recent_pane(f: &mut Frame, app: &mut App, area: Rect) {
    let tabs = vec![(
        "◷ Recent Files".to_string(),
        true,
        UiAction::FocusPane(PaneId::Recent),
    )];
    let Some(inner) = pane_shell(f, app, PaneId::Recent, area, tabs, vec![]) else {
        return;
    };
    let inner = Rect::new(
        inner.x + 1,
        inner.y,
        inner.width.saturating_sub(2),
        inner.height,
    );
    if app.panels.recent.is_empty() {
        return empty_hint(f, app, inner, "No recent files.");
    }
    let indices = app.recent_indices();
    if indices.is_empty() {
        return empty_hint(f, app, inner, "No recent files match the filter.");
    }
    let selected = app.panels.recent_selected.min(indices.len() - 1);
    let current = app.view.file.clone();
    // Leave room for the dim `#id Name` chip only when a visible row uses
    // it; fully unassigned lists keep their full width.
    let has_chip = indices.iter().any(|index| {
        app.client_chip(app.panels.recent[*index].client_id)
            .is_some()
    });
    let w = inner
        .width
        .saturating_sub(if has_chip { 12 + 16 } else { 12 }) as usize;
    let items = indices
        .iter()
        .map(|index| {
            let entry = &app.panels.recent[*index];
            let on = current.as_deref() == Some(entry.filename.to_string_lossy().as_ref());
            {
                let mut spans = vec![
                    sp(
                        if on { "▶ " } else { "▫ " },
                        fg(if on { BLUE } else { DIM }),
                    ),
                    sp(format!("{:<8} ", entry.position), dim()),
                    sp(
                        fit(&file_name(&entry.filename), w),
                        fg(if on { CYAN } else { app.theme.fg }),
                    ),
                ];
                if let Some(chip) = app.client_chip(entry.client_id) {
                    spans.push(sp(format!("  {chip}"), dim()));
                }
                Line::from(spans)
            }
        })
        .collect();
    let focused = app.panels.focus == Pane::Recent;
    draw_list(
        f,
        app,
        inner,
        items,
        selected,
        focused,
        UiAction::RecentItem,
    );
}

// ───────────────────────────── other main tabs ─────────────────────────────

fn plain_frame(f: &mut Frame, app: &App, area: Rect, title: &str) -> Rect {
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(fg(app.theme.accent))
        .title(Line::from(vec![
            sp(" ", Style::new()),
            sp(title.to_string(), bold(app.theme.accent)),
            sp(" ", Style::new()),
        ]))
        .style(base());
    let inner = block.inner(area);
    f.render_widget(block, area);
    Rect::new(
        inner.x + 1,
        inner.y,
        inner.width.saturating_sub(2),
        inner.height,
    )
}

fn draw_files(f: &mut Frame, app: &mut App, area: Rect) {
    let inner = plain_frame(f, app, area, "Files");
    if inner.height < 2 {
        return;
    }
    let rows = app.file_rows();
    if rows.is_empty() {
        return empty_hint(f, app, inner, "No files yet. Use :open or e to browse.");
    }
    // Leave room for the dim `#id Name` chip only when a visible row uses
    // it; fully unassigned lists keep their full width.
    let has_chip = rows.iter().any(|row| row.client.is_some());
    let w = inner.width.saturating_sub(if has_chip {
        2 + 14 + 16 + 16
    } else {
        2 + 14 + 16
    }) as usize;
    let head = Line::from(vec![sp(
        format!("  {} {:>12}  {}", fit("NAME", w), "POSITION", "STATUS"),
        dim(),
    )]);
    f.render_widget(
        Paragraph::new(head),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    let items = rows
        .iter()
        .map(|row| {
            let mut spans = vec![
                sp(if row.current { "▶ " } else { "  " }, fg(BLUE)),
                sp(
                    fit(&row.name, w),
                    fg(if row.current { CYAN } else { app.theme.fg }),
                ),
                sp(format!(" {:>12}  ", row.position), fg(app.theme.fg)),
                sp(row.status.clone(), fg(YELLOW)),
            ];
            if let Some(client) = &row.client {
                spans.push(sp(
                    format!("  #{} {}", client.client_id, client.name),
                    dim(),
                ));
            }
            Line::from(spans)
        })
        .collect();
    let selected = app.files_selected.min(rows.len() - 1);
    let list = Rect::new(inner.x, inner.y + 1, inner.width, inner.height - 1);
    draw_list(f, app, list, items, selected, true, UiAction::FileItem);
}

fn draw_settings(f: &mut Frame, app: &mut App, area: Rect) {
    let inner = plain_frame(f, app, area, "Settings");
    let settings = app.settings();
    let items = settings
        .iter()
        .map(|setting| {
            Line::from(vec![
                sp(
                    if setting.on { "[x] " } else { "[ ] " },
                    fg(if setting.on { GREEN } else { DIM }),
                ),
                sp(setting.label.to_string(), fg(app.theme.fg)),
            ])
        })
        .collect();
    let selected = app.settings_selected.min(settings.len().saturating_sub(1));
    draw_list(f, app, inner, items, selected, true, UiAction::SettingItem);
}

fn draw_about(f: &mut Frame, app: &mut App, area: Rect) {
    let inner = plain_frame(f, app, area, "About");
    let sw = |c| sp("  ", Style::new().bg(c));
    let lines = vec![
        Line::from(sp(
            "Stenora · transcription workspace",
            bold(app.theme.accent),
        )),
        Line::from(sp("ratatui 0.29 · Tokyo Night", dim())),
        Line::from(""),
        Line::from(sp(
            "Playback always visible. Diagnostics stay quiet.",
            fg(app.theme.fg),
        )),
        Line::from(""),
        Line::from(vec![
            sw(BG),
            sw(app.theme.border),
            sw(app.theme.accent),
            sw(app.theme.blue),
            sw(app.theme.cyan),
            sw(YELLOW),
            sw(GREEN),
        ]),
        Line::from(""),
        Line::from(vec![
            sp("Press ", dim()),
            sp(" ? ", keycap()),
            sp(" for keys, ", dim()),
            sp(" : ", keycap()),
            sp(" for the command palette, ", dim()),
            sp(" 1-4 / gt ", keycap()),
            sp(" for tabs, ", dim()),
            sp(" j/k ", keycap()),
            sp(" to move.", dim()),
        ]),
    ];
    f.render_widget(Paragraph::new(lines), inner);
}

// ───────────────────────────── footer ─────────────────────────────

fn draw_footer(f: &mut Frame, app: &mut App, area: Rect) {
    let y = area.y;
    let name = app.view.mode.label();
    let color = mode_colour(app.view.mode);
    let mut x = area.x + 1;
    x += put(
        f,
        app,
        x,
        y,
        &format!(" {name} "),
        chip(color),
        Some(UiAction::EditMode),
    ) + 2;

    // The which-key line owns the footer while a prefix is in progress.
    if let Some(pending) = app.which_key_hint() {
        let avail = area.right().saturating_sub(x + 2) as usize;
        let text = fit(&pending, avail.max(1));
        put(f, app, x + 1, y, &text, fg(YELLOW), None);
        return;
    }

    // right side: ● Ready, then the pane eyes from right to left
    let mut rx = area.right().saturating_sub(1);
    put_right(
        f,
        app,
        &mut rx,
        x,
        y,
        Line::from(vec![sp("● ", fg(GREEN)), sp("Ready", fg(app.theme.fg))]),
        None,
    );
    rx = rx.saturating_sub(2);
    for p in PaneId::ALL.iter().rev() {
        let s = app.pane(*p);
        let (icon, st) = if s.visible && !app.minimal {
            ("◉", fg(CYAN))
        } else {
            ("○", dim())
        };
        let line = Line::from(vec![
            sp(format!("{icon} "), st),
            sp(
                p.title().to_string(),
                if s.visible { fg(app.theme.fg) } else { dim() },
            ),
        ]);
        if put_right(
            f,
            app,
            &mut rx,
            x,
            y,
            line,
            Some(UiAction::ToggleVisible(*p)),
        ) {
            rx = rx.saturating_sub(2);
        }
    }

    // context hints in whatever room is left
    let hints: Vec<(&str, &str, Option<UiAction>)> = match app.view.mode {
        Mode::Normal => match app.global {
            GlobalTab::Transcription => vec![
                ("Space", "Play/Pause", Some(UiAction::PlayPause)),
                ("s", "Stop", Some(UiAction::Stop)),
                ("H/L", "Seek", None),
                ("j/k", "Move", None),
                ("Tab", "Pane", Some(UiAction::NextPane)),
                ("F1-F3", "Panes", None),
                (":", "Command", Some(UiAction::OpenPalette)),
                ("?", "Help", Some(UiAction::ToggleHelp)),
                ("q", "Quit", None),
            ],
            GlobalTab::Files => vec![
                ("j/k", "Move", None),
                ("Enter", "Open", None),
                ("d", "Remove", None),
                ("1-4", "Tabs", None),
                (":", "Command", Some(UiAction::OpenPalette)),
                ("?", "Help", Some(UiAction::ToggleHelp)),
            ],
            GlobalTab::Settings => vec![
                ("Enter", "Toggle", None),
                ("j/k", "Move", None),
                ("1-4", "Tabs", None),
                (":", "Command", Some(UiAction::OpenPalette)),
                ("?", "Help", Some(UiAction::ToggleHelp)),
            ],
            GlobalTab::About => vec![
                ("1-4", "Tabs", None),
                (":", "Command", Some(UiAction::OpenPalette)),
                ("?", "Help", Some(UiAction::ToggleHelp)),
                ("q", "Quit", None),
            ],
        },
        Mode::Insert => vec![
            ("Esc", "Normal", None),
            ("^T", "Timestamp", Some(UiAction::StampLine)),
            ("F5", "Play/Pause", Some(UiAction::PlayPause)),
        ],
        Mode::Visual => vec![("Esc", "Normal", None)],
        Mode::Search => vec![("Enter", "Apply", None), ("Esc", "Close", None)],
        Mode::Command => vec![
            ("Enter", "Run", None),
            ("Tab", "Complete", None),
            ("Esc", "Close", None),
        ],
    };
    let limit = rx.saturating_sub(1);
    for (k, label, act) in hints {
        let key = Line::from(sp(format!(" {k} "), keycap()));
        let lab = Line::from(sp(label, dim()));
        let need = key.width() as u16 + 1 + lab.width() as u16 + 1;
        if x + need > limit {
            break;
        }
        place(f, app, &mut x, limit, y, key, act);
        place(f, app, &mut x, limit, y, lab, act);
        x += 1;
    }
}

// ───────────────────────────── overlays ─────────────────────────────

fn overlay_block(f: &mut Frame, app: &App, r: Rect, title: &str) -> Rect {
    f.render_widget(Clear, r);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(fg(app.theme.accent))
        .title(Line::from(vec![sp(
            format!(" {title} "),
            bold(app.theme.accent),
        )]))
        .style(base());
    let inner = block.inner(r);
    f.render_widget(block, r);
    Rect::new(
        inner.x + 1,
        inner.y,
        inner.width.saturating_sub(2),
        inner.height,
    )
}

fn draw_palette(f: &mut Frame, app: &mut App, area: Rect) {
    app.hits.clear(); // the palette is modal: clicks outside it close it
    let r = centered(area, 72, 16);
    app.palette_rect = Some(r);
    let inner = overlay_block(f, app, r, "Command palette");
    if inner.height < 3 {
        return;
    }
    let q = app.command_text().to_string();
    let mode = if app.palette_normal {
        " NORMAL "
    } else {
        " INSERT "
    };
    let prefix = format!(": {mode}");
    put_line(
        f,
        app,
        inner.x,
        inner.y,
        Line::from(vec![
            sp(prefix.clone(), bold(YELLOW)),
            sp(q.clone(), fg(app.theme.fg)),
        ]),
        None,
    );
    if !app.palette_normal {
        f.set_cursor_position((
            inner.x + prefix.chars().count() as u16 + q.chars().count() as u16,
            inner.y,
        ));
    }
    f.render_widget(
        Paragraph::new(Line::from(sp(
            "─".repeat(inner.width as usize),
            fg(app.theme.border),
        ))),
        Rect::new(inner.x, inner.y + 1, inner.width, 1),
    );

    let hint = if app.palette_normal {
        "j/k scroll · i insert · enter select/run · esc close"
    } else {
        "type to write · enter select/run · esc normal (j/k scroll, esc close)"
    };
    let items = app.palette_items();
    let list_h = inner.height.saturating_sub(3);
    let list = Rect::new(inner.x, inner.y + 2, inner.width, list_h);
    if items.is_empty() {
        put(f, app, list.x, list.y, "No matching commands", dim(), None);
        put(f, app, list.x, list.y + list_h, hint, dim(), None);
        return;
    }
    let (command_w, description_w) = palette_column_widths(&items, inner.width as usize);
    let lines: Vec<Line<'static>> = items
        .iter()
        .map(|c| {
            Line::from(vec![
                sp(fit(&c.value, command_w), fg(app.theme.fg)),
                sp(fit(&c.description, description_w), dim()),
            ])
        })
        .collect();
    let sel_i = app.completion_index.unwrap_or(0).min(items.len() - 1);
    draw_list(f, app, list, lines, sel_i, true, UiAction::PaletteItem);
    put(f, app, list.x, list.y + list_h, hint, dim(), None);
}

fn draw_search(f: &mut Frame, app: &mut App, area: Rect) {
    let width = (area.width * 90 / 100).max(20).min(area.width);
    let r = Rect::new(area.x + (area.width - width) / 2, area.y + 2, width, 3);
    f.render_widget(Clear, r);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(fg(CYAN))
        .title(Line::from(sp(" Search ", bold(CYAN))))
        .style(base());
    let inner = block.inner(r);
    f.render_widget(block, r);
    let text = app.search.text().to_string();
    let cursor = app.search.cursor().min(text.len());
    let line = Line::from(vec![
        sp("/", bold(CYAN)),
        sp(text[..cursor].to_string(), fg(app.theme.fg)),
        sp("|", bold(CYAN)),
        sp(text[cursor..].to_string(), fg(app.theme.fg)),
        sp("    enter apply   esc cancel", dim()),
    ]);
    f.set_cursor_position((inner.x + 1 + cursor as u16, inner.y));
    f.render_widget(Paragraph::new(line), inner);
}

fn draw_browser(f: &mut Frame, app: &mut App, area: Rect) {
    if app.browser.is_none() {
        return;
    }
    app.hits.clear();
    let r = centered(area, 78, area.height * 3 / 4);
    app.browser_rect = Some(r);
    let title = format!(
        "Files · {}",
        app.browser
            .as_ref()
            .map(|browser| browser.directory.display().to_string())
            .unwrap_or_default()
    );
    let inner = overlay_block(f, app, r, &title);
    if inner.height == 0 {
        return;
    }
    let Some(browser) = app.browser.as_ref() else {
        return;
    };
    let height = usize::from(inner.height);
    let start = browser.window_start(height);
    let error = browser.error.clone();
    let selected = browser.selected;
    let blue = app.theme.blue;
    let primary = app.theme.fg;
    let entries: Vec<Line<'static>> = browser
        .entries
        .iter()
        .map(|entry| {
            let suffix = if entry.is_dir { "/" } else { "" };
            Line::from(vec![
                sp(if entry.is_dir { "▸ " } else { "  " }, fg(DIM)),
                sp(
                    format!("{}{suffix}", entry.name),
                    fg(if entry.is_dir { blue } else { primary }),
                ),
            ])
        })
        .collect();
    if let Some(error) = error.as_deref() {
        put(f, app, inner.x, inner.y, error, fg(Color::Red), None);
    }
    let error_rows = u16::from(error.is_some());
    let list = Rect::new(
        inner.x,
        inner.y + error_rows,
        inner.width,
        inner.height.saturating_sub(error_rows),
    );
    let h = list.height as usize;
    let top = start.min(entries.len());
    for (row, (index, line)) in entries
        .into_iter()
        .enumerate()
        .skip(top)
        .take(h)
        .enumerate()
    {
        let rect = Rect::new(list.x, list.y + row as u16, list.width, 1);
        let st = if index == selected {
            sel()
        } else {
            Style::new()
        };
        f.render_widget(Paragraph::new(line).style(st), rect);
        app.hits.push(UiHit {
            rect,
            action: UiAction::BrowserItem(index),
        });
    }
}

fn draw_stamps(f: &mut Frame, app: &mut App, area: Rect) {
    app.hits.clear();
    let Some(overlay) = app.stamps.clone() else {
        return;
    };
    let current_ms = app.view.position_ms;
    let (lines, title) = match app.stamp_form.clone() {
        Some(form) => {
            let lines = super::stamps::form_lines(&form, current_ms);
            let title = super::stamps::title(&form);
            (lines, title)
        }
        None => (
            vec![
                Line::from(format!("stamps: {} — asking the engine…", overlay.kind)),
                Line::from(""),
                Line::from("esc close · j/k move · d delete shown style".to_string()),
            ],
            format!("Stamps · {}", overlay.kind),
        ),
    };
    let title = match &app.current_client {
        Some(client) => format!("{title} · #{} {}", client.client_id, client.name),
        None => title,
    };
    let r = centered(area, 84, (lines.len() as u16 + 4).min(area.height));
    app.stamps_rect = Some(r);
    let inner = overlay_block(f, app, r, &title);
    if inner.height == 0 {
        return;
    }
    let visible: Vec<Line<'static>> = lines.into_iter().take(inner.height as usize).collect();
    f.render_widget(Paragraph::new(visible), inner);
}

fn draw_clients(f: &mut Frame, app: &mut App, area: Rect) {
    app.hits.clear();
    let (lines, title) = match app.client_form.clone() {
        Some(form) => {
            let lines = super::clients::form_lines(&form);
            (lines, "Clients".to_string())
        }
        None => (
            vec![
                Line::from("clients: — asking the engine…".to_string()),
                Line::from("esc close · j/k move · d delete selected".to_string()),
            ],
            "Clients".to_string(),
        ),
    };
    let r = centered(area, 84, (lines.len() as u16 + 4).min(area.height));
    app.clients_rect = Some(r);
    let inner = overlay_block(f, app, r, &title);
    if inner.height == 0 {
        return;
    }
    let visible: Vec<Line<'static>> = lines.into_iter().take(inner.height as usize).collect();
    f.render_widget(Paragraph::new(visible), inner);
}

fn draw_help(f: &mut Frame, app: &mut App, area: Rect) {
    app.hits.clear();
    let rows = help_lines(app);
    let query = app.help_search_query().to_string();
    let searching = app.help_searching();
    let (rows, matches) = filter_help_lines(rows, &query);
    let search_row = u16::from(searching || !query.is_empty());
    let r = centered(
        area,
        84,
        (rows.len() as u16 + search_row + 4).min(area.height),
    );
    app.help_rect = Some(r);
    let inner = overlay_block(f, app, r, "Keyboard");
    if inner.height == 0 {
        return;
    }
    let (search_rect, list_rect) = if search_row > 0 && inner.height > 0 {
        (
            Some(Rect::new(inner.x, inner.y, inner.width, 1)),
            Rect::new(
                inner.x,
                inner.y + 1,
                inner.width,
                inner.height.saturating_sub(1),
            ),
        )
    } else {
        (None, inner)
    };
    if let Some(rect) = search_rect {
        draw_help_search_line(f, app, rect, &query, matches, searching);
    }
    if list_rect.height == 0 {
        return;
    }
    let scroll = app
        .help
        .as_ref()
        .map(|help| help.scroll)
        .unwrap_or(0)
        .min(rows.len().saturating_sub(1));
    let visible: Vec<Line<'static>> = rows
        .into_iter()
        .skip(scroll)
        .take(list_rect.height as usize)
        .collect();
    f.render_widget(Paragraph::new(visible), list_rect);
}

fn draw_help_search_line(
    f: &mut Frame,
    app: &App,
    rect: Rect,
    query: &str,
    matches: usize,
    searching: bool,
) {
    let count = if query.is_empty() {
        String::new()
    } else {
        format!("{matches} match{}   ", if matches == 1 { "" } else { "es" })
    };
    let hint = if searching {
        "enter apply   esc cancel"
    } else {
        "/ edit   esc clear"
    };
    if searching {
        let help = app.help.as_ref();
        let text = help.map(|help| help.search.text()).unwrap_or(query);
        let cursor = help.map(|help| help.search.cursor()).unwrap_or(text.len());
        let cursor = cursor.min(text.len());
        let line = Line::from(vec![
            sp("/", bold(CYAN)),
            sp(text[..cursor].to_string(), fg(app.theme.fg)),
            sp("|", bold(CYAN)),
            sp(text[cursor..].to_string(), fg(app.theme.fg)),
            sp(format!("    {count}{hint}"), dim()),
        ]);
        f.set_cursor_position((rect.x + 1 + cursor as u16, rect.y));
        f.render_widget(Paragraph::new(line), rect);
    } else {
        let line = Line::from(vec![
            sp("/", bold(CYAN)),
            sp(query.to_string(), fg(app.theme.fg)),
            sp(format!("    {count}{hint}"), dim()),
        ]);
        f.render_widget(Paragraph::new(line), rect);
    }
}

/// Case-insensitive substring filter over help lines: keeps matching body
/// lines plus the heading governing each match (so context survives), drops
/// blank lines, and highlights every occurrence. Returns the filtered lines
/// and the number of matching body lines.
fn filter_help_lines(rows: Vec<Line<'static>>, query: &str) -> (Vec<Line<'static>>, usize) {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return (rows, 0);
    }
    let is_heading = |line: &Line<'static>| {
        let text = line.to_string();
        !text.is_empty() && !text.starts_with(' ')
    };
    let matches = |line: &Line<'static>| line.to_string().to_lowercase().contains(&needle);
    // A heading survives iff a body line under it matches.
    let mut keep_heading = vec![false; rows.len()];
    let mut current: Option<usize> = None;
    for (index, line) in rows.iter().enumerate() {
        if is_heading(line) {
            current = Some(index);
        } else if matches(line) {
            if let Some(heading) = current {
                keep_heading[heading] = true;
            }
        }
    }
    let mut matches_count = 0;
    let mut out: Vec<Line<'static>> = Vec::new();
    for (index, line) in rows.into_iter().enumerate() {
        let text = line.to_string();
        if is_heading(&line) {
            if keep_heading[index] {
                out.push(line);
            }
        } else if matches(&line) {
            matches_count += 1;
            out.push(highlight_line(text, &needle));
        }
    }
    (out, matches_count)
}

/// Rebuild one help line with every case-insensitive occurrence of `needle`
/// (already lowercased) shown in the highlight chip.
fn highlight_line(text: String, needle: &str) -> Line<'static> {
    let lower = text.to_lowercase();
    // Lowercasing can change byte lengths for a few code points; then the
    // offsets into the original text would be wrong, so skip highlighting.
    if lower.len() != text.len() || needle.len() != needle.to_lowercase().len() {
        return Line::from(sp(text, fg(FG)));
    }
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut start = 0;
    while let Some(found) = lower[start..].find(needle) {
        let at = start + found;
        if at > start {
            spans.push(sp(text[start..at].to_string(), fg(FG)));
        }
        spans.push(sp(text[at..at + needle.len()].to_string(), chip(YELLOW)));
        start = at + needle.len();
    }
    if start < text.len() {
        spans.push(sp(text[start..].to_string(), fg(FG)));
    }
    if spans.is_empty() {
        spans.push(sp(text, fg(FG)));
    }
    Line::from(spans)
}

/// Number of lines in the help content, used to bound scrolling.
/// With a search filter active this is the filtered count.
pub(crate) fn help_line_count(app: &App) -> usize {
    let rows = help_lines(app);
    filter_help_lines(rows, app.help_search_query()).0.len()
}

fn help_lines(app: &App) -> Vec<Line<'static>> {
    let heading = |text: &'static str| Line::from(sp(text, bold(app.theme.accent)));
    let body = |text: String| Line::from(sp(text, fg(app.theme.fg)));
    let hint = |text: String| Line::from(sp(text, dim()));

    let mut lines = vec![
        heading("TABS"),
        body("  1 / 2 / 3 / 4        Transcription · Files · Settings · About".to_string()),
        body("  gt / gT              next / previous tab".to_string()),
        body("  click the header     every tab is also a footer and palette action".to_string()),
        body(String::new()),
        heading("WORKSPACE"),
        body("  tab / shift+tab      cycle the visible panes".to_string()),
        body("  F1 / F2              show or hide Status · Recent".to_string()),
        body("  c (or ctrl+b)        collapse or expand the focused pane".to_string()),
        body("  M (or ctrl+m)        minimal playback-only view".to_string()),
        body("  h / l, left/right    previous / next sub-tab (or tab outside Transcription)".to_string()),
        body(String::new()),
        heading("PANES"),
        body("  j / k, up / down     move the cursor in tabs, panes and lists".to_string()),
        body("  gg / G               first / last row".to_string()),
        body("  ctrl+d / ctrl+u      half-page down / up".to_string()),
        body("  n / N                next / previous row".to_string()),
        body("  enter                open a queue/recent/file row, toggle a setting".to_string()),
        body("  d / delete           remove the selected queue entry".to_string()),
        body("  :browse              open the keyboard file browser".to_string()),
        body("  R                    reload the queue and recent lists".to_string()),
        body("  ctrl+t               mouse capture on/off".to_string()),
        body(String::new()),
        heading("MODES"),
        body("  NORMAL   transport, panes and prefixes".to_string()),
        body("  INSERT   text entry for the Writer document".to_string()),
        body("  VISUAL   selection mode".to_string()),
        body("  COMMAND  : command palette".to_string()),
        body("  SEARCH   / filter the queue, recent and file lists".to_string()),
        body(String::new()),
        heading("HELP SEARCH"),
        body("  / or ctrl+f        search this help (case-insensitive, live filter + highlight)".to_string()),
        body("  enter / esc        enter applies the filter, esc cancels and clears it".to_string()),
        body("  esc (filter shown) clear the filter; esc again closes help".to_string()),
        body(String::new()),
        heading("COMMAND PALETTE"),
        body("  insert mode       type; enter accepts the highlighted suggestion, then enter again runs it".to_string()),
        body("  esc               insert -> palette normal".to_string()),
        body("  normal mode       j/k or up/down scroll suggestions, i returns to insert, esc closes".to_string()),
        body(String::new()),
        heading("FILE BROWSER"),
        body("  j/k or up/down    move    enter or l  open a directory or choose a file".to_string()),
        body("  h or left         parent  .          toggle dotfiles".to_string()),
        body("  a                 add the selected file to the queue".to_string()),
        body("  esc or q          close".to_string()),
        body(String::new()),
        heading("STAMPS"),
        body("  :stamps [kind]    edit the resolved timestamp format for standard, unclear, unclearends, user1, user2 or user3".to_string()),
        body("  :stamps delete ID delete a custom style (style 0 is never deletable)".to_string()),
        body("  j/k in overlay    revisit a field · d delete shown custom style · esc close".to_string()),
        body("  j/k in form       focus a field · i edit · enter commit/save · esc abandon · u use-now · a assign-to-client".to_string()),
        body(String::new()),
        heading("CLIENTS"),
        body("  :clients          list, add, rename or delete clients (stamp-context markers only)".to_string()),
        body("  j/k in overlay    move · i edit name · r rename · d delete (y/Enter confirms inline) · esc close".to_string()),
        body("  C                 cycle the focused Files/Queue row's client (last cycles to unassigned)".to_string()),
        body("  :client assign    assign files to a client: :client assign <id/name> <file>...".to_string()),
        body("  :client unassign  unassign files: :client unassign <file>...".to_string()),
        body(String::new()),
        heading("MOUSE"),
        body("  click tabs, buttons, rows and pane headers".to_string()),
        body("  click the deck        seek; click the volume bar to set volume".to_string()),
        body("  wheel                 scroll the pane under the pointer".to_string()),
        body("  Every pointer action has a keyboard or palette equivalent.".to_string()),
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
    lines.push(hint(
        "  Bare position/% seeks: :12:30, :50%. Quotes keep paths with spaces: :open \"a file.flac\"."
            .to_string(),
    ));
    lines
}

fn file_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string())
}
