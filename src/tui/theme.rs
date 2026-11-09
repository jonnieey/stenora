//! Tokyo Night palette and the small style vocabulary the renderer uses.
//!
//! The interface reference (`ui.rs`) names colours directly. Keeping the same
//! vocabulary here makes the renderer read like the reference while still
//! letting `tui.toml` override the accent, border and body colour.

use ratatui::style::{Color, Modifier, Style};

use crate::config::ColourConfig;

pub const BG: Color = Color::Rgb(26, 27, 38);
pub const BORDER: Color = Color::Rgb(59, 66, 97);
pub const FG: Color = Color::Rgb(192, 202, 245);
pub const DIM: Color = Color::Rgb(86, 95, 137);
pub const PURPLE: Color = Color::Rgb(187, 154, 247);
pub const FIELD_ACCENT: Color = Color::Rgb(187, 154, 247);
pub const BLUE: Color = Color::Rgb(122, 162, 247);
pub const CYAN: Color = Color::Rgb(125, 207, 255);
pub const YELLOW: Color = Color::Rgb(224, 175, 104);
pub const GREEN: Color = Color::Rgb(158, 206, 106);
pub const WAVE_OFF: Color = Color::Rgb(65, 72, 104);
pub const SELECTED: Color = Color::Rgb(41, 46, 66);

/// The resolved theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub accent: Color,
    pub panel: Color,
    pub text_on_light: Color,
    pub text_on_dark: Color,
    /// Palette roles used by the reference interface.
    pub bg: Color,
    pub border: Color,
    pub fg: Color,
    pub dim: Color,
    pub purple: Color,
    pub blue: Color,
    pub cyan: Color,
    pub yellow: Color,
    pub green: Color,
    pub wave_off: Color,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            accent: PURPLE,
            panel: BORDER,
            text_on_light: BG,
            text_on_dark: FG,
            bg: BG,
            border: BORDER,
            fg: FG,
            dim: DIM,
            purple: PURPLE,
            blue: BLUE,
            cyan: CYAN,
            yellow: YELLOW,
            green: GREEN,
            wave_off: WAVE_OFF,
        }
    }
}

impl From<&ColourConfig> for Theme {
    fn from(colours: &ColourConfig) -> Self {
        let accent = parse_colour(&colours.accent);
        let panel = parse_colour(&colours.panel);
        let text_on_dark = parse_colour(&colours.text_on_dark);
        Self {
            accent,
            panel,
            text_on_light: parse_colour(&colours.text_on_light),
            text_on_dark,
            purple: accent,
            border: panel,
            fg: text_on_dark,
            ..Self::default()
        }
    }
}

/// Map a configured colour name to a terminal colour.
///
/// Accepts `#rrggbb` hex (the Tokyo Night defaults in `tui.toml`), the
/// usual colour names, and a bare 0-255 palette index. Unknown names fall
/// back to the terminal's default colour rather than failing: a typo in
/// `tui.toml` must never stop a transcription session.
fn parse_colour(name: &str) -> Color {
    let raw = name.trim();
    if let Some(hex) = parse_hex(raw) {
        return hex;
    }
    let name = raw.to_ascii_lowercase();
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
        // Legacy names from the pre-Tokyo-Night defaults. Still accepted so
        // an existing `tui.toml` keeps working, but no longer shipped.
        "goldenrod" => Color::Rgb(218, 165, 32),
        "orange" => Color::Rgb(255, 165, 0),
        "reset" | "default" => Color::Reset,
        _ => name
            .parse::<u8>()
            .map(Color::Indexed)
            .unwrap_or(Color::Reset),
    }
}

/// Parse `#rrggbb` as an RGB colour.
fn parse_hex(value: &str) -> Option<Color> {
    let value = value.strip_prefix('#')?;
    if value.len() != 6 || !value.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&value[0..2], 16).ok()?;
    let g = u8::from_str_radix(&value[2..4], 16).ok()?;
    let b = u8::from_str_radix(&value[4..6], 16).ok()?;
    Some(Color::Rgb(r, g, b))
}

pub fn base() -> Style {
    Style::default().bg(BG).fg(FG)
}

pub fn fg(color: Color) -> Style {
    Style::default().fg(color)
}

pub fn dim() -> Style {
    Style::default().fg(DIM)
}

pub fn bold(color: Color) -> Style {
    Style::default().fg(color).add_modifier(Modifier::BOLD)
}

pub fn chip(color: Color) -> Style {
    Style::default()
        .bg(color)
        .fg(BG)
        .add_modifier(Modifier::BOLD)
}

pub fn btn() -> Style {
    Style::default().fg(FG).bg(SELECTED)
}

pub fn sel() -> Style {
    Style::default()
        .bg(SELECTED)
        .fg(FG)
        .add_modifier(Modifier::BOLD)
}

pub fn keycap() -> Style {
    Style::default().bg(BORDER).fg(YELLOW)
}
