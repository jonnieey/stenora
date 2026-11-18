//! The `:stamps` overlay: one editable form for viewing and creating a
//! resolved style.
//!
//! Opening `:stamps [kind]` clones the resolved style into the form
//! ([`StampForm::from_resolution`], never a blank form). Edits stay local
//! until the user saves with `Enter`. There is no separate read-only view or
//! `n new` step; `d` deletes the shown style. Validation uses the same
//! field-name rules the store enforces, and a live preview renders on every
//! accepted edit. No modal dialogs: this is an overlay in the
//! browser/help family, reachable only from `:` commands.

use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use super::theme::{bold, btn, dim, fg, sel, DIM, FIELD_ACCENT, SELECTED};
use crate::style::{
    stamp_style_fields, validate_stamp_style, StampKind, StyleResolution, StyleType,
    STAMP_FIELD_NAMES,
};
use crate::time::Millis;
use crate::timestamp::{format_timestamp, StampStyle};

/// Friendly labels shown in the form, in schema order. No schema names
/// (`Stamp_prefix` etc.) ever render.
pub const FRIENDLY_LABELS: [&str; 13] = [
    "Prefix",
    "Suffix",
    "Delimiter",
    "Weight",
    "Slant",
    "Underline",
    "Font",
    "Font size",
    "Text colour",
    "Background",
    "Format",
    "H:M format",
    "Precision",
];

/// Common colours `space` cycles through on the colour fields (Text colour
/// and Background). The leading empty value is "no colour"; any custom hex
/// is still editable directly and the first `space` moves it to `#FFFFFF`.
pub const COLOUR_PRESETS: [&str; 13] = [
    "", "#FFFFFF", "#000000", "#FF0000", "#FFA500", "#FFFF00", "#00FF00", "#00FFFF", "#0000FF",
    "#FF00FF", "#808080", "#800080", "#FFC0CB",
];

/// Dim placeholder text shown inside `[ ]` when a text field is empty.
const PLACEHOLDERS: [Option<&str>; 13] = [
    Some("e.g. ("),
    Some("e.g. )"),
    Some("e.g. :"),
    None,
    None,
    None,
    Some("e.g. Arial"),
    Some("e.g. 0"),
    Some("e.g. #FFFFFF"),
    Some("e.g. #000000"),
    None,
    None,
    Some("e.g. 1"),
];

/// First focus index belonging to the Save group (`Use now` / `Assign to`).
pub const SAVE_FOCUS_START: usize = 13;

/// Total focus stops: 13 style fields plus `Use now` and `Assign to`.
pub const FOCUS_COUNT: usize = 15;

/// The three sample positions the preview renders at. The third sits above
/// one hour so the collapse-to-minutes rule stays visible.
pub const PREVIEW_POSITIONS_MS: [f64; 3] = [0.0, 0.0, 3_723_456.0];

/// Sample labels matching [`PREVIEW_POSITIONS_MS`].
pub fn preview_label(index: usize, current_ms: f64) -> String {
    match index {
        0 => format!("current ({})", Millis::new(current_ms).format_clock()),
        1 => "00:00".to_string(),
        _ => "1:02:03.456".to_string(),
    }
}

/// Preview stamps for a style at the current, zero and above-one-hour
/// positions. `current_ms` is the position used for the first entry.
pub fn preview_stamps(
    style: &StampStyle,
    current_ms: f64,
) -> Vec<(String, crate::timestamp::Stamp)> {
    let positions = [current_ms, PREVIEW_POSITIONS_MS[1], PREVIEW_POSITIONS_MS[2]];
    positions
        .iter()
        .enumerate()
        .map(|(index, position)| {
            (
                preview_label(index, current_ms),
                format_timestamp(Millis::new(*position), style),
            )
        })
        .collect()
}

/// The stamps overlay's kind marker. The form itself lives in
/// [`StampForm`]; the overlay only remembers which kind is open (for `d`
/// delete and command dispatch).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StampsOverlay {
    pub kind: StampKind,
}

impl StampsOverlay {
    pub fn new(kind: StampKind) -> Self {
        Self { kind }
    }
}

/// The clone-and-edit form for viewing and creating a custom format.
#[derive(Debug, Clone, PartialEq)]
pub struct StampForm {
    pub kind: StampKind,
    pub values: [String; 13],
    pub focus: usize,
    /// Whether this field is being text-edited (`true`) or navigated (`false`).
    pub editing: bool,
    /// Text buffer for the field currently being edited.
    pub edit_buffer: String,
    /// The buffer as it was when editing started (for `Esc` revert).
    pub edit_origin: String,
    pub use_now: bool,
    pub assign_client: Option<i64>,
    pub client_choices: Vec<(i64, String)>,
    pub error: Option<String>,
    /// Snapshot of `values` as last saved (dirty tracking).
    origin: [String; 13],
    /// Snapshot of the Save-group toggles as last saved.
    origin_use_now: bool,
    /// Snapshot of the Save-group assign as last saved.
    origin_assign: Option<i64>,
}

impl StampForm {
    /// Clone the resolved style into a form. `Style_type` is fixed to the
    /// kind by construction: the form never exposes it.
    pub fn from_resolution(
        kind: StampKind,
        resolution: &StyleResolution,
        client_choices: Vec<(i64, String)>,
    ) -> Self {
        let fields = stamp_style_fields(&resolution.style);
        let values = std::array::from_fn(|i| fields[i].1.clone());
        Self {
            kind,
            values: values.clone(),
            focus: 0,
            editing: false,
            edit_buffer: String::new(),
            edit_origin: String::new(),
            use_now: true,
            assign_client: None,
            client_choices,
            error: None,
            origin: values,
            origin_use_now: true,
            origin_assign: None,
        }
    }

    pub fn style_type(&self) -> StyleType {
        self.kind.style_type()
    }

    /// Whether `values` or the Save toggles differ from the loaded style
    /// (or the in-progress edit buffer differs from its origin).
    pub fn is_dirty(&self) -> bool {
        if self.editing && self.edit_buffer != self.edit_origin {
            return true;
        }
        self.values != self.origin
            || self.use_now != self.origin_use_now
            || self.assign_client != self.origin_assign
    }

    /// Refresh the origin snapshot after a successful save.
    pub fn mark_saved(&mut self) {
        self.origin = self.values.clone();
        self.origin_use_now = self.use_now;
        self.origin_assign = self.assign_client;
        self.error = None;
    }

    /// Whether the focused stop is in the Save group.
    pub fn is_save_field(&self) -> bool {
        self.focus >= SAVE_FOCUS_START
    }

    pub fn move_focus(&mut self, delta: isize) {
        self.focus = ((self.focus as isize + delta).rem_euclid(FOCUS_COUNT as isize)) as usize;
        self.error = None;
    }

    /// Begin editing the focused field (no-op on Save stops).
    pub fn begin_edit(&mut self) {
        if self.is_save_field() {
            return;
        }
        self.edit_buffer = self.values[self.focus].clone();
        self.edit_origin = self.values[self.focus].clone();
        self.editing = true;
        self.error = None;
    }

    /// Commit the edit buffer into the focused field.
    pub fn commit_edit(&mut self) {
        self.values[self.focus] = self.edit_buffer.clone();
        self.editing = false;
        self.error = None;
    }

    /// Abandon the in-progress edit, restoring the original value.
    pub fn cancel_edit(&mut self) {
        self.edit_buffer = self.edit_origin.clone();
        self.editing = false;
        self.error = None;
    }

    /// Cycle "assign to client": off → first client → … → off.
    pub fn cycle_client(&mut self) {
        if self.client_choices.is_empty() {
            self.assign_client = None;
            return;
        }
        let next = match self.assign_client {
            None => Some(self.client_choices[0].0),
            Some(current) => {
                let index = self
                    .client_choices
                    .iter()
                    .position(|(id, _)| *id == current)
                    .unwrap_or(0);
                if index + 1 >= self.client_choices.len() {
                    // Wrapped back to off, exactly as documented.
                    None
                } else {
                    Some(self.client_choices[index + 1].0)
                }
            }
        };
        self.assign_client = next;
        self.error = None;
    }

    /// Cycle the reference values for the focused enum field
    /// (weight/slant/underline, Format 0–3, H:M format 0–7), the common
    /// colours for the colour fields (8/9), or the Save toggle (`Use now`
    /// at [`SAVE_FOCUS_START`], `Assign to` at [`SAVE_FOCUS_START`] + 1) when a
    /// Save stop is focused.
    pub fn cycle_reference_value(&mut self) {
        let options: &[&str] = match self.focus {
            3 => &["Normal", "Bold"],
            4 => &["Normal", "Italic"],
            5 => &["Normal", "Underline"],
            8 | 9 => &COLOUR_PRESETS,
            10 => &["0", "1", "2", "3"],
            11 => &["0", "1", "2", "3", "4", "5", "6", "7"],
            focus if focus == SAVE_FOCUS_START => {
                self.use_now = !self.use_now;
                self.error = None;
                return;
            }
            focus if focus == SAVE_FOCUS_START + 1 => {
                self.cycle_client();
                self.error = None;
                return;
            }
            _ => return,
        };
        let current = self.values[self.focus].clone();
        let index = options
            .iter()
            .position(|option| *option == current)
            .unwrap_or(0);
        self.values[self.focus] = options[(index + 1) % options.len()].to_string();
        self.error = None;
    }

    /// The style currently described by `values` (or the in-progress
    /// buffer for the focused field, so the preview is live).
    pub fn current_style(&self) -> Result<StampStyle, String> {
        let mut values = self.values.clone();
        if self.editing {
            values[self.focus] = self.edit_buffer.clone();
        }
        parse_values(&values)
    }

    /// Validate every field, naming the offending one.
    pub fn validate(&self) -> Result<StampStyle, String> {
        self.current_style()
            .and_then(|style| validate_stamp_style(&style).map(|()| style))
    }

    pub fn field_name(&self) -> &'static str {
        if self.is_save_field() {
            return match self.focus {
                SAVE_FOCUS_START => "Use now",
                _ => "Assign to",
            };
        }
        STAMP_FIELD_NAMES[self.focus]
    }
}

fn parse_values(values: &[String; 13]) -> Result<StampStyle, String> {
    let number = |index: usize| -> Result<i64, String> {
        values[index].trim().parse::<i64>().map_err(|_| {
            format!(
                "{} must be a whole number, got {:?}",
                STAMP_FIELD_NAMES[index], values[index]
            )
        })
    };
    Ok(StampStyle {
        prefix: values[0].clone(),
        suffix: values[1].clone(),
        delimiter: values[2].clone(),
        weight: values[3].clone(),
        slant: values[4].clone(),
        underline: values[5].clone(),
        font: values[6].clone(),
        fontsize: number(7)?,
        textcolour: values[8].clone(),
        bgcolour: values[9].clone(),
        format: u8::try_from(number(10)?)
            .map_err(|_| format!("Stamp_format must be 0-3, got {:?}", values[10]))?,
        hmformat: u8::try_from(number(11)?)
            .map_err(|_| format!("Stamp_hmformat must be 0-7, got {:?}", values[11]))?,
        precision: u8::try_from(number(12)?)
            .map_err(|_| format!("Precision must be 0-3, got {:?}", values[12]))?,
    })
}

/// Map a validate-style message (schema names) to the friendly label.
fn friendly_error(message: &str) -> String {
    let mut out = message.to_string();
    // Longest names first so `Stamp_fontsize` wins over `Stamp_font`.
    for (index, schema) in STAMP_FIELD_NAMES.iter().enumerate() {
        out = out.replace(schema, FRIENDLY_LABELS[index]);
    }
    out
}

/// The overlay title: `Stamps · Timestamp`, with a `●` dirty dot while
/// edits differ from the loaded style.
pub fn title(form: &StampForm) -> String {
    let dot = if form.is_dirty() { " ●" } else { "" };
    format!("Stamps{dot} · {}", form.style_type())
}

fn is_enum_field(index: usize) -> bool {
    matches!(index, 3 | 4 | 5 | 10 | 11)
}

/// Fields whose `space` cycles common presets (but still accept any hex).
fn is_colour_field(index: usize) -> bool {
    matches!(index, 8 | 9)
}

/// Spans for one of the 13 style fields (label + `[ … ]` input box).
fn field_spans(form: &StampForm, index: usize) -> Vec<Span<'static>> {
    let marker = if form.focus == index {
        Span::styled(">", fg(Color::Yellow))
    } else {
        Span::styled(" ", Style::new())
    };
    let focused = form.focus == index;
    let editing = focused && form.editing;
    let mut spans = vec![
        marker,
        Span::styled(" ", Style::new()),
        Span::styled(format!("{:<12}", FRIENDLY_LABELS[index]), dim()),
    ];
    let box_style = if editing {
        sel()
    } else if focused {
        btn()
    } else {
        Style::new()
    };
    let bracket_style = bracket(box_style, focused, editing);
    if is_enum_field(index) {
        let value = if editing {
            format!("{}|", form.edit_buffer)
        } else {
            form.values[index].clone()
        };
        spans.push(Span::styled("[ ".to_string(), bracket_style));
        spans.push(Span::styled(value, box_style));
        spans.push(Span::styled(" ▾ ]".to_string(), box_style));
    } else {
        let value = if editing {
            form.edit_buffer.clone()
        } else {
            form.values[index].clone()
        };
        if editing {
            spans.push(Span::styled("[ ".to_string(), bracket_style));
            spans.push(Span::styled(format!("{}|", value), box_style));
            spans.push(Span::styled(" ]".to_string(), bracket_style));
        } else if value.is_empty() && PLACEHOLDERS[index].is_some() {
            let placeholder_style = if focused { box_style } else { dim() };
            spans.push(Span::styled(
                "[ ".to_string(),
                if focused { bracket_style } else { dim() },
            ));
            spans.push(Span::styled(
                PLACEHOLDERS[index].unwrap().to_string(),
                placeholder_style,
            ));
            if is_colour_field(index) {
                spans.push(Span::styled(" ▾ ".to_string(), placeholder_style));
            } else {
                spans.push(Span::styled(" ".to_string(), placeholder_style));
            }
            spans.push(Span::styled(
                "]".to_string(),
                if focused { bracket_style } else { dim() },
            ));
        } else if is_colour_field(index) {
            spans.push(Span::styled("[ ".to_string(), bracket_style));
            spans.push(Span::styled(value, box_style));
            spans.push(Span::styled(" ▾ ".to_string(), box_style));
            spans.push(Span::styled("]".to_string(), bracket_style));
        } else {
            spans.push(Span::styled("[ ".to_string(), bracket_style));
            spans.push(Span::styled(value, box_style));
            spans.push(Span::styled(
                if is_colour_field(index) {
                    " ▾ ]".to_string()
                } else {
                    " ]".to_string()
                },
                box_style,
            ));
        }
    }
    spans
}

/// Brackets `[`/`]` render faded like the labels; the highlight the focused
/// or editing input box carries stays on the background.
fn bracket(box_style: Style, focused: bool, editing: bool) -> Style {
    if focused || editing {
        Style::new().fg(DIM).bg(box_style.bg.unwrap_or(SELECTED))
    } else {
        dim()
    }
}

/// Spans for one Save-group stop (`Use now` / `Assign to`).
fn save_spans(form: &StampForm, is_use_now: bool) -> Vec<Span<'static>> {
    let index = if is_use_now {
        SAVE_FOCUS_START
    } else {
        SAVE_FOCUS_START + 1
    };
    let marker = if form.focus == index {
        Span::styled(">", fg(Color::Yellow))
    } else {
        Span::styled(" ", Style::new())
    };
    let label = if is_use_now { "Use now" } else { "Assign to" };
    let focused = form.focus == index;
    let box_style = if focused { btn() } else { Style::new() };
    let bracket_style = bracket(box_style, focused, false);
    let value = if is_use_now {
        if form.use_now {
            "on".to_string()
        } else {
            "off".to_string()
        }
    } else {
        match form.assign_client {
            Some(id) => format!(
                "#{} ({})",
                id,
                form.client_choices
                    .iter()
                    .find(|(client_id, _)| *client_id == id)
                    .map(|(_, name)| name.as_str())
                    .unwrap_or("?")
            ),
            None => "off".to_string(),
        }
    };
    vec![
        marker,
        Span::styled(" ", Style::new()),
        Span::styled(format!("{label:<12}"), dim()),
        Span::styled("[ ".to_string(), bracket_style),
        Span::styled(value, box_style),
        Span::styled(" ▾ ]".to_string(), box_style),
    ]
}

/// Group layout: each row holds up to two stops, left→right, top→bottom,
/// with no cross-group pairing (e.g. never `Font [] | Format []`).
fn groups() -> Vec<(String, Vec<Vec<usize>>)> {
    vec![
        ("TEXT".to_string(), vec![vec![0, 1], vec![2]]),
        ("STYLE".to_string(), vec![vec![3, 4], vec![5, 6], vec![7]]),
        ("COLOURS".to_string(), vec![vec![8, 9]]),
        ("TIME FORMAT".to_string(), vec![vec![10, 11], vec![12]]),
        (
            "SAVE".to_string(),
            vec![vec![SAVE_FOCUS_START, SAVE_FOCUS_START + 1]],
        ),
    ]
}

/// One renderer for the unified surface: grouped, friendly-labelled,
/// styled `Line`s (label / input / dim placeholder / error accent).
pub fn form_lines(form: &StampForm, current_ms: f64) -> Vec<Line<'static>> {
    let mut out = vec![
        Line::from(Span::styled(
            "j/k move · i edit · Enter save · Esc close".to_string(),
            dim(),
        )),
        Line::from(""),
    ];
    for (heading, rows) in groups() {
        out.push(Line::from(Span::styled(heading, bold(FIELD_ACCENT))));
        // Left column width per group so right cells start aligned.
        let rendered: Vec<Vec<Vec<Span<'static>>>> = rows
            .iter()
            .map(|row| {
                row.iter()
                    .map(|&index| {
                        if index >= SAVE_FOCUS_START {
                            save_spans(form, index == SAVE_FOCUS_START)
                        } else {
                            field_spans(form, index)
                        }
                    })
                    .collect()
            })
            .collect();
        let left_width = rendered
            .iter()
            .map(|cells| cells[0].iter().map(|span| span.width()).sum::<usize>())
            .max()
            .unwrap_or(0);
        for cells in rendered {
            let left = Line::from(cells[0].clone());
            let mut spans = cells[0].clone();
            if cells.len() > 1 {
                let pad = left_width.saturating_sub(left.width());
                if pad > 0 {
                    spans.push(Span::styled(" ".repeat(pad), Style::new()));
                }
                spans.push(Span::styled(" | ".to_string(), fg(DIM)));
                spans.extend(cells[1].clone());
            }
            out.push(Line::from(spans));
        }
        out.push(Line::from(""));
    }
    out.push(Line::from(Span::styled(
        "space cycles ▾ fields · u/a on Save fields".to_string(),
        dim(),
    )));
    if let Some(error) = &form.error {
        out.push(Line::from(Span::styled(
            format!("error: {}", friendly_error(error)),
            fg(FIELD_ACCENT),
        )));
    }
    let preview_line = match form.current_style() {
        Ok(style) => {
            let stamps = preview_stamps(&style, current_ms);
            let mut spans = vec![Span::styled("Preview: ".to_string(), fg(Color::Yellow))];
            let fg_colour = colour(&style.textcolour);
            let bg_colour = colour(&style.bgcolour);
            for (index, (_, stamp)) in stamps.iter().enumerate() {
                if index > 0 {
                    spans.push(Span::styled(" · ".to_string(), fg(Color::Yellow)));
                }
                let mut style = Style::default();
                if let Some(c) = fg_colour {
                    style = style.fg(c);
                }
                if let Some(c) = bg_colour {
                    style = style.bg(c);
                }
                spans.push(Span::styled(stamp.timestamp.clone(), style));
            }
            Line::from(spans)
        }
        Err(_) => Line::from(Span::styled(
            "Preview: unavailable".to_string(),
            fg(Color::Yellow),
        )),
    };
    out.push(preview_line);
    out
}

/// Parse a stored colour (`#RRGGBB`) into a terminal colour. Unknown or
/// empty values render uncoloured.
fn colour(value: &str) -> Option<Color> {
    let hex = value.strip_prefix('#')?;
    if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some(Color::Rgb(r, g, b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::ResolvedFrom;

    fn test_style() -> StampStyle {
        StampStyle {
            prefix: "(".to_string(),
            suffix: ")".to_string(),
            delimiter: ":".to_string(),
            weight: "Normal".to_string(),
            slant: "Normal".to_string(),
            underline: "Normal".to_string(),
            font: String::new(),
            fontsize: 0,
            textcolour: String::new(),
            bgcolour: String::new(),
            format: 0,
            hmformat: 1,
            precision: 1,
        }
    }

    fn resolution(style: StampStyle) -> StyleResolution {
        StyleResolution {
            style,
            style_type: StyleType::Timestamp,
            style_id: Some(0),
            resolved_from: ResolvedFrom::StyleZero,
            fallbacks: vec![],
        }
    }

    fn joined(form: &StampForm, current_ms: f64) -> String {
        form_lines(form, current_ms)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn form() -> StampForm {
        StampForm::from_resolution(StampKind::Standard, &resolution(test_style()), vec![])
    }

    #[test]
    fn form_uses_friendly_labels_and_grouped_grid() {
        let text = joined(&form(), 0.0);
        assert!(text.contains("Prefix"), "{text}");
        assert!(text.contains("Text colour"), "{text}");
        assert!(text.contains("H:M format"), "{text}");
        assert!(!text.contains("Stamp_"), "{text}");
        assert!(text.contains("TEXT"), "{text}");
        assert!(text.contains("STYLE"), "{text}");
        // Both fields of a row share one line.
        assert!(
            text.lines()
                .any(|line| line.contains("Prefix") && line.contains("Suffix")),
            "{text}"
        );
        assert!(
            text.lines()
                .any(|line| line.contains("Weight") && line.contains("Slant")),
            "{text}"
        );
        // No cross-group pairing: `Font` row holds no `Format`.
        assert!(
            !text
                .lines()
                .any(|line| line.contains("Font") && line.contains("Format")),
            "{text}"
        );
        // Two-column pairing applies inside the Save group.
        assert!(
            text.lines()
                .any(|line| line.contains("Use now") && line.contains("Assign to")),
            "{text}"
        );
    }

    #[test]
    fn empty_fields_show_dim_placeholders_and_enum_fields_show_cycle_boxes() {
        let text = joined(&form(), 0.0);
        assert!(text.contains("[ e.g. Arial ]"), "{text}");
        assert!(text.contains("[ e.g. #FFFFFF ▾ ]"), "{text}");
        assert!(text.contains("[ e.g. #000000 ▾ ]"), "{text}");
        assert!(text.contains("[ Normal ▾ ]"), "{text}");
        assert!(text.contains("[ 0 ▾ ]"), "{text}");
        assert!(
            text.contains("space cycles ▾ fields · u/a on Save fields"),
            "{text}"
        );
        assert!(
            text.contains("[ on ▾ ]") || text.contains("[ off ▾ ]"),
            "{text}"
        );
    }

    #[test]
    fn preview_shows_all_three_positions() {
        let text = joined(&form(), 0.0);
        assert!(text.starts_with("j/k move"), "{text}");
        assert!(text.contains("Preview:"), "{text}");
        // One line, three positions joined by ` · `.
        let preview_line = text
            .lines()
            .find(|line| line.starts_with("Preview:"))
            .expect("preview line");
        assert_eq!(preview_line.matches("·").count(), 2, "{preview_line}");
        assert!(preview_line.contains("(00:00)"), "{preview_line}");
        assert!(preview_line.contains("(01:02:03)"), "{preview_line}");
    }

    #[test]
    fn preview_applies_the_selected_colours() {
        let mut form = form();
        form.values[8] = "#FF0000".to_string();
        form.values[9] = "#0000FF".to_string();
        let lines = form_lines(&form, 0.0);
        let preview = lines
            .iter()
            .find(|line| line.to_string().starts_with("Preview:"))
            .expect("preview line");
        let sample = preview
            .spans
            .iter()
            .map(|span| span.content.clone())
            .collect::<Vec<_>>()
            .join("");
        assert!(sample.contains("(00:00)"), "{sample}");
        // The rendered stamps carry the selected fg/bg colours.
        let stamp_span = preview
            .spans
            .iter()
            .find(|span| span.content.contains("(00:00)"))
            .expect("stamp span");
        assert_eq!(stamp_span.style.fg, Some(Color::Rgb(0xFF, 0, 0)));
        assert_eq!(stamp_span.style.bg, Some(Color::Rgb(0, 0, 0xFF)));
    }

    #[test]
    fn form_validation_names_the_offending_field() {
        let mut form = form();
        form.values[2] = "::".to_string();
        let error = form.validate().expect_err("delimiter must be 1 char");
        assert!(error.contains("Stamp_delimiter"), "{error}");
    }

    #[test]
    fn rendered_error_names_the_friendly_field() {
        let mut form = form();
        form.error = Some("Stamp_delimiter must be exactly 1 character".to_string());
        let text = joined(&form, 0.0);
        assert!(
            text.contains("error: Delimiter must be exactly 1 character"),
            "{text}"
        );
        assert!(!text.contains("Stamp_delimiter"), "{text}");
    }

    #[test]
    fn form_previews_update_on_accepted_edits() {
        let mut form = form();
        form.values[10] = "1".to_string(); // Stamp_format: always HH:MM:SS
        let text = joined(&form, 0.0);
        assert!(text.contains("(00:00:00)"), "{text}");
    }

    #[test]
    fn dirty_dot_clears_on_save() {
        let mut form = form();
        assert!(!form.is_dirty(), "fresh clone must be clean");
        assert!(!title(&form).contains('●'), "{}", title(&form));
        form.values[0] = "[".to_string();
        assert!(form.is_dirty(), "edit must mark dirty");
        assert!(title(&form).contains('●'), "{}", title(&form));
        form.mark_saved();
        assert!(!form.is_dirty(), "save must clear the dirty dot");
        form.use_now = false;
        assert!(form.is_dirty(), "toggling Use now must mark dirty");
    }

    #[test]
    fn focus_moves_across_save_fields_in_reading_order() {
        let mut form = form();
        form.focus = 12; // Precision
        form.move_focus(1);
        assert_eq!(form.focus, SAVE_FOCUS_START, "Use now");
        form.move_focus(1);
        assert_eq!(form.focus, SAVE_FOCUS_START + 1, "Assign to");
        form.move_focus(1);
        assert_eq!(form.focus, 0, "wraps back to Prefix");
        form.move_focus(-1);
        assert_eq!(form.focus, SAVE_FOCUS_START + 1, "wraps back to Assign to");
    }

    #[test]
    fn colour_fields_cycle_common_colours_and_wrap_to_empty() {
        let mut form = form();
        form.focus = 8; // Text colour
        form.values[8] = String::new();
        let mut seen = Vec::new();
        for _ in 0..20 {
            form.cycle_reference_value();
            seen.push(form.values[8].clone());
            if form.values[8].is_empty() {
                break;
            }
        }
        assert!(
            seen.contains(&"#FFFFFF".to_string()),
            "should cycle white: {seen:?}"
        );
        assert!(
            seen.contains(&"#000000".to_string()),
            "should cycle black: {seen:?}"
        );
        assert!(
            seen.contains(&"#FF0000".to_string()),
            "should cycle red: {seen:?}"
        );
        assert!(
            seen.contains(&"#0000FF".to_string()),
            "should cycle blue: {seen:?}"
        );
        assert_eq!(form.values[8], "", "cycle must wrap back to empty");

        form.focus = 9; // Background
        form.values[9] = "#FFC0CB".to_string();
        form.cycle_reference_value();
        assert_eq!(form.values[9], "");
        // A custom hex outside the presets cycles to the first preset.
        form.values[9] = "#123456".to_string();
        form.cycle_reference_value();
        assert_eq!(form.values[9], "#FFFFFF");
    }

    #[test]
    fn client_cycle_wraps_back_to_off_and_reference_values_cycle() {
        let mut form = StampForm::from_resolution(
            StampKind::Standard,
            &resolution(test_style()),
            vec![(1, "One".to_string()), (2, "Two".to_string())],
        );
        assert_eq!(form.assign_client, None);
        form.cycle_client();
        assert_eq!(form.assign_client, Some(1));
        form.cycle_client();
        assert_eq!(form.assign_client, Some(2));
        form.cycle_client();
        assert_eq!(form.assign_client, None, "must wrap back to off");

        form.focus = 3; // Stamp_weight
        form.cycle_reference_value();
        assert_eq!(form.values[3], "Bold");
        form.cycle_reference_value();
        assert_eq!(form.values[3], "Normal");

        // Format cycles 0-3, H:M format cycles 0-7.
        form.focus = 10;
        form.values[10] = "0".to_string();
        for want in ["1", "2", "3", "0"] {
            form.cycle_reference_value();
            assert_eq!(form.values[10], want, "Format cycle");
        }
        form.focus = 11;
        form.values[11] = "0".to_string();
        for want in ["1", "2", "3", "4", "5", "6", "7", "0"] {
            form.cycle_reference_value();
            assert_eq!(form.values[11], want, "H:M format cycle");
        }

        // `space` on a Save stop toggles it, too.
        form.focus = SAVE_FOCUS_START;
        assert!(form.use_now);
        form.cycle_reference_value();
        assert!(!form.use_now);
    }

    #[test]
    fn the_overlay_remembers_the_open_kind() {
        let overlay = StampsOverlay::new(StampKind::Standard);
        assert_eq!(overlay.kind, StampKind::Standard);
    }
}
