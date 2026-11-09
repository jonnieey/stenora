//! End-to-end tests for `stenora client`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use stenora::domain::{Job, JobStore};
use stenora::store::SqliteJobStore;
use tempfile::TempDir;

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

fn seed_job(path: &Path, audio: &str, client_id: i64) {
    let mut store = SqliteJobStore::open(path).expect("open database");
    let mut job = Job::new(PathBuf::from(audio));
    job.client_id = client_id;
    store.save_job(&job).expect("save job");
}

#[test]
fn client_help_lists_the_operations() {
    let home = Home::new();
    let output = home.run(&["client", "--help"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    for verb in ["add", "list", "rename", "delete"] {
        assert!(text.contains(verb), "{text}");
    }
}

#[test]
fn add_list_and_rename_round_trip() {
    let home = Home::new();

    let added = home.run(&["client", "add", "Acme Audio"]);
    assert!(added.status.success(), "{}", stderr(&added));
    assert_eq!(stdout(&added).trim(), "added client #1 Acme Audio");

    let added = home.run(&["client", "add", "Example Client Ltd"]);
    assert!(added.status.success(), "{}", stderr(&added));
    assert_eq!(stdout(&added).trim(), "added client #2 Example Client Ltd");

    let listed = home.run(&["client", "list"]);
    assert!(listed.status.success(), "{}", stderr(&listed));
    assert_eq!(stdout(&listed), "#1  Acme Audio\n#2  Example Client Ltd\n");

    let renamed = home.run(&["client", "rename", "2", "Example Ltd"]);
    assert!(renamed.status.success(), "{}", stderr(&renamed));
    assert_eq!(stdout(&renamed).trim(), "#2 Example Ltd");

    let listed = home.run(&["client", "list"]);
    assert_eq!(stdout(&listed), "#1  Acme Audio\n#2  Example Ltd\n");
}

#[test]
fn add_trims_the_name_and_joins_multiword_names() {
    let home = Home::new();
    let added = home.run(&["client", "add", "  Acme Audio  "]);
    assert!(added.status.success(), "{}", stderr(&added));
    assert_eq!(stdout(&added).trim(), "added client #1 Acme Audio");

    let multi = home.run(&["client", "add", "Multi", "Word", "Client"]);
    assert!(multi.status.success(), "{}", stderr(&multi));
    assert_eq!(stdout(&multi).trim(), "added client #2 Multi Word Client");
}

#[test]
fn duplicate_names_fail_nonzero_with_the_conflict_on_stderr() {
    let home = Home::new();
    let added = home.run(&["client", "add", "Acme Audio"]);
    assert!(added.status.success());

    for duplicate in ["acme audio", "  ACME AUDIO "] {
        let output = home.run(&["client", "add", duplicate]);
        assert_eq!(
            output.status.code(),
            Some(1),
            "{duplicate}: {}",
            stderr(&output)
        );
        assert!(
            stderr(&output).contains("already exists"),
            "{duplicate}: {}",
            stderr(&output)
        );
    }

    let listed = home.run(&["client", "list"]);
    assert_eq!(stdout(&listed), "#1  Acme Audio\n");
}

#[test]
fn empty_and_invalid_names_fail_with_the_rule_on_stderr() {
    let home = Home::new();
    let empty = home.run(&["client", "add", "   "]);
    assert_eq!(empty.status.code(), Some(1));
    assert!(stderr(&empty).contains("empty"), "{}", stderr(&empty));

    let long = "x".repeat(101);
    let too_long = home.run(&["client", "add", &long]);
    assert_eq!(too_long.status.code(), Some(1));
    assert!(stderr(&too_long).contains("100"), "{}", stderr(&too_long));
}

#[test]
fn rename_and_delete_by_name_and_missing_targets() {
    let home = Home::new();
    assert!(home.run(&["client", "add", "Acme Audio"]).status.success());

    // Rename by exact name.
    let renamed = home.run(&["client", "rename", "Acme Audio", "Acme"]);
    assert!(renamed.status.success(), "{}", stderr(&renamed));
    assert_eq!(stdout(&renamed).trim(), "#1 Acme");

    // Missing id: friendly not-found, non-zero.
    let missing = home.run(&["client", "rename", "99", "Nobody"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(
        stderr(&missing).contains("not found"),
        "{}",
        stderr(&missing)
    );

    let missing = home.run(&["client", "delete", "Nobody"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(
        stderr(&missing).contains("not found"),
        "{}",
        stderr(&missing)
    );

    // Delete by name.
    let deleted = home.run(&["client", "delete", "Acme"]);
    assert!(deleted.status.success(), "{}", stderr(&deleted));
    assert_eq!(stdout(&deleted).trim(), "deleted client #1 Acme");
    let listed = home.run(&["client", "list"]);
    assert_eq!(stdout(&listed), "");
}

#[test]
fn delete_detaches_referencing_jobs_and_reports_the_count() {
    let home = Home::new();
    assert!(home.run(&["client", "add", "Acme Audio"]).status.success());
    seed_job(&home.default_database(), "/media/one.flac", 1);
    seed_job(&home.default_database(), "/media/two.flac", 1);

    let deleted = home.run(&["client", "delete", "1"]);
    assert!(deleted.status.success(), "{}", stderr(&deleted));
    assert_eq!(
        stdout(&deleted),
        "deleted client #1 Acme Audio\ndetached 2 job(s)\n"
    );

    // The job rows stay, with their client detached to NULL (read as 0).
    let show = home.run(&["db", "show", "/media/one.flac"]);
    assert!(show.status.success(), "{}", stderr(&show));
    assert!(stdout(&show).contains("client: 0"), "{}", stdout(&show));
}

#[test]
fn list_is_read_only_safe_and_creates_nothing() {
    let home = Home::new();
    let listed = home.run(&["client", "list"]);
    assert!(listed.status.success(), "{}", stderr(&listed));
    assert_eq!(stdout(&listed), "");
    assert!(
        !home.default_database().exists(),
        "list must not create the database"
    );
}
