//! Real waveform peaks decoded with ffmpeg.
//!
//! The deck shows a whole-file overview, so decoding happens in the
//! background, one file at a time, streamed chunk by chunk. The pure helpers
//! here (arguments, bucket folding, quantisation, downsampling) are unit
//! tested; the worker is exercised through them. A missing or failing ffmpeg
//! is reported once by the caller and never cached.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;

use crate::domain::FileFingerprint;
use crate::silence::ProcessRequest;

/// Amplitude buckets stored per file (~4 KB of `u8`).
pub const BUCKET_COUNT: usize = 2048;

/// Decoded sample rate the worker requests from ffmpeg.
pub const SAMPLE_RATE: u64 = 11025;
pub const FFMPEG: &str = "ffmpeg";

/// The ffmpeg invocation that streams mono `f32le` PCM on stdout.
pub fn ffmpeg_request(path: &Path) -> ProcessRequest {
    ProcessRequest::new(
        FFMPEG,
        [
            "-v".to_string(),
            "error".to_string(),
            "-i".to_string(),
            path.to_string_lossy().into_owned(),
            "-vn".to_string(),
            "-ac".to_string(),
            "1".to_string(),
            "-ar".to_string(),
            SAMPLE_RATE.to_string(),
            "-f".to_string(),
            "f32le".to_string(),
            "-".to_string(),
        ],
    )
}

/// Human-readable size/mtime fingerprint for cache invalidation.
pub fn fingerprint(path: &Path) -> Option<FileFingerprint> {
    let metadata = std::fs::metadata(path).ok()?;
    let mtime = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64 * 1_000_000_000 + duration.subsec_nanos() as i64)
        .unwrap_or(0);
    Some(FileFingerprint {
        size: metadata.len() as i64,
        mtime,
    })
}

fn f32_from_le_bytes(bytes: &[u8]) -> f32 {
    f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// Quantise a clamped amplitude to `u8`.
pub fn quantize(amplitude: f32) -> u8 {
    let clamped = if amplitude.is_finite() {
        amplitude.clamp(0.0, 1.0)
    } else {
        0.0
    };
    (clamped * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Fold samples into buckets by index, taking the RMS amplitude per bucket.
///
/// Max per bucket saturates on long files: over a seconds-long bucket a
/// single loud transient wipes out the quiet parts, producing a solid block.
/// RMS preserves the loudness contrast, like standard waveform overviews.
pub fn fold_samples(samples: &[f32], total_samples: usize, buckets: usize) -> Vec<u8> {
    if buckets == 0 {
        return Vec::new();
    }
    if total_samples == 0 || samples.is_empty() {
        return vec![0u8; buckets];
    }
    let mut sumsq = vec![0.0f64; buckets];
    let mut counts = vec![0u64; buckets];
    for (index, sample) in samples.iter().enumerate() {
        let bucket = (index as u64 * buckets as u64) / total_samples as u64;
        let bucket = (bucket as usize).min(buckets - 1);
        let value = if sample.is_finite() {
            *sample as f64
        } else {
            0.0
        };
        sumsq[bucket] += value * value;
        counts[bucket] += 1;
    }
    rms_peaks(&sumsq, &counts)
}

fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sumsq: f64 = samples
        .iter()
        .map(|sample| {
            let value = if sample.is_finite() {
                *sample as f64
            } else {
                0.0
            };
            value * value
        })
        .sum();
    (sumsq / samples.len() as f64).max(0.0).sqrt() as f32
}

fn rms_peaks(sumsq: &[f64], counts: &[u64]) -> Vec<u8> {
    sumsq
        .iter()
        .zip(counts.iter())
        .map(|(sum, count)| {
            if *count == 0 {
                0u8
            } else {
                let rms = (sum / *count as f64).max(0.0).sqrt() as f32;
                quantize(rms)
            }
        })
        .collect()
}

/// Incremental folding of a PCM stream whose total sample count is known.
pub struct Bucketizer {
    total_samples: u64,
    sumsq: Vec<f64>,
    counts: Vec<u64>,
    index: u64,
}

impl Bucketizer {
    pub fn new(total_samples: u64, buckets: usize) -> Self {
        Self {
            total_samples: if total_samples == 0 { 1 } else { total_samples },
            sumsq: vec![0.0; buckets],
            counts: vec![0; buckets],
            index: 0,
        }
    }

    pub fn push(&mut self, samples: &[f32]) {
        if self.sumsq.is_empty() {
            return;
        }
        let buckets = self.sumsq.len() as u64;
        for sample in samples {
            let bucket = ((self.index * buckets) / self.total_samples) as usize;
            let bucket = bucket.min(self.sumsq.len() - 1);
            let value = if sample.is_finite() {
                *sample as f64
            } else {
                0.0
            };
            self.sumsq[bucket] += value * value;
            self.counts[bucket] += 1;
            self.index += 1;
        }
    }

    pub fn push_bytes(&mut self, bytes: &[u8]) {
        let count = bytes.len() / 4;
        let mut samples = Vec::with_capacity(count);
        for i in 0..count {
            samples.push(f32_from_le_bytes(&bytes[i * 4..i * 4 + 4]));
        }
        self.push(&samples);
    }

    pub fn finish(self) -> Vec<u8> {
        rms_peaks(&self.sumsq, &self.counts)
    }
}

/// Downsample stored buckets to screen columns by averaging, normalised so
/// the loudest column fills the deck.
///
/// Averaging (not max) keeps quiet columns quiet; normalising keeps the
/// shape visible on quiet files where absolute RMS is well below full
/// scale. The normalisation is display-only: stored peaks stay linear RMS.
pub fn peaks_to_columns(peaks: &[u8], columns: usize) -> Vec<f32> {
    if columns == 0 {
        return Vec::new();
    }
    if peaks.is_empty() {
        return vec![0.0; columns];
    }
    let mut out = if peaks.len() <= columns {
        let mut out: Vec<f32> = peaks.iter().map(|p| *p as f32 / 255.0).collect();
        while out.len() < columns {
            let last = *out.last().unwrap_or(&0.0);
            out.push(last);
        }
        out
    } else {
        let mut out = Vec::with_capacity(columns);
        for column in 0..columns {
            let start = column * peaks.len() / columns;
            let end = ((column + 1) * peaks.len() / columns)
                .max(start + 1)
                .min(peaks.len());
            let mean =
                peaks[start..end].iter().map(|p| *p as f32).sum::<f32>() / (end - start) as f32;
            out.push(mean / 255.0);
        }
        out
    };
    if let Some(&max) = out.iter().max_by(|a, b| f32::total_cmp(a, b)) {
        if max > 0.0 {
            for value in &mut out {
                *value /= max;
            }
        }
    }
    out
}

/// A background peak computation result.
#[derive(Debug, Clone)]
pub enum PeakResult {
    Ready {
        path: String,
        fingerprint: FileFingerprint,
        peaks: Vec<u8>,
    },
    Failed {
        path: String,
        message: String,
    },
}

/// The single background worker owned by the TUI event loop.
pub struct PeakWorker {
    receiver: Option<Receiver<PeakResult>>,
    cancel: Arc<AtomicBool>,
    path: Option<String>,
    failed: std::collections::HashSet<String>,
    _handle: Option<std::thread::JoinHandle<()>>,
}

impl PeakWorker {
    pub fn new() -> Self {
        Self {
            receiver: None,
            cancel: Arc::new(AtomicBool::new(false)),
            path: None,
            failed: std::collections::HashSet::new(),
            _handle: None,
        }
    }

    /// Start (or restart, cancelling the previous job) decoding `path` for
    /// `duration_ms` when known.
    pub fn start(&mut self, path: std::path::PathBuf, duration_ms: Option<f64>) {
        self.cancel.store(true, Ordering::Relaxed);
        self._handle = None;
        self.failed.remove(&path.to_string_lossy().into_owned());
        let (sender, receiver) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Arc::clone(&cancel);
        self.path = Some(path.to_string_lossy().into_owned());
        let path_for_thread = path.clone();
        let handle = std::thread::Builder::new()
            .name("stenora-peaks".to_string())
            .spawn(move || {
                run_decode(path_for_thread, duration_ms, cancel, sender);
            });
        match handle {
            Ok(handle) => self._handle = Some(handle),
            Err(_) => {
                // Never panic on thread spawn: leave receiving empty.
            }
        }
        self.receiver = Some(receiver);
    }

    pub fn mark_failed(&mut self, path: &str) {
        self.failed.insert(path.to_string());
    }

    pub fn failed(&self, path: &str) -> bool {
        self.failed.contains(path)
    }

    /// Non-blocking drain of ready results.
    pub fn poll(&self) -> Vec<PeakResult> {
        let mut out = Vec::new();
        if let Some(receiver) = &self.receiver {
            while let Ok(result) = receiver.try_recv() {
                out.push(result);
            }
        }
        out
    }

    pub fn current_path(&self) -> Option<&str> {
        self.path.as_deref()
    }
}

impl Default for PeakWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for PeakWorker {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(handle) = self._handle.take() {
            let _ = handle;
        }
    }
}

fn run_decode(
    path: std::path::PathBuf,
    duration_ms: Option<f64>,
    cancel: Arc<AtomicBool>,
    sender: Sender<PeakResult>,
) {
    let path_string = path.to_string_lossy().into_owned();
    let fingerprint = fingerprint(&path).unwrap_or(FileFingerprint { size: 0, mtime: 0 });

    let request = ffmpeg_request(&path);
    let mut child = match Command::new(&request.program)
        .args(&request.args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            let _ = sender.send(PeakResult::Failed {
                path: path_string,
                message: format!("ffmpeg is not available: {error}"),
            });
            return;
        }
    };

    // Best-effort renice; never block or fail on it.
    let _ = Command::new("renice")
        .args(["-n", "10", "-p", &child.id().to_string()])
        .output();

    // Total samples from duration when known; otherwise one provisional
    // per-second bucket, resampled to BUCKET_COUNT at the end.
    let total_samples: u64 = duration_ms
        .filter(|duration| *duration > 0.0)
        .map(|duration| (duration / 1000.0 * SAMPLE_RATE as f64).round() as u64)
        .unwrap_or(0);

    let stdout = match child.stdout.take() {
        Some(stdout) => stdout,
        None => {
            let _ = child.kill();
            let _ = sender.send(PeakResult::Failed {
                path: path_string,
                message: "ffmpeg produced no audio output".to_string(),
            });
            return;
        }
    };

    let mut reader = std::io::BufReader::new(stdout);
    // When the total is unknown, fold into per-second buckets first.
    let mut per_second: Vec<f32> = Vec::new();
    let mut second_samples: Vec<f32> = Vec::new();
    let mut bucketizer = Bucketizer::new(
        if total_samples > 0 { total_samples } else { 1 },
        if total_samples > 0 { BUCKET_COUNT } else { 1 },
    );
    let use_bucketizer = total_samples > 0;

    let mut buffer = [0u8; 8192];
    let mut any_bytes = false;
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                any_bytes = true;
                if cancel.load(Ordering::Relaxed) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return;
                }
                let bytes = &buffer[..read];
                if use_bucketizer {
                    bucketizer.push_bytes(bytes);
                } else {
                    // Provisional: group into per-second RMS values.
                    let count = bytes.len() / 4;
                    for i in 0..count {
                        second_samples.push(f32_from_le_bytes(&bytes[i * 4..i * 4 + 4]));
                        if second_samples.len() as u64 >= SAMPLE_RATE {
                            per_second.push(rms(&second_samples));
                            second_samples.clear();
                        }
                    }
                }
            }
            Err(_) => break,
        }
    }
    if cancel.load(Ordering::Relaxed) {
        let _ = child.kill();
        let _ = child.wait();
        return;
    }
    let status = child.wait().ok();
    if !any_bytes || status.is_none_or(|status| !status.success()) {
        let _ = sender.send(PeakResult::Failed {
            path: path_string,
            message: "ffmpeg failed to decode waveform peaks".to_string(),
        });
        return;
    }

    let peaks = if use_bucketizer {
        bucketizer.finish()
    } else {
        if !second_samples.is_empty() {
            per_second.push(rms(&second_samples));
        }
        if per_second.is_empty() {
            vec![0u8; BUCKET_COUNT]
        } else {
            // Upsample the per-second RMS values to BUCKET_COUNT.
            let seconds = per_second.len();
            let mut out = vec![0u8; BUCKET_COUNT];
            for (bucket, slot) in out.iter_mut().enumerate() {
                let start = bucket * seconds / BUCKET_COUNT;
                let end = ((bucket + 1) * seconds / BUCKET_COUNT)
                    .max(start + 1)
                    .min(seconds);
                let mean = per_second[start..end].iter().sum::<f32>() / (end - start) as f32;
                *slot = quantize(mean);
            }
            out
        }
    };

    let _ = sender.send(PeakResult::Ready {
        path: path_string,
        fingerprint,
        peaks,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffmpeg_args_stream_mono_f32_at_11025hz() {
        let request = ffmpeg_request(Path::new("/media/tone.flac"));
        assert_eq!(request.program, FFMPEG);
        assert_eq!(
            request.args,
            vec![
                "-v".to_string(),
                "error".to_string(),
                "-i".to_string(),
                "/media/tone.flac".to_string(),
                "-vn".to_string(),
                "-ac".to_string(),
                "1".to_string(),
                "-ar".to_string(),
                "11025".to_string(),
                "-f".to_string(),
                "f32le".to_string(),
                "-".to_string(),
            ]
        );
    }

    #[test]
    fn quantisation_clamps_and_rounds() {
        assert_eq!(quantize(0.0), 0);
        assert_eq!(quantize(1.0), 255);
        assert_eq!(quantize(2.0), 255);
        assert_eq!(quantize(-1.0), 0);
        assert_eq!(quantize(f32::NAN), 0);
        assert_eq!(quantize(0.5), 128);
    }

    #[test]
    fn bucket_folding_takes_the_rms_per_bucket() {
        // 8 samples over 4 buckets: [0, .5, 1, .25] per bucket
        let peaks = fold_samples(&[0.0, 0.5, 1.0, 0.25, 0.0, 0.1, 0.9, 0.0], 8, 4);
        assert_eq!(
            peaks,
            vec![
                quantize(rms(&[0.0, 0.5])),
                quantize(rms(&[1.0, 0.25])),
                quantize(rms(&[0.0, 0.1])),
                quantize(rms(&[0.9, 0.0])),
            ]
        );
    }

    #[test]
    fn bucketizer_folds_streamed_chunks() {
        let mut folder = Bucketizer::new(4, 2);
        folder.push(&[0.0, 0.25]);
        folder.push_bytes(&[0.0f32.to_le_bytes(), 1.0f32.to_le_bytes()].concat());
        assert_eq!(
            folder.finish(),
            vec![quantize(rms(&[0.0, 0.25])), quantize(rms(&[0.0, 1.0]))]
        );
    }

    #[test]
    fn a_single_loud_sample_no_longer_masks_a_quiet_bucket() {
        // A lone 1.0 in an 8-sample bucket is RMS 0.35, not 1.0.
        let loud = fold_samples(&[1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], 8, 1);
        assert_eq!(loud, vec![quantize(0.3535534)]);
    }

    #[test]
    fn columns_average_instead_of_max_and_normalise_to_the_loudest() {
        let peaks = [0u8, 100, 200, 50, 10, 20];
        let columns = peaks_to_columns(&peaks, 3);
        // Means 50, 125, 15 -> normalised to max 125.
        assert!((columns[0] - 50.0 / 125.0).abs() < 1e-6, "{columns:?}");
        assert!((columns[1] - 1.0).abs() < 1e-6, "{columns:?}");
        assert!((columns[2] - 15.0 / 125.0).abs() < 1e-6, "{columns:?}");
    }

    #[test]
    fn empty_and_tiny_peaks_downsample_safely() {
        assert_eq!(peaks_to_columns(&[], 0), Vec::<f32>::new());
        assert_eq!(peaks_to_columns(&[], 3), vec![0.0, 0.0, 0.0]);
    }
}
