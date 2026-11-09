//! The `:stamps` overlay: resolved-style display and custom-format creation.
//!
//! Display shows the `StyleResolution` the engine resolved for the selected
//! kind. Creation clones that resolution into an edit form (never a blank
//! form), validates with the same field-name rules the store enforces, and
//! renders a live preview on every accepted edit. No modal dialogs: this is
//! an overlay in the browser/help family, reachable only from `:` commands.

use crate::style::{
    stamp_style_fields, style_summary, validate_stamp_style, StampKind, StyleResolution, StyleType,
    STAMP_FIELD_NAMES,
};
use crate::time::Millis;
use crate::timestamp::{format_timestamp, StampStyle};

/// The six stored timestamp kinds `:stamps` cycles through with `j`/`k`.
pub const STORED_KINDS: [StampKind; 6] = [
    StampKind::Standard,
    StampKind::Unclear,
    StampKind::Unclearends,
    StampKind::User1,
    StampKind::User2,
    StampKind::User3,
];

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

/// The display overlay's state: which stored kind is shown and how far its
/// content is scrolled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StampsOverlay {
    pub kind: StampKind,
    pub scroll: usize,
}

impl StampsOverlay {
    pub fn new(kind: StampKind) -> Self {
        Self { kind, scroll: 0 }
    }

    /// Cycle through the six stored types (`j`/`k`). Aliases (bookmark,
    /// comment, table, OSD) are reachable per-kind via `:stamps <kind>`
    /// and resolve through `Timestamp`.
    pub fn cycle(&mut self, forward: bool) {
        let index = STORED_KINDS
            .iter()
            .position(|candidate| *candidate == self.kind)
            .unwrap_or(0);
        let next = if forward {
            (index + 1) % STORED_KINDS.len()
        } else {
            (index + STORED_KINDS.len() - 1) % STORED_KINDS.len()
        };
        self.kind = STORED_KINDS[next];
        self.scroll = 0;
    }
}

/// The clone-and-edit form for creating a custom format.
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
            values,
            focus: 0,
            editing: false,
            edit_buffer: String::new(),
            edit_origin: String::new(),
            use_now: true,
            assign_client: None,
            client_choices,
            error: None,
        }
    }

    pub fn style_type(&self) -> StyleType {
        self.kind.style_type()
    }

    pub fn move_focus(&mut self, delta: isize) {
        let len = self.values.len() as isize;
        self.focus = ((self.focus as isize + delta).rem_euclid(len)) as usize;
        self.error = None;
    }

    /// Begin editing the focused field.
    pub fn begin_edit(&mut self) {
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

    /// Cycle the reference values for the focused weight/slant/underline
    /// field (`Normal`/`Bold` etc.), when it is one of those fields.
    pub fn cycle_reference_value(&mut self) {
        let options: &[&str] = match self.focus {
            3 => &["Normal", "Bold"],
            4 => &["Normal", "Italic"],
            5 => &["Normal", "Underline"],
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
            .map_err(|_| format!("Stamp_hmformat must be 0-6, got {:?}", values[11]))?,
        precision: u8::try_from(number(12)?)
            .map_err(|_| format!("Precision must be 0-3, got {:?}", values[12]))?,
    })
}

/// Lines the display overlay renders for one resolved style.
pub fn display_lines(
    kind: StampKind,
    resolution: &StyleResolution,
    current_ms: f64,
) -> Vec<String> {
    let style_id = match resolution.style_id {
        Some(id) => format!("#{}", id),
        None => "generated default".to_string(),
    };
    let alias_note = if kind.style_type() == StyleType::Timestamp && kind != StampKind::Standard {
        format!(" (alias of Timestamp; requested as {})", kind.as_str())
    } else {
        String::new()
    };
    let mut lines = vec![
        format!(
            "Style_type: {}  Style_id: {}{}  kind: {}",
            resolution.style_type,
            style_id,
            alias_note,
            kind.as_str()
        ),
        format!("resolved_from: {}", resolution.resolved_from.as_str()),
    ];
    for fallback in &resolution.fallbacks {
        lines.push(format!("fallback: {}", fallback.message()));
    }
    lines.push(String::new());
    lines.push("Fields (schema order):".to_string());
    for (name, value) in stamp_style_fields(&resolution.style) {
        lines.push(format!("  {name}: {value}"));
    }
    lines.push(style_summary(&resolution.style));
    lines.push(String::new());
    lines.push("Preview:".to_string());
    for (label, stamp) in preview_stamps(&resolution.style, current_ms) {
        lines.push(format!("  {label}: {}", stamp.timestamp));
    }
    lines.push("stamp_string:".to_string());
    let first = format_timestamp(Millis::new(current_ms), &resolution.style);
    for line in first.stamp_string.lines() {
        lines.push(format!("  {line}"));
    }
    lines
}

/// Lines the creation form renders, including its live preview.
pub fn form_lines(form: &StampForm, current_ms: f64) -> Vec<String> {
    let mut lines = vec![
        format!(
            "New {} style (cloned from the resolved style; Style_type is fixed)",
            form.style_type()
        ),
        "j/k focus · i edit · enter commit/save · esc abandon · space cycles weight/slant/underline · u toggle use-now · a cycle assign-to-client"
            .to_string(),
    ];
    for (index, name) in STAMP_FIELD_NAMES.iter().enumerate() {
        let marker = if index == form.focus { ">" } else { " " };
        let value = if index == form.focus && form.editing {
            format!("{}|", form.edit_buffer)
        } else {
            form.values[index].clone()
        };
        let hint = match *name {
            "Stamp_prefix" | "Stamp_suffix" => " (≤10 chars)",
            "Stamp_delimiter" => " (exactly 1 char)",
            "Precision" => " (0-3; ignored when hmformat is 4/5)",
            "Stamp_weight" => " (Normal/Bold)",
            "Stamp_slant" => " (Normal/Italic)",
            "Stamp_underline" => " (Normal/Underline)",
            _ => "",
        };
        lines.push(format!("{marker} {name}: {value}{hint}"));
    }
    lines.push(format!(
        "use-now (session override): {}   assign-to-client: {}",
        if form.use_now { "on" } else { "off" },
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
    ));
    if let Some(error) = &form.error {
        lines.push(format!("error: {error}"));
    }
    if let Ok(style) = form.current_style() {
        lines.push(style_summary(&style));
        lines.push("Preview:".to_string());
        for (label, stamp) in preview_stamps(&style, current_ms) {
            lines.push(format!("  {label}: {}", stamp.timestamp));
        }
    } else if let Err(message) = form.current_style() {
        lines.push(format!("preview unavailable: {message}"));
    }
    lines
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
            hmformat: 0,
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

    #[test]
    fn display_lines_show_provenance_fields_and_three_previews() {
        let lines = display_lines(StampKind::Standard, &resolution(test_style()), 65_000.0);
        let joined = lines.join("\n");
        assert!(joined.contains("resolved_from: style-zero"), "{joined}");
        assert!(joined.contains("Stamp_format: 0"), "{joined}");
        assert!(joined.contains("current"), "{joined}");
        assert!(joined.contains("00:00"), "{joined}");
        assert!(joined.contains("1:02:03.456"), "{joined}");
    }

    #[test]
    fn form_validation_names_the_offending_field() {
        let mut form =
            StampForm::from_resolution(StampKind::Standard, &resolution(test_style()), vec![]);
        form.values[2] = "::".to_string();
        let error = form.validate().expect_err("delimiter must be 1 char");
        assert!(error.contains("Stamp_delimiter"), "{error}");
    }

    #[test]
    fn form_previews_update_on_accepted_edits() {
        let mut form =
            StampForm::from_resolution(StampKind::Standard, &resolution(test_style()), vec![]);
        form.values[10] = "1".to_string(); // Stamp_format: always HH:MM:SS
        let lines = form_lines(&form, 0.0);
        let joined = lines.join("\n");
        assert!(joined.contains("(00:00:00)"), "{joined}");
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
    }

    #[test]
    fn cycling_visits_all_six_stored_kinds() {
        let mut overlay = StampsOverlay::new(StampKind::Standard);
        for _ in 0..6 {
            overlay.cycle(true);
        }
        assert_eq!(overlay.kind, StampKind::Standard);
    }
}
