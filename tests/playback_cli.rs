//! End-to-end tests for `stenora play` and `stenora serve` that do not need a
//! working mpv. Real playback is covered by the feature-gated
//! `playback_real_media` suite.

use std::path::PathBuf;
use std::process::{Command, Output};

use tempfile::TempDir;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_stenora")
}

fn media(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join("media")
        .join(name)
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

    fn run(&self, args: &[&str]) -> Output {
        let mut command = Command::new(bin());
        command
            .args(args)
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

fn error_lines(output: &Output) -> Vec<String> {
    stderr(output)
        .lines()
        .filter(|line| line.starts_with("error:"))
        .map(str::to_string)
        .collect()
}

#[test]
fn play_help_names_the_file_and_mpv_override() {
    let home = Home::new();
    let output = home.run(&["play", "--help"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("FILE"), "{text}");
    assert!(text.contains("--mpv"), "{text}");
}

#[test]
fn serve_help_names_the_file_and_mpv_override() {
    let home = Home::new();
    let output = home.run(&["serve", "--help"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("FILE"), "{text}");
    assert!(text.contains("--mpv"), "{text}");
}

#[test]
fn tui_help_names_the_optional_file_and_mpv_override() {
    let home = Home::new();
    let output = home.run(&["tui", "--help"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("FILE"), "{text}");
    assert!(text.contains("--mpv"), "{text}");
}

#[test]
fn a_missing_media_file_is_one_clear_error_and_non_zero_exit() {
    for verb in ["play", "serve", "tui"] {
        let home = Home::new();
        let missing = home.dir.path().join("does-not-exist.flac");
        let output = home.run(&[verb, missing.to_str().expect("utf-8 path")]);
        assert_eq!(output.status.code(), Some(1), "{verb}");
        let errors = error_lines(&output);
        assert_eq!(errors.len(), 1, "one clear error, got: {errors:?}");
        assert!(errors[0].contains("does not exist"), "{}", errors[0]);
        assert!(errors[0].contains("does-not-exist.flac"), "{}", errors[0]);
    }
}

#[test]
fn a_missing_mpv_binary_is_one_clear_error_and_non_zero_exit() {
    let file = media("tone-6s.flac");
    for verb in ["play", "serve", "tui"] {
        let home = Home::new();
        let output = home.run(&[
            verb,
            file.to_str().expect("utf-8 path"),
            "--mpv",
            "/definitely/not/an/mpv",
        ]);
        assert_eq!(output.status.code(), Some(1), "{verb}");
        let errors = error_lines(&output);
        assert_eq!(
            errors.len(),
            1,
            "one clear mpv error, got: {errors:?}\n{}",
            stderr(&output)
        );
        assert!(
            errors[0].contains("mpv binary"),
            "the error should name the missing player: {}",
            errors[0]
        );
        assert!(
            errors[0].contains("/definitely/not/an/mpv"),
            "the error should name the configured path: {}",
            errors[0]
        );
    }
}

#[test]
fn a_directory_is_not_a_media_file() {
    let home = Home::new();
    let output = home.run(&["play", home.dir.path().to_str().expect("utf-8 path")]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("not a regular file"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn invalid_configuration_blocks_play_before_mpv_is_started() {
    let home = Home::new();
    std::fs::create_dir_all(home.config_dir()).expect("config dir");
    std::fs::write(
        home.config_dir().join("config.toml"),
        "this is not toml [[[",
    )
    .expect("broken config");

    let file = media("tone-6s.flac");
    let output = home.run(&[
        "play",
        file.to_str().expect("utf-8 path"),
        "--mpv",
        "/definitely/not/an/mpv",
    ]);

    assert_eq!(output.status.code(), Some(1));
    let message = stderr(&output);
    assert!(message.contains("config.toml"), "{message}");
    assert!(
        !message.contains("mpv binary"),
        "configuration must be validated before launching the player: {message}"
    );
}
