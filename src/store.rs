//! SQLite-backed style lookup.
//!
//! Only the two reads the timestamp path needs are implemented here: style rows
//! from `TimeStampStyles` and one style id from `Clients`. The rest of the
//! database layer arrives with the job-record ticket.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension};

use crate::style::{ClientStyle, StoreError, StyleStore, StyleType};
use crate::timestamp::StampStyle;

/// How long a read waits for a session's write lock before giving up.
///
/// ADR/spec: the database uses WAL and a busy timeout so a stateless CLI
/// command can run while a session is open.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// The default database location from ADR-0004.
///
/// The configuration ticket will make this configurable; until then the
/// command has a sensible per-OS default and an explicit `--database`
/// override.
pub fn default_database_path() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "stenora").map(|dirs| dirs.data_dir().join("stenora.db"))
}

/// A read-only view of the legacy `TimeStampStyles` and `Clients` tables.
pub struct SqliteStyleStore {
    conn: Connection,
}

impl SqliteStyleStore {
    pub fn open_read_only(path: &Path) -> Result<Self, StoreError> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|error| StoreError::new(format!("cannot open {}: {error}", path.display())))?;
        conn.busy_timeout(BUSY_TIMEOUT).map_err(|error| {
            StoreError::new(format!("cannot configure {}: {error}", path.display()))
        })?;
        Ok(Self { conn })
    }

    fn prepare_error(error: rusqlite::Error) -> StoreError {
        StoreError::new(format!("style lookup failed: {error}"))
    }
}

impl StyleStore for SqliteStyleStore {
    fn style(
        &self,
        style_type: StyleType,
        style_id: i64,
    ) -> Result<Option<StampStyle>, StoreError> {
        let mut statement = self
            .conn
            .prepare_cached(
                "SELECT Stamp_prefix, Stamp_suffix, Stamp_delimiter, Stamp_weight, \
                        Stamp_slant, Stamp_underline, Stamp_font, Stamp_fontsize, \
                        Stamp_textcolour, Stamp_bgcolour, Stamp_format, Stamp_hmformat, \
                        Precision \
                 FROM TimeStampStyles \
                 WHERE Style_type = ?1 AND Style_id = ?2",
            )
            .map_err(Self::prepare_error)?;

        statement
            .query_row(rusqlite::params![style_type.as_str(), style_id], |row| {
                Ok(StampStyle {
                    prefix: text(row, 0)?,
                    suffix: text(row, 1)?,
                    delimiter: text(row, 2)?,
                    weight: text(row, 3)?,
                    slant: text(row, 4)?,
                    underline: text(row, 5)?,
                    font: text(row, 6)?,
                    fontsize: integer(row, 7)?,
                    textcolour: colour(row, 8)?,
                    bgcolour: colour(row, 9)?,
                    format: ranged(row, 10, 3)? as u8,
                    hmformat: ranged(row, 11, 6)? as u8,
                    precision: ranged(row, 12, 3)? as u8,
                })
            })
            .optional()
            .map_err(Self::prepare_error)
    }

    fn client_style(
        &self,
        client_id: i64,
        style_type: StyleType,
    ) -> Result<ClientStyle, StoreError> {
        // The column name comes from our own enum, never from user input.
        let sql = format!(
            "SELECT {} FROM Clients WHERE Client_id = ?1",
            style_type.client_column()
        );
        let mut statement = self
            .conn
            .prepare_cached(&sql)
            .map_err(Self::prepare_error)?;

        let row = statement
            .query_row([client_id], |row| row.get::<_, Option<i64>>(0))
            .optional()
            .map_err(Self::prepare_error)?;

        Ok(match row {
            None => ClientStyle::MissingClient,
            Some(None) => ClientStyle::Unset,
            Some(Some(style_id)) => ClientStyle::StyleId(style_id),
        })
    }
}

fn text(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<String> {
    Ok(row.get::<_, Option<String>>(index)?.unwrap_or_default())
}

fn integer(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<i64> {
    Ok(row.get::<_, Option<i64>>(index)?.unwrap_or_default())
}

/// Read an integer column and reject values the formatter cannot represent.
///
/// A legacy row with an out-of-range format must not silently render a wrong
/// stamp; surfacing the row error is safer than clamping.
fn ranged(row: &rusqlite::Row<'_>, index: usize, max: i64) -> rusqlite::Result<i64> {
    let value = integer(row, index)?;
    if !(0..=max).contains(&value) {
        return Err(rusqlite::Error::IntegralValueOutOfRange(index, value));
    }
    Ok(value)
}

/// The reference strips `#` from both ends of a colour and then treats the
/// remaining value as hex or a name from `footswitch.colours`. Name-to-hex
/// mapping belongs to the insertion path; the timestamp path only needs the
/// stripped value.
fn colour(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<String> {
    Ok(row
        .get::<_, Option<String>>(index)?
        .unwrap_or_default()
        .trim_matches('#')
        .to_string())
}
