//! End-to-end tests for `stenora client`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use rusqlite::Connection;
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
    for verb in ["add", "list", "rename", "delete", "assign", "unassign"] {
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

#[test]
fn assign_by_id_and_name_set_the_same_client_and_print_each_mapping() {
    let home = Home::new();
    assert!(home.run(&["client", "add", "Acme Audio"]).status.success());

    let by_id = home.run(&[
        "client",
        "assign",
        "1",
        "/media/song.mp3",
        "/media/other.mp3",
    ]);
    assert!(by_id.status.success(), "{}", stderr(&by_id));
    let out = stdout(&by_id);
    assert!(
        out.contains("#1 Acme Audio \u{2192} /media/song.mp3"),
        "{out}"
    );
    assert!(
        out.contains("#1 Acme Audio \u{2192} /media/other.mp3"),
        "{out}"
    );

    let by_name = home.run(&["client", "assign", "acme audio", "/media/song.mp3"]);
    assert!(by_name.status.success(), "{}", stderr(&by_name));

    let store = SqliteJobStore::open(&home.default_database()).expect("store");
    for audio in ["/media/song.mp3", "/media/other.mp3"] {
        let job = store.job(Path::new(audio)).expect("job").expect("exists");
        assert_eq!(job.client_id, 1, "{audio}");
        // Auto-created like a real job.
        assert_eq!(job.status.code(), 0);
        assert_eq!(job.style_id, 0);
        assert_eq!(job.start_date.len(), 8);
    }

    let help = home.run(&["client", "assign", "--help"]);
    assert!(help.status.success(), "{}", stderr(&help));
    let text = stdout(&help);
    assert!(text.contains("ID_OR_NAME"), "{text}");
    assert!(text.contains("FILE"), "{text}");

    let unknown = home.run(&["client", "assign", "Nobody", "/media/song.mp3"]);
    assert_eq!(unknown.status.code(), Some(1));
    assert!(
        stderr(&unknown).contains("not found"),
        "{}",
        stderr(&unknown)
    );
}

#[test]
fn unassign_nulls_the_column_and_unknown_files_fail_per_file() {
    let home = Home::new();
    assert!(home.run(&["client", "add", "Acme"]).status.success());
    assert!(home
        .run(&[
            "client",
            "assign",
            "1",
            "/media/song.mp3",
            "/media/other.mp3"
        ])
        .status
        .success());

    let unassigned = home.run(&["client", "unassign", "/media/song.mp3"]);
    assert!(unassigned.status.success(), "{}", stderr(&unassigned));
    assert!(
        stdout(&unassigned).contains("/media/song.mp3 \u{2192} (unassigned)"),
        "{}",
        stdout(&unassigned)
    );

    let connection = Connection::open(home.default_database()).expect("db");
    let is_null: i64 = connection
        .query_row(
            "SELECT Client_id IS NULL FROM Stenora WHERE AudioFile = '/media/song.mp3'",
            [],
            |row| row.get(0),
        )
        .expect("raw");
    assert_eq!(is_null, 1, "unassign must NULL the column");

    // TUI/CLI chips for unassigned rows show nothing: the job reads back as 0.
    let store = SqliteJobStore::open(&home.default_database()).expect("store");
    assert_eq!(
        store
            .job(Path::new("/media/song.mp3"))
            .expect("job")
            .expect("exists")
            .client_id,
        0
    );
    assert_eq!(
        store
            .job(Path::new("/media/other.mp3"))
            .expect("job")
            .expect("exists")
            .client_id,
        1,
        "earlier files are not rolled back"
    );

    let missing = home.run(&["client", "unassign", "/media/missing.mp3"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(
        stderr(&missing).contains("no job record"),
        "{}",
        stderr(&missing)
    );
}
