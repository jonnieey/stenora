//! End-to-end tests for `stenora db list` and `stenora db show`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use rusqlite::Connection;
use tempfile::TempDir;

use stenora::domain::{Job, JobStatus, JobStore};
use stenora::store::{SqliteJobStore, SCHEMA_VERSION};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_stenora")
}

struct Home {
    dir: TempDir,
}

impl Home {
    fn new() -> Self {
        Self {
            dir: TempDir::new().expect("temp dir"),
        }
    }

    fn data_dir(&self) -> PathBuf {
        self.dir.path().join("data").join("stenora")
    }

    fn default_database(&self) -> PathBuf {
        self.data_dir().join("stenora.db")
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_in(self.dir.path(), args)
    }

    fn run_in(&self, cwd: &Path, args: &[&str]) -> Output {
        let mut command = Command::new(bin());
        command
            .args(args)
            .current_dir(cwd)
            .env("XDG_CONFIG_HOME", self.dir.path().join("config"))
            .env("XDG_DATA_HOME", self.dir.path().join("data"))
            .env("HOME", self.dir.path());
        command.output().expect("run stenora")
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("utf-8 stdout")
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).expect("utf-8 stderr")
}

fn seed_job(path: &Path) {
    seed_job_with_path(path, Path::new("/home/example/audio/interview-001.mp3"));
}

fn seed_job_with_path(database: &Path, audio: &Path) {
    let mut store = SqliteJobStore::open(database).expect("open database");
    let mut job = Job::new(audio.to_path_buf());
    job.run_time = 3_723;
    job.work_time = 1_845.5;
    job.pause = 42;
    job.jump_fwd = 12;
    job.jump_bwd = 310;
    job.client_id = 1;
    job.rate = 1;
    job.status = JobStatus::InProgress;
    job.timecode_diff = 1_500;
    job.eq_setting = "Bass.pre".to_string();
    job.document = "Interview One - Example Client Ltd.odt".to_string();
    store.save_job(&job).expect("save job");
}

#[test]
fn db_help_lists_the_two_operations() {
    let home = Home::new();
    let output = home.run(&["db", "--help"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("list"), "{text}");
    assert!(text.contains("show"), "{text}");
}

#[test]
fn list_on_a_fresh_install_creates_the_database_and_reports_no_jobs() {
    let home = Home::new();
    let output = home.run(&["db", "list"]);

    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output).trim(), "no jobs recorded");
    assert!(
        home.default_database().is_file(),
        "database should be created"
    );

    let connection = Connection::open(home.default_database()).expect("open");
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("version");
    let mode: String = connection
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .expect("journal mode");
    assert_eq!(version, SCHEMA_VERSION);
    assert_eq!(mode.to_ascii_lowercase(), "wal");
}

#[test]
fn list_and_show_display_job_data() {
    let home = Home::new();
    seed_job(&home.default_database());

    let list = home.run(&["db", "list"]);
    assert!(list.status.success(), "{}", stderr(&list));
    let listed = stdout(&list);
    assert!(listed.contains("STATUS"), "{listed}");
    assert!(listed.contains("in-progress"), "{listed}");
    assert!(
        listed.contains("/home/example/audio/interview-001.mp3"),
        "{listed}"
    );
    assert!(listed.contains("1:02:03"), "{listed}");
    assert!(listed.contains("30:45.50"), "{listed}");
    assert!(listed.contains("310"), "{listed}");

    let show = home.run(&["db", "show", "/home/example/audio/interview-001.mp3"]);
    assert!(show.status.success(), "{}", stderr(&show));
    let shown = stdout(&show);
    assert!(
        shown.contains("file: /home/example/audio/interview-001.mp3"),
        "{shown}"
    );
    assert!(shown.contains("status: in progress (1)"), "{shown}");
    assert!(shown.contains("run time: 1:02:03"), "{shown}");
    assert!(shown.contains("work time: 30:45.50"), "{shown}");
    assert!(shown.contains("jumps: 310 back, 12 forward"), "{shown}");
    assert!(shown.contains("timecode offset: 1500 ms"), "{shown}");
    assert!(shown.contains("Bass.pre"), "{shown}");
}

#[test]
fn show_json_carries_the_stored_fields() {
    let home = Home::new();
    seed_job(&home.default_database());

    let output = home.run(&[
        "db",
        "show",
        "--json",
        "/home/example/audio/interview-001.mp3",
    ]);
    assert!(output.status.success(), "{}", stderr(&output));

    let value: serde_json::Value = serde_json::from_str(&stdout(&output)).expect("valid JSON");
    assert_eq!(value["status"], "in-progress");
    assert_eq!(value["status_code"], 1);
    assert_eq!(value["run_time_seconds"], 3_723);
    assert_eq!(value["work_time_seconds"], 1_845.5);
    assert_eq!(value["pauses"], 42);
    assert_eq!(value["jumps_backward"], 310);
    assert_eq!(value["jumps_forward"], 12);
    assert_eq!(value["timecode_offset_ms"], 1_500);
}

#[test]
fn list_json_is_an_array() {
    let home = Home::new();
    seed_job(&home.default_database());

    let output = home.run(&["db", "list", "--json"]);
    assert!(output.status.success(), "{}", stderr(&output));

    let value: serde_json::Value = serde_json::from_str(&stdout(&output)).expect("valid JSON");
    assert!(value.is_array(), "{value}");
    assert_eq!(
        value[0]["audio_file"],
        "/home/example/audio/interview-001.mp3"
    );
}

#[test]
fn show_accepts_a_relative_path_for_a_played_file() {
    let home = Home::new();
    let work = home.dir.path().join("work");
    std::fs::create_dir_all(&work).expect("work dir");
    let audio = work.join("interview.flac");
    std::fs::write(&audio, b"synthetic").expect("audio file");
    let canonical = audio.canonicalize().expect("canonical path");
    seed_job_with_path(&home.default_database(), &canonical);

    let output = home.run_in(&work, &["db", "show", "interview.flac"]);

    assert!(output.status.success(), "{}", stderr(&output));
    let shown = stdout(&output);
    assert!(shown.contains(&canonical.display().to_string()), "{shown}");
    assert!(shown.contains("status: in progress (1)"), "{shown}");
}

#[test]
fn a_missing_job_row_is_a_clear_message_not_an_error() {
    let home = Home::new();
    let output = home.run(&["db", "show", "/home/example/audio/never-opened.mp3"]);

    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        stdout(&output).trim(),
        "no job record for /home/example/audio/never-opened.mp3"
    );
    assert!(stderr(&output).is_empty(), "{}", stderr(&output));
}

#[test]
fn an_explicit_legacy_database_is_inspected_without_being_modified() {
    let home = Home::new();
    let database = home.dir.path().join("elsewhere").join("legacy.db");
    std::fs::create_dir_all(database.parent().expect("parent")).expect("database dir");

    let connection = Connection::open(&database).expect("legacy db");
    connection
        .execute_batch(&format!(
            "{}\n{}",
            std::fs::read_to_string(
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/db/schema.sql")
            )
            .expect("schema"),
            std::fs::read_to_string(
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/db/seed.sql")
            )
            .expect("seed"),
        ))
        .expect("apply fixture");
    drop(connection);

    let output = home.run(&[
        "db",
        "list",
        "--database",
        database.to_str().expect("utf-8 path"),
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    let listed = stdout(&output);
    assert!(
        listed.contains("/home/example/audio/interview-001.mp3"),
        "{listed}"
    );
    assert!(
        listed.contains("/home/example/audio/panel-discussion.mp4"),
        "{listed}"
    );
    assert!(listed.contains("in-progress"), "{listed}");
    assert!(listed.contains("finished"), "{listed}");

    // Inspection is read-only: the legacy file's version stays untouched.
    let connection = Connection::open(&database).expect("open");
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("version");
    assert_eq!(version, 0);
}

#[cfg(unix)]
#[test]
fn a_read_only_database_can_be_listed() {
    use std::os::unix::fs::PermissionsExt;

    let home = Home::new();
    seed_job(&home.default_database());
    let mut permissions = std::fs::metadata(home.default_database())
        .expect("metadata")
        .permissions();
    permissions.set_mode(0o444);
    std::fs::set_permissions(home.default_database(), permissions).expect("chmod");

    let output = home.run(&["db", "list"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("/home/example/audio/interview-001.mp3"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn an_open_session_does_not_block_read_only_inspection() {
    let home = Home::new();
    seed_job(&home.default_database());
    // Hold a read-write handle, as an open session does. WAL lets the
    // read-only CLI connection proceed.
    let _session = SqliteJobStore::open(&home.default_database()).expect("session store");

    let output = home.run(&["db", "list"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("/home/example/audio/interview-001.mp3"),
        "{}",
        stdout(&output)
    );
}
