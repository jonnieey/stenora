//! Speaker and phrase definitions (`speakers.txt`).
//!
//! Each row is `phrase||timestamp||timestamp_no||message_style`, exactly as
//! the reference parses it. Rows are padded to ten so the Writer speaker
//! macros (`speaker0` … `speaker9`) always address a defined index; a request
//! beyond the list gets `Unknown Speaker` rather than a panic.

use std::path::Path;

/// The companion file the reference installs on first run.
pub const SHIPPED: &str = include_str!("../config/defaults/speakers.txt");

/// One speaker/phrase definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeakerRow {
    pub phrase: String,
    /// `False` suppresses the timestamp in the reply (the attribute lines stay).
    pub timestamp: bool,
    /// The style id to apply for this reply; `None` when the file is malformed.
    pub style_id: Option<i64>,
    /// `True` appends `Extend`, styling the whole inserted phrase.
    pub extend: bool,
}

/// The loaded speaker table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeakerTable {
    rows: Vec<SpeakerRow>,
}

impl Default for SpeakerTable {
    fn default() -> Self {
        Self::parse(SHIPPED)
    }
}

impl SpeakerTable {
    /// Parse `speakers.txt` content the way the reference does.
    pub fn parse(text: &str) -> Self {
        let mut rows: Vec<SpeakerRow> = text
            .lines()
            .map(|line| {
                let line = line.trim();
                if line.matches("||").count() == 3 {
                    let mut parts = line.split("||");
                    let phrase = parts.next().unwrap_or_default().to_string();
                    let timestamp = parts.next().unwrap_or("False");
                    let style_id = parts.next().unwrap_or("0");
                    let extend = parts.next().unwrap_or("False");
                    SpeakerRow {
                        phrase,
                        timestamp: timestamp != "False",
                        style_id: style_id.parse().ok(),
                        extend: extend == "True",
                    }
                } else {
                    // The reference appends its format-error marker to the
                    // whole line and disables every option.
                    SpeakerRow {
                        phrase: format!("{line} **Error in format**"),
                        timestamp: false,
                        style_id: Some(0),
                        extend: false,
                    }
                }
            })
            .collect();

        while rows.len() < 10 {
            rows.push(SpeakerRow {
                phrase: String::new(),
                timestamp: false,
                style_id: Some(0),
                extend: false,
            });
        }

        Self { rows }
    }

    /// Load a user's file, or the shipped default when it does not exist.
    pub fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text),
            Err(_) => Self::default(),
        }
    }

    /// The row at `index`, or `None` when the request is outside the table.
    pub fn row(&self, index: usize) -> Option<&SpeakerRow> {
        self.rows.get(index)
    }

    pub fn rows(&self) -> &[SpeakerRow] {
        &self.rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shipped_table_matches_the_reference_rows() {
        let table = SpeakerTable::default();
        assert_eq!(table.rows().len(), 14);
        assert_eq!(
            table.row(0),
            Some(&SpeakerRow {
                phrase: "Interviewer".to_string(),
                timestamp: true,
                style_id: Some(1),
                extend: true,
            })
        );
        assert_eq!(table.row(5).expect("row 5").phrase, "Laughs");
        assert!(!table.row(5).expect("row 5").timestamp);
        assert!(table.row(99).is_none());
    }

    #[test]
    fn short_files_are_padded_to_ten_rows() {
        let table = SpeakerTable::parse("Only||True||0||False\n");
        assert_eq!(table.rows().len(), 10);
        assert_eq!(table.row(0).expect("row").phrase, "Only");
        assert_eq!(table.row(9).expect("row").phrase, "");
    }

    #[test]
    fn malformed_lines_get_the_reference_error_marker() {
        let table = SpeakerTable::parse("not a speaker line\n");
        assert_eq!(
            table.row(0).expect("row").phrase,
            "not a speaker line **Error in format**"
        );
        assert!(!table.row(0).expect("row").timestamp);
        assert_eq!(table.row(0).expect("row").style_id, Some(0));
        assert!(!table.row(0).expect("row").extend);
    }

    #[test]
    fn a_missing_file_uses_the_shipped_default() {
        let table = SpeakerTable::load(Path::new("/no/such/speakers.txt"));
        assert_eq!(table.row(0).expect("row").phrase, "Interviewer");
    }
}
