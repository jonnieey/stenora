//! SQLite-backed style lookup, job records and the recent-file list.
//!
//! The schema keeps FS3-compatible table and column names so an older database
//! remains readable. A fresh database is created with the current layout and
//! `PRAGMA user_version = 2`; migrations are applied in version order. WAL mode
//! and a busy timeout let a stateless CLI command read the database while a
//! session is writing it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, OptionalExtension};

use crate::domain::{
    CachedPeaks, FileFingerprint, Job, JobStatus, JobStore, LoggedSentence, QueueAddOutcome,
    QueueEntry, RecentEntry, Silence, StoreError, MAX_QUEUE_ENTRIES,
};
use crate::proto::writer::{ClientRecord, FinishedJob, InvoiceInfo, WriterData};
use crate::style::{
    normalized_client_name, validate_client_name, validate_stamp_style, ClientStyle,
    StyleAdminStore, StyleStore, StyleType,
};
use crate::timestamp::StampStyle;

/// How long a read waits for a session's write lock before giving up.
///
/// ADR/spec: the database uses WAL and a busy timeout so a stateless CLI
/// command can run while a session is open.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// The schema version this build understands.
pub const SCHEMA_VERSION: i64 = 7;

const SCHEMA_V1: &str = include_str!("schema.sql");
const SCHEMA_V2: &str = include_str!("schema_v2.sql");
const SCHEMA_V3: &str = include_str!("schema_v3.sql");
const SCHEMA_V4: &str = include_str!("schema_v4.sql");
const SCHEMA_V5: &str = include_str!("schema_v5.sql");
const SCHEMA_V6: &str = include_str!("schema_v6.sql");
const SCHEMA_V7: &str = include_str!("schema_v7.sql");

/// Columns the reference adds with `ALTER TABLE` on older databases. A fresh
/// database already has them; this keeps a 6.0/8.0-era file readable.
const LEGACY_COLUMNS: &[(&str, &str, &str)] = &[
    ("Stenora", "Timecode_diff", "INT DEFAULT 0"),
    ("Stenora", "Eq_setting", "TEXT DEFAULT ''"),
    ("Stenora", "Volume", "INT DEFAULT 0"),
    ("Stenora", "Style_id", "INT DEFAULT 0"),
    ("Stenora", "Document", "TEXT DEFAULT ''"),
    ("Clients", "Doc_format", "TEXT DEFAULT ''"),
    ("TimeStampStyles", "Precision", "int"),
    ("Notes", "Deadline", "INT DEFAULT 0"),
];

/// A read-only view of the legacy `TimeStampStyles` and `Clients` tables.
pub struct SqliteStyleStore {
    conn: Connection,
    /// Pre-v7 databases store legacy hmformat 0-6 (now 1-7); shift on read.
    legacy_hmformat: bool,
}

impl SqliteStyleStore {
    pub fn open_read_only(path: &Path) -> Result<Self, StoreError> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|error| StoreError::new(format!("cannot open {}: {error}", path.display())))?;
        conn.busy_timeout(BUSY_TIMEOUT).map_err(|error| {
            StoreError::new(format!("cannot configure {}: {error}", path.display()))
        })?;
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap_or(0);
        Ok(Self {
            conn,
            legacy_hmformat: version < 7,
        })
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

        let legacy_hmformat = self.legacy_hmformat;
        statement
            .query_row(rusqlite::params![style_type.as_str(), style_id], |row| {
                read_stamp_style(row, 0, legacy_hmformat)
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

fn read_stamp_style(
    row: &rusqlite::Row<'_>,
    base: usize,
    legacy_hmformat: bool,
) -> rusqlite::Result<StampStyle> {
    let mut hmformat = ranged(row, base + 11, 7)? as u8;
    if legacy_hmformat && hmformat <= 6 {
        hmformat += 1;
    }
    Ok(StampStyle {
        prefix: text(row, base)?,
        suffix: text(row, base + 1)?,
        delimiter: text(row, base + 2)?,
        weight: text(row, base + 3)?,
        slant: text(row, base + 4)?,
        underline: text(row, base + 5)?,
        font: text(row, base + 6)?,
        fontsize: integer(row, base + 7)?,
        textcolour: colour(row, base + 8)?,
        bgcolour: colour(row, base + 9)?,
        format: ranged(row, base + 10, 3)? as u8,
        hmformat,
        precision: ranged(row, base + 12, 3)? as u8,
    })
}

fn style_store_error(error: rusqlite::Error) -> StoreError {
    StoreError::new(format!("style lookup failed: {error}"))
}

impl StyleStore for SqliteJobStore {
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
            .map_err(style_store_error)?;
        let legacy_hmformat = self.legacy_hmformat;
        statement
            .query_row(rusqlite::params![style_type.as_str(), style_id], |row| {
                read_stamp_style(row, 0, legacy_hmformat)
            })
            .optional()
            .map_err(style_store_error)
    }

    fn client_style(
        &self,
        client_id: i64,
        style_type: StyleType,
    ) -> Result<ClientStyle, StoreError> {
        let sql = format!(
            "SELECT {} FROM Clients WHERE Client_id = ?1",
            style_type.client_column()
        );
        let mut statement = self.conn.prepare_cached(&sql).map_err(style_store_error)?;
        let row = statement
            .query_row([client_id], |row| row.get::<_, Option<i64>>(0))
            .optional()
            .map_err(style_store_error)?;
        Ok(match row {
            None => ClientStyle::MissingClient,
            Some(None) => ClientStyle::Unset,
            Some(Some(style_id)) => ClientStyle::StyleId(style_id),
        })
    }
}

impl StyleAdminStore for SqliteJobStore {
    fn list_styles(&self, style_type: StyleType) -> Result<Vec<(i64, StampStyle)>, StoreError> {
        let mut statement = self
            .conn
            .prepare_cached(
                "SELECT Style_id, Stamp_prefix, Stamp_suffix, Stamp_delimiter, \
                        Stamp_weight, Stamp_slant, Stamp_underline, Stamp_font, \
                        Stamp_fontsize, Stamp_textcolour, Stamp_bgcolour, \
                        Stamp_format, Stamp_hmformat, Precision \
                 FROM TimeStampStyles WHERE Style_type = ?1 ORDER BY Style_id",
            )
            .map_err(style_store_error)?;
        let legacy_hmformat = self.legacy_hmformat;
        let rows = statement
            .query_map([style_type.as_str()], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    read_stamp_style(row, 1, legacy_hmformat)?,
                ))
            })
            .map_err(style_store_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(style_store_error)?;
        Ok(rows)
    }

    fn create_style(
        &mut self,
        style_type: StyleType,
        style: &StampStyle,
    ) -> Result<i64, StoreError> {
        if let Err(message) = validate_stamp_style(style) {
            return Err(StoreError::new(message));
        }
        let transaction = self.conn.transaction().map_err(Self::error)?;
        let new_id: i64 = transaction
            .query_row(
                "SELECT COALESCE(MAX(Style_id), 0) + 1 FROM TimeStampStyles \
                 WHERE Style_type = ?1",
                [style_type.as_str()],
                |row| row.get(0),
            )
            .map_err(Self::error)?;
        transaction
            .execute(
                "INSERT INTO TimeStampStyles \
                    (Style_type, Style_id, Stamp_prefix, Stamp_suffix, \
                     Stamp_delimiter, Stamp_weight, Stamp_slant, Stamp_underline, \
                     Stamp_font, Stamp_fontsize, Stamp_textcolour, Stamp_bgcolour, \
                     Stamp_format, Stamp_hmformat, Precision) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
                rusqlite::params![
                    style_type.as_str(),
                    new_id,
                    style.prefix,
                    style.suffix,
                    style.delimiter,
                    style.weight,
                    style.slant,
                    style.underline,
                    style.font,
                    style.fontsize,
                    style.textcolour.trim_matches('#'),
                    style.bgcolour.trim_matches('#'),
                    style.format,
                    style.hmformat,
                    style.precision,
                ],
            )
            .map_err(Self::error)?;
        transaction.commit().map_err(Self::error)?;
        Ok(new_id)
    }

    fn delete_style(&mut self, style_type: StyleType, style_id: i64) -> Result<(), StoreError> {
        if style_id <= 0 {
            return Err(StoreError::new(
                "cannot delete style 0 or the generated default; only custom styles (Style_id > 0) can be deleted",
            ));
        }
        // Reset every client column pointing at the deleted id to style 0 in
        // the same transaction, so no client column dangles at a missing id.
        // `Unclearends` reads the Unclear column, so both types reset it.
        let transaction = self.conn.transaction().map_err(Self::error)?;
        let column = style_type.client_column();
        let sql = format!("UPDATE Clients SET {column} = 0 WHERE {column} = ?1");
        transaction.execute(&sql, [style_id]).map_err(Self::error)?;
        let deleted = transaction
            .execute(
                "DELETE FROM TimeStampStyles WHERE Style_type = ?1 AND Style_id = ?2",
                rusqlite::params![style_type.as_str(), style_id],
            )
            .map_err(Self::error)?;
        if deleted == 0 {
            return Err(StoreError::new(format!(
                "style {style_type} #{style_id} not found"
            )));
        }
        transaction.commit().map_err(Self::error)?;
        Ok(())
    }

    fn list_clients(&self) -> Result<Vec<crate::style::ClientOption>, StoreError> {
        let mut statement = self
            .conn
            .prepare_cached("SELECT Client_id, Client_name FROM Clients ORDER BY Client_id")
            .map_err(Self::error)?;
        let rows = statement
            .query_map([], |row| {
                Ok(crate::style::ClientOption {
                    client_id: row.get(0)?,
                    name: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                })
            })
            .map_err(Self::error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Self::error)?;
        Ok(rows)
    }

    fn assign_client_style(
        &mut self,
        client_id: i64,
        style_type: StyleType,
        style_id: i64,
    ) -> Result<(), StoreError> {
        let sql = format!(
            "UPDATE Clients SET {} = ?1 WHERE Client_id = ?2",
            style_type.client_column()
        );
        let updated = self
            .conn
            .execute(&sql, rusqlite::params![style_id, client_id])
            .map_err(Self::error)?;
        if updated == 0 {
            return Err(StoreError::new(format!("client #{client_id} not found")));
        }
        Ok(())
    }

    fn add_client(&mut self, name: &str) -> Result<i64, StoreError> {
        let trimmed = validate_client_name(name).map_err(StoreError::new)?;
        if let Some(existing) = Self::find_by_normalized(&self.conn, &trimmed)? {
            return Err(StoreError::new(format!(
                "client name {trimmed:?} already exists (#{existing})"
            )));
        }
        let transaction = self.conn.transaction().map_err(Self::error)?;
        let new_id: i64 = transaction
            .query_row(
                "SELECT COALESCE(MAX(Client_id), 0) + 1 FROM Clients",
                [],
                |row| row.get(0),
            )
            .map_err(Self::error)?;
        match transaction.execute(
            "INSERT INTO Clients (Client_id, Client_name) VALUES (?1, ?2)",
            rusqlite::params![new_id, trimmed],
        ) {
            Ok(_) => transaction.commit().map_err(Self::error)?,
            Err(error) if Self::is_unique_violation(&error) => {
                return Err(StoreError::new(format!(
                    "client name {trimmed:?} already exists"
                )));
            }
            Err(error) => return Err(Self::error(error)),
        }
        Ok(new_id)
    }

    fn rename_client(&mut self, client_id: i64, name: &str) -> Result<(), StoreError> {
        let trimmed = validate_client_name(name).map_err(StoreError::new)?;
        if Self::client_name(&self.conn, client_id)?.is_none() {
            return Err(StoreError::new(format!("client #{client_id} not found")));
        }
        if let Some(existing) = Self::find_by_normalized(&self.conn, &trimmed)? {
            if existing != client_id {
                return Err(StoreError::new(format!(
                    "client name {trimmed:?} already exists"
                )));
            }
        }
        let transaction = self.conn.transaction().map_err(Self::error)?;
        match transaction.execute(
            "UPDATE Clients SET Client_name = ?1 WHERE Client_id = ?2",
            rusqlite::params![trimmed, client_id],
        ) {
            Ok(_) => transaction.commit().map_err(Self::error),
            Err(error) if Self::is_unique_violation(&error) => Err(StoreError::new(format!(
                "client name {trimmed:?} already exists"
            ))),
            Err(error) => Err(Self::error(error)),
        }
    }

    fn delete_client(&mut self, client_id: i64) -> Result<(usize, usize), StoreError> {
        let transaction = self.conn.transaction().map_err(Self::error)?;
        // Detach jobs first: Stenora.Client_id -> NULL. Style rows stay.
        let detached_jobs = transaction
            .execute(
                "UPDATE Stenora SET Client_id = NULL WHERE Client_id = ?1",
                [client_id],
            )
            .map_err(Self::error)?;
        // Detach recents recorded with this client: Recent.client_id -> NULL.
        // Guarded so a pre-v6 read-only-shaped layout without the column
        // still deletes the client instead of failing the open.
        let detached_recents = if Self::row_has_column_in(&transaction, "Recent", "client_id") {
            transaction
                .execute(
                    "UPDATE Recent SET client_id = NULL WHERE client_id = ?1",
                    [client_id],
                )
                .map_err(Self::error)?
        } else {
            0
        };
        let deleted = transaction
            .execute("DELETE FROM Clients WHERE Client_id = ?1", [client_id])
            .map_err(Self::error)?;
        if deleted == 0 {
            return Err(StoreError::new(format!("client #{client_id} not found")));
        }
        transaction.commit().map_err(Self::error)?;
        Ok((detached_jobs, detached_recents))
    }

    fn resolve_client(&self, token: &str) -> Result<Option<i64>, StoreError> {
        let trimmed = token.trim();
        // Number-first: a numeric token tries Client_id, then falls back to
        // the exact (trimmed) name, case-insensitively.
        if let Ok(id) = trimmed.parse::<i64>() {
            if Self::client_name(&self.conn, id)?.is_some() {
                return Ok(Some(id));
            }
        }
        Self::find_by_normalized(&self.conn, trimmed)
    }
}

impl SqliteJobStore {
    fn client_name(conn: &Connection, client_id: i64) -> Result<Option<String>, StoreError> {
        let mut statement = conn
            .prepare_cached("SELECT Client_name FROM Clients WHERE Client_id = ?1")
            .map_err(Self::error)?;
        let found = statement
            .query_row([client_id], |row| row.get::<_, Option<String>>(0))
            .optional()
            .map_err(Self::error)?;
        Ok(found.flatten())
    }

    /// Look up a client by normalized (trimmed, ASCII-folded) name,
    /// returning its id when a row matches.
    fn find_by_normalized(conn: &Connection, trimmed: &str) -> Result<Option<i64>, StoreError> {
        let wanted = normalized_client_name(trimmed);
        let mut statement = conn
            .prepare_cached("SELECT Client_id, Client_name FROM Clients ORDER BY Client_id")
            .map_err(Self::error)?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                ))
            })
            .map_err(Self::error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Self::error)?;
        for (id, name) in rows {
            if normalized_client_name(&name) == wanted {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    fn is_unique_violation(error: &rusqlite::Error) -> bool {
        error.to_string().to_ascii_lowercase().contains("unique")
    }

    /// Whether `table` carries `column` (for read-only opens of pre-v6 DBs).
    fn row_has_column(conn: &Connection, table: &str, column: &str) -> bool {
        Self::row_has_column_in(conn, table, column)
    }

    fn row_has_column_in(conn: &Connection, table: &str, column: &str) -> bool {
        let sql = "SELECT count(*) FROM pragma_table_info(?1) WHERE name = ?2";
        conn.query_row(sql, rusqlite::params![table, column], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap_or(0)
            > 0
    }
}

/// A read-write store for `Stenora` and `Recent`.
#[derive(Debug)]
pub struct SqliteJobStore {
    conn: Connection,
    /// Pre-v7 databases store legacy hmformat 0-6 (now 1-7); shift on read.
    legacy_hmformat: bool,
}

impl SqliteJobStore {
    /// The spelling of a file's `Stenora` key. New silences use the same one, so
    /// a legacy `file://` database keeps all its per-file rows together.
    fn stored_job_key(&self, path: &Path) -> Result<String, StoreError> {
        let (key, uri) = key_variants(path);
        let mut statement = self
            .conn
            .prepare_cached(
                "SELECT AudioFile FROM Stenora WHERE AudioFile = ?1 OR AudioFile = ?2 LIMIT 1",
            )
            .map_err(Self::error)?;
        let stored = statement
            .query_row([&key, &uri], |row| row.get::<_, String>(0))
            .optional()
            .map_err(Self::error)?;
        Ok(stored.unwrap_or(key))
    }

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
        Ok(Self {
            conn,
            legacy_hmformat: false,
        })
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
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap_or(0);
        Ok(Self {
            conn,
            legacy_hmformat: version < 7,
        })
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
            .prepare("SELECT * FROM Stenora ORDER BY AudioFile")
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
            .prepare_cached("SELECT * FROM Stenora WHERE AudioFile = ?1 OR AudioFile = ?2")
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
        // Unassigned is SQL NULL, never placeholder 0 (reads back as 0).
        let client_id_param = (job.client_id != 0).then_some(job.client_id);
        // UPDATE first: REPLACE would delete and reinsert the row, firing the
        // cascade triggers that clear Recent, Queue, Notes and silences.
        let updated = self
            .conn
            .execute(
                "UPDATE Stenora SET Last_date = strftime('%Y%m%d','now','localtime'), \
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
                    client_id_param,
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
                    "INSERT INTO Stenora \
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
                        client_id_param,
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
        // The row is stamped with the job's client at play time (0/unassigned
        // stays NULL); a later reassignment keeps this value until replay.
        let client_id_param = (entry.client_id != 0).then_some(entry.client_id);
        transaction
            .execute(
                "INSERT INTO Recent (Filename, TimeStamp, Icon, client_id) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![key, entry.position, entry.icon, client_id_param],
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
        // `Recent.client_id` is the recorded client at play time, not a live
        // join with `Stenora`. Old rows (NULL) resume unassigned. A database
        // opened read-only without the v6 column (pre-migration) still lists
        // recents as unassigned instead of failing.
        let (sql, has_column) = if Self::row_has_column(&self.conn, "Recent", "client_id") {
            (
                "SELECT Filename, TimeStamp, Icon, client_id FROM Recent ORDER BY rowid DESC LIMIT ?1",
                true,
            )
        } else {
            (
                "SELECT Filename, TimeStamp, Icon, NULL FROM Recent ORDER BY rowid DESC LIMIT ?1",
                false,
            )
        };
        let mut statement = self.conn.prepare_cached(sql).map_err(Self::error)?;
        let rows = statement
            .query_map([limit], |row| {
                Ok(RecentEntry {
                    filename: PathBuf::from(value_string(row, 0)),
                    position: value_string(row, 1),
                    icon: value_string(row, 2),
                    client_id: if has_column {
                        row.get::<_, Option<i64>>(3)?.unwrap_or(0)
                    } else {
                        0
                    },
                })
            })
            .map_err(Self::error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Self::error)?;
        Ok(rows)
    }

    fn silences(&self, path: &Path) -> Result<Vec<Silence>, StoreError> {
        let (key, uri) = key_variants(path);
        let mut statement = self
            .conn
            .prepare_cached(
                "SELECT silence_start, silence_end, jump, duration FROM silence \
                 WHERE AudioFile = ?1 OR AudioFile = ?2 ORDER BY jump ASC",
            )
            .map_err(Self::error)?;
        let rows = statement
            .query_map([key, uri], |row| {
                let start = value_string(row, 0);
                let end = value_string(row, 1);
                let jump_seconds = value_f64(row, 2)?;
                let duration_seconds = value_f64(row, 3)?;
                let jump_ms = jump_seconds * 1000.0;
                // A corrupt legacy row without a readable start falls back to
                // the adjusted start implied by the stored end and duration:
                // start was moved +1 s and end -1 s, hence the 2 s.
                let start_ms = parse_clock_seconds(&start)
                    .map(|seconds| seconds * 1000.0)
                    .unwrap_or_else(|| {
                        (jump_seconds - duration_seconds + 2.0).clamp(0.0, jump_seconds) * 1000.0
                    });
                let end_ms = parse_clock_seconds(&end)
                    .map(|seconds| seconds * 1000.0)
                    .unwrap_or(jump_ms);
                Ok(Silence {
                    start_ms,
                    end_ms,
                    jump_ms,
                    duration_ms: duration_seconds * 1000.0,
                })
            })
            .map_err(Self::error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Self::error)?;
        Ok(rows)
    }

    fn replace_silences(&mut self, path: &Path, silences: &[Silence]) -> Result<(), StoreError> {
        let stored_key = self.stored_job_key(path)?;
        let (key, uri) = key_variants(Path::new(&stored_key));
        let transaction = self.conn.transaction().map_err(Self::error)?;
        transaction
            .execute(
                "DELETE FROM silence WHERE AudioFile = ?1 OR AudioFile = ?2",
                rusqlite::params![key, uri],
            )
            .map_err(Self::error)?;
        for silence in silences {
            transaction
                .execute(
                    "INSERT OR REPLACE INTO silence \
                        (AudioFile, silence_start, silence_end, jump, duration) \
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    rusqlite::params![
                        stored_key,
                        silence.start_text(),
                        silence.end_text(),
                        silence.jump_ms / 1000.0,
                        silence.duration_ms / 1000.0,
                    ],
                )
                .map_err(Self::error)?;
        }
        transaction.commit().map_err(Self::error)
    }

    fn queue(&self) -> Result<Vec<QueueEntry>, StoreError> {
        // Queue rows written by the reference may use either spelling for the
        // same file. Match the `Stenora` row across both, as the rest of the store
        // does, so a queued file that has been played still shows its status.
        let mut statement = self
            .conn
            .prepare_cached(
                "SELECT q.Filename, \
                        (SELECT f.Status FROM Stenora f \
                          WHERE f.AudioFile = q.Filename \
                             OR f.AudioFile = CASE \
                                  WHEN q.Filename LIKE 'file://%' \
                                  THEN substr(q.Filename, 8) \
                                  ELSE 'file://' || q.Filename \
                                END \
                          LIMIT 1), \
                        (SELECT COALESCE(f.Client_id, 0) FROM Stenora f \
                           WHERE f.AudioFile = q.Filename \
                              OR f.AudioFile = CASE \
                                   WHEN q.Filename LIKE 'file://%' \
                                   THEN substr(q.Filename, 8) \
                                   ELSE 'file://' || q.Filename \
                                 END \
                           LIMIT 1) \
                 FROM Queue q ORDER BY q.rowid ASC",
            )
            .map_err(Self::error)?;
        let rows = statement
            .query_map([], |row| {
                let status = row.get::<_, Option<i64>>(1)?;
                Ok(QueueEntry {
                    filename: PathBuf::from(value_string(row, 0)),
                    status: status.map(JobStatus::from_code),
                    client_id: row.get::<_, Option<i64>>(2)?.unwrap_or(0),
                })
            })
            .map_err(Self::error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Self::error)?;
        Ok(rows)
    }

    fn add_to_queue(&mut self, path: &Path) -> Result<QueueAddOutcome, StoreError> {
        let stored_key = self.stored_job_key(path)?;
        let (key, uri) = key_variants(Path::new(&stored_key));

        let queued: i64 = self
            .conn
            .query_row(
                "SELECT count(*) FROM Queue WHERE Filename = ?1 OR Filename = ?2",
                rusqlite::params![key, uri],
                |row| row.get(0),
            )
            .map_err(Self::error)?;
        if queued > 0 {
            return Ok(QueueAddOutcome::Duplicate);
        }

        let total: i64 = self
            .conn
            .query_row("SELECT count(*) FROM Queue", [], |row| row.get(0))
            .map_err(Self::error)?;
        if usize::try_from(total).unwrap_or(usize::MAX) >= MAX_QUEUE_ENTRIES {
            return Ok(QueueAddOutcome::Full);
        }

        self.conn
            .execute(
                "INSERT INTO Queue (Filename) VALUES (?1)",
                rusqlite::params![stored_key],
            )
            .map_err(Self::error)?;
        Ok(QueueAddOutcome::Added)
    }

    fn remove_from_queue(&mut self, path: &Path) -> Result<usize, StoreError> {
        let (key, uri) = key_variants(path);
        self.conn
            .execute(
                "DELETE FROM Queue WHERE Filename = ?1 OR Filename = ?2",
                rusqlite::params![key, uri],
            )
            .map_err(Self::error)
    }

    fn clear_queue(&mut self) -> Result<usize, StoreError> {
        self.conn
            .execute("DELETE FROM Queue", [])
            .map_err(Self::error)
    }

    fn delete_job(&mut self, path: &Path) -> Result<bool, StoreError> {
        let (key, uri) = key_variants(path);
        let deleted = self
            .conn
            .execute(
                "DELETE FROM Stenora WHERE AudioFile = ?1 OR AudioFile = ?2",
                rusqlite::params![key, uri],
            )
            .map_err(Self::error)?;
        Ok(deleted > 0)
    }

    fn unassign_job(&mut self, path: &Path) -> Result<(), StoreError> {
        // `Client_id -> NULL`, never placeholder 0. A missing row is an error
        // so per-file failures stay visible.
        if self.job(path)?.is_none() {
            return Err(StoreError::new(format!(
                "no job record for {}",
                path.display()
            )));
        }
        let (key, uri) = key_variants(path);
        self.conn
            .execute(
                "UPDATE Stenora SET Client_id = NULL WHERE AudioFile = ?1 OR AudioFile = ?2",
                rusqlite::params![key, uri],
            )
            .map_err(Self::error)?;
        Ok(())
    }

    fn peaks(&self, path: &Path) -> Result<Option<CachedPeaks>, StoreError> {
        let (key, uri) = key_variants(path);
        let mut statement = self
            .conn
            .prepare_cached(
                "SELECT size, mtime, data FROM Peaks WHERE AudioFile = ?1 OR AudioFile = ?2 LIMIT 1",
            )
            .map_err(Self::error)?;
        let row = statement
            .query_row([key, uri], |row| {
                let size: i64 = row.get(0)?;
                let mtime: i64 = row.get(1)?;
                let data: Vec<u8> = row.get(2)?;
                Ok((size, mtime, data))
            })
            .optional()
            .map_err(Self::error)?;
        Ok(row.map(|(size, mtime, data)| CachedPeaks {
            fingerprint: FileFingerprint { size, mtime },
            peaks: data,
        }))
    }

    fn replace_peaks(
        &mut self,
        path: &Path,
        fingerprint: FileFingerprint,
        peaks: &[u8],
    ) -> Result<(), StoreError> {
        let stored_key = self.stored_job_key(path)?;
        self.conn
            .execute(
                "INSERT OR REPLACE INTO Peaks (AudioFile, size, mtime, data) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![stored_key, fingerprint.size, fingerprint.mtime, peaks],
            )
            .map_err(Self::error)?;
        Ok(())
    }
}

impl SqliteJobStore {
    /// Store one monitored sentence at its rendered audio position.
    ///
    /// This is the extension-facing write for ADR-0005. The reference inserted
    /// into `fsMonitor.db`; the same table now lives in the main database, so
    /// it travels with the job record and is removed by the delete cascade.
    pub fn record_sentence(
        &mut self,
        path: &Path,
        timestamp: &str,
        words: &str,
    ) -> Result<(), StoreError> {
        let stored = path.to_string_lossy();
        self.conn
            .execute(
                "INSERT INTO Words (filename, timestamp, words) VALUES (?1, ?2, ?3)",
                rusqlite::params![stored.as_ref(), timestamp, words],
            )
            .map_err(Self::error)?;
        Ok(())
    }

    /// Every sentence logged for a file, in stored order.
    pub fn sentences(&self, path: &Path) -> Result<Vec<LoggedSentence>, StoreError> {
        let (key, uri) = key_variants(path);
        let mut statement = self
            .conn
            .prepare(
                "SELECT filename, timestamp, words FROM Words \
                 WHERE filename = ?1 OR filename = ?2 ORDER BY rowid",
            )
            .map_err(Self::error)?;
        let rows = statement
            .query_map(rusqlite::params![key, uri], |row| {
                Ok(LoggedSentence {
                    filename: PathBuf::from(value_string(row, 0)),
                    timestamp: value_string(row, 1),
                    words: value_string(row, 2),
                })
            })
            .map_err(Self::error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Self::error)?;
        Ok(rows)
    }

    /// Search one file's sentences the way `fsMonitorSearch` did.
    ///
    /// `%` and `_` stay SQL wildcards (the reference's help text documents
    /// them). A query that matches no words is retried against the timestamp,
    /// and a query that matches neither returns every sentence for the file so
    /// the user can still pick a position.
    pub fn search_sentences(
        &self,
        path: &Path,
        query: &str,
    ) -> Result<Vec<LoggedSentence>, StoreError> {
        let (key, uri) = key_variants(path);
        let needle = format!("%{}%", query.to_lowercase());
        let mut statement = self
            .conn
            .prepare(
                "SELECT filename, timestamp, words FROM Words \
                 WHERE (filename = ?1 OR filename = ?2) \
                   AND lower(words) LIKE ?3 ORDER BY rowid",
            )
            .map_err(Self::error)?;
        let matches = statement
            .query_map(rusqlite::params![key, uri, needle], |row| {
                Ok(LoggedSentence {
                    filename: PathBuf::from(value_string(row, 0)),
                    timestamp: value_string(row, 1),
                    words: value_string(row, 2),
                })
            })
            .map_err(Self::error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Self::error)?;
        if !matches.is_empty() {
            return Ok(matches);
        }

        let mut statement = self
            .conn
            .prepare(
                "SELECT filename, timestamp, words FROM Words \
                 WHERE (filename = ?1 OR filename = ?2) \
                   AND lower(timestamp) LIKE ?3 ORDER BY rowid",
            )
            .map_err(Self::error)?;
        let matches = statement
            .query_map(rusqlite::params![key, uri, needle], |row| {
                Ok(LoggedSentence {
                    filename: PathBuf::from(value_string(row, 0)),
                    timestamp: value_string(row, 1),
                    words: value_string(row, 2),
                })
            })
            .map_err(Self::error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Self::error)?;
        if !matches.is_empty() {
            return Ok(matches);
        }

        self.sentences(path)
    }
}

impl WriterData for SqliteJobStore {
    fn audio_for_document(&self, document: &str) -> Result<Option<PathBuf>, StoreError> {
        let mut statement = self
            .conn
            .prepare_cached("SELECT AudioFile FROM Stenora WHERE Document LIKE ?1 LIMIT 1")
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
                "SELECT AudioFile, Start_date, Run_time, Rate FROM Stenora \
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

    fn record_sentence(
        &mut self,
        filename: &Path,
        timestamp: &str,
        words: &str,
    ) -> Result<(), StoreError> {
        SqliteJobStore::record_sentence(self, filename, timestamp, words)
    }

    fn search_sentences(
        &self,
        filename: &Path,
        query: &str,
    ) -> Result<Vec<LoggedSentence>, StoreError> {
        SqliteJobStore::search_sentences(self, filename, query)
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

/// Commit d2ed6cf renamed the job table `Fs3` to `Stenora` (and its
/// triggers `Fs3*` to `Stenora*`) without a schema-version bump, so a
/// database written by an older build sits at the current `user_version`
/// with no `Stenora` table. `ALTER TABLE … RENAME` also repoints the
/// triggers' `ON` clause, but not their names; the triggers are therefore
/// recreated under the new names with the canonical bodies.
fn rename_legacy_fs3(conn: &Connection) -> Result<(), StoreError> {
    let has = |name: &str| -> Result<bool, StoreError> {
        conn.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [name],
            |row| row.get::<_, i64>(0),
        )
        .map(|count| count > 0)
        .map_err(SqliteJobStore::error)
    };
    if !has("Fs3")? || has("Stenora")? {
        return Ok(());
    }
    conn.execute_batch(
        "ALTER TABLE Fs3 RENAME TO Stenora;
         DROP TRIGGER IF EXISTS \"main\".\"Fs3RecentT1\";
         DROP TRIGGER IF EXISTS \"main\".\"Fs3QueueT1\";
         DROP TRIGGER IF EXISTS \"main\".\"Fs3NotesT1\";
         DROP TRIGGER IF EXISTS \"main\".\"Fs3silenceT1\";
         DROP TRIGGER IF EXISTS \"main\".\"Fs3encryptedT1\";
         DROP TRIGGER IF EXISTS \"main\".\"Fs3BookmarkT1\";
         DROP TRIGGER IF EXISTS \"main\".\"Fs3WordsT1\";
         DROP TRIGGER IF EXISTS \"main\".\"Fs3PeaksT1\";
         CREATE TRIGGER IF NOT EXISTS \"main\".\"StenoraRecentT1\" AFTER DELETE ON \"Stenora\"
         FOR EACH ROW BEGIN delete from Recent where Filename=OLD.AudioFile; END;
         CREATE TRIGGER IF NOT EXISTS \"main\".\"StenoraQueueT1\" AFTER DELETE ON \"Stenora\"
         FOR EACH ROW BEGIN delete from Queue where Filename=OLD.AudioFile; END;
         CREATE TRIGGER IF NOT EXISTS \"main\".\"StenoraNotesT1\" AFTER DELETE ON \"Stenora\"
         FOR EACH ROW BEGIN delete from Notes where AudioFile=OLD.AudioFile; END;
         CREATE TRIGGER IF NOT EXISTS \"main\".\"StenorasilenceT1\" AFTER DELETE ON \"Stenora\"
         FOR EACH ROW BEGIN delete from silence where AudioFile=OLD.AudioFile; END;
         CREATE TRIGGER IF NOT EXISTS \"main\".\"StenoraencryptedT1\" AFTER DELETE ON \"Stenora\"
         FOR EACH ROW BEGIN delete from encrypted where AudioFile=OLD.AudioFile; END;
         CREATE TRIGGER IF NOT EXISTS \"main\".\"StenoraBookmarkT1\" AFTER DELETE ON \"Stenora\"
         FOR EACH ROW BEGIN delete from Bookmark where Filename=OLD.AudioFile; END;
         CREATE TRIGGER IF NOT EXISTS \"main\".\"StenoraWordsT1\" AFTER DELETE ON \"Stenora\"
         FOR EACH ROW BEGIN delete from Words where filename=OLD.AudioFile; END;
         CREATE TRIGGER IF NOT EXISTS \"main\".\"StenoraPeaksT1\" AFTER DELETE ON \"Stenora\"
         FOR EACH ROW BEGIN delete from Peaks where AudioFile=OLD.AudioFile; END;",
    )
    .map_err(SqliteJobStore::error)?;
    Ok(())
}

fn migrate(conn: &mut Connection) -> Result<(), StoreError> {
    // The Fs3 → Stenora rename predates any user_version gate; a database
    // at the current version may still carry the old table name.
    rename_legacy_fs3(conn)?;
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
    if version < 2 {
        transaction
            .execute_batch(SCHEMA_V2)
            .map_err(SqliteJobStore::error)?;
    }
    if version < 3 {
        transaction
            .execute_batch(SCHEMA_V3)
            .map_err(SqliteJobStore::error)?;
    }
    if version < 4 {
        transaction
            .execute_batch(SCHEMA_V4)
            .map_err(SqliteJobStore::error)?;
    }
    if version < 5 {
        apply_schema_v5(&transaction)?;
    }
    if version < 6 {
        apply_schema_v6(&transaction)?;
    }
    if version < 7 {
        apply_schema_v7(&transaction)?;
    }
    transaction
        .pragma_update(None, "user_version", SCHEMA_VERSION)
        .map_err(SqliteJobStore::error)?;
    transaction.commit().map_err(SqliteJobStore::error)
}

/// Apply the v5 unique-name index only when it can succeed: the `Clients`
/// table must exist and hold no duplicate normalized names, so a legacy
/// database with duplicates (or the fs3 fixture that omits `Clients`) still
/// opens. New writes are rejected by the Rust check regardless.
fn apply_schema_v5(transaction: &Connection) -> Result<(), StoreError> {
    let has_clients: i64 = transaction
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'Clients'",
            [],
            |row| row.get(0),
        )
        .map_err(SqliteJobStore::error)?;
    if has_clients == 0 {
        return Ok(());
    }
    // Any duplicate normalized name would make the unique index fail; skip
    // the index in that case rather than blocking the whole open.
    let mut statement = transaction
        .prepare_cached("SELECT Client_name FROM Clients")
        .map_err(SqliteJobStore::error)?;
    let names = statement
        .query_map([], |row| row.get::<_, Option<String>>(0))
        .map_err(SqliteJobStore::error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(SqliteJobStore::error)?;
    let mut seen = std::collections::HashSet::new();
    for name in names.iter().flatten() {
        if !seen.insert(normalized_client_name(name)) {
            return Ok(());
        }
    }
    drop(statement);
    transaction
        .execute_batch(SCHEMA_V5)
        .map_err(SqliteJobStore::error)?;
    Ok(())
}

/// Apply the v6 `Recent.client_id` column. Guarded like v5: a database
/// without a `Recent` table (or one that already has the column) still
/// opens; old rows read NULL and resume unassigned.
fn apply_schema_v6(transaction: &Connection) -> Result<(), StoreError> {
    let has_recent: i64 = transaction
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'Recent'",
            [],
            |row| row.get(0),
        )
        .map_err(SqliteJobStore::error)?;
    if has_recent == 0 {
        return Ok(());
    }
    let has_column: i64 = transaction
        .query_row(
            "SELECT count(*) FROM pragma_table_info('Recent') WHERE name = 'client_id'",
            [],
            |row| row.get(0),
        )
        .map_err(SqliteJobStore::error)?;
    if has_column > 0 {
        return Ok(());
    }
    transaction
        .execute_batch(SCHEMA_V6)
        .map_err(SqliteJobStore::error)?;
    Ok(())
}

/// Renumber `Stamp_hmformat`: 0 now means "no time" and legacy 0-6 become 1-7.
fn apply_schema_v7(transaction: &Connection) -> Result<(), StoreError> {
    let has_styles: i64 = transaction
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'TimeStampStyles'",
            [],
            |row| row.get(0),
        )
        .map_err(SqliteJobStore::error)?;
    if has_styles == 0 {
        return Ok(());
    }
    let has_hmformat: i64 = transaction
        .query_row(
            "SELECT count(*) FROM pragma_table_info('TimeStampStyles') WHERE name = 'Stamp_hmformat'",
            [],
            |row| row.get(0),
        )
        .map_err(SqliteJobStore::error)?;
    if has_hmformat == 0 {
        return Ok(());
    }
    transaction
        .execute_batch(SCHEMA_V7)
        .map_err(SqliteJobStore::error)?;
    Ok(())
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

/// Parse the reference's `calc_Timestamp` output back to seconds.
///
/// The legacy `silence_start`/`silence_end` columns are `TEXT`, holding
/// `MM:SS` or `HH:MM:SS`. A fractional value is accepted defensively.
fn parse_clock_seconds(text: &str) -> Option<f64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let parts: Vec<f64> = text
        .split(':')
        .map(|part| part.trim().parse::<f64>().ok())
        .collect::<Option<Vec<_>>>()?;
    match parts.as_slice() {
        [seconds] => Some(*seconds),
        [minutes, seconds] => Some(minutes * 60.0 + seconds),
        [hours, minutes, seconds] => Some(hours * 3600.0 + minutes * 60.0 + seconds),
        _ => None,
    }
}

/// Column positions found in the `Stenora` query, tolerant of old databases that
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
/// remaining value as hex or a name from `the legacy colours file`. Name-to-hex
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
    fn a_fresh_database_has_wal_mode_and_the_current_schema_version() {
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

        assert_eq!(version, SCHEMA_VERSION);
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

        let fresh = schema_shape(&store.conn);
        let legacy = schema_shape(&fixture);
        for (table, columns) in &legacy {
            if table == "Recent" {
                // v6 adds Recent.client_id; the legacy fixture stays 3-column.
                let mut expected = columns.clone();
                expected.push("client_id".to_string());
                assert_eq!(fresh.get(table), Some(&expected), "{table} changed");
                continue;
            }
            assert_eq!(fresh.get(table), Some(columns), "{table} changed");
        }
        assert_eq!(
            fresh.get("Recent"),
            Some(&vec![
                "Filename".to_string(),
                "TimeStamp".to_string(),
                "Icon".to_string(),
                "client_id".to_string()
            ])
        );
        // The monitoring (v2) and peaks (v3) tables are deliberate additions;
        // the legacy fixture stays a pure 8.6.0 layout.
        assert_eq!(
            fresh.get("Words"),
            Some(&vec![
                "filename".to_string(),
                "timestamp".to_string(),
                "words".to_string()
            ])
        );
        assert_eq!(
            fresh.get("Peaks"),
            Some(&vec![
                "AudioFile".to_string(),
                "size".to_string(),
                "mtime".to_string(),
                "data".to_string()
            ])
        );
        assert_eq!(fresh.len(), legacy.len() + 2);

        let mut expected_triggers = trigger_names(&fixture);
        expected_triggers.push("StenoraWordsT1".to_string());
        expected_triggers.push("StenoraPeaksT1".to_string());
        expected_triggers.sort();
        assert_eq!(trigger_names(&store.conn), expected_triggers);
    }

    #[test]
    fn opening_a_legacy_database_keeps_its_rows_and_sets_the_version() {
        let (_directory, path) = database();
        let legacy = Connection::open(&path).expect("legacy db");
        legacy
            .execute_batch(
                "CREATE TABLE Stenora (AudioFile CHAR(150) PRIMARY KEY NOT NULL, \
                                   Start_date INT DEFAULT CURRENT_DATE, Last_date INT DEFAULT CURRENT_DATE, \
                                   Run_time INT, Work_time NUMERIC, Pause INT, Jump_fwd INT, Jump_bwd INT, \
                                   Time_stamp INT, Level NUMERIC, Client_id INT, Rate INT DEFAULT 0, \
                                   Status INT DEFAULT 0, InvoiceNo INT DEFAULT 0); \
                 INSERT INTO Stenora (AudioFile, Start_date, Last_date, Run_time, Work_time, Pause, \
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
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn opening_an_fs3_database_renames_it_to_stenora_and_keeps_rows() {
        // Commit d2ed6cf renamed the Fs3 table to Stenora without a
        // migration; databases written by older builds still carry Fs3
        // (with Fs3* triggers) at the current user_version, so opening
        // must rename rather than fail with "no such table: Stenora".
        let (_directory, path) = database();
        let legacy = Connection::open(&path).expect("legacy db");
        legacy
            .execute_batch(
                "CREATE TABLE Fs3 (AudioFile CHAR(150) PRIMARY KEY NOT NULL, \
                                   Start_date INT DEFAULT CURRENT_DATE, Last_date INT DEFAULT CURRENT_DATE, \
                                   Run_time INT, Work_time NUMERIC, Pause INT, Jump_fwd INT, Jump_bwd INT, \
                                   Time_stamp INT, Level NUMERIC, Client_id INT, Rate INT DEFAULT 0, \
                                   Status INT DEFAULT 0, InvoiceNo INT DEFAULT 0, \
                                   Timecode_diff INT DEFAULT 0, Eq_setting TEXT DEFAULT '', Volume INT DEFAULT 0, \
                                   Style_id INT DEFAULT 0, Document TEXT DEFAULT ''); \
                 CREATE TRIGGER Fs3RecentT1 AFTER DELETE ON Fs3 \
                 FOR EACH ROW BEGIN delete from Recent where Filename=OLD.AudioFile; END; \
                 CREATE TABLE Invoices (InvoiceNo INT PRIMARY KEY DEFAULT 10000, \
                                        Doc_Tablename TEXT, Doc_Cell TEXT, Calc_Cell TEXT, \
                                        Inv_name TEXT, Inv_addr1 TEXT, Inv_addr2 TEXT, \
                                        Inv_addr3 TEXT, Inv_addr4 TEXT, Inv_postcode TEXT, \
                                        Inv_Pay_days INT); \
                 CREATE TABLE Queue (Filename TEXT); \
                 CREATE TABLE Notes (AudioFile CHAR PRIMARY KEY); \
                 CREATE TABLE silence (AudioFile TEXT, silence_start TEXT, silence_end TEXT, \
                                     jump NUMERIC, duration NUMERIC, \
                                     PRIMARY KEY (AudioFile, silence_start)); \
                 CREATE TABLE encrypted (AudioFile TEXT PRIMARY KEY, DecryptedFile TEXT, Key TEXT); \
                 CREATE TABLE Bookmark (Filename TEXT, TimeStamp TEXT, Tag TEXT); \
                 CREATE TABLE Words (filename TEXT NOT NULL, timestamp TEXT, words TEXT NOT NULL); \
                 CREATE TABLE Peaks (AudioFile TEXT PRIMARY KEY NOT NULL, \
                                     size INTEGER NOT NULL DEFAULT 0, mtime INTEGER NOT NULL DEFAULT 0, \
                                     data BLOB); \
                 CREATE TABLE Recent (Filename TEXT, TimeStamp TEXT, Icon TEXT); \
                 INSERT INTO Fs3 (AudioFile, Start_date, Last_date, Run_time, Work_time, Pause, \
                                  Jump_fwd, Jump_bwd, Time_stamp, Level, Client_id, Rate, Status, InvoiceNo) \
                 VALUES ('/old/job.mp3', 20240115, 20240122, 100, 20.5, 3, 4, 5, 0, 0.1, 2, 1, 2, 0); \
                 INSERT INTO Recent (Filename, TimeStamp, Icon) VALUES ('/old/job.mp3', '00:00', 'audio'); \
                 PRAGMA user_version = 4;",
            )
            .expect("legacy rows");
        drop(legacy);

        let mut store = SqliteJobStore::open(&path).expect("open fs3 legacy");
        let jobs = store.list_jobs().expect("list jobs");
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].audio_file, PathBuf::from("/old/job.mp3"));
        assert_eq!(jobs[0].work_time, 20.5);

        let tables = schema_shape(&store.conn);
        assert!(tables.contains_key("Stenora"), "{tables:?}");
        assert!(!tables.contains_key("Fs3"), "{tables:?}");
        let triggers = trigger_names(&store.conn);
        assert!(
            triggers.contains(&"StenoraRecentT1".to_string()),
            "{triggers:?}"
        );
        assert!(
            !triggers.iter().any(|name| name.starts_with("Fs3")),
            "{triggers:?}"
        );

        // The renamed cascade still fires.
        assert!(store.delete_job(Path::new("/old/job.mp3")).expect("delete"));
        assert!(store.recent(10).expect("recent").is_empty());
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
            .query_row("SELECT count(*) FROM Stenora", [], |row| row.get(0))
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
                "INSERT INTO Stenora (AudioFile, Run_time, Status) \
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
            .query_row("SELECT count(*) FROM Stenora", [], |row| row.get(0))
            .expect("count");
        assert_eq!(
            rows, 1,
            "the update must match the URI row, not duplicate it"
        );
        let stored_key: String = store
            .conn
            .query_row("SELECT AudioFile FROM Stenora", [], |row| row.get(0))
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
    fn silences_round_trip_in_the_legacy_columns_and_replace_on_repeat() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");
        let audio = Path::new("/media/tone.flac");

        let first = vec![
            Silence::new(11_000.0, 19_000.0, 10_600.0),
            Silence::new(31_000.0, 44_000.0, 14_200.0),
        ];
        store.replace_silences(audio, &first).expect("insert");
        assert_eq!(store.silences(audio).expect("read"), first);

        let second = vec![Silence::new(5_000.0, 8_000.0, 4_000.0)];
        store.replace_silences(audio, &second).expect("replace");
        assert_eq!(store.silences(audio).expect("read"), second);

        let rows: i64 = store
            .conn
            .query_row("SELECT count(*) FROM silence", [], |row| row.get(0))
            .expect("count");
        assert_eq!(rows, 1);
        let stored: (String, String, f64, f64) = store
            .conn
            .query_row(
                "SELECT silence_start, silence_end, jump, duration FROM silence",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .expect("row");
        assert_eq!(stored.0, "00:05");
        assert_eq!(stored.1, "00:08");
        assert_eq!(stored.2, 8.0);
        assert_eq!(stored.3, 4.0);
    }

    #[test]
    fn silences_follow_a_file_uri_key() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");
        store
            .conn
            .execute_batch("INSERT INTO Stenora (AudioFile) VALUES ('file:///media/tone.flac');")
            .expect("job");

        store
            .replace_silences(
                Path::new("/media/tone.flac"),
                &[Silence::new(1_000.0, 2_000.0, 1_000.0)],
            )
            .expect("insert");
        let key: String = store
            .conn
            .query_row("SELECT AudioFile FROM silence", [], |row| row.get(0))
            .expect("key");
        assert_eq!(key, "file:///media/tone.flac");
        assert_eq!(
            store.silences(Path::new("/media/tone.flac")).expect("read"),
            vec![Silence::new(1_000.0, 2_000.0, 1_000.0)]
        );
    }

    #[test]
    fn legacy_silence_text_timestamps_are_parsed() {
        let (_directory, path) = database();
        let store = SqliteJobStore::open(&path).expect("open");
        store
            .conn
            .execute_batch(
                "INSERT INTO silence (AudioFile, silence_start, silence_end, jump, duration) \
                 VALUES ('/media/tone.flac', '01:02:03', '01:02:19', 3739, 16.0), \
                        ('/media/tone.flac', '00:10', '00:20', 20, 10.0);",
            )
            .expect("rows");

        let silences = store.silences(Path::new("/media/tone.flac")).expect("read");
        assert_eq!(silences.len(), 2);
        assert_eq!(silences[0].start_ms, 10_000.0);
        assert_eq!(silences[1].start_ms, 3_723_000.0);
        assert_eq!(silences[1].end_ms, 3_739_000.0);
        assert_eq!(silences[1].jump_target().as_f64(), 3_723_000.0);
    }

    #[test]
    fn peaks_round_trip_and_replace_on_repeat() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");
        let audio = Path::new("/media/tone.flac");

        assert!(store.peaks(audio).expect("empty").is_none());

        let fingerprint = FileFingerprint { size: 42, mtime: 7 };
        store
            .replace_peaks(audio, fingerprint, &[1, 2, 3])
            .expect("insert");
        let cached = store.peaks(audio).expect("read").expect("cached");
        assert_eq!(cached.fingerprint, fingerprint);
        assert_eq!(cached.peaks, vec![1, 2, 3]);

        store
            .replace_peaks(audio, fingerprint, &[9, 8])
            .expect("replace");
        assert_eq!(
            store.peaks(audio).expect("read").expect("cached").peaks,
            vec![9, 8]
        );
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
                "CREATE TABLE Stenora (AudioFile CHAR(150) PRIMARY KEY NOT NULL, \
                                   Run_time INT, Status INT); \
                 INSERT INTO Stenora (AudioFile, Run_time, Status) \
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
    fn queue_lists_status_deduplicates_and_is_capped() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");
        let mut played = Job::new(PathBuf::from("/media/played.flac"));
        played.status = JobStatus::InProgress;
        store.save_job(&played).expect("job");

        assert_eq!(
            store
                .add_to_queue(Path::new("/media/played.flac"))
                .expect("add"),
            QueueAddOutcome::Added
        );
        assert_eq!(
            store
                .add_to_queue(Path::new("/media/played.flac"))
                .expect("duplicate"),
            QueueAddOutcome::Duplicate
        );
        assert_eq!(
            store
                .add_to_queue(Path::new("/media/unplayed.flac"))
                .expect("add unplayed"),
            QueueAddOutcome::Added
        );

        let queue = store.queue().expect("queue");
        assert_eq!(
            queue,
            vec![
                QueueEntry {
                    filename: PathBuf::from("/media/played.flac"),
                    status: Some(JobStatus::InProgress),
                    client_id: 0
                },
                QueueEntry {
                    filename: PathBuf::from("/media/unplayed.flac"),
                    status: None,
                    client_id: 0
                },
            ]
        );

        assert_eq!(
            store
                .remove_from_queue(Path::new("/media/played.flac"))
                .expect("remove"),
            1
        );
        assert_eq!(
            store.queue().expect("queue"),
            vec![QueueEntry {
                filename: PathBuf::from("/media/unplayed.flac"),
                status: None,
                client_id: 0
            }]
        );
        assert_eq!(store.clear_queue().expect("clear"), 1);
        assert!(store.queue().expect("queue").is_empty());

        for index in 0..MAX_QUEUE_ENTRIES {
            let path = PathBuf::from(format!("/media/{index}.flac"));
            assert_eq!(
                store.add_to_queue(&path).expect("fill"),
                QueueAddOutcome::Added
            );
        }
        assert_eq!(
            store
                .add_to_queue(Path::new("/media/overflow.flac"))
                .expect("full"),
            QueueAddOutcome::Full
        );
    }

    #[test]
    fn queue_follows_a_file_uri_key_and_either_spelling_removes_it() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");
        store
            .conn
            .execute_batch(
                "INSERT INTO Stenora (AudioFile, Run_time, Status) \
                 VALUES ('file:///media/tone.flac', 10, 1); \
                 INSERT INTO Queue (Filename) VALUES ('file:///media/tone.flac');",
            )
            .expect("legacy rows");

        let queued = store.queue().expect("queue");
        assert_eq!(
            queued,
            vec![QueueEntry {
                filename: PathBuf::from("file:///media/tone.flac"),
                status: Some(JobStatus::InProgress),
                client_id: 0
            }]
        );

        store
            .add_to_queue(Path::new("/media/second.flac"))
            .expect("add");
        let stored_key: String = store
            .conn
            .query_row(
                "SELECT Filename FROM Queue WHERE Filename LIKE '%second%'",
                [],
                |row| row.get(0),
            )
            .expect("key");
        assert_eq!(stored_key, "/media/second.flac");

        assert_eq!(
            store
                .remove_from_queue(Path::new("/media/tone.flac"))
                .expect("remove plain"),
            1
        );
        assert_eq!(store.queue().expect("queue").len(), 1);
    }

    #[test]
    fn deleting_a_job_cascades_to_its_queue_recent_and_silence_rows() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");
        let audio = Path::new("/media/tone.flac");

        let mut job = Job::new(audio.to_path_buf());
        job.run_time = 10;
        store.save_job(&job).expect("job");
        store
            .record_recent(&RecentEntry::new(audio, "00:00"), 10)
            .expect("recent");
        store
            .replace_silences(audio, &[Silence::new(1_000.0, 2_000.0, 1_000.0)])
            .expect("silence");
        store.add_to_queue(audio).expect("queue");

        assert!(store.delete_job(audio).expect("delete"));
        assert!(!store.delete_job(audio).expect("delete again"));
        assert!(store.queue().expect("queue").is_empty());
        assert!(store.recent(10).expect("recent").is_empty());
        assert!(store.silences(audio).expect("silence").is_empty());
        assert!(store.job(audio).expect("job").is_none());
    }

    #[test]
    fn logged_sentences_survive_reopening_and_are_searched_per_file() {
        let (_directory, path) = database();
        let audio = Path::new("/media/interview.flac");
        let other = Path::new("/media/other.flac");
        {
            let mut store = SqliteJobStore::open(&path).expect("open");
            store
                .record_sentence(audio, "00:05", "Hello there.")
                .expect("first");
            store
                .record_sentence(audio, "01:30", "The quick brown fox.")
                .expect("second");
            store
                .record_sentence(other, "00:09", "Another file.")
                .expect("other");
        }

        let store = SqliteJobStore::open(&path).expect("reopen");
        let all = store.sentences(audio).expect("sentences");
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].timestamp, "00:05");
        assert_eq!(all[1].words, "The quick brown fox.");

        let found = store.search_sentences(audio, "QUICK").expect("search");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].timestamp, "01:30");

        let by_time = store.search_sentences(audio, "01:").expect("time search");
        assert_eq!(by_time.len(), 1);
        assert_eq!(by_time[0].words, "The quick brown fox.");

        let fallback = store.search_sentences(audio, "missing").expect("fallback");
        assert_eq!(fallback.len(), 2, "nothing found returns every sentence");
        let other_fallback = store
            .search_sentences(other, "quick")
            .expect("other search");
        assert_eq!(
            other_fallback.len(),
            1,
            "search is scoped to one file, then falls back to its own rows"
        );
        assert_eq!(other_fallback[0].words, "Another file.");
    }

    #[test]
    fn deleting_a_job_deletes_its_logged_sentences() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");
        let audio = Path::new("/media/tone.flac");
        let mut job = Job::new(audio.to_path_buf());
        job.run_time = 10;
        store.save_job(&job).expect("job");
        store
            .record_sentence(audio, "00:01", "A sentence.")
            .expect("sentence");

        assert!(store.delete_job(audio).expect("delete"));
        assert!(store.sentences(audio).expect("sentences").is_empty());
    }

    fn stamp_style(prefix: &str) -> StampStyle {
        StampStyle {
            prefix: prefix.to_string(),
            suffix: ")".to_string(),
            delimiter: ":".to_string(),
            weight: "Normal".to_string(),
            slant: "Normal".to_string(),
            underline: "Normal".to_string(),
            font: String::new(),
            fontsize: 0,
            textcolour: String::new(),
            bgcolour: String::new(),
            format: 1,
            hmformat: 1,
            precision: 1,
        }
    }

    #[test]
    fn create_style_round_trips_with_next_free_ids_independent_per_type() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");

        let first = store
            .create_style(StyleType::Timestamp, &stamp_style("("))
            .expect("create timestamp");
        let unclear = store
            .create_style(StyleType::Unclear, &stamp_style("[Unclear "))
            .expect("create unclear");
        let second = store
            .create_style(StyleType::Timestamp, &stamp_style("<"))
            .expect("create second timestamp");

        assert_eq!(first, 1);
        assert_eq!(unclear, 1, "id allocation is independent per type");
        assert_eq!(second, 2);

        let rows = store.list_styles(StyleType::Timestamp).expect("list");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].0, 1);
        assert_eq!(rows[0].1.prefix, "(");
        assert_eq!(rows[1].0, 2);
        assert_eq!(rows[1].1.prefix, "<");

        let read_back = store
            .style(StyleType::Timestamp, 2)
            .expect("read back")
            .expect("row exists");
        assert_eq!(read_back, stamp_style("<"));
    }

    #[test]
    fn a_created_style_is_visible_to_a_separate_read_only_connection() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");
        // Open the protocol-style read-only store *before* the create, to
        // pin the WAL visibility requirement without reopening the DB.
        let reader = SqliteStyleStore::open_read_only(&path).expect("read-only store");

        let new_id = store
            .create_style(StyleType::User1, &stamp_style("(U1 "))
            .expect("create");
        let resolved = crate::style::resolve_style(&reader, StyleType::User1, new_id, None)
            .expect("resolve through read-only store");
        assert_eq!(resolved.style.prefix, "(U1 ");
        assert_eq!(resolved.style_id, Some(new_id));
        assert_eq!(resolved.resolved_from, crate::style::ResolvedFrom::Override);
    }

    #[test]
    fn deleting_custom_styles_works_but_style_zero_is_untouchable() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");
        let zero_id = store
            .create_style(StyleType::Timestamp, &stamp_style("z"))
            .expect("create");
        store
            .delete_style(StyleType::Timestamp, zero_id)
            .expect("delete custom");
        assert!(store
            .style(StyleType::Timestamp, zero_id)
            .expect("read")
            .is_none());

        let error = store
            .delete_style(StyleType::Timestamp, 0)
            .expect_err("delete style 0 must fail");
        assert!(error.to_string().contains("style 0"), "{error}");
    }

    #[test]
    fn out_of_range_writes_are_rejected_with_the_field_name() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");

        let mut bad = stamp_style("(");
        bad.format = 9;
        let error = store
            .create_style(StyleType::Timestamp, &bad)
            .expect_err("format out of range");
        assert!(error.to_string().contains("Stamp_format"), "{error}");

        let mut bad = stamp_style("(");
        bad.delimiter = "::".to_string();
        let error = store
            .create_style(StyleType::Timestamp, &bad)
            .expect_err("delimiter too long");
        assert!(error.to_string().contains("Stamp_delimiter"), "{error}");
        assert!(
            store
                .list_styles(StyleType::Timestamp)
                .expect("list")
                .is_empty(),
            "nothing may be written when any field is invalid"
        );
    }

    #[test]
    fn assign_to_client_points_the_client_column_at_the_new_style() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");
        store
            .conn
            .execute(
                "INSERT INTO Clients (Client_id, Client_name) VALUES (3, 'Test Client')",
                [],
            )
            .expect("client");
        let new_id = store
            .create_style(StyleType::Timestamp, &stamp_style("(C "))
            .expect("create");
        store
            .assign_client_style(3, StyleType::Timestamp, new_id)
            .expect("assign");

        let resolved =
            crate::style::resolve_style(&store, StyleType::Timestamp, 0, Some(3)).expect("resolve");
        assert_eq!(resolved.style.prefix, "(C ");
        assert_eq!(resolved.style_id, Some(new_id));
        assert_eq!(resolved.resolved_from, crate::style::ResolvedFrom::Client);

        let clients = store.list_clients().expect("clients");
        assert_eq!(clients.len(), 1);
        assert_eq!(clients[0].name, "Test Client");
    }

    #[test]
    fn add_client_allocates_ids_and_stores_the_trimmed_name() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");

        let first = store.add_client("  Acme Audio ").expect("add");
        let second = store.add_client("Example Client Ltd").expect("add");
        assert_eq!(first, 1);
        assert_eq!(second, 2);
        let clients = store.list_clients().expect("list");
        assert_eq!(clients.len(), 2);
        assert_eq!(clients[0].name, "Acme Audio");
        assert_eq!(clients[1].name, "Example Client Ltd");
    }

    #[test]
    fn add_client_rejects_case_insensitive_duplicates_including_padded_variants() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");
        store.add_client("  Acme ").expect("add");

        for duplicate in ["acme", "ACME", "  Acme  ", "  acme "] {
            let error = store
                .add_client(duplicate)
                .expect_err("duplicate must fail");
            assert!(
                error.to_string().contains("already exists"),
                "{duplicate:?}: {error}"
            );
        }
        assert_eq!(store.list_clients().expect("list").len(), 1);
    }

    #[test]
    fn client_name_validation_names_the_offending_rule() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");

        let empty = store.add_client("   ").expect_err("empty must fail");
        assert!(empty.to_string().contains("empty"), "{empty}");

        let too_long = "x".repeat(101);
        let long = store.add_client(&too_long).expect_err("too long must fail");
        assert!(long.to_string().contains("100"), "{long}");

        let control = store
            .add_client("bad\u{07}name")
            .expect_err("control must fail");
        assert!(control.to_string().contains("control"), "{control}");
        assert!(store.list_clients().expect("list").is_empty());
    }

    #[test]
    fn rename_client_updates_in_place_and_rechecks_uniqueness() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");
        let first = store.add_client("Acme").expect("add");
        let second = store.add_client("Beta").expect("add");

        store.rename_client(second, "  Beta Two ").expect("rename");
        let clients = store.list_clients().expect("list");
        assert_eq!(clients[1].client_id, second);
        assert_eq!(clients[1].name, "Beta Two");

        // Renaming to its own name with different case/padding is allowed.
        store.rename_client(first, " acme ").expect("self rename");
        assert_eq!(store.list_clients().expect("list")[0].name, "acme");

        let collision = store
            .rename_client(second, "ACME")
            .expect_err("collision must fail");
        assert!(
            collision.to_string().contains("already exists"),
            "{collision}"
        );

        let missing = store
            .rename_client(99, "Nobody")
            .expect_err("missing must fail");
        assert!(missing.to_string().contains("not found"), "{missing}");
    }

    #[test]
    fn delete_client_detaches_jobs_returns_the_count_and_keeps_styles() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");
        let client = store.add_client("Acme").expect("add");
        let style_id = store
            .create_style(StyleType::Timestamp, &stamp_style("(A "))
            .expect("create");
        store
            .assign_client_style(client, StyleType::Timestamp, style_id)
            .expect("assign");
        for audio in ["/media/one.flac", "/media/two.flac"] {
            let mut job = Job::new(PathBuf::from(audio));
            job.client_id = client;
            store.save_job(&job).expect("job");
        }

        let (detached, detached_recents) = store.delete_client(client).expect("delete");
        assert_eq!(detached, 2);
        assert_eq!(detached_recents, 0);
        assert!(store.list_clients().expect("list").is_empty());
        for audio in ["/media/one.flac", "/media/two.flac"] {
            let job = store.job(Path::new(audio)).expect("job").expect("exists");
            assert_eq!(job.client_id, 0, "job must be detached");
        }
        assert!(
            store
                .style(StyleType::Timestamp, style_id)
                .expect("style")
                .is_some(),
            "style rows stay untouched and assignable"
        );

        let missing = store.delete_client(99).expect_err("missing must fail");
        assert!(missing.to_string().contains("not found"), "{missing}");
    }

    #[test]
    fn resolve_client_is_number_first_then_exact_name() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");
        store.add_client("2").expect("add"); // id 1, named "2"
        store.add_client("Acme").expect("add"); // id 2
        store.add_client("99").expect("add"); // id 3, no client #99

        // Numeric "2" tries Client_id 2 first, even though client #1 is named "2".
        assert_eq!(store.resolve_client("2").expect("resolve"), Some(2));
        assert_eq!(store.resolve_client("Acme").expect("resolve"), Some(2));
        assert_eq!(store.resolve_client("  Acme  ").expect("resolve"), Some(2));
        // No client #99, so the exact-name fallback finds the client named "99".
        assert_eq!(store.resolve_client("99").expect("resolve"), Some(3));
        assert_eq!(store.resolve_client("42").expect("resolve"), None);
        assert_eq!(store.resolve_client("nobody").expect("resolve"), None);
    }

    #[test]
    fn assign_creates_a_never_played_row_like_a_real_job() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");
        let client = store.add_client("Acme").expect("add");

        store
            .assign_client_to_job(client, Path::new("/media/song.mp3"))
            .expect("assign");

        let job = store
            .job(Path::new("/media/song.mp3"))
            .expect("read")
            .expect("job exists");
        assert_eq!(job.client_id, client);
        assert_eq!(job.style_id, 0);
        assert_eq!(job.status, JobStatus::Loaded);
        assert_eq!(job.start_date.len(), 8, "dates stamped by the store");
        assert_eq!(job.last_date.len(), 8);
    }

    #[test]
    fn unassign_writes_sql_null_not_placeholder_zero() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");
        let client = store.add_client("Acme").expect("add");
        store
            .assign_client_to_job(client, Path::new("/media/song.mp3"))
            .expect("assign");

        store
            .unassign_job(Path::new("/media/song.mp3"))
            .expect("unassign");

        let is_null: i64 = store
            .conn
            .query_row(
                "SELECT Client_id IS NULL FROM Stenora WHERE AudioFile = '/media/song.mp3'",
                [],
                |row| row.get(0),
            )
            .expect("raw Client_id");
        assert_eq!(is_null, 1, "unassign must write SQL NULL");
        assert_eq!(
            store
                .job(Path::new("/media/song.mp3"))
                .expect("read")
                .expect("job")
                .client_id,
            0
        );

        let missing = store
            .unassign_job(Path::new("/media/missing.mp3"))
            .expect_err("unassign without a row must fail");
        assert!(missing.to_string().contains("no job record"), "{missing}");
    }

    #[test]
    fn queue_and_recent_carry_the_job_client_id() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");
        let client = store.add_client("Acme").expect("add");
        store
            .assign_client_to_job(client, Path::new("/media/song.mp3"))
            .expect("assign");
        // Record at play time: the recent row is stamped with the job's
        // client, not recomputed at read time.
        let mut entry = RecentEntry::new(Path::new("/media/song.mp3"), "00:00");
        entry.client_id = client;
        store.record_recent(&entry, 10).expect("recent");
        store
            .add_to_queue(Path::new("/media/song.mp3"))
            .expect("queue");

        let queued = store.queue().expect("queue");
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].client_id, client);

        let recent = store.recent(10).expect("recent");
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].client_id, client);

        // The queue is a live join, the recent a recorded value.
        store
            .unassign_job(Path::new("/media/song.mp3"))
            .expect("unassign");
        assert_eq!(store.queue().expect("queue")[0].client_id, 0);
        assert_eq!(
            store.recent(10).expect("recent")[0].client_id,
            client,
            "the recorded value persists until the file plays again"
        );
    }

    #[test]
    fn resolve_client_matches_names_case_insensitively() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");
        let id = store.add_client("Acme Audio").expect("add");
        assert_eq!(
            store.resolve_client("acme audio").expect("resolve"),
            Some(id)
        );
        assert_eq!(
            store.resolve_client("  ACME AUDIO  ").expect("resolve"),
            Some(id)
        );
        assert_eq!(
            store.resolve_client("acme").expect("resolve"),
            None,
            "exact-only match"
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

    #[test]
    fn a_fresh_database_has_recent_client_id_column() {
        let (_directory, path) = database();
        let store = SqliteJobStore::open(&path).expect("open");
        let shape = schema_shape(&store.conn);
        assert_eq!(
            shape.get("Recent"),
            Some(&vec![
                "Filename".to_string(),
                "TimeStamp".to_string(),
                "Icon".to_string(),
                "client_id".to_string()
            ])
        );
    }

    #[test]
    fn a_legacy_database_without_recent_client_id_migrates_and_old_rows_read_unassigned() {
        let (_directory, path) = database();
        let legacy = Connection::open(&path).expect("legacy db");
        // v5-shaped: Recent(Filename, TimeStamp, Icon), no client_id.
        legacy
            .execute_batch(
                "CREATE TABLE Stenora (AudioFile CHAR(150) PRIMARY KEY NOT NULL, \
                                      Start_date INT DEFAULT CURRENT_DATE, \
                                      Last_date INT DEFAULT CURRENT_DATE, \
                                      Run_time INT, Work_time NUMERIC, Pause INT, \
                                      Jump_fwd INT, Jump_bwd INT, Time_stamp INT, \
                                      Level NUMERIC, Client_id INT, Rate INT DEFAULT 0, \
                                      Status INT DEFAULT 0, InvoiceNo INT DEFAULT 0); \
                 CREATE TABLE Clients (Client_id INT PRIMARY KEY NOT NULL, \
                                        Client_name TEXT NOT NULL, \
                                        Timestamp_style INT, Unclear_style INT, \
                                        User1_style INT, User2_style INT, User3_style INT, \
                                        Doc_format TEXT DEFAULT ''); \
                 CREATE TABLE Invoices (InvoiceNo INT PRIMARY KEY DEFAULT 10000, \
                                        Doc_Tablename TEXT, Doc_Cell TEXT, Calc_Cell TEXT, \
                                        Inv_name TEXT, Inv_addr1 TEXT, Inv_addr2 TEXT, \
                                        Inv_addr3 TEXT, Inv_addr4 TEXT, Inv_postcode TEXT, \
                                        Inv_Pay_days INT); \
                 CREATE TABLE Recent (Filename TEXT, TimeStamp TEXT, Icon TEXT); \
                 CREATE TABLE Queue (Filename TEXT); \
                 CREATE TABLE TimeStampStyles (Style_type CHAR NOT NULL, \
                                               Style_id INTEGER NOT NULL, \
                                               Stamp_prefix CHAR, Stamp_suffix CHAR, \
                                               PRIMARY KEY (Style_type, Style_id)); \
                 INSERT INTO Clients (Client_id, Client_name) VALUES (1, 'Acme'); \
                 INSERT INTO Stenora (AudioFile, Client_id) VALUES ('/old/job.mp3', 1); \
                 INSERT INTO Recent (Filename, TimeStamp, Icon) \
                 VALUES ('/old/job.mp3', '00:00', 'audio'); \
                 PRAGMA user_version = 5;",
            )
            .expect("legacy rows");
        drop(legacy);

        let store = match SqliteJobStore::open(&path) {
            Ok(store) => store,
            Err(error) => panic!("legacy DB must migrate: {error}"),
        };
        let version: i64 = store
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("version");
        assert_eq!(version, SCHEMA_VERSION);

        let entries = store.recent(10).expect("recent after migration");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].client_id, 0, "old recents resume with no client");
        // The old job row is untouched: it still points at client 1, but the
        // recent does not recompute it at read time.
        let job = store
            .job(Path::new("/old/job.mp3"))
            .expect("job")
            .expect("exists");
        assert_eq!(job.client_id, 1);
    }

    #[test]
    fn record_recent_stamps_the_client_and_unassigned_stays_null() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");
        let client = store.add_client("Acme").expect("add");

        let mut assigned = RecentEntry::new(Path::new("/media/a.flac"), "00:00");
        assigned.client_id = client;
        store.record_recent(&assigned, 10).expect("assigned");

        let unassigned = RecentEntry::new(Path::new("/media/b.flac"), "00:00");
        store.record_recent(&unassigned, 10).expect("unassigned");

        let raw: i64 = store
            .conn
            .query_row(
                "SELECT client_id FROM Recent WHERE Filename = '/media/a.flac'",
                [],
                |row| row.get(0),
            )
            .expect("raw assigned client");
        assert_eq!(raw, client);
        let is_null: i64 = store
            .conn
            .query_row(
                "SELECT client_id IS NULL FROM Recent WHERE Filename = '/media/b.flac'",
                [],
                |row| row.get(0),
            )
            .expect("raw unassigned client");
        assert_eq!(is_null, 1, "0/unassigned stays SQL NULL");

        let entries = store.recent(10).expect("recent");
        assert_eq!(entries.len(), 2);
    }

    #[test]
    fn delete_client_detaches_jobs_and_recents_in_one_transaction() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");
        let client = store.add_client("Acme").expect("add");
        for audio in ["/media/one.flac", "/media/two.flac"] {
            let mut job = Job::new(PathBuf::from(audio));
            job.client_id = client;
            store.save_job(&job).expect("job");
            let mut entry = RecentEntry::new(Path::new(audio), "00:00");
            entry.client_id = client;
            store.record_recent(&entry, 10).expect("recent");
        }
        let other = Job::new(PathBuf::from("/media/other.flac"));
        store.save_job(&other).expect("other job");
        let mut other_recent = RecentEntry::new(Path::new("/media/other.flac"), "00:00");
        other_recent.client_id = 0;
        store
            .record_recent(&other_recent, 10)
            .expect("other recent");

        let (detached_jobs, detached_recents) = store.delete_client(client).expect("delete");
        assert_eq!(detached_jobs, 2);
        assert_eq!(detached_recents, 2);
        for audio in ["/media/one.flac", "/media/two.flac"] {
            assert_eq!(
                store
                    .job(Path::new(audio))
                    .expect("job")
                    .expect("exists")
                    .client_id,
                0
            );
        }
        for entry in store.recent(10).expect("recent") {
            assert_eq!(entry.client_id, 0, "recent detaches to NULL/unassigned");
        }
    }

    #[test]
    fn delete_style_resets_the_client_column_to_zero_in_the_same_transaction() {
        let (_directory, path) = database();
        let mut store = SqliteJobStore::open(&path).expect("open");
        let client = store.add_client("Acme").expect("add");
        let style_id = store
            .create_style(StyleType::Timestamp, &stamp_style("(C "))
            .expect("create");
        store
            .assign_client_style(client, StyleType::Timestamp, style_id)
            .expect("assign");
        let before = crate::style::resolve_style(&store, StyleType::Timestamp, 0, Some(client))
            .expect("resolve before");
        assert_eq!(before.style_id, Some(style_id));

        store
            .delete_style(StyleType::Timestamp, style_id)
            .expect("delete");

        let column: i64 = store
            .conn
            .query_row(
                "SELECT Timestamp_style FROM Clients WHERE Client_id = ?1",
                [client],
                |row| row.get(0),
            )
            .expect("client column");
        assert_eq!(column, 0, "deleting a style resets the client column to 0");

        let after = crate::style::resolve_style(&store, StyleType::Timestamp, 0, Some(client))
            .expect("resolve after");
        assert_eq!(
            after.resolved_from,
            crate::style::ResolvedFrom::GeneratedDefault
        );
        assert!(
            after.fallbacks.iter().any(|fallback| matches!(
                fallback,
                crate::style::Fallback::ClientStyleMissing { style_id: 0, .. }
            )),
            "the reset resolves through the silent fallback path: {:?}",
            after.fallbacks
        );
    }
}
