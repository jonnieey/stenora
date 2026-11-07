//! Silence detection and reduction through external audio tools.
//!
//! The engine owns the decision of *when* to detect, but it never spawns a
//! process itself: both ffmpeg and sox are invoked through [`ProcessRunner`].
//! This module parses the reference's ffmpeg output, applies the same
//! one-second guards around each gap, and plans the sox command that writes a
//! reduced copy.
//!
//! The reference runs `ffmpeg -af volumedetect` first to learn the mean
//! volume, then `ffmpeg -af silencedetect=noise=<mean - modifier>dB:d=<min>`.
//! It moves every silence start forward by one second and every end back by
//! one second so speech at either boundary is not cut.

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::domain::Silence;

/// The external tools the reference relies on.
pub const FFMPEG: &str = "ffmpeg";
pub const SOX: &str = "sox";

/// One external process invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessRequest {
    pub program: String,
    pub args: Vec<String>,
}

impl ProcessRequest {
    pub fn new<I, S>(program: impl Into<String>, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
        }
    }
}

/// Captured output from an external process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessOutput {
    /// The exit status code, or `None` when the process was terminated by a
    /// signal.
    pub status: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl ProcessOutput {
    pub fn success(&self) -> bool {
        self.status == Some(0)
    }

    /// Both streams, because ffmpeg reports its filters on stderr while other
    /// builds have been known to merge them.
    pub fn combined(&self) -> String {
        if self.stderr.is_empty() {
            self.stdout.clone()
        } else if self.stdout.is_empty() {
            self.stderr.clone()
        } else {
            format!("{}\n{}", self.stdout, self.stderr)
        }
    }
}

/// A failure to start or run an external tool.
#[derive(Debug)]
pub enum ProcessError {
    Spawn {
        program: String,
        source: std::io::Error,
    },
    /// This session was built without a real process runner.
    Unavailable { program: String },
}

impl fmt::Display for ProcessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn { program, source } => {
                write!(f, "cannot start {program}: {source}")
            }
            Self::Unavailable { program } => write!(
                f,
                "{program} is not available in this session; silence tools need the real audio tools"
            ),
        }
    }
}

impl std::error::Error for ProcessError {}

/// The seam the engine uses to run ffmpeg and sox.
pub trait ProcessRunner {
    fn run(&mut self, request: &ProcessRequest) -> Result<ProcessOutput, ProcessError>;
}

/// The real runner used by `stenora play` and `stenora serve`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemProcessRunner;

impl ProcessRunner for SystemProcessRunner {
    fn run(&mut self, request: &ProcessRequest) -> Result<ProcessOutput, ProcessError> {
        let output = Command::new(&request.program)
            .args(&request.args)
            .output()
            .map_err(|source| ProcessError::Spawn {
                program: request.program.clone(),
                source,
            })?;
        Ok(ProcessOutput {
            status: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}

/// A runner for units that never touch external audio tools.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopProcessRunner;

impl ProcessRunner for NoopProcessRunner {
    fn run(&mut self, request: &ProcessRequest) -> Result<ProcessOutput, ProcessError> {
        Err(ProcessError::Unavailable {
            program: request.program.clone(),
        })
    }
}

/// A non-zero exit from an audio tool.
#[derive(Debug)]
pub struct ToolFailure {
    pub program: String,
    pub status: Option<i32>,
    pub detail: String,
}

impl ToolFailure {
    fn new(program: &str, output: &ProcessOutput) -> Self {
        Self {
            program: program.to_string(),
            status: output.status,
            detail: first_meaningful_line(&output.combined()),
        }
    }
}

impl fmt::Display for ToolFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} failed", self.program)?;
        if let Some(status) = self.status {
            write!(f, " with status {status}")?;
        }
        if !self.detail.is_empty() {
            write!(f, ": {}", self.detail)?;
        }
        Ok(())
    }
}

/// Why silence detection could not finish.
#[derive(Debug)]
pub enum DetectionError {
    Process(ProcessError),
    ToolFailed(ToolFailure),
}

impl fmt::Display for DetectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Process(error) => write!(f, "{error}"),
            Self::ToolFailed(failure) => write!(f, "{failure}"),
        }
    }
}

impl std::error::Error for DetectionError {}

impl From<ProcessError> for DetectionError {
    fn from(error: ProcessError) -> Self {
        Self::Process(error)
    }
}

/// Why the reduced copy could not be produced.
#[derive(Debug)]
pub enum ReduceError {
    NotAFile(PathBuf),
    Process(ProcessError),
    ToolFailed(ToolFailure),
    NoOutput(PathBuf),
}

impl fmt::Display for ReduceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAFile(path) => write!(f, "{} is not a file", path.display()),
            Self::Process(error) => write!(f, "{error}"),
            Self::ToolFailed(failure) => write!(f, "{failure}"),
            Self::NoOutput(path) => write!(
                f,
                "reduction did not produce {}; the original was left untouched",
                path.display()
            ),
        }
    }
}

impl std::error::Error for ReduceError {}

impl From<ProcessError> for ReduceError {
    fn from(error: ProcessError) -> Self {
        Self::Process(error)
    }
}

/// Detect silences in `path`, using the reference's mean-volume threshold.
///
/// A mean volume of zero (older ffmpeg output or a tool that reports nothing)
/// falls back to `-30 dB`, exactly as the reference does.
pub fn detect_silences(
    path: &Path,
    min_duration_seconds: i64,
    db_modifier: i64,
    runner: &mut dyn ProcessRunner,
) -> Result<Vec<Silence>, DetectionError> {
    let volume = runner.run(&volume_request(path))?;
    if !volume.success() {
        return Err(DetectionError::ToolFailed(ToolFailure::new(
            FFMPEG, &volume,
        )));
    }
    let mean_volume = parse_mean_volume(&volume.combined()).unwrap_or(0);
    let threshold = if mean_volume != 0 {
        mean_volume - db_modifier
    } else {
        -30
    };

    let detection = runner.run(&detection_request(path, threshold, min_duration_seconds))?;
    if !detection.success() {
        return Err(DetectionError::ToolFailed(ToolFailure::new(
            FFMPEG, &detection,
        )));
    }
    Ok(parse_detected_silences(&detection.combined()))
}

/// Reduce gaps in `path` to `max_seconds`, writing `<stem>_reduced<ext>`.
///
/// The original is only ever passed to sox as an input. The reduced file is
/// created beside it and is never the original path.
pub fn reduce_silences(
    path: &Path,
    max_seconds: f64,
    runner: &mut dyn ProcessRunner,
) -> Result<PathBuf, ReduceError> {
    if !path.is_file() {
        return Err(ReduceError::NotAFile(path.to_path_buf()));
    }
    let output = reduced_path(path);
    let result = runner.run(&reduce_request(path, &output, max_seconds))?;
    if !result.success() {
        return Err(ReduceError::ToolFailed(ToolFailure::new(SOX, &result)));
    }
    if !output.is_file() {
        return Err(ReduceError::NoOutput(output));
    }
    Ok(output)
}

/// The reference's reduced filename: `interview.flac` -> `interview_reduced.flac`.
pub fn reduced_path(path: &Path) -> PathBuf {
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("audio");
    let name = match path.extension().and_then(|extension| extension.to_str()) {
        Some(extension) => format!("{stem}_reduced.{extension}"),
        None => format!("{stem}_reduced"),
    };
    path.with_file_name(name)
}

fn volume_request(path: &Path) -> ProcessRequest {
    ProcessRequest::new(
        FFMPEG,
        [
            "-hide_banner".to_string(),
            "-stats".to_string(),
            "-i".to_string(),
            path.display().to_string(),
            "-af".to_string(),
            "volumedetect".to_string(),
            "-vn".to_string(),
            "-sn".to_string(),
            "-dn".to_string(),
            "-f".to_string(),
            "null".to_string(),
            "-".to_string(),
        ],
    )
}

fn detection_request(path: &Path, threshold_db: i64, min_duration_seconds: i64) -> ProcessRequest {
    ProcessRequest::new(
        FFMPEG,
        [
            "-hide_banner".to_string(),
            "-stats".to_string(),
            "-i".to_string(),
            path.display().to_string(),
            "-af".to_string(),
            format!("silencedetect=noise={threshold_db}dB:d={min_duration_seconds}"),
            "-vn".to_string(),
            "-sn".to_string(),
            "-dn".to_string(),
            "-f".to_string(),
            "null".to_string(),
            "-".to_string(),
        ],
    )
}

fn reduce_request(path: &Path, output: &Path, max_seconds: f64) -> ProcessRequest {
    ProcessRequest::new(
        SOX,
        [
            path.display().to_string(),
            output.display().to_string(),
            "-S".to_string(),
            "silence".to_string(),
            "-l".to_string(),
            "1".to_string(),
            "0.1".to_string(),
            "1%".to_string(),
            "-1".to_string(),
            format_seconds(max_seconds),
            "1%".to_string(),
        ],
    )
}

fn first_meaningful_line(output: &str) -> String {
    output
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .to_string()
}

/// Parse ffmpeg's `mean_volume: -24.6 dB` line, truncating like Python's
/// `int()`. Returns `None` when the line is absent.
pub fn parse_mean_volume(output: &str) -> Option<i64> {
    for line in output.lines() {
        if let Some(value) = number_after(line, "mean_volume:") {
            return Some(value as i64);
        }
    }
    None
}

/// Parse `[silencedetect @ …] silence_start/end` pairs into registered
/// silences.
///
/// The one-second guards are the reference's: start is `abs(start) + 1`
/// truncated to a whole second, end/jump is `int(end) - 1`. A pair whose
/// adjusted boundaries meet is discarded, because jumping would loop.
pub fn parse_detected_silences(output: &str) -> Vec<Silence> {
    let mut pending_start: Option<f64> = None;
    let mut silences = Vec::new();

    for line in output.lines() {
        if let Some(start) = number_after(line, "silence_start:") {
            pending_start = Some(start.abs());
            continue;
        }
        let Some(end) = number_after(line, "silence_end:") else {
            continue;
        };
        let Some(start) = pending_start.take() else {
            continue;
        };
        let duration = number_after(line, "silence_duration:").unwrap_or(0.0);

        // The reference converts through calc_Timestamp, which truncates.
        let adjusted_start = start as i64 + 1;
        let adjusted_end = end as i64 - 1;
        if adjusted_end <= adjusted_start {
            continue;
        }
        silences.push(Silence::new(
            adjusted_start as f64 * 1000.0,
            adjusted_end as f64 * 1000.0,
            duration * 1000.0,
        ));
    }

    silences
}

/// The number following `marker` on a line, accepting the separators ffmpeg
/// uses (`:`, `=`, whitespace).
fn number_after(line: &str, marker: &str) -> Option<f64> {
    let (_, rest) = line.split_once(marker)?;
    rest.trim_start()
        .trim_start_matches([':', '='])
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

fn format_seconds(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{value:.1}")
    } else {
        format!("{value}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mean_volume_is_truncated_like_python_int() {
        let output = "\
[Parsed_volumedetect_0 @ 0x55] mean_volume: -24.6 dB
[Parsed_volumedetect_0 @ 0x55] max_volume: -3.1 dB";
        assert_eq!(parse_mean_volume(output), Some(-24));
        assert_eq!(parse_mean_volume("nothing here"), None);
    }

    #[test]
    fn detection_moves_starts_forward_and_ends_back_by_one_second() {
        let output = "\
[silencedetect @ 0x55] silence_start: 10.2
[silencedetect @ 0x55] silence_end: 20.8 | silence_duration: 10.6
[silencedetect @ 0x55] silence_start: 30.0
[silencedetect @ 0x55] silence_end: 31.0 | silence_duration: 1.0";
        let silences = parse_detected_silences(output);
        assert_eq!(silences.len(), 1);
        assert_eq!(silences[0].start_ms, 11_000.0);
        assert_eq!(silences[0].end_ms, 19_000.0);
        assert_eq!(silences[0].jump_ms, 19_000.0);
        assert_eq!(silences[0].duration_ms, 10_600.0);
    }

    #[test]
    fn a_gap_too_short_after_the_guards_is_discarded() {
        let output = "\
[silencedetect @ 0x55] silence_start: 1.0
[silencedetect @ 0x55] silence_end: 2.9 | silence_duration: 1.9";
        assert!(parse_detected_silences(output).is_empty());
    }

    #[test]
    fn an_end_without_a_start_is_ignored() {
        let output = "[silencedetect @ 0x55] silence_end: 20.0 | silence_duration: 5.0";
        assert!(parse_detected_silences(output).is_empty());
    }

    #[test]
    fn negative_starts_are_taken_absolutely_like_the_reference() {
        let output = "\
[silencedetect @ 0x55] silence_start: -0.2
[silencedetect @ 0x55] silence_end: 5.9 | silence_duration: 6.1";
        let silences = parse_detected_silences(output);
        assert_eq!(silences[0].start_ms, 1_000.0);
        assert_eq!(silences[0].end_ms, 4_000.0);
    }

    #[test]
    fn detection_runs_volumedetect_then_silencedetect_with_the_reference_args() {
        let mut runner = ScriptedRunner::new(vec![
            ProcessOutput {
                status: Some(0),
                stdout: String::new(),
                stderr: "mean_volume: -20.2 dB\n".to_string(),
            },
            ProcessOutput {
                status: Some(0),
                stdout: String::new(),
                stderr: "silence_start: 3.0\nsilence_end: 12.0 | silence_duration: 9.0\n"
                    .to_string(),
            },
        ]);

        let silences =
            detect_silences(Path::new("/media/tone.flac"), 5, -3, &mut runner).expect("detect");

        assert_eq!(silences.len(), 1);
        assert_eq!(silences[0].start_ms, 4_000.0);
        assert_eq!(silences[0].end_ms, 11_000.0);
        let requests = runner.take_requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].program, FFMPEG);
        assert!(requests[0].args.contains(&"volumedetect".to_string()));
        assert_eq!(
            requests[1]
                .args
                .iter()
                .find(|arg| arg.starts_with("silencedetect")),
            Some(&"silencedetect=noise=-17dB:d=5".to_string()),
            "mean -20 minus modifier -3"
        );
    }

    #[test]
    fn a_zero_mean_volume_falls_back_to_minus_thirty_db() {
        let mut runner = ScriptedRunner::new(vec![
            ProcessOutput {
                status: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            },
            ProcessOutput {
                status: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            },
        ]);

        detect_silences(Path::new("/media/tone.flac"), 5, -3, &mut runner).expect("detect");
        let requests = runner.take_requests();
        assert!(requests[1]
            .args
            .iter()
            .any(|arg| arg == "silencedetect=noise=-30dB:d=5"));
    }

    #[test]
    fn a_failed_tool_is_reported_with_its_output() {
        let mut runner = ScriptedRunner::new(vec![ProcessOutput {
            status: Some(1),
            stdout: String::new(),
            stderr: "No such file or directory".to_string(),
        }]);
        let error = detect_silences(Path::new("/media/missing.flac"), 5, -3, &mut runner)
            .expect_err("failed");
        assert!(error.to_string().contains("No such file"), "{error}");
    }

    #[test]
    fn reduced_path_adds_the_suffix_and_keeps_the_extension() {
        assert_eq!(
            reduced_path(Path::new("/media/interview.flac")),
            PathBuf::from("/media/interview_reduced.flac")
        );
        assert_eq!(
            reduced_path(Path::new("/media/interview")),
            PathBuf::from("/media/interview_reduced")
        );
    }

    #[test]
    fn reduction_uses_the_reference_sox_command_and_leaves_the_original() {
        let directory = tempfile::TempDir::new().expect("temp dir");
        let original = directory.path().join("interview.flac");
        std::fs::write(&original, b"original audio").expect("original");
        let expected = directory.path().join("interview_reduced.flac");

        let mut runner = ScriptedRunner::new(vec![ProcessOutput {
            status: Some(0),
            stdout: String::new(),
            stderr: String::new(),
        }]);
        runner.create_file = Some((expected.clone(), b"reduced audio".to_vec()));

        let output = reduce_silences(&original, 0.5, &mut runner).expect("reduce");

        assert_eq!(output, expected);
        assert_eq!(
            std::fs::read(&original).expect("original"),
            b"original audio"
        );
        assert_eq!(std::fs::read(&output).expect("reduced"), b"reduced audio");
        let requests = runner.take_requests();
        assert_eq!(requests[0].program, SOX);
        assert_eq!(
            requests[0].args,
            vec![
                original.display().to_string(),
                expected.display().to_string(),
                "-S".to_string(),
                "silence".to_string(),
                "-l".to_string(),
                "1".to_string(),
                "0.1".to_string(),
                "1%".to_string(),
                "-1".to_string(),
                "0.5".to_string(),
                "1%".to_string(),
            ]
        );
    }

    #[test]
    fn a_successful_run_without_an_output_file_is_an_error() {
        let directory = tempfile::TempDir::new().expect("temp dir");
        let original = directory.path().join("interview.flac");
        std::fs::write(&original, b"audio").expect("original");
        let mut runner = ScriptedRunner::new(vec![ProcessOutput {
            status: Some(0),
            stdout: String::new(),
            stderr: String::new(),
        }]);

        let error = reduce_silences(&original, 0.5, &mut runner).expect_err("no output");
        assert!(error.to_string().contains("_reduced"), "{error}");
        assert!(original.is_file());
    }

    #[derive(Default)]
    struct ScriptedRunner {
        outputs: Vec<ProcessOutput>,
        requests: Vec<ProcessRequest>,
        create_file: Option<(PathBuf, Vec<u8>)>,
    }

    impl ScriptedRunner {
        fn new(outputs: Vec<ProcessOutput>) -> Self {
            Self {
                outputs,
                ..Self::default()
            }
        }

        fn take_requests(&mut self) -> Vec<ProcessRequest> {
            std::mem::take(&mut self.requests)
        }
    }

    impl ProcessRunner for ScriptedRunner {
        fn run(&mut self, request: &ProcessRequest) -> Result<ProcessOutput, ProcessError> {
            self.requests.push(request.clone());
            if let Some((path, bytes)) = self.create_file.take() {
                std::fs::write(path, bytes).expect("scripted output");
            }
            if self.outputs.is_empty() {
                return Ok(ProcessOutput {
                    status: Some(0),
                    stdout: String::new(),
                    stderr: String::new(),
                });
            }
            Ok(self.outputs.remove(0))
        }
    }
}
