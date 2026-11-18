//! End-to-end tests for `stenora config`.
//!
//! The command surface is exercised through the real binary with isolated
//! `XDG_CONFIG_HOME`/`XDG_DATA_HOME` directories, so first-run creation and
//! the effective-settings report are observed exactly as a user sees them.

use std::path::PathBuf;
use std::process::{Command, Output};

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

    fn config_dir(&self) -> PathBuf {
        self.dir.path().join("config").join("stenora")
    }

    fn data_dir(&self) -> PathBuf {
        self.dir.path().join("data").join("stenora")
    }

    fn config_home(&self) -> PathBuf {
        self.dir.path().join("config")
    }

    fn data_home(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut command = Command::new(bin());
        command
            .args(args)
            .env("XDG_CONFIG_HOME", self.config_home())
            .env("XDG_DATA_HOME", self.data_home())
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

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "command failed: status {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        stdout(output),
        stderr(output)
    );
}

#[test]
fn first_run_creates_three_files_and_show_labels_defaults() {
    let home = Home::new();
    let output = home.run(&["config", "show"]);
    assert_success(&output);

    for file in ["config.toml", "keybind.toml", "tui.toml"] {
        assert!(
            home.config_dir().join(file).is_file(),
            "{file} should be created on first run; config dir is {}",
            home.config_dir().display()
        );
    }

    let text = stdout(&output);
    for expected in [
        "general.notification_millis = 5000 [default]",
        "playback.jump_seconds = 4.0 [default]",
        "playback.long_jump_seconds = 10.0 [default]",
        "playback.pause_jump_seconds = 2.0 [default]",
        "playback.volume = 100 [default]",
        "playback.volume_step = 20 [default]",
        "playback.rate_step = 0.1 [default]",
        "playback.instant_speed = 0.75 [default]",
        "playback.fast_forward_speed = 10.0 [default]",
        "playback.max_recent = 50 [default]",
        "timestamps.auto_interval_seconds = 60 [default]",
        "timestamps.precision = 1 [default]",
        "silence.min_duration_seconds = 5 [default]",
        "silence.db_modifier = -3 [default]",
        "protocol.port = 5005 [default]",
        "protocol.server = \"localhost\" [default]",
        "pedal.device = \"/dev/input/eventx\" [default]",
        "pedal.classic = \"off\" [default]",
        "logging.debug_level = 0 [default]",
        "preset = \"vim\" [default]",
        "keys.space = \"play-pause\" [default]",
        "pedal.BTN_1 = \"play-pause\" [default]",
        "macros.hotkeys = [\"None\", \"None\", \"None\"] [default]",
        "colours.accent = \"#bb9af7\" [default]",
        "layout.mouse = true [default]",
    ] {
        assert!(
            text.contains(expected),
            "show output should contain {expected:?}, got:\n{text}"
        );
    }

    let default_db = home.data_dir().join("stenora.db");
    assert!(
        text.contains(&format!(
            "database.path = \"{}\" [default]",
            default_db.display()
        )),
        "show should resolve the default database location, got:\n{text}"
    );
    assert!(
        text.contains(&format!(
            "playback.default_open_dir = \"{}\" [default]",
            home.dir.path().display()
        )),
        "show should resolve the reference's empty open directory to home, got:\n{text}"
    );

    // The legacy ConfigObj file is neither read nor created.
    assert!(!home.dir.path().join("stenora.cfg").exists());
}

#[test]
fn file_values_are_labelled_as_coming_from_the_file() {
    let home = Home::new();
    assert_success(&home.run(&["config", "show"]));

    let path = home.config_dir().join("config.toml");
    let original = std::fs::read_to_string(&path).expect("read config");
    std::fs::write(
        &path,
        format!("{original}\n[playback]\njump_seconds = 6.5\n"),
    )
    .expect("write config");

    let output = home.run(&["config", "show"]);
    assert_success(&output);
    let text = stdout(&output);
    assert!(
        text.contains("playback.jump_seconds = 6.5 [file]"),
        "file value should be labelled [file], got:\n{text}"
    );
    assert!(
        text.contains("playback.long_jump_seconds = 10.0 [default]"),
        "untouched value should stay [default], got:\n{text}"
    );
}

#[test]
fn a_file_value_equal_to_the_default_is_still_labelled_file() {
    let home = Home::new();
    assert_success(&home.run(&["config", "show"]));

    let path = home.config_dir().join("config.toml");
    let original = std::fs::read_to_string(&path).expect("read config");
    std::fs::write(
        &path,
        format!("{original}\n[playback]\njump_seconds = 4.0\n"),
    )
    .expect("write config");

    let output = home.run(&["config", "show"]);
    assert_success(&output);
    let text = stdout(&output);
    assert!(
        text.contains("playback.jump_seconds = 4.0 [file]"),
        "a key present in the file is [file] even when it matches the default, got:\n{text}"
    );
}

#[test]
fn legacy_configobj_is_neither_read_nor_required() {
    let home = Home::new();
    std::fs::create_dir_all(home.dir.path().join("stenora")).expect("legacy home dir");
    std::fs::write(
        home.dir.path().join("stenora").join("stenora.cfg"),
        "[control]\nJUMP_LENGTH = 99\n",
    )
    .expect("legacy config");
    std::fs::create_dir_all(home.dir.path().join(".config").join("stenora"))
        .expect("legacy config dir");
    std::fs::write(
        home.dir
            .path()
            .join(".config")
            .join("stenora")
            .join("stenora.cfg"),
        "[control]\nJUMP_LENGTH = 99\n",
    )
    .expect("legacy config");

    let output = home.run(&["config", "show"]);
    assert_success(&output);
    let text = stdout(&output);
    assert!(
        text.contains("playback.jump_seconds = 4.0 [default]"),
        "the legacy file must not influence the effective value, got:\n{text}"
    );
    assert!(
        !text.contains("99"),
        "no legacy value should leak into the report, got:\n{text}"
    );
    assert!(
        !home.config_dir().join("stenora.cfg").exists(),
        "Stenora must not create a legacy ConfigObj file"
    );
}

fn write_config(home: &Home, contents: &str) {
    std::fs::create_dir_all(home.config_dir()).expect("config dir");
    std::fs::write(home.config_dir().join("config.toml"), contents).expect("write config");
}

#[test]
fn check_reports_unknown_keys_but_still_succeeds() {
    let home = Home::new();
    let mut contents = std::fs::read_to_string({
        assert_success(&home.run(&["config", "show"]));
        home.config_dir().join("config.toml")
    })
    .expect("read config");
    contents.push_str("\n[playback.extra]\nwobble = true\n");
    // [playback.extra] must precede nothing else in this section; appending is fine.
    std::fs::write(home.config_dir().join("config.toml"), contents).expect("write config");

    let output = home.run(&["config", "check"]);
    assert_success(&output);
    let err = stderr(&output);
    assert!(
        err.contains("playback.extra.wobble"),
        "unknown key should be named, got:\n{err}"
    );
    assert!(
        err.contains("unknown"),
        "unknown key should be described as unknown, got:\n{err}"
    );
}

#[test]
fn check_reports_wrong_types_and_names_the_key() {
    let home = Home::new();
    write_config(&home, "playback = 3\n");

    let output = home.run(&["config", "check"]);
    assert!(!output.status.success());
    let err = stderr(&output);
    assert!(err.contains("playback"), "key should be named, got:\n{err}");
    assert!(
        err.contains("table") || err.contains("boolean") || err.contains("number"),
        "the expected type should be described, got:\n{err}"
    );
}

#[test]
fn check_reports_out_of_range_values_and_names_the_key() {
    let home = Home::new();
    write_config(&home, "[playback]\nvolume = 101\n");

    let output = home.run(&["config", "check"]);
    assert!(!output.status.success());
    let err = stderr(&output);
    assert!(
        err.contains("playback.volume"),
        "offending key should be named, got:\n{err}"
    );
    assert!(
        err.contains("0") && err.contains("100"),
        "the accepted range should be named, got:\n{err}"
    );
}

#[test]
fn check_reports_invalid_key_bindings_with_the_offending_sequence() {
    let home = Home::new();
    assert_success(&home.run(&["config", "show"]));

    let path = home.config_dir().join("keybind.toml");
    let mut contents = std::fs::read_to_string(&path).expect("read keybind");
    contents.push_str("\n[keys]\n\"g hyper\" = \"play\"\n");
    std::fs::write(&path, contents).expect("write keybind");

    let output = home.run(&["config", "check"]);
    assert!(!output.status.success());
    let err = stderr(&output);
    assert!(
        err.contains("g hyper"),
        "sequence should be named, got:\n{err}"
    );
    assert!(
        err.contains("unknown key"),
        "reason should be named, got:\n{err}"
    );
}

#[test]
fn check_reports_conflicting_key_bindings() {
    let home = Home::new();
    assert_success(&home.run(&["config", "show"]));

    let path = home.config_dir().join("keybind.toml");
    let mut contents = std::fs::read_to_string(&path).expect("read keybind");
    // `T` is a complete binding and the prefix of the built-in `T e` family.
    contents.push_str("\n[keys]\nT = \"stop\"\n");
    std::fs::write(&path, contents).expect("write keybind");

    let output = home.run(&["config", "check"]);
    assert!(!output.status.success());
    let err = stderr(&output);
    assert!(
        err.contains("conflicts"),
        "conflict should be named, got:\n{err}"
    );
    assert!(err.contains("T"), "sequence should be named, got:\n{err}");
}

#[test]
fn init_adds_missing_defaults_and_preserves_unknown_keys() {
    let home = Home::new();
    write_config(
        &home,
        "# keep me\n[playback]\njump_seconds = 7.0\ncustom_key = \"mystery\"\n",
    );

    let output = home.run(&["config", "init"]);
    assert_success(&output);
    let text = stdout(&output);
    assert!(
        text.contains("config.toml"),
        "init should report the file it touched, got:\n{text}"
    );

    let contents =
        std::fs::read_to_string(home.config_dir().join("config.toml")).expect("read config");
    assert!(
        contents.contains("jump_seconds = 7.0"),
        "existing value kept"
    );
    assert!(
        contents.contains("custom_key = \"mystery\""),
        "unknown key preserved, got:\n{contents}"
    );
    assert!(contents.contains("# keep me"), "comments preserved");
    assert!(
        contents.contains("long_jump_seconds = 10.0"),
        "missing default added, got:\n{contents}"
    );
}

#[test]
fn database_path_is_configurable_and_used_by_ts() {
    let home = Home::new();
    assert_success(&home.run(&["config", "show"]));

    let db = home.dir.path().join("custom.db");
    let conn = rusqlite::Connection::open(&db).expect("open database");
    conn.execute_batch(include_str!("../fixtures/db/schema.sql"))
        .expect("schema");
    conn.execute_batch(include_str!("../fixtures/db/seed.sql"))
        .expect("seed");
    drop(conn);

    let path = home.config_dir().join("config.toml");
    let original = std::fs::read_to_string(&path).expect("read config");
    let edited = format!(
        "{original}\n[database]\npath = \"{}\"\n",
        db.to_str().expect("utf-8 path")
    );
    std::fs::write(&path, edited).expect("write config");

    let output = home.run(&["ts", "--at", "2:00"]);
    assert_success(&output);
    assert_eq!(stdout(&output), "(02:00)\n");
    assert!(
        !stderr(&output).contains("generated default"),
        "the configured database should supply the style, got:\n{}",
        stderr(&output)
    );
}

#[test]
fn malformed_configuration_is_reported_with_path_and_non_zero_exit() {
    let home = Home::new();
    write_config(&home, "this is not toml [[[\n");

    let output = home.run(&["config", "check"]);
    assert!(!output.status.success());
    let err = stderr(&output);
    assert!(
        err.contains("config.toml"),
        "the broken file should be named, got:\n{err}"
    );

    let ts = home.run(&["ts", "--at", "2:00"]);
    assert!(!ts.status.success());
    assert!(
        stderr(&ts).contains("config.toml"),
        "ts should report the broken file, got:\n{}",
        stderr(&ts)
    );
}

#[test]
fn invalid_configuration_blocks_show_instead_of_printing_a_broken_view() {
    let home = Home::new();
    write_config(&home, "[playback]\nvolume = 101\n");

    let output = home.run(&["config", "show"]);
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("playback.volume"),
        "show should name the offending key, got:\n{}",
        stderr(&output)
    );
}

#[test]
fn config_help_lists_the_three_operations() {
    let home = Home::new();
    let output = home.run(&["config", "--help"]);
    assert_success(&output);
    let text = stdout(&output);
    for subcommand in ["show", "check", "init"] {
        assert!(text.contains(subcommand), "help should list {subcommand}");
    }
}
