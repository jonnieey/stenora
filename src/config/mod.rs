//! Typed settings in three purpose-specific TOML files.
//!
//! The files are `config.toml` (behaviour, paths and session defaults),
//! `keybind.toml` (key sequences, pedal bindings and macro hotkeys) and
//! `tui.toml` (theme and layout). Each is created on first run as a commented
//! skeleton; the shipped template in `src/config/defaults/` supplies every
//! default. Those templates carry the legacy 8.6.0 in-code fallbacks, not
//! the stale packaged reference configuration file.
//!
//! A missing key falls back to the template value and is reported as
//! `[default]` by `stenora config show`. Unknown keys are warnings, not
//! errors, and survive [`Config::initialise`] because it only inserts keys the
//! file lacks. Wrong types and out-of-range values are errors naming the
//! offending key.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

use toml_edit::{DocumentMut, Item, Table, Value as TomlValue};

const BEHAVIOUR_TEMPLATE: &str = include_str!("defaults/config.toml");
const KEYBIND_TEMPLATE: &str = include_str!("defaults/keybind.toml");
const TUI_TEMPLATE: &str = include_str!("defaults/tui.toml");

// First-run files start as commented skeletons. Every key is absent, so the
// default comes from the shipped template and `config show` reports it as
// `[default]`. `config init` materialises the template when a user wants every
// key spelled out.
const BEHAVIOUR_SKELETON: &str = "\
# Stenora behaviour, paths and session defaults.
#
# Add only the keys you want to override. `stenora config show` prints every
# effective value and its source; `stenora config init` writes all defaults
# into this file. The documented sections are database, general, playback,
# timestamps, silence, eq, protocol, pedal, logging, monitoring and libreoffice.
";

const KEYBIND_SKELETON: &str = "\
# Stenora key sequences, pedal bindings and macro hotkeys.
#
# Add only the bindings you want to override. `stenora config show` prints the
# effective keymap and its source; `stenora config init` writes all defaults
# into this file. The documented tables are keys, pedal and macros.
";

const TUI_SKELETON: &str = "\
# Stenora theme, colours and layout.
#
# Add only the settings you want to override. `stenora config show` prints the
# effective values and their source; `stenora config init` writes all defaults
# into this file. The documented tables are colours and layout.
";

/// The three configuration files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ConfigFile {
    Behaviour,
    Keybinds,
    Tui,
}

impl ConfigFile {
    pub const ALL: [Self; 3] = [Self::Behaviour, Self::Keybinds, Self::Tui];

    /// The file name as a user sees it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Behaviour => "config.toml",
            Self::Keybinds => "keybind.toml",
            Self::Tui => "tui.toml",
        }
    }

    fn template(self) -> &'static str {
        match self {
            Self::Behaviour => BEHAVIOUR_TEMPLATE,
            Self::Keybinds => KEYBIND_TEMPLATE,
            Self::Tui => TUI_TEMPLATE,
        }
    }

    fn skeleton(self) -> &'static str {
        match self {
            Self::Behaviour => BEHAVIOUR_SKELETON,
            Self::Keybinds => KEYBIND_SKELETON,
            Self::Tui => TUI_SKELETON,
        }
    }
}

impl fmt::Display for ConfigFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Where an effective setting came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The user's file supplied the value.
    File,
    /// The key was absent, so the shipped default applies.
    Default,
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File => f.write_str("file"),
            Self::Default => f.write_str("default"),
        }
    }
}

/// A setting value, used by the effective-settings report.
#[derive(Debug, Clone, PartialEq)]
pub enum ConfigValue {
    Bool(bool),
    Integer(i64),
    Float(f64),
    String(String),
    StringArray(Vec<String>),
}

impl fmt::Display for ConfigValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bool(value) => write!(f, "{value}"),
            Self::Integer(value) => write!(f, "{value}"),
            // `{:?}` keeps the decimal point, so 4.0 does not print as 4.
            Self::Float(value) => write!(f, "{value:?}"),
            Self::String(value) => write!(f, "{value:?}"),
            Self::StringArray(values) => {
                f.write_str("[")?;
                for (index, value) in values.iter().enumerate() {
                    if index > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{value:?}")?;
                }
                f.write_str("]")
            }
        }
    }
}

/// One line of the effective-settings report.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub file: ConfigFile,
    pub key: String,
    pub value: ConfigValue,
    pub source: Source,
}

/// A problem found while reading a configuration file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Warning,
    Error,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigIssue {
    pub severity: Severity,
    pub file: ConfigFile,
    pub key: String,
    pub message: String,
}

impl fmt::Display for ConfigIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}: {}", self.file, self.key, self.message)
    }
}

/// All findings from one load.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ValidationReport {
    pub issues: Vec<ConfigIssue>,
}

impl ValidationReport {
    pub fn warnings(&self) -> impl Iterator<Item = &ConfigIssue> {
        self.issues
            .iter()
            .filter(|issue| issue.severity == Severity::Warning)
    }

    pub fn errors(&self) -> impl Iterator<Item = &ConfigIssue> {
        self.issues
            .iter()
            .filter(|issue| issue.severity == Severity::Error)
    }

    pub fn has_errors(&self) -> bool {
        self.errors().next().is_some()
    }

    pub fn is_clean(&self) -> bool {
        self.issues.is_empty()
    }
}

/// The platform directories the configuration and database live in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub home_dir: PathBuf,
    pub config_file: PathBuf,
    pub keybind_file: PathBuf,
    pub tui_file: PathBuf,
    pub default_database: PathBuf,
}

impl ConfigPaths {
    /// Resolve the per-OS directories (ADR-0004).
    pub fn platform() -> Result<Self, ConfigError> {
        let dirs = directories::ProjectDirs::from("", "", "stenora")
            .ok_or(ConfigError::PlatformDirectoriesUnavailable)?;
        Ok(Self::new(
            dirs.config_dir().to_path_buf(),
            dirs.data_dir().to_path_buf(),
        ))
    }

    /// The per-OS runtime directory for the mpv socket and pid files
    /// (ADR-0004), with a process-specific temp subdirectory as fallback.
    pub fn runtime_dir() -> Result<PathBuf, ConfigError> {
        let dirs = directories::ProjectDirs::from("", "", "stenora")
            .ok_or(ConfigError::PlatformDirectoriesUnavailable)?;
        Ok(dirs
            .runtime_dir()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| {
                std::env::temp_dir().join(format!("stenora-{}", std::process::id()))
            }))
    }

    /// Explicit directories, used by tests and by callers that relocate data.
    pub fn new(config_dir: PathBuf, data_dir: PathBuf) -> Self {
        let home_dir = directories::UserDirs::new()
            .map(|dirs| dirs.home_dir().to_path_buf())
            .unwrap_or_default();
        Self {
            config_file: config_dir.join(ConfigFile::Behaviour.name()),
            keybind_file: config_dir.join(ConfigFile::Keybinds.name()),
            tui_file: config_dir.join(ConfigFile::Tui.name()),
            default_database: data_dir.join("stenora.db"),
            home_dir,
            config_dir,
            data_dir,
        }
    }

    pub fn file(&self, file: ConfigFile) -> &Path {
        match file {
            ConfigFile::Behaviour => &self.config_file,
            ConfigFile::Keybinds => &self.keybind_file,
            ConfigFile::Tui => &self.tui_file,
        }
    }

    fn ensure_directories(&self) -> Result<(), ConfigError> {
        for directory in [&self.config_dir, &self.data_dir] {
            fs::create_dir_all(directory).map_err(|source| ConfigError::Io {
                path: directory.clone(),
                source,
            })?;
        }
        Ok(())
    }
}

/// Behaviour, paths and session defaults (`config.toml`).
#[derive(Debug, Clone, PartialEq)]
pub struct BehaviourConfig {
    pub database: DatabaseConfig,
    pub general: GeneralConfig,
    pub playback: PlaybackConfig,
    pub timestamps: TimestampConfig,
    pub silence: SilenceConfig,
    pub eq: EqConfig,
    pub protocol: ProtocolConfig,
    pub pedal: PedalConfig,
    pub logging: LoggingConfig,
    pub monitoring: MonitoringConfig,
    pub libreoffice: LibreOfficeConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseConfig {
    /// The effective path: the configured value, or the platform default.
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneralConfig {
    pub notification_millis: i64,
    pub search_engine: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlaybackConfig {
    pub jump_seconds: f64,
    pub long_jump_seconds: f64,
    pub pause_jump_seconds: f64,
    pub volume: i64,
    pub volume_step: i64,
    pub rate_step: f64,
    pub instant_loop_seconds: f64,
    pub instant_loop_speed: f64,
    pub instant_speed: f64,
    pub fast_forward_speed: f64,
    pub pause_on_last_frame: bool,
    pub stay_on_top: bool,
    pub default_open_dir: String,
    pub autosave_format: String,
    pub max_recent: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeDisplay {
    Hours,
    Minutes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimestampConfig {
    pub auto_interval_seconds: i64,
    pub precision: i64,
    pub time_display: TimeDisplay,
    pub extended_bookmark: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SilenceConfig {
    pub min_duration_seconds: i64,
    pub db_modifier: i64,
    pub reduce_max_seconds: f64,
}

/// The 15-band equaliser and its three optional filters (`[eq]`).
#[derive(Debug, Clone, PartialEq)]
pub struct EqConfig {
    /// The preset applied to a file with no per-job `Eq_setting`.
    pub preset: String,
    /// Whether the 15 bands are active. The filters are independent.
    pub enabled: bool,
    pub high_pass: EqPassConfig,
    pub low_pass: EqPassConfig,
    pub notch: EqNotchConfig,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EqPassConfig {
    pub enabled: bool,
    pub cutoff_hz: f64,
    /// Repeats of the second-order filter, matching the reference's stages.
    pub stages: i64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EqNotchConfig {
    pub enabled: bool,
    pub center_hz: f64,
    /// The full width either side of the centre, in hertz.
    pub bandwidth_hz: f64,
    pub stages: i64,
}

impl Default for EqConfig {
    fn default() -> Self {
        Self {
            preset: crate::eq::DEFAULT_PRESET.to_string(),
            enabled: false,
            high_pass: EqPassConfig {
                cutoff_hz: 36.11,
                ..EqPassConfig::default()
            },
            low_pass: EqPassConfig {
                cutoff_hz: 8000.0,
                ..EqPassConfig::default()
            },
            notch: EqNotchConfig::default(),
        }
    }
}

impl Default for EqPassConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            cutoff_hz: 440.0,
            stages: 1,
        }
    }
}

impl Default for EqNotchConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            center_hz: 3000.0,
            bandwidth_hz: 295.83,
            stages: 1,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtocolConfig {
    pub port: i64,
    pub server: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PedalConfig {
    pub device: String,
    pub lock_device: bool,
    pub vpid_lock: String,
    pub vpid_version: String,
    pub key_1: String,
    pub key_2: String,
    pub key_3: String,
    pub key_4: String,
    /// The reference's `CLASSIC`: the classic hold-to-play / hold-to-pause
    /// mode for the play/pause pedal.
    pub classic: PedalClassic,
}

/// The reference's `CLASSIC` setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PedalClassic {
    /// Ordinary press-to-act behaviour.
    Off,
    /// Hold the play/pause pedal to play; release to pause.
    HoldToPlay,
    /// Hold the play/pause pedal to pause; release to resume.
    HoldToPause,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoggingConfig {
    pub debug_level: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitoringConfig {
    pub enabled: bool,
    pub background: bool,
    pub background_wait: bool,
    pub track_keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibreOfficeConfig {
    pub templates: Vec<String>,
}

/// Key sequences and pedal bindings (`keybind.toml`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeybindConfig {
    pub preset: KeybindPreset,
    pub keys: BTreeMap<String, String>,
    pub pedal: BTreeMap<String, String>,
    pub macro_hotkeys: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeybindPreset {
    Vim,
    Classic,
}

/// Theme and layout (`tui.toml`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TuiConfig {
    pub colours: ColourConfig,
    pub layout: LayoutConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColourConfig {
    pub accent: String,
    pub panel: String,
    pub text_on_light: String,
    pub text_on_dark: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayoutConfig {
    pub show_status: bool,
    pub show_which_key: bool,
    pub show_log: bool,
    pub log_height: i64,
    pub mouse: bool,
}

/// The effective configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub paths: ConfigPaths,
    pub behaviour: BehaviourConfig,
    pub keybinds: KeybindConfig,
    pub tui: TuiConfig,
    entries: Vec<Entry>,
}

impl Config {
    /// Read all three files, creating any that do not exist.
    ///
    /// Validation findings are returned with the effective configuration so a
    /// `check` command can report every problem at once. Callers that cannot
    /// continue with an invalid file use [`LoadedConfig::require_valid`].
    pub fn load(paths: &ConfigPaths) -> Result<LoadedConfig, ConfigError> {
        paths.ensure_directories()?;

        let behaviour_doc = read_or_create(&paths.config_file, ConfigFile::Behaviour)?;
        let keybind_doc = read_or_create(&paths.keybind_file, ConfigFile::Keybinds)?;
        let tui_doc = read_or_create(&paths.tui_file, ConfigFile::Tui)?;

        let behaviour_defaults = template_document(ConfigFile::Behaviour)?;
        let keybind_defaults = template_document(ConfigFile::Keybinds)?;
        let tui_defaults = template_document(ConfigFile::Tui)?;

        let (behaviour, mut entries, mut issues) =
            read_behaviour(paths, &behaviour_doc, &behaviour_defaults);
        let (keybinds, keybind_entries, keybind_issues) =
            read_keybinds(&keybind_doc, &keybind_defaults);
        let (tui, tui_entries, tui_issues) = read_tui(&tui_doc, &tui_defaults);

        entries.extend(keybind_entries);
        entries.extend(tui_entries);
        issues.extend(keybind_issues);
        issues.extend(tui_issues);

        Ok(LoadedConfig {
            config: Config {
                paths: paths.clone(),
                behaviour,
                keybinds,
                tui,
                entries,
            },
            report: ValidationReport { issues },
        })
    }

    /// The effective settings in display order.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Create missing files and insert missing default keys.
    ///
    /// Existing values, comments and unknown keys are left untouched; only
    /// keys the file lacks are added.
    pub fn initialise(paths: &ConfigPaths) -> Result<Vec<InitOutcome>, ConfigError> {
        paths.ensure_directories()?;
        let mut outcomes = Vec::new();

        for file in ConfigFile::ALL {
            let path = paths.file(file);
            if !path.exists() {
                fs::write(path, file.template()).map_err(|source| ConfigError::Io {
                    path: path.to_path_buf(),
                    source,
                })?;
                outcomes.push(InitOutcome::Created(path.to_path_buf()));
                continue;
            }

            let text = fs::read_to_string(path).map_err(|source| ConfigError::Io {
                path: path.to_path_buf(),
                source,
            })?;
            let mut document = parse_document(path, &text)?;
            let defaults = template_document(file)?;
            let added = merge_missing(document.as_table_mut(), defaults.as_table());
            if added == 0 {
                outcomes.push(InitOutcome::Unchanged(path.to_path_buf()));
            } else {
                fs::write(path, document.to_string()).map_err(|source| ConfigError::Io {
                    path: path.to_path_buf(),
                    source,
                })?;
                outcomes.push(InitOutcome::Updated {
                    path: path.to_path_buf(),
                    keys: added,
                });
            }
        }

        Ok(outcomes)
    }
}

/// The result of reading the files.
#[derive(Debug, Clone)]
pub struct LoadedConfig {
    pub config: Config,
    pub report: ValidationReport,
}

impl LoadedConfig {
    /// Return the configuration, or an actionable error when any file is
    /// invalid. Unknown keys do not block; they are warnings only.
    pub fn require_valid(self) -> Result<Config, ConfigError> {
        if self.report.has_errors() {
            let issues = self.report.errors().cloned().collect();
            Err(ConfigError::Invalid { issues })
        } else {
            Ok(self.config)
        }
    }
}

/// One file's result from [`Config::initialise`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InitOutcome {
    Created(PathBuf),
    Updated { path: PathBuf, keys: usize },
    Unchanged(PathBuf),
}

impl fmt::Display for InitOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Created(path) => write!(f, "created {}", path.display()),
            Self::Updated { path, keys } => {
                write!(f, "updated {} ({keys} missing keys added)", path.display())
            }
            Self::Unchanged(path) => write!(f, "unchanged {}", path.display()),
        }
    }
}

/// A failure opening or validating the configuration.
#[derive(Debug)]
pub enum ConfigError {
    PlatformDirectoriesUnavailable,
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Parse {
        path: PathBuf,
        message: String,
    },
    /// The shipped template is not valid; a packaging/programming error.
    EmbeddedDefault {
        file: ConfigFile,
        message: String,
    },
    Invalid {
        issues: Vec<ConfigIssue>,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PlatformDirectoriesUnavailable => {
                f.write_str("cannot locate the platform configuration directory")
            }
            Self::Io { path, source } => write!(f, "cannot access {}: {source}", path.display()),
            Self::Parse { path, message } => {
                write!(f, "{} is not valid TOML: {message}", path.display())
            }
            Self::EmbeddedDefault { file, message } => {
                write!(f, "shipped default for {file} is invalid: {message}")
            }
            Self::Invalid { issues } => {
                f.write_str("configuration is invalid")?;
                for issue in issues {
                    write!(f, "\n  {issue}")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for ConfigError {}

// ---------------------------------------------------------------------------
// Reading
// ---------------------------------------------------------------------------

fn read_or_create(path: &Path, file: ConfigFile) -> Result<DocumentMut, ConfigError> {
    if !path.exists() {
        fs::write(path, file.skeleton()).map_err(|source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        return parse_document(path, file.skeleton());
    }

    let text = fs::read_to_string(path).map_err(|source| ConfigError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    parse_document(path, &text)
}

fn parse_document(path: &Path, text: &str) -> Result<DocumentMut, ConfigError> {
    text.parse::<DocumentMut>()
        .map_err(|error| ConfigError::Parse {
            path: path.to_path_buf(),
            message: error.to_string(),
        })
}

fn template_document(file: ConfigFile) -> Result<DocumentMut, ConfigError> {
    file.template()
        .parse::<DocumentMut>()
        .map_err(|error| ConfigError::EmbeddedDefault {
            file,
            message: error.to_string(),
        })
}

fn read_behaviour(
    paths: &ConfigPaths,
    user: &DocumentMut,
    defaults: &DocumentMut,
) -> (BehaviourConfig, Vec<Entry>, Vec<ConfigIssue>) {
    let mut reader = Reader::new(ConfigFile::Behaviour, user, defaults);

    let configured_database = reader.string("database.path");
    let uses_default_database = configured_database.trim().is_empty();
    let database_path = if uses_default_database {
        paths.default_database.clone()
    } else {
        PathBuf::from(configured_database)
    };
    reader.revise(
        "database.path",
        ConfigValue::String(database_path.display().to_string()),
    );
    if uses_default_database {
        reader.set_source("database.path", Source::Default);
    }

    let behaviour = BehaviourConfig {
        database: DatabaseConfig {
            path: database_path,
        },
        general: GeneralConfig {
            notification_millis: reader.integer("general.notification_millis", 0..=600_000),
            search_engine: reader.string("general.search_engine"),
        },
        playback: PlaybackConfig {
            jump_seconds: reader.float("playback.jump_seconds", 0.1..=3600.0),
            long_jump_seconds: reader.float("playback.long_jump_seconds", 0.1..=3600.0),
            pause_jump_seconds: reader.float("playback.pause_jump_seconds", 0.0..=3600.0),
            volume: reader.integer("playback.volume", 0..=100),
            volume_step: reader.integer("playback.volume_step", 1..=100),
            rate_step: reader.float("playback.rate_step", 0.01..=2.0),
            instant_loop_seconds: reader.float("playback.instant_loop_seconds", 0.1..=3600.0),
            instant_loop_speed: reader.float("playback.instant_loop_speed", 0.1..=4.0),
            instant_speed: reader.float("playback.instant_speed", 0.1..=4.0),
            fast_forward_speed: reader.float("playback.fast_forward_speed", 1.0..=100.0),
            pause_on_last_frame: reader.boolean("playback.pause_on_last_frame"),
            stay_on_top: reader.boolean("playback.stay_on_top"),
            default_open_dir: {
                let configured = reader.string("playback.default_open_dir");
                let uses_default_dir = configured.trim().is_empty();
                let effective = if uses_default_dir {
                    paths.home_dir.display().to_string()
                } else {
                    configured
                };
                reader.revise(
                    "playback.default_open_dir",
                    ConfigValue::String(effective.clone()),
                );
                if uses_default_dir {
                    reader.set_source("playback.default_open_dir", Source::Default);
                }
                effective
            },
            autosave_format: reader.string("playback.autosave_format"),
            max_recent: reader.integer("playback.max_recent", 0..=10_000),
        },
        timestamps: TimestampConfig {
            auto_interval_seconds: reader.integer("timestamps.auto_interval_seconds", 1..=3600),
            precision: reader.integer("timestamps.precision", 0..=3),
            time_display: match reader
                .one_of("timestamps.time_display", &["H", "M"])
                .as_str()
            {
                "M" => TimeDisplay::Minutes,
                _ => TimeDisplay::Hours,
            },
            extended_bookmark: reader.boolean("timestamps.extended_bookmark"),
        },
        silence: SilenceConfig {
            min_duration_seconds: reader.integer("silence.min_duration_seconds", 2..=120),
            db_modifier: reader.integer("silence.db_modifier", -8..=5),
            reduce_max_seconds: reader.float("silence.reduce_max_seconds", 0.2..=2.0),
        },
        eq: EqConfig {
            preset: reader.string("eq.preset"),
            enabled: reader.boolean("eq.enabled"),
            high_pass: EqPassConfig {
                enabled: reader.boolean("eq.high_pass.enabled"),
                cutoff_hz: reader.float("eq.high_pass.cutoff_hz", 1.0..=22_050.0),
                stages: reader.integer("eq.high_pass.stages", 1..=10),
            },
            low_pass: EqPassConfig {
                enabled: reader.boolean("eq.low_pass.enabled"),
                cutoff_hz: reader.float("eq.low_pass.cutoff_hz", 1.0..=22_050.0),
                stages: reader.integer("eq.low_pass.stages", 1..=10),
            },
            notch: EqNotchConfig {
                enabled: reader.boolean("eq.notch.enabled"),
                center_hz: reader.float("eq.notch.center_hz", 1.0..=22_050.0),
                bandwidth_hz: reader.float("eq.notch.bandwidth_hz", 0.1..=22_050.0),
                stages: reader.integer("eq.notch.stages", 1..=10),
            },
        },
        protocol: ProtocolConfig {
            port: reader.integer("protocol.port", 1..=65_535),
            server: reader.string("protocol.server"),
        },
        pedal: PedalConfig {
            device: reader.string("pedal.device"),
            lock_device: reader.boolean("pedal.lock_device"),
            vpid_lock: reader.string("pedal.vpid_lock"),
            vpid_version: reader.string("pedal.vpid_version"),
            key_1: reader.string("pedal.key_1"),
            key_2: reader.string("pedal.key_2"),
            key_3: reader.string("pedal.key_3"),
            key_4: reader.string("pedal.key_4"),
            classic: match reader
                .one_of("pedal.classic", &["off", "hold-to-play", "hold-to-pause"])
                .as_str()
            {
                "hold-to-play" => PedalClassic::HoldToPlay,
                "hold-to-pause" => PedalClassic::HoldToPause,
                _ => PedalClassic::Off,
            },
        },
        logging: LoggingConfig {
            debug_level: reader.integer("logging.debug_level", 0..=2),
        },
        monitoring: MonitoringConfig {
            enabled: reader.boolean("monitoring.enabled"),
            background: reader.boolean("monitoring.background"),
            background_wait: reader.boolean("monitoring.background_wait"),
            track_keys: reader.string_array("monitoring.track_keys"),
        },
        libreoffice: LibreOfficeConfig {
            templates: reader.string_array("libreoffice.templates"),
        },
    };

    let (entries, issues) = reader.finish();
    (behaviour, entries, issues)
}

fn read_keybinds(
    user: &DocumentMut,
    defaults: &DocumentMut,
) -> (KeybindConfig, Vec<Entry>, Vec<ConfigIssue>) {
    let mut reader = Reader::new(ConfigFile::Keybinds, user, defaults);

    let preset = match reader.one_of("preset", &["vim", "classic"]).as_str() {
        "classic" => KeybindPreset::Classic,
        _ => KeybindPreset::Vim,
    };

    let keys = reader.string_map("keys", preset == KeybindPreset::Vim);
    let pedal = reader.string_map("pedal", true);
    let macro_hotkeys = reader.string_array("macros.hotkeys");

    let (entries, issues) = reader.finish();
    (
        KeybindConfig {
            preset,
            keys,
            pedal,
            macro_hotkeys,
        },
        entries,
        issues,
    )
}

fn read_tui(
    user: &DocumentMut,
    defaults: &DocumentMut,
) -> (TuiConfig, Vec<Entry>, Vec<ConfigIssue>) {
    let mut reader = Reader::new(ConfigFile::Tui, user, defaults);

    let config = TuiConfig {
        colours: ColourConfig {
            accent: reader.string("colours.accent"),
            panel: reader.string("colours.panel"),
            text_on_light: reader.string("colours.text_on_light"),
            text_on_dark: reader.string("colours.text_on_dark"),
        },
        layout: LayoutConfig {
            show_status: reader.boolean("layout.show_status"),
            show_which_key: reader.boolean("layout.show_which_key"),
            show_log: reader.boolean("layout.show_log"),
            log_height: reader.integer("layout.log_height", 3..=50),
            mouse: reader.boolean("layout.mouse"),
        },
    };

    let (entries, issues) = reader.finish();
    (config, entries, issues)
}

// ---------------------------------------------------------------------------
// TOML lookup
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Node<'a> {
    Table(&'a Table),
    Item(&'a Item),
    Value(&'a TomlValue),
}

impl<'a> Node<'a> {
    fn child(self, key: &str) -> Option<Self> {
        match self {
            Self::Table(table) => table.get(key).map(Self::Item),
            Self::Item(Item::Table(table)) => table.get(key).map(Self::Item),
            Self::Item(Item::Value(value)) => Self::Value(value).child(key),
            Self::Item(_) => None,
            Self::Value(TomlValue::InlineTable(table)) => table.get(key).map(Self::Value),
            Self::Value(_) => None,
        }
    }

    fn as_bool(self) -> Option<bool> {
        match self {
            Self::Item(Item::Value(value)) | Self::Value(value) => value.as_bool(),
            Self::Table(_) | Self::Item(_) => None,
        }
    }

    fn as_integer(self) -> Option<i64> {
        match self {
            Self::Item(Item::Value(value)) | Self::Value(value) => value.as_integer(),
            Self::Table(_) | Self::Item(_) => None,
        }
    }

    fn as_float(self) -> Option<f64> {
        match self {
            Self::Item(Item::Value(value)) | Self::Value(value) => value
                .as_float()
                .or_else(|| value.as_integer().map(|integer| integer as f64)),
            Self::Table(_) | Self::Item(_) => None,
        }
    }

    fn as_str(self) -> Option<&'a str> {
        match self {
            Self::Item(Item::Value(value)) | Self::Value(value) => value.as_str(),
            Self::Table(_) | Self::Item(_) => None,
        }
    }

    fn as_string_array(self) -> Option<Vec<String>> {
        let array = match self {
            Self::Item(Item::Value(value)) | Self::Value(value) => value.as_array(),
            Self::Table(_) | Self::Item(_) => None,
        }?;
        let mut values = Vec::with_capacity(array.len());
        for item in array {
            values.push(item.as_str()?.to_string());
        }
        Some(values)
    }

    fn is_table(self) -> bool {
        matches!(
            self,
            Self::Table(_)
                | Self::Item(Item::Table(_))
                | Self::Item(Item::Value(TomlValue::InlineTable(_)))
                | Self::Value(TomlValue::InlineTable(_))
        )
    }

    fn type_name(self) -> &'static str {
        match self {
            Self::Table(_) => "table",
            Self::Item(item) => item.type_name(),
            Self::Value(value) => value.type_name(),
        }
    }

    fn table_entries(self) -> Option<Vec<(String, Self)>> {
        let mut entries = Vec::new();
        match self {
            Self::Table(table) => {
                for (key, item) in table.iter() {
                    entries.push((key.to_string(), Self::Item(item)));
                }
            }
            Self::Item(Item::Table(table)) => {
                for (key, item) in table.iter() {
                    entries.push((key.to_string(), Self::Item(item)));
                }
            }
            Self::Item(Item::Value(TomlValue::InlineTable(table)))
            | Self::Value(TomlValue::InlineTable(table)) => {
                for (key, value) in table.iter() {
                    entries.push((key.to_string(), Self::Value(value)));
                }
            }
            _ => return None,
        }
        Some(entries)
    }
}

fn lookup<'a>(document: &'a DocumentMut, key: &str) -> Option<Node<'a>> {
    let mut node = Node::Table(document.as_table());
    for part in key.split('.') {
        node = node.child(part)?;
    }
    Some(node)
}

/// Flatten a document into dotted leaf paths. Empty tables are leaves too, so
/// a stray empty section is still reported.
fn flatten(table: &Table, prefix: &str, out: &mut Vec<String>) {
    for (key, item) in table.iter() {
        let path = join_key(prefix, key);
        match item {
            Item::Table(child) if !child.is_empty() => flatten(child, &path, out),
            Item::Value(TomlValue::InlineTable(child)) if !child.is_empty() => {
                for (child_key, value) in child.iter() {
                    flatten_value(&join_key(&path, child_key), value, out);
                }
            }
            Item::ArrayOfTables(_) => out.push(path),
            Item::Table(_) | Item::Value(_) => out.push(path),
            Item::None => {}
        }
    }
}

fn flatten_value(path: &str, value: &TomlValue, out: &mut Vec<String>) {
    match value {
        TomlValue::InlineTable(table) if !table.is_empty() => {
            for (key, child) in table.iter() {
                flatten_value(&join_key(path, key), child, out);
            }
        }
        _ => out.push(path.to_string()),
    }
}

fn join_key(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_string()
    } else {
        format!("{prefix}.{key}")
    }
}

// ---------------------------------------------------------------------------
// Reading a single file
// ---------------------------------------------------------------------------

struct Reader<'a> {
    file: ConfigFile,
    user: &'a DocumentMut,
    defaults: &'a DocumentMut,
    entries: Vec<Entry>,
    issues: Vec<ConfigIssue>,
    known: BTreeSet<String>,
}

impl<'a> Reader<'a> {
    fn new(file: ConfigFile, user: &'a DocumentMut, defaults: &'a DocumentMut) -> Self {
        let mut known = BTreeSet::new();
        if file == ConfigFile::Keybinds {
            // The dynamic tables may be present but empty; their names are
            // still known, while their entries are recorded as they are read.
            for key in ["keys", "pedal", "macros"] {
                known.insert(key.to_string());
            }
        }
        Self {
            file,
            user,
            defaults,
            entries: Vec::new(),
            issues: Vec::new(),
            known,
        }
    }

    /// User value first, then the shipped default. The source says which.
    fn find(&self, key: &str) -> Option<(Node<'a>, Source)> {
        if let Some(node) = lookup(self.user, key) {
            return Some((node, Source::File));
        }
        lookup(self.defaults, key).map(|node| (node, Source::Default))
    }

    fn default_bool(&mut self, key: &str) -> bool {
        match lookup(self.defaults, key).and_then(Node::as_bool) {
            Some(value) => value,
            None => {
                self.missing_default(key);
                false
            }
        }
    }

    fn default_integer(&mut self, key: &str) -> i64 {
        match lookup(self.defaults, key).and_then(Node::as_integer) {
            Some(value) => value,
            None => {
                self.missing_default(key);
                0
            }
        }
    }

    fn default_float(&mut self, key: &str) -> f64 {
        match lookup(self.defaults, key).and_then(Node::as_float) {
            Some(value) => value,
            None => {
                self.missing_default(key);
                0.0
            }
        }
    }

    fn default_string(&mut self, key: &str) -> String {
        match lookup(self.defaults, key).and_then(Node::as_str) {
            Some(value) => value.to_string(),
            None => {
                self.missing_default(key);
                String::new()
            }
        }
    }

    fn default_string_array(&mut self, key: &str) -> Vec<String> {
        match lookup(self.defaults, key).and_then(Node::as_string_array) {
            Some(value) => value,
            None => {
                self.missing_default(key);
                Vec::new()
            }
        }
    }

    fn missing_default(&mut self, key: &str) {
        self.issue(
            Severity::Error,
            key,
            "shipped default is missing".to_string(),
        );
    }

    fn record(&mut self, key: &str, value: ConfigValue, source: Source) {
        self.known.insert(key.to_string());
        self.entries.push(Entry {
            file: self.file,
            key: key.to_string(),
            value,
            source,
        });
    }

    fn revise(&mut self, key: &str, value: ConfigValue) {
        if let Some(entry) = self.entries.iter_mut().rev().find(|entry| entry.key == key) {
            entry.value = value;
        }
    }

    fn set_source(&mut self, key: &str, source: Source) {
        if let Some(entry) = self.entries.iter_mut().rev().find(|entry| entry.key == key) {
            entry.source = source;
        }
    }

    fn issue(&mut self, severity: Severity, key: &str, message: String) {
        self.issues.push(ConfigIssue {
            severity,
            file: self.file,
            key: key.to_string(),
            message,
        });
    }

    fn type_error(&mut self, key: &str, expected: &str, node: Node<'_>) {
        self.issue(
            Severity::Error,
            key,
            format!("expected {expected}, found {}", node.type_name()),
        );
    }

    fn boolean(&mut self, key: &str) -> bool {
        let Some((node, source)) = self.find(key) else {
            let value = self.default_bool(key);
            self.record(key, ConfigValue::Bool(value), Source::Default);
            return value;
        };
        if let Some(value) = node.as_bool() {
            self.record(key, ConfigValue::Bool(value), source);
            return value;
        }
        self.type_error(key, "a boolean", node);
        let value = self.default_bool(key);
        self.record(key, ConfigValue::Bool(value), Source::Default);
        value
    }

    fn integer(&mut self, key: &str, range: RangeInclusive<i64>) -> i64 {
        let Some((node, source)) = self.find(key) else {
            let value = self.default_integer(key);
            self.record(key, ConfigValue::Integer(value), Source::Default);
            return value;
        };
        let Some(value) = node.as_integer() else {
            self.type_error(key, "an integer", node);
            let value = self.default_integer(key);
            self.record(key, ConfigValue::Integer(value), Source::Default);
            return value;
        };
        if !range.contains(&value) {
            self.issue(
                Severity::Error,
                key,
                format!(
                    "must be between {} and {}, found {value}",
                    range.start(),
                    range.end()
                ),
            );
            let value = self.default_integer(key);
            self.record(key, ConfigValue::Integer(value), Source::Default);
            return value;
        }
        self.record(key, ConfigValue::Integer(value), source);
        value
    }

    fn float(&mut self, key: &str, range: RangeInclusive<f64>) -> f64 {
        let Some((node, source)) = self.find(key) else {
            let value = self.default_float(key);
            self.record(key, ConfigValue::Float(value), Source::Default);
            return value;
        };
        let Some(value) = node.as_float() else {
            self.type_error(key, "a number", node);
            let value = self.default_float(key);
            self.record(key, ConfigValue::Float(value), Source::Default);
            return value;
        };
        if !value.is_finite() || !range.contains(&value) {
            self.issue(
                Severity::Error,
                key,
                format!(
                    "must be between {} and {}, found {value}",
                    range.start(),
                    range.end()
                ),
            );
            let value = self.default_float(key);
            self.record(key, ConfigValue::Float(value), Source::Default);
            return value;
        }
        self.record(key, ConfigValue::Float(value), source);
        value
    }

    fn string(&mut self, key: &str) -> String {
        let Some((node, source)) = self.find(key) else {
            let value = self.default_string(key);
            self.record(key, ConfigValue::String(value.clone()), Source::Default);
            return value;
        };
        if let Some(value) = node.as_str() {
            self.record(key, ConfigValue::String(value.to_string()), source);
            return value.to_string();
        }
        self.type_error(key, "a string", node);
        let value = self.default_string(key);
        self.record(key, ConfigValue::String(value.clone()), Source::Default);
        value
    }

    fn one_of(&mut self, key: &str, allowed: &[&str]) -> String {
        let Some((node, source)) = self.find(key) else {
            let value = self.default_string(key);
            self.record(key, ConfigValue::String(value.clone()), Source::Default);
            return value;
        };
        let Some(value) = node.as_str() else {
            self.type_error(key, "a string", node);
            let value = self.default_string(key);
            self.record(key, ConfigValue::String(value.clone()), Source::Default);
            return value;
        };
        if !allowed.contains(&value) {
            self.issue(
                Severity::Error,
                key,
                format!("must be one of {}, found {value:?}", quoted_list(allowed)),
            );
            let value = self.default_string(key);
            self.record(key, ConfigValue::String(value.clone()), Source::Default);
            return value;
        }
        self.record(key, ConfigValue::String(value.to_string()), source);
        value.to_string()
    }

    fn string_array(&mut self, key: &str) -> Vec<String> {
        let Some((node, source)) = self.find(key) else {
            let value = self.default_string_array(key);
            self.record(
                key,
                ConfigValue::StringArray(value.clone()),
                Source::Default,
            );
            return value;
        };
        let Some(values) = node.as_string_array() else {
            self.type_error(key, "an array of strings", node);
            let value = self.default_string_array(key);
            self.record(
                key,
                ConfigValue::StringArray(value.clone()),
                Source::Default,
            );
            return value;
        };
        self.record(key, ConfigValue::StringArray(values.clone()), source);
        values
    }

    /// Read a table of `name = "value"` pairs. Shipped defaults are merged
    /// with user overrides when `include_defaults` is set; a user entry is
    /// labelled `[file]` and an inherited one `[default]`.
    fn string_map(&mut self, table_key: &str, include_defaults: bool) -> BTreeMap<String, String> {
        let mut values = BTreeMap::new();
        let mut user_values = BTreeMap::new();

        if let Some(node) = lookup(self.user, table_key) {
            match node.table_entries() {
                Some(entries) => {
                    for (name, entry) in entries {
                        let key = format!("{table_key}.{name}");
                        if let Some(value) = entry.as_str() {
                            user_values.insert(name, value.to_string());
                        } else {
                            self.type_error(&key, "a string", entry);
                        }
                    }
                }
                None => self.type_error(table_key, "a table", node),
            }
        }

        if include_defaults {
            if let Some(node) = lookup(self.defaults, table_key) {
                if let Some(entries) = node.table_entries() {
                    for (name, entry) in entries {
                        if user_values.contains_key(&name) {
                            continue;
                        }
                        let key = format!("{table_key}.{name}");
                        if let Some(value) = entry.as_str() {
                            values.insert(name, value.to_string());
                            self.record(
                                &key,
                                ConfigValue::String(value.to_string()),
                                Source::Default,
                            );
                        }
                    }
                }
            }
        }

        for (name, value) in user_values {
            let key = format!("{table_key}.{name}");
            self.record(&key, ConfigValue::String(value.clone()), Source::File);
            values.insert(name, value);
        }

        values
    }

    fn finish(mut self) -> (Vec<Entry>, Vec<ConfigIssue>) {
        let mut issues = std::mem::take(&mut self.issues);
        let mut parents = BTreeSet::new();

        for key in &self.known {
            let parts: Vec<&str> = key.split('.').collect();
            for end in 1..parts.len() {
                parents.insert(parts[..end].join("."));
            }
        }

        // A known section that the user replaced with a scalar is a type error.
        for parent in &parents {
            if let Some(node) = lookup(self.user, parent) {
                if !node.is_table() {
                    issues.push(ConfigIssue {
                        severity: Severity::Error,
                        file: self.file,
                        key: parent.clone(),
                        message: format!("expected a table, found {}", node.type_name()),
                    });
                }
            }
        }

        let mut leaves = Vec::new();
        flatten(self.user.as_table(), "", &mut leaves);

        for path in leaves {
            if self.known.contains(&path) || self.is_known_section(&path) {
                continue;
            }
            issues.push(ConfigIssue {
                severity: Severity::Warning,
                file: self.file,
                key: path,
                message: "unknown key (ignored)".to_string(),
            });
        }

        (self.entries, issues)
    }

    fn is_known_section(&self, path: &str) -> bool {
        let prefix = format!("{path}.");
        self.known.iter().any(|key| key.starts_with(&prefix))
    }
}

fn quoted_list(values: &[&str]) -> String {
    let quoted: Vec<String> = values.iter().map(|value| format!("{value:?}")).collect();
    quoted.join(", ")
}

// ---------------------------------------------------------------------------
// Writing missing defaults
// ---------------------------------------------------------------------------

fn merge_missing(destination: &mut Table, defaults: &Table) -> usize {
    let mut added = 0;

    for (key, default_item) in defaults.iter() {
        match destination.get_mut(key) {
            None => {
                destination.insert(key, default_item.clone());
                added += count_leaves(default_item);
            }
            Some(existing) => {
                if let (Some(existing_table), Some(default_table)) =
                    (existing.as_table_mut(), default_item.as_table())
                {
                    added += merge_missing(existing_table, default_table);
                }
            }
        }
    }

    added
}

fn count_leaves(item: &Item) -> usize {
    match item {
        Item::Table(table) => table.iter().map(|(_, item)| count_leaves(item)).sum(),
        Item::ArrayOfTables(array) => array.len().max(1),
        Item::Value(_) => 1,
        Item::None => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(directory: &Path) -> ConfigPaths {
        ConfigPaths::new(directory.join("config"), directory.join("data"))
    }

    #[test]
    fn every_shipped_template_parses_and_has_no_unknown_keys() {
        for file in ConfigFile::ALL {
            let document = template_document(file).expect("template parses");
            assert!(
                !document.as_table().is_empty(),
                "{} should not be empty",
                file.name()
            );
        }
    }

    #[test]
    fn defaults_match_the_reference_fallback_chain() {
        let directory = tempfile::TempDir::new().expect("temp dir");
        let paths = paths(directory.path());
        let loaded = Config::load(&paths).expect("load defaults");
        let behaviour = loaded.config.behaviour;

        assert_eq!(behaviour.general.notification_millis, 5000);
        assert_eq!(behaviour.general.search_engine, "https://duckduckgo.com");
        assert_eq!(behaviour.playback.jump_seconds, 4.0);
        assert_eq!(behaviour.playback.long_jump_seconds, 10.0);
        assert_eq!(behaviour.playback.pause_jump_seconds, 2.0);
        assert_eq!(behaviour.playback.volume, 100);
        assert_eq!(behaviour.playback.volume_step, 20);
        assert_eq!(behaviour.playback.rate_step, 0.10);
        assert_eq!(behaviour.playback.instant_loop_seconds, 10.0);
        assert_eq!(behaviour.playback.instant_loop_speed, 1.0);
        assert_eq!(behaviour.playback.instant_speed, 0.75);
        assert_eq!(behaviour.playback.fast_forward_speed, 10.0);
        assert!(!behaviour.playback.pause_on_last_frame);
        assert!(behaviour.playback.stay_on_top);
        assert_eq!(
            behaviour.playback.default_open_dir,
            paths.home_dir.display().to_string()
        );
        assert_eq!(behaviour.playback.autosave_format, ".odt");
        assert_eq!(behaviour.playback.max_recent, 50);
        assert_eq!(behaviour.timestamps.auto_interval_seconds, 60);
        assert_eq!(behaviour.timestamps.precision, 1);
        assert_eq!(behaviour.timestamps.time_display, TimeDisplay::Hours);
        assert!(!behaviour.timestamps.extended_bookmark);
        assert_eq!(behaviour.silence.min_duration_seconds, 5);
        assert_eq!(behaviour.silence.db_modifier, -3);
        assert_eq!(behaviour.silence.reduce_max_seconds, 0.5);
        assert_eq!(behaviour.eq.preset, "Default");
        assert!(!behaviour.eq.enabled);
        assert!(!behaviour.eq.high_pass.enabled);
        assert_eq!(behaviour.eq.high_pass.cutoff_hz, 36.11);
        assert_eq!(behaviour.eq.high_pass.stages, 1);
        assert!(!behaviour.eq.low_pass.enabled);
        assert_eq!(behaviour.eq.low_pass.cutoff_hz, 8000.0);
        assert!(!behaviour.eq.notch.enabled);
        assert_eq!(behaviour.eq.notch.center_hz, 3000.0);
        assert_eq!(behaviour.eq.notch.bandwidth_hz, 295.83);
        assert_eq!(behaviour.protocol.port, 5005);
        assert_eq!(behaviour.protocol.server, "localhost");
        assert_eq!(behaviour.pedal.device, "/dev/input/eventx");
        assert!(!behaviour.pedal.lock_device);
        assert_eq!(behaviour.pedal.key_1, "BTN_0");
        assert_eq!(behaviour.pedal.key_4, "BTN_3");
        assert_eq!(behaviour.pedal.classic, PedalClassic::Off);
        assert_eq!(behaviour.logging.debug_level, 0);
        assert!(!behaviour.monitoring.enabled);
        assert_eq!(behaviour.monitoring.track_keys, ["None", "None", "None"]);
        assert!(behaviour.libreoffice.templates.is_empty());

        assert_eq!(loaded.config.keybinds.preset, KeybindPreset::Vim);
        assert_eq!(
            loaded
                .config
                .keybinds
                .pedal
                .get("BTN_1")
                .map(String::as_str),
            Some("play-pause")
        );
        assert_eq!(
            loaded.config.keybinds.macro_hotkeys,
            ["None", "None", "None"]
        );

        assert_eq!(loaded.config.tui.colours.accent, "yellow");
        assert_eq!(loaded.config.tui.colours.panel, "goldenrod");
        assert_eq!(loaded.config.tui.layout.log_height, 8);
        assert!(loaded.config.tui.layout.mouse);
        assert!(loaded.report.is_clean(), "{:?}", loaded.report.issues);
    }

    #[test]
    fn unknown_keys_are_preserved_when_missing_defaults_are_added() {
        let directory = tempfile::TempDir::new().expect("temp dir");
        let paths = paths(directory.path());
        std::fs::create_dir_all(&paths.config_dir).expect("config dir");
        std::fs::write(
            &paths.config_file,
            "# comment\n[playback]\njump_seconds = 7.0\nextra = \"kept\"\n",
        )
        .expect("write config");
        std::fs::write(
            &paths.keybind_file,
            "[keys]\nowner = \"custom-action\"\nunknown = \"kept\"\n",
        )
        .expect("write keybind");
        std::fs::write(&paths.tui_file, "[layout]\nextra = 1\n").expect("write tui");

        Config::initialise(&paths).expect("initialise");

        let text = std::fs::read_to_string(&paths.config_file).expect("read config");
        assert!(text.contains("# comment"));
        assert!(text.contains("jump_seconds = 7.0"));
        assert!(text.contains("extra = \"kept\""));
        assert!(text.contains("long_jump_seconds = 10.0"));

        let keybind = std::fs::read_to_string(&paths.keybind_file).expect("read keybind");
        assert!(keybind.contains("owner = \"custom-action\""));
        assert!(keybind.contains("unknown = \"kept\""));
        assert!(keybind.contains("space = \"play-pause\""));

        let tui = std::fs::read_to_string(&paths.tui_file).expect("read tui");
        assert!(tui.contains("extra = 1"));
        assert!(tui.contains("accent = \"yellow\""));
    }

    #[test]
    fn equaliser_settings_are_read_from_the_behaviour_file() {
        let directory = tempfile::TempDir::new().expect("temp dir");
        let paths = paths(directory.path());
        std::fs::create_dir_all(&paths.config_dir).expect("config dir");
        std::fs::write(
            &paths.config_file,
            "[eq]\npreset = \"Bass\"\nenabled = true\n\n[eq.high_pass]\nenabled = true\ncutoff_hz = 120.0\nstages = 2\n\n[eq.notch]\nenabled = true\ncenter_hz = 50.0\nbandwidth_hz = 10.0\nstages = 1\n",
        )
        .expect("write config");

        let loaded = Config::load(&paths).expect("load config");
        let eq = loaded.config.behaviour.eq;
        assert_eq!(eq.preset, "Bass");
        assert!(eq.enabled);
        assert!(eq.high_pass.enabled);
        assert_eq!(eq.high_pass.cutoff_hz, 120.0);
        assert_eq!(eq.high_pass.stages, 2);
        assert!(eq.notch.enabled);
        assert_eq!(eq.notch.center_hz, 50.0);
        assert_eq!(eq.notch.bandwidth_hz, 10.0);
        assert!(loaded.report.is_clean(), "{:?}", loaded.report.issues);
    }

    #[test]
    fn classic_preset_does_not_inherit_vim_bindings() {
        let directory = tempfile::TempDir::new().expect("temp dir");
        let paths = paths(directory.path());
        std::fs::create_dir_all(&paths.config_dir).expect("config dir");
        std::fs::write(
            &paths.keybind_file,
            "preset = \"classic\"\n\n[keys]\nx = \"custom-action\"\n",
        )
        .expect("write keybind");

        let loaded = Config::load(&paths).expect("load keybind");

        assert_eq!(loaded.config.keybinds.preset, KeybindPreset::Classic);
        assert_eq!(
            loaded.config.keybinds.keys.get("x").map(String::as_str),
            Some("custom-action")
        );
        assert!(
            !loaded.config.keybinds.keys.contains_key("space"),
            "the vim default must not leak into the classic preset"
        );
        assert!(loaded.report.is_clean(), "{:?}", loaded.report.issues);
    }
}
