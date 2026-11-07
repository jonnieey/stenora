//! Persistent job records and the recent-file list.
//!
//! The names and meanings follow the Footswitch3 schema (`Fs3`, `Recent`), so
//! old databases stay readable and the `stenora db` commands can inspect them.
//! Only the fields Stenora actually maintains are modelled; the legacy
//! `Time_stamp` column is carried through unchanged because it is dead in the
//! reference and must not drive any behaviour.
//!
//! The engine reaches persistence only through [`JobStore`], keeping
//! [`crate::engine`] free of I/O.

use std::fmt;
use std::path::{Path, PathBuf};

use crate::time::Millis;

/// A failure from a database-backed store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreError {
    message: String,
}

impl StoreError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for StoreError {}

/// The reference's `Fs3.Status` values.
///
/// Status only ever moves forward in the reference: a new record is `0`, the
/// first play makes it `1`, the user marks it `2`, and invoicing makes it `3`.
/// Replaying a finished job must not drag it back to `1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStatus {
    /// Newly opened, never played.
    Loaded,
    /// Played at least once.
    InProgress,
    /// Marked finished by the user.
    Finished,
    /// Invoiced.
    Invoiced,
    /// A value written by another tool.
    Other(i64),
}

impl JobStatus {
    pub fn from_code(code: i64) -> Self {
        match code {
            0 => Self::Loaded,
            1 => Self::InProgress,
            2 => Self::Finished,
            3 => Self::Invoiced,
            other => Self::Other(other),
        }
    }

    pub fn code(self) -> i64 {
        match self {
            Self::Loaded => 0,
            Self::InProgress => 1,
            Self::Finished => 2,
            Self::Invoiced => 3,
            Self::Other(code) => code,
        }
    }

    /// A stable, script-friendly label.
    pub fn label(self) -> String {
        match self {
            Self::Loaded => "loaded".to_string(),
            Self::InProgress => "in-progress".to_string(),
            Self::Finished => "finished".to_string(),
            Self::Invoiced => "invoiced".to_string(),
            Self::Other(code) => format!("status-{code}"),
        }
    }

    /// A human-readable label for `db show`.
    pub fn description(self) -> String {
        match self {
            Self::Loaded => "loaded".to_string(),
            Self::InProgress => "in progress".to_string(),
            Self::Finished => "finished".to_string(),
            Self::Invoiced => "invoiced".to_string(),
            Self::Other(code) => format!("unknown status {code}"),
        }
    }
}

/// One row of the legacy `Fs3` table.
#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    /// `AudioFile`, the primary key.
    pub audio_file: PathBuf,
    /// `Start_date`, `YYYYMMDD` as the reference stores it.
    pub start_date: String,
    /// `Last_date`, `YYYYMMDD`.
    pub last_date: String,
    /// `Run_time`: the file's length in whole seconds.
    pub run_time: i64,
    /// `Work_time`: accumulated session time in seconds.
    pub work_time: f64,
    /// `Pause`: how many times playback was paused.
    pub pause: i64,
    /// `Jump_fwd`: forward jumps.
    pub jump_fwd: i64,
    /// `Jump_bwd`: backward jumps.
    pub jump_bwd: i64,
    /// `Time_stamp`: dead in the reference, preserved verbatim.
    pub time_stamp: i64,
    /// `Level`: the reference's derived work intensity.
    pub level: f64,
    pub client_id: i64,
    pub rate: i64,
    pub status: JobStatus,
    pub invoice_no: i64,
    /// `Timecode_diff`, in milliseconds.
    pub timecode_diff: i64,
    pub eq_setting: String,
    pub volume: i64,
    pub style_id: i64,
    pub document: String,
}

impl Job {
    /// A fresh, unplayed job. Dates are filled in by the database when the row
    /// is inserted, using the local date.
    pub fn new(audio_file: PathBuf) -> Self {
        Self {
            audio_file,
            start_date: String::new(),
            last_date: String::new(),
            run_time: 0,
            work_time: 0.0,
            pause: 0,
            jump_fwd: 0,
            jump_bwd: 0,
            time_stamp: 0,
            level: 0.0,
            client_id: 0,
            rate: 0,
            status: JobStatus::Loaded,
            invoice_no: 0,
            timecode_diff: 0,
            eq_setting: String::new(),
            volume: 0,
            style_id: 0,
            document: String::new(),
        }
    }

    /// The reference's `Level` calculation.
    ///
    /// It divides the sum of work time, pauses, backward jumps and the dead
    /// timestamp counter by the run time. Forward jumps are deliberately not
    /// included, matching the reference.
    pub fn compute_level(&self) -> f64 {
        if self.run_time <= 0 {
            return 0.0;
        }
        round_two(
            (self.work_time + self.pause as f64 + self.jump_bwd as f64 + self.time_stamp as f64)
                / self.run_time as f64,
        )
    }
}

/// One row of the legacy `Recent` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentEntry {
    pub filename: PathBuf,
    /// A resume position as `MM:SS` or `HH:MM:SS`, matching `calc_Timestamp`.
    pub position: String,
    /// `audio` or `video`, matching the reference's icon categories.
    pub icon: String,
}

impl RecentEntry {
    pub fn new(filename: &Path, position: impl Into<String>) -> Self {
        Self {
            filename: filename.to_path_buf(),
            position: position.into(),
            icon: icon_for(filename).to_string(),
        }
    }
}

/// Persistence the engine needs for job records and recent files.
pub trait JobStore {
    /// The job for `path`, or `None` when it has never been opened.
    fn job(&self, path: &Path) -> Result<Option<Job>, StoreError>;

    /// Insert or update a job row. A missing row is created; an existing row
    /// keeps its start date and dead legacy fields.
    fn save_job(&mut self, job: &Job) -> Result<(), StoreError>;

    /// Add or replace the recent entry for a file at that exact position,
    /// then trim oldest entries until at most `max_entries` remain (`0`
    /// clears the list). Several positions for one file may coexist, as in the
    /// reference.
    fn record_recent(&mut self, entry: &RecentEntry, max_entries: usize) -> Result<(), StoreError>;

    /// The most recent entries, newest first.
    fn recent(&self, limit: usize) -> Result<Vec<RecentEntry>, StoreError>;
}

/// A store that remembers nothing, used by engine tests that only care about
/// playback and by units that never touch the database.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopJobStore;

impl JobStore for NoopJobStore {
    fn job(&self, _path: &Path) -> Result<Option<Job>, StoreError> {
        Ok(None)
    }

    fn save_job(&mut self, _job: &Job) -> Result<(), StoreError> {
        Ok(())
    }

    fn record_recent(
        &mut self,
        _entry: &RecentEntry,
        _max_entries: usize,
    ) -> Result<(), StoreError> {
        Ok(())
    }

    fn recent(&self, _limit: usize) -> Result<Vec<RecentEntry>, StoreError> {
        Ok(Vec::new())
    }
}

/// How the reference renders a position above one hour in the recent list.
///
/// `timestamps.time_display` selects the format: `Hours` keeps `HH:MM:SS`,
/// `Minutes` collapses to the total number of minutes (`90:05`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResumeDisplay {
    #[default]
    Hours,
    Minutes,
}

/// Render a position the way the reference's `calc_Timestamp` does for the
/// recent list: seconds truncated, `MM:SS` below one hour, and above one hour
/// either `HH:MM:SS` or total `MM:SS` depending on `display`.
pub fn format_resume(position: Millis, display: ResumeDisplay) -> String {
    let seconds = (position.as_f64() / 1000.0).max(0.0) as i64;
    let (hours, minutes, seconds) = split_seconds(seconds);
    match display {
        ResumeDisplay::Minutes if hours > 0 => {
            format!("{:02}:{seconds:02}", minutes + hours * 60)
        }
        ResumeDisplay::Minutes => format!("{minutes:02}:{seconds:02}"),
        ResumeDisplay::Hours if hours > 0 => {
            format!("{hours:02}:{minutes:02}:{seconds:02}")
        }
        ResumeDisplay::Hours => format!("{minutes:02}:{seconds:02}"),
    }
}

/// Whole-second duration as `MM:SS` or `HH:MM:SS`.
pub fn format_hms(seconds: i64) -> String {
    let (hours, minutes, seconds) = split_seconds(seconds.max(0));
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

fn split_seconds(seconds: i64) -> (i64, i64, i64) {
    (seconds / 3600, (seconds / 60) % 60, seconds % 60)
}

/// Duration with hundredths, used for accumulated work time.
pub fn format_hms_precise(seconds: f64) -> String {
    let centiseconds = (seconds.max(0.0) * 100.0).round() as u64;
    let (total_seconds, centiseconds) = (centiseconds / 100, centiseconds % 100);
    let (hours, minutes, seconds) = (
        total_seconds / 3600,
        (total_seconds / 60) % 60,
        total_seconds % 60,
    );
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}.{centiseconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}.{centiseconds:02}")
    }
}

/// The reference's icon category for a file extension.
pub fn icon_for(path: &Path) -> &'static str {
    const VIDEO: &[&str] = &[
        "mp4", "m4v", "mkv", "avi", "wmv", "mov", "webm", "mpeg", "mpg", "ogv", "flv", "ts", "mts",
        "m2ts", "vob",
    ];
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if VIDEO.contains(&extension.as_str()) {
        "video"
    } else {
        "audio"
    }
}

/// Round to the two decimals the reference writes for `Work_time` and `Level`.
pub fn round_two(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_positions_follow_the_reference_format() {
        assert_eq!(
            format_resume(Millis::new(0.0), ResumeDisplay::Hours),
            "00:00"
        );
        assert_eq!(
            format_resume(Millis::new(1_000.0), ResumeDisplay::Hours),
            "00:01"
        );
        assert_eq!(
            format_resume(Millis::new(65_000.0), ResumeDisplay::Hours),
            "01:05"
        );
        assert_eq!(
            format_resume(Millis::new(3_723_999.0), ResumeDisplay::Hours),
            "01:02:03"
        );
        assert_eq!(
            format_resume(Millis::new(-1_000.0), ResumeDisplay::Hours),
            "00:00"
        );
    }

    #[test]
    fn minute_display_collapses_hours_into_total_minutes() {
        assert_eq!(
            format_resume(Millis::new(5_405_000.0), ResumeDisplay::Minutes),
            "90:05"
        );
        assert_eq!(
            format_resume(Millis::new(65_000.0), ResumeDisplay::Minutes),
            "01:05"
        );
    }

    #[test]
    fn durations_render_with_and_without_hours() {
        assert_eq!(format_hms(0), "00:00");
        assert_eq!(format_hms(65), "01:05");
        assert_eq!(format_hms(3_723), "1:02:03");
        assert_eq!(format_hms_precise(1_845.5), "30:45.50");
        assert_eq!(format_hms_precise(3_723.25), "1:02:03.25");
    }

    #[test]
    fn video_extensions_get_the_video_icon() {
        assert_eq!(icon_for(Path::new("/media/interview.MP4")), "video");
        assert_eq!(icon_for(Path::new("/media/interview.mkv")), "video");
        assert_eq!(icon_for(Path::new("/media/interview.flac")), "audio");
        assert_eq!(icon_for(Path::new("/media/no-extension")), "audio");
    }

    #[test]
    fn statuses_round_trip_and_keep_unknown_values() {
        for code in 0..=3 {
            assert_eq!(JobStatus::from_code(code).code(), code);
        }
        assert_eq!(JobStatus::from_code(9), JobStatus::Other(9));
        assert_eq!(JobStatus::from_code(9).code(), 9);
        assert_eq!(JobStatus::InProgress.label(), "in-progress");
        assert_eq!(JobStatus::InProgress.description(), "in progress");
    }

    #[test]
    fn level_uses_work_pauses_backward_jumps_and_the_dead_counter() {
        let mut job = Job::new(PathBuf::from("/media/tone.flac"));
        job.run_time = 100;
        job.work_time = 50.0;
        job.pause = 10;
        job.jump_bwd = 5;
        job.jump_fwd = 1_000; // deliberately not part of the formula
        job.time_stamp = 0;
        assert_eq!(job.compute_level(), 0.65);

        job.run_time = 0;
        assert_eq!(job.compute_level(), 0.0);
    }
}
