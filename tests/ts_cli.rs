//! End-to-end tests for `stenora ts --at`.
//!
//! The formatter itself is gated by the golden table in
//! `src/golden_timestamps.rs`; these tests cover the command surface, style
//! selection/fallback and the database read.
//!
//! The binary is spawned with `std::process::Command` rather than
//! `assert_cmd`/`trycmd`: those crates are not in the offline dependency cache.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;
use tempfile::TempDir;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_stenora")
}

fn seeded_db(dir: &Path) -> PathBuf {
    let path = dir.join("stenora.db");
    let conn = rusqlite::Connection::open(&path).expect("open fixture database");
    conn.execute_batch(include_str!("../fixtures/db/schema.sql"))
        .expect("schema");
    conn.execute_batch(include_str!("../fixtures/db/seed.sql"))
        .expect("seed");
    path
}

fn custom_style_db(dir: &Path) -> PathBuf {
    let path = seeded_db(dir);
    let conn = rusqlite::Connection::open(&path).expect("open fixture database");
    conn.execute(
        "INSERT INTO TimeStampStyles
         (Style_type, Style_id, Stamp_prefix, Stamp_suffix, Stamp_delimiter,
          Stamp_weight, Stamp_slant, Stamp_underline, Stamp_font, Stamp_fontsize,
          Stamp_textcolour, Stamp_bgcolour, Stamp_format, Stamp_hmformat, Precision)
         VALUES ('Timestamp', 7, '[', ']', '.', 'Bold', 'Italic', 'Underline',
                 'monospace', 12, '#FFAA00', '#00FFAA', 1, 2, 2)",
        [],
    )
    .expect("custom style");
    path
}

/// Insert a normal-weight style row with the given prefix/suffix and the
/// reference's default format fields.
fn insert_style(path: &Path, style_type: &str, style_id: i64, prefix: &str, suffix: &str) {
    let conn = rusqlite::Connection::open(path).expect("open fixture database");
    conn.execute(
        "INSERT INTO TimeStampStyles
         (Style_type, Style_id, Stamp_prefix, Stamp_suffix, Stamp_delimiter,
          Stamp_weight, Stamp_slant, Stamp_underline, Stamp_font, Stamp_fontsize,
          Stamp_textcolour, Stamp_bgcolour, Stamp_format, Stamp_hmformat, Precision)
         VALUES (?1, ?2, ?3, ?4, ':', 'Normal', 'Normal', 'Normal', '', 0, '', '', 0, 0, 1)",
        rusqlite::params![style_type, style_id, prefix, suffix],
    )
    .expect("insert style");
}

fn run(args: &[&str]) -> Output {
    // Every invocation gets its own platform directories: `ts` now loads the
    // typed configuration, and tests must not share first-run files.
    let home = TempDir::new().expect("test home");
    let mut command = Command::new(bin());
    command
        .args(args)
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("XDG_DATA_HOME", home.path().join("data"))
        .env("HOME", home.path());
    command.output().expect("run stenora")
}

fn run_with_env(args: &[&str], env: &[(&str, &Path)]) -> Output {
    let home = TempDir::new().expect("test home");
    let mut command = Command::new(bin());
    command
        .args(args)
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("XDG_DATA_HOME", home.path().join("data"))
        .env("HOME", home.path());
    for (key, value) in env {
        command.env(key, value);
    }
    command.output().expect("run stenora")
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("utf-8 stdout")
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).expect("utf-8 stderr")
}

fn json(output: &Output) -> Value {
    serde_json::from_str(&stdout(output)).expect("json output")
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

fn position_arg(millis: u64) -> String {
    let seconds = millis / 1000;
    let fraction = millis % 1000;
    if fraction == 0 {
        seconds.to_string()
    } else {
        format!("{seconds}.{fraction:03}")
    }
}

#[test]
fn seeded_styles_resolve_by_type() {
    let dir = TempDir::new().expect("temp dir");
    let db = seeded_db(dir.path());
    let db = db.to_str().expect("utf-8 path");

    let standard = run(&["ts", "--at", "2:00", "--database", db]);
    assert_success(&standard);
    assert_eq!(stdout(&standard), "(02:00)\n");

    let unclear = run(&["ts", "--at", "2:00", "--database", db, "--type", "unclear"]);
    assert_success(&unclear);
    assert_eq!(stdout(&unclear), "[Unclear 02:00]\n");

    let unclearends = run(&[
        "ts",
        "--at",
        "2:00",
        "--database",
        db,
        "--type",
        "unclearends",
    ]);
    assert_success(&unclearends);
    assert_eq!(stdout(&unclearends), "[unclear 02:00]\n");
}

#[test]
fn every_request_kind_maps_to_the_reference_style_type() {
    let dir = TempDir::new().expect("temp dir");
    let db = seeded_db(dir.path());
    let db = db.to_str().expect("utf-8 path");

    for kind in [
        "standard",
        "bookmark",
        "comment",
        "table",
        "on-screen-display",
    ] {
        let output = run(&["ts", "--at", "2:00", "--database", db, "--type", kind]);
        assert_success(&output);
        assert_eq!(stdout(&output), "(02:00)\n", "type {kind}");
    }

    // The user styles have no rows in the fixture, so each resolves through the
    // generated default, named after its own type.
    for (kind, expected) in [
        ("user1", "(User1 02:00)\n"),
        ("user2", "(User2 02:00)\n"),
        ("user3", "(User3 02:00)\n"),
    ] {
        let output = run(&["ts", "--at", "2:00", "--database", db, "--type", kind]);
        assert_success(&output);
        assert_eq!(stdout(&output), expected, "type {kind}");
        assert!(
            stderr(&output).contains("generated default"),
            "type {kind} should report its fallback, got {:?}",
            stderr(&output)
        );
    }

    // Aliases are accepted for the longer names.
    for (alias, expected) in [
        ("user-1", "(User1 02:00)\n"),
        ("osd", "(02:00)\n"),
        ("timecode", "(02:00)\n"),
        ("style-type", "(02:00)\n"),
    ] {
        let args = if alias == "style-type" {
            vec![
                "ts",
                "--at",
                "2:00",
                "--database",
                db,
                "--style-type",
                "standard",
            ]
        } else {
            vec!["ts", "--at", "2:00", "--database", db, "--type", alias]
        };
        let output = run(&args);
        assert_success(&output);
        assert_eq!(stdout(&output), expected, "alias {alias}");
    }
}

#[test]
fn user_styles_fall_back_to_generated_default_and_report_it() {
    let dir = TempDir::new().expect("temp dir");
    let db = seeded_db(dir.path());
    let db = db.to_str().expect("utf-8 path");

    let output = run(&["ts", "--at", "2:00", "--database", db, "--type", "user1"]);
    assert_success(&output);
    assert_eq!(stdout(&output), "(User1 02:00)\n");
    assert!(
        stderr(&output).contains("generated default"),
        "expected a fallback report, got {:?}",
        stderr(&output)
    );
}

#[test]
fn explicit_style_id_wins_and_carries_every_field() {
    let dir = TempDir::new().expect("temp dir");
    let db = custom_style_db(dir.path());
    let db = db.to_str().expect("utf-8 path");

    let output = run(&[
        "ts",
        "--at",
        "1:01:01.234",
        "--database",
        db,
        "--style-id",
        "7",
    ]);
    assert_success(&output);
    assert_eq!(stdout(&output), "[01.01.01.23]\n");
    assert_eq!(stderr(&output), "");
}

#[test]
fn missing_override_falls_back_to_style_zero_and_reports_it() {
    let dir = TempDir::new().expect("temp dir");
    let db = seeded_db(dir.path());
    let db = db.to_str().expect("utf-8 path");

    let output = run(&[
        "ts",
        "--at",
        "2:00",
        "--database",
        db,
        "--style-id",
        "9",
        "--json",
    ]);
    assert_success(&output);
    assert!(
        stderr(&output).contains("#9"),
        "expected the missing id in stderr, got {:?}",
        stderr(&output)
    );

    let value = json(&output);
    assert_eq!(value["timestamp"], "(02:00)");
    assert_eq!(value["resolved_from"], "style-zero");
    assert_eq!(value["style_id"], 0);
    assert_eq!(value["fallbacks"].as_array().expect("array").len(), 1);
}

#[test]
fn missing_client_falls_back_to_style_zero_and_reports_it() {
    let dir = TempDir::new().expect("temp dir");
    let db = seeded_db(dir.path());
    let db = db.to_str().expect("utf-8 path");

    let output = run(&[
        "ts",
        "--at",
        "2:00",
        "--database",
        db,
        "--client",
        "99",
        "--json",
    ]);
    assert_success(&output);
    assert!(
        stderr(&output).contains("client #99"),
        "expected the missing client in stderr, got {:?}",
        stderr(&output)
    );

    let value = json(&output);
    assert_eq!(value["resolved_from"], "style-zero");
    assert_eq!(value["style_id"], 0);
}

#[test]
fn client_style_row_missing_goes_to_generated_default() {
    let dir = TempDir::new().expect("temp dir");
    let db = seeded_db(dir.path());
    let db = db.to_str().expect("utf-8 path");

    // Seeded client 1 has User1_style = 0, but no User1 style 0 row exists.
    // The reference does not retry style 0 once the client row exists.
    let output = run(&[
        "ts",
        "--at",
        "2:00",
        "--database",
        db,
        "--client",
        "1",
        "--type",
        "user1",
        "--json",
    ]);
    assert_success(&output);
    assert!(
        stderr(&output).contains("User1 #0"),
        "expected the missing client style in stderr, got {:?}",
        stderr(&output)
    );

    let value = json(&output);
    assert_eq!(value["timestamp"], "(User1 02:00)");
    assert_eq!(value["resolved_from"], "generated-default");
    assert_eq!(value["style_id"], Value::Null);
}

#[test]
fn unset_client_style_falls_back_to_style_zero_and_reports_it() {
    let dir = TempDir::new().expect("temp dir");
    let db = seeded_db(dir.path());
    insert_style(&db, "User1", 0, "[U1 ", "]");
    {
        let conn = rusqlite::Connection::open(&db).expect("open fixture database");
        conn.execute(
            "UPDATE Clients SET User1_style = NULL WHERE Client_id = 1",
            [],
        )
        .expect("unset style");
    }
    let db = db.to_str().expect("utf-8 path");

    let output = run(&[
        "ts",
        "--at",
        "2:00",
        "--database",
        db,
        "--client",
        "1",
        "--type",
        "user1",
        "--json",
    ]);
    assert_success(&output);
    assert!(
        stderr(&output).contains("has no User1 style"),
        "expected an unset-style report, got {:?}",
        stderr(&output)
    );

    let value = json(&output);
    assert_eq!(value["timestamp"], "[U1 02:00]");
    assert_eq!(value["resolved_from"], "style-zero");
    assert_eq!(value["style_id"], 0);
}

#[test]
fn style_zero_is_used_when_no_client_is_selected() {
    let dir = TempDir::new().expect("temp dir");
    let db = seeded_db(dir.path());
    insert_style(&db, "User1", 0, "[U1 ", "]");
    let db = db.to_str().expect("utf-8 path");

    let output = run(&[
        "ts",
        "--at",
        "2:00",
        "--database",
        db,
        "--type",
        "user1",
        "--json",
    ]);
    assert_success(&output);

    let value = json(&output);
    assert_eq!(value["timestamp"], "[U1 02:00]");
    assert_eq!(value["resolved_from"], "style-zero");
    assert_eq!(value["style_id"], 0);
    assert_eq!(value["fallbacks"].as_array().expect("array").len(), 0);
}

#[test]
fn unclearends_reads_the_unclear_client_column_from_sqlite() {
    let dir = TempDir::new().expect("temp dir");
    let db = seeded_db(dir.path());
    insert_style(&db, "Unclear", 5, "[U5 ", "]");
    insert_style(&db, "Unclearends", 5, "[UE5 ", "]");
    {
        let conn = rusqlite::Connection::open(&db).expect("open fixture database");
        conn.execute(
            "UPDATE Clients SET Unclear_style = 5 WHERE Client_id = 1",
            [],
        )
        .expect("set unclear style");
    }
    let db = db.to_str().expect("utf-8 path");

    let unclearends = run(&[
        "ts",
        "--at",
        "2:00",
        "--database",
        db,
        "--client",
        "1",
        "--type",
        "unclearends",
        "--json",
    ]);
    assert_success(&unclearends);
    let value = json(&unclearends);
    assert_eq!(value["timestamp"], "[UE5 02:00]");
    assert_eq!(value["style_type"], "Unclearends");
    assert_eq!(value["style_id"], 5);

    // The Unclear request itself uses the same column but its own row.
    let unclear = run(&[
        "ts",
        "--at",
        "2:00",
        "--database",
        db,
        "--client",
        "1",
        "--type",
        "unclear",
    ]);
    assert_success(&unclear);
    assert_eq!(stdout(&unclear), "[U5 02:00]\n");
}

#[test]
fn client_zero_is_the_no_client_sentinel() {
    let dir = TempDir::new().expect("temp dir");
    let db = seeded_db(dir.path());
    let db = db.to_str().expect("utf-8 path");

    let output = run(&["ts", "--at", "2:00", "--database", db, "--client", "0"]);
    assert_success(&output);
    assert_eq!(stdout(&output), "(02:00)\n");
    assert_eq!(stderr(&output), "");
}

#[test]
fn timecode_offset_applies_only_to_on_screen_display() {
    let dir = TempDir::new().expect("temp dir");
    let db = seeded_db(dir.path());
    let db = db.to_str().expect("utf-8 path");

    let osd = run(&[
        "ts",
        "--at",
        "59:59.5",
        "--database",
        db,
        "--type",
        "on-screen-display",
        "--timecode-offset",
        "500ms",
    ]);
    assert_success(&osd);
    assert_eq!(stdout(&osd), "(01:00:00)\n");

    let standard = run(&[
        "ts",
        "--at",
        "59:59.5",
        "--database",
        db,
        "--timecode-offset",
        "500ms",
    ]);
    assert_success(&standard);
    assert_eq!(stdout(&standard), "(59:59)\n");
    assert!(
        stderr(&standard).contains("ignored"),
        "expected an ignored-offset warning, got {:?}",
        stderr(&standard)
    );

    // A negative offset that still leaves a positive position is applied.
    let shifted = run(&[
        "ts",
        "--at",
        "10",
        "--database",
        db,
        "--type",
        "osd",
        "--timecode-offset",
        "-500ms",
    ]);
    assert_success(&shifted);
    assert_eq!(stdout(&shifted), "(00:09)\n");

    // The same negative offset is ignored for a non-OSD request, not an error.
    let ignored_negative = run(&[
        "ts",
        "--at",
        "10",
        "--database",
        db,
        "--timecode-offset",
        "-500ms",
    ]);
    assert_success(&ignored_negative);
    assert_eq!(stdout(&ignored_negative), "(00:10)\n");
    assert!(stderr(&ignored_negative).contains("ignored"));

    let negative = run(&[
        "ts",
        "--at",
        "0.1",
        "--database",
        db,
        "--type",
        "osd",
        "--timecode-offset",
        "-500ms",
    ]);
    assert_eq!(negative.status.code(), Some(1));
    assert!(
        stderr(&negative).contains("below zero"),
        "expected a negative-position error, got {:?}",
        stderr(&negative)
    );
}

#[test]
fn missing_explicit_database_is_an_error() {
    let dir = TempDir::new().expect("temp dir");
    let missing = dir.path().join("nope.db");
    let output = run(&[
        "ts",
        "--at",
        "2:00",
        "--database",
        missing.to_str().expect("utf-8 path"),
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("does not exist"));
}

#[test]
fn missing_default_database_uses_generated_default_and_reports_it() {
    let data = TempDir::new().expect("temp dir");
    let output = run_with_env(
        &["ts", "--at", "2:00"],
        &[
            ("XDG_DATA_HOME", data.path()),
            ("XDG_CONFIG_HOME", data.path()),
        ],
    );
    assert_success(&output);
    assert_eq!(stdout(&output), "(02:00)\n");
    assert!(
        stderr(&output).contains("generated default"),
        "expected the empty-store fallback to be reported, got {:?}",
        stderr(&output)
    );
}

#[test]
fn invalid_position_is_a_usage_error() {
    let output = run(&["ts", "--at", "1:60:00"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("minutes"),
        "expected a minutes error, got {:?}",
        stderr(&output)
    );
}

#[test]
fn json_and_stamp_string_conflict_is_a_usage_error() {
    let output = run(&["ts", "--at", "2:00", "--json", "--stamp-string"]);
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn help_lists_the_command_surface_and_exits_zero() {
    let output = run(&["ts", "--help"]);
    assert_success(&output);
    let text = stdout(&output);
    assert!(text.contains("--timecode-offset"));
    assert!(text.contains("on-screen-display"));
}

#[test]
fn json_carries_every_style_field() {
    let dir = TempDir::new().expect("temp dir");
    let db = custom_style_db(dir.path());
    let db = db.to_str().expect("utf-8 path");

    let output = run(&[
        "ts",
        "--at",
        "1:01:01.234",
        "--database",
        db,
        "--style-id",
        "7",
        "--json",
    ]);
    assert_success(&output);

    let value = json(&output);
    assert_eq!(value["timestamp"], "[01.01.01.23]");
    assert_eq!(value["prefix"], "[");
    assert_eq!(value["suffix"], "]");
    assert_eq!(value["delimiter"], ".");
    assert_eq!(value["weight"], "Bold");
    assert_eq!(value["slant"], "Italic");
    assert_eq!(value["underline"], "Underline");
    assert_eq!(value["font"], "monospace");
    assert_eq!(value["font_size"], 12);
    assert_eq!(value["text_colour"], "FFAA00");
    assert_eq!(value["background_colour"], "00FFAA");
    assert_eq!(value["style_type"], "Timestamp");
    assert_eq!(value["style_id"], 7);
    assert_eq!(value["position_ms"], 3_661_234.0);
    assert_eq!(value["resolved_from"], "override");
    assert_eq!(value["fallbacks"].as_array().expect("array").len(), 0);
}

#[test]
fn colour_values_are_stripped_and_names_pass_through() {
    let dir = TempDir::new().expect("temp dir");
    let db = seeded_db(dir.path());
    {
        let conn = rusqlite::Connection::open(&db).expect("open fixture database");
        conn.execute(
            "INSERT INTO TimeStampStyles
             (Style_type, Style_id, Stamp_prefix, Stamp_suffix, Stamp_delimiter,
              Stamp_weight, Stamp_slant, Stamp_underline, Stamp_font, Stamp_fontsize,
              Stamp_textcolour, Stamp_bgcolour, Stamp_format, Stamp_hmformat, Precision)
             VALUES ('Timestamp', 8, '[', ']', ':', 'Normal', 'Normal', 'Normal',
                     '', 0, '#FFAA00#', 'red', 0, 0, 1)",
            [],
        )
        .expect("colour style");
    }
    let db = db.to_str().expect("utf-8 path");

    let output = run(&[
        "ts",
        "--at",
        "2:00",
        "--database",
        db,
        "--style-id",
        "8",
        "--json",
    ]);
    assert_success(&output);

    let value = json(&output);
    assert_eq!(value["text_colour"], "FFAA00");
    assert_eq!(value["background_colour"], "red");
}

#[test]
fn stamp_string_matches_the_reference_block() {
    let dir = TempDir::new().expect("temp dir");
    let db = custom_style_db(dir.path());
    let db = db.to_str().expect("utf-8 path");

    let output = run(&[
        "ts",
        "--at",
        "1:01:01.234",
        "--database",
        db,
        "--style-id",
        "7",
        "--stamp-string",
    ]);
    assert_success(&output);
    assert_eq!(
        stdout(&output),
        "[01.01.01.23]\nBold\nItalic\nUnderline\nFont\nmonospace\nSize\n12\nTextColour\nFFAA00\nTextBgColour\n00FFAA\n"
    );
}

#[test]
fn positions_above_an_hour_below_a_second_and_on_minute_boundaries() {
    let dir = TempDir::new().expect("temp dir");
    let db = custom_style_db(dir.path());
    let db = db.to_str().expect("utf-8 path");

    let above_hour = run(&[
        "ts",
        "--at",
        "1:02:03.456",
        "--database",
        db,
        "--style-id",
        "7",
    ]);
    assert_success(&above_hour);
    assert_eq!(stdout(&above_hour), "[01.02.03.46]\n");

    let below_second = run(&["ts", "--at", "0.5", "--database", db, "--style-id", "7"]);
    assert_success(&below_second);
    assert_eq!(stdout(&below_second), "[00.00.00.50]\n");

    let minute_boundary = run(&["ts", "--at", "2:00", "--database", db, "--style-id", "7"]);
    assert_success(&minute_boundary);
    assert_eq!(stdout(&minute_boundary), "[00.02.00.00]\n");
}

#[test]
fn cli_matches_golden_for_every_hmformat_format_and_precision() {
    // Four positions exercise the collapse-to-minutes branch as well as the
    // above-one-hour and sub-second paths.
    const POSITIONS: [u64; 4] = [0, 999, 120_000, 3_661_234];

    let dir = TempDir::new().expect("temp dir");
    let db = seeded_db(dir.path());

    let golden: Value =
        serde_json::from_str(include_str!("../fixtures/timestamp-golden.json")).expect("golden");
    let cases = golden["cases"].as_array().expect("cases");

    let mut selected: Vec<(i64, Vec<&Value>)> = Vec::new();
    for hmformat in 0..=6u64 {
        for format in 0..=3u64 {
            for precision in 0..=3u64 {
                let mut per_position = Vec::new();
                for position in POSITIONS {
                    let case = cases
                        .iter()
                        .find(|case| {
                            case["style"] == "default"
                                && case["hmformat"] == hmformat
                                && case["format"] == format
                                && case["precision"] == precision
                                && case["position_ms"] == position
                        })
                        .unwrap_or_else(|| {
                            panic!(
                                "golden table lacks hmformat={hmformat} format={format} precision={precision} position={position}"
                            )
                        });
                    per_position.push(case);
                }
                let style_id = selected.len() as i64 + 1;
                selected.push((style_id, per_position));
            }
        }
    }

    let conn = rusqlite::Connection::open(&db).expect("open fixture database");
    let mut insert = conn
        .prepare(
            "INSERT INTO TimeStampStyles
             (Style_type, Style_id, Stamp_prefix, Stamp_suffix, Stamp_delimiter,
              Stamp_weight, Stamp_slant, Stamp_underline, Stamp_font, Stamp_fontsize,
              Stamp_textcolour, Stamp_bgcolour, Stamp_format, Stamp_hmformat, Precision)
             VALUES ('Timestamp', ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        )
        .expect("prepare insert");

    for (style_id, per_position) in &selected {
        let case = per_position.last().expect("at least one position");
        insert
            .execute(rusqlite::params![
                style_id,
                case["prefix"].as_str().unwrap(),
                case["suffix"].as_str().unwrap(),
                case["delimiter"].as_str().unwrap(),
                case["weight"].as_str().unwrap(),
                case["slant"].as_str().unwrap(),
                case["underline"].as_str().unwrap(),
                case["font"].as_str().unwrap(),
                case["fontsize"].as_i64().unwrap(),
                case["textcolour"].as_str().unwrap(),
                case["bgcolour"].as_str().unwrap(),
                case["format"].as_i64().unwrap(),
                case["hmformat"].as_i64().unwrap(),
                case["precision"].as_i64().unwrap(),
            ])
            .expect("insert style");
    }
    drop(insert);
    drop(conn);

    let db = db.to_str().expect("utf-8 path");
    for (style_id, per_position) in &selected {
        let style_id = style_id.to_string();
        for case in per_position {
            let at = position_arg(case["position_ms"].as_u64().unwrap());
            let output = run(&["ts", "--at", &at, "--database", db, "--style-id", &style_id]);
            assert_success(&output);
            assert_eq!(
                stdout(&output),
                format!("{}\n", case["timestamp"].as_str().unwrap()),
                "hmformat={} format={} precision={} position={}",
                case["hmformat"],
                case["format"],
                case["precision"],
                case["position_ms"],
            );
        }
    }
}
