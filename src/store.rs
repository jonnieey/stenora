//! SQLite-backed style lookup, job records and the recent-file list.
//!
//! The schema keeps the Footswitch3 table and column names so an old database
//! remains readable. A fresh database is created with the steady-state 8.6.0
//! layout and `PRAGMA user_version = 1`; later tickets add migrations in
//! version order. WAL mode and a busy timeout let a stateless CLI command read
//! the database while a session is writing it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, OptionalExtension};

use crate::domain::{Job, JobStatus, JobStore, RecentEntry, StoreError};
use crate::proto::writer::{ClientRecord, FinishedJob, InvoiceInfo, WriterData};
use crate::style::{ClientStyle, StyleStore, StyleType};
use crate::timestamp::StampStyle;

/// How long a read waits for a session's write lock before giving up.
///
/// ADR/spec: the database uses WAL and a busy timeout so a stateless CLI
/// command can run while a session is open.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// The schema version this build understands.
pub const SCHEMA_VERSION: i64 = 1;

const SCHEMA_V1: &str = include_str!("schema.sql");

/// Columns the reference adds with `ALTER TABLE` on older databases. A fresh
/// database already has them; this keeps a 6.0/8.0-era file readable.
const LEGACY_COLUMNS: &[(&str, &str, &str)] = &[
    ("Fs3", "Timecode_diff", "INT DEFAULT 0"),
    ("Fs3", "Eq_setting", "TEXT DEFAULT ''"),
    ("Fs3", "Volume", "INT DEFAULT 0"),
    ("Fs3", "Style_id", "INT DEFAULT 0"),
    ("Fs3", "Document", "TEXT DEFAULT ''"),
    ("Clients", "Doc_format", "TEXT DEFAULT ''"),
    ("TimeStampStyles", "Precision", "int"),
    ("Notes", "Deadline", "INT DEFAULT 0"),
];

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

/// A read-write store for `Fs3` and `Recent`.
#[derive(Debug)]
pub struct SqliteJobStore {
    conn: Connection,
}

impl SqliteJobStore {
    /// Open or create the database, switch it to WAL and apply migrations.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|error| {
                    StoreError::new(format!(
                        "cannot create the database directory {}: {error}",
                        parent.display()
                    ))
                })?;
            }
        }

        let mut conn = Connection::open(path)
            .map_err(|error| StoreError::new(format!("cannot open {}: {error}", path.display())))?;
        conn.busy_timeout(BUSY_TIMEOUT).map_err(|error| {
            StoreError::new(format!("cannot configure {}: {error}", path.display()))
        })?;
        // The legacy cascade is implemented with triggers; SQLite foreign keys
        // are not declared, exactly as in the reference.
        conn.execute_batch("PRAGMA foreign_keys = OFF;")
            .map_err(Self::configure_error)?;

        let journal_mode: String = conn
            .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
            .map_err(Self::configure_error)?;
        if !journal_mode.eq_ignore_ascii_case("wal") {
            return Err(StoreError::new(format!(
                "cannot enable WAL on {} (journal mode is {journal_mode})",
                path.display()
            )));
        }

        migrate(&mut conn)?;
        ensure_invoice_row(&conn)?;
        Ok(Self { conn })
    }

    /// Open an existing database for inspection without migrating or writing
    /// anything. Used by `db list` and `db show`, so a configurable path to an
    /// old database stays untouched.
    pub fn open_read_only(path: &Path) -> Result<Self, StoreError> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|error| StoreError::new(format!("cannot open {}: {error}", path.display())))?;
        conn.busy_timeout(BUSY_TIMEOUT).map_err(|error| {
            StoreError::new(format!("cannot configure {}: {error}", path.display()))
        })?;
        Ok(Self { conn })
    }

    fn configure_error(error: rusqlite::Error) -> StoreError {
        StoreError::new(format!("cannot configure the database: {error}"))
    }

    fn error(error: rusqlite::Error) -> StoreError {
        StoreError::new(format!("database operation failed: {error}"))
    }

    /// All job rows in a stable order, for `stenora db list`.
    pub fn list_jobs(&self) -> Result<Vec<Job>, StoreError> {
        let mut statement = self
            .conn
            .prepare("SELECT * FROM Fs3 ORDER BY AudioFile")
            .map_err(Self::error)?;
        let columns = JobColumns::from_statement(&statement);
        let rows = statement
            .query_map([], move |row| columns.read(row))
            .map_err(Self::error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Self::error)?;
        Ok(rows)
    }
}

impl JobStore for SqliteJobStore {
    fn job(&self, path: &Path) -> Result<Option<Job>, StoreError> {
        let mut statement = self
            .conn
            .prepare_cached("SELECT * FROM Fs3 WHERE AudioFile = ?1 OR AudioFile = ?2")
            .map_err(Self::error)?;
        let columns = JobColumns::from_statement(&statement);
        let (key, uri) = key_variants(path);
        statement
            .query_row([key, uri], move |row| columns.read(row))
            .optional()
            .map_err(Self::error)
    }

    fn save_job(&mut self, job: &Job) -> Result<(), StoreError> {
        let (key, uri) = key_variants(&job.audio_file);
        // UPDATE first: REPLACE would delete and reinsert the row, firing the
        // cascade triggers that clear Recent, Queue, Notes and silences.
        let updated = self
            .conn
            .execute(
                "UPDATE Fs3 SET Last_date = strftime('%Y%m%d','now','localtime'), \
                                Run_time = ?1, Work_time = ?2, Pause = ?3, Jump_fwd = ?4, \
                                Jump_bwd = ?5, Time_stamp = ?6, Level = ?7, Client_id = ?8, \
                                Rate = ?9, Status = ?10, InvoiceNo = ?11, Timecode_diff = ?12, \
                                Eq_setting = ?13, Volume = ?14, Style_id = ?15, Document = ?16 \
                 WHERE AudioFile = ?17 OR AudioFile = ?18",
                rusqlite::params![
                    job.run_time,
                    job.work_time,
                    job.pause,
                    job.jump_fwd,
                    job.jump_bwd,
                    job.time_stamp,
                    job.level,
                    job.client_id,
                    job.rate,
                    job.status.code(),
                    job.invoice_no,
                    job.timecode_diff,
                    job.eq_setting,
                    job.volume,
                    job.style_id,
                    job.document,
                    key,
                    uri,
                ],
            )
            .map_err(Self::error)?;

        if updated == 0 {
            self.conn
                .execute(
                    "INSERT INTO Fs3 \
                        (AudioFile, Start_date, Last_date, Run_time, Work_time, Pause, \
                         Jump_fwd, Jump_bwd, Time_stamp, Level, Client_id, Rate, Status, \
                         InvoiceNo, Timecode_diff, Eq_setting, Volume, Style_id, Document) \
                     VALUES (?1, \
                             COALESCE(NULLIF(?2, ''), strftime('%Y%m%d','now','localtime')), \
                             strftime('%Y%m%d','now','localtime'), \
                             ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
                    rusqlite::params![
                        key,
                        job.start_date,
                        job.run_time,
                        job.work_time,
                        job.pause,
                        job.jump_fwd,
                        job.jump_bwd,
                        job.time_stamp,
                        job.level,
                        job.client_id,
                        job.rate,
                        job.status.code(),
                        job.invoice_no,
                        job.timecode_diff,
                        job.eq_setting,
                        job.volume,
                        job.style_id,
                        job.document,
                    ],
                )
                .map_err(Self::error)?;
        }

        Ok(())
    }

    fn record_recent(&mut self, entry: &RecentEntry, max_entries: usize) -> Result<(), StoreError> {
        let transaction = self.conn.transaction().map_err(Self::error)?;
        let (key, uri) = key_variants(&entry.filename);
        // The reference removes only the exact (file, position) duplicate, so
        // several resume points for one file may coexist; the newest entry is
        // the one the list shows first.
        transaction
            .execute(
                "DELETE FROM Recent WHERE (Filename = ?1 OR Filename = ?2) AND TimeStamp = ?3",
                rusqlite::params![key, uri, entry.position],
            )
            .map_err(Self::error)?;
        transaction
            .execute(
                "INSERT INTO Recent (Filename, TimeStamp, Icon) VALUES (?1, ?2, ?3)",
                rusqlite::params![key, entry.position, entry.icon],
            )
            .map_err(Self::error)?;
        let limit = i64::try_from(max_entries).unwrap_or(i64::MAX);
        transaction
            .execute(
                "DELETE FROM Recent WHERE rowid NOT IN \
                    (SELECT rowid FROM Recent ORDER BY rowid DESC LIMIT ?1)",
                [limit],
            )
            .map_err(Self::error)?;
        transaction.commit().map_err(Self::error)
    }

    fn recent(&self, limit: usize) -> Result<Vec<RecentEntry>, StoreError> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut statement = self
            .conn
            .prepare_cached(
                "SELECT Filename, TimeStamp, Icon FROM Recent ORDER BY rowid DESC LIMIT ?1",
            )
            .map_err(Self::error)?;
        let rows = statement
            .query_map([limit], |row| {
                Ok(RecentEntry {
                    filename: PathBuf::from(value_string(row, 0)),
                    position: value_string(row, 1),
                    icon: value_string(row, 2),
                })
            })
            .map_err(Self::error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Self::error)?;
        Ok(rows)
    }
}

impl WriterData for SqliteJobStore {
    fn audio_for_document(&self, document: &str) -> Result<Option<PathBuf>, StoreError> {
        let mut statement = self
            .conn
            .prepare_cached("SELECT AudioFile FROM Fs3 WHERE Document LIKE ?1 LIMIT 1")
            .map_err(Self::error)?;
        let needle = format!("%{document}%");
        statement
            .query_row([needle], |row| Ok(PathBuf::from(value_string(row, 0))))
            .optional()
            .map_err(Self::error)
    }

    fn client(&self, client_id: i64) -> Result<Option<ClientRecord>, StoreError> {
        let mut statement = self
            .conn
            .prepare_cached(
                "SELECT Client_name, Address_line1, Address_line2, Address_line3, \
                        Address_line4, Postal_code, Phone_number, Email, Doc_format \
                 FROM Clients WHERE Client_id = ?1",
            )
            .map_err(Self::error)?;
        statement
            .query_row([client_id], |row| {
                Ok(ClientRecord {
                    name: value_string(row, 0),
                    address: [
                        value_string(row, 1),
                        value_string(row, 2),
                        value_string(row, 3),
                        value_string(row, 4),
                    ],
                    postcode: value_string(row, 5),
                    phone: value_string(row, 6),
                    email: value_string(row, 7),
                    doc_format: value_string(row, 8),
                })
            })
            .optional()
            .map_err(Self::error)
    }

    fn finished_jobs(&self, client_id: i64) -> Result<Vec<FinishedJob>, StoreError> {
        // The reference selects without an ORDER BY, so rows arrive in rowid
        // order; keeping that order keeps multi-job invoice output stable.
        let mut statement = self
            .conn
            .prepare(
                "SELECT AudioFile, Start_date, Run_time, Rate FROM Fs3 \
                 WHERE Client_id = ?1 AND Status = 2",
            )
            .map_err(Self::error)?;
        let rows = statement
            .query_map([client_id], |row| {
                Ok(FinishedJob {
                    audio_file: PathBuf::from(value_string(row, 0)),
                    start_date: value_string(row, 1),
                    run_time: value_i64(row, 2)?,
                    rate: value_i64(row, 3)?,
                })
            })
            .map_err(Self::error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Self::error)?;
        Ok(rows)
    }

    fn invoice_info(&self) -> Result<Option<InvoiceInfo>, StoreError> {
        let mut statement = self
            .conn
            .prepare_cached(
                "SELECT InvoiceNo, Doc_Tablename, Doc_Cell, Calc_Cell FROM Invoices LIMIT 1",
            )
            .map_err(Self::error)?;
        statement
            .query_row([], |row| {
                Ok(InvoiceInfo {
                    invoice_no: value_i64(row, 0)?,
                    table_name: value_string(row, 1),
                    doc_cell: value_string(row, 2),
                    calc_cell: value_string(row, 3),
                })
            })
            .optional()
            .map_err(Self::error)
    }

    fn next_invoice_number(&mut self) -> Result<i64, StoreError> {
        let transaction = self.conn.transaction().map_err(Self::error)?;
        ensure_invoice_row(&transaction)?;
        let invoice_no: i64 = transaction
            .query_row("SELECT InvoiceNo FROM Invoices LIMIT 1", [], |row| {
                value_i64(row, 0)
            })
            .map_err(Self::error)?;
        transaction
            .execute(
                "UPDATE Invoices SET InvoiceNo = ?1",
                rusqlite::params![invoice_no + 1],
            )
            .map_err(Self::error)?;
        transaction.commit().map_err(Self::error)?;
        Ok(invoice_no)
    }
}

/// The reference creates its default `Invoices` row on first run. A fresh
/// Stenora database must answer `invoicenumber` and `invoice` the same way.
fn ensure_invoice_row(conn: &Connection) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO Invoices \
            (InvoiceNo, Doc_Tablename, Doc_Cell, Calc_Cell, Inv_name, \
             Inv_addr1, Inv_addr2, Inv_addr3, Inv_addr4, Inv_postcode, Inv_Pay_days) \
         SELECT 10000, 'Table1', 'F2', 'Invoice_Number', 'Your Name', \
                'Address line 1', 'Address line 2', 'Address line 3', 'Address line 4', \
                'Postcode', 7 \
          WHERE NOT EXISTS (SELECT 1 FROM Invoices)",
        [],
    )
    .map_err(SqliteJobStore::error)?;
    Ok(())
}

fn migrate(conn: &mut Connection) -> Result<(), StoreError> {
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(SqliteJobStore::error)?;
    if version > SCHEMA_VERSION {
        return Err(StoreError::new(format!(
            "database schema version {version} is newer than this build understands ({SCHEMA_VERSION})"
        )));
    }
    if version == SCHEMA_VERSION {
        return Ok(());
    }

    let transaction = conn.transaction().map_err(SqliteJobStore::error)?;
    if version < 1 {
        transaction
            .execute_batch(SCHEMA_V1)
            .map_err(SqliteJobStore::error)?;
        for (table, column, declaration) in LEGACY_COLUMNS {
            add_column_if_missing(&transaction, table, column, declaration)?;
        }
    }
    transaction
        .pragma_update(None, "user_version", SCHEMA_VERSION)
        .map_err(SqliteJobStore::error)?;
    transaction.commit().map_err(SqliteJobStore::error)
}

fn add_column_if_missing(
    conn: &Connection,
    table: &str,
    column: &str,
    declaration: &str,
) -> Result<(), StoreError> {
    match conn.execute(
        &format!("ALTER TABLE {table} ADD COLUMN {column} {declaration}"),
        [],
    ) {
        Ok(_) => Ok(()),
        Err(error) if error.to_string().contains("duplicate column name") => Ok(()),
        Err(error) => Err(StoreError::new(format!(
            "cannot add legacy column {table}.{column}: {error}"
        ))),
    }
}

/// The reference sometimes stores `file://` URIs and sometimes plain paths.
/// Return both spellings so an old database matches regardless of which one
/// it used.
fn key_variants(path: &Path) -> (String, String) {
    let text = path.to_string_lossy();
    let plain = text.strip_prefix("file://").unwrap_or(&text).to_string();
    let uri = format!("file://{plain}");
    (plain, uri)
}

/// Column positions found in the `Fs3` query, tolerant of old databases that
/// predate some of the columns. Missing columns read as zero/empty.
#[derive(Debug, Clone, Copy)]
struct JobColumns {
    audio_file: Option<usize>,
    start_date: Option<usize>,
    last_date: Option<usize>,
    run_time: Option<usize>,
    work_time: Option<usize>,
    pause: Option<usize>,
    jump_fwd: Option<usize>,
    jump_bwd: Option<usize>,
    time_stamp: Option<usize>,
    level: Option<usize>,
    client_id: Option<usize>,
    rate: Option<usize>,
    status: Option<usize>,
    invoice_no: Option<usize>,
    timecode_diff: Option<usize>,
    eq_setting: Option<usize>,
    volume: Option<usize>,
    style_id: Option<usize>,
    document: Option<usize>,
}

impl JobColumns {
    fn from_statement(statement: &rusqlite::Statement<'_>) -> Self {
        let index = |name: &str| statement.column_index(name).ok();
        Self {
            audio_file: index("AudioFile"),
            start_date: index("Start_date"),
            last_date: index("Last_date"),
            run_time: index("Run_time"),
            work_time: index("Work_time"),
            pause: index("Pause"),
            jump_fwd: index("Jump_fwd"),
            jump_bwd: index("Jump_bwd"),
            time_stamp: index("Time_stamp"),
            level: index("Level"),
            client_id: index("Client_id"),
            rate: index("Rate"),
            status: index("Status"),
            invoice_no: index("InvoiceNo"),
            timecode_diff: index("Timecode_diff"),
            eq_setting: index("Eq_setting"),
            volume: index("Volume"),
            style_id: index("Style_id"),
            document: index("Document"),
        }
    }

    fn read(&self, row: &rusqlite::Row<'_>) -> rusqlite::Result<Job> {
        Ok(Job {
            audio_file: PathBuf::from(self.text(row, self.audio_file)),
            start_date: self.text(row, self.start_date),
            last_date: self.text(row, self.last_date),
            run_time: self.integer(row, self.run_time)?,
            work_time: self.real(row, self.work_time)?,
            pause: self.integer(row, self.pause)?,
            jump_fwd: self.integer(row, self.jump_fwd)?,
            jump_bwd: self.integer(row, self.jump_bwd)?,
            time_stamp: self.integer(row, self.time_stamp)?,
            level: self.real(row, self.level)?,
            client_id: self.integer(row, self.client_id)?,
            rate: self.integer(row, self.rate)?,
            status: JobStatus::from_code(self.integer(row, self.status)?),
            invoice_no: self.integer(row, self.invoice_no)?,
            timecode_diff: self.integer(row, self.timecode_diff)?,
            eq_setting: self.text(row, self.eq_setting),
            volume: self.integer(row, self.volume)?,
            style_id: self.integer(row, self.style_id)?,
            document: self.text(row, self.document),
        })
    }

    fn integer(&self, row: &rusqlite::Row<'_>, index: Option<usize>) -> rusqlite::Result<i64> {
        match index {
            Some(index) => value_i64(row, index),
            None => Ok(0),
        }
    }

    fn real(&self, row: &rusqlite::Row<'_>, index: Option<usize>) -> rusqlite::Result<f64> {
        match index {
            Some(index) => value_f64(row, index),
            None => Ok(0.0),
        }
    }

    fn text(&self, row: &rusqlite::Row<'_>, index: Option<usize>) -> String {
        index
            .map(|index| value_string(row, index))
            .unwrap_or_default()
    }
}

/// Read an integer column from either an integer or the text an old database
/// may carry after an ALTER TABLE.
fn value_i64(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<i64> {
    Ok(match row.get_ref(index)? {
        ValueRef::Null => 0,
        ValueRef::Integer(value) => value,
        ValueRef::Real(value) => value as i64,
        ValueRef::Text(bytes) => std::str::from_utf8(bytes)
            .ok()
            .and_then(|text| text.trim().parse::<f64>().ok())
            .map(|value| value as i64)
            .unwrap_or(0),
        ValueRef::Blob(_) => 0,
    })
}

fn value_f64(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<f64> {
    Ok(match row.get_ref(index)? {
        ValueRef::Null => 0.0,
        ValueRef::Integer(value) => value as f64,
        ValueRef::Real(value) => value,
        ValueRef::Text(bytes) => std::str::from_utf8(bytes)
            .ok()
            .and_then(|text| text.trim().parse::<f64>().ok())
            .unwrap_or(0.0),
        ValueRef::Blob(_) => 0.0,
    })
}

fn value_string(row: &rusqlite::Row<'_>, index: usize) -> String {
    match row.get_ref(index) {
        Ok(ValueRef::Null) => String::new(),
        Ok(ValueRef::Integer(value)) => value.to_string(),
        Ok(ValueRef::Real(value)) => format!("{value}"),
        Ok(ValueRef::Text(bytes)) => String::from_utf8_lossy(bytes).into_owned(),
        Ok(ValueRef::Blob(_)) | Err(_) => String::new(),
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use super::*;

    fn database() -> (tempfile::TempDir, PathBuf) {
        let directory = tempfile::TempDir::new().expect("temp dir");
        let path = directory.path().join("stenora.db");
        (directory, path)
    }

    /// table -> ordered column names, for the compatibility assertion.
    fn schema_shape(conn: &Connection) -> BTreeMap<String, Vec<String>> {
        let mut statement = conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = 'table' \
                 AND name NOT LIKE 'sqlite_%' ORDER BY name",
            )
            .expect("tables");
        let names: Vec<String> = statement
            .query_map([], |row| row.get(0))
            .expect("table names")
            .collect::<rusqlite::Result<_>>()
            .expect("table names");

        let mut shape = BTreeMap::new();
        for name in names {
            let mut columns = conn
                .prepare(&format!("PRAGMA table_info(\"{name}\")"))
                .expect("table info");
            let column_names = columns
                .query_map([], |row| row.get::<_, String>(1))
                .expect("columns")
                .collect::<rusqlite::Result<Vec<_>>>()
                .expect("columns");
            shape.insert(name, column_names);
        }
        shape
    }

    fn trigger_names(conn: &Connection) -> Vec<String> {
        let mut statement = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'trigger' ORDER BY name")
            .expect("triggers");
        statement
            .query_map([], |row| row.get(0))
            .expect("trigger names")
            .collect::<rusqlite::Result<_>>()
            .expect("trigger names")
    }

    #[test]
    fn a_fresh_database_has_wal_mode_and_schema_version_one() {
        let (_directory, path) = database();
        let store = SqliteJobStore::open(&path).expect("open");

        let version: i64 = store
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("version");
        let mode: String = store
            .conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .expect("journal mode");

        assert_eq!(version, 1);
        assert_eq!(mode.to_ascii_lowercase(), "wal");
    }

    #[test]
    fn a_fresh_database_matches_the_legacy_fixture() {
        let (_directory, path) = database();
        let store = SqliteJobStore::open(&path).expect("open");

        let fixture_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures")
            .join("db")
            .join("schema.sql");
        let fixture = Connection::open_in_memory().expect("fixture db");
        fixture
            .execute_batch(&std::fs::read_to_string(fixture_path).expect("fixture schema"))
            .expect("apply fixture schema");

        assert_eq!(schema_shape(&store.conn), schema_shape(&fixture));
        assert_eq!(trigger_names(&store.conn), trigger_names(&fixture));
    }

    #[test]
    fn opening_a_legacy_database_keeps_its_rows_and_sets_the_version() {
        let (_directory, path) = database();
        let legacy = Connection::open(&path).expect("legacy db");
        legacy
            .execute_batch(
                "CREATE TABLE Fs3 (AudioFile CHAR(150) PRIMARY KEY NOT NULL, \
                                   Start_date INT DEFAULT CURRENT_DATE, Last_date INT DEFAULT CURRENT_DATE, \
                                   Run_time INT, Work_time NUMERIC, Pause INT, Jump_fwd INT, Jump_bwd INT, \
                                   Time_stamp INT, Level NUMERIC, Client_id INT, Rate INT DEFAULT 0, \
                                   Status INT DEFAULT 0, InvoiceNo INT DEFAULT 0); \
                 INSERT INTO Fs3 (AudioFile, Start_date, Last_date, Run_time, Work_time, Pause, \
                                  Jump_fwd, Jump_bwd, Time_stamp, Level, Client_id, Rate, Status, InvoiceNo) \
                 VALUES ('/old/job.mp3', 20240115, 20240122, 100, 20.5, 3, 4, 5, 0, 0.1, 2, 1, 2, 0);",
            )
            .expect("legacy rows");
        drop(legacy);

        let store = SqliteJobStore::open(&path).expect("open legacy");
        let job = store
            .job(Path::new("/old/job.mp3"))
            .expect("read job")
            .expect("job exists");

        assert_eq!(job.start_date, "20240115");
        assert_eq!(job.work_time, 20.5);
        assert_eq!(job.status, JobStatus::Finished);
        assert_eq!(job.client_id, 2);
        let version: i64 = store
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("version");
        assert_eq!(version, 1);
    }

    #[test]
    fn a_job_round_trips_and_a_second_save_updates_in_place() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");

        let mut job = Job::new(PathBuf::from("/media/tone.flac"));
        job.run_time = 60;
        job.work_time = 12.5;
        job.pause = 2;
        job.jump_fwd = 3;
        job.jump_bwd = 4;
        job.client_id = 1;
        job.status = JobStatus::InProgress;
        job.document = "notes.odt".to_string();
        store.save_job(&job).expect("insert");

        let mut stored = store
            .job(Path::new("/media/tone.flac"))
            .expect("read")
            .expect("job");
        assert_eq!(stored.start_date.len(), 8, "local date filled in");
        assert_eq!(stored.run_time, 60);
        assert_eq!(stored.work_time, 12.5);
        assert_eq!(stored.pause, 2);
        assert_eq!(stored.jump_fwd, 3);
        assert_eq!(stored.jump_bwd, 4);
        assert_eq!(stored.client_id, 1);
        assert_eq!(stored.status, JobStatus::InProgress);
        assert_eq!(stored.document, "notes.odt");
        let start_date = stored.start_date.clone();

        stored.work_time = 20.0;
        stored.status = JobStatus::Finished;
        store.save_job(&stored).expect("update");

        let rows: i64 = store
            .conn
            .query_row("SELECT count(*) FROM Fs3", [], |row| row.get(0))
            .expect("count");
        assert_eq!(rows, 1);
        let reread = store
            .job(Path::new("/media/tone.flac"))
            .expect("read")
            .expect("job");
        assert_eq!(reread.work_time, 20.0);
        assert_eq!(reread.status, JobStatus::Finished);
        assert_eq!(reread.start_date, start_date);
    }

    #[test]
    fn file_uris_and_plain_paths_are_the_same_key() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");
        store
            .conn
            .execute_batch(
                "INSERT INTO Fs3 (AudioFile, Run_time, Status) \
                 VALUES ('file:///media/tone.flac', 10, 0); \
                 INSERT INTO Recent (Filename, TimeStamp, Icon) \
                 VALUES ('file:///media/tone.flac', '00:00', 'audio');",
            )
            .expect("legacy rows");

        let job = store
            .job(Path::new("/media/tone.flac"))
            .expect("read")
            .expect("job");
        assert_eq!(job.run_time, 10);

        store.save_job(&job).expect("update legacy row");
        let rows: i64 = store
            .conn
            .query_row("SELECT count(*) FROM Fs3", [], |row| row.get(0))
            .expect("count");
        assert_eq!(
            rows, 1,
            "the update must match the URI row, not duplicate it"
        );
        let stored_key: String = store
            .conn
            .query_row("SELECT AudioFile FROM Fs3", [], |row| row.get(0))
            .expect("key");
        assert_eq!(stored_key, "file:///media/tone.flac");

        store
            .record_recent(
                &RecentEntry::new(Path::new("/media/tone.flac"), "00:00"),
                10,
            )
            .expect("replace recent");
        let entries = store.recent(10).expect("recent");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].filename, PathBuf::from("/media/tone.flac"));
    }

    #[test]
    fn recent_replaces_the_same_position_and_trims_the_oldest() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");

        store
            .record_recent(&RecentEntry::new(Path::new("/media/a.flac"), "00:00"), 3)
            .expect("a");
        store
            .record_recent(&RecentEntry::new(Path::new("/media/b.flac"), "00:00"), 3)
            .expect("b");
        // The exact same file/position is replaced, not duplicated.
        store
            .record_recent(&RecentEntry::new(Path::new("/media/a.flac"), "00:00"), 3)
            .expect("a again");
        // A different position for the same file is a separate resume point.
        store
            .record_recent(&RecentEntry::new(Path::new("/media/a.flac"), "01:05"), 3)
            .expect("a resumed");

        let entries = store.recent(10).expect("recent");
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].filename, PathBuf::from("/media/a.flac"));
        assert_eq!(entries[0].position, "01:05");
        assert_eq!(entries[1].position, "00:00");
        assert_eq!(entries[1].filename, PathBuf::from("/media/a.flac"));
        assert_eq!(entries[2].filename, PathBuf::from("/media/b.flac"));

        store
            .record_recent(&RecentEntry::new(Path::new("/media/c.flac"), "00:00"), 3)
            .expect("c");
        let entries = store.recent(10).expect("recent");
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].filename, PathBuf::from("/media/c.flac"));
        assert!(
            entries
                .iter()
                .all(|entry| entry.filename.as_path() != Path::new("/media/b.flac")),
            "the oldest entry should have been trimmed: {entries:?}"
        );

        store
            .record_recent(&RecentEntry::new(Path::new("/media/d.flac"), "00:00"), 0)
            .expect("clear");
        assert!(store.recent(10).expect("recent").is_empty());
    }

    #[test]
    fn a_reader_sees_a_writer_while_the_session_is_open() {
        let (_directory, path) = database();
        let mut writer = SqliteJobStore::open(&path).expect("writer");
        let reader = SqliteJobStore::open(&path).expect("reader");

        let mut job = Job::new(PathBuf::from("/media/tone.flac"));
        job.run_time = 10;
        writer.save_job(&job).expect("write");

        let seen = reader
            .job(Path::new("/media/tone.flac"))
            .expect("read")
            .expect("job");
        assert_eq!(seen.run_time, 10);
    }

    #[test]
    fn read_only_inspection_tolerates_columns_missing_from_an_old_database() {
        let (_directory, path) = database();
        let legacy = Connection::open(&path).expect("legacy db");
        legacy
            .execute_batch(
                "CREATE TABLE Fs3 (AudioFile CHAR(150) PRIMARY KEY NOT NULL, \
                                   Run_time INT, Status INT); \
                 INSERT INTO Fs3 (AudioFile, Run_time, Status) \
                 VALUES ('/old/job.mp3', 7, 1);",
            )
            .expect("legacy rows");
        drop(legacy);

        let store = SqliteJobStore::open_read_only(&path).expect("read-only open");
        let jobs = store.list_jobs().expect("list");
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].audio_file, PathBuf::from("/old/job.mp3"));
        assert_eq!(jobs[0].run_time, 7);
        assert_eq!(jobs[0].status, JobStatus::InProgress);
        assert_eq!(jobs[0].work_time, 0.0);
        assert_eq!(jobs[0].document, "");
    }

    #[test]
    fn a_fresh_database_has_the_reference_invoice_defaults() {
        let (_directory, path) = database();
        let store = SqliteJobStore::open(&path).expect("open");
        let invoice = store.invoice_info().expect("invoice").expect("row");
        assert_eq!(invoice.invoice_no, 10_000);
        assert_eq!(invoice.table_name, "Table1");
        assert_eq!(invoice.doc_cell, "F2");
        assert_eq!(invoice.calc_cell, "Invoice_Number");
    }

    #[test]
    fn the_next_invoice_number_is_returned_then_incremented() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");
        assert_eq!(store.next_invoice_number().expect("first"), 10_000);
        assert_eq!(store.next_invoice_number().expect("second"), 10_001);
    }

    #[test]
    fn writer_data_reads_clients_finished_jobs_and_document_matches() {
        let (_directory, path) = database();
        let connection = Connection::open(&path).expect("fixture");
        connection
            .execute_batch(include_str!("../fixtures/db/schema.sql"))
            .expect("schema");
        connection
            .execute_batch(include_str!("../fixtures/db/seed.sql"))
            .expect("seed");
        drop(connection);
        let store = SqliteJobStore::open(&path).expect("open");

        let client = store.client(1).expect("client").expect("row");
        assert_eq!(client.name, "Example Client Ltd");
        assert_eq!(client.address[3], "");
        assert!(store.client(999).expect("lookup").is_none());

        let jobs = store.finished_jobs(1).expect("finished");
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].run_time, 5_400);
        assert_eq!(jobs[0].rate, 2);

        assert_eq!(
            store.audio_for_document("Interview One").expect("lookup"),
            Some(PathBuf::from("/home/example/audio/interview-001.mp3"))
        );
        assert_eq!(
            store
                .audio_for_document("No Such Document")
                .expect("lookup"),
            None
        );
    }

    #[test]
    fn a_newer_schema_is_rejected_with_a_clear_message() {
        let (_directory, path) = database();
        let connection = Connection::open(&path).expect("db");
        connection
            .execute_batch("PRAGMA user_version = 99;")
            .expect("version");
        drop(connection);

        let error = SqliteJobStore::open(&path).expect_err("newer schema");
        assert!(
            error.to_string().contains("newer than this build"),
            "{error}"
        );
    }
}
