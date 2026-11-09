//! End-to-end tests for `stenora queue` and the job/queue cascade.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use rusqlite::Connection;
use tempfile::TempDir;

use stenora::domain::{Job, JobStatus, JobStore, RecentEntry};
use stenora::store::SqliteJobStore;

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

    fn default_database(&self) -> PathBuf {
        self.dir
            .path()
            .join("data")
            .join("stenora")
            .join("stenora.db")
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut command = Command::new(bin());
        command
            .args(args)
            .current_dir(self.dir.path())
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

fn seed_job(database: &Path, audio: &Path, status: JobStatus) {
    let mut store = SqliteJobStore::open(database).expect("open database");
    let mut job = Job::new(audio.to_path_buf());
    job.run_time = 60;
    job.status = status;
    store.save_job(&job).expect("save job");
    store
        .record_recent(&RecentEntry::new(audio, "00:00"), 50)
        .expect("recent");
    store.add_to_queue(audio).expect("queue");
}

#[test]
fn queue_help_names_the_operations() {
    let home = Home::new();
    let output = home.run(&["queue", "--help"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    for verb in ["add", "list", "remove", "clear"] {
        assert!(text.contains(verb), "{verb} missing from {text}");
    }
}

#[test]
fn files_can_be_added_and_listed_with_status() {
    let home = Home::new();
    seed_job(
        &home.default_database(),
        Path::new("/media/played.flac"),
        JobStatus::InProgress,
    );

    let add = home.run(&["queue", "add", "/media/played.flac", "/media/unplayed.flac"]);
    assert!(add.status.success(), "{}", stderr(&add));
    let added = stdout(&add);
    assert!(added.contains("already in the job queue"), "{added}");
    assert!(
        added.contains("added to the job queue: /media/unplayed.flac"),
        "{added}"
    );

    let list = home.run(&["queue", "list"]);
    assert!(list.status.success(), "{}", stderr(&list));
    let listed = stdout(&list);
    assert!(listed.contains("STATUS"), "{listed}");
    assert!(listed.contains("in-progress"), "{listed}");
    assert!(listed.contains("unplayed"), "{listed}");
    assert!(listed.contains("/media/played.flac"), "{listed}");
    assert!(listed.contains("/media/unplayed.flac"), "{listed}");
}

#[test]
fn queue_list_json_is_an_array_with_statuses() {
    let home = Home::new();
    seed_job(
        &home.default_database(),
        Path::new("/media/played.flac"),
        JobStatus::Finished,
    );

    let output = home.run(&["queue", "list", "--json"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let value: serde_json::Value = serde_json::from_str(&stdout(&output)).expect("valid JSON");
    assert!(value.is_array(), "{value}");
    assert_eq!(value[0]["filename"], "/media/played.flac");
    assert_eq!(value[0]["status"], "finished");
}

#[test]
fn removing_and_clearing_are_visible_to_the_next_command() {
    let home = Home::new();
    home.run(&["queue", "add", "/media/a.flac", "/media/b.flac"]);

    let remove = home.run(&["queue", "remove", "/media/a.flac"]);
    assert!(remove.status.success(), "{}", stderr(&remove));
    assert!(
        stdout(&remove).contains("removed from the job queue: /media/a.flac"),
        "{}",
        stdout(&remove)
    );

    let list = home.run(&["queue", "list"]);
    assert!(
        !stdout(&list).contains("/media/a.flac"),
        "{}",
        stdout(&list)
    );
    assert!(stdout(&list).contains("/media/b.flac"), "{}", stdout(&list));

    let clear = home.run(&["queue", "clear"]);
    assert!(clear.status.success(), "{}", stderr(&clear));
    let list = home.run(&["queue", "list"]);
    assert_eq!(stdout(&list).trim(), "job queue is empty");
}

#[test]
fn the_queue_survives_separate_invocations() {
    let home = Home::new();
    let added = home.run(&["queue", "add", "/media/a.flac"]);
    assert!(added.status.success(), "{}", stderr(&added));

    // A new process reads the same legacy Queue table.
    let listed = home.run(&["queue", "list"]);
    assert!(listed.status.success(), "{}", stderr(&listed));
    assert!(
        stdout(&listed).contains("/media/a.flac"),
        "{}",
        stdout(&listed)
    );
}

#[test]
fn an_empty_queue_lists_cleanly_and_is_created_on_first_use() {
    let home = Home::new();
    let output = home.run(&["queue", "list"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output).trim(), "job queue is empty");
    assert!(home.default_database().is_file(), "database created");
}

#[test]
fn deleting_a_job_removes_its_queue_entry() {
    let home = Home::new();
    let database = home.default_database();
    let audio = Path::new("/media/played.flac");
    seed_job(&database, audio, JobStatus::InProgress);

    let delete = home.run(&["db", "delete", "/media/played.flac"]);
    assert!(delete.status.success(), "{}", stderr(&delete));
    assert!(
        stdout(&delete).contains("deleted job record for /media/played.flac"),
        "{}",
        stdout(&delete)
    );

    let list = home.run(&["queue", "list"]);
    assert_eq!(stdout(&list).trim(), "job queue is empty");

    let connection = Connection::open(&database).expect("open");
    let jobs: i64 = connection
        .query_row("SELECT count(*) FROM Stenora", [], |row| row.get(0))
        .expect("jobs");
    let queued: i64 = connection
        .query_row("SELECT count(*) FROM Queue", [], |row| row.get(0))
        .expect("queue");
    assert_eq!(jobs, 0);
    assert_eq!(queued, 0);

    // Deleting an absent row is a normal answer, not an error.
    let again = home.run(&["db", "delete", "/media/played.flac"]);
    assert!(again.status.success(), "{}", stderr(&again));
    assert!(
        stdout(&again).contains("no job record for /media/played.flac"),
        "{}",
        stdout(&again)
    );
}

#[test]
fn queue_add_canonicalises_an_existing_relative_file() {
    let home = Home::new();
    let work = home.dir.path().join("work");
    std::fs::create_dir_all(&work).expect("work dir");
    let audio = work.join("interview.flac");
    std::fs::write(&audio, b"synthetic").expect("audio file");
    let canonical = audio.canonicalize().expect("canonical");

    let mut command = Command::new(bin());
    let output = command
        .args(["queue", "add", "interview.flac"])
        .current_dir(&work)
        .env("XDG_CONFIG_HOME", home.dir.path().join("config"))
        .env("XDG_DATA_HOME", home.dir.path().join("data"))
        .env("HOME", home.dir.path())
        .output()
        .expect("run stenora");
    assert!(output.status.success(), "{}", stderr(&output));

    let store = SqliteJobStore::open(&home.default_database()).expect("store");
    let queue = store.queue().expect("queue");
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].filename, canonical);
}
