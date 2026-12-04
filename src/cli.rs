//! Command-line surface.
//!
//! `stenora ts --at` formats one timestamp against the same style rows the
//! session uses, so a transcriber can check a style without playing audio.
//! `stenora db` inspects the job records and statistics the session writes.

use std::fmt;
use std::path::{Path, PathBuf};

use clap::{Args, Parser, Subcommand};
use serde::Serialize;

use crate::action::ActionDefaults;
use crate::clock::SystemClock;
use crate::config::{Config, ConfigError, ConfigFile, ConfigPaths, TimeDisplay};
use crate::domain::{
    format_hms, format_hms_precise, Job, JobStore, QueueAddOutcome, ResumeDisplay, StoreError,
};
use crate::duration::{parse_offset, parse_position};
use crate::engine::{Engine, EngineSettings};
use crate::eq::PresetLibrary;
use crate::keymap::{Keymap, KeymapIssue};
use crate::pedal::PedalBindings;
use crate::player::{MpvPlayer, PlayerError};
use crate::proto::{
    EmptyWriterData, Protocol, ProtocolServer, ProtocolSettings, SpeakerTable, WriterData,
};
use crate::session::{self, Mode, SessionError};
use crate::store::{SqliteJobStore, SqliteStyleStore};
use crate::style::{resolve_style, EmptyStyleStore, StampKind, StyleResolution, StyleStore};
use crate::time::{Millis, Secs};
use crate::timestamp::format_timestamp;
use crate::tui::{self, TuiError, TuiOptions};

/// Stenora — keyboard-first audio transcription tool.
#[derive(Debug, Parser)]
#[command(name = "stenora", version, about, long_about = None)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Format a timestamp at an arbitrary position.
    Ts(TsArgs),
    /// Inspect, validate or initialise the three configuration files.
    Config(ConfigArgs),
    /// Open a local media file in a foreground command session.
    Play(SessionArgs),
    /// Open a local media file and emit newline-delimited JSON events.
    Serve(SessionArgs),
    /// Open the terminal interface, with an optional file to start playing.
    Tui(TuiArgs),
    /// Inspect the job database.
    Db(DbArgs),
    /// Add, list, remove or clear files in the job queue.
    Queue(QueueArgs),
    /// Create, list, rename or delete stamp-context clients.
    Client(ClientArgs),
    /// Write the standalone LibreOffice extension (`.oxt`).
    #[command(name = "generate-oxt", alias = "generate_oxt")]
    GenerateOxt(GenerateOxtArgs),
}

/// Arguments for the stateless queue commands.
#[derive(Debug, Args)]
pub struct QueueArgs {
    /// SQLite database to use. Defaults to the configured `database.path`.
    #[arg(long, global = true, value_name = "PATH")]
    pub database: Option<PathBuf>,

    #[command(subcommand)]
    pub command: QueueCommand,
}

#[derive(Debug, Subcommand)]
pub enum QueueCommand {
    /// Add one or more files to the end of the job queue.
    Add {
        /// Files to queue.
        #[arg(value_name = "FILE", required = true)]
        files: Vec<PathBuf>,
    },
    /// List the queue with each file's job status.
    List {
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Remove one or more files from the queue.
    Remove {
        /// Files to remove.
        #[arg(value_name = "FILE", required = true)]
        files: Vec<PathBuf>,
    },
    /// Remove every entry from the queue.
    Clear,
}

/// Arguments for the stateless client commands.
#[derive(Debug, Args)]
pub struct ClientArgs {
    /// SQLite database to use. Defaults to the configured `database.path`.
    #[arg(long, global = true, value_name = "PATH")]
    pub database: Option<PathBuf>,

    #[command(subcommand)]
    pub command: ClientCommand,
}

#[derive(Debug, Subcommand)]
pub enum ClientCommand {
    /// Add a client. The name is trimmed before storing.
    Add {
        /// Client name (multiple words are joined with a space).
        #[arg(value_name = "NAME", required = true)]
        name: Vec<String>,
    },
    /// List every client, ordered by id. Read-only safe.
    List,
    /// Rename a client (by id or exact name) in place.
    Rename {
        /// Client id or exact name.
        #[arg(value_name = "ID_OR_NAME")]
        target: String,
        /// New client name (multiple words are joined with a space).
        #[arg(value_name = "NEW_NAME", required = true)]
        name: Vec<String>,
    },
    /// Delete a client, detaching its jobs (`Client_id -> NULL`).
    Delete {
        /// Client id or exact name.
        #[arg(value_name = "ID_OR_NAME")]
        target: String,
    },
    /// Assign one or more files to a client (id or exact name).
    /// Each file with no job row is auto-created like a real job; each row is
    /// written independently and prints its mapping.
    Assign {
        /// Client id or exact name (case-insensitive on the trimmed name;
        /// a numeric token tries Client_id first, then name).
        #[arg(value_name = "ID_OR_NAME")]
        client: String,
        /// Files to assign (glob via the shell; one or more).
        #[arg(value_name = "FILE", required = true)]
        files: Vec<PathBuf>,
    },
    /// Unassign one or more files (`Client_id -> NULL`).
    Unassign {
        /// Files to unassign (glob via the shell; one or more).
        #[arg(value_name = "FILE", required = true)]
        files: Vec<PathBuf>,
    },
}

/// Arguments for `generate-oxt`: writing the standalone LibreOffice
/// extension (manifest, description and the embedded macros).
#[derive(Debug, Args)]
pub struct GenerateOxtArgs {
    /// Where to write the generated extension, e.g. `stenora.oxt`.
    /// The name becomes the extension's package name.
    #[arg(value_name = "OUTPUT")]
    pub output: PathBuf,
}

/// Arguments shared by `play` and `serve`.
#[derive(Debug, Args)]
pub struct SessionArgs {
    /// Media file to open and play.
    #[arg(value_name = "FILE")]
    pub file: PathBuf,

    /// mpv binary to run (default: `mpv`).
    #[arg(long, value_name = "PATH")]
    pub mpv: Option<PathBuf>,
}

/// Arguments for the terminal interface.
#[derive(Debug, Args)]
pub struct TuiArgs {
    /// Media file to open and play. Without one the screen shows its
    /// no-file state.
    #[arg(value_name = "FILE")]
    pub file: Option<PathBuf>,

    /// mpv binary to run (default: `mpv`).
    #[arg(long, value_name = "PATH")]
    pub mpv: Option<PathBuf>,

    /// Directory the file browser starts in when no file is open (the
    /// LibreOffice `StStart` macro passes the Writer document's folder).
    /// Falls back to `$STENORA_START_DIR`, the working directory, then `$HOME`.
    #[arg(long, value_name = "DIR")]
    pub start_dir: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct DbArgs {
    /// SQLite database to inspect. Defaults to the configured `database.path`.
    #[arg(long, global = true, value_name = "PATH")]
    pub database: Option<PathBuf>,

    #[command(subcommand)]
    pub command: DbCommand,
}

#[derive(Debug, Subcommand)]
pub enum DbCommand {
    /// List every job with its status and statistics.
    List {
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show one job in detail.
    Show {
        /// The audio file's path (a `file://` URI is accepted too).
        #[arg(value_name = "FILE")]
        file: PathBuf,
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Delete a job record and, through the legacy cascade, its queue entry.
    Delete {
        /// The audio file's path (a `file://` URI is accepted too).
        #[arg(value_name = "FILE")]
        file: PathBuf,
    },
}

#[derive(Debug, Args)]
pub struct ConfigArgs {
    #[command(subcommand)]
    pub command: ConfigCommand,
}

#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Print effective settings and whether each came from a file or a default.
    Show,
    /// Report unknown keys, wrong types and out-of-range values.
    Check,
    /// Create missing files and add missing default keys without overwriting.
    Init,
}

#[derive(Debug, Args)]
pub struct TsArgs {
    /// Position to format, as `[[HH:]MM:]SS[.fff]` (a plain number is seconds).
    #[arg(long, value_name = "POSITION", value_parser = parse_position)]
    pub at: Millis,

    /// Timestamp kind: standard, unclear, unclearends, user1–3, bookmark,
    /// comment, table or on-screen-display.
    #[arg(
        long = "type",
        value_name = "TYPE",
        value_enum,
        default_value = "standard",
        alias = "style-type"
    )]
    pub kind: StampKind,

    /// Explicit style id (the reference's `style_id_override`); 0 disables it.
    #[arg(long, value_name = "ID", default_value_t = 0, alias = "id")]
    pub style_id: i64,

    /// Client id for the client-style step of the fallback chain.
    #[arg(long, value_name = "ID", alias = "client-id")]
    pub client: Option<i64>,

    /// SQLite database to read styles from. Defaults to the per-OS data
    /// directory; a missing default database uses the generated style.
    #[arg(long, value_name = "PATH", visible_alias = "db")]
    pub database: Option<PathBuf>,

    /// Timecode offset, applied only to on-screen-display timestamps.
    #[arg(
        long,
        value_name = "DURATION",
        value_parser = parse_offset,
        alias = "offset",
        allow_hyphen_values = true
    )]
    pub timecode_offset: Option<Millis>,

    /// Print the multi-line LibreOffice stamp block instead of the timestamp.
    #[arg(long)]
    pub stamp_string: bool,

    /// Print JSON, including every resolved style field.
    #[arg(long, conflicts_with = "stamp_string")]
    pub json: bool,
}

/// Run `ts` with already-parsed arguments.
///
/// Argument parsing and the process exit that follows a usage error live in
/// `main`, so this library entry point only returns typed errors.
pub fn run_ts(args: TsArgs) -> Result<(), CliError> {
    let paths = ConfigPaths::platform()?;
    let loaded = Config::load(&paths)?;
    let config = loaded.require_valid()?;
    let database = args
        .database
        .clone()
        .unwrap_or_else(|| config.behaviour.database.path.clone());
    let using_default_database =
        args.database.is_none() && config.behaviour.database.path == paths.default_database;
    let missing_is_error = !using_default_database;

    let store = open_store(&database, missing_is_error)?;
    run_ts_with_store(&args, store.as_ref())
}

fn open_store(path: &Path, missing_is_error: bool) -> Result<Box<dyn StyleStore>, CliError> {
    if path.exists() {
        Ok(Box::new(SqliteStyleStore::open_read_only(path)?))
    } else if missing_is_error {
        Err(CliError::DatabaseMissing(path.to_path_buf()))
    } else {
        Ok(Box::new(EmptyStyleStore))
    }
}

/// Run `config show`, `config check` or `config init`.
pub fn run_config(args: ConfigArgs) -> Result<(), CliError> {
    let paths = ConfigPaths::platform()?;
    match args.command {
        ConfigCommand::Show => run_config_show(&paths),
        ConfigCommand::Check => run_config_check(&paths),
        ConfigCommand::Init => run_config_init(&paths),
    }
}

fn run_config_show(paths: &ConfigPaths) -> Result<(), CliError> {
    let loaded = Config::load(paths)?;
    for issue in loaded.report.warnings() {
        eprintln!("warning: {issue}");
    }
    let config = loaded.require_valid()?;
    for issue in keymap_for(&config).1 {
        eprintln!("warning: {issue}");
    }

    for file in ConfigFile::ALL {
        println!("{} {}", file.name(), paths.file(file).display());
        for entry in config.entries().iter().filter(|entry| entry.file == file) {
            println!("  {} = {} [{}]", entry.key, entry.value, entry.source);
        }
    }

    Ok(())
}

fn run_config_check(paths: &ConfigPaths) -> Result<(), CliError> {
    let loaded = Config::load(paths)?;
    for issue in &loaded.report.issues {
        let label = issue.severity.as_str();
        eprintln!("{label}: {issue}");
    }

    if loaded.report.has_errors() {
        eprintln!("configuration is invalid; fix the errors above");
        return Err(CliError::InvalidConfiguration);
    }

    let (_, keymap_issues) = keymap_for(&loaded.config);
    for issue in &keymap_issues {
        eprintln!("error: {}: {issue}", ConfigFile::Keybinds);
    }
    if !keymap_issues.is_empty() {
        eprintln!("configuration is invalid; fix the key bindings above");
        return Err(CliError::InvalidConfiguration);
    }

    println!("configuration is valid");
    Ok(())
}

fn run_config_init(paths: &ConfigPaths) -> Result<(), CliError> {
    for outcome in Config::initialise(paths)? {
        println!("{outcome}");
    }
    Ok(())
}

/// Run `db list` or `db show`.
pub fn run_db(args: DbArgs) -> Result<(), CliError> {
    let paths = ConfigPaths::platform()?;
    let loaded = Config::load(&paths)?;
    for issue in loaded.report.warnings() {
        eprintln!("warning: {issue}");
    }
    let config = loaded.require_valid()?;
    let database = args
        .database
        .unwrap_or_else(|| config.behaviour.database.path.clone());
    // Inspection never rewrites an already-readable database (and keeps
    // working on read-only files). A database that still carries the
    // pre-rename Fs3 job table — or any other shape the reader cannot
    // query — is migrated first, including the Fs3 → Stenora rename; a
    // missing database is created with the fresh legacy schema.
    let delete = matches!(args.command, DbCommand::Delete { .. });
    let inspection_readable = !delete
        && database.exists()
        && rusqlite::Connection::open_with_flags(
            &database,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .and_then(|connection| {
            connection.query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'Stenora'",
                [],
                |row| row.get::<_, i64>(0),
            )
        })
        .map(|count| count > 0)
        .unwrap_or(false);
    let mut store = if inspection_readable {
        match SqliteJobStore::open_read_only(&database) {
            Ok(store) => store,
            Err(_) => SqliteJobStore::open(&database)?,
        }
    } else {
        SqliteJobStore::open(&database)?
    };

    match args.command {
        DbCommand::List { json } => {
            let jobs = store.list_jobs()?;
            if json {
                let output: Vec<JobJson> = jobs.iter().map(JobJson::from).collect();
                println!(
                    "{}",
                    serde_json::to_string_pretty(&output).map_err(CliError::Json)?
                );
            } else if jobs.is_empty() {
                println!("no jobs recorded");
            } else {
                println!(
                    "{:<12} {:>9} {:>12} {:>6} {:>6} {:>5} {:>7}  FILE",
                    "STATUS", "RUN", "WORK", "PAUSE", "BACK", "FWD", "CLIENT"
                );
                for job in &jobs {
                    println!(
                        "{:<12} {:>9} {:>12} {:>6} {:>6} {:>5} {:>7}  {}",
                        job.status.label(),
                        format_hms(job.run_time),
                        format_hms_precise(job.work_time),
                        job.pause,
                        job.jump_bwd,
                        job.jump_fwd,
                        job.client_id,
                        job.audio_file.display()
                    );
                }
            }
        }
        DbCommand::Show { file, json } => {
            // Playback canonicalises its path, so look up the argument both
            // as given and as the canonical path when the file exists.
            let mut job = store.job(&file)?;
            if job.is_none() {
                if let Ok(canonical) = file.canonicalize() {
                    if canonical != file {
                        job = store.job(&canonical)?;
                    }
                }
            }
            match job {
                Some(job) => {
                    if json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&JobJson::from(&job))
                                .map_err(CliError::Json)?
                        );
                    } else {
                        print_job(&job);
                    }
                }
                None => {
                    // Absence is a normal answer, not a database error.
                    println!("no job record for {}", file.display());
                }
            }
        }
        DbCommand::Delete { file } => {
            let deleted = store.delete_job(&file)?;
            if deleted {
                println!("deleted job record for {}", file.display());
            } else {
                println!("no job record for {}", file.display());
            }
        }
    }

    Ok(())
}

/// Run the stateless `queue` commands against the configured database.
///
/// The queue is the legacy `Queue` table, so a stateless command and a running
/// session see the same rows through WAL.
pub fn run_queue(args: QueueArgs) -> Result<(), CliError> {
    let paths = ConfigPaths::platform()?;
    let loaded = Config::load(&paths)?;
    for issue in loaded.report.warnings() {
        eprintln!("warning: {issue}");
    }
    let config = loaded.require_valid()?;
    let database = args
        .database
        .unwrap_or_else(|| config.behaviour.database.path.clone());
    let mut store = SqliteJobStore::open(&database)?;

    match args.command {
        QueueCommand::Add { files } => {
            for file in files {
                let file = canonical_media_path(&file);
                match store.add_to_queue(&file)? {
                    QueueAddOutcome::Added => {
                        println!("added to the job queue: {}", file.display())
                    }
                    QueueAddOutcome::Duplicate => {
                        println!("already in the job queue: {}", file.display())
                    }
                    QueueAddOutcome::Full => println!(
                        "job queue is full ({} entries): {}",
                        crate::domain::MAX_QUEUE_ENTRIES,
                        file.display()
                    ),
                }
            }
        }
        QueueCommand::List { json } => {
            let entries = store.queue()?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&entries).map_err(CliError::Json)?
                );
            } else if entries.is_empty() {
                println!("job queue is empty");
            } else {
                println!("{:<12} FILE", "STATUS");
                for entry in &entries {
                    let status = entry
                        .status
                        .map(|status| status.label())
                        .unwrap_or_else(|| "unplayed".to_string());
                    println!("{:<12} {}", status, entry.filename.display());
                }
            }
        }
        QueueCommand::Remove { files } => {
            for file in files {
                let removed = store.remove_from_queue(&file)?;
                if removed > 0 {
                    println!("removed from the job queue: {}", file.display());
                } else {
                    println!("not in the job queue: {}", file.display());
                }
            }
        }
        QueueCommand::Clear => {
            let removed = store.clear_queue()?;
            println!(
                "job queue cleared ({removed} {})",
                if removed == 1 { "entry" } else { "entries" }
            );
        }
    }

    Ok(())
}

/// Run the stateless `client` commands.
///
/// `list` is read-only safe (it opens an existing database read-only and
/// never creates or migrates one); the mutating commands open the store
/// read-write and surface store errors (duplicates, missing clients,
/// read-only/locked databases) as non-zero exits.
pub fn run_client(args: ClientArgs) -> Result<(), CliError> {
    use crate::style::StyleAdminStore;

    let paths = ConfigPaths::platform()?;
    let loaded = Config::load(&paths)?;
    for issue in loaded.report.warnings() {
        eprintln!("warning: {issue}");
    }
    let config = loaded.require_valid()?;
    let database = args
        .database
        .unwrap_or_else(|| config.behaviour.database.path.clone());

    match args.command {
        ClientCommand::List => {
            if !database.exists() {
                return Ok(());
            }
            // A legacy file that predates the Clients table can only be read
            // when the table is present; surface other failures plainly.
            let store = SqliteJobStore::open_read_only(&database)?;
            let clients = store.list_clients()?;
            for client in &clients {
                println!("#{}  {}", client.client_id, client.name);
            }
            Ok(())
        }
        ClientCommand::Add { name } => {
            let mut store = SqliteJobStore::open(&database)?;
            let name = name.join(" ");
            let id = store.add_client(&name)?;
            let stored = name.trim();
            println!("added client #{id} {stored}");
            Ok(())
        }
        ClientCommand::Rename { target, name } => {
            let mut store = SqliteJobStore::open(&database)?;
            let id = resolve_client_or_err(&store, &target)?;
            let new_name = name.join(" ");
            store.rename_client(id, &new_name)?;
            println!("#{} {}", id, new_name.trim());
            Ok(())
        }
        ClientCommand::Delete { target } => {
            let mut store = SqliteJobStore::open(&database)?;
            let id = resolve_client_or_err(&store, &target)?;
            let name = store
                .list_clients()?
                .into_iter()
                .find(|client| client.client_id == id)
                .map(|client| client.name)
                .unwrap_or_default();
            let (detached, detached_recents) = store.delete_client(id)?;
            println!("deleted client #{id} {name}");
            if detached > 0 {
                println!("detached {detached} job(s)");
            }
            if detached_recents > 0 {
                println!("detached {detached_recents} recent(s)");
            }
            Ok(())
        }
        ClientCommand::Assign { client, files } => {
            let mut store = SqliteJobStore::open(&database)?;
            let id = resolve_client_or_err(&store, &client)?;
            let name = store
                .list_clients()?
                .into_iter()
                .find(|client| client.client_id == id)
                .map(|client| client.name)
                .unwrap_or_default();
            let mut failures: Vec<String> = Vec::new();
            for file in files {
                let path = match resolve_client_file(&store, &file) {
                    Ok(path) => path,
                    Err(error) => {
                        eprintln!("assign refused for {}: {error}", file.display());
                        failures.push(format!("{}: {error}", file.display()));
                        continue;
                    }
                };
                match store.assign_client_to_job(id, &path) {
                    Ok(()) => println!("#{id} {name} \u{2192} {}", path.display()),
                    Err(error) => {
                        eprintln!("assign refused for {}: {error}", path.display());
                        failures.push(format!("{}: {error}", path.display()));
                    }
                }
            }
            if failures.is_empty() {
                Ok(())
            } else {
                Err(CliError::Store(StoreError::new(format!(
                    "assign failed for {} file(s): {}",
                    failures.len(),
                    failures.join("; ")
                ))))
            }
        }
        ClientCommand::Unassign { files } => {
            let mut store = SqliteJobStore::open(&database)?;
            let mut failures: Vec<String> = Vec::new();
            for file in files {
                let path = match resolve_client_file(&store, &file) {
                    Ok(path) => path,
                    Err(error) => {
                        eprintln!("unassign refused for {}: {error}", file.display());
                        failures.push(format!("{}: {error}", file.display()));
                        continue;
                    }
                };
                match store.unassign_job(&path) {
                    Ok(()) => println!("{} \u{2192} (unassigned)", path.display()),
                    Err(error) => {
                        eprintln!("unassign refused for {}: {error}", path.display());
                        failures.push(format!("{}: {error}", path.display()));
                    }
                }
            }
            if failures.is_empty() {
                Ok(())
            } else {
                Err(CliError::Store(StoreError::new(format!(
                    "unassign failed for {} file(s): {}",
                    failures.len(),
                    failures.join("; ")
                ))))
            }
        }
    }
}

fn resolve_client_or_err(store: &SqliteJobStore, target: &str) -> Result<i64, CliError> {
    use crate::style::StyleAdminStore;

    store
        .resolve_client(target)?
        .ok_or_else(|| {
            StoreError::new(format!(
                "client {} not found",
                if target.trim().parse::<i64>().is_ok() {
                    format!("#{}", target.trim())
                } else {
                    format!("{target:?}")
                }
            ))
        })
        .map_err(CliError::Store)
}

/// Resolve a `client assign`/`unassign` file argument to the stored job key.
///
/// The exact argument (canonicalised when it exists on disk) is tried first;
/// a bare basename then matches a unique job/recent row with that file name.
/// When nothing matches, the canonicalised argument is returned so `assign`
/// can auto-create the row and `unassign` can report `no job record`.
fn resolve_client_file(store: &SqliteJobStore, given: &Path) -> Result<PathBuf, CliError> {
    use crate::domain::JobStore;

    let canonical = canonical_media_path(given);
    if store.job(&canonical)?.is_some() {
        return Ok(canonical);
    }
    if canonical != given && store.job(given)?.is_some() {
        return Ok(given.to_path_buf());
    }
    // Basename fallback: a unique job with the same file name wins.
    if let Some(want) = given.file_name().and_then(|name| name.to_str()) {
        let matches: Vec<PathBuf> = store
            .list_jobs()?
            .into_iter()
            .filter(|job| job.audio_file.file_name().and_then(|name| name.to_str()) == Some(want))
            .map(|job| job.audio_file)
            .collect();
        if matches.len() == 1 {
            return Ok(matches[0].clone());
        }
        if matches.len() > 1 {
            return Err(CliError::Store(StoreError::new(format!(
                "file {} is ambiguous: matches {} jobs, give the exact path",
                given.display(),
                matches.len()
            ))));
        }
    }
    Ok(canonical)
}

fn canonical_media_path(path: &Path) -> PathBuf {
    match path.canonicalize() {
        Ok(canonical) if canonical.is_file() => canonical,
        _ => path.to_path_buf(),
    }
}

fn print_job(job: &Job) {
    println!("file: {}", job.audio_file.display());
    println!(
        "status: {} ({})",
        job.status.description(),
        job.status.code()
    );
    println!("start: {}", display_date(&job.start_date));
    println!("last: {}", display_date(&job.last_date));
    println!("run time: {}", format_hms(job.run_time));
    println!("work time: {}", format_hms_precise(job.work_time));
    println!("level: {:.2}", job.level);
    println!("pauses: {}", job.pause);
    println!("jumps: {} back, {} forward", job.jump_bwd, job.jump_fwd);
    println!(
        "client: {}  rate: {}  invoice: {}",
        job.client_id, job.rate, job.invoice_no
    );
    println!("timecode offset: {} ms", job.timecode_diff);
    println!(
        "eq: {:?}  volume: {}  style: {}",
        job.eq_setting, job.volume, job.style_id
    );
    println!("document: {}", job.document);
}

fn display_date(date: &str) -> String {
    if date.len() == 8 && date.chars().all(|character| character.is_ascii_digit()) {
        format!("{}-{}-{}", &date[0..4], &date[4..6], &date[6..8])
    } else if date.is_empty() {
        "-".to_string()
    } else {
        date.to_string()
    }
}

#[derive(Serialize)]
struct JobJson {
    audio_file: String,
    status: String,
    status_code: i64,
    start_date: String,
    last_date: String,
    run_time_seconds: i64,
    work_time_seconds: f64,
    level: f64,
    pauses: i64,
    jumps_forward: i64,
    jumps_backward: i64,
    client_id: i64,
    rate: i64,
    invoice_no: i64,
    timecode_offset_ms: i64,
    eq_setting: String,
    volume: i64,
    style_id: i64,
    document: String,
}

impl From<&Job> for JobJson {
    fn from(job: &Job) -> Self {
        Self {
            audio_file: job.audio_file.display().to_string(),
            status: job.status.label(),
            status_code: job.status.code(),
            start_date: job.start_date.clone(),
            last_date: job.last_date.clone(),
            run_time_seconds: job.run_time,
            work_time_seconds: job.work_time,
            level: job.level,
            pauses: job.pause,
            jumps_forward: job.jump_fwd,
            jumps_backward: job.jump_bwd,
            client_id: job.client_id,
            rate: job.rate,
            invoice_no: job.invoice_no,
            timecode_offset_ms: job.timecode_diff,
            eq_setting: job.eq_setting.clone(),
            volume: job.volume,
            style_id: job.style_id,
            document: job.document.clone(),
        }
    }
}

/// Run `generate-oxt OUTPUT`: write the standalone LibreOffice extension
/// (manifest, description and the embedded monitoring macros).
pub fn run_generate_oxt(args: GenerateOxtArgs) -> Result<(), CliError> {
    crate::oxt::generate_oxt(&args.output)?;
    println!("wrote {}", args.output.display());
    Ok(())
}

/// Run `play FILE` in an interactive foreground session.
pub fn run_play(args: SessionArgs) -> Result<(), CliError> {
    run_session(args.file, args.mpv, Mode::Interactive)
}

/// Run `serve FILE`, emitting newline-delimited JSON events.
pub fn run_serve(args: SessionArgs) -> Result<(), CliError> {
    run_session(args.file, args.mpv, Mode::Serve)
}

/// Run `tui`, optionally opening a file. Without a file the screen starts in
/// its no-file state.
pub fn run_tui(args: TuiArgs) -> Result<(), CliError> {
    let file = args
        .file
        .map(|file| existing_media_file(&file))
        .transpose()?;
    let paths = ConfigPaths::platform()?;
    let loaded = Config::load(&paths)?;
    for issue in loaded.report.warnings() {
        eprintln!("warning: {issue}");
    }
    let config = loaded.require_valid()?;
    let runtime = build_runtime(&config, args.mpv)?;
    let SessionRuntime {
        mut engine,
        mut protocol,
        ..
    } = runtime;
    let (keymap, keymap_issues) = keymap_for(&config);
    let start_dir = args
        .start_dir
        .clone()
        .or_else(|| std::env::var_os("STENORA_START_DIR").map(PathBuf::from));
    let options = TuiOptions {
        theme: (&config.tui.colours).into(),
        layout: config.tui.layout,
        keymap,
        defaults: action_defaults(&config),
        notices: keymap_issues.iter().map(ToString::to_string).collect(),
        start_dir,
    };
    tui::run(&mut engine, protocol.as_mut(), file, options).map_err(CliError::Tui)
}

/// The engine, protocol listener and command defaults shared by every
/// session surface.
struct SessionRuntime {
    engine: Engine<MpvPlayer, SqliteJobStore, SystemClock>,
    protocol: Option<Protocol>,
    defaults: ActionDefaults,
}

fn run_session(file: PathBuf, mpv: Option<PathBuf>, mode: Mode) -> Result<(), CliError> {
    let file = existing_media_file(&file)?;
    let paths = ConfigPaths::platform()?;
    let loaded = Config::load(&paths)?;
    for issue in loaded.report.warnings() {
        eprintln!("warning: {issue}");
    }
    let config = loaded.require_valid()?;
    let runtime = build_runtime(&config, mpv)?;
    let SessionRuntime {
        mut engine,
        mut protocol,
        defaults,
    } = runtime;

    match session::run(&mut engine, mode, file, defaults, protocol.as_mut()) {
        Ok(()) | Err(SessionError::OutputClosed) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// The action amounts shared by the command line, pedal and keymap.
fn action_defaults(config: &Config) -> ActionDefaults {
    ActionDefaults::new(
        config.behaviour.playback.jump_seconds,
        config.behaviour.playback.volume_step,
    )
    .with_rate_step(config.behaviour.playback.rate_step)
    .with_long_jump(config.behaviour.playback.long_jump_seconds)
    .with_instant_loop(config.behaviour.playback.instant_loop_seconds)
}

fn keymap_for(config: &Config) -> (Keymap, Vec<KeymapIssue>) {
    Keymap::from_config(
        config.keybinds.preset,
        &config.keybinds.keys,
        &action_defaults(config),
    )
}

fn build_runtime(config: &Config, mpv: Option<PathBuf>) -> Result<SessionRuntime, CliError> {
    let binary = mpv.unwrap_or_else(|| PathBuf::from("mpv"));
    let runtime_dir = ConfigPaths::runtime_dir()?;
    let player = MpvPlayer::launch(&binary, &runtime_dir)?;
    let defaults = action_defaults(config);
    let store = SqliteJobStore::open(&config.behaviour.database.path)?;
    let settings = EngineSettings {
        recent_max: usize::try_from(config.behaviour.playback.max_recent).unwrap_or(0),
        resume_display: match config.behaviour.timestamps.time_display {
            TimeDisplay::Hours => ResumeDisplay::Hours,
            TimeDisplay::Minutes => ResumeDisplay::Minutes,
        },
        silence_min_seconds: config.behaviour.silence.min_duration_seconds,
        silence_db_modifier: config.behaviour.silence.db_modifier,
        silence_reduce_max_seconds: config.behaviour.silence.reduce_max_seconds,
        pause_jump_seconds: config.behaviour.playback.pause_jump_seconds,
    };
    let mut engine = Engine::with_jobs(
        player,
        config.behaviour.playback.volume,
        store,
        SystemClock::new(),
        settings,
    );
    engine.set_process_runner(crate::silence::SystemProcessRunner);
    // The session surfaces own a read-write style store so `:stamps` can
    // create custom formats without restarting; the protocol's separate
    // read-only connection sees new rows through SQLite WAL (issue 27).
    // `stenora ts` never attaches one and keeps the read-only Empty path.
    match SqliteJobStore::open(&config.behaviour.database.path) {
        Ok(styles) => engine.set_style_store(Box::new(styles)),
        Err(error) => eprintln!(
            "warning: cannot open timestamp styles at {}: {error}; generated defaults will be used",
            config.behaviour.database.path.display()
        ),
    }

    // Equaliser presets live beside the database so a user can add, remove or
    // edit them without rebuilding the binary. The shipped table is always
    // present; user files override it by name.
    let (presets, preset_issues) =
        PresetLibrary::with_user_directory(&config.paths.data_dir.join("eq"));
    let preset_notices: Vec<String> = preset_issues.iter().map(ToString::to_string).collect();
    for notice in engine.configure_equalizer(config.behaviour.eq.clone(), presets, preset_notices) {
        eprintln!("warning: {notice}");
    }

    let protocol = start_protocol(config);

    let pedal = crate::pedal::start(&config.behaviour.pedal, &config.keybinds.pedal, &defaults);
    for notice in &pedal.notices {
        eprintln!("warning: {notice}");
    }
    // Writer's synthetic pedal commands use these bindings even without a
    // physical device.
    engine.attach_pedal_policy(pedal.controller.clone());
    if let Some(source) = pedal.source {
        engine.attach_pedal(source, pedal.controller);
    }

    Ok(SessionRuntime {
        engine,
        protocol,
        defaults,
    })
}

/// Start the LibreOffice listener, or warn and continue without it.
///
/// The reference keeps the port open for the whole session. A second process
/// (or any other holder of the port) must not stop a transcription session, so
/// a bind failure is a warning and the protocol is simply disabled.
fn start_protocol(config: &Config) -> Option<Protocol> {
    let configured = &config.behaviour.protocol;
    let Ok(port) = u16::try_from(configured.port) else {
        eprintln!(
            "warning: the LibreOffice protocol is disabled: port {} is outside 1..=65535",
            configured.port
        );
        return None;
    };
    let server = match ProtocolServer::bind(&configured.server, port) {
        Ok(server) => server,
        Err(error) => {
            eprintln!(
                "warning: the LibreOffice protocol is disabled: cannot listen on {}:{}: {error}",
                configured.server, configured.port
            );
            return None;
        }
    };

    let styles: Box<dyn StyleStore> = match SqliteStyleStore::open_read_only(
        &config.behaviour.database.path,
    ) {
        Ok(store) => Box::new(store),
        Err(error) => {
            eprintln!(
                "warning: cannot read timestamp styles from {}: {error}; generated defaults will be used",
                config.behaviour.database.path.display()
            );
            Box::new(EmptyStyleStore)
        }
    };

    let data: Box<dyn WriterData> = match SqliteJobStore::open(&config.behaviour.database.path) {
        Ok(store) => Box::new(store),
        Err(error) => {
            eprintln!(
                "warning: cannot read clients and invoices from {}: {error}",
                config.behaviour.database.path.display()
            );
            Box::new(EmptyWriterData)
        }
    };

    let defaults = action_defaults(config);
    let (bindings, _issues) = PedalBindings::parse(&config.keybinds.pedal, &defaults);
    let speakers = SpeakerTable::load(&config.paths.config_dir.join("speakers.txt"));

    let settings = ProtocolSettings {
        jump: Secs::new(config.behaviour.playback.jump_seconds),
        volume_step: config.behaviour.playback.volume_step,
        instant_loop_seconds: Secs::new(config.behaviour.playback.instant_loop_seconds),
        instant_loop_speed: config.behaviour.playback.instant_loop_speed,
        instant_speed: config.behaviour.playback.instant_speed,
        time_display: config.behaviour.timestamps.time_display,
        autosave_format: config.behaviour.playback.autosave_format.clone(),
        pedal_listing: crate::pedal::writer_listing(&config.behaviour.pedal, &bindings),
        shortcuts_file: config
            .paths
            .config_dir
            .join("shortcuts.txt")
            .display()
            .to_string(),
        shortcuts_enabled: config.behaviour.monitoring.enabled,
        // No monitor listener runs until `monitor` toggles it; the extension
        // owns the real listener (ADR-0005).
        monitor_running: false,
        track_keys: config.behaviour.monitoring.track_keys.clone(),
        track_macros: config.keybinds.macro_hotkeys.clone(),
    };

    Some(Protocol::new(server, styles, data, speakers, settings))
}

fn existing_media_file(path: &Path) -> Result<PathBuf, CliError> {
    if path.is_file() {
        // A canonical path makes `play ./tone.flac` and `play /abs/tone.flac`
        // the same job and recent-list entry.
        Ok(path.canonicalize().unwrap_or_else(|_| path.to_path_buf()))
    } else {
        Err(CliError::MediaNotFound(path.to_path_buf()))
    }
}

fn run_ts_with_store(args: &TsArgs, store: &dyn StyleStore) -> Result<(), CliError> {
    let offset = args.timecode_offset.unwrap_or(Millis::ZERO);
    let applied_offset = if args.kind.applies_timecode_offset() {
        offset
    } else {
        Millis::ZERO
    };
    if !args.kind.applies_timecode_offset() && offset.as_f64() != 0.0 {
        eprintln!(
            "warning: --timecode-offset is ignored for {} timestamps",
            args.kind
        );
    }

    let position = args
        .at
        .checked_add(applied_offset)
        .ok_or(CliError::PositionOverflow)?;
    if position.is_negative() {
        return Err(CliError::NegativePosition {
            position_ms: position.as_f64(),
        });
    }

    let resolution = resolve_style(store, args.kind.style_type(), args.style_id, args.client)?;
    for fallback in &resolution.fallbacks {
        eprintln!("warning: {}", fallback.message());
    }

    let stamp = format_timestamp(position, &resolution.style);

    if args.json {
        let output = JsonOutput::new(args, &resolution, &stamp, position, applied_offset);
        println!(
            "{}",
            serde_json::to_string_pretty(&output).map_err(CliError::Json)?
        );
    } else if args.stamp_string {
        print!("{}", stamp.stamp_string);
    } else {
        println!("{}", stamp.timestamp);
    }

    Ok(())
}

#[derive(Serialize)]
struct JsonOutput<'a> {
    timestamp: &'a str,
    prefix: &'a str,
    suffix: &'a str,
    delimiter: &'a str,
    weight: &'a str,
    slant: &'a str,
    underline: &'a str,
    font: &'a str,
    font_size: i64,
    text_colour: &'a str,
    background_colour: &'a str,
    stamp_string: &'a str,
    request_type: &'a str,
    style_type: &'a str,
    style_id: Option<i64>,
    client_id: Option<i64>,
    position_ms: f64,
    timecode_offset_ms: f64,
    resolved_from: &'a str,
    fallbacks: Vec<String>,
}

impl<'a> JsonOutput<'a> {
    fn new(
        args: &TsArgs,
        resolution: &'a StyleResolution,
        stamp: &'a crate::timestamp::Stamp,
        position: Millis,
        offset: Millis,
    ) -> Self {
        Self {
            timestamp: &stamp.timestamp,
            prefix: &stamp.prefix,
            suffix: &stamp.suffix,
            delimiter: &stamp.delimiter,
            weight: &stamp.weight,
            slant: &stamp.slant,
            underline: &stamp.underline,
            font: &stamp.font,
            font_size: stamp.fontsize,
            text_colour: &stamp.textcolour,
            background_colour: &stamp.bgcolour,
            stamp_string: &stamp.stamp_string,
            request_type: args.kind.as_str(),
            style_type: resolution.style_type.as_str(),
            style_id: resolution.style_id,
            client_id: args.client,
            position_ms: position.as_f64(),
            timecode_offset_ms: offset.as_f64(),
            resolved_from: resolution.resolved_from.as_str(),
            fallbacks: resolution
                .fallbacks
                .iter()
                .map(|fallback| fallback.message())
                .collect(),
        }
    }
}

/// A failure after argument parsing.
#[derive(Debug)]
pub enum CliError {
    Config(ConfigError),
    Store(StoreError),
    DatabaseMissing(PathBuf),
    PositionOverflow,
    NegativePosition { position_ms: f64 },
    Json(serde_json::Error),
    InvalidConfiguration,
    MediaNotFound(PathBuf),
    Player(PlayerError),
    Session(SessionError),
    Tui(TuiError),
    Oxt(crate::oxt::OxtError),
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(error) => write!(f, "{error}"),
            Self::Store(error) => write!(f, "{error}"),
            Self::DatabaseMissing(path) => write!(
                f,
                "database {} does not exist (pass --database to point at an existing file)",
                path.display()
            ),
            Self::PositionOverflow => f.write_str("position plus timecode offset is out of range"),
            Self::NegativePosition { position_ms } => write!(
                f,
                "the timecode offset moves the position below zero ({position_ms} ms)"
            ),
            Self::Json(error) => write!(f, "cannot render JSON: {error}"),
            Self::InvalidConfiguration => f.write_str("configuration is invalid"),
            Self::MediaNotFound(path) => write!(
                f,
                "media file {} does not exist or is not a regular file",
                path.display()
            ),
            Self::Player(error) => write!(f, "{error}"),
            Self::Session(error) => write!(f, "{error}"),
            Self::Tui(error) => write!(f, "{error}"),
            Self::Oxt(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for CliError {}

impl From<ConfigError> for CliError {
    fn from(error: ConfigError) -> Self {
        Self::Config(error)
    }
}

impl From<StoreError> for CliError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<PlayerError> for CliError {
    fn from(error: PlayerError) -> Self {
        Self::Player(error)
    }
}

impl From<SessionError> for CliError {
    fn from(error: SessionError) -> Self {
        Self::Session(error)
    }
}

impl From<crate::oxt::OxtError> for CliError {
    fn from(error: crate::oxt::OxtError) -> Self {
        Self::Oxt(error)
    }
}
