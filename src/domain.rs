//! Persistent job records and the recent-file list.
//!
//! The names and meanings follow the legacy transcription driver schema (`Stenora`, `Recent`), so
//! old databases stay readable and the `stenora db` commands can inspect them.
//! Only the fields Stenora actually maintains are modelled; the legacy
//! `Time_stamp` column is carried through unchanged because it is dead in the
//! reference and must not drive any behaviour.
//!
//! The engine reaches persistence only through [`JobStore`], keeping
//! [`crate::engine`] free of I/O.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::Serialize;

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

/// The reference's `Stenora.Status` values.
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

impl Serialize for JobStatus {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.label())
    }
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

/// One row of the legacy `Stenora` table.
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

/// One row of the legacy `silence` table.
///
/// The reference stores the boundaries at whole-second resolution: a detected
/// silence start is moved one second forward and its end one second back, so
/// speech on either side is not cut. `jump` is the (adjusted) end of the
/// silence and is also the position automatic skipping seeks to. `duration`
/// keeps the raw ffmpeg duration for display.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Silence {
    /// `silence_start`, in milliseconds.
    pub start_ms: f64,
    /// `silence_end`, in milliseconds.
    pub end_ms: f64,
    /// `jump`, in milliseconds.
    pub jump_ms: f64,
    /// The raw detected length, in milliseconds.
    pub duration_ms: f64,
}

impl Silence {
    pub fn new(start_ms: f64, end_ms: f64, duration_ms: f64) -> Self {
        Self {
            start_ms,
            end_ms,
            jump_ms: end_ms,
            duration_ms,
        }
    }

    pub fn start(&self) -> Millis {
        Millis::new(self.start_ms)
    }

    pub fn end(&self) -> Millis {
        Millis::new(self.end_ms)
    }

    pub fn jump(&self) -> Millis {
        Millis::new(self.jump_ms)
    }

    /// The position "previous/next silence" and `silence-goto` seek to:
    /// the registered (adjusted) start.
    ///
    /// `start_ms` already carries the one-second forward word-cutoff guard
    /// from detection, so seeking there lands at/just inside the gap
    /// (within 1 s of the raw boundary). Deriving the target as
    /// `jump - int(duration)` instead lands 2 s before the registered
    /// start: `duration` is the *raw* gap length while `jump` is the
    /// *adjusted* end (raw end - 1 s); a raw 10.2-20.8 s gap registers
    /// as 11/19 s and the old arithmetic gave 19 - int(10.6) = 9 s.
    /// Legacy rows whose stored duration is the adjusted length already
    /// satisfied `jump - duration == start`, so using `start` directly
    /// fixes fresh rows (10.6 s vs 8 s adjusted) without changing legacy
    /// landings.
    pub fn jump_target(&self) -> Millis {
        self.start()
    }

    /// The whole second the reference uses as the automatic-skip lookup key.
    pub fn start_seconds(&self) -> i64 {
        (self.start_ms / 1000.0) as i64
    }

    /// `silence_start`/`silence_end` as the reference's `calc_Timestamp`
    /// renders them (`MM:SS`, or `HH:MM:SS` past an hour).
    pub fn start_text(&self) -> String {
        format_resume(self.start(), ResumeDisplay::Hours)
    }

    pub fn end_text(&self) -> String {
        format_resume(self.end(), ResumeDisplay::Hours)
    }

    /// The raw duration in seconds to three decimals, as in the TODO
    /// table (`8.222` for an 8.222 s gap).
    pub fn duration_text(&self) -> String {
        format!("{:.3}", self.duration_ms / 1000.0)
    }
}

/// The summed raw duration of `silences` as a whole-second clock
/// (`HH:MM:SS`), always showing the hour field.
pub fn total_silence_text(silences: &[Silence]) -> String {
    // Fold from a positive zero: `f64`'s `Sum` identity is `-0.0`, and a
    // negative total would underflow the unsigned conversion.
    let total_ms: f64 = silences
        .iter()
        .fold(0.0, |total, silence| total + silence.duration_ms);
    let seconds = (total_ms / 1000.0).max(0.0) as u64;
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        (seconds / 60) % 60,
        seconds % 60
    )
}

/// The reference limits the job queue to 98 entries because its file menu
/// assigns one wxWidgets id per entry.
pub const MAX_QUEUE_ENTRIES: usize = 98;

/// One row of the legacy `Queue` table, joined with its job status.
///
/// The reference joins `Queue` to `Stenora` and marks an entry that has no job row
/// as unplayed. `status` is `None` for such an entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct QueueEntry {
    #[serde(serialize_with = "serialize_path")]
    pub filename: PathBuf,
    pub status: Option<JobStatus>,
    /// `Stenora.Client_id` for the queued file; `0` means unassigned
    /// (SQL `NULL`).
    #[serde(default)]
    pub client_id: i64,
}

fn serialize_path<S>(path: &Path, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.serialize_str(&path.to_string_lossy())
}

/// What happened when a file was offered to the queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueAddOutcome {
    /// The file was inserted.
    Added,
    /// The file was already queued; the reference's dialog never produces
    /// this, but a repeated command should not create a duplicate row.
    Duplicate,
    /// The queue already holds [`MAX_QUEUE_ENTRIES`] rows.
    Full,
}

/// One row of the legacy `Recent` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecentEntry {
    #[serde(serialize_with = "serialize_path")]
    pub filename: PathBuf,
    /// A resume position as `MM:SS` or `HH:MM:SS`, matching `calc_Timestamp`.
    pub position: String,
    /// `audio` or `video`, matching the reference's icon categories.
    pub icon: String,
    /// `Recent.client_id` stamped at play time (`0` = unassigned, SQL
    /// `NULL`). Old rows are NULL and resume unassigned; a file reassigned
    /// after recording keeps this value until it plays again.
    #[serde(default)]
    pub client_id: i64,
}

impl RecentEntry {
    pub fn new(filename: &Path, position: impl Into<String>) -> Self {
        Self {
            filename: filename.to_path_buf(),
            position: position.into(),
            icon: icon_for(filename).to_string(),
            client_id: 0,
        }
    }
}

/// One row of the `Words` table: a sentence typed in Writer and the audio
/// position at the moment it ended.
///
/// The reference kept these rows in a separate `fsMonitor.db`; Stenora moves
/// them into the main database so they are backed up and archived with the
/// job records. `timestamp` is the rendered `calc_Timestamp` text, exactly as
/// the reference stored it (for example `01:21` or `1:02:03`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LoggedSentence {
    pub filename: PathBuf,
    pub timestamp: String,
    pub words: String,
}

/// File size + modification time, used to invalidate cached peaks when the
/// audio file changes on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct FileFingerprint {
    pub size: i64,
    pub mtime: i64,
}

/// Cached waveform peaks for one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedPeaks {
    pub fingerprint: FileFingerprint,
    pub peaks: Vec<u8>,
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

    /// Registered silences for a file, ordered by their jump point.
    fn silences(&self, path: &Path) -> Result<Vec<Silence>, StoreError>;

    /// Replace every registered silence for a file. Re-running detection must
    /// not accumulate duplicates.
    fn replace_silences(&mut self, path: &Path, silences: &[Silence]) -> Result<(), StoreError>;

    /// The job queue in insertion order, with each entry's current status.
    fn queue(&self) -> Result<Vec<QueueEntry>, StoreError>;

    /// Add a file to the end of the queue. The queue is capped at
    /// [`MAX_QUEUE_ENTRIES`], as in the reference.
    fn add_to_queue(&mut self, path: &Path) -> Result<QueueAddOutcome, StoreError>;

    /// Remove every queue row for a file and return how many were removed.
    fn remove_from_queue(&mut self, path: &Path) -> Result<usize, StoreError>;

    /// Remove every queue row and return how many were removed.
    fn clear_queue(&mut self) -> Result<usize, StoreError>;

    /// Delete a job row. The legacy cascade triggers then remove its queue,
    /// recent, note, silence, encrypted and bookmark rows.
    fn delete_job(&mut self, path: &Path) -> Result<bool, StoreError>;

    /// Assign a job to a client, auto-creating a fresh job row like a real
    /// (never-played) job when the file has no row yet
    /// (`Job::new` shape: dates stamped by the store, `Style_id 0`,
    /// `Status 0`). Each call writes independently so one failure does not
    /// roll back earlier files in a multi-file assign.
    fn assign_client_to_job(&mut self, client_id: i64, path: &Path) -> Result<(), StoreError> {
        let mut job = self
            .job(path)?
            .unwrap_or_else(|| Job::new(path.to_path_buf()));
        job.client_id = client_id;
        self.save_job(&job)
    }

    /// Unassign a job (`Client_id -> NULL`, never a placeholder id). A file
    /// with no job row is an error so callers can report per-file failures.
    fn unassign_job(&mut self, path: &Path) -> Result<(), StoreError> {
        let Some(mut job) = self.job(path)? else {
            return Err(StoreError::new(format!(
                "no job record for {}",
                path.display()
            )));
        };
        job.client_id = 0;
        self.save_job(&job)
    }

    /// Cached peaks for a file, when the stored fingerprint matches.
    fn peaks(&self, _path: &Path) -> Result<Option<CachedPeaks>, StoreError> {
        Ok(None)
    }

    /// Replace the cached peaks for a file. Failures are never cached.
    fn replace_peaks(
        &mut self,
        _path: &Path,
        _fingerprint: FileFingerprint,
        _peaks: &[u8],
    ) -> Result<(), StoreError> {
        Ok(())
    }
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

    fn silences(&self, _path: &Path) -> Result<Vec<Silence>, StoreError> {
        Ok(Vec::new())
    }

    fn replace_silences(&mut self, _path: &Path, _silences: &[Silence]) -> Result<(), StoreError> {
        Ok(())
    }

    fn queue(&self) -> Result<Vec<QueueEntry>, StoreError> {
        Ok(Vec::new())
    }

    fn add_to_queue(&mut self, _path: &Path) -> Result<QueueAddOutcome, StoreError> {
        Ok(QueueAddOutcome::Added)
    }

    fn remove_from_queue(&mut self, _path: &Path) -> Result<usize, StoreError> {
        Ok(0)
    }

    fn clear_queue(&mut self) -> Result<usize, StoreError> {
        Ok(0)
    }

    fn delete_job(&mut self, _path: &Path) -> Result<bool, StoreError> {
        Ok(false)
    }

    fn peaks(&self, _path: &Path) -> Result<Option<CachedPeaks>, StoreError> {
        Ok(None)
    }

    fn replace_peaks(
        &mut self,
        _path: &Path,
        _fingerprint: FileFingerprint,
        _peaks: &[u8],
    ) -> Result<(), StoreError> {
        Ok(())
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
    fn a_silence_jump_target_lands_on_the_adjusted_start() {
        let silence = Silence::new(11_000.0, 19_000.0, 10_900.0);
        // Arriving at `start` puts playback at/just inside the registered
        // gap (the start already carries the +1 s word-cutoff guard).
        // The old `jump - int(duration)` landed 2 s before it, e.g. 9 s,
        // because `duration` is the raw gap while `jump` is the adjusted
        // end (raw end - 1 s): raw 10.2-20.8 registers 11/19 and the old
        // target was 19 - int(10.6) = 9 s.
        assert_eq!(silence.jump_target(), Millis::new(11_000.0));
        assert_eq!(silence.start_seconds(), 11);
        assert_eq!(silence.start_text(), "00:11");
        assert_eq!(silence.end_text(), "00:19");

        let at_the_start = Silence::new(1_000.0, 2_000.0, 5_000.0);
        assert_eq!(at_the_start.jump_target(), Millis::new(1_000.0));
        assert_eq!(at_the_start.duration_text(), "5.000");
    }

    #[test]
    fn the_silence_total_sums_the_raw_durations() {
        let silences = [
            Silence::new(3_626_000.0, 3_632_000.0, 8_222.0),
            Silence::new(7_338_000.0, 7_341_000.0, 7_333.469),
        ];
        assert_eq!(total_silence_text(&silences), "00:00:15");
        assert_eq!(
            total_silence_text(&[Silence::new(0.0, 0.0, 3_725_000.0)]),
            "01:02:05"
        );
        assert_eq!(total_silence_text(&[]), "00:00:00");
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
