//! The 15-band equaliser, its presets and the optional filters.
//!
//! The reference used the LADSPA `mbeq` equaliser and the LADSPA IIR
//! high-pass, low-pass and notch filters through GStreamer. Stenora builds the
//! same shape as one mpv `af` chain backed by ffmpeg's `lavfi` filters.
//!
//! The band frequencies, the −70 dB to +30 dB range and the filter defaults
//! are the reference's. The signal processing is not: `mbeq` uses its own
//! biquad coefficients and the IIR filters use a different topology from
//! ffmpeg's, so the output is functionally similar but **not sample-identical**
//! to the previous equaliser. `docs/notes/equaliser.md` records the
//! differences.
//!
//! The shipped `.pre` presets are converted into [`crate::eq`]'s preset table
//! (`assets/eq/presets.toml`). A user may add a preset as one TOML file (or a
//! legacy `*.pre` file) in `<data dir>/eq/`; a missing preset resolves to
//! `Default` and reports a notice instead of failing.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use toml_edit::{DocumentMut, Item};

use crate::config::{EqConfig, EqNotchConfig, EqPassConfig};

/// The reference's 15 `mbeq` centre frequencies, lowest first.
pub const BANDS: [f64; 15] = [
    50.0, 100.0, 156.0, 220.0, 311.0, 440.0, 622.0, 880.0, 1250.0, 1750.0, 2500.0, 3500.0, 5000.0,
    10_000.0, 20_000.0,
];

/// The reference sliders' gain range, in decibels.
pub const MIN_GAIN_DB: f64 = -70.0;
/// The reference sliders' gain range, in decibels.
pub const MAX_GAIN_DB: f64 = 30.0;

/// The preset used when a file has no setting of its own, and the fallback
/// for a missing preset name.
pub const DEFAULT_PRESET: &str = "Default";

/// The shipped presets, converted from the distribution's `stenoraequaliser/*.pre`.
const SHIPPED_PRESETS: &str = include_str!("../assets/eq/presets.toml");

/// One named set of 15 band gains.
#[derive(Debug, Clone, PartialEq)]
pub struct Preset {
    pub name: String,
    pub gains: [f64; 15],
}

impl Preset {
    /// A flat preset, used when even the shipped `Default` is unavailable.
    pub fn flat(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            gains: [0.0; 15],
        }
    }
}

/// A preset that could not be read. It is reported and skipped rather than
/// aborting the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresetIssue {
    /// The offending file, when the problem came from a user preset.
    pub path: Option<PathBuf>,
    pub message: String,
}

impl PresetIssue {
    fn new(path: impl Into<Option<PathBuf>>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for PresetIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.path {
            Some(path) => write!(f, "{}: {}", path.display(), self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for PresetIssue {}

/// The presets available to a session: the shipped table plus user files.
#[derive(Debug, Clone, PartialEq)]
pub struct PresetLibrary {
    presets: BTreeMap<String, Preset>,
}

impl Default for PresetLibrary {
    fn default() -> Self {
        Self::shipped()
    }
}

impl PresetLibrary {
    /// The converted presets that ship with Stenora.
    ///
    /// A built-in flat `Default` is inserted first, so a damaged or
    /// incomplete shipped table still degrades to a usable preset.
    pub fn shipped() -> Self {
        let mut presets = BTreeMap::new();
        presets.insert(DEFAULT_PRESET.to_string(), Preset::flat(DEFAULT_PRESET));
        for preset in parse_shipped() {
            presets.insert(preset.name.clone(), preset);
        }
        Self { presets }
    }

    /// Read user presets from `directory`.
    ///
    /// Both the new one-preset TOML form and the legacy comma-separated
    /// `*.pre` form are accepted. Unreadable or malformed files become
    /// [`PresetIssue`]s; they never stop the session. A missing directory is
    /// simply no user presets.
    pub fn with_user_directory(directory: &Path) -> (Self, Vec<PresetIssue>) {
        let mut library = Self::shipped();
        let mut issues = Vec::new();

        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return (library, issues);
            }
            Err(error) => {
                issues.push(PresetIssue::new(
                    Some(directory.to_path_buf()),
                    format!("cannot read the preset directory: {error}"),
                ));
                return (library, issues);
            }
        };

        let mut paths: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| path.is_file())
            .collect();
        paths.sort();

        for path in paths {
            match read_preset(&path) {
                Ok(preset) => {
                    library.presets.insert(preset.name.clone(), preset);
                }
                Err(ReadPreset::Skipped) => {}
                Err(ReadPreset::Invalid(message)) => {
                    issues.push(PresetIssue::new(Some(path), message));
                }
            }
        }

        (library, issues)
    }

    /// Every preset name in display order.
    pub fn names(&self) -> Vec<String> {
        self.presets.keys().cloned().collect()
    }

    /// One preset by exact name.
    pub fn get(&self, name: &str) -> Option<&Preset> {
        self.presets.get(name)
    }

    /// The fallback preset. `Default` is always present.
    pub fn default_preset(&self) -> &Preset {
        self.presets
            .get(DEFAULT_PRESET)
            .or_else(|| self.presets.values().next())
            .expect("a preset library always contains the built-in Default")
    }

    /// Resolve a requested name, falling back to [`DEFAULT_PRESET`].
    ///
    /// The boolean is true when the requested preset was missing, so the
    /// caller can report the degradation rather than silently changing sound.
    pub fn resolve(&self, name: &str) -> (&Preset, bool) {
        let name = name.trim();
        if name.is_empty() {
            return (self.default_preset(), false);
        }
        match self.presets.get(name) {
            Some(preset) => (preset, false),
            None => (self.default_preset(), true),
        }
    }

    /// Add or replace a preset. Used by tests and by callers that build a
    /// library in memory.
    pub fn insert(&mut self, preset: Preset) {
        self.presets.insert(preset.name.clone(), preset);
    }
}

/// One of the three independently-toggleable filters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EqFilter {
    HighPass,
    LowPass,
    Notch,
}

impl EqFilter {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HighPass => "high-pass",
            Self::LowPass => "low-pass",
            Self::Notch => "notch",
        }
    }
}

impl fmt::Display for EqFilter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A second-order high-pass or low-pass filter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PassFilter {
    pub enabled: bool,
    pub cutoff_hz: f64,
    pub stages: u8,
}

/// The hum-removal notch filter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NotchFilter {
    pub enabled: bool,
    pub center_hz: f64,
    pub bandwidth_hz: f64,
    pub stages: u8,
}

impl Default for PassFilter {
    fn default() -> Self {
        Self {
            enabled: false,
            cutoff_hz: 440.0,
            stages: 1,
        }
    }
}

impl Default for NotchFilter {
    fn default() -> Self {
        Self {
            enabled: false,
            center_hz: 3000.0,
            bandwidth_hz: 295.83,
            stages: 1,
        }
    }
}

/// The complete live equaliser state.
#[derive(Debug, Clone, PartialEq)]
pub struct EqualizerSettings {
    /// The preset the gains came from, or the last requested preset after a
    /// fallback. This is what the status line shows and what is stored in
    /// `Stenora.Eq_setting`.
    pub preset: String,
    pub gains: [f64; 15],
    /// Whether the 15 bands are in the chain. The filters are independent.
    pub enabled: bool,
    pub high_pass: PassFilter,
    pub low_pass: PassFilter,
    pub notch: NotchFilter,
}

impl Default for EqualizerSettings {
    fn default() -> Self {
        Self {
            preset: DEFAULT_PRESET.to_string(),
            gains: [0.0; 15],
            enabled: false,
            high_pass: PassFilter::default(),
            low_pass: PassFilter::default(),
            notch: NotchFilter::default(),
        }
    }
}

impl EqualizerSettings {
    /// Build the settings for one file.
    ///
    /// `override_name` is the job's `Eq_setting`; an empty string means the
    /// configured default. When `override_name` is missing, the returned
    /// notice explains the fallback to `Default`.
    pub fn from_config(
        config: &EqConfig,
        override_name: &str,
        library: &PresetLibrary,
    ) -> (Self, Option<String>) {
        let requested = if override_name.trim().is_empty() {
            config.preset.as_str()
        } else {
            override_name
        };
        let (preset, missing) = library.resolve(requested);
        let notice = missing.then(|| missing_notice(requested, &preset.name));

        let settings = Self {
            preset: preset.name.clone(),
            gains: preset.gains,
            enabled: config.enabled,
            high_pass: pass_from_config(config.high_pass),
            low_pass: pass_from_config(config.low_pass),
            notch: notch_from_config(config.notch),
        };
        (settings, notice)
    }

    /// Select a preset by name, keeping the current filter settings.
    ///
    /// Returns the fallback notice when the name is missing.
    pub fn select_preset(&mut self, name: &str, library: &PresetLibrary) -> Option<String> {
        let (preset, missing) = library.resolve(name);
        self.preset = preset.name.clone();
        self.gains = preset.gains;
        missing.then(|| missing_notice(name, &preset.name))
    }

    /// Decode the value stored in `Stenora.Eq_setting`.
    ///
    /// The reference stored a plain preset name. Stenora keeps that form when
    /// the live settings still match the preset and configuration, and appends
    /// the changed fields after `|` otherwise:
    ///
    /// ```text
    /// Default
    /// Default|gains=-16,-16,6.5,...|enabled=1|hpf=1|lpf=0|notch=0
    /// ```
    ///
    /// An old plain name therefore keeps working, and a live adjustment
    /// survives a restart.
    pub fn from_setting(
        config: &EqConfig,
        stored: &str,
        library: &PresetLibrary,
    ) -> (Self, Option<String>) {
        let mut segments = stored.split('|');
        let name = segments.next().unwrap_or_default();
        let (mut settings, notice) = Self::from_config(config, name, library);
        let missing = notice.is_some();

        // A missing preset degrades to Default. The stored band gains cannot
        // resurrect it, but the user's enabled/filter choices are still
        // meaningful and are restored.
        for segment in segments {
            let Some((key, value)) = segment.split_once('=') else {
                continue;
            };
            match key.trim() {
                "gains" if !missing => {
                    if let Some(gains) = decode_gains(value) {
                        settings.gains = gains;
                    }
                }
                "enabled" => settings.enabled = value.trim() == "1",
                "hpf" => settings.high_pass.enabled = value.trim() == "1",
                "lpf" => settings.low_pass.enabled = value.trim() == "1",
                "notch" => settings.notch.enabled = value.trim() == "1",
                _ => {}
            }
        }

        (settings, notice)
    }

    /// Encode the live settings for `Stenora.Eq_setting`.
    ///
    /// The plain preset name is kept when nothing has been changed, so a row
    /// written by Stenora is still readable as a preset name.
    pub fn encode_setting(&self, config: &EqConfig, library: &PresetLibrary) -> String {
        let (base, _) = Self::from_config(config, &self.preset, library);
        if self.gains == base.gains
            && self.enabled == base.enabled
            && self.high_pass.enabled == base.high_pass.enabled
            && self.low_pass.enabled == base.low_pass.enabled
            && self.notch.enabled == base.notch.enabled
        {
            return self.preset.clone();
        }

        let gains = self
            .gains
            .iter()
            .map(|gain| number(*gain))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{}|gains={}|enabled={}|hpf={}|lpf={}|notch={}",
            self.preset,
            gains,
            flag(self.enabled),
            flag(self.high_pass.enabled),
            flag(self.low_pass.enabled),
            flag(self.notch.enabled),
        )
    }

    /// Whether the live state differs from the preset and configuration.
    pub fn is_modified(&self, config: &EqConfig, library: &PresetLibrary) -> bool {
        let (base, _) = Self::from_config(config, &self.preset, library);
        self.gains != base.gains
            || self.enabled != base.enabled
            || self.high_pass.enabled != base.high_pass.enabled
            || self.low_pass.enabled != base.low_pass.enabled
            || self.notch.enabled != base.notch.enabled
    }

    /// Set one band's gain. `band` is 1-based, matching the command line.
    pub fn set_gain(&mut self, band: usize, gain: f64) -> Result<(), EqError> {
        let index = self.validate_band(band)?;
        self.gains[index] = validate_gain(gain)?;
        Ok(())
    }

    /// Add to one band's gain, clamping to the documented range.
    pub fn adjust_gain(&mut self, band: usize, delta: f64) -> Result<(), EqError> {
        let index = self.validate_band(band)?;
        if !delta.is_finite() {
            return Err(EqError::GainOutOfRange { gain: delta });
        }
        self.gains[index] = (self.gains[index] + delta).clamp(MIN_GAIN_DB, MAX_GAIN_DB);
        Ok(())
    }

    /// Turn one filter on or off.
    pub fn set_filter(&mut self, filter: EqFilter, enabled: bool) {
        match filter {
            EqFilter::HighPass => self.high_pass.enabled = enabled,
            EqFilter::LowPass => self.low_pass.enabled = enabled,
            EqFilter::Notch => self.notch.enabled = enabled,
        }
    }

    /// Flip one filter.
    pub fn toggle_filter(&mut self, filter: EqFilter) {
        let enabled = !self.filter_enabled(filter);
        self.set_filter(filter, enabled);
    }

    pub fn filter_enabled(&self, filter: EqFilter) -> bool {
        match filter {
            EqFilter::HighPass => self.high_pass.enabled,
            EqFilter::LowPass => self.low_pass.enabled,
            EqFilter::Notch => self.notch.enabled,
        }
    }

    /// The mpv `af` value for this state, or `None` when it is neutral.
    ///
    /// The order follows the reference pipeline: low-pass, high-pass, notch,
    /// then the 15-band equaliser.
    pub fn filter_chain(&self) -> Option<String> {
        let mut filters = Vec::new();

        push_pass(&mut filters, "lowpass", self.low_pass);
        push_pass(&mut filters, "highpass", self.high_pass);
        push_notch(&mut filters, self.notch);

        if self.enabled {
            for (frequency, gain) in BANDS.iter().zip(self.gains.iter()) {
                if gain.abs() < 0.005 {
                    continue;
                }
                filters.push(format!(
                    "equalizer=f={}:width_type=o:width=1:g={}",
                    number(*frequency),
                    number(*gain)
                ));
            }
        }

        if filters.is_empty() {
            None
        } else {
            Some(format!("lavfi=[{}]", filters.join(",")))
        }
    }

    fn validate_band(&self, band: usize) -> Result<usize, EqError> {
        let index = band
            .checked_sub(1)
            .filter(|index| *index < self.gains.len())
            .ok_or(EqError::BandOutOfRange { band })?;
        Ok(index)
    }
}

fn pass_from_config(config: EqPassConfig) -> PassFilter {
    PassFilter {
        enabled: config.enabled,
        cutoff_hz: config.cutoff_hz,
        stages: config.stages.clamp(1, 10) as u8,
    }
}

fn notch_from_config(config: EqNotchConfig) -> NotchFilter {
    NotchFilter {
        enabled: config.enabled,
        center_hz: config.center_hz,
        bandwidth_hz: config.bandwidth_hz,
        stages: config.stages.clamp(1, 10) as u8,
    }
}

fn push_pass(filters: &mut Vec<String>, name: &str, filter: PassFilter) {
    if !filter.enabled {
        return;
    }
    for _ in 0..filter.stages.max(1) {
        filters.push(format!("{name}=f={}", number(filter.cutoff_hz)));
    }
}

fn push_notch(filters: &mut Vec<String>, filter: NotchFilter) {
    if !filter.enabled {
        return;
    }
    for _ in 0..filter.stages.max(1) {
        filters.push(format!(
            "bandreject=f={}:width_type=h:width={}",
            number(filter.center_hz),
            number(filter.bandwidth_hz)
        ));
    }
}

/// Format a number without a needless trailing `.0`, so chains are stable and
/// easy to read in logs.
fn number(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    let text = format!("{value}");
    text.strip_suffix(".0").unwrap_or(&text).to_string()
}

fn flag(value: bool) -> &'static str {
    if value {
        "1"
    } else {
        "0"
    }
}

fn missing_notice(requested: &str, resolved: &str) -> String {
    format!("equaliser preset {requested:?} is missing; using {resolved}")
}

/// Render the active equaliser for a status line.
///
/// One function keeps the foreground session and the TUI spelling the same:
/// `eq Bass`, `eq Bass *` after a manual band change, `eq Bass (off)` when the
/// bands are disabled, plus `/hpf`, `/lpf` and `/notch` for active filters.
pub fn status_label(
    preset: &str,
    enabled: bool,
    modified: bool,
    high_pass: bool,
    low_pass: bool,
    notch: bool,
) -> String {
    let mut text = if enabled {
        format!("eq {preset}")
    } else {
        format!("eq {preset} (off)")
    };
    if modified {
        text.push_str(" *");
    }
    for (name, on) in [("hpf", high_pass), ("lpf", low_pass), ("notch", notch)] {
        if on {
            text.push('/');
            text.push_str(name);
        }
    }
    text
}

fn validate_gain(gain: f64) -> Result<f64, EqError> {
    if gain.is_finite() && (MIN_GAIN_DB..=MAX_GAIN_DB).contains(&gain) {
        Ok(gain)
    } else {
        Err(EqError::GainOutOfRange { gain })
    }
}

fn decode_gains(value: &str) -> Option<[f64; 15]> {
    let mut gains = Vec::with_capacity(15);
    for part in value.split(',') {
        let gain = part.trim().parse::<f64>().ok()?;
        gains.push(validate_gain(gain).ok()?);
    }
    gains.try_into().ok()
}

/// A band or gain the command line cannot apply.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EqError {
    BandOutOfRange { band: usize },
    GainOutOfRange { gain: f64 },
}

impl fmt::Display for EqError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BandOutOfRange { band } => {
                write!(f, "equaliser band must be between 1 and 15, found {band}")
            }
            Self::GainOutOfRange { gain } => write!(
                f,
                "equaliser gain must be between {MIN_GAIN_DB} and {MAX_GAIN_DB} dB, found {gain}"
            ),
        }
    }
}

impl std::error::Error for EqError {}

impl From<EqError> for crate::engine::EngineError {
    fn from(error: EqError) -> Self {
        crate::engine::EngineError::Equalizer(error)
    }
}

enum ReadPreset {
    Skipped,
    Invalid(String),
}

fn read_preset(path: &Path) -> Result<Preset, ReadPreset> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default()
        .to_string();
    match extension.as_str() {
        "toml" => {
            let text = fs::read_to_string(path)
                .map_err(|error| ReadPreset::Invalid(format!("cannot read the preset: {error}")))?;
            parse_toml_preset(&text, &stem)
        }
        "pre" => {
            let text = fs::read_to_string(path)
                .map_err(|error| ReadPreset::Invalid(format!("cannot read the preset: {error}")))?;
            let gains = parse_legacy_gains(&text).map_err(|message| {
                ReadPreset::Invalid(format!("invalid .pre preset: {message}"))
            })?;
            Ok(Preset { name: stem, gains })
        }
        _ => Err(ReadPreset::Skipped),
    }
}

fn parse_toml_preset(text: &str, stem: &str) -> Result<Preset, ReadPreset> {
    let document = text
        .parse::<DocumentMut>()
        .map_err(|error| ReadPreset::Invalid(format!("invalid TOML: {error}")))?;

    // Both a single top-level preset and a file using the shipped `[[preset]]`
    // array are accepted, so a preset copied from the shipped table works.
    let table = document
        .get("preset")
        .and_then(Item::as_array_of_tables)
        .and_then(|tables| tables.get(0))
        .or_else(|| {
            document
                .as_table()
                .get("gains")
                .map(|_| document.as_table())
        });

    let Some(table) = table else {
        return Err(ReadPreset::Invalid(
            "expected a `gains` array or a `[[preset]]` table".to_string(),
        ));
    };
    let name = table
        .get("name")
        .and_then(Item::as_str)
        .unwrap_or(stem)
        .trim()
        .to_string();
    if name.is_empty() {
        return Err(ReadPreset::Invalid(
            "the preset has no name and its file name is empty".to_string(),
        ));
    }
    let gains = table
        .get("gains")
        .and_then(Item::as_array)
        .ok_or_else(|| ReadPreset::Invalid("expected a `gains` array".to_string()))?;
    let gains = parse_gains(gains.iter().map(|value| {
        value
            .as_float()
            .or_else(|| value.as_integer().map(|integer| integer as f64))
    }))?;
    Ok(Preset { name, gains })
}

fn parse_legacy_gains(text: &str) -> Result<[f64; 15], String> {
    parse_gains(
        text.trim()
            .split(',')
            .map(|value| value.trim().parse::<f64>().ok()),
    )
    .map_err(|error| match error {
        ReadPreset::Invalid(message) => message,
        ReadPreset::Skipped => "preset was skipped".to_string(),
    })
}

fn parse_gains(values: impl Iterator<Item = Option<f64>>) -> Result<[f64; 15], ReadPreset> {
    let mut gains: Vec<f64> = Vec::with_capacity(15);
    for value in values {
        let value =
            value.ok_or_else(|| ReadPreset::Invalid("every gain must be a number".to_string()))?;
        let value = validate_gain(value).map_err(|error| ReadPreset::Invalid(error.to_string()))?;
        gains.push(value);
    }
    let gains: [f64; 15] = gains.try_into().map_err(|gains: Vec<f64>| {
        ReadPreset::Invalid(format!("expected 15 gains, found {}", gains.len()))
    })?;
    Ok(gains)
}

fn parse_shipped() -> Vec<Preset> {
    let document: DocumentMut = SHIPPED_PRESETS
        .parse()
        .expect("the shipped equaliser preset table is valid TOML");
    let tables = document
        .get("preset")
        .and_then(Item::as_array_of_tables)
        .expect("the shipped equaliser preset table has [[preset]] entries");
    tables
        .iter()
        .map(|table| {
            let name = table
                .get("name")
                .and_then(Item::as_str)
                .expect("every shipped preset has a name")
                .to_string();
            let gains = table
                .get("gains")
                .and_then(Item::as_array)
                .expect("every shipped preset has gains");
            let gains = parse_gains(gains.iter().map(|value| {
                value
                    .as_float()
                    .or_else(|| value.as_integer().map(|integer| integer as f64))
            }))
            .unwrap_or_else(|_| panic!("shipped preset {name} is invalid"));
            Preset { name, gains }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> EqConfig {
        EqConfig {
            preset: DEFAULT_PRESET.to_string(),
            enabled: true,
            high_pass: EqPassConfig {
                enabled: false,
                cutoff_hz: 36.11,
                stages: 1,
            },
            low_pass: EqPassConfig {
                enabled: false,
                cutoff_hz: 8000.0,
                stages: 1,
            },
            notch: EqNotchConfig {
                enabled: false,
                center_hz: 3000.0,
                bandwidth_hz: 295.83,
                stages: 1,
            },
        }
    }

    #[test]
    fn every_shipped_pre_preset_is_converted_and_loads_by_name() {
        let library = PresetLibrary::shipped();
        assert_eq!(library.names().len(), 23, "{:?}", library.names());

        let bass = library.get("Bass").expect("Bass preset");
        assert_eq!(
            bass.gains,
            [
                -16.0, -16.0, 6.5, 6.5, 6.0, 5.5, 4.5, 1.0, 1.0, 1.0, -8.0, -10.0, -16.0, -16.0,
                -20.39
            ]
        );
        let default = library.get(DEFAULT_PRESET).expect("Default preset");
        assert_eq!(default.gains, [0.0; 15]);
    }

    #[test]
    fn a_missing_preset_degrades_to_default_with_a_notice() {
        let library = PresetLibrary::shipped();
        let (settings, notice) =
            EqualizerSettings::from_config(&config(), "Does_Not_Exist", &library);

        assert_eq!(settings.preset, DEFAULT_PRESET);
        assert_eq!(settings.gains, [0.0; 15]);
        let notice = notice.expect("a fallback is reported");
        assert!(notice.contains("Does_Not_Exist"), "{notice}");
        assert!(notice.contains(DEFAULT_PRESET), "{notice}");
    }

    #[test]
    fn a_job_preset_overrides_the_configured_default() {
        let library = PresetLibrary::shipped();
        let mut config = config();
        config.preset = "Default".to_string();

        let (settings, notice) = EqualizerSettings::from_config(&config, "Telephone", &library);
        assert!(notice.is_none(), "{notice:?}");
        assert_eq!(settings.preset, "Telephone");
        assert_eq!(settings.gains[0], -70.0);

        let (settings, notice) = EqualizerSettings::from_config(&config, "", &library);
        assert!(notice.is_none(), "{notice:?}");
        assert_eq!(settings.preset, "Default");
        assert_eq!(settings.gains, [0.0; 15]);
    }

    #[test]
    fn band_gains_accept_the_documented_range_and_reject_outside_it() {
        let mut settings = EqualizerSettings::default();

        settings.set_gain(1, MIN_GAIN_DB).expect("minimum");
        settings.set_gain(15, MAX_GAIN_DB).expect("maximum");
        assert_eq!(settings.gains[0], MIN_GAIN_DB);
        assert_eq!(settings.gains[14], MAX_GAIN_DB);

        for band in [0, 16] {
            assert_eq!(
                settings.set_gain(band, 0.0),
                Err(EqError::BandOutOfRange { band })
            );
        }
        for gain in [MIN_GAIN_DB - 0.01, MAX_GAIN_DB + 0.01, f64::NAN] {
            assert!(matches!(
                settings.set_gain(2, gain),
                Err(EqError::GainOutOfRange { .. })
            ));
        }
    }

    #[test]
    fn adjusting_a_gain_clamps_to_the_documented_range() {
        let mut settings = EqualizerSettings::default();
        settings.adjust_gain(1, -1000.0).expect("clamped low");
        assert_eq!(settings.gains[0], MIN_GAIN_DB);
        settings.adjust_gain(1, 1000.0).expect("clamped high");
        assert_eq!(settings.gains[0], MAX_GAIN_DB);
    }

    #[test]
    fn a_neutral_equaliser_produces_no_filter_chain() {
        let settings = EqualizerSettings::default();
        assert_eq!(settings.filter_chain(), None);
    }

    #[test]
    fn the_chain_contains_the_enabled_filters_and_non_zero_bands() {
        let mut settings = EqualizerSettings {
            enabled: true,
            ..EqualizerSettings::default()
        };
        settings.gains[0] = -16.0;
        settings.gains[5] = 6.5;
        settings.high_pass.enabled = true;
        settings.high_pass.cutoff_hz = 36.11;
        settings.low_pass.enabled = true;
        settings.low_pass.cutoff_hz = 8000.0;
        settings.notch.enabled = true;
        settings.notch.center_hz = 3000.0;
        settings.notch.bandwidth_hz = 295.83;

        assert_eq!(
            settings.filter_chain().as_deref(),
            Some(
                "lavfi=[lowpass=f=8000,highpass=f=36.11,bandreject=f=3000:width_type=h:width=295.83,equalizer=f=50:width_type=o:width=1:g=-16,equalizer=f=440:width_type=o:width=1:g=6.5]"
            )
        );
    }

    #[test]
    fn filter_stages_repeat_the_filter() {
        let mut settings = EqualizerSettings::default();
        settings.high_pass.enabled = true;
        settings.high_pass.cutoff_hz = 100.0;
        settings.high_pass.stages = 2;

        assert_eq!(
            settings.filter_chain().as_deref(),
            Some("lavfi=[highpass=f=100,highpass=f=100]")
        );
    }

    #[test]
    fn filters_toggle_independently_of_the_bands() {
        let mut settings = EqualizerSettings::default();
        settings.set_filter(EqFilter::Notch, true);
        assert!(settings.filter_enabled(EqFilter::Notch));
        assert!(!settings.enabled);
        settings.toggle_filter(EqFilter::Notch);
        assert!(!settings.filter_enabled(EqFilter::Notch));
    }

    #[test]
    fn the_status_label_shows_the_preset_state_and_filters() {
        assert_eq!(
            status_label("Bass", true, false, false, false, false),
            "eq Bass"
        );
        assert_eq!(
            status_label("Bass", false, true, true, false, true),
            "eq Bass (off) */hpf/notch"
        );
    }

    #[test]
    fn a_plain_preset_name_is_still_a_valid_setting() {
        let library = PresetLibrary::shipped();
        let (settings, notice) = EqualizerSettings::from_setting(&config(), "Telephone", &library);
        assert!(notice.is_none(), "{notice:?}");
        assert_eq!(settings.preset, "Telephone");
        assert_eq!(settings.gains[0], -70.0);
    }

    #[test]
    fn live_band_and_filter_changes_survive_a_setting_round_trip() {
        let library = PresetLibrary::shipped();
        let mut settings = EqualizerSettings::from_config(&config(), "Default", &library).0;
        settings.set_gain(3, 7.5).expect("gain");
        settings.set_filter(EqFilter::HighPass, true);
        settings.enabled = false;

        let stored = settings.encode_setting(&config(), &library);
        assert!(stored.starts_with("Default|gains="), "{stored}");

        let (restored, notice) = EqualizerSettings::from_setting(&config(), &stored, &library);
        assert!(notice.is_none(), "{notice:?}");
        assert_eq!(restored.preset, "Default");
        assert_eq!(restored.gains[2], 7.5);
        assert!(restored.high_pass.enabled);
        assert!(!restored.enabled);
    }

    #[test]
    fn an_unchanged_preset_is_stored_as_its_plain_name() {
        let library = PresetLibrary::shipped();
        let settings = EqualizerSettings::from_config(&config(), "Bass", &library).0;
        assert_eq!(settings.encode_setting(&config(), &library), "Bass");
    }

    #[test]
    fn a_missing_stored_preset_degrades_even_with_extra_fields() {
        let library = PresetLibrary::shipped();
        let (settings, notice) = EqualizerSettings::from_setting(
            &config(),
            "Gone|gains=-16,-16,-16,-16,-16,-16,-16,-16,-16,-16,-16,-16,-16,-16,-16",
            &library,
        );
        assert_eq!(settings.preset, DEFAULT_PRESET);
        assert_eq!(settings.gains, [0.0; 15]);
        assert!(notice.expect("notice").contains("Gone"));
    }

    #[test]
    fn user_presets_override_shipped_ones_and_legacy_pre_files_load() {
        let directory = tempfile::TempDir::new().expect("temp dir");
        std::fs::write(
            directory.path().join("Bass.toml"),
            "name = \"Bass\"\ngains = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]\n",
        )
        .expect("write toml preset");
        std::fs::write(
            directory.path().join("Custom.pre"),
            "-1,-2,-3,-4,-5,-6,-7,-8,-9,-10,-11,-12,-13,-14,-15",
        )
        .expect("write legacy preset");

        let (library, issues) = PresetLibrary::with_user_directory(directory.path());
        assert!(issues.is_empty(), "{issues:?}");
        assert_eq!(
            library.get("Bass").expect("overridden preset").gains[0],
            1.0
        );
        assert_eq!(
            library.get("Custom").expect("legacy preset").gains[14],
            -15.0
        );
    }

    #[test]
    fn a_malformed_user_preset_is_reported_and_skipped() {
        let directory = tempfile::TempDir::new().expect("temp dir");
        std::fs::write(directory.path().join("Broken.toml"), "not toml =")
            .expect("write broken preset");

        let (library, issues) = PresetLibrary::with_user_directory(directory.path());
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert!(library.get(DEFAULT_PRESET).is_some());
    }
}
