//! Session state and action dispatch.
//!
//! The engine performs no I/O. It owns the observable playback state and
//! reaches the outside world only through a [`Player`], a [`JobStore`] and a
//! [`Clock`]. One entry point, [`Engine::handle`], accepts a [`Command`] and
//! returns the resulting [`Event`]s.

use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use serde::Serialize;

use crate::action::{Action, MAX_RATE, MIN_RATE};
use crate::clock::{Clock, SystemClock};
use crate::config::EqConfig;
use crate::domain::{
    format_resume, round_two, Job, JobStatus, JobStore, NoopJobStore, QueueAddOutcome, QueueEntry,
    RecentEntry, ResumeDisplay, Silence, StoreError,
};
use crate::eq::{EqError, EqFilter, EqualizerSettings, PresetLibrary};
use crate::pedal::{
    Modifiers, PedalAction, PedalController, PedalEvent, PedalInput, PedalSource, PedalTransition,
};
use crate::player::{EndReason, Player, PlayerCommand, PlayerError};
use crate::silence::{self, DetectionError, NoopProcessRunner, ProcessRunner, ReduceError};
use crate::style::{resolve_style, EmptyStyleStore, StampKind, StyleAdminStore, StyleResolution};
use crate::time::{Millis, Secs};
use crate::timestamp::StampStyle;

/// The player's observable state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackState {
    Idle,
    Playing,
    Paused,
    Stopped,
    Ended,
}

impl fmt::Display for PlaybackState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Idle => "idle",
            Self::Playing => "playing",
            Self::Paused => "paused",
            Self::Stopped => "stopped",
            Self::Ended => "ended",
        };
        f.write_str(name)
    }
}

/// Everything a caller needs to render the session.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Status {
    pub path: Option<String>,
    pub state: PlaybackState,
    pub position_ms: f64,
    pub duration_ms: Option<f64>,
    pub rate: f64,
    pub volume: i64,
    pub muted: bool,
    pub loop_start_ms: Option<f64>,
    pub loop_end_ms: Option<f64>,
    pub silence_jump: bool,
    /// The active equaliser preset name.
    pub eq_preset: String,
    /// Whether the 15 equaliser bands are in the chain.
    pub eq_enabled: bool,
    /// Whether a band or filter was changed away from the preset/config.
    pub eq_modified: bool,
}

/// The order the queue is played in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueOrder {
    /// Insertion order, rowid ascending.
    Sequential,
    /// A random entry on every step.
    Random,
}

impl fmt::Display for QueueOrder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Sequential => "sequential",
            Self::Random => "random",
        })
    }
}

/// The queue as the session driver renders it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct QueueState {
    /// Every queued file in insertion order, with its current job status.
    pub entries: Vec<QueueEntry>,
    /// The current file's 1-based position, or `0` when it is not queued.
    pub position: usize,
    /// Entries after the current one, or the whole queue when none is current.
    pub remaining: usize,
    /// Sequential or random, so the two modes are visibly distinct.
    pub order: QueueOrder,
    /// Whether end-of-file advances to the next queued file.
    pub play_through: bool,
}

/// The resolved style for one requested kind, as the stamps overlay shows it.
///
/// This is the same shape `stenora ts --json` reports: the resolved style
/// plus where it came from and every fallback the resolver took.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StyleView {
    pub kind: StampKind,
    pub resolution: StyleResolution,
    pub position_ms: f64,
    /// Known clients for the form's "assign to client" cycle, when available.
    pub clients: Vec<crate::style::ClientOption>,
    /// The current job's client (the in-effect stamp context), if assigned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<crate::style::ClientOption>,
}

/// File-specific settings the protocol surface reads from the job record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobSettings {
    /// The selected client, used for style resolution.
    pub client_id: i64,
    /// The per-file OSD timecode offset, in milliseconds.
    pub timecode_diff_ms: i64,
    /// The per-file timestamp-style override; `0` means none.
    pub style_id: i64,
    /// The LibreOffice document linked to this file, or `""`.
    pub document: String,
}

/// A change a session driver should show or a script should consume.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
// `Styles` carries the full view (resolution + client list + current
// client); boxing it would churn every match site.
#[allow(clippy::large_enum_variant)]
pub enum Event {
    /// A file was loaded.
    File { path: String },
    /// Playback state changed.
    State { state: PlaybackState },
    /// Position changed, with the duration when known.
    Position {
        position_ms: f64,
        duration_ms: Option<f64>,
    },
    /// The enlarged time display toggled (the Writer `zoom` macro).
    TimeZoom { active: bool },
    /// The file's length became known.
    Duration { duration_ms: f64 },
    /// The playback rate changed.
    Rate { rate: f64 },
    /// Volume or mute changed.
    Volume { volume: i64, muted: bool },
    /// Loop points changed.
    Loop {
        start_ms: Option<f64>,
        end_ms: Option<f64>,
    },
    /// The silences registered for the current file, for detection or a list
    /// request.
    Silences { silences: Vec<Silence> },
    /// Background silence detection was dispatched for a file.
    SilenceDetectStarted { path: String },
    /// One silence was detected while a background run is still going.
    SilenceDetected { path: String, silence: Silence },
    /// A background silence detection finished; the summary lines are
    /// derived from `silences` by the presentation layer.
    SilenceDetectionFinished {
        path: String,
        silences: Vec<Silence>,
    },
    /// Automatic silence skipping was enabled or disabled.
    SilenceJump { enabled: bool },
    /// The queue contents, current position, order and play-through state.
    Queue {
        #[serde(flatten)]
        state: QueueState,
    },
    /// The complete equaliser state after a change.
    Equalizer {
        preset: String,
        enabled: bool,
        modified: bool,
        gains: Vec<f64>,
        high_pass: bool,
        low_pass: bool,
        notch: bool,
    },
    /// The available equaliser preset names.
    EqPresets { presets: Vec<String> },
    /// The recent-file list, newest first.
    Recent { entries: Vec<RecentEntry> },
    /// Decoded waveform peaks for a file (cache hit or fresh computation).
    Peaks { path: String, peaks: Vec<u8> },
    /// Playback automatically moved past a registered silence.
    SilenceSkip { from_ms: f64, to_ms: f64 },
    /// The file ended; `reason` is the player's reason string.
    Ended { reason: String },
    /// A non-fatal session error.
    Error { message: String },
    /// A non-fatal notice, for example a missing or unreadable foot pedal.
    Notice { message: String },
    /// The complete state, for an explicit status request.
    Status {
        #[serde(flatten)]
        status: Status,
    },
    /// The resolved timestamp style for one kind (the `:stamps` overlay).
    Styles { view: StyleView },
    /// A custom style row was created with this id.
    StyleCreated {
        style_type: crate::style::StyleType,
        style_id: i64,
    },
    /// A custom style row was deleted.
    StyleDeleted {
        style_type: crate::style::StyleType,
        style_id: i64,
    },
    /// The full client list (`:clients` overlay), ordered by id.
    Clients {
        clients: Vec<crate::style::ClientOption>,
    },
    /// A client was created with this id and (trimmed) name.
    ClientAdded { client_id: i64, name: String },
    /// A client was renamed.
    ClientRenamed { client_id: i64, name: String },
    /// A client was deleted; `detached` jobs and `detached_recents` recents
    /// now have a NULL client.
    ClientDeleted {
        client_id: i64,
        name: String,
        detached: usize,
        detached_recents: usize,
    },
    /// One file was assigned to a client.
    ClientAssigned {
        client_id: i64,
        name: String,
        path: String,
    },
    /// One file was unassigned (`Client_id -> NULL`).
    ClientUnassigned { path: String },
}

/// One input to the engine.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Open a local media file and start playing.
    Open(PathBuf),
    /// Dispatch one playback action.
    Action(Action),
    /// Drain asynchronous player observations.
    Poll,
    /// Emit the current status.
    Status,
    /// Emit the recent-file list for the panels.
    Recent,
    /// Select a timestamp-style override (the reference's `style_id_override`).
    /// `0` disables the override.
    SetStyleOverride(i64),
    /// Store or clear the LibreOffice document linked to the current job.
    /// The empty string clears the link.
    SetDocument(String),
    /// Dispatch the configured binding for a zero-based pedal slot, as the
    /// Writer `pedal1`…`pedal4` macros do.
    SyntheticPedal(usize),
    /// Persist background-computed waveform peaks for a file.
    StorePeaks {
        path: PathBuf,
        fingerprint: crate::domain::FileFingerprint,
        peaks: Vec<u8>,
    },
    /// Resolve and report the timestamp style for one kind.
    Styles { kind: StampKind },
    /// Clone-and-edit save: insert a new style row for `kind`'s stored type.
    ///
    /// When `use_now` is set, the session override is pointed at the new id
    /// (the reference's `timestamp<N>` semantics); when `assign_client` is
    /// set, that client's column is updated too.
    CreateStyle {
        kind: StampKind,
        style: StampStyle,
        use_now: bool,
        assign_client: Option<i64>,
    },
    /// Delete a custom style row (`Style_id > 0` only).
    DeleteStyle { kind: StampKind, style_id: i64 },
    /// List every client (`:clients` overlay).
    Clients,
    /// Create a client (stamp-context marker only).
    AddClient { name: String },
    /// Rename a client in place.
    RenameClient { client_id: i64, name: String },
    /// Delete a client, detaching its jobs.
    DeleteClient { client_id: i64 },
    /// Assign one or more files to a client (id or exact name token).
    /// A file with no job row is auto-created like a real job; each file is
    /// written independently and emits one event.
    AssignClient { client: String, files: Vec<PathBuf> },
    /// Unassign one or more files (`Client_id -> NULL`); each file emits one
    /// event and fails independently when it has no job row.
    UnassignJobs { files: Vec<PathBuf> },
    /// Finish the session, writing accumulated job statistics and the resume
    /// position. Safe to call more than once.
    Close,
}

/// Settings the session driver supplies from configuration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EngineSettings {
    /// `playback.max_recent`; `0` disables the recent list.
    pub recent_max: usize,
    /// `timestamps.time_display`, used for recent resume positions.
    pub resume_display: ResumeDisplay,
    /// `silence.min_duration_seconds`, the shortest gap detection reports.
    pub silence_min_seconds: i64,
    /// `silence.db_modifier`, applied to the measured mean volume.
    pub silence_db_modifier: i64,
    /// `silence.reduce_max_seconds`, the default cap for a reduced copy.
    pub silence_reduce_max_seconds: f64,
    /// `playback.pause_jump_seconds`: rewind this far on resume so the user
    /// hears a bit of context before continuing.
    pub pause_jump_seconds: f64,
}

impl Default for EngineSettings {
    fn default() -> Self {
        Self {
            recent_max: 0,
            resume_display: ResumeDisplay::Hours,
            silence_min_seconds: 5,
            silence_db_modifier: -3,
            silence_reduce_max_seconds: 0.5,
            pause_jump_seconds: 2.0,
        }
    }
}

/// The session state machine.
pub struct Engine<P: Player, S: JobStore = NoopJobStore, C: Clock = SystemClock> {
    player: P,
    store: S,
    clock: C,
    settings: EngineSettings,
    job: Option<JobSession>,
    media: Option<PathBuf>,
    state: PlaybackState,
    position: Millis,
    duration: Option<Millis>,
    rate: f64,
    volume: i64,
    muted: bool,
    loop_start: Option<Millis>,
    loop_end: Option<Millis>,
    /// The most recently dispatched action, whatever its source.
    last_action: Option<Action>,
    zoom_active: bool,
    silence_jump: bool,
    silences: Vec<Silence>,
    queue: Vec<QueueEntry>,
    /// Zero-based index of the current file in `queue`, when it is queued.
    queue_index: Option<usize>,
    /// End-of-file should advance to the next queued file.
    queue_play_through: bool,
    /// Advance in random order rather than insertion order.
    queue_random: bool,
    /// State for the deterministic random walk used by `queue-random`.
    random_state: u64,
    runner: Arc<Mutex<Box<dyn ProcessRunner>>>,
    /// The running background silence-detection job, if any. Results are
    /// only applied while the job's generation and path still match the
    /// loaded file, so a stale run can never register against a new file.
    silence_job: Option<SilenceJob>,
    silence_generation: u64,
    pedal: Option<AttachedPedal>,
    pedal_controller: Option<PedalController>,
    unbound_pedal_keys: HashSet<String>,
    eq: EqualizerSettings,
    eq_config: EqConfig,
    eq_presets: PresetLibrary,
    /// Read-write style store for `:stamps` display/creation. `None` resolves
    /// through the generated default, as `EmptyStyleStore` does.
    styles: Option<Box<dyn StyleAdminStore>>,
    /// Session style override used when no job is open (`0` = none).
    style_override: i64,
}

struct AttachedPedal {
    source: Box<dyn PedalSource>,
    controller: PedalController,
}

/// One background silence-detection run and the channel it reports on.
struct SilenceJob {
    generation: u64,
    path: PathBuf,
    cancel: Arc<AtomicBool>,
    receiver: mpsc::Receiver<SilenceJobMessage>,
}

enum SilenceJobMessage {
    Progress {
        generation: u64,
        path: PathBuf,
        silence: Silence,
    },
    Finished {
        generation: u64,
        path: PathBuf,
        result: Result<Vec<Silence>, SilenceJobError>,
    },
}

/// Why a background detection did not produce a registered set.
/// `Cancelled` is silent (the user already moved on); `Failed` is
/// reported once as a notice.
enum SilenceJobError {
    Failed(String),
    Cancelled,
}

/// Statistics accumulated during the current playback window.
///
/// Pauses and jumps are counted as they happen and merged into the stored job
/// when the window closes. Work time is measured from the monotonic clock at
/// the same boundaries, matching the reference's `active_time`; paused time is
/// included, as it is in the reference.
struct JobSession {
    record: Job,
    /// False until a successful load has written the row and its first recent
    /// entry. A failed load must not leave a phantom job behind.
    persisted: bool,
    pauses: i64,
    jump_fwd: i64,
    jump_bwd: i64,
    work_started_ms: Option<u64>,
}

impl JobSession {
    fn has_activity(&self) -> bool {
        self.work_started_ms.is_some() || self.pauses > 0 || self.jump_fwd > 0 || self.jump_bwd > 0
    }
}

impl<P: Player> Engine<P, NoopJobStore, SystemClock> {
    pub fn new(player: P, initial_volume: i64) -> Self {
        Self::with_jobs(
            player,
            initial_volume,
            NoopJobStore,
            SystemClock::new(),
            EngineSettings::default(),
        )
    }
}

impl<P: Player, S: JobStore, C: Clock> Engine<P, S, C> {
    /// Build an engine with a persistent job store and a controllable clock.
    pub fn with_jobs(
        player: P,
        initial_volume: i64,
        store: S,
        clock: C,
        settings: EngineSettings,
    ) -> Self {
        Self {
            player,
            store,
            clock,
            settings,
            job: None,
            media: None,
            state: PlaybackState::Idle,
            position: Millis::ZERO,
            duration: None,
            rate: 1.0,
            volume: initial_volume.clamp(0, 100),
            muted: false,
            loop_start: None,
            loop_end: None,
            last_action: None,
            zoom_active: false,
            silence_jump: false,
            silences: Vec::new(),
            queue: Vec::new(),
            queue_index: None,
            queue_play_through: false,
            queue_random: false,
            random_state: 0,
            runner: Arc::new(Mutex::new(
                Box::new(NoopProcessRunner) as Box<dyn ProcessRunner>
            )),
            silence_job: None,
            silence_generation: 0,
            pedal: None,
            pedal_controller: None,
            unbound_pedal_keys: HashSet::new(),
            eq: EqualizerSettings::default(),
            eq_config: EqConfig::default(),
            eq_presets: PresetLibrary::shipped(),
            styles: None,
            style_override: 0,
        }
    }

    /// Apply the `[eq]` configuration and the user's preset directory.
    ///
    /// The returned notices explain any user preset that could not be read or
    /// a configured default that does not exist. They do not stop the
    /// session.
    pub fn configure_equalizer(
        &mut self,
        config: EqConfig,
        presets: PresetLibrary,
        preset_notices: Vec<String>,
    ) -> Vec<String> {
        self.eq_config = config;
        self.eq_presets = presets;
        let (settings, notice) =
            EqualizerSettings::from_config(&self.eq_config, "", &self.eq_presets);
        self.eq = settings;
        let mut notices = preset_notices;
        if let Some(notice) = notice {
            notices.push(notice);
        }
        notices
    }

    /// Attach the external process runner used for silence detection and
    /// reduction. The real session installs [`SystemProcessRunner`]; unit tests
    /// install a scripted one.
    pub fn set_process_runner(&mut self, runner: impl ProcessRunner + 'static) {
        self.runner = Arc::new(Mutex::new(Box::new(runner) as Box<dyn ProcessRunner>));
    }

    /// Attach a pedal source and its binding policy.
    ///
    /// The engine polls the source on every [`Command::Poll`]; pedal events
    /// become ordinary [`Action`]s through the one dispatcher. A session with
    /// no pedal simply never calls this.
    pub fn attach_pedal(&mut self, source: Box<dyn PedalSource>, controller: PedalController) {
        self.pedal_controller = Some(controller.clone());
        self.pedal = Some(AttachedPedal { source, controller });
    }

    /// Attach only the binding policy. Writer's synthetic `pedalN` commands
    /// must use the configured bindings even when no physical pedal exists.
    pub fn attach_pedal_policy(&mut self, controller: PedalController) {
        self.pedal_controller = Some(controller);
    }

    /// Attach the read-write style store used by `:stamps` display and
    /// creation. Session surfaces pass a store already opened read-write
    /// (creating the database when missing); `stenora ts` never does.
    pub fn set_style_store(&mut self, styles: Box<dyn StyleAdminStore>) {
        self.styles = Some(styles);
    }

    /// The single engine entry point.
    pub fn handle(&mut self, command: Command) -> Result<Vec<Event>, EngineError> {
        match command {
            Command::Open(path) => self.open(path),
            Command::Action(action) => self.dispatch(action),
            Command::Poll => self.poll_all(),
            Command::Status => Ok(vec![Event::Status {
                status: self.status(),
            }]),
            Command::Recent => self.recent_list(),
            Command::SetStyleOverride(style_id) => self.set_style_override(style_id),
            Command::SetDocument(document) => self.set_document(document),
            Command::SyntheticPedal(index) => self.synthetic_pedal(index),
            Command::StorePeaks {
                path,
                fingerprint,
                peaks,
            } => self.store_peaks(path, fingerprint, peaks),
            Command::Styles { kind } => self.styles_view(kind),
            Command::CreateStyle {
                kind,
                style,
                use_now,
                assign_client,
            } => self.create_style(kind, style, use_now, assign_client),
            Command::DeleteStyle { kind, style_id } => self.delete_style(kind, style_id),
            Command::Clients => self.clients_view(),
            Command::AddClient { name } => self.add_client(name),
            Command::RenameClient { client_id, name } => self.rename_client(client_id, name),
            Command::DeleteClient { client_id } => self.delete_client(client_id),
            Command::AssignClient { client, files } => self.assign_client(client, files),
            Command::UnassignJobs { files } => self.unassign_jobs(files),
            Command::Close => self.close(),
        }
    }

    /// The file-specific settings the LibreOffice protocol needs from the
    /// current job.
    ///
    /// This is deliberately narrower than the whole row: the protocol should
    /// not be able to read or infer unrelated statistics through this accessor.
    pub fn current_job_settings(&self) -> Option<JobSettings> {
        self.job.as_ref().map(|session| JobSettings {
            client_id: session.record.client_id,
            timecode_diff_ms: session.record.timecode_diff,
            style_id: session.record.style_id,
            document: session.record.document.clone(),
        })
    }

    fn set_style_override(&mut self, style_id: i64) -> Result<Vec<Event>, EngineError> {
        if let Some(session) = self.job.as_mut() {
            session.record.style_id = style_id;
            self.persist_job()?;
        } else {
            self.style_override = style_id;
        }
        Ok(Vec::new())
    }

    /// The override and client the resolver should use for the current job.
    fn style_context(&self) -> (i64, Option<i64>) {
        match self.job.as_ref() {
            Some(session) => (
                session.record.style_id,
                (session.record.client_id != 0).then_some(session.record.client_id),
            ),
            None => (self.style_override, None),
        }
    }

    fn resolve_kind(&self, kind: StampKind) -> Result<StyleResolution, EngineError> {
        let (override_id, client_id) = self.style_context();
        let style_type = kind.style_type();
        match self.styles.as_deref() {
            Some(store) => Ok(resolve_style(store, style_type, override_id, client_id)?),
            None => Ok(resolve_style(
                &EmptyStyleStore,
                style_type,
                override_id,
                client_id,
            )?),
        }
    }

    fn styles_view(&self, kind: StampKind) -> Result<Vec<Event>, EngineError> {
        let resolution = self.resolve_kind(kind)?;
        let clients = self
            .styles
            .as_deref()
            .and_then(|store| store.list_clients().ok())
            .unwrap_or_default();
        // A dangling id (client deleted) finds nothing here, so the title
        // stays plain just like unassigned.
        let client = self.style_context().1.and_then(|id| {
            clients
                .iter()
                .find(|client| client.client_id == id)
                .cloned()
        });
        Ok(vec![Event::Styles {
            view: StyleView {
                kind,
                resolution,
                position_ms: self.position.as_f64(),
                clients,
                client,
            },
        }])
    }

    fn create_style(
        &mut self,
        kind: StampKind,
        style: StampStyle,
        use_now: bool,
        assign_client: Option<i64>,
    ) -> Result<Vec<Event>, EngineError> {
        let style_type = kind.style_type();
        let Some(store) = self.styles.as_mut() else {
            return Ok(vec![Event::Notice {
                message: "cannot create style: no database is attached to this session".to_string(),
            }]);
        };
        let new_id = match store.create_style(style_type, &style) {
            Ok(id) => id,
            Err(error) => {
                return Ok(vec![Event::Notice {
                    message: format!("create style refused: {error}"),
                }]);
            }
        };
        if let Some(client_id) = assign_client {
            if let Some(store) = self.styles.as_mut() {
                if let Err(error) = store.assign_client_style(client_id, style_type, new_id) {
                    return Ok(vec![
                        Event::StyleCreated {
                            style_type,
                            style_id: new_id,
                        },
                        Event::Notice {
                            message: format!("assign to client refused: {error}"),
                        },
                    ]);
                }
            }
        }
        if use_now {
            self.set_style_override(new_id)?;
        }
        let mut events = vec![Event::StyleCreated {
            style_type,
            style_id: new_id,
        }];
        events.push(Event::Notice {
            message: format!("created {style_type} style {new_id}"),
        });
        events.extend(self.styles_view(kind)?);
        Ok(events)
    }

    fn delete_style(&mut self, kind: StampKind, style_id: i64) -> Result<Vec<Event>, EngineError> {
        let style_type = kind.style_type();
        let Some(store) = self.styles.as_mut() else {
            return Ok(vec![Event::Notice {
                message: "cannot delete style: no database is attached to this session".to_string(),
            }]);
        };
        match store.delete_style(style_type, style_id) {
            Ok(()) => {}
            Err(error) => {
                return Ok(vec![Event::Notice {
                    message: format!("delete style refused: {error}"),
                }]);
            }
        }
        let mut events = vec![Event::StyleDeleted {
            style_type,
            style_id,
        }];
        events.extend(self.styles_view(kind)?);
        Ok(events)
    }

    fn clients_view(&self) -> Result<Vec<Event>, EngineError> {
        let clients = self
            .styles
            .as_deref()
            .and_then(|store| store.list_clients().ok())
            .unwrap_or_default();
        Ok(vec![Event::Clients { clients }])
    }

    fn client_name(&self, client_id: i64) -> Option<String> {
        self.styles
            .as_deref()
            .and_then(|store| store.list_clients().ok())
            .and_then(|clients| {
                clients
                    .into_iter()
                    .find(|client| client.client_id == client_id)
                    .map(|client| client.name)
            })
    }

    fn add_client(&mut self, name: String) -> Result<Vec<Event>, EngineError> {
        let added = {
            let Some(store) = self.styles.as_mut() else {
                return Ok(vec![Event::Notice {
                    message: "cannot add client: no database is attached to this session"
                        .to_string(),
                }]);
            };
            store.add_client(&name)
        };
        match added {
            Ok(client_id) => {
                let stored = name.trim().to_string();
                let mut events = vec![Event::ClientAdded {
                    client_id,
                    name: stored.clone(),
                }];
                events.push(Event::Notice {
                    message: format!("added client #{client_id} {stored}"),
                });
                events.extend(self.clients_view()?);
                Ok(events)
            }
            Err(error) => Ok(vec![Event::Notice {
                message: format!("add client refused: {error}"),
            }]),
        }
    }

    fn rename_client(&mut self, client_id: i64, name: String) -> Result<Vec<Event>, EngineError> {
        let renamed = {
            let Some(store) = self.styles.as_mut() else {
                return Ok(vec![Event::Notice {
                    message: "cannot rename client: no database is attached to this session"
                        .to_string(),
                }]);
            };
            store.rename_client(client_id, &name)
        };
        match renamed {
            Ok(()) => {
                let stored = name.trim().to_string();
                let mut events = vec![Event::ClientRenamed {
                    client_id,
                    name: stored,
                }];
                events.extend(self.clients_view()?);
                Ok(events)
            }
            Err(error) => Ok(vec![Event::Notice {
                message: format!("rename client refused: {error}"),
            }]),
        }
    }

    fn delete_client(&mut self, client_id: i64) -> Result<Vec<Event>, EngineError> {
        // Capture the name first (immutable borrow), then delete.
        let name = self.client_name(client_id).unwrap_or_default();
        let deleted = {
            let Some(store) = self.styles.as_mut() else {
                return Ok(vec![Event::Notice {
                    message: "cannot delete client: no database is attached to this session"
                        .to_string(),
                }]);
            };
            store.delete_client(client_id)
        };
        match deleted {
            Ok((detached, detached_recents)) => {
                // Keep the in-memory record in step with the detached row so
                // style resolution and the stamps title fall through.
                if let Some(session) = self.job.as_mut() {
                    if session.record.client_id == client_id {
                        session.record.client_id = 0;
                    }
                }
                let mut events = vec![Event::ClientDeleted {
                    client_id,
                    name,
                    detached,
                    detached_recents,
                }];
                events.extend(self.clients_view()?);
                Ok(events)
            }
            Err(error) => Ok(vec![Event::Notice {
                message: format!("delete client refused: {error}"),
            }]),
        }
    }

    fn assign_client(
        &mut self,
        client: String,
        files: Vec<PathBuf>,
    ) -> Result<Vec<Event>, EngineError> {
        // Resolve the token first (immutable borrow of the style store), then
        // write each file independently through the job store.
        let resolved = match self.styles.as_deref() {
            Some(store) => store.resolve_client(&client),
            None => {
                return Ok(vec![Event::Notice {
                    message: "cannot assign to client: no database is attached to this session"
                        .to_string(),
                }]);
            }
        };
        let client_id = match resolved {
            Ok(Some(id)) => id,
            Ok(None) => {
                let shown = client.trim().to_string();
                let display = if shown.parse::<i64>().is_ok() {
                    format!("#{shown}")
                } else {
                    format!("{shown:?}")
                };
                return Ok(vec![Event::Notice {
                    message: format!("assign to client refused: client {display} not found"),
                }]);
            }
            Err(error) => {
                return Ok(vec![Event::Notice {
                    message: format!("assign to client refused: {error}"),
                }]);
            }
        };
        let name = self.client_name(client_id).unwrap_or_default();
        let mut events = Vec::new();
        for path in &files {
            match self.store.assign_client_to_job(client_id, path) {
                Ok(()) => {
                    // Keep the current job's stamp context in step.
                    if let Some(session) = self.job.as_mut() {
                        if same_job(&session.record.audio_file, path) {
                            session.record.client_id = client_id;
                        }
                    }
                    events.push(Event::ClientAssigned {
                        client_id,
                        name: name.clone(),
                        path: path.display().to_string(),
                    });
                    events.push(Event::Notice {
                        message: format!(
                            "assigned #{client_id} {name} \u{2192} {}",
                            path.display()
                        ),
                    });
                }
                Err(error) => {
                    events.push(Event::Notice {
                        message: format!("assign refused for {}: {error}", path.display()),
                    });
                }
            }
        }
        Ok(events)
    }

    fn unassign_jobs(&mut self, files: Vec<PathBuf>) -> Result<Vec<Event>, EngineError> {
        if self.styles.is_none() {
            return Ok(vec![Event::Notice {
                message: "cannot unassign client: no database is attached to this session"
                    .to_string(),
            }]);
        }
        let mut events = Vec::new();
        for path in &files {
            match self.store.unassign_job(path) {
                Ok(()) => {
                    if let Some(session) = self.job.as_mut() {
                        if same_job(&session.record.audio_file, path) {
                            session.record.client_id = 0;
                        }
                    }
                    events.push(Event::ClientUnassigned {
                        path: path.display().to_string(),
                    });
                    events.push(Event::Notice {
                        message: format!("{} \u{2192} (unassigned)", path.display()),
                    });
                }
                Err(error) => {
                    events.push(Event::Notice {
                        message: format!("unassign refused for {}: {error}", path.display()),
                    });
                }
            }
        }
        Ok(events)
    }

    /// Store or clear the document paired with the current job.
    ///
    /// The reference updates its in-memory name even with nothing loaded but
    /// refuses to persist it. Stenora has no job to hold that name in that
    /// case, so it reports the refusal and leaves the database untouched.
    fn set_document(&mut self, document: String) -> Result<Vec<Event>, EngineError> {
        let Some(session) = self.job.as_mut() else {
            return Ok(vec![Event::Notice {
                message: "store filename refused: no media is loaded".to_string(),
            }]);
        };
        if session.record.document == document {
            return Ok(Vec::new());
        }

        session.record.document = document.clone();
        self.persist_job()?;

        let message = if document.is_empty() {
            "document unlinked".to_string()
        } else {
            format!("linked document: {document}")
        };
        Ok(vec![Event::Notice { message }])
    }

    /// The most recently dispatched action, whatever its source: keyboard,
    /// foot pedal, Writer request or synthetic Writer pedal.
    pub fn last_action(&self) -> Option<&Action> {
        self.last_action.as_ref()
    }

    /// The current observable state.
    pub fn status(&self) -> Status {
        Status {
            path: self.media.as_ref().map(|path| path.display().to_string()),
            state: self.state,
            position_ms: self.position.as_f64(),
            duration_ms: self.duration.map(Millis::as_f64),
            rate: self.rate,
            volume: self.volume,
            muted: self.muted,
            loop_start_ms: self.loop_start.map(Millis::as_f64),
            loop_end_ms: self.loop_end.map(Millis::as_f64),
            silence_jump: self.silence_jump,
            eq_preset: self.eq.preset.clone(),
            eq_enabled: self.eq.enabled,
            eq_modified: self.eq.is_modified(&self.eq_config, &self.eq_presets),
        }
    }

    fn open(&mut self, path: PathBuf) -> Result<Vec<Event>, EngineError> {
        // Prepare and load the new file before finalizing the previous job,
        // so a rejected file (for example a .txt) leaves the current session
        // untouched instead of closing it.
        let session = self.prepare_job(&path)?;
        // Silences are read before the load so a database failure cannot leave
        // a half-attached session, and before the player starts so automatic
        // skipping is armed from the first position update.
        let silences = self.store.silences(&path)?;
        // Cached peaks are shown instantly on reopen, invalidated when the
        // audio file's size/mtime fingerprint no longer matches.
        let cached_peaks = crate::peaks::fingerprint(&path)
            .and_then(|current| {
                self.store
                    .peaks(&path)
                    .ok()
                    .flatten()
                    .filter(|cached| cached.fingerprint == current)
            })
            .map(|cached| cached.peaks);
        // Load before attaching the job: a rejected file must not leave a
        // phantom record behind.
        self.player.load(&path)?;
        // The load succeeded, so closing the previous playback window now
        // records its statistics and resume position without misattributing
        // them to the new file. Any background detection for the previous
        // file is cancelled here too: its results must never register
        // against the new one.
        self.finalize_job(self.position)?;
        self.cancel_silence_job();
        self.job = Some(session);
        self.silences = silences;

        let mut events = vec![Event::File {
            path: path.display().to_string(),
        }];
        if let Some(peaks) = cached_peaks {
            events.push(Event::Peaks {
                path: path.display().to_string(),
                peaks,
            });
        }
        events.extend(self.start_loaded_file(&path)?);
        self.refresh_queue()?;
        self.locate_current_in_queue();
        events.extend(self.document_offer());
        Ok(events)
    }

    /// Persist background-computed peaks. The result is always cached, but only
    /// shown when it belongs to the current file: a stale result for a
    /// previously opened file is never drawn for the current one.
    fn store_peaks(
        &mut self,
        path: PathBuf,
        fingerprint: crate::domain::FileFingerprint,
        peaks: Vec<u8>,
    ) -> Result<Vec<Event>, EngineError> {
        self.store.replace_peaks(&path, fingerprint, &peaks)?;
        let current = self.media.as_ref().is_some_and(|media| media == &path);
        if current {
            Ok(vec![Event::Peaks {
                path: path.display().to_string(),
                peaks,
            }])
        } else {
            Ok(Vec::new())
        }
    }

    /// Tell the session whether the job has a usable linked document.
    ///
    /// The reference offers to open the document with a modal dialog and
    /// warns when it has disappeared. A foreground session has no dialog, so
    /// both outcomes become one notice the caller can show or act on.
    fn document_offer(&self) -> Option<Event> {
        let document = self
            .job
            .as_ref()
            .map(|session| session.record.document.as_str())
            .filter(|document| !document.is_empty())?;
        let path = document.strip_prefix("file://").unwrap_or(document);
        let message = if Path::new(path).is_file() {
            format!("linked document is available: {document}")
        } else {
            format!("linked document is missing: {document}")
        };
        Some(Event::Notice { message })
    }

    /// Load an existing job, or prepare a new one. A new row is only written
    /// after the player has accepted the file, matching the reference's
    /// "record after successful play" behaviour.
    fn prepare_job(&mut self, path: &Path) -> Result<JobSession, EngineError> {
        let existing = self.store.job(path)?;
        let created = existing.is_none();
        let record = existing.unwrap_or_else(|| Job::new(path.to_path_buf()));

        Ok(JobSession {
            record,
            persisted: !created,
            pauses: 0,
            jump_fwd: 0,
            jump_bwd: 0,
            work_started_ms: None,
        })
    }

    /// Load a file at the beginning and reset per-file playback state.
    fn start_file(&mut self, path: &Path) -> Result<Vec<Event>, EngineError> {
        self.player.load(path)?;
        self.start_loaded_file(path)
    }

    /// The part of [`Self::start_file`] that runs after the player accepted
    /// the file.
    fn start_loaded_file(&mut self, path: &Path) -> Result<Vec<Event>, EngineError> {
        self.media = Some(path.to_path_buf());
        self.state = PlaybackState::Playing;
        self.position = Millis::ZERO;
        self.duration = None;
        self.rate = 1.0;
        self.muted = false;
        self.loop_start = None;
        self.loop_end = None;
        // The reference unchecks the silence menu when playback stops or a new
        // file is opened.
        let silence_event = self.clear_silence_jump();

        self.player.execute(PlayerCommand::SetVolume(self.volume))?;
        self.player.execute(PlayerCommand::SetSpeed(self.rate))?;
        self.player.execute(PlayerCommand::SetMute(self.muted))?;
        self.player.execute(PlayerCommand::SetLoop {
            start: None,
            end: None,
        })?;

        // Restore this job's equaliser setting (or the configured default) and
        // put the resulting chain in place before the first position update.
        let persisted_before = self.job.as_ref().is_some_and(|session| session.persisted);
        let stored_eq = self
            .job
            .as_ref()
            .map(|session| session.record.eq_setting.clone())
            .unwrap_or_default();
        let (settings, eq_notice) =
            EqualizerSettings::from_setting(&self.eq_config, &stored_eq, &self.eq_presets);
        self.eq = settings;
        self.player
            .execute(PlayerCommand::SetAudioFilter(self.eq.filter_chain()))?;
        // A missing preset degrades to Default for this session but the
        // stored name is kept: a user preset may only be temporarily absent.
        let mut eq_changed = false;
        if eq_notice.is_none() {
            let encoded_eq = self.eq.encode_setting(&self.eq_config, &self.eq_presets);
            if let Some(session) = self.job.as_mut() {
                if session.record.eq_setting != encoded_eq {
                    session.record.eq_setting = encoded_eq;
                    eq_changed = true;
                }
            }
        }

        self.persist_new_job()?;
        if persisted_before && eq_changed {
            self.persist_job()?;
        }

        let now = self.clock.now_millis();
        if let Some(session) = self.job.as_mut() {
            session.work_started_ms = Some(now);
        }
        self.mark_in_progress()?;

        let mut events = vec![
            Event::State { state: self.state },
            self.position_event(),
            Event::Rate { rate: self.rate },
            Event::Volume {
                volume: self.volume,
                muted: self.muted,
            },
            self.loop_event(),
        ];
        events.extend(silence_event);
        events.push(self.eq_event());
        if let Some(message) = eq_notice {
            events.push(Event::Notice { message });
        }
        Ok(events)
    }

    /// Write a new job row and its `00:00` recent entry once playback starts.
    fn persist_new_job(&mut self) -> Result<(), EngineError> {
        let Some(session) = self.job.as_ref() else {
            return Ok(());
        };
        if session.persisted {
            return Ok(());
        }
        let record = session.record.clone();

        self.store.save_job(&record)?;
        let mut recent = RecentEntry::new(&record.audio_file, "00:00");
        recent.client_id = record.client_id;
        self.store
            .record_recent(&recent, self.settings.recent_max)?;
        if let Some(session) = self.job.as_mut() {
            session.persisted = true;
        }
        Ok(())
    }

    /// Move a new job to "in progress" on its first play.
    ///
    /// Finished and invoiced jobs are never dragged backwards.
    fn mark_in_progress(&mut self) -> Result<(), EngineError> {
        let Some(session) = self.job.as_ref() else {
            return Ok(());
        };
        if session.record.status != JobStatus::Loaded {
            return Ok(());
        }
        if let Some(session) = self.job.as_mut() {
            session.record.status = JobStatus::InProgress;
        }
        self.persist_job()
    }

    fn close(&mut self) -> Result<Vec<Event>, EngineError> {
        self.cancel_silence_job();
        self.finalize_job(self.position)?;
        self.job = None;
        Ok(Vec::new())
    }

    fn persist_job(&mut self) -> Result<(), EngineError> {
        let record = match self.job.as_ref() {
            Some(session) if session.persisted => session.record.clone(),
            _ => return Ok(()),
        };
        self.store.save_job(&record)?;
        Ok(())
    }

    /// Merge the current playback window into the stored job.
    ///
    /// `position` is the resume point recorded in `Recent`. Work time is only
    /// counted once per window; after the merge the window is closed, so
    /// calling this again adds nothing.
    fn finalize_job(&mut self, position: Millis) -> Result<(), EngineError> {
        let Some(session) = self.job.as_ref() else {
            return Ok(());
        };
        if !session.persisted || !session.has_activity() {
            return Ok(());
        }

        let now = self.clock.now_millis();
        let active_seconds = session
            .work_started_ms
            .map(|started| now.saturating_sub(started) as f64 / 1000.0)
            .unwrap_or(0.0);

        let mut record = session.record.clone();
        record.work_time = round_two(record.work_time + active_seconds);
        record.pause = record.pause.saturating_add(session.pauses);
        record.jump_fwd = record.jump_fwd.saturating_add(session.jump_fwd);
        record.jump_bwd = record.jump_bwd.saturating_add(session.jump_bwd);
        if let Some(duration) = self.duration {
            record.run_time = whole_seconds(duration);
        }
        record.level = record.compute_level();

        self.store.save_job(&record)?;
        // The reference records any position greater than zero, including
        // positions that truncate to `00:00`; that replaces the opening entry
        // rather than adding a duplicate.
        if position.as_f64() > 0.0 {
            let mut recent = RecentEntry::new(
                &record.audio_file,
                format_resume(position, self.settings.resume_display),
            );
            recent.client_id = record.client_id;
            self.store
                .record_recent(&recent, self.settings.recent_max)?;
        }

        let session = self.job.as_mut().expect("checked above");
        session.record = record;
        session.pauses = 0;
        session.jump_fwd = 0;
        session.jump_bwd = 0;
        session.work_started_ms = None;
        Ok(())
    }

    fn dispatch(&mut self, action: Action) -> Result<Vec<Event>, EngineError> {
        self.last_action = Some(action.clone());
        match action {
            Action::Play => self.play(),
            Action::Pause => self.pause(),
            Action::PlayPause => match self.state {
                PlaybackState::Playing => self.pause(),
                PlaybackState::Paused => self.play(),
                PlaybackState::Stopped | PlaybackState::Ended => self.play(),
                PlaybackState::Idle => Err(EngineError::NoFile),
            },
            Action::Stop => self.stop(),
            Action::Seek { position } => self.seek(position),
            Action::SeekStart => self.seek(Millis::ZERO),
            Action::SeekEnd => self.seek_end(),
            Action::SeekPercent { percent } => self.seek_percent(percent),
            Action::Jump { by } => self.jump(by),
            Action::JumpPercent { percent } => self.jump_percent(percent),
            Action::StepFrame { forward } => self.step_frame(forward),
            Action::SetRate { rate } => self.set_rate(rate),
            Action::AdjustRate { delta } => self.set_rate(self.rate + delta),
            Action::SetVolume { volume } => self.set_volume(volume),
            Action::AdjustVolume { delta } => self.set_volume(self.volume + delta),
            Action::SetMute { muted } => self.set_mute(muted),
            Action::ToggleMute => self.set_mute(!self.muted),
            Action::SetLoop { start, end } => self.set_loop(start, end),
            Action::MarkLoopStart => self.mark_loop_start(),
            Action::MarkLoopEnd => self.mark_loop_end(),
            Action::InstantLoop { seconds } => self.instant_loop(seconds),
            Action::ClearLoop => self.clear_loop(),
            Action::ToggleZoom => self.toggle_zoom(),
            Action::MarkFinished => self.mark_finished(),
            Action::DetectSilences {
                min_seconds,
                db_modifier,
            } => self.detect_silences(min_seconds, db_modifier),
            Action::ListSilences => self.list_silences(),
            Action::PreviousSilence => self.jump_to_silence(true),
            Action::NextSilence => self.jump_to_silence(false),
            Action::JumpToSilence { index } => self.jump_to_silence_index(index),
            Action::SetSilenceJump { enabled } => self.set_silence_jump(enabled),
            Action::ToggleSilenceJump => self.set_silence_jump(!self.silence_jump),
            Action::ReduceSilences { max_seconds } => self.reduce_silences(max_seconds),
            Action::SetEqualizer { enabled } => self.set_equalizer_enabled(enabled),
            Action::ToggleEqualizer => self.set_equalizer_enabled(!self.eq.enabled),
            Action::SelectEqPreset { name } => self.select_eq_preset(name),
            Action::ListEqPresets => Ok(vec![Event::EqPresets {
                presets: self.eq_presets.names(),
            }]),
            Action::SetEqGain { band, gain } => self.set_eq_gain(band, gain),
            Action::AdjustEqGain { band, delta } => self.adjust_eq_gain(band, delta),
            Action::SetEqFilter { filter, enabled } => self.set_eq_filter(filter, enabled),
            Action::ToggleEqFilter { filter } => self.toggle_eq_filter(filter),
            Action::QueueAdd { paths } => self.queue_add(paths),
            Action::QueueList => self.queue_list(),
            Action::QueueRemove { path } => self.queue_remove(path),
            Action::QueueClear => self.queue_clear(),
            Action::QueueNext => self.queue_step(true),
            Action::QueuePrevious => self.queue_step(false),
            Action::QueuePlay => self.queue_play(false),
            Action::QueueRandom => self.queue_play(true),
            Action::DeleteJob { path } => self.delete_job(path),
        }
    }

    fn play(&mut self) -> Result<Vec<Event>, EngineError> {
        let path = self.media.clone().ok_or(EngineError::NoFile)?;
        let mut events = Vec::new();

        if matches!(
            self.state,
            PlaybackState::Stopped | PlaybackState::Ended | PlaybackState::Idle
        ) {
            return self.start_file(&path);
        }

        if self.state == PlaybackState::Paused && self.settings.pause_jump_seconds > 0.0 {
            let rewind = Secs::new(self.settings.pause_jump_seconds).as_millis().as_f64();
            let target = Millis::new((self.position.as_f64() - rewind).max(0.0));
            events.extend(self.seek(target)?);
        }

        self.player.execute(PlayerCommand::SetPause(false))?;
        self.state = PlaybackState::Playing;
        events.push(Event::State { state: self.state });
        Ok(events)
    }

    fn pause(&mut self) -> Result<Vec<Event>, EngineError> {
        if self.state != PlaybackState::Playing {
            return Ok(vec![Event::State { state: self.state }]);
        }
        self.player.execute(PlayerCommand::SetPause(true))?;
        self.state = PlaybackState::Paused;
        if let Some(session) = self.job.as_mut() {
            session.pauses += 1;
        }
        Ok(vec![Event::State { state: self.state }])
    }

    fn stop(&mut self) -> Result<Vec<Event>, EngineError> {
        if !matches!(self.state, PlaybackState::Playing | PlaybackState::Paused) {
            return Ok(vec![Event::State { state: self.state }]);
        }

        let resume_position = self.position;
        self.player.execute(PlayerCommand::Stop)?;
        self.cancel_silence_job();
        self.player.execute(PlayerCommand::SetLoop {
            start: None,
            end: None,
        })?;
        // Write the record while the position still means "where the user
        // stopped"; the session clock resets below.
        self.finalize_job(resume_position)?;

        self.state = PlaybackState::Stopped;
        self.position = Millis::ZERO;
        self.loop_start = None;
        self.loop_end = None;
        let silence_event = self.clear_silence_jump();

        let mut events = vec![
            Event::State { state: self.state },
            self.position_event(),
            self.loop_event(),
        ];
        events.extend(silence_event);
        Ok(events)
    }

    fn jump(&mut self, by: Secs) -> Result<Vec<Event>, EngineError> {
        let target = Millis::new(self.position.as_f64() + by.as_millis().as_f64());
        let events = self.seek(target)?;
        if let Some(session) = self.job.as_mut() {
            if by.as_f64() > 0.0 {
                session.jump_fwd += 1;
            } else if by.as_f64() < 0.0 {
                session.jump_bwd += 1;
            }
        }
        Ok(events)
    }

    fn seek(&mut self, target: Millis) -> Result<Vec<Event>, EngineError> {
        let mut events = Vec::new();
        if self.state == PlaybackState::Ended {
            // Seeking after the end is a normal transcription move; reload
            // the file rather than leaving the control surface broken.
            events.extend(self.play()?);
        } else {
            self.ensure_loaded()?;
        }
        let target = self.clamp_to_duration(target);
        self.player.execute(PlayerCommand::SeekAbsolute(target))?;
        self.position = target;
        events.push(self.position_event());
        Ok(events)
    }

    /// Seek to the end once the duration is known.
    ///
    /// Duration is only known after the player reports it; before that a
    /// notice is clearer than a seek to an arbitrary position.
    fn seek_end(&mut self) -> Result<Vec<Event>, EngineError> {
        match self.duration {
            Some(duration) => self.seek(duration),
            None => {
                self.ensure_loaded()?;
                Ok(vec![Event::Notice {
                    message: "cannot seek to the end: the file length is not known yet".to_string(),
                }])
            }
        }
    }

    /// Seek to an absolute percentage of the known duration.
    fn seek_percent(&mut self, percent: f64) -> Result<Vec<Event>, EngineError> {
        match self.duration {
            Some(duration) => {
                let target = Millis::new(duration.as_f64() * percent / 100.0);
                self.seek(target)
            }
            None => {
                self.ensure_loaded()?;
                Ok(vec![Event::Notice {
                    message: "cannot seek by percentage: the file length is not known yet"
                        .to_string(),
                }])
            }
        }
    }

    /// Jump by a signed percentage of the known duration.
    fn jump_percent(&mut self, percent: f64) -> Result<Vec<Event>, EngineError> {
        match self.duration {
            Some(duration) => self.jump(Secs::new(duration.as_secs().as_f64() * percent / 100.0)),
            None => {
                self.ensure_loaded()?;
                Ok(vec![Event::Notice {
                    message: "cannot jump by percentage: the file length is not known yet"
                        .to_string(),
                }])
            }
        }
    }

    /// Step one video frame using the reference's 25 fps fallback.
    fn step_frame(&mut self, forward: bool) -> Result<Vec<Event>, EngineError> {
        const FRAME_MS: f64 = 1000.0 / 25.0;
        let offset = if forward { FRAME_MS } else { -FRAME_MS };
        self.seek(Millis::new(self.position.as_f64() + offset))
    }

    fn set_rate(&mut self, rate: f64) -> Result<Vec<Event>, EngineError> {
        if !rate.is_finite() || !(MIN_RATE..=MAX_RATE).contains(&rate) {
            return Err(EngineError::InvalidRate { rate });
        }
        self.player.execute(PlayerCommand::SetSpeed(rate))?;
        self.rate = rate;
        Ok(vec![Event::Rate { rate: self.rate }])
    }

    fn set_volume(&mut self, volume: i64) -> Result<Vec<Event>, EngineError> {
        self.volume = volume.clamp(0, 100);
        self.player.execute(PlayerCommand::SetVolume(self.volume))?;
        Ok(vec![Event::Volume {
            volume: self.volume,
            muted: self.muted,
        }])
    }

    fn set_mute(&mut self, muted: bool) -> Result<Vec<Event>, EngineError> {
        self.muted = muted;
        self.player.execute(PlayerCommand::SetMute(muted))?;
        Ok(vec![Event::Volume {
            volume: self.volume,
            muted: self.muted,
        }])
    }

    fn set_equalizer_enabled(&mut self, enabled: bool) -> Result<Vec<Event>, EngineError> {
        self.eq.enabled = enabled;
        self.apply_equalizer()?;
        self.store_eq_setting()?;
        Ok(vec![self.eq_event()])
    }

    fn select_eq_preset(&mut self, name: String) -> Result<Vec<Event>, EngineError> {
        let notice = self.eq.select_preset(&name, &self.eq_presets);
        // Selecting a preset is how the reference activates the equaliser;
        // enable the bands so the chosen shape is actually heard.
        self.eq.enabled = true;
        self.apply_equalizer()?;
        if notice.is_none() {
            self.store_eq_setting()?;
        }
        let mut events = vec![self.eq_event()];
        if let Some(message) = notice {
            events.push(Event::Notice { message });
        }
        Ok(events)
    }

    fn toggle_eq_filter(&mut self, filter: EqFilter) -> Result<Vec<Event>, EngineError> {
        self.eq.toggle_filter(filter);
        self.apply_equalizer()?;
        self.store_eq_setting()?;
        Ok(vec![self.eq_event()])
    }

    fn set_eq_gain(&mut self, band: usize, gain: f64) -> Result<Vec<Event>, EngineError> {
        self.eq.set_gain(band, gain)?;
        self.apply_equalizer()?;
        self.store_eq_setting()?;
        Ok(vec![self.eq_event()])
    }

    fn adjust_eq_gain(&mut self, band: usize, delta: f64) -> Result<Vec<Event>, EngineError> {
        self.eq.adjust_gain(band, delta)?;
        self.apply_equalizer()?;
        self.store_eq_setting()?;
        Ok(vec![self.eq_event()])
    }

    fn set_eq_filter(
        &mut self,
        filter: EqFilter,
        enabled: bool,
    ) -> Result<Vec<Event>, EngineError> {
        self.eq.set_filter(filter, enabled);
        self.apply_equalizer()?;
        self.store_eq_setting()?;
        Ok(vec![self.eq_event()])
    }

    /// Replace the player's audio filter chain after a live change.
    ///
    /// mpv may briefly interrupt audio while it rebuilds the chain.
    fn apply_equalizer(&mut self) -> Result<(), EngineError> {
        self.player
            .execute(PlayerCommand::SetAudioFilter(self.eq.filter_chain()))?;
        Ok(())
    }

    /// Persist the live equaliser state in the current job's `Eq_setting`.
    fn store_eq_setting(&mut self) -> Result<(), EngineError> {
        let encoded = self.eq.encode_setting(&self.eq_config, &self.eq_presets);
        let changed = match self.job.as_mut() {
            Some(session) if session.record.eq_setting != encoded => {
                session.record.eq_setting = encoded;
                true
            }
            _ => false,
        };
        if changed {
            self.persist_job()?;
        }
        Ok(())
    }

    fn eq_event(&self) -> Event {
        Event::Equalizer {
            preset: self.eq.preset.clone(),
            enabled: self.eq.enabled,
            modified: self.eq.is_modified(&self.eq_config, &self.eq_presets),
            gains: self.eq.gains.to_vec(),
            high_pass: self.eq.high_pass.enabled,
            low_pass: self.eq.low_pass.enabled,
            notch: self.eq.notch.enabled,
        }
    }

    fn set_loop(&mut self, start: Millis, end: Millis) -> Result<Vec<Event>, EngineError> {
        self.ensure_loaded()?;
        if end <= start {
            return Err(EngineError::InvalidLoop { start, end });
        }
        if let Some(duration) = self.duration {
            if end > duration {
                return Err(EngineError::LoopPastEnd { end, duration });
            }
        }

        self.player.execute(PlayerCommand::SetLoop {
            start: Some(start),
            end: Some(end),
        })?;
        self.loop_start = Some(start);
        self.loop_end = Some(end);
        Ok(vec![self.loop_event()])
    }

    fn mark_loop_start(&mut self) -> Result<Vec<Event>, EngineError> {
        self.ensure_loaded()?;
        self.loop_start = Some(self.position);
        self.loop_end = None;
        self.player.execute(PlayerCommand::SetLoop {
            start: None,
            end: None,
        })?;
        Ok(vec![self.loop_event()])
    }

    fn mark_loop_end(&mut self) -> Result<Vec<Event>, EngineError> {
        self.ensure_loaded()?;
        let start = self.loop_start.ok_or(EngineError::LoopStartMissing)?;
        let end = self.position;
        if end <= start {
            return Err(EngineError::InvalidLoop { start, end });
        }
        self.player.execute(PlayerCommand::SetLoop {
            start: Some(start),
            end: Some(end),
        })?;
        self.loop_end = Some(end);
        Ok(vec![self.loop_event()])
    }

    /// The reference's instant loop: mark the last `seconds` and replay it, or
    /// clear the loop if one is already active.
    fn instant_loop(&mut self, seconds: Secs) -> Result<Vec<Event>, EngineError> {
        self.ensure_loaded()?;
        // A completed loop is cancelled; a pending loop-start mark is replaced
        // by the instant loop's own points.
        if self.loop_end.is_some() {
            return self.clear_loop();
        }

        let end = self.position;
        let start = Millis::new((end.as_f64() - seconds.as_millis().as_f64()).max(0.0));
        if end <= start {
            return Ok(vec![Event::Notice {
                message: "instant loop needs a position greater than zero".to_string(),
            }]);
        }

        self.set_loop(start, end)?;
        let mut events = vec![self.loop_event()];
        events.extend(self.seek(start)?);
        Ok(events)
    }

    fn clear_loop(&mut self) -> Result<Vec<Event>, EngineError> {
        self.loop_start = None;
        self.loop_end = None;
        self.player.execute(PlayerCommand::SetLoop {
            start: None,
            end: None,
        })?;
        Ok(vec![self.loop_event()])
    }

    /// Toggle the enlarged time display. The reference shows its zoom window
    /// even with nothing loaded, so this is not transport-guarded.
    fn toggle_zoom(&mut self) -> Result<Vec<Event>, EngineError> {
        self.zoom_active = !self.zoom_active;
        Ok(vec![Event::TimeZoom {
            active: self.zoom_active,
        }])
    }

    /// Mark the current job finished. An invoiced job is never moved backwards.
    /// Removing it from the queue belongs to the queue ticket.
    fn mark_finished(&mut self) -> Result<Vec<Event>, EngineError> {
        let Some(session) = self.job.as_ref() else {
            return Ok(vec![Event::Notice {
                message: "mark finished refused: no media is loaded".to_string(),
            }]);
        };
        let audio_file = session.record.audio_file.clone();
        let path = audio_file.display().to_string();
        if session.record.status == JobStatus::Invoiced {
            return Ok(vec![Event::Notice {
                message: format!("mark finished refused: {path} is already invoiced"),
            }]);
        }
        if session.record.status == JobStatus::Finished {
            return Ok(Vec::new());
        }

        if let Some(session) = self.job.as_mut() {
            session.record.status = JobStatus::Finished;
        }
        self.persist_job()?;
        // The reference's Mark as Finished also removes the job from the
        // queue, so a finished job is not offered by a later play-through.
        let removed = self.store.remove_from_queue(&audio_file)?;
        let mut events = vec![Event::Notice {
            message: format!("marked finished: {path}"),
        }];
        if removed > 0 {
            self.refresh_queue()?;
            self.queue_index = None;
            events.push(self.queue_event());
        }
        Ok(events)
    }

    /// Dispatch silence detection to a background thread and return at
    /// once, so playback and the TUI stay responsive while ffmpeg runs.
    /// Each silence is reported through [`Command::Poll`] as it is found
    /// and the finished run replaces the registered set in one step; a
    /// failed run registers nothing. A second invocation while one is
    /// running is refused with a notice.
    fn detect_silences(
        &mut self,
        min_seconds: Option<i64>,
        db_modifier: Option<i64>,
    ) -> Result<Vec<Event>, EngineError> {
        let path = self.media.clone().ok_or(EngineError::NoFile)?;
        if let Some(job) = &self.silence_job {
            return Ok(vec![Event::Notice {
                message: format!(
                    "silence detection already running for {}; wait for it to finish",
                    job.path.display()
                ),
            }]);
        }

        self.silence_generation += 1;
        let generation = self.silence_generation;
        let cancel = Arc::new(AtomicBool::new(false));
        let (sender, receiver) = mpsc::channel();
        let path_for_thread = path.clone();
        let runner = Arc::clone(&self.runner);
        let min_seconds = min_seconds.unwrap_or(self.settings.silence_min_seconds);
        let db_modifier = db_modifier.unwrap_or(self.settings.silence_db_modifier);
        let cancel_for_thread = Arc::clone(&cancel);
        let spawn = std::thread::Builder::new()
            .name("stenora-silence-detect".to_string())
            .spawn(move || {
                let result = {
                    let mut guard = runner
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    silence::detect_silences_with_progress(
                        &path_for_thread,
                        min_seconds,
                        db_modifier,
                        guard.as_mut(),
                        &cancel_for_thread,
                        &mut |found| {
                            let _ = sender.send(SilenceJobMessage::Progress {
                                generation,
                                path: path_for_thread.clone(),
                                silence: found,
                            });
                        },
                    )
                    .map_err(|error| match error {
                        crate::silence::DetectionError::Cancelled => SilenceJobError::Cancelled,
                        other => SilenceJobError::Failed(other.to_string()),
                    })
                };
                let _ = sender.send(SilenceJobMessage::Finished {
                    generation,
                    path: path_for_thread,
                    result,
                });
            });
        if let Err(error) = spawn {
            return Ok(vec![Event::Notice {
                message: format!(
                    "silence detection failed: cannot start background thread: {error}"
                ),
            }]);
        }
        self.silence_job = Some(SilenceJob {
            generation,
            path: path.clone(),
            cancel,
            receiver,
        });
        Ok(vec![Event::SilenceDetectStarted {
            path: path.display().to_string(),
        }])
    }

    /// Cancel the running detection, if any. The worker may still finish
    /// its current ffmpeg pass, but its generation no longer matches, so
    /// `poll_silence_job` ignores everything it reports.
    fn cancel_silence_job(&mut self) {
        if let Some(job) = self.silence_job.take() {
            job.cancel.store(true, Ordering::Relaxed);
            self.silence_generation += 1;
        }
    }

    /// Drain finished or in-progress background detection reports.
    ///
    /// Only reports whose generation still matches the running job and
    /// whose path is still the loaded file are applied; stale reports
    /// from a cancelled run are dropped without touching the store.
    fn poll_silence_job(&mut self) -> Result<Vec<Event>, EngineError> {
        let mut events = Vec::new();
        // Take the receiver out so the loop can borrow the job immutably
        // while still mutating engine state for finished runs.
        let Some(job) = self.silence_job.take() else {
            return Ok(events);
        };
        let mut finished = false;
        loop {
            match job.receiver.try_recv() {
                Ok(message) => match message {
                    SilenceJobMessage::Progress {
                        generation,
                        path,
                        silence,
                    } => {
                        if generation == job.generation && self.media.as_ref() == Some(&path) {
                            events.push(Event::SilenceDetected {
                                path: path.display().to_string(),
                                silence,
                            });
                        }
                    }
                    SilenceJobMessage::Finished {
                        generation,
                        path,
                        result,
                    } => {
                        finished = true;
                        if generation != job.generation || self.media.as_ref() != Some(&path) {
                            break;
                        }
                        match result {
                            Ok(detected) => match self.store.replace_silences(&path, &detected) {
                                Ok(()) => {
                                    self.silences = detected.clone();
                                    events.push(Event::SilenceDetectionFinished {
                                        path: path.display().to_string(),
                                        silences: detected,
                                    });
                                    if self.silences.is_empty() {
                                        events.push(Event::Notice {
                                            message: format!(
                                                "no silences detected in {} (minimum length {} s)",
                                                path.display(),
                                                self.settings.silence_min_seconds
                                            ),
                                        });
                                    }
                                }
                                Err(error) => {
                                    events.push(Event::Notice {
                                        message: format!("silence detection failed: {error}"),
                                    });
                                }
                            },
                            Err(SilenceJobError::Cancelled) => {}
                            Err(SilenceJobError::Failed(message)) => {
                                events.push(Event::Notice {
                                    message: format!("silence detection failed: {message}"),
                                });
                            }
                        }
                        break;
                    }
                },
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    finished = true;
                    // The worker vanished without a Finished report (for
                    // example it panicked): say so once instead of leaving
                    // the user waiting forever.
                    if self.media.as_ref() == Some(&job.path) {
                        events.push(Event::Notice {
                            message:
                                "silence detection failed: background worker exited unexpectedly"
                                    .to_string(),
                        });
                    }
                    break;
                }
            }
        }
        if !finished {
            self.silence_job = Some(job);
        }
        Ok(events)
    }

    fn list_silences(&mut self) -> Result<Vec<Event>, EngineError> {
        let path = self.media.clone().ok_or(EngineError::NoFile)?;
        if self.silences.is_empty() {
            return Ok(vec![no_registered_silences(&path)]);
        }
        Ok(vec![Event::Silences {
            silences: self.silences.clone(),
        }])
    }

    /// Jump to the reference's target for the previous (`backwards`) or next
    /// silence. An empty set and "nothing in that direction" are notices, not
    /// failures.
    fn jump_to_silence(&mut self, backwards: bool) -> Result<Vec<Event>, EngineError> {
        // Seeking after the end reloads the file inside `seek`; every other
        // non-playing state is refused there as usual.
        if self.state != PlaybackState::Ended {
            self.ensure_loaded()?;
        }
        let path = self.media.clone().ok_or(EngineError::NoFile)?;
        if self.silences.is_empty() {
            return Ok(vec![no_registered_silences(&path)]);
        }

        let target = if backwards {
            previous_silence_target(&self.silences, self.position)
        } else {
            next_silence_target(&self.silences, self.position)
        };
        match target {
            Some(target) => self.seek(target),
            None => Ok(vec![Event::Notice {
                message: if backwards {
                    "no previous silence found".to_string()
                } else {
                    "no next silence found".to_string()
                },
            }]),
        }
    }

    /// Jump to one row of the registered list, as the reference's silence
    /// list does on a double click. `index` is 1-based and the list is ordered
    /// by jump point, the same order the list panel shows.
    fn jump_to_silence_index(&mut self, index: usize) -> Result<Vec<Event>, EngineError> {
        if self.state != PlaybackState::Ended {
            self.ensure_loaded()?;
        }
        let path = self.media.clone().ok_or(EngineError::NoFile)?;
        if self.silences.is_empty() {
            return Ok(vec![no_registered_silences(&path)]);
        }
        let Some(silence) = self.silences.get(index.saturating_sub(1)) else {
            return Ok(vec![Event::Notice {
                message: format!(
                    "no silence {index}; {} registered for {}",
                    self.silences.len(),
                    path.display()
                ),
            }]);
        };
        self.seek(silence.jump_target())
    }

    /// Enable or disable automatic silence skipping.
    ///
    /// The reference refuses to enable it when no silences are registered and
    /// tells the user to run detection first.
    fn set_silence_jump(&mut self, enabled: bool) -> Result<Vec<Event>, EngineError> {
        if enabled && self.silences.is_empty() {
            self.silence_jump = false;
            return Ok(vec![Event::Notice {
                message: "no silences have been registered; run `silence-detect` first".to_string(),
            }]);
        }
        self.silence_jump = enabled;
        Ok(vec![Event::SilenceJump { enabled }])
    }

    fn clear_silence_jump(&mut self) -> Option<Event> {
        self.silence_jump.then(|| {
            self.silence_jump = false;
            Event::SilenceJump { enabled: false }
        })
    }

    /// Write a reduced copy of the current file. The original is only an
    /// input to sox; the output is always a new `_reduced` file.
    fn reduce_silences(&mut self, max_seconds: Option<Secs>) -> Result<Vec<Event>, EngineError> {
        let path = self.media.clone().ok_or(EngineError::NoFile)?;
        let max = max_seconds
            .map(Secs::as_f64)
            .unwrap_or(self.settings.silence_reduce_max_seconds);
        let output = {
            let mut guard = self
                .runner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            silence::reduce_silences(&path, max, guard.as_mut())?
        };
        Ok(vec![Event::Notice {
            message: format!(
                "reduced copy written: {} (original {} untouched)",
                output.display(),
                path.display()
            ),
        }])
    }

    /// Add files to the queue. The reference's dialog adds existing media
    /// files; with no argument the current file is added, which makes the
    /// command usable from a pedal binding.
    fn queue_add(&mut self, paths: Vec<PathBuf>) -> Result<Vec<Event>, EngineError> {
        let paths = if paths.is_empty() {
            self.media.iter().cloned().collect()
        } else {
            paths
        };
        if paths.is_empty() {
            return Ok(vec![Event::Notice {
                message: "queue-add needs a file, and no media is loaded".to_string(),
            }]);
        }

        let mut added = 0usize;
        let mut duplicates = 0usize;
        let mut full = 0usize;
        for path in paths {
            let path = canonical_or_original(&path);
            match self.store.add_to_queue(&path)? {
                QueueAddOutcome::Added => added += 1,
                QueueAddOutcome::Duplicate => duplicates += 1,
                QueueAddOutcome::Full => full += 1,
            }
        }
        self.refresh_queue()?;
        self.locate_current_in_queue();

        let mut message = if added == 0 {
            "the job queue was not changed".to_string()
        } else {
            format!(
                "added {added} {} to the job queue ({} queued)",
                plural(added, "file", "files"),
                self.queue.len()
            )
        };
        if duplicates > 0 {
            message.push_str(&format!("; {duplicates} already queued"));
        }
        if full > 0 {
            message.push_str(&format!(
                "; the queue is limited to {} entries",
                crate::domain::MAX_QUEUE_ENTRIES
            ));
        }

        Ok(vec![Event::Notice { message }, self.queue_event()])
    }

    /// The recent-file pane's data. `max_recent = 0` disables the list in the
    /// reference, so the panel stays empty rather than inventing a limit.
    fn recent_list(&self) -> Result<Vec<Event>, EngineError> {
        let entries = if self.settings.recent_max == 0 {
            Vec::new()
        } else {
            self.store.recent(self.settings.recent_max)?
        };
        Ok(vec![Event::Recent { entries }])
    }

    fn queue_list(&mut self) -> Result<Vec<Event>, EngineError> {
        self.refresh_queue()?;
        Ok(vec![self.queue_event()])
    }

    /// Remove one file from the queue, or the current file when no path is
    /// given. The returned event carries the updated list immediately.
    fn queue_remove(&mut self, path: Option<PathBuf>) -> Result<Vec<Event>, EngineError> {
        let path = match path.or_else(|| self.media.clone()) {
            Some(path) => path,
            None => {
                return Ok(vec![Event::Notice {
                    message: "queue-remove needs a file, and no media is loaded".to_string(),
                }])
            }
        };
        let removed = self.store.remove_from_queue(&path)?;
        self.refresh_queue()?;
        let removes_current = self
            .media
            .as_deref()
            .is_some_and(|media| same_media(media, &path));
        if removes_current {
            self.queue_index = None;
        } else if self.queue_index.is_some() {
            self.locate_current_in_queue();
        }
        if self.queue.is_empty() {
            self.queue_play_through = false;
            self.queue_random = false;
        }

        let message = if removed > 0 {
            format!("removed from the job queue: {}", path.display())
        } else {
            format!("not in the job queue: {}", path.display())
        };
        Ok(vec![Event::Notice { message }, self.queue_event()])
    }

    fn queue_clear(&mut self) -> Result<Vec<Event>, EngineError> {
        let removed = self.store.clear_queue()?;
        self.queue_play_through = false;
        self.queue_random = false;
        self.refresh_queue()?;

        Ok(vec![
            Event::Notice {
                message: format!(
                    "job queue cleared ({removed} {})",
                    plural(removed, "entry", "entries")
                ),
            },
            self.queue_event(),
        ])
    }

    /// Start a play-through. `random` selects the reference's random mode,
    /// which is reported as [`QueueOrder::Random`] so it is distinguishable
    /// from an ordinary sequential run.
    fn queue_play(&mut self, random: bool) -> Result<Vec<Event>, EngineError> {
        self.queue_play_through = true;
        self.queue_random = random;
        self.refresh_queue()?;

        if self.queue.is_empty() {
            self.queue_play_through = false;
            self.queue_random = false;
            return Ok(vec![
                Event::Notice {
                    message: "the job queue is empty; add files with `queue-add FILE`".to_string(),
                },
                self.queue_event(),
            ]);
        }

        self.queue_step(true)
    }

    /// Move one entry forward or backward. In random mode only a forward step
    /// is random; `previous` always follows insertion order, as in the
    /// reference.
    fn queue_step(&mut self, forward: bool) -> Result<Vec<Event>, EngineError> {
        self.refresh_queue()?;
        if self.queue.is_empty() {
            self.queue_play_through = false;
            self.queue_random = false;
            self.queue_index = None;
            return Ok(vec![
                Event::Notice {
                    message: "the job queue is empty; add files with `queue-add FILE`".to_string(),
                },
                self.queue_event(),
            ]);
        }

        let target = if forward && self.queue_random {
            Some(self.random_index(self.queue.len()))
        } else if forward {
            match self.queue_index {
                Some(index) if index + 1 < self.queue.len() => Some(index + 1),
                Some(_) => None,
                None => Some(0),
            }
        } else {
            match self.queue_index {
                Some(index) if index > 0 => Some(index - 1),
                _ => None,
            }
        };

        let Some(target) = target else {
            // The reference resets its rolling rowid and clears play-through
            // at the end of the queue; the session stays usable and the next
            // forward step starts again from the first entry.
            self.queue_index = None;
            if forward {
                self.queue_play_through = false;
                self.queue_random = false;
            }
            let message = if forward {
                format!(
                    "end of the job queue ({} {}); play-through stopped",
                    self.queue.len(),
                    plural(self.queue.len(), "entry", "entries")
                )
            } else {
                "start of the job queue".to_string()
            };
            return Ok(vec![Event::Notice { message }, self.queue_event()]);
        };

        let path = self.queue[target].filename.clone();
        let mut events = self.open(path)?;
        events.push(self.queue_event());
        Ok(events)
    }

    /// Delete a job and its queue entry. Deleting the current job abandons the
    /// playback window's unflushed statistics so `Close` cannot recreate the
    /// row that was just removed.
    fn delete_job(&mut self, path: Option<PathBuf>) -> Result<Vec<Event>, EngineError> {
        let path = match path.or_else(|| self.media.clone()) {
            Some(path) => path,
            None => {
                return Ok(vec![Event::Notice {
                    message: "delete-job needs a file, and no media is loaded".to_string(),
                }])
            }
        };
        let current = self
            .media
            .as_deref()
            .is_some_and(|media| same_media(media, &path));

        let deleted = self.store.delete_job(&path)?;
        if current {
            self.job = None;
        }
        self.refresh_queue()?;
        if current {
            self.queue_index = None;
        } else if self.queue_index.is_some() {
            self.locate_current_in_queue();
        }

        let mut events = vec![Event::Notice {
            message: if deleted {
                format!("deleted job record: {}", path.display())
            } else {
                format!("no job record for {}", path.display())
            },
        }];
        if !self.queue.is_empty() {
            events.push(self.queue_event());
        }
        Ok(events)
    }

    fn refresh_queue(&mut self) -> Result<(), EngineError> {
        self.queue = self.store.queue()?;
        if self
            .queue_index
            .is_some_and(|index| index >= self.queue.len())
        {
            self.queue_index = None;
        }
        Ok(())
    }

    /// Point the cursor at the loaded file when it is queued. This is done
    /// after an explicit open, not on every refresh: reaching the end resets
    /// the cursor to "before the first entry" even though the last file is
    /// still loaded, so the next forward step can start over.
    fn locate_current_in_queue(&mut self) {
        self.queue_index = self.media.as_deref().and_then(|media| {
            self.queue
                .iter()
                .position(|entry| same_media(&entry.filename, media))
        });
    }

    fn queue_event(&self) -> Event {
        Event::Queue {
            state: self.queue_state(),
        }
    }

    fn queue_state(&self) -> QueueState {
        let position = self.queue_index.map(|index| index + 1).unwrap_or(0);
        let remaining = match self.queue_index {
            Some(index) => self.queue.len().saturating_sub(index + 1),
            None => self.queue.len(),
        };
        QueueState {
            entries: self.queue.clone(),
            position,
            remaining,
            order: if self.queue_random {
                QueueOrder::Random
            } else {
                QueueOrder::Sequential
            },
            play_through: self.queue_play_through,
        }
    }

    fn random_index(&mut self, len: usize) -> usize {
        debug_assert!(len > 0);
        let candidate = (self.next_random() % len as u64) as usize;
        if len > 1 && Some(candidate) == self.queue_index {
            // Avoid an immediate repeat so a random play-through always moves
            // to another job while more than one is queued.
            let offset = 1 + (self.next_random() % (len as u64 - 1)) as usize;
            return (candidate + offset) % len;
        }
        candidate
    }

    fn next_random(&mut self) -> u64 {
        if self.random_state == 0 {
            self.random_state = (self.clock.now_millis() ^ 0x9E37_79B9_7F4A_7C15)
                .wrapping_mul(0xBF58_476D_1CE4_E5B9)
                | 1;
        }
        let mut value = self.random_state;
        value ^= value >> 12;
        value ^= value << 25;
        value ^= value >> 27;
        self.random_state = value;
        value.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn ensure_loaded(&self) -> Result<(), EngineError> {
        match self.state {
            PlaybackState::Playing | PlaybackState::Paused => Ok(()),
            _ => Err(EngineError::NotPlaying { state: self.state }),
        }
    }

    fn clamp_to_duration(&self, position: Millis) -> Millis {
        let max = self.duration.map(Millis::as_f64).unwrap_or(f64::INFINITY);
        Millis::new(position.as_f64().clamp(0.0, max))
    }

    /// The position automatic skipping should move to for `position`, if any.
    ///
    /// This shares the corrected target's trigger (`start_seconds`, i.e.
    /// `jump_target()`'s whole second) but deliberately lands past the gap
    /// on `jump()` (the adjusted end) — seeking to the start instead would
    /// loop inside the silence. Issue 22's fix to prev/next/goto therefore
    /// does not change this landing; it aligns the trigger with the same
    /// corrected start instead of the old `jump - int(duration)` value.
    fn auto_skip_target(&self, position: Millis) -> Option<Millis> {
        if !self.silence_jump || self.state != PlaybackState::Playing {
            return None;
        }
        let second = (position.as_f64() / 1000.0).floor() as i64;
        self.silences
            .iter()
            .find(|silence| {
                silence.start_seconds() == second && silence.jump_ms > position.as_f64()
            })
            .map(Silence::jump)
    }

    fn position_event(&self) -> Event {
        Event::Position {
            position_ms: self.position.as_f64(),
            duration_ms: self.duration.map(Millis::as_f64),
        }
    }

    fn loop_event(&self) -> Event {
        Event::Loop {
            start_ms: self.loop_start.map(Millis::as_f64),
            end_ms: self.loop_end.map(Millis::as_f64),
        }
    }

    fn poll_all(&mut self) -> Result<Vec<Event>, EngineError> {
        let mut events = self.poll_silence_job()?;
        events.extend(self.poll_pedal()?);
        events.extend(self.poll_player()?);
        Ok(events)
    }

    /// Drain pedal input and dispatch it through the ordinary action path.
    ///
    /// Each event is resolved against the current transport state, so a
    /// press and release delivered in the same batch still see the result of
    /// the press. Before a file is open, events are ignored, matching the
    /// reference's `media_state == NULL` guard.
    fn poll_pedal(&mut self) -> Result<Vec<Event>, EngineError> {
        if self.pedal.is_none() {
            return Ok(Vec::new());
        }

        let inputs = self
            .pedal
            .as_mut()
            .map(|pedal| pedal.source.poll())
            .unwrap_or_default();
        let mut events = Vec::new();

        for input in inputs {
            match input {
                PedalInput::Notice(message) => events.push(Event::Notice { message }),
                PedalInput::Event(event) => {
                    let Some(pedal) = self.pedal.as_ref() else {
                        continue;
                    };
                    let resolution = pedal.controller.action_for(
                        &event,
                        self.state == PlaybackState::Playing,
                        self.state == PlaybackState::Paused,
                    );
                    match resolution {
                        PedalAction::Action(action) => {
                            if self.media.is_some() {
                                events.extend(self.dispatch(action)?);
                            }
                        }
                        PedalAction::Ignored | PedalAction::Deactivated => {}
                        PedalAction::Unbound => {
                            if self.unbound_pedal_keys.insert(event.key.clone()) {
                                events.push(Event::Notice {
                                    message: format!(
                                        "foot pedal key {} has no binding; add it to [pedal] in keybind.toml",
                                        event.key
                                    ),
                                });
                            }
                        }
                    }
                }
            }
        }

        Ok(events)
    }

    /// Dispatch a synthetic pedal press through the same policy as a physical
    /// one. The reference posts a `Down` event with no modifiers.
    fn synthetic_pedal(&mut self, index: usize) -> Result<Vec<Event>, EngineError> {
        let Some(controller) = self.pedal_controller.as_ref() else {
            return Ok(Vec::new());
        };
        let Some(key) = controller.key(index) else {
            return Ok(Vec::new());
        };
        let event = PedalEvent {
            key: key.to_string(),
            transition: PedalTransition::Down,
            modifiers: Modifiers::NONE,
        };
        let action = match controller.action_for(
            &event,
            self.state == PlaybackState::Playing,
            self.state == PlaybackState::Paused,
        ) {
            PedalAction::Action(action) => Some(action),
            PedalAction::Ignored | PedalAction::Deactivated | PedalAction::Unbound => None,
        };
        match action {
            Some(action) if self.media.is_some() => self.dispatch(action),
            _ => Ok(Vec::new()),
        }
    }

    fn poll_player(&mut self) -> Result<Vec<Event>, EngineError> {
        let observations = self.player.poll()?;
        let mut events = Vec::new();

        for observation in observations {
            match observation {
                crate::player::PlayerEvent::Duration(Some(duration)) => {
                    if self.duration != Some(duration) {
                        self.duration = Some(duration);
                        if let Some(session) = self.job.as_mut() {
                            session.record.run_time = whole_seconds(duration);
                        }
                        self.persist_job()?;
                        events.push(Event::Duration {
                            duration_ms: duration.as_f64(),
                        });
                    }
                }
                crate::player::PlayerEvent::Duration(None) => {
                    // mpv reports the duration as unavailable when it unloads
                    // the file at end of playback. The session keeps the last
                    // known length so the stopped-length fallback and the
                    // resume position still work.
                    if matches!(self.state, PlaybackState::Playing | PlaybackState::Paused) {
                        self.duration = None;
                    }
                }
                crate::player::PlayerEvent::Position(position) => {
                    // Late position events after stop/end must not overwrite
                    // the deliberate zero or the end-of-file position.
                    if !matches!(self.state, PlaybackState::Playing | PlaybackState::Paused) {
                        continue;
                    }
                    if !nearly_equal(self.position, position) {
                        if let Some(target) = self.auto_skip_target(position) {
                            self.player.execute(PlayerCommand::SeekAbsolute(target))?;
                            self.position = target;
                            events.push(Event::SilenceSkip {
                                from_ms: position.as_f64(),
                                to_ms: target.as_f64(),
                            });
                        } else {
                            self.position = position;
                        }
                        events.push(Event::Position {
                            position_ms: self.position.as_f64(),
                            duration_ms: self.duration.map(Millis::as_f64),
                        });
                    }
                }
                crate::player::PlayerEvent::Pause(paused) => {
                    if matches!(self.state, PlaybackState::Playing | PlaybackState::Paused) {
                        let state = if paused {
                            PlaybackState::Paused
                        } else {
                            PlaybackState::Playing
                        };
                        if state != self.state {
                            self.state = state;
                            events.push(Event::State { state });
                        }
                    }
                }
                crate::player::PlayerEvent::Speed(speed) => {
                    if speed != self.rate {
                        self.rate = speed;
                        events.push(Event::Rate { rate: speed });
                    }
                }
                crate::player::PlayerEvent::Volume(volume) => {
                    if volume != self.volume {
                        self.volume = volume;
                        events.push(Event::Volume {
                            volume: self.volume,
                            muted: self.muted,
                        });
                    }
                }
                crate::player::PlayerEvent::Mute(muted) => {
                    if muted != self.muted {
                        self.muted = muted;
                        events.push(Event::Volume {
                            volume: self.volume,
                            muted: self.muted,
                        });
                    }
                }
                crate::player::PlayerEvent::EndFile { reason, message } => {
                    events.extend(self.end_file(reason, message)?);
                }
                crate::player::PlayerEvent::Shutdown => {
                    if !matches!(self.state, PlaybackState::Stopped | PlaybackState::Ended) {
                        self.state = PlaybackState::Stopped;
                        events.push(Event::Error {
                            message: "the mpv process exited unexpectedly".to_string(),
                        });
                        events.push(Event::State { state: self.state });
                    }
                }
            }
        }

        Ok(events)
    }

    fn end_file(
        &mut self,
        reason: EndReason,
        message: Option<String>,
    ) -> Result<Vec<Event>, EngineError> {
        match reason {
            EndReason::Eof => {
                self.state = PlaybackState::Ended;
                if let Some(duration) = self.duration {
                    self.position = duration;
                }
                self.finalize_job(self.position)?;
                let mut events = vec![self.position_event()];
                events.push(Event::Ended {
                    reason: reason.as_str().to_string(),
                });
                events.push(Event::State { state: self.state });
                events.extend(self.clear_silence_jump());
                // Play-through lands here from the player's end-of-file
                // event, after the old job has been finalised, so the next
                // job's statistics start from a clean window.
                if self.queue_play_through {
                    events.extend(self.queue_step(true)?);
                }
                Ok(events)
            }
            EndReason::Error => {
                let resume_position = self.position;
                self.finalize_job(resume_position)?;
                self.state = PlaybackState::Stopped;
                let detail = message.unwrap_or_else(|| "playback failed".to_string());
                let mut events = vec![
                    Event::Error { message: detail },
                    Event::State { state: self.state },
                ];
                events.extend(self.clear_silence_jump());
                Ok(events)
            }
            EndReason::Stop | EndReason::Quit | EndReason::Redirect | EndReason::Unknown => {
                if !matches!(self.state, PlaybackState::Stopped | PlaybackState::Ended) {
                    let resume_position = self.position;
                    self.finalize_job(resume_position)?;
                    self.state = PlaybackState::Stopped;
                    self.position = Millis::ZERO;
                    let mut events =
                        vec![Event::State { state: self.state }, self.position_event()];
                    events.extend(self.clear_silence_jump());
                    Ok(events)
                } else {
                    Ok(Vec::new())
                }
            }
        }
    }
}

impl<P: Player, S: JobStore, C: Clock> Drop for Engine<P, S, C> {
    fn drop(&mut self) {
        let _ = self.player.shutdown();
    }
}

fn no_registered_silences(path: &Path) -> Event {
    Event::Notice {
        message: format!(
            "no silences registered for {}; run `silence-detect` to find them",
            path.display()
        ),
    }
}

/// The reference's `OnPrevSilence`: the latest silence whose jump point is
/// before the current position. Its second-row guard is kept for parity.
fn previous_silence_target(silences: &[Silence], position: Millis) -> Option<Millis> {
    let current = position.as_f64();
    let mut candidates: Vec<&Silence> = silences
        .iter()
        .filter(|silence| silence.jump_ms < current)
        .collect();
    candidates.sort_by(|left, right| right.jump_ms.total_cmp(&left.jump_ms));

    let first = candidates.first()?;
    let target = first.jump_target();
    if target.as_f64() > current {
        candidates.get(1).map(|silence| silence.jump_target())
    } else {
        Some(target)
    }
}

/// The reference's `OnNextSilence`: the earliest silence whose jump point is
/// after the current position. If its guarded target lands behind the current
/// position, the following silence is used instead.
fn next_silence_target(silences: &[Silence], position: Millis) -> Option<Millis> {
    let current = position.as_f64();
    let mut candidates: Vec<&Silence> = silences
        .iter()
        .filter(|silence| silence.jump_ms > current)
        .collect();
    candidates.sort_by(|left, right| left.jump_ms.total_cmp(&right.jump_ms));

    let first = candidates.first()?;
    let target = first.jump_target();
    if target.as_f64() < current {
        candidates.get(1).map(|silence| silence.jump_target())
    } else {
        Some(target)
    }
}

fn nearly_equal(left: Millis, right: Millis) -> bool {
    (left.as_f64() - right.as_f64()).abs() < 0.5
}

/// Compare a queued filename with the loaded media path. Legacy rows may use
/// either a plain path or a `file://` URI.
fn same_media(left: &Path, right: &Path) -> bool {
    normalize_media(left) == normalize_media(right)
}

fn normalize_media(path: &Path) -> String {
    let text = path.to_string_lossy();
    text.strip_prefix("file://").unwrap_or(&text).to_string()
}

/// Canonicalise an existing file so a queued relative path matches the
/// canonical path playback records in `Stenora`.
fn canonical_or_original(path: &Path) -> PathBuf {
    match path.canonicalize() {
        Ok(canonical) if canonical.is_file() => canonical,
        _ => path.to_path_buf(),
    }
}

fn plural(count: usize, singular: &'static str, plural: &'static str) -> &'static str {
    if count == 1 {
        singular
    } else {
        plural
    }
}

/// Whether two paths spell the same job (plain or `file://`).
fn same_job(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    let strip = |path: &Path| -> String {
        path.to_string_lossy()
            .strip_prefix("file://")
            .unwrap_or(&path.to_string_lossy())
            .to_string()
    };
    strip(left) == strip(right)
}

fn whole_seconds(duration: Millis) -> i64 {
    (duration.as_f64() / 1000.0) as i64
}

/// A failure the session driver must report.
#[derive(Debug)]
pub enum EngineError {
    Player(PlayerError),
    Store(StoreError),
    NoFile,
    NotPlaying { state: PlaybackState },
    InvalidRate { rate: f64 },
    InvalidLoop { start: Millis, end: Millis },
    LoopPastEnd { end: Millis, duration: Millis },
    LoopStartMissing,
    Silence(DetectionError),
    Reduction(ReduceError),
    Equalizer(EqError),
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Player(error) => write!(f, "{error}"),
            Self::Store(error) => write!(f, "{error}"),
            Self::NoFile => f.write_str("no file is open; run `stenora play FILE`"),
            Self::NotPlaying { state } => {
                write!(f, "no file is playing (state: {state})")
            }
            Self::InvalidRate { rate } => write!(
                f,
                "rate must be between {MIN_RATE} and {MAX_RATE}, found {rate}"
            ),
            Self::InvalidLoop { start, end } => write!(
                f,
                "loop end ({} ms) must be after loop start ({} ms)",
                end.as_f64(),
                start.as_f64()
            ),
            Self::LoopPastEnd { end, duration } => write!(
                f,
                "loop end ({} ms) is past the end of the file ({} ms)",
                end.as_f64(),
                duration.as_f64()
            ),
            Self::LoopStartMissing => f.write_str("mark a loop start before marking the loop end"),
            Self::Silence(error) => write!(f, "silence detection failed: {error}"),
            Self::Reduction(error) => write!(f, "silence reduction failed: {error}"),
            Self::Equalizer(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for EngineError {}

impl From<PlayerError> for EngineError {
    fn from(error: PlayerError) -> Self {
        Self::Player(error)
    }
}

impl From<StoreError> for EngineError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<DetectionError> for EngineError {
    fn from(error: DetectionError) -> Self {
        Self::Silence(error)
    }
}

impl From<ReduceError> for EngineError {
    fn from(error: ReduceError) -> Self {
        Self::Reduction(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use crate::action::ActionDefaults;
    use crate::clock::FakeClock;
    use crate::pedal::{PedalBindings, PedalController, PedalInput, PedalSource, ScriptedPedal};
    use crate::player::{FakePlayer, PlayerEvent};
    use crate::silence::{ProcessError, ProcessOutput, ProcessRequest, ProcessRunner};

    #[derive(Default)]
    struct MemoryJobStore {
        jobs: HashMap<PathBuf, Job>,
        recent: Vec<RecentEntry>,
        silences: HashMap<PathBuf, Vec<Silence>>,
        queue: Vec<PathBuf>,
    }

    /// A job store shared with the test, so assertions can inspect what the
    /// engine wrote after it has taken ownership of the store.
    #[derive(Default, Clone)]
    struct SharedJobStore(Rc<RefCell<MemoryJobStore>>);

    impl SharedJobStore {
        fn job(&self, path: &str) -> Job {
            self.0
                .borrow()
                .jobs
                .get(Path::new(path))
                .cloned()
                .unwrap_or_else(|| panic!("no job for {path}"))
        }

        fn recent(&self) -> Vec<RecentEntry> {
            self.0.borrow().recent.clone()
        }

        fn set_silences(&self, path: &str, silences: Vec<Silence>) {
            self.0
                .borrow_mut()
                .silences
                .insert(PathBuf::from(path), silences);
        }

        fn silences(&self, path: &str) -> Vec<Silence> {
            self.0
                .borrow()
                .silences
                .get(Path::new(path))
                .cloned()
                .unwrap_or_default()
        }

        fn queued(&self) -> Vec<PathBuf> {
            self.0.borrow().queue.clone()
        }
    }

    impl JobStore for SharedJobStore {
        fn job(&self, path: &Path) -> Result<Option<Job>, StoreError> {
            Ok(self.0.borrow().jobs.get(path).cloned())
        }

        fn save_job(&mut self, job: &Job) -> Result<(), StoreError> {
            self.0
                .borrow_mut()
                .jobs
                .insert(job.audio_file.clone(), job.clone());
            Ok(())
        }

        fn record_recent(
            &mut self,
            entry: &RecentEntry,
            max_entries: usize,
        ) -> Result<(), StoreError> {
            let mut state = self.0.borrow_mut();
            state.recent.retain(|existing| {
                !(existing.filename == entry.filename && existing.position == entry.position)
            });
            state.recent.insert(0, entry.clone());
            state.recent.truncate(max_entries);
            Ok(())
        }

        fn recent(&self, limit: usize) -> Result<Vec<RecentEntry>, StoreError> {
            let mut recent = self.0.borrow().recent.clone();
            recent.truncate(limit);
            Ok(recent)
        }

        fn silences(&self, path: &Path) -> Result<Vec<Silence>, StoreError> {
            Ok(self
                .0
                .borrow()
                .silences
                .get(path)
                .cloned()
                .unwrap_or_default())
        }

        fn replace_silences(
            &mut self,
            path: &Path,
            silences: &[Silence],
        ) -> Result<(), StoreError> {
            self.0
                .borrow_mut()
                .silences
                .insert(path.to_path_buf(), silences.to_vec());
            Ok(())
        }

        fn queue(&self) -> Result<Vec<QueueEntry>, StoreError> {
            let state = self.0.borrow();
            Ok(state
                .queue
                .iter()
                .map(|path| QueueEntry {
                    filename: path.clone(),
                    status: state.jobs.get(path).map(|job| job.status),
                    client_id: state.jobs.get(path).map(|job| job.client_id).unwrap_or(0),
                })
                .collect())
        }

        fn add_to_queue(&mut self, path: &Path) -> Result<QueueAddOutcome, StoreError> {
            let mut state = self.0.borrow_mut();
            if state.queue.iter().any(|queued| queued == path) {
                return Ok(QueueAddOutcome::Duplicate);
            }
            if state.queue.len() >= crate::domain::MAX_QUEUE_ENTRIES {
                return Ok(QueueAddOutcome::Full);
            }
            state.queue.push(path.to_path_buf());
            Ok(QueueAddOutcome::Added)
        }

        fn remove_from_queue(&mut self, path: &Path) -> Result<usize, StoreError> {
            let mut state = self.0.borrow_mut();
            let before = state.queue.len();
            state.queue.retain(|queued| queued != path);
            Ok(before - state.queue.len())
        }

        fn clear_queue(&mut self) -> Result<usize, StoreError> {
            let mut state = self.0.borrow_mut();
            let removed = state.queue.len();
            state.queue.clear();
            Ok(removed)
        }

        fn delete_job(&mut self, path: &Path) -> Result<bool, StoreError> {
            let mut state = self.0.borrow_mut();
            state.queue.retain(|queued| queued != path);
            state.recent.retain(|entry| entry.filename != path);
            state.silences.remove(path);
            Ok(state.jobs.remove(path).is_some())
        }
    }

    #[derive(Default)]
    struct RunnerState {
        requests: Vec<ProcessRequest>,
        outputs: std::collections::VecDeque<ProcessOutput>,
    }

    /// A process runner shared with the test so ffmpeg/sox invocations can be
    /// inspected after the engine takes ownership. It is `Arc`/`Mutex`
    /// because background detection runs it on its own thread.
    #[derive(Clone, Default)]
    struct SharedRunner(Arc<Mutex<RunnerState>>);

    impl SharedRunner {
        fn output(&self, status: Option<i32>, stream: &str) {
            self.0
                .lock()
                .expect("runner lock")
                .outputs
                .push_back(ProcessOutput {
                    status,
                    stdout: String::new(),
                    stderr: stream.to_string(),
                });
        }

        fn requests(&self) -> Vec<ProcessRequest> {
            self.0.lock().expect("runner lock").requests.clone()
        }
    }

    impl ProcessRunner for SharedRunner {
        fn run(&mut self, request: &ProcessRequest) -> Result<ProcessOutput, ProcessError> {
            let mut state = self.0.lock().expect("runner lock");
            state.requests.push(request.clone());
            Ok(state.outputs.pop_front().unwrap_or(ProcessOutput {
                status: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            }))
        }
    }

    fn tracked(
        store: &SharedJobStore,
        clock: &FakeClock,
        recent_max: usize,
    ) -> Engine<FakePlayer, SharedJobStore, FakeClock> {
        Engine::with_jobs(
            FakePlayer::new(),
            100,
            store.clone(),
            clock.clone(),
            EngineSettings {
                recent_max,
                ..EngineSettings::default()
            },
        )
    }

    fn engine() -> Engine<FakePlayer> {
        Engine::new(FakePlayer::new(), 100)
    }

    #[test]
    fn cached_peaks_are_emitted_on_open_and_invalidated_by_a_file_change() {
        use crate::store::SqliteJobStore;

        let directory = tempfile::TempDir::new().expect("temp dir");
        let audio = directory.path().join("tone.flac");
        std::fs::write(&audio, b"audio-bytes").expect("audio");
        let db = directory.path().join("stenora.db");
        let mut store = SqliteJobStore::open(&db).expect("store");
        let fingerprint = crate::peaks::fingerprint(&audio).expect("fingerprint");
        store
            .replace_peaks(&audio, fingerprint, &[7u8; crate::peaks::BUCKET_COUNT])
            .expect("cache");

        let clock = FakeClock::new(0);
        let mut engine = Engine::with_jobs(
            FakePlayer::new(),
            100,
            store,
            clock,
            EngineSettings::default(),
        );
        let events = engine.handle(Command::Open(audio.clone())).expect("open");
        assert!(
            events.iter().any(|event| matches!(event, Event::Peaks { peaks, .. } if peaks == &vec![7u8; crate::peaks::BUCKET_COUNT])),
            "{events:?}"
        );

        // Change the file: the fingerprint no longer matches.
        std::fs::write(&audio, b"changed-longer-audio").expect("rewrite");
        let mut engine2 = Engine::with_jobs(
            FakePlayer::new(),
            100,
            SqliteJobStore::open(&db).expect("reopen"),
            FakeClock::new(0),
            EngineSettings::default(),
        );
        let events = engine2.handle(Command::Open(audio)).expect("reopen open");
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Event::Peaks { .. })),
            "{events:?}"
        );
    }

    #[test]
    fn a_rejected_file_keeps_the_previous_session() {
        let mut engine = opened();
        engine
            .player_mut_for_test()
            .fail_next("mpv rejected loadfile");
        let error = engine
            .handle(Command::Open(PathBuf::from("/media/notes.txt")))
            .expect_err("the txt load must fail");
        assert!(
            error.to_string().contains("mpv rejected loadfile"),
            "{error}"
        );
        assert_eq!(engine.status().path.as_deref(), Some("/media/tone.flac"));
        assert_eq!(engine.status().state, PlaybackState::Playing);
        // The surviving session still accepts playback actions.
        let events = engine
            .handle(Command::Action(Action::Pause))
            .expect("pause survives");
        assert!(matches!(
            events.as_slice(),
            [Event::State {
                state: PlaybackState::Paused
            }]
        ));
    }

    #[test]
    fn worker_results_are_cached_even_when_stale_but_not_displayed() {
        let mut engine = opened();
        let stale = PathBuf::from("/media/other.flac");
        let events = engine
            .handle(Command::StorePeaks {
                path: stale,
                fingerprint: crate::domain::FileFingerprint { size: 1, mtime: 1 },
                peaks: vec![1, 2, 3],
            })
            .expect("store stale");
        assert!(events.is_empty(), "{events:?}");

        let events = engine
            .handle(Command::StorePeaks {
                path: PathBuf::from("/media/tone.flac"),
                fingerprint: crate::domain::FileFingerprint { size: 1, mtime: 1 },
                peaks: vec![1, 2, 3],
            })
            .expect("store current");
        assert_eq!(
            events,
            vec![Event::Peaks {
                path: "/media/tone.flac".to_string(),
                peaks: vec![1, 2, 3],
            }]
        );
    }

    fn opened() -> Engine<FakePlayer> {
        let mut engine = engine();
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");
        engine
            .player_mut_for_test()
            .push(PlayerEvent::Duration(Some(Millis::new(6_000.0))));
        engine.handle(Command::Poll).expect("duration");
        engine
            .handle(Command::Action(Action::Seek {
                position: Millis::new(3_000.0),
            }))
            .expect("position");
        engine
    }

    impl<P: Player, S: JobStore, C: Clock> Engine<P, S, C> {
        fn player_mut_for_test(&mut self) -> &mut P {
            &mut self.player
        }
    }

    fn states(events: &[Event]) -> Vec<PlaybackState> {
        events
            .iter()
            .filter_map(|event| match event {
                Event::State { state } => Some(*state),
                _ => None,
            })
            .collect()
    }

    fn positions(events: &[Event]) -> Vec<f64> {
        events
            .iter()
            .filter_map(|event| match event {
                Event::Position { position_ms, .. } => Some(*position_ms),
                _ => None,
            })
            .collect()
    }

    fn queue_states(events: &[Event]) -> Vec<&QueueState> {
        events
            .iter()
            .filter_map(|event| match event {
                Event::Queue { state } => Some(state),
                _ => None,
            })
            .collect()
    }

    fn last_queue(events: &[Event]) -> &QueueState {
        queue_states(events)
            .last()
            .copied()
            .unwrap_or_else(|| panic!("no queue event in {events:?}"))
    }

    #[test]
    fn opening_a_file_reports_it_and_starts_playing() {
        let mut engine = engine();
        let events = engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");

        assert_eq!(
            events[0],
            Event::File {
                path: "/media/tone.flac".to_string()
            }
        );
        assert_eq!(states(&events), vec![PlaybackState::Playing]);
        assert_eq!(engine.status().state, PlaybackState::Playing);
        assert_eq!(engine.status().rate, 1.0);
        assert_eq!(engine.status().volume, 100);
    }

    #[test]
    fn the_last_dispatched_action_is_visible_to_the_session_driver() {
        let mut engine = engine();
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");
        assert_eq!(engine.last_action(), None);

        engine
            .handle(Command::Action(Action::PlayPause))
            .expect("pause");
        assert_eq!(engine.last_action(), Some(&Action::PlayPause));

        engine
            .handle(Command::Action(Action::ToggleMute))
            .expect("mute");
        assert_eq!(engine.last_action(), Some(&Action::ToggleMute));
    }

    #[test]
    fn play_pause_and_stop_change_state() {
        let mut engine = engine();
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");

        let paused = engine
            .handle(Command::Action(Action::PlayPause))
            .expect("pause");
        assert_eq!(states(&paused), vec![PlaybackState::Paused]);

        let resumed = engine
            .handle(Command::Action(Action::PlayPause))
            .expect("resume");
        assert_eq!(states(&resumed), vec![PlaybackState::Playing]);

        let stopped = engine.handle(Command::Action(Action::Stop)).expect("stop");
        assert!(states(&stopped).contains(&PlaybackState::Stopped));
        assert_eq!(positions(&stopped), vec![0.0]);

        let replayed = engine
            .handle(Command::Action(Action::Play))
            .expect("replay after stop");
        assert!(states(&replayed).contains(&PlaybackState::Playing));
        assert_eq!(positions(&replayed), vec![0.0]);
    }

    #[test]
    fn resuming_after_pause_rewinds_by_pause_jump() {
        let mut engine = Engine::with_jobs(
            FakePlayer::new(),
            100,
            NoopJobStore,
            SystemClock::new(),
            EngineSettings {
                pause_jump_seconds: 3.0,
                ..EngineSettings::default()
            },
        );
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");
        engine
            .handle(Command::Action(Action::Seek {
                position: Millis::new(10_000.0),
            }))
            .expect("seek");
        engine
            .handle(Command::Action(Action::Pause))
            .expect("pause");

        let resumed = engine
            .handle(Command::Action(Action::Play))
            .expect("resume");

        assert_eq!(states(&resumed), vec![PlaybackState::Playing]);
        assert_eq!(positions(&resumed), vec![7_000.0]);
        assert_eq!(engine.status().position_ms, 7_000.0);
    }

    #[test]
    fn pause_jump_does_not_rewind_before_start() {
        let mut engine = Engine::with_jobs(
            FakePlayer::new(),
            100,
            NoopJobStore,
            SystemClock::new(),
            EngineSettings {
                pause_jump_seconds: 3.0,
                ..EngineSettings::default()
            },
        );
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");
        engine
            .handle(Command::Action(Action::Seek {
                position: Millis::new(1_000.0),
            }))
            .expect("seek");
        engine
            .handle(Command::Action(Action::Pause))
            .expect("pause");

        let resumed = engine
            .handle(Command::Action(Action::Play))
            .expect("resume");

        assert_eq!(positions(&resumed), vec![0.0]);
        assert_eq!(engine.status().position_ms, 0.0);
    }

    #[test]
    fn pause_jump_can_be_disabled() {
        let mut engine = Engine::with_jobs(
            FakePlayer::new(),
            100,
            NoopJobStore,
            SystemClock::new(),
            EngineSettings {
                pause_jump_seconds: 0.0,
                ..EngineSettings::default()
            },
        );
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");
        engine
            .handle(Command::Action(Action::Seek {
                position: Millis::new(10_000.0),
            }))
            .expect("seek");
        engine
            .handle(Command::Action(Action::Pause))
            .expect("pause");

        let resumed = engine
            .handle(Command::Action(Action::Play))
            .expect("resume");

        assert_eq!(states(&resumed), vec![PlaybackState::Playing]);
        assert!(positions(&resumed).is_empty());
        assert_eq!(engine.status().position_ms, 10_000.0);
    }

    #[test]
    fn duration_and_position_arrive_from_the_player() {
        let mut engine = engine();
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");
        engine
            .player_mut_for_test()
            .push(PlayerEvent::Duration(Some(Millis::new(6_000.0))));
        engine
            .player_mut_for_test()
            .push(PlayerEvent::Position(Millis::new(1_250.0)));

        let events = engine.handle(Command::Poll).expect("poll");

        assert!(events.contains(&Event::Duration {
            duration_ms: 6_000.0
        }));
        assert!(events.contains(&Event::Position {
            position_ms: 1_250.0,
            duration_ms: Some(6_000.0)
        }));
        assert_eq!(engine.status().position_ms, 1_250.0);
        assert_eq!(engine.status().duration_ms, Some(6_000.0));
    }

    #[test]
    fn absolute_seek_and_relative_jump_are_clamped_to_the_file() {
        let mut engine = opened();

        let beyond_end = engine
            .handle(Command::Action(Action::Seek {
                position: Millis::new(99_000.0),
            }))
            .expect("seek");
        assert_eq!(positions(&beyond_end), vec![6_000.0]);

        let before_start = engine
            .handle(Command::Action(Action::Jump {
                by: crate::time::Secs::new(-99.0),
            }))
            .expect("jump");
        assert_eq!(positions(&before_start), vec![0.0]);
    }

    #[test]
    fn percentage_seek_and_jump_use_the_known_duration() {
        let mut engine = opened();

        let at_half = engine
            .handle(Command::Action(Action::SeekPercent { percent: 50.0 }))
            .expect("seek percent");
        assert_eq!(positions(&at_half), vec![3_000.0]);

        let clamped = engine
            .handle(Command::Action(Action::SeekPercent { percent: 150.0 }))
            .expect("seek percent clamp");
        assert_eq!(positions(&clamped), vec![6_000.0]);

        let forward = engine
            .handle(Command::Action(Action::JumpPercent { percent: -25.0 }))
            .expect("jump percent");
        assert_eq!(positions(&forward), vec![4_500.0]);

        let back = engine
            .handle(Command::Action(Action::JumpPercent { percent: 25.0 }))
            .expect("jump percent");
        assert_eq!(positions(&back), vec![6_000.0]);
    }

    #[test]
    fn percentage_seek_without_duration_is_a_notice() {
        let mut engine = engine();
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");

        let events = engine
            .handle(Command::Action(Action::SeekPercent { percent: 50.0 }))
            .expect("seek percent");
        assert!(
            events.iter().any(|event| matches!(
                event,
                Event::Notice { message } if message.contains("length is not known")
            )),
            "{events:?}"
        );

        let events = engine
            .handle(Command::Action(Action::JumpPercent { percent: 25.0 }))
            .expect("jump percent");
        assert!(
            events.iter().any(|event| matches!(
                event,
                Event::Notice { message } if message.contains("length is not known")
            )),
            "{events:?}"
        );
    }

    #[test]
    fn rate_volume_and_mute_are_reported() {
        let mut engine = opened();

        let rate = engine
            .handle(Command::Action(Action::SetRate { rate: 1.5 }))
            .expect("rate");
        assert_eq!(rate, vec![Event::Rate { rate: 1.5 }]);

        let volume = engine
            .handle(Command::Action(Action::AdjustVolume { delta: -30 }))
            .expect("volume");
        assert_eq!(
            volume,
            vec![Event::Volume {
                volume: 70,
                muted: false
            }]
        );

        let muted = engine
            .handle(Command::Action(Action::ToggleMute))
            .expect("mute");
        assert_eq!(
            muted,
            vec![Event::Volume {
                volume: 70,
                muted: true
            }]
        );
    }

    #[test]
    fn invalid_rate_is_rejected_before_reaching_the_player() {
        let mut engine = opened();
        let error = engine
            .handle(Command::Action(Action::SetRate { rate: 9.0 }))
            .expect_err("rate too high");
        assert!(matches!(error, EngineError::InvalidRate { .. }));
    }

    #[test]
    fn loop_points_are_validated_and_can_be_cleared() {
        let mut engine = opened();

        let set = engine
            .handle(Command::Action(Action::SetLoop {
                start: Millis::new(1_000.0),
                end: Millis::new(2_000.0),
            }))
            .expect("set loop");
        assert_eq!(
            set,
            vec![Event::Loop {
                start_ms: Some(1_000.0),
                end_ms: Some(2_000.0)
            }]
        );

        let past_end = engine
            .handle(Command::Action(Action::SetLoop {
                start: Millis::new(1_000.0),
                end: Millis::new(7_000.0),
            }))
            .expect_err("past end");
        assert!(matches!(past_end, EngineError::LoopPastEnd { .. }));

        let cleared = engine
            .handle(Command::Action(Action::ClearLoop))
            .expect("clear loop");
        assert_eq!(
            cleared,
            vec![Event::Loop {
                start_ms: None,
                end_ms: None
            }]
        );
    }

    #[test]
    fn loop_marks_use_the_current_position() {
        let mut engine = opened();

        let start = engine
            .handle(Command::Action(Action::MarkLoopStart))
            .expect("loop start");
        assert_eq!(
            start,
            vec![Event::Loop {
                start_ms: Some(3_000.0),
                end_ms: None
            }]
        );

        engine
            .handle(Command::Action(Action::Seek {
                position: Millis::new(4_000.0),
            }))
            .expect("move");

        let end = engine
            .handle(Command::Action(Action::MarkLoopEnd))
            .expect("loop end");
        assert_eq!(
            end,
            vec![Event::Loop {
                start_ms: Some(3_000.0),
                end_ms: Some(4_000.0)
            }]
        );
    }

    #[test]
    fn instant_loop_marks_the_last_seconds_and_toggles_off() {
        let mut engine = opened();

        let events = engine
            .handle(Command::Action(Action::InstantLoop {
                seconds: Secs::new(1.0),
            }))
            .expect("instant loop");
        assert!(events.contains(&Event::Loop {
            start_ms: Some(2_000.0),
            end_ms: Some(3_000.0)
        }));
        assert_eq!(positions(&events), vec![2_000.0]);

        let cleared = engine
            .handle(Command::Action(Action::InstantLoop {
                seconds: Secs::new(1.0),
            }))
            .expect("clear instant loop");
        assert!(cleared.contains(&Event::Loop {
            start_ms: None,
            end_ms: None
        }));
    }

    #[test]
    fn frame_steps_and_seek_edges_move_to_the_expected_position() {
        let mut engine = opened();

        let forward = engine
            .handle(Command::Action(Action::StepFrame { forward: true }))
            .expect("frame forward");
        assert_eq!(positions(&forward), vec![3_040.0]);

        let backward = engine
            .handle(Command::Action(Action::StepFrame { forward: false }))
            .expect("frame back");
        assert_eq!(positions(&backward), vec![3_000.0]);

        let start = engine
            .handle(Command::Action(Action::SeekStart))
            .expect("seek start");
        assert_eq!(positions(&start), vec![0.0]);

        let end = engine
            .handle(Command::Action(Action::SeekEnd))
            .expect("seek end");
        assert_eq!(positions(&end), vec![6_000.0]);
    }

    #[test]
    fn seek_end_before_the_duration_is_known_is_a_notice() {
        let mut engine = engine();
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");

        let events = engine
            .handle(Command::Action(Action::SeekEnd))
            .expect("seek end");
        assert!(
            events.iter().any(|event| matches!(
                event,
                Event::Notice { message } if message.contains("length is not known")
            )),
            "{events:?}"
        );
    }

    #[test]
    fn loop_end_without_a_start_is_rejected() {
        let mut engine = opened();
        let error = engine
            .handle(Command::Action(Action::MarkLoopEnd))
            .expect_err("no start");
        assert!(matches!(error, EngineError::LoopStartMissing));
    }

    #[test]
    fn end_of_file_is_reported_as_an_event_and_moves_to_the_end() {
        let mut engine = opened();
        engine.player_mut_for_test().push(PlayerEvent::EndFile {
            reason: EndReason::Eof,
            message: None,
        });

        let events = engine.handle(Command::Poll).expect("poll");

        assert!(events.contains(&Event::Ended {
            reason: "eof".to_string()
        }));
        assert!(states(&events).contains(&PlaybackState::Ended));
        assert_eq!(positions(&events), vec![6_000.0]);
        assert_eq!(engine.status().state, PlaybackState::Ended);
    }

    #[test]
    fn seeking_after_end_reloads_the_file() {
        let mut engine = opened();
        engine.player_mut_for_test().push(PlayerEvent::EndFile {
            reason: EndReason::Eof,
            message: None,
        });
        engine.handle(Command::Poll).expect("end");

        let events = engine
            .handle(Command::Action(Action::Seek {
                position: Millis::new(1_000.0),
            }))
            .expect("seek after end");

        assert!(states(&events).contains(&PlaybackState::Playing));
        assert_eq!(positions(&events).last(), Some(&1_000.0));
        assert_eq!(engine.status().state, PlaybackState::Playing);
        assert_eq!(engine.status().position_ms, 1_000.0);
    }

    #[test]
    fn a_late_duration_none_after_end_keeps_the_retained_length() {
        let mut engine = opened();
        engine.player_mut_for_test().push(PlayerEvent::EndFile {
            reason: EndReason::Eof,
            message: None,
        });
        engine.handle(Command::Poll).expect("end");
        engine
            .player_mut_for_test()
            .push(PlayerEvent::Duration(None));

        engine.handle(Command::Poll).expect("duration cleared");

        assert_eq!(engine.status().duration_ms, Some(6_000.0));
        assert_eq!(engine.status().state, PlaybackState::Ended);
    }

    #[test]
    fn a_late_position_after_end_does_not_overwrite_the_end_position() {
        let mut engine = opened();
        engine.player_mut_for_test().push(PlayerEvent::EndFile {
            reason: EndReason::Eof,
            message: None,
        });
        engine.handle(Command::Poll).expect("end");
        engine
            .player_mut_for_test()
            .push(PlayerEvent::Position(Millis::ZERO));

        let events = engine.handle(Command::Poll).expect("late position");

        assert!(events.is_empty(), "{events:?}");
        assert_eq!(engine.status().position_ms, 6_000.0);
    }

    #[test]
    fn a_duration_none_while_playing_clears_the_length() {
        let mut engine = opened();
        engine
            .player_mut_for_test()
            .push(PlayerEvent::Duration(None));

        let events = engine.handle(Command::Poll).expect("duration cleared");

        assert!(events.is_empty(), "{events:?}");
        assert_eq!(engine.status().duration_ms, None);
    }

    #[test]
    fn an_external_stop_moves_the_session_to_zero() {
        let mut engine = opened();
        engine.player_mut_for_test().push(PlayerEvent::EndFile {
            reason: EndReason::Stop,
            message: None,
        });

        let events = engine.handle(Command::Poll).expect("stop event");

        assert!(states(&events).contains(&PlaybackState::Stopped));
        assert_eq!(positions(&events), vec![0.0]);
        assert_eq!(engine.status().position_ms, 0.0);
    }

    #[test]
    fn stop_does_not_duplicate_the_end_event() {
        let mut engine = engine();
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");
        engine.handle(Command::Action(Action::Stop)).expect("stop");
        engine.player_mut_for_test().push(PlayerEvent::EndFile {
            reason: EndReason::Stop,
            message: None,
        });

        let events = engine.handle(Command::Poll).expect("poll");
        assert!(
            events
                .iter()
                .all(|event| !matches!(event, Event::Ended { .. })),
            "{events:?}"
        );
    }

    #[test]
    fn player_failure_is_returned_as_a_typed_error() {
        let mut engine = engine();
        engine.player_mut_for_test().fail_next("socket closed");
        let error = engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect_err("player failure");
        assert!(error.to_string().contains("socket closed"));
    }

    #[test]
    fn status_contains_file_position_duration_and_state() {
        let mut engine = opened();
        let events = engine.handle(Command::Status).expect("status");
        match &events[0] {
            Event::Status { status } => {
                assert_eq!(status.path.as_deref(), Some("/media/tone.flac"));
                assert_eq!(status.state, PlaybackState::Playing);
                assert_eq!(status.position_ms, 3_000.0);
                assert_eq!(status.duration_ms, Some(6_000.0));
            }
            other => panic!("expected status, got {other:?}"),
        }
    }

    #[test]
    fn the_recent_command_returns_the_panel_list_and_respects_the_limit() {
        let store = SharedJobStore::default();
        let clock = FakeClock::new(0);
        let mut engine = tracked(&store, &clock, 2);
        engine
            .handle(Command::Open(PathBuf::from("/media/a.flac")))
            .expect("a");
        engine
            .handle(Command::Open(PathBuf::from("/media/b.flac")))
            .expect("b");
        engine
            .handle(Command::Open(PathBuf::from("/media/c.flac")))
            .expect("c");

        let events = engine.handle(Command::Recent).expect("recent");
        let entries = match &events[0] {
            Event::Recent { entries } => entries,
            other => panic!("expected recent, got {other:?}"),
        };
        assert_eq!(entries.len(), 2);
        assert!(entries[0].filename.ends_with("c.flac"), "{entries:?}");
        assert!(entries[1].filename.ends_with("b.flac"), "{entries:?}");
    }

    #[test]
    fn opening_a_file_creates_a_job_and_the_first_play_marks_it_in_progress() {
        let store = SharedJobStore::default();
        let clock = FakeClock::new(0);
        let mut engine = tracked(&store, &clock, 50);

        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");

        let job = store.job("/media/tone.flac");
        assert_eq!(job.status, JobStatus::InProgress);
        assert_eq!(job.run_time, 0);
        assert_eq!(store.recent().len(), 1);
        assert_eq!(store.recent()[0].position, "00:00");

        engine
            .player_mut_for_test()
            .push(PlayerEvent::Duration(Some(Millis::new(6_000.0))));
        engine.handle(Command::Poll).expect("duration");

        assert_eq!(store.job("/media/tone.flac").run_time, 6);
    }

    #[test]
    fn a_timestamp_style_override_is_stored_on_the_job() {
        let store = SharedJobStore::default();
        let clock = FakeClock::new(0);
        let mut engine = tracked(&store, &clock, 50);
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");

        engine
            .handle(Command::SetStyleOverride(7))
            .expect("set style");

        assert_eq!(engine.current_job_settings().expect("job").style_id, 7);
        assert_eq!(store.job("/media/tone.flac").style_id, 7);
    }

    #[test]
    fn linking_and_unlinking_a_document_updates_the_job() {
        let store = SharedJobStore::default();
        let clock = FakeClock::new(0);
        let mut engine = tracked(&store, &clock, 50);
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");

        let linked = engine
            .handle(Command::SetDocument(
                "file:///docs/Interview One.odt".to_string(),
            ))
            .expect("link");
        assert_eq!(
            linked,
            vec![Event::Notice {
                message: "linked document: file:///docs/Interview One.odt".to_string()
            }]
        );
        assert_eq!(
            store.job("/media/tone.flac").document,
            "file:///docs/Interview One.odt"
        );
        assert_eq!(
            engine.current_job_settings().expect("job").document,
            "file:///docs/Interview One.odt"
        );

        let unlinked = engine
            .handle(Command::SetDocument(String::new()))
            .expect("unlink");
        assert_eq!(
            unlinked,
            vec![Event::Notice {
                message: "document unlinked".to_string()
            }]
        );
        assert_eq!(store.job("/media/tone.flac").document, "");
    }

    #[test]
    fn a_link_without_media_is_refused_without_writing_a_row() {
        let mut engine = engine();
        let events = engine
            .handle(Command::SetDocument("file:///docs/notes.odt".to_string()))
            .expect("link");
        assert_eq!(
            events,
            vec![Event::Notice {
                message: "store filename refused: no media is loaded".to_string()
            }]
        );
    }

    #[test]
    fn opening_a_job_offers_an_existing_linked_document() {
        let directory = tempfile::TempDir::new().expect("temp dir");
        let document = directory.path().join("Interview One.odt");
        std::fs::write(&document, b"odt").expect("document");

        let mut store = SharedJobStore::default();
        let clock = FakeClock::new(0);
        let mut job = Job::new(PathBuf::from("/media/tone.flac"));
        job.document = format!("file://{}", document.display());
        store.save_job(&job).expect("seed job");

        let mut engine = tracked(&store, &clock, 50);
        let events = engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");

        assert!(
            events.iter().any(|event| matches!(
                event,
                Event::Notice { message } if message.contains("available") && message.contains("Interview One.odt")
            )),
            "{events:?}"
        );
    }

    #[test]
    fn opening_a_job_reports_a_missing_linked_document() {
        let mut store = SharedJobStore::default();
        let clock = FakeClock::new(0);
        let mut job = Job::new(PathBuf::from("/media/tone.flac"));
        job.document = "file:///docs/Vanished.odt".to_string();
        store.save_job(&job).expect("seed job");

        let mut engine = tracked(&store, &clock, 50);
        let events = engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");

        assert!(
            events.iter().any(|event| matches!(
                event,
                Event::Notice { message } if message.contains("missing") && message.contains("Vanished.odt")
            )),
            "{events:?}"
        );
    }

    #[test]
    fn the_writer_zoom_toggles_and_is_reported() {
        let mut engine = engine();
        assert_eq!(
            engine
                .handle(Command::Action(Action::ToggleZoom))
                .expect("zoom on"),
            vec![Event::TimeZoom { active: true }]
        );
        assert_eq!(
            engine
                .handle(Command::Action(Action::ToggleZoom))
                .expect("zoom off"),
            vec![Event::TimeZoom { active: false }]
        );
    }

    #[test]
    fn marking_finished_moves_the_status_forward_but_never_back_from_invoiced() {
        let store = SharedJobStore::default();
        let clock = FakeClock::new(0);
        let mut engine = tracked(&store, &clock, 50);
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");

        let marked = engine
            .handle(Command::Action(Action::MarkFinished))
            .expect("mark");
        assert_eq!(
            marked,
            vec![Event::Notice {
                message: "marked finished: /media/tone.flac".to_string()
            }]
        );
        assert_eq!(store.job("/media/tone.flac").status, JobStatus::Finished);

        let mut invoiced = store.job("/media/tone.flac");
        invoiced.status = JobStatus::Invoiced;
        store.clone().save_job(&invoiced).expect("invoiced");
        // Reload from the shared store.
        let mut engine = tracked(&store, &clock, 50);
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");
        let refused = engine
            .handle(Command::Action(Action::MarkFinished))
            .expect("refused");
        assert!(
            matches!(&refused[..], [Event::Notice { message }] if message.contains("invoiced")),
            "{refused:?}"
        );
        assert_eq!(store.job("/media/tone.flac").status, JobStatus::Invoiced);
    }

    #[test]
    fn a_failed_load_does_not_create_or_touch_a_job() {
        let store = SharedJobStore::default();
        let clock = FakeClock::new(0);
        let mut engine = tracked(&store, &clock, 50);
        engine.player_mut_for_test().fail_next("no audio device");

        assert!(engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .is_err());

        assert!(store.0.borrow().jobs.is_empty());
        assert!(store.recent().is_empty());
    }

    #[test]
    fn a_failed_switch_does_not_attach_the_new_job() {
        let store = SharedJobStore::default();
        let clock = FakeClock::new(0);
        let mut engine = tracked(&store, &clock, 50);
        engine
            .handle(Command::Open(PathBuf::from("/media/a.flac")))
            .expect("open a");

        engine.player_mut_for_test().fail_next("unsupported codec");
        assert!(engine
            .handle(Command::Open(PathBuf::from("/media/b.flac")))
            .is_err());

        assert!(
            !store
                .0
                .borrow()
                .jobs
                .contains_key(Path::new("/media/b.flac")),
            "the rejected file must not get a job row"
        );
        // A late player event must not resurrect the rejected job either.
        engine
            .player_mut_for_test()
            .push(PlayerEvent::Duration(Some(Millis::new(1_000.0))));
        let _ = engine.handle(Command::Poll);
        assert!(!store
            .0
            .borrow()
            .jobs
            .contains_key(Path::new("/media/b.flac")));
    }

    #[test]
    fn pauses_jumps_and_work_time_accumulate_across_sessions() {
        let store = SharedJobStore::default();
        let clock = FakeClock::new(0);

        {
            let mut engine = tracked(&store, &clock, 50);
            engine
                .handle(Command::Open(PathBuf::from("/media/tone.flac")))
                .expect("open");
            engine
                .player_mut_for_test()
                .push(PlayerEvent::Duration(Some(Millis::new(60_000.0))));
            engine.handle(Command::Poll).expect("duration");
            clock.advance(10_000);
            engine
                .handle(Command::Action(Action::PlayPause))
                .expect("pause");
            engine
                .handle(Command::Action(Action::Jump {
                    by: Secs::new(-4.0),
                }))
                .expect("back");
            engine
                .handle(Command::Action(Action::Jump { by: Secs::new(2.0) }))
                .expect("forward");
            engine.handle(Command::Action(Action::Stop)).expect("stop");
        }

        let job = store.job("/media/tone.flac");
        assert_eq!(job.work_time, 10.0);
        assert_eq!(job.pause, 1);
        assert_eq!(job.jump_bwd, 1);
        assert_eq!(job.jump_fwd, 1);
        assert_eq!(job.run_time, 60);
        assert_eq!(job.level, 0.2);

        {
            let mut engine = tracked(&store, &clock, 50);
            engine
                .handle(Command::Open(PathBuf::from("/media/tone.flac")))
                .expect("reopen");
            clock.advance(5_000);
            engine.handle(Command::Action(Action::Stop)).expect("stop");
        }

        let job = store.job("/media/tone.flac");
        assert_eq!(job.work_time, 15.0);
        assert_eq!(job.pause, 1);
        assert_eq!(job.jump_bwd, 1);
        assert_eq!(job.jump_fwd, 1);
        assert_eq!(job.status, JobStatus::InProgress);
    }

    #[test]
    fn stopping_records_the_resume_position_in_recent() {
        let store = SharedJobStore::default();
        let clock = FakeClock::new(0);
        let mut engine = tracked(&store, &clock, 50);
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");
        engine
            .player_mut_for_test()
            .push(PlayerEvent::Duration(Some(Millis::new(600_000.0))));
        engine.handle(Command::Poll).expect("duration");
        engine
            .handle(Command::Action(Action::Seek {
                position: Millis::new(65_000.0),
            }))
            .expect("seek");
        engine.handle(Command::Action(Action::Stop)).expect("stop");

        let recent = store.recent();
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].filename, PathBuf::from("/media/tone.flac"));
        assert_eq!(recent[0].position, "01:05");
        assert_eq!(recent[0].icon, "audio");
        assert_eq!(recent[1].position, "00:00");
    }

    #[test]
    fn closing_the_session_writes_the_resume_position_once() {
        let store = SharedJobStore::default();
        let clock = FakeClock::new(0);
        let mut engine = tracked(&store, &clock, 50);
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");
        engine
            .handle(Command::Action(Action::Seek {
                position: Millis::new(125_000.0),
            }))
            .expect("seek");

        engine.handle(Command::Close).expect("close");
        engine.handle(Command::Close).expect("close again");

        let recent = store.recent();
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].position, "02:05");
        assert_eq!(recent[1].position, "00:00");
    }

    #[test]
    fn playing_an_assigned_file_stamps_the_recent_with_its_client() {
        let store = SharedJobStore::default();
        let clock = FakeClock::new(0);
        // Pre-seed an assigned job so the open loads its client.
        let mut job = Job::new(PathBuf::from("/media/tone.flac"));
        job.client_id = 7;
        job.status = JobStatus::InProgress;
        store
            .0
            .borrow_mut()
            .jobs
            .insert(job.audio_file.clone(), job);
        let mut engine = tracked(&store, &clock, 50);
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");
        engine
            .handle(Command::Action(Action::Seek {
                position: Millis::new(65_000.0),
            }))
            .expect("seek");
        engine.handle(Command::Action(Action::Stop)).expect("stop");

        let recent = store.recent();
        assert!(!recent.is_empty());
        assert!(
            recent.iter().all(|entry| entry.client_id == 7),
            "recent rows must carry the play-time client: {recent:?}"
        );
        assert_eq!(
            engine
                .current_job_settings()
                .map(|settings| settings.client_id),
            Some(7)
        );
    }

    #[test]
    fn paused_time_counts_as_work_time_like_the_reference() {
        let store = SharedJobStore::default();
        let clock = FakeClock::new(0);
        let mut engine = tracked(&store, &clock, 50);
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");
        clock.advance(1_000);
        engine
            .handle(Command::Action(Action::PlayPause))
            .expect("pause");
        clock.advance(2_000);
        engine.handle(Command::Action(Action::Stop)).expect("stop");

        let job = store.job("/media/tone.flac");
        assert_eq!(job.work_time, 3.0);
        assert_eq!(job.pause, 1);
    }

    #[test]
    fn a_finished_job_is_not_dragged_back_to_in_progress() {
        let store = SharedJobStore::default();
        let clock = FakeClock::new(0);
        let mut job = Job::new(PathBuf::from("/media/tone.flac"));
        job.status = JobStatus::Finished;
        job.work_time = 30.0;
        store
            .0
            .borrow_mut()
            .jobs
            .insert(job.audio_file.clone(), job);

        let mut engine = tracked(&store, &clock, 50);
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");
        clock.advance(2_500);
        engine.handle(Command::Action(Action::Stop)).expect("stop");

        let job = store.job("/media/tone.flac");
        assert_eq!(job.status, JobStatus::Finished);
        assert_eq!(job.work_time, 32.5);
    }

    #[test]
    fn recent_is_trimmed_to_the_configured_number_of_entries() {
        let store = SharedJobStore::default();
        let clock = FakeClock::new(0);
        let mut engine = tracked(&store, &clock, 2);

        for path in ["/media/a.flac", "/media/b.flac", "/media/c.flac"] {
            engine
                .handle(Command::Open(PathBuf::from(path)))
                .expect("open");
            engine.handle(Command::Action(Action::Stop)).expect("stop");
        }

        let recent = store.recent();
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].filename, PathBuf::from("/media/c.flac"));
        assert_eq!(recent[1].filename, PathBuf::from("/media/b.flac"));
    }

    #[derive(Clone, Default)]
    struct SharedPedal(Rc<RefCell<ScriptedPedal>>);

    impl SharedPedal {
        fn press(&self, key: &str) {
            self.0
                .borrow_mut()
                .press(key, crate::pedal::Modifiers::NONE);
        }

        fn release(&self, key: &str) {
            self.0
                .borrow_mut()
                .release(key, crate::pedal::Modifiers::NONE);
        }

        fn notice(&self, message: &str) {
            self.0.borrow_mut().notice(message);
        }
    }

    impl PedalSource for SharedPedal {
        fn poll(&mut self) -> Vec<PedalInput> {
            self.0.borrow_mut().poll()
        }
    }

    fn pedal_bindings(entries: &[(&str, &str)]) -> PedalBindings {
        let map: std::collections::BTreeMap<String, String> = entries
            .iter()
            .map(|(key, action)| (key.to_string(), action.to_string()))
            .collect();
        let defaults = ActionDefaults::new(4.0, 20);
        let (bindings, issues) = PedalBindings::parse(&map, &defaults);
        assert!(issues.is_empty(), "{issues:?}");
        bindings
    }

    fn attach_pedal(
        engine: &mut Engine<FakePlayer>,
        entries: &[(&str, &str)],
        classic: crate::config::PedalClassic,
    ) -> SharedPedal {
        let pedal = SharedPedal::default();
        let (controller, notices) = PedalController::new(
            pedal_bindings(entries),
            classic,
            ["BTN_0", "BTN_1", "BTN_2", "BTN_3"],
        );
        assert!(notices.is_empty(), "{notices:?}");
        engine.attach_pedal(Box::new(pedal.clone()), controller);
        pedal
    }

    #[test]
    fn a_synthetic_writer_pedal_uses_the_configured_binding() {
        let mut engine = opened();
        attach_pedal(
            &mut engine,
            &[("BTN_1", "play-pause")],
            crate::config::PedalClassic::Off,
        );

        let events = engine
            .handle(Command::SyntheticPedal(1))
            .expect("synthetic pedal");
        assert_eq!(states(&events), vec![PlaybackState::Paused]);
    }

    #[test]
    fn a_pedal_press_dispatches_its_configured_action() {
        let mut engine = opened();
        let pedal = attach_pedal(
            &mut engine,
            &[("BTN_1", "play-pause")],
            crate::config::PedalClassic::Off,
        );

        pedal.press("BTN_1");
        let events = engine.handle(Command::Poll).expect("poll");

        assert_eq!(states(&events), vec![PlaybackState::Paused]);
    }

    #[test]
    fn a_fourth_pedal_can_be_bound() {
        let mut engine = opened();
        let pedal = attach_pedal(
            &mut engine,
            &[("BTN_3", "mute")],
            crate::config::PedalClassic::Off,
        );

        pedal.press("BTN_3");
        let events = engine.handle(Command::Poll).expect("poll");

        assert!(events.contains(&Event::Volume {
            volume: 100,
            muted: true
        }));
    }

    #[test]
    fn an_unbound_pedal_key_is_reported_and_does_not_stop_the_session() {
        let mut engine = opened();
        let pedal = attach_pedal(
            &mut engine,
            &[("BTN_0", "jump-back")],
            crate::config::PedalClassic::Off,
        );

        pedal.press("BTN_9");
        let events = engine.handle(Command::Poll).expect("poll");

        assert!(
            events.iter().any(
                |event| matches!(event, Event::Notice { message } if message.contains("BTN_9"))
            ),
            "{events:?}"
        );

        // Repeated unknown keys must not repeat the notice.
        pedal.press("BTN_9");
        let events = engine.handle(Command::Poll).expect("poll");
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, Event::Notice { .. })),
            "{events:?}"
        );
    }

    #[test]
    fn a_deactivated_modifier_alternate_is_silent() {
        let mut engine = opened();
        let pedal = attach_pedal(
            &mut engine,
            &[("BTN_0", "jump-back")],
            crate::config::PedalClassic::Off,
        );

        pedal
            .0
            .borrow_mut()
            .push(PedalInput::Event(crate::pedal::PedalEvent {
                key: "BTN_0".to_string(),
                transition: crate::pedal::PedalTransition::Down,
                modifiers: crate::pedal::Modifiers {
                    ctrl: true,
                    ..crate::pedal::Modifiers::NONE
                },
            }));
        let events = engine.handle(Command::Poll).expect("poll");
        assert!(events.is_empty(), "{events:?}");
    }

    #[test]
    fn a_source_notice_is_forwarded_without_ending_the_session() {
        let mut engine = opened();
        let pedal = attach_pedal(
            &mut engine,
            &[("BTN_0", "jump-back")],
            crate::config::PedalClassic::Off,
        );

        pedal.notice("foot pedal was disconnected");
        let events = engine.handle(Command::Poll).expect("poll");

        assert_eq!(
            events,
            vec![Event::Notice {
                message: "foot pedal was disconnected".to_string()
            }]
        );
    }

    #[test]
    fn classic_hold_to_play_is_evaluated_in_event_order() {
        let mut engine = opened();
        let pedal = attach_pedal(
            &mut engine,
            &[("BTN_1", "play-pause")],
            crate::config::PedalClassic::HoldToPlay,
        );

        // Pressing while playing does nothing; releasing pauses.
        pedal.press("BTN_1");
        assert!(states(&engine.handle(Command::Poll).expect("poll")).is_empty());
        pedal.release("BTN_1");
        assert_eq!(
            states(&engine.handle(Command::Poll).expect("poll")),
            vec![PlaybackState::Paused]
        );

        // Pressing while paused starts playback; releasing pauses again.
        pedal.press("BTN_1");
        assert_eq!(
            states(&engine.handle(Command::Poll).expect("poll")),
            vec![PlaybackState::Playing]
        );
        pedal.release("BTN_1");
        assert_eq!(
            states(&engine.handle(Command::Poll).expect("poll")),
            vec![PlaybackState::Paused]
        );
    }

    #[test]
    fn pedal_events_before_a_file_is_open_are_ignored() {
        let mut engine = engine();
        let pedal = attach_pedal(
            &mut engine,
            &[("BTN_1", "play-pause")],
            crate::config::PedalClassic::Off,
        );

        pedal.press("BTN_1");
        let events = engine.handle(Command::Poll).expect("poll");
        assert!(events.is_empty(), "{events:?}");
    }

    fn silence_engine(
        store: &SharedJobStore,
        runner: &SharedRunner,
    ) -> Engine<FakePlayer, SharedJobStore, FakeClock> {
        let clock = FakeClock::new(0);
        let mut engine = tracked(store, &clock, 50);
        engine.set_process_runner(runner.clone());
        engine
    }

    fn queue_detection(runner: &SharedRunner, output: &str) {
        runner.output(Some(0), "mean_volume: -20.2 dB\n");
        runner.output(Some(0), output);
    }

    /// Poll until the background detection finishes, collecting every
    /// event it reports on the way.
    fn poll_until_detection_finishes(
        engine: &mut Engine<FakePlayer, SharedJobStore, FakeClock>,
    ) -> Vec<Event> {
        let mut events = Vec::new();
        for _ in 0..200 {
            let batch = engine.handle(Command::Poll).expect("poll");
            let done = batch.iter().any(|event| match event {
                Event::SilenceDetectionFinished { .. } => true,
                Event::Notice { message } => message.contains("silence detection failed"),
                _ => false,
            });
            events.extend(batch);
            if done {
                return events;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("background detection did not finish: {events:?}");
    }

    fn two_silences() -> Vec<Silence> {
        vec![
            Silence::new(11_000.0, 19_000.0, 10_000.0),
            Silence::new(31_000.0, 39_000.0, 10_000.0),
        ]
    }

    /// A runner that blocks inside `run` until the test releases it, so a
    /// test can prove dispatch returns while detection is still running.
    #[derive(Clone, Default)]
    struct BlockingRunner {
        state: Arc<(Mutex<BlockingState>, std::sync::Condvar)>,
    }

    #[derive(Default)]
    struct BlockingState {
        released: bool,
        outputs: std::collections::VecDeque<ProcessOutput>,
    }

    impl BlockingRunner {
        fn output(&self, stream: &str) {
            self.state
                .0
                .lock()
                .expect("blocking lock")
                .outputs
                .push_back(ProcessOutput {
                    status: Some(0),
                    stdout: String::new(),
                    stderr: stream.to_string(),
                });
        }

        fn release(&self) {
            let (lock, condvar) = &*self.state;
            lock.lock().expect("blocking lock").released = true;
            condvar.notify_all();
        }
    }

    impl ProcessRunner for BlockingRunner {
        fn run(&mut self, request: &ProcessRequest) -> Result<ProcessOutput, ProcessError> {
            let (lock, condvar) = &*self.state;
            let mut state = lock.lock().expect("blocking lock");
            while !state.released {
                state = condvar.wait(state).expect("blocking lock");
            }
            let _ = request;
            Ok(state.outputs.pop_front().unwrap_or(ProcessOutput {
                status: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            }))
        }
    }

    #[test]
    fn detection_uses_the_command_length_and_modifier_override() {
        let store = SharedJobStore::default();
        let runner = SharedRunner::default();
        let mut engine = silence_engine(&store, &runner);
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");
        queue_detection(
            &runner,
            "silence_start: 3.0\nsilence_end: 12.0 | silence_duration: 9.0\n",
        );
        engine
            .handle(Command::Action(Action::DetectSilences {
                min_seconds: Some(3),
                db_modifier: Some(-5),
            }))
            .expect("detect");
        poll_until_detection_finishes(&mut engine);

        let requests = runner.requests();
        assert_eq!(requests.len(), 2);
        let detect = &requests[1];
        assert!(
            detect
                .args
                .iter()
                .any(|arg| arg == "silencedetect=noise=-15dB:d=3"),
            "mean -20 minus modifier -5, min 3: {detect:?}"
        );
    }

    #[test]
    fn detection_dispatch_does_not_block_and_a_second_run_is_refused() {
        let store = SharedJobStore::default();
        let runner = BlockingRunner::default();
        runner.output("mean_volume: -20.2 dB\n");
        runner.output("silence_start: 3.0\nsilence_end: 12.0 | silence_duration: 9.0\n");
        let clock = FakeClock::new(0);
        let mut engine = tracked(&store, &clock, 50);
        engine.set_process_runner(runner.clone());
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");

        // The runner is still blocked here; dispatch must return at once.
        let started = engine
            .handle(Command::Action(Action::DetectSilences {
                min_seconds: None,
                db_modifier: None,
            }))
            .expect("detect");
        assert_eq!(
            started,
            vec![Event::SilenceDetectStarted {
                path: "/media/tone.flac".to_string()
            }]
        );
        // Playback commands still dispatch while detection runs.
        let paused = engine
            .handle(Command::Action(Action::Pause))
            .expect("pause during detection");
        assert!(matches!(paused[0], Event::State { .. }), "{paused:?}");

        let refused = engine
            .handle(Command::Action(Action::DetectSilences {
                min_seconds: None,
                db_modifier: None,
            }))
            .expect("second detect");
        assert!(
            matches!(&refused[..], [Event::Notice { message }] if message.contains("already running")),
            "{refused:?}"
        );

        runner.release();
        let events = poll_until_detection_finishes(&mut engine);
        assert!(
            events.iter().any(|event| matches!(
                event,
                Event::SilenceDetectionFinished { silences, .. } if silences.len() == 1
            )),
            "{events:?}"
        );
        assert_eq!(
            store.silences("/media/tone.flac"),
            vec![Silence::new(4_000.0, 11_000.0, 9_000.0)]
        );
    }

    #[test]
    fn opening_a_new_file_cancels_stale_detection_results() {
        let store = SharedJobStore::default();
        let runner = BlockingRunner::default();
        runner.output("mean_volume: -20.2 dB\n");
        runner.output("silence_start: 3.0\nsilence_end: 12.0 | silence_duration: 9.0\n");
        let clock = FakeClock::new(0);
        let mut engine = tracked(&store, &clock, 50);
        engine.set_process_runner(runner.clone());
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");
        engine
            .handle(Command::Action(Action::DetectSilences {
                min_seconds: None,
                db_modifier: None,
            }))
            .expect("detect");

        engine
            .handle(Command::Open(PathBuf::from("/media/other.flac")))
            .expect("open other");
        runner.release();

        // The stale run finishes but must register nothing anywhere.
        for _ in 0..50 {
            engine.handle(Command::Poll).expect("poll");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(store.silences("/media/tone.flac").is_empty());
        assert!(store.silences("/media/other.flac").is_empty());
    }

    #[test]
    fn stopping_cancels_detection_and_registers_nothing() {
        let store = SharedJobStore::default();
        let runner = BlockingRunner::default();
        runner.output("mean_volume: -20.2 dB\n");
        runner.output("silence_start: 3.0\nsilence_end: 12.0 | silence_duration: 9.0\n");
        let clock = FakeClock::new(0);
        let mut engine = tracked(&store, &clock, 50);
        engine.set_process_runner(runner.clone());
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");
        engine
            .handle(Command::Action(Action::DetectSilences {
                min_seconds: None,
                db_modifier: None,
            }))
            .expect("detect");
        engine.handle(Command::Action(Action::Stop)).expect("stop");
        runner.release();
        for _ in 0..50 {
            engine.handle(Command::Poll).expect("poll");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(store.silences("/media/tone.flac").is_empty());
    }

    #[test]
    fn a_failed_detection_reports_one_notice_and_registers_nothing() {
        let store = SharedJobStore::default();
        let runner = SharedRunner::default();
        runner.output(Some(1), "No such file or directory");
        let mut engine = silence_engine(&store, &runner);
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");

        engine
            .handle(Command::Action(Action::DetectSilences {
                min_seconds: None,
                db_modifier: None,
            }))
            .expect("detect");
        let events = poll_until_detection_finishes(&mut engine);
        let notices: Vec<&Event> = events
            .iter()
            .filter(|event| matches!(event, Event::Notice { .. }))
            .collect();
        assert_eq!(notices.len(), 1, "{events:?}");
        assert!(
            matches!(notices[0], Event::Notice { message } if message.contains("silence detection failed")),
            "{events:?}"
        );
        assert!(!events
            .iter()
            .any(|event| matches!(event, Event::SilenceDetectionFinished { .. })));
        assert!(store.silences("/media/tone.flac").is_empty());
    }

    #[test]
    fn detection_registers_silences_and_replaces_the_previous_set() {
        let store = SharedJobStore::default();
        let runner = SharedRunner::default();
        let mut engine = silence_engine(&store, &runner);
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");

        queue_detection(
            &runner,
            "silence_start: 3.0\nsilence_end: 12.0 | silence_duration: 9.0\n",
        );
        let started = engine
            .handle(Command::Action(Action::DetectSilences {
                min_seconds: None,
                db_modifier: None,
            }))
            .expect("detect");
        assert_eq!(
            started,
            vec![Event::SilenceDetectStarted {
                path: "/media/tone.flac".to_string()
            }]
        );
        let events = poll_until_detection_finishes(&mut engine);
        assert!(
            events.contains(&Event::SilenceDetected {
                path: "/media/tone.flac".to_string(),
                silence: Silence::new(4_000.0, 11_000.0, 9_000.0),
            }),
            "{events:?}"
        );
        assert!(
            events.contains(&Event::SilenceDetectionFinished {
                path: "/media/tone.flac".to_string(),
                silences: vec![Silence::new(4_000.0, 11_000.0, 9_000.0)],
            }),
            "{events:?}"
        );
        assert_eq!(
            store.silences("/media/tone.flac"),
            vec![Silence::new(4_000.0, 11_000.0, 9_000.0)]
        );
        let requests = runner.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[1]
                .args
                .iter()
                .find(|arg| arg.starts_with("silencedetect")),
            Some(&"silencedetect=noise=-17dB:d=5".to_string())
        );

        queue_detection(
            &runner,
            "silence_start: 30.0\nsilence_end: 40.0 | silence_duration: 10.0\n",
        );
        engine
            .handle(Command::Action(Action::DetectSilences {
                min_seconds: None,
                db_modifier: None,
            }))
            .expect("re-detect");
        poll_until_detection_finishes(&mut engine);
        assert_eq!(
            store.silences("/media/tone.flac"),
            vec![Silence::new(31_000.0, 39_000.0, 10_000.0)],
            "re-running detection must replace, not append"
        );
    }

    #[test]
    fn a_detection_run_without_results_is_a_notice() {
        let store = SharedJobStore::default();
        let runner = SharedRunner::default();
        let mut engine = silence_engine(&store, &runner);
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");

        queue_detection(&runner, "");
        engine
            .handle(Command::Action(Action::DetectSilences {
                min_seconds: None,
                db_modifier: None,
            }))
            .expect("detect");
        let events = poll_until_detection_finishes(&mut engine);
        assert!(
            events.iter().any(|event| matches!(
                event,
                Event::SilenceDetectionFinished { silences, .. } if silences.is_empty()
            )),
            "{events:?}"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                Event::Notice { message } if message.contains("no silences detected")
            )),
            "{events:?}"
        );
        assert!(store.silences("/media/tone.flac").is_empty());
    }

    #[test]
    fn previous_and_next_silence_seek_to_the_registered_start() {
        let store = SharedJobStore::default();
        store.set_silences("/media/tone.flac", two_silences());
        let runner = SharedRunner::default();
        let mut engine = silence_engine(&store, &runner);
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");
        engine
            .handle(Command::Action(Action::Seek {
                position: Millis::new(20_000.0),
            }))
            .expect("position");

        let previous = engine
            .handle(Command::Action(Action::PreviousSilence))
            .expect("previous");
        assert_eq!(positions(&previous), vec![11_000.0]);

        engine
            .handle(Command::Action(Action::Seek {
                position: Millis::new(20_000.0),
            }))
            .expect("position");
        let next = engine
            .handle(Command::Action(Action::NextSilence))
            .expect("next");
        assert_eq!(positions(&next), vec![31_000.0]);
    }

    #[test]
    fn silence_navigation_without_registered_data_is_a_notice() {
        let store = SharedJobStore::default();
        let runner = SharedRunner::default();
        let mut engine = silence_engine(&store, &runner);
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");

        let events = engine
            .handle(Command::Action(Action::PreviousSilence))
            .expect("previous");
        assert!(
            matches!(&events[..], [Event::Notice { message }] if message.contains("no silences registered")),
            "{events:?}"
        );

        store.set_silences("/media/tone.flac", two_silences());
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("reopen");
        engine
            .handle(Command::Action(Action::Seek {
                position: Millis::ZERO,
            }))
            .expect("position");
        let before_first = engine
            .handle(Command::Action(Action::PreviousSilence))
            .expect("previous");
        assert!(
            matches!(&before_first[..], [Event::Notice { message }] if message.contains("no previous silence")),
            "{before_first:?}"
        );
    }

    #[test]
    fn automatic_skipping_moves_past_a_registered_silence_when_enabled() {
        let store = SharedJobStore::default();
        store.set_silences(
            "/media/tone.flac",
            vec![Silence::new(11_000.0, 19_000.0, 10_000.0)],
        );
        let runner = SharedRunner::default();
        let mut engine = silence_engine(&store, &runner);
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");

        engine
            .player_mut_for_test()
            .push(PlayerEvent::Position(Millis::new(11_200.0)));
        let not_enabled = engine.handle(Command::Poll).expect("poll");
        assert_eq!(positions(&not_enabled), vec![11_200.0]);
        assert!(!not_enabled
            .iter()
            .any(|event| matches!(event, Event::SilenceSkip { .. })));

        let enabled = engine
            .handle(Command::Action(Action::SetSilenceJump { enabled: true }))
            .expect("enable");
        assert_eq!(enabled, vec![Event::SilenceJump { enabled: true }]);

        engine
            .player_mut_for_test()
            .push(PlayerEvent::Position(Millis::new(11_400.0)));
        let skipped = engine.handle(Command::Poll).expect("poll");
        assert!(
            skipped.contains(&Event::SilenceSkip {
                from_ms: 11_400.0,
                to_ms: 19_000.0
            }),
            "{skipped:?}"
        );
        assert_eq!(positions(&skipped).last(), Some(&19_000.0));
        assert!(engine
            .player_mut_for_test()
            .commands()
            .contains(&PlayerCommand::SeekAbsolute(Millis::new(19_000.0))));
        assert!(engine.status().silence_jump);
    }

    #[test]
    fn enabling_silence_jumping_without_data_is_refused() {
        let store = SharedJobStore::default();
        let runner = SharedRunner::default();
        let mut engine = silence_engine(&store, &runner);
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");

        let events = engine
            .handle(Command::Action(Action::SetSilenceJump { enabled: true }))
            .expect("enable");
        assert!(
            matches!(&events[..], [Event::Notice { message }] if message.contains("silence-detect")),
            "{events:?}"
        );
        assert!(!engine.status().silence_jump);
    }

    #[test]
    fn registered_silences_survive_a_new_session() {
        let store = SharedJobStore::default();
        let runner = SharedRunner::default();

        {
            let mut engine = silence_engine(&store, &runner);
            engine
                .handle(Command::Open(PathBuf::from("/media/tone.flac")))
                .expect("open");
            queue_detection(
                &runner,
                "silence_start: 3.0\nsilence_end: 12.0 | silence_duration: 9.0\n",
            );
            engine
                .handle(Command::Action(Action::DetectSilences {
                    min_seconds: None,
                    db_modifier: None,
                }))
                .expect("detect");
            poll_until_detection_finishes(&mut engine);
            engine.handle(Command::Close).expect("close");
        }

        let mut reopened = silence_engine(&store, &runner);
        reopened
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("reopen");
        let events = reopened
            .handle(Command::Action(Action::ListSilences))
            .expect("list");
        assert_eq!(
            events,
            vec![Event::Silences {
                silences: vec![Silence::new(4_000.0, 11_000.0, 9_000.0)]
            }]
        );
    }

    #[test]
    fn silence_navigation_after_end_reloads_like_an_ordinary_seek() {
        let store = SharedJobStore::default();
        store.set_silences("/media/tone.flac", two_silences());
        let runner = SharedRunner::default();
        let mut engine = silence_engine(&store, &runner);
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");
        engine
            .player_mut_for_test()
            .push(PlayerEvent::Duration(Some(Millis::new(120_000.0))));
        engine.handle(Command::Poll).expect("duration");
        engine.player_mut_for_test().push(PlayerEvent::EndFile {
            reason: EndReason::Eof,
            message: None,
        });
        engine.handle(Command::Poll).expect("end");

        let events = engine
            .handle(Command::Action(Action::PreviousSilence))
            .expect("previous after end");

        assert!(states(&events).contains(&PlaybackState::Playing));
        assert_eq!(positions(&events).last(), Some(&31_000.0));
        assert_eq!(engine.status().state, PlaybackState::Playing);
        assert_eq!(engine.status().position_ms, 31_000.0);
    }

    #[test]
    fn a_silence_can_be_selected_from_the_registered_list() {
        let store = SharedJobStore::default();
        store.set_silences("/media/tone.flac", two_silences());
        let runner = SharedRunner::default();
        let mut engine = silence_engine(&store, &runner);
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");

        let events = engine
            .handle(Command::Action(Action::JumpToSilence { index: 2 }))
            .expect("goto");
        assert_eq!(positions(&events), vec![31_000.0]);

        let missing = engine
            .handle(Command::Action(Action::JumpToSilence { index: 9 }))
            .expect("missing");
        assert!(
            matches!(&missing[..], [Event::Notice { message }] if message.contains("no silence 9")),
            "{missing:?}"
        );
    }

    #[test]
    fn a_detection_derived_silence_lands_on_its_registered_start() {
        // Raw ffmpeg gap 10.2-20.8 s (duration 10.6 s) registers as
        // start 11 s / end 19 s. The old jump-int(duration) target was
        // 9 s, 2 s before the registered start.
        let store = SharedJobStore::default();
        store.set_silences(
            "/media/tone.flac",
            vec![Silence::new(11_000.0, 19_000.0, 10_600.0)],
        );
        let runner = SharedRunner::default();
        let mut engine = silence_engine(&store, &runner);
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");
        engine
            .handle(Command::Action(Action::Seek {
                position: Millis::ZERO,
            }))
            .expect("position");

        let next = engine
            .handle(Command::Action(Action::NextSilence))
            .expect("next");
        assert_eq!(positions(&next), vec![11_000.0]);

        let goto = engine
            .handle(Command::Action(Action::JumpToSilence { index: 1 }))
            .expect("goto");
        assert_eq!(positions(&goto), vec![11_000.0]);
    }

    #[test]
    fn stopping_turns_silence_jumping_off_like_the_reference_menu() {
        let store = SharedJobStore::default();
        store.set_silences("/media/tone.flac", two_silences());
        let runner = SharedRunner::default();
        let mut engine = silence_engine(&store, &runner);
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");
        engine
            .handle(Command::Action(Action::SetSilenceJump { enabled: true }))
            .expect("enable");

        let events = engine.handle(Command::Action(Action::Stop)).expect("stop");

        assert!(
            events.contains(&Event::SilenceJump { enabled: false }),
            "{events:?}"
        );
        assert!(!engine.status().silence_jump);
    }

    #[test]
    fn reduction_writes_a_new_file_and_leaves_the_original() {
        let directory = tempfile::TempDir::new().expect("temp dir");
        let original = directory.path().join("interview.flac");
        std::fs::write(&original, b"original audio").expect("original");
        let reduced = directory.path().join("interview_reduced.flac");
        std::fs::write(&reduced, b"reduced audio").expect("reduced output");

        let store = SharedJobStore::default();
        let runner = SharedRunner::default();
        let mut engine = silence_engine(&store, &runner);
        engine
            .handle(Command::Open(original.clone()))
            .expect("open");

        let events = engine
            .handle(Command::Action(Action::ReduceSilences {
                max_seconds: Some(Secs::new(0.4)),
            }))
            .expect("reduce");
        assert!(
            matches!(&events[..], [Event::Notice { message }] if message.contains("_reduced") && message.contains("untouched")),
            "{events:?}"
        );
        assert_eq!(
            std::fs::read(&original).expect("original"),
            b"original audio"
        );
        assert_eq!(std::fs::read(&reduced).expect("reduced"), b"reduced audio");
        let requests = runner.requests();
        assert_eq!(requests[0].program, "sox");
        assert!(requests[0].args.iter().any(|arg| arg == "0.4"));
        assert!(requests[0].args.contains(&reduced.display().to_string()));
    }

    fn queued_engine(
        store: &SharedJobStore,
        paths: &[&str],
    ) -> Engine<FakePlayer, SharedJobStore, FakeClock> {
        let clock = FakeClock::new(0);
        let mut engine = tracked(store, &clock, 50);
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");
        engine
            .handle(Command::Action(Action::QueueAdd {
                paths: paths.iter().map(PathBuf::from).collect(),
            }))
            .expect("queue add");
        engine
    }

    #[test]
    fn files_can_be_added_and_listed_with_their_status() {
        let store = SharedJobStore::default();
        let mut engine = queued_engine(&store, &["/media/tone.flac", "/media/unplayed.flac"]);

        let listed = engine
            .handle(Command::Action(Action::QueueList))
            .expect("list");
        let state = last_queue(&listed);
        assert_eq!(state.entries.len(), 2);
        assert_eq!(state.entries[0].filename, PathBuf::from("/media/tone.flac"));
        assert_eq!(state.entries[0].status, Some(JobStatus::InProgress));
        assert_eq!(
            state.entries[1].filename,
            PathBuf::from("/media/unplayed.flac")
        );
        assert_eq!(state.entries[1].status, None);
        assert_eq!(state.position, 1, "the open file is the first entry");
        assert_eq!(state.remaining, 1);
        assert_eq!(state.order, QueueOrder::Sequential);
        assert!(!state.play_through);
    }

    #[test]
    fn next_and_previous_report_position_and_remaining() {
        let store = SharedJobStore::default();
        let mut engine = queued_engine(&store, &["/media/a.flac", "/media/b.flac"]);
        // The current file is not queued, so the first step starts at entry 1.
        engine
            .handle(Command::Action(Action::QueueRemove { path: None }))
            .expect("remove tone");

        let first = engine
            .handle(Command::Action(Action::QueueNext))
            .expect("next");
        assert!(first.contains(&Event::File {
            path: "/media/a.flac".to_string()
        }));
        let state = last_queue(&first);
        assert_eq!(state.position, 1);
        assert_eq!(state.remaining, 1);

        let second = engine
            .handle(Command::Action(Action::QueueNext))
            .expect("next");
        assert!(second.contains(&Event::File {
            path: "/media/b.flac".to_string()
        }));
        let state = last_queue(&second);
        assert_eq!(state.position, 2);
        assert_eq!(state.remaining, 0);

        let back = engine
            .handle(Command::Action(Action::QueuePrevious))
            .expect("previous");
        assert!(back.contains(&Event::File {
            path: "/media/a.flac".to_string()
        }));
        assert_eq!(last_queue(&back).position, 1);

        let at_start = engine
            .handle(Command::Action(Action::QueuePrevious))
            .expect("previous at start");
        assert!(
            matches!(&at_start[..], [Event::Notice { message }, ..] if message.contains("start of the job queue")),
            "{at_start:?}"
        );
        assert_eq!(last_queue(&at_start).position, 0);
    }

    #[test]
    fn reaching_the_end_is_reported_and_the_session_stays_usable() {
        let store = SharedJobStore::default();
        let mut engine = queued_engine(&store, &["/media/a.flac"]);
        engine
            .handle(Command::Action(Action::QueueRemove { path: None }))
            .expect("remove tone");
        engine
            .handle(Command::Action(Action::QueueNext))
            .expect("to a");

        let past_end = engine
            .handle(Command::Action(Action::QueueNext))
            .expect("past end");
        assert!(
            matches!(&past_end[..], [Event::Notice { message }, ..] if message.contains("end of the job queue")),
            "{past_end:?}"
        );
        let state = last_queue(&past_end);
        assert_eq!(state.position, 0);
        assert!(!state.play_through);
        assert_eq!(state.order, QueueOrder::Sequential);

        // A second forward step starts from the beginning instead of trapping
        // the session at the end.
        let restart = engine
            .handle(Command::Action(Action::QueueNext))
            .expect("restart");
        assert!(restart.contains(&Event::File {
            path: "/media/a.flac".to_string()
        }));
        assert_eq!(last_queue(&restart).position, 1);

        // Ordinary transport still works after the queue boundary.
        let paused = engine
            .handle(Command::Action(Action::Pause))
            .expect("pause");
        assert!(states(&paused).contains(&PlaybackState::Paused));
    }

    #[test]
    fn play_through_advances_at_end_of_file_and_stops_cleanly() {
        let store = SharedJobStore::default();
        let mut engine = queued_engine(&store, &["/media/a.flac", "/media/b.flac"]);
        engine
            .handle(Command::Action(Action::QueueRemove { path: None }))
            .expect("remove tone");

        let started = engine
            .handle(Command::Action(Action::QueuePlay))
            .expect("play queue");
        assert!(started.contains(&Event::File {
            path: "/media/a.flac".to_string()
        }));
        let state = last_queue(&started);
        assert!(state.play_through);
        assert_eq!(state.order, QueueOrder::Sequential);

        engine.player_mut_for_test().push(PlayerEvent::EndFile {
            reason: EndReason::Eof,
            message: None,
        });
        let advanced = engine.handle(Command::Poll).expect("end of a");
        assert!(advanced.contains(&Event::File {
            path: "/media/b.flac".to_string()
        }));
        assert_eq!(engine.status().path.as_deref(), Some("/media/b.flac"));
        assert_eq!(engine.status().state, PlaybackState::Playing);
        let state = last_queue(&advanced);
        assert_eq!(state.position, 2);
        assert_eq!(state.remaining, 0);

        engine.player_mut_for_test().push(PlayerEvent::EndFile {
            reason: EndReason::Eof,
            message: None,
        });
        let finished = engine.handle(Command::Poll).expect("end of b");
        assert!(
            finished.iter().any(
                |event| matches!(event, Event::Notice { message } if message.contains("end of the job queue"))
            ),
            "{finished:?}"
        );
        assert_eq!(engine.status().state, PlaybackState::Ended);
        assert_eq!(last_queue(&finished).position, 0);
        assert!(!last_queue(&finished).play_through);
    }

    #[test]
    fn random_play_through_is_reported_and_never_repeats_immediately() {
        let store = SharedJobStore::default();
        let mut engine =
            queued_engine(&store, &["/media/a.flac", "/media/b.flac", "/media/c.flac"]);
        engine
            .handle(Command::Action(Action::QueueRemove { path: None }))
            .expect("remove tone");

        let started = engine
            .handle(Command::Action(Action::QueueRandom))
            .expect("random queue");
        let state = last_queue(&started);
        assert_eq!(state.order, QueueOrder::Random);
        assert!(state.play_through);
        let mut previous = engine.status().path.clone().expect("file");

        for _ in 0..5 {
            engine.player_mut_for_test().push(PlayerEvent::EndFile {
                reason: EndReason::Eof,
                message: None,
            });
            let events = engine.handle(Command::Poll).expect("end");
            let state = last_queue(&events);
            assert_eq!(state.order, QueueOrder::Random);
            assert_eq!(engine.status().state, PlaybackState::Playing);
            let next = engine.status().path.clone().expect("file");
            assert_ne!(next, previous, "random play-through must move");
            previous = next;
        }

        let sequential = engine
            .handle(Command::Action(Action::QueuePlay))
            .expect("sequential queue");
        assert_eq!(last_queue(&sequential).order, QueueOrder::Sequential);
    }

    #[test]
    fn removing_and_clearing_update_the_list_immediately() {
        let store = SharedJobStore::default();
        let mut engine = queued_engine(
            &store,
            &["/media/tone.flac", "/media/a.flac", "/media/b.flac"],
        );

        let removed = engine
            .handle(Command::Action(Action::QueueRemove {
                path: Some(PathBuf::from("/media/a.flac")),
            }))
            .expect("remove a");
        let state = last_queue(&removed);
        assert_eq!(
            state
                .entries
                .iter()
                .map(|entry| entry.filename.display().to_string())
                .collect::<Vec<_>>(),
            vec!["/media/tone.flac", "/media/b.flac"]
        );

        let cleared = engine
            .handle(Command::Action(Action::QueueClear))
            .expect("clear");
        assert!(last_queue(&cleared).entries.is_empty());
        assert!(store.queued().is_empty());
    }

    #[test]
    fn marking_finished_removes_the_job_from_the_queue() {
        let store = SharedJobStore::default();
        let mut engine = queued_engine(&store, &["/media/tone.flac"]);

        let events = engine
            .handle(Command::Action(Action::MarkFinished))
            .expect("mark finished");
        assert!(
            events
                .iter()
                .any(|event| matches!(event, Event::Queue { .. })),
            "{events:?}"
        );
        assert!(last_queue(&events).entries.is_empty());
        assert!(store.queued().is_empty());
    }

    #[test]
    fn deleting_a_job_removes_its_queue_entry() {
        let store = SharedJobStore::default();
        let mut engine = queued_engine(&store, &["/media/tone.flac"]);

        let events = engine
            .handle(Command::Action(Action::DeleteJob { path: None }))
            .expect("delete job");
        assert!(
            matches!(&events[..], [Event::Notice { message }] if message.contains("deleted job record")),
            "{events:?}"
        );
        assert!(store.queued().is_empty());
        assert!(store.0.borrow().jobs.is_empty());
    }

    #[test]
    fn queue_contents_survive_a_new_engine() {
        let store = SharedJobStore::default();
        {
            let mut engine = queued_engine(&store, &["/media/a.flac", "/media/b.flac"]);
            engine.handle(Command::Close).expect("close");
        }

        let clock = FakeClock::new(0);
        let mut reopened = tracked(&store, &clock, 50);
        let listed = reopened
            .handle(Command::Action(Action::QueueList))
            .expect("list");
        let state = last_queue(&listed);
        assert_eq!(state.entries.len(), 2);
        assert_eq!(state.entries[0].filename, PathBuf::from("/media/a.flac"));
        assert_eq!(state.entries[1].filename, PathBuf::from("/media/b.flac"));
    }

    fn last_eq(events: &[Event]) -> &Event {
        events
            .iter()
            .rev()
            .find(|event| matches!(event, Event::Equalizer { .. }))
            .unwrap_or_else(|| panic!("no equaliser event in {events:?}"))
    }

    fn eq_preset(event: &Event) -> &str {
        match event {
            Event::Equalizer { preset, .. } => preset,
            _ => panic!("not an equaliser event: {event:?}"),
        }
    }

    fn has_filter_chain<S: JobStore, C: Clock>(
        engine: &Engine<FakePlayer, S, C>,
        needle: &str,
    ) -> bool {
        engine.player.commands().iter().any(|command| {
            matches!(
                command,
                PlayerCommand::SetAudioFilter(Some(chain)) if chain.contains(needle)
            )
        })
    }

    #[test]
    fn opening_a_file_applies_the_default_equaliser_setting() {
        let mut engine = engine();
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");

        let status = engine.status();
        assert_eq!(status.eq_preset, "Default");
        assert!(!status.eq_enabled);
        assert!(engine
            .player
            .commands()
            .iter()
            .any(|command| { matches!(command, PlayerCommand::SetAudioFilter(None)) }));
    }

    #[test]
    fn selecting_a_preset_applies_its_bands_and_remembers_it_per_job() {
        let store = SharedJobStore::default();
        let clock = FakeClock::new(0);
        let mut engine = tracked(&store, &clock, 50);
        engine.configure_equalizer(
            EqConfig {
                enabled: true,
                ..EqConfig::default()
            },
            PresetLibrary::shipped(),
            Vec::new(),
        );
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");

        let events = engine
            .handle(Command::Action(Action::SelectEqPreset {
                name: "Bass".to_string(),
            }))
            .expect("preset");
        assert_eq!(eq_preset(last_eq(&events)), "Bass");
        assert!(
            has_filter_chain(&engine, "equalizer=f=50:width_type=o:width=1:g=-16"),
            "{:?}",
            engine.player.commands()
        );
        assert_eq!(store.job("/media/tone.flac").eq_setting, "Bass");
        assert!(!engine.status().eq_modified);
    }

    #[test]
    fn selecting_a_preset_enables_the_bands() {
        let mut engine = engine();
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");
        assert!(!engine.status().eq_enabled);

        engine
            .handle(Command::Action(Action::SelectEqPreset {
                name: "Bass".to_string(),
            }))
            .expect("preset");
        assert!(engine.status().eq_enabled);
        assert!(has_filter_chain(&engine, "equalizer=f=50"));
    }

    #[test]
    fn a_missing_preset_does_not_erase_the_stored_name() {
        let store = SharedJobStore::default();
        let path = PathBuf::from("/media/tone.flac");
        let mut job = Job::new(path.clone());
        job.eq_setting = "Ghost".to_string();
        store.0.borrow_mut().jobs.insert(path.clone(), job);

        let clock = FakeClock::new(0);
        let mut engine = tracked(&store, &clock, 50);
        let events = engine.handle(Command::Open(path.clone())).expect("open");
        assert!(
            events.iter().any(|event| {
                matches!(event, Event::Notice { message } if message.contains("Ghost"))
            }),
            "{events:?}"
        );
        assert_eq!(store.job("/media/tone.flac").eq_setting, "Ghost");
    }

    #[test]
    fn a_missing_preset_falls_back_to_default_with_a_notice() {
        let mut engine = engine();
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");

        let events = engine
            .handle(Command::Action(Action::SelectEqPreset {
                name: "Neverseen".to_string(),
            }))
            .expect("missing preset is not fatal");
        assert_eq!(eq_preset(last_eq(&events)), "Default");
        assert!(
            events.iter().any(|event| {
                matches!(event, Event::Notice { message } if message.contains("Neverseen"))
            }),
            "{events:?}"
        );
    }

    #[test]
    fn band_gains_reject_values_outside_the_documented_range() {
        let mut engine = engine();
        let error = engine
            .handle(Command::Action(Action::SetEqGain {
                band: 1,
                gain: 30.5,
            }))
            .expect_err("gain above +30 dB");
        assert!(
            matches!(
                error,
                EngineError::Equalizer(EqError::GainOutOfRange { .. })
            ),
            "{error:?}"
        );

        let error = engine
            .handle(Command::Action(Action::SetEqGain {
                band: 16,
                gain: 0.0,
            }))
            .expect_err("band 16");
        assert!(
            matches!(
                error,
                EngineError::Equalizer(EqError::BandOutOfRange { .. })
            ),
            "{error:?}"
        );
    }

    #[test]
    fn filters_toggle_live_and_change_the_chain() {
        let mut engine = engine();
        engine
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("open");

        let events = engine
            .handle(Command::Action(Action::ToggleEqFilter {
                filter: EqFilter::HighPass,
            }))
            .expect("toggle high-pass");
        assert!(matches!(
            last_eq(&events),
            Event::Equalizer {
                high_pass: true,
                ..
            }
        ));
        assert!(has_filter_chain(&engine, "highpass=f=36.11"));

        let events = engine
            .handle(Command::Action(Action::SetEqFilter {
                filter: EqFilter::Notch,
                enabled: true,
            }))
            .expect("enable notch");
        assert!(matches!(
            last_eq(&events),
            Event::Equalizer { notch: true, .. }
        ));
        assert!(has_filter_chain(&engine, "bandreject=f=3000"));
    }

    #[test]
    fn presets_can_be_listed_by_name() {
        let mut engine = engine();
        let events = engine
            .handle(Command::Action(Action::ListEqPresets))
            .expect("list presets");

        let Event::EqPresets { presets } = &events[0] else {
            panic!("expected an EqPresets event: {events:?}");
        };
        assert_eq!(presets.len(), 23);
        assert!(presets.contains(&"Bass".to_string()));
        assert!(presets.contains(&"Default".to_string()));
    }

    #[test]
    fn live_equaliser_settings_survive_a_new_engine() {
        let store = SharedJobStore::default();
        let clock = FakeClock::new(0);
        {
            let mut engine = tracked(&store, &clock, 50);
            engine
                .handle(Command::Open(PathBuf::from("/media/tone.flac")))
                .expect("open");
            engine
                .handle(Command::Action(Action::SetEqGain {
                    band: 1,
                    gain: -12.0,
                }))
                .expect("gain");
            engine
                .handle(Command::Action(Action::ToggleEqFilter {
                    filter: EqFilter::Notch,
                }))
                .expect("notch");
            engine.handle(Command::Close).expect("close");
        }

        let stored = store.job("/media/tone.flac");
        assert!(
            stored.eq_setting.starts_with("Default|gains="),
            "{stored:?}"
        );

        let clock = FakeClock::new(0);
        let mut reopened = tracked(&store, &clock, 50);
        let events = reopened
            .handle(Command::Open(PathBuf::from("/media/tone.flac")))
            .expect("reopen");
        let Event::Equalizer {
            preset,
            gains,
            notch,
            ..
        } = last_eq(&events)
        else {
            panic!("expected an Equalizer event");
        };
        assert_eq!(preset, "Default");
        assert_eq!(gains[0], -12.0);
        assert!(*notch);
        assert!(has_filter_chain(&reopened, "bandreject=f=3000"));
    }

    #[test]
    fn stamps_display_and_create_resolve_without_restart() {
        use crate::store::SqliteJobStore;
        use crate::style::{ResolvedFrom, StampKind};
        use crate::timestamp::StampStyle;

        let directory = tempfile::TempDir::new().expect("temp dir");
        let path = directory.path().join("stenora.db");
        let style_store = SqliteJobStore::open(&path).expect("style store");
        let mut engine = Engine::with_jobs(
            FakePlayer::new(),
            100,
            SharedJobStore::default(),
            FakeClock::new(0),
            EngineSettings::default(),
        );
        engine.set_style_store(Box::new(style_store));

        let empty = engine
            .handle(Command::Styles {
                kind: StampKind::Standard,
            })
            .expect("styles");
        let Event::Styles { view } = &empty[0] else {
            panic!("expected Styles: {empty:?}");
        };
        assert_eq!(
            view.resolution.resolved_from,
            ResolvedFrom::GeneratedDefault
        );

        let custom = StampStyle {
            prefix: "<".to_string(),
            suffix: ">".to_string(),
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
        };
        let created = engine
            .handle(Command::CreateStyle {
                kind: StampKind::Standard,
                style: custom,
                use_now: true,
                assign_client: None,
            })
            .expect("create");
        assert!(created
            .iter()
            .any(|event| matches!(event, Event::StyleCreated { style_id: 1, .. })));
        let shown = engine
            .handle(Command::Styles {
                kind: StampKind::Standard,
            })
            .expect("styles after create");
        let Event::Styles { view } = &shown[0] else {
            panic!("expected Styles: {shown:?}");
        };
        assert_eq!(view.resolution.style.prefix, "<");
        assert_eq!(view.resolution.style_id, Some(1));
        assert_eq!(
            view.resolution.resolved_from,
            ResolvedFrom::Override,
            "use-now must point the session override at the new id"
        );

        let deleted = engine
            .handle(Command::DeleteStyle {
                kind: StampKind::Standard,
                style_id: 1,
            })
            .expect("delete");
        assert!(deleted
            .iter()
            .any(|event| matches!(event, Event::StyleDeleted { style_id: 1, .. })));
    }

    #[test]
    fn client_commands_add_list_rename_and_delete_with_notices_for_refusals() {
        use crate::store::SqliteJobStore;
        use crate::style::StampKind;

        let directory = tempfile::TempDir::new().expect("temp dir");
        let path = directory.path().join("stenora.db");
        let style_store = SqliteJobStore::open(&path).expect("style store");
        let mut engine = Engine::with_jobs(
            FakePlayer::new(),
            100,
            SharedJobStore::default(),
            FakeClock::new(0),
            EngineSettings::default(),
        );
        engine.set_style_store(Box::new(style_store));

        let empty = engine.handle(Command::Clients).expect("clients");
        let Event::Clients { clients } = &empty[0] else {
            panic!("expected Clients: {empty:?}");
        };
        assert!(clients.is_empty());

        let added = engine
            .handle(Command::AddClient {
                name: "  Acme Audio ".to_string(),
            })
            .expect("add");
        assert!(added
            .iter()
            .any(|event| matches!(event, Event::ClientAdded { client_id: 1, name } if name == "Acme Audio")));
        let duplicate = engine
            .handle(Command::AddClient {
                name: "acme audio".to_string(),
            })
            .expect("duplicate");
        assert!(matches!(
            &duplicate[0],
            Event::Notice { message } if message.starts_with("add client refused")
        ));

        let renamed = engine
            .handle(Command::RenameClient {
                client_id: 1,
                name: "Acme".to_string(),
            })
            .expect("rename");
        assert!(renamed
            .iter()
            .any(|event| matches!(event, Event::ClientRenamed { client_id: 1, .. })));

        // A TUI-added client appears in :stamps "Assign to" with no extra code:
        // the fresh Styles view rebuilds the client choices.
        let shown = engine
            .handle(Command::Styles {
                kind: StampKind::Standard,
            })
            .expect("styles");
        let Event::Styles { view } = &shown[0] else {
            panic!("expected Styles: {shown:?}");
        };
        assert_eq!(view.clients.len(), 1);
        assert_eq!(view.clients[0].name, "Acme");

        let deleted = engine
            .handle(Command::DeleteClient { client_id: 1 })
            .expect("delete");
        assert!(deleted.iter().any(|event| matches!(
            event,
            Event::ClientDeleted {
                client_id: 1,
                detached: 0,
                ..
            }
        )));
        let missing = engine
            .handle(Command::DeleteClient { client_id: 99 })
            .expect("missing delete");
        assert!(matches!(
            &missing[0],
            Event::Notice { message } if message.starts_with("delete client refused")
        ));
    }

    #[test]
    fn assign_and_unassign_emit_one_event_per_file_and_update_the_current_job() {
        use crate::store::SqliteJobStore;

        let directory = tempfile::TempDir::new().expect("temp dir");
        let path = directory.path().join("stenora.db");
        let style_store = SqliteJobStore::open(&path).expect("style store");
        let job_store = SharedJobStore::default();
        let mut engine = Engine::with_jobs(
            FakePlayer::new(),
            100,
            job_store.clone(),
            FakeClock::new(0),
            EngineSettings::default(),
        );
        engine.set_style_store(Box::new(style_store));
        engine
            .handle(Command::AddClient {
                name: "Acme".to_string(),
            })
            .expect("add");
        engine
            .handle(Command::Open(PathBuf::from("/media/song.mp3")))
            .expect("open");

        let by_id = engine
            .handle(Command::AssignClient {
                client: "1".to_string(),
                files: vec![
                    PathBuf::from("/media/song.mp3"),
                    PathBuf::from("/media/other.mp3"),
                ],
            })
            .expect("assign by id");
        assert_eq!(
            by_id
                .iter()
                .filter(|event| matches!(event, Event::ClientAssigned { .. }))
                .count(),
            2,
            "one event per file: {by_id:?}"
        );
        assert_eq!(job_store.job("/media/song.mp3").client_id, 1);
        assert_eq!(job_store.job("/media/other.mp3").client_id, 1);

        // The current job's stamp context follows immediately.
        let view = engine
            .handle(Command::Styles {
                kind: crate::style::StampKind::Standard,
            })
            .expect("styles");
        let Event::Styles { view } = &view[0] else {
            panic!("styles: {view:?}")
        };
        assert_eq!(view.client.as_ref().map(|client| client.client_id), Some(1));

        // Name resolution (case-insensitive) lands on the same client.
        let by_name = engine
            .handle(Command::AssignClient {
                client: "acme".to_string(),
                files: vec![PathBuf::from("/media/other.mp3")],
            })
            .expect("assign by name");
        assert!(by_name
            .iter()
            .any(|event| matches!(event, Event::ClientAssigned { client_id: 1, .. })));

        let unassigned = engine
            .handle(Command::UnassignJobs {
                files: vec![PathBuf::from("/media/song.mp3")],
            })
            .expect("unassign");
        assert!(unassigned.iter().any(|event| matches!(
            event,
            Event::ClientUnassigned { path } if path == "/media/song.mp3"
        )));
        assert_eq!(job_store.job("/media/song.mp3").client_id, 0);

        // Unknown client and unknown file fail as notices, not panics, and
        // do not disturb earlier work.
        let unknown = engine
            .handle(Command::AssignClient {
                client: "nobody".to_string(),
                files: vec![PathBuf::from("/media/song.mp3")],
            })
            .expect("unknown client");
        assert!(matches!(
            &unknown[0],
            Event::Notice { message } if message.contains("not found")
        ));

        let missing = engine
            .handle(Command::UnassignJobs {
                files: vec![PathBuf::from("/media/missing.mp3")],
            })
            .expect("missing unassign");
        assert!(matches!(
            &missing[0],
            Event::Notice { message } if message.contains("no job record")
        ));
    }

    #[test]
    fn create_without_a_store_is_a_notice_not_a_crash() {
        let mut engine = Engine::new(FakePlayer::new(), 100);
        let custom = StampStyle {
            prefix: "(".to_string(),
            suffix: ")".to_string(),
            delimiter: ":".to_string(),
            weight: "Normal".to_string(),
            slant: "Normal".to_string(),
            underline: "Normal".to_string(),
            font: String::new(),
            fontsize: 0,
            textcolour: String::new(),
            bgcolour: String::new(),
            format: 0,
            hmformat: 1,
            precision: 1,
        };
        let events = engine
            .handle(Command::CreateStyle {
                kind: crate::style::StampKind::Standard,
                style: custom,
                use_now: true,
                assign_client: None,
            })
            .expect("create without store");
        assert!(matches!(
            &events[0],
            Event::Notice { message } if message.contains("no database")
        ));
    }
}
