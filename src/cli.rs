//! Command-line surface.
//!
//! `stenora ts --at` formats one timestamp against the same style rows the
//! session uses, so a transcriber can check a style without playing audio.

use std::fmt;
use std::path::{Path, PathBuf};

use clap::{Args, Parser, Subcommand};
use serde::Serialize;

use crate::action::ActionDefaults;
use crate::config::{Config, ConfigError, ConfigFile, ConfigPaths};
use crate::duration::{parse_offset, parse_position};
use crate::engine::Engine;
use crate::player::{MpvPlayer, PlayerError};
use crate::session::{self, Mode, SessionError};
use crate::store::SqliteStyleStore;
use crate::style::{
    resolve_style, EmptyStyleStore, StampKind, StoreError, StyleResolution, StyleStore,
};
use crate::time::Millis;
use crate::timestamp::format_timestamp;

/// Stenora — cross-platform transcription driver.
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

    println!("configuration is valid");
    Ok(())
}

fn run_config_init(paths: &ConfigPaths) -> Result<(), CliError> {
    for outcome in Config::initialise(paths)? {
        println!("{outcome}");
    }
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

fn run_session(file: PathBuf, mpv: Option<PathBuf>, mode: Mode) -> Result<(), CliError> {
    let file = existing_media_file(&file)?;
    let paths = ConfigPaths::platform()?;
    let loaded = Config::load(&paths)?;
    for issue in loaded.report.warnings() {
        eprintln!("warning: {issue}");
    }
    let config = loaded.require_valid()?;

    let binary = mpv.unwrap_or_else(|| PathBuf::from("mpv"));
    let runtime_dir = ConfigPaths::runtime_dir()?;
    let player = MpvPlayer::launch(&binary, &runtime_dir)?;
    let defaults = ActionDefaults::new(
        config.behaviour.playback.jump_seconds,
        config.behaviour.playback.volume_step,
    );
    let mut engine = Engine::new(player, config.behaviour.playback.volume);

    match session::run(&mut engine, mode, file, defaults) {
        Ok(()) | Err(SessionError::OutputClosed) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn existing_media_file(path: &Path) -> Result<PathBuf, CliError> {
    if path.is_file() {
        Ok(path.to_path_buf())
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
