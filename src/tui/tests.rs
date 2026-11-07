//! Transport-screen snapshots and view-state tests.
//!
//! These render through ratatui's test backend: the same `draw` function the
//! real terminal uses, with no terminal, raw mode or engine involved.

use std::path::Path;

use ratatui::backend::TestBackend;
use ratatui::Terminal;

use crate::config::LayoutConfig;
use crate::engine::PlaybackState;
use crate::keymap::{Key, KeyAction, KeyKind, KeyResult, Mode};

use super::app::App;
use super::ui::{self, Theme};

fn layout() -> LayoutConfig {
    LayoutConfig {
        show_status: true,
        show_which_key: true,
        show_log: true,
        log_height: 8,
        mouse: true,
    }
}

fn base_app() -> App {
    App::new(Theme::default(), layout(), true)
}

fn playing_app() -> App {
    let mut app = base_app();
    app.view.file = Some("/media/interview.flac".to_string());
    app.view.state = PlaybackState::Playing;
    app.view.position_ms = 93_250.0;
    app.view.duration_ms = Some(3_600_000.0);
    app.view.rate = 1.25;
    app.view.volume = 80;
    app.view.last_action = Some("play-pause".to_string());
    app.view.last_extension_request = Some("get_time".to_string());
    app.view.messages = vec![
        "file: /media/interview.flac".to_string(),
        "state: playing".to_string(),
        "linked document: interview.odt".to_string(),
    ];
    app
}

fn paused_app() -> App {
    let mut app = playing_app();
    app.view.state = PlaybackState::Paused;
    app.view.last_action = Some("pause".to_string());
    app.view.messages.push("state: paused".to_string());
    app
}

fn stopped_app() -> App {
    let mut app = playing_app();
    app.view.state = PlaybackState::Stopped;
    app.view.position_ms = 0.0;
    app.view.last_action = Some("stop".to_string());
    app.view.messages.push("state: stopped".to_string());
    app
}

fn buffer_text(buffer: &ratatui::buffer::Buffer, width: u16, height: u16) -> String {
    let mut text = String::new();
    for y in 0..height {
        let mut line = String::new();
        for x in 0..width {
            line.push_str(buffer[(x, y)].symbol());
        }
        text.push_str(line.trim_end());
        text.push('\n');
    }
    text
}

fn render(app: &App, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| ui::draw(frame, app))
        .expect("render frame");

    buffer_text(terminal.backend().buffer(), width, height)
}

fn assert_snapshot(name: &str, actual: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots/tui")
        .join(name);
    if std::env::var_os("STENORA_UPDATE_SNAPSHOTS").is_some() {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("snapshot directory");
        }
        std::fs::write(&path, actual).expect("write snapshot");
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_else(|_| {
        panic!(
            "missing snapshot {}; regenerate with STENORA_UPDATE_SNAPSHOTS=1",
            path.display()
        )
    });
    assert_eq!(
        actual,
        expected,
        "snapshot {} changed\n--- actual ---\n{actual}",
        path.display()
    );
}

#[test]
fn playing_screen_renders_at_80x24() {
    let app = playing_app();
    let screen = render(&app, 80, 24);
    assert!(screen.contains("interview.flac"), "{screen}");
    assert!(screen.contains("01:33.250"), "{screen}");
    assert!(screen.contains("1:00:00.000"), "{screen}");
    assert!(screen.contains("PLAYING"), "{screen}");
    assert!(screen.contains("2.6%"), "{screen}");
    assert!(screen.contains("Last action"), "{screen}");
    assert_snapshot("playing-80x24.txt", &screen);
}

#[test]
fn paused_screen_renders_at_80x24() {
    let app = paused_app();
    let screen = render(&app, 80, 24);
    assert!(screen.contains("PAUSED"), "{screen}");
    assert!(screen.contains("01:33.250"), "{screen}");
    assert_snapshot("paused-80x24.txt", &screen);
}

#[test]
fn stopped_screen_renders_at_80x24() {
    let app = stopped_app();
    let screen = render(&app, 80, 24);
    assert!(screen.contains("STOPPED"), "{screen}");
    assert!(screen.contains("00:00.000"), "{screen}");
    assert_snapshot("stopped-80x24.txt", &screen);
}

#[test]
fn no_file_screen_renders_at_80x24() {
    let app = base_app();
    let screen = render(&app, 80, 24);
    assert!(screen.contains("No file loaded"), "{screen}");
    assert!(screen.contains("IDLE"), "{screen}");
    assert!(screen.contains("--:--.---"), "{screen}");
    assert_snapshot("no-file-80x24.txt", &screen);
}

#[test]
fn screen_reflows_at_a_large_terminal_size() {
    let app = playing_app();
    let screen = render(&app, 160, 48);
    assert!(screen.contains("PLAYING"), "{screen}");
    assert!(screen.contains("interview.flac"), "{screen}");
    assert_snapshot("playing-160x48.txt", &screen);
}

#[test]
fn status_area_shows_last_action_and_last_extension_request() {
    let mut app = playing_app();
    app.view.last_action = Some("jump".to_string());
    app.view.last_extension_request = Some("seek15".to_string());
    app.view.messages.push("silence jumping: on".to_string());
    let screen = render(&app, 100, 24);

    assert!(screen.contains("Last action  jump"), "{screen}");
    assert!(screen.contains("Extension    seek15"), "{screen}");
    assert!(
        screen.contains("Message      silence jumping: on"),
        "{screen}"
    );
}

#[test]
fn mode_changes_are_visible_in_the_status_area() {
    let mut app = playing_app();
    let outcome = app.press_key(Key::char('i'));

    assert_eq!(
        outcome,
        KeyResult::Resolved {
            action: KeyAction::Mode(Mode::Insert),
            count: 1,
        }
    );
    assert_eq!(app.view.mode, Mode::Insert);

    let screen = render(&app, 100, 24);
    assert!(screen.contains("Mode         INSERT"), "{screen}");
    assert!(screen.contains("INSERT   esc normal"), "{screen}");
    assert!(screen.contains("mode: INSERT"), "{screen}");
}

#[test]
fn the_which_key_bar_lists_prefix_continuations() {
    let mut app = playing_app();
    assert_eq!(app.press_key(Key::char('T')), KeyResult::Pending);

    let hint = app.which_key_hint().expect("pending hint");
    assert!(hint.contains("T"), "{hint}");
    assert!(hint.contains("unclearends"), "{hint}");
    assert!(hint.contains("timestamp user1"), "{hint}");
    assert!(hint.contains("esc cancel"), "{hint}");

    let screen = render(&app, 240, 24);
    assert!(screen.contains("unclearends"), "{screen}");
    assert!(screen.contains("esc cancel"), "{screen}");

    let outcome = app.press_key(Key::char('e'));
    assert_eq!(
        outcome,
        KeyResult::Resolved {
            action: KeyAction::Timestamp(crate::style::StampKind::Unclearends),
            count: 1,
        }
    );
    assert!(app.which_key_hint().is_none());
}

#[test]
fn the_which_key_bar_can_be_disabled_by_configuration() {
    let mut app = playing_app();
    app.layout.show_which_key = false;
    app.press_key(Key::char('T'));

    assert_eq!(app.which_key_hint().as_deref(), Some("T   ..."));
    let screen = render(&app, 100, 24);
    assert!(screen.contains("T   ..."), "{screen}");
    assert!(!screen.contains("unclearends"), "{screen}");
}

#[test]
fn a_numeric_count_is_shown_before_the_motion() {
    let mut app = playing_app();
    assert_eq!(app.press_key(Key::char('3')), KeyResult::Pending);
    assert_eq!(app.which_key_hint().as_deref(), Some("3   type a motion"));

    let outcome = app.press_key(Key::char('h'));
    assert!(matches!(
        outcome,
        KeyResult::Resolved {
            action: KeyAction::Playback(_),
            count: 3
        }
    ));
    assert!(app.which_key_hint().is_none());
}

#[test]
fn escape_cancels_a_prefix_before_it_quits() {
    let mut app = playing_app();
    app.press_key(Key::char('z'));
    assert_eq!(
        app.press_key(Key::plain(KeyKind::Esc)),
        KeyResult::Cancelled
    );
    assert!(!app.quit);

    assert_eq!(
        app.press_key(Key::plain(KeyKind::Esc)),
        KeyResult::Resolved {
            action: KeyAction::Quit,
            count: 1,
        }
    );
}

#[test]
fn extension_area_says_when_writer_is_not_listening() {
    let mut app = playing_app();
    app.view.extension_connected = false;
    app.view.last_extension_request = None;
    let screen = render(&app, 100, 24);
    assert!(screen.contains("Extension    not listening"), "{screen}");
}

#[test]
fn progress_is_clamped_and_unknown_durations_show_an_empty_bar() {
    let mut app = playing_app();
    let ratio = app.view.progress_ratio();
    assert!((ratio - 0.0259).abs() < 0.0001, "{ratio}");
    app.view.position_ms = 5_000_000.0;
    assert_eq!(app.view.progress_ratio(), 1.0);
    app.view.duration_ms = None;
    assert_eq!(app.view.progress_ratio(), 0.0);
    app.view.duration_ms = Some(0.0);
    assert_eq!(app.view.progress_ratio(), 0.0);
}

#[test]
fn engine_events_update_the_transport_view() {
    use crate::engine::Event;

    let mut app = base_app();
    app.apply_event(&Event::File {
        path: "/media/a.flac".to_string(),
    });
    app.apply_event(&Event::State {
        state: PlaybackState::Playing,
    });
    app.apply_event(&Event::Duration {
        duration_ms: 12_500.0,
    });
    app.apply_event(&Event::Position {
        position_ms: 2_500.0,
        duration_ms: Some(12_500.0),
    });

    assert_eq!(app.view.file.as_deref(), Some("/media/a.flac"));
    assert_eq!(app.view.state, PlaybackState::Playing);
    assert_eq!(app.view.position_label(), "00:02.500");
    assert_eq!(app.view.duration_label(), "00:12.500");
    assert_eq!(app.view.progress_ratio(), 0.2);
    assert!(app
        .view
        .messages
        .contains(&"file: /media/a.flac".to_string()));
}

#[test]
fn resize_reflows_the_same_terminal_without_stale_content() {
    let mut app = playing_app();
    app.view.file = Some(format!("/media/{}", "very-long-".repeat(20)));

    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| ui::draw(frame, &app))
        .expect("initial frame");

    terminal.backend_mut().resize(160, 48);
    terminal.autoresize().expect("resize");
    terminal
        .draw(|frame| ui::draw(frame, &app))
        .expect("resized frame");

    let screen = buffer_text(terminal.backend().buffer(), 160, 48);
    assert_eq!(screen.lines().count(), 48);
    assert!(screen.contains("very-long-very-long-"), "{screen}");
    assert!(screen.contains("PLAYING"), "{screen}");
}

#[test]
fn a_repeated_extension_request_does_not_mark_the_view_dirty() {
    let mut app = playing_app();
    app.dirty = false;
    app.note_extension_request(Some("get_time"));
    assert!(!app.dirty, "the same request must not force a redraw");

    app.note_extension_request(Some("seek15"));
    assert!(app.dirty);
    assert_eq!(app.view.last_extension_request.as_deref(), Some("seek15"));
}

#[test]
fn an_empty_event_batch_does_not_mark_the_view_dirty() {
    let mut app = playing_app();
    app.dirty = false;
    app.apply_events(&[]);
    assert!(!app.dirty, "an idle poll must leave a paused screen still");
}

#[test]
fn theme_colours_parse_common_and_unknown_names() {
    let theme = Theme::from(&crate::config::ColourConfig {
        accent: "lightcyan".to_string(),
        panel: "goldenrod".to_string(),
        text_on_light: "black".to_string(),
        text_on_dark: "not-a-colour".to_string(),
    });
    assert_eq!(theme.accent, ratatui::style::Color::LightCyan);
    assert_eq!(theme.panel, ratatui::style::Color::Rgb(218, 165, 32));
    assert_eq!(theme.text_on_light, ratatui::style::Color::Black);
    assert_eq!(theme.text_on_dark, ratatui::style::Color::Reset);
}
