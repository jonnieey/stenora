//! Transport-screen snapshots and view-state tests.
//!
//! These render through ratatui's test backend: the same `draw` function the
//! real terminal uses, with no terminal, raw mode or engine involved.

use std::path::{Path, PathBuf};

use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;

use crate::config::LayoutConfig;
use crate::domain::{JobStatus, QueueEntry, RecentEntry};
use crate::engine::{Event, PlaybackState, QueueOrder, QueueState};
use crate::keymap::{Key, KeyAction, KeyKind, KeyResult, Mode};

use super::app::{App, Pane};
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

// ---------------------------------------------------------------------------
// Ticket 14: panels, browser, command line, help and mouse
// ---------------------------------------------------------------------------

fn panel_app() -> App {
    let mut app = playing_app();
    app.apply_event(&Event::Queue {
        state: QueueState {
            entries: vec![
                QueueEntry {
                    filename: PathBuf::from("/media/first-interview.flac"),
                    status: Some(JobStatus::Finished),
                },
                QueueEntry {
                    filename: PathBuf::from("/media/second-interview.flac"),
                    status: Some(JobStatus::InProgress),
                },
                QueueEntry {
                    filename: PathBuf::from("/media/third-interview.flac"),
                    status: None,
                },
            ],
            position: 2,
            remaining: 1,
            order: QueueOrder::Sequential,
            play_through: true,
        },
    });
    app.apply_event(&Event::Recent {
        entries: vec![
            RecentEntry::new(Path::new("/media/interview.flac"), "01:33"),
            RecentEntry::new(Path::new("/media/older.flac"), "42:10"),
            RecentEntry::new(Path::new("/media/archive.wav"), "00:05"),
        ],
    });
    app
}

#[test]
fn queue_pane_is_navigated_and_activated_from_the_keyboard() {
    let mut app = panel_app();
    assert_eq!(app.panels.focus, Pane::Queue);
    assert_eq!(
        app.panels.queue_selected, 1,
        "the current entry is selected"
    );

    app.move_selection(1);
    assert_eq!(app.panels.queue_selected, 2);
    assert_eq!(
        app.selected_queue_path().as_deref(),
        Some(Path::new("/media/third-interview.flac"))
    );

    app.selection_top();
    assert_eq!(app.panels.queue_selected, 0);
    app.move_selection(-1);
    assert_eq!(app.panels.queue_selected, 0);

    app.focus_next();
    assert_eq!(app.panels.focus, Pane::Recent);
    app.selection_bottom();
    assert_eq!(
        app.selected_recent_path().as_deref(),
        Some(Path::new("/media/archive.wav"))
    );
    assert_eq!(
        app.selected_recent().map(|entry| entry.position.as_str()),
        Some("00:05")
    );
}

#[test]
fn the_log_scrolls_independently_of_the_list_panes() {
    let mut app = panel_app();
    for index in 0..30 {
        app.report(format!("message {index:02}"));
    }
    let before = app.panels.queue_selected;
    app.focus(Pane::Log);
    app.scroll_log(5);
    assert_eq!(app.panels.log_offset, 5);
    assert_eq!(app.panels.queue_selected, before);

    app.selection_bottom();
    assert_eq!(app.panels.log_offset, 0);
}

#[test]
fn a_search_filter_narrows_both_lists_and_keeps_selections_valid() {
    let mut app = panel_app();
    app.set_search_filter(Some("second".to_string()));
    assert_eq!(app.queue_indices().len(), 1);
    assert_eq!(app.recent_indices().len(), 0);
    assert_eq!(app.panels.queue_selected, 0);
    assert_eq!(
        app.selected_queue_path().as_deref(),
        Some(Path::new("/media/second-interview.flac"))
    );

    app.set_search_filter(None);
    assert_eq!(app.queue_indices().len(), 3);
    assert_eq!(app.recent_indices().len(), 3);
}

#[test]
fn clicking_a_list_row_selects_it() {
    let mut app = panel_app();
    let layout = ui::screen_layout(Rect::new(0, 0, 100, 30), &app);
    let inner_y = layout.queue.y + 1;
    super::click_list(&mut app, layout.queue, inner_y + 2, true);
    assert_eq!(app.panels.focus, Pane::Queue);
    assert_eq!(app.panels.queue_selected, 2);
}

#[test]
fn the_gauge_maps_a_column_to_a_position() {
    let gauge = Rect::new(10, 4, 11, 1);
    assert_eq!(
        super::gauge_position(gauge, 10, 100_000.0),
        crate::time::Millis::ZERO
    );
    assert_eq!(
        super::gauge_position(gauge, 20, 100_000.0),
        crate::time::Millis::new(100_000.0)
    );
    assert_eq!(
        super::gauge_position(gauge, 15, 100_000.0),
        crate::time::Millis::new(50_000.0)
    );
}

#[test]
fn the_help_overlay_scrolls_to_both_edges() {
    let mut app = playing_app();
    app.toggle_help();
    app.help_edge(true);
    assert!(app.help.expect("help").scroll > 0);
    app.help_edge(false);
    assert_eq!(app.help.expect("help").scroll, 0);
}

#[test]
fn mouse_capture_can_be_toggled_at_runtime() {
    let mut app = playing_app();
    assert!(app.mouse_enabled);
    app.request_mouse(None);
    assert_eq!(app.pending_mouse, Some(false));
    app.set_mouse_state(false);
    assert!(!app.mouse_enabled);
    app.request_mouse(Some(true));
    assert_eq!(app.pending_mouse, Some(true));
}

#[test]
fn command_mode_offers_completion_and_keeps_history() {
    let mut app = playing_app();
    assert_eq!(
        app.press_key(Key::char(':')),
        KeyResult::Resolved {
            action: KeyAction::Mode(Mode::Command),
            count: 1
        }
    );
    assert_eq!(app.view.mode, Mode::Command);

    for character in "queue a".chars() {
        app.edit_command(Key::char(character));
    }
    assert!(app
        .command_suggestions
        .iter()
        .any(|suggestion| suggestion.value == "add"));

    app.edit_command(Key::plain(KeyKind::Tab));
    assert_eq!(app.command_text(), "queue add");
    app.finish_command("queue add");
    assert_eq!(app.view.mode, Mode::Normal);
    assert_eq!(app.command.history(), ["queue add"]);
}

#[test]
fn search_mode_sets_a_filter_only_on_submit() {
    let mut app = playing_app();
    app.press_key(Key::char('/'));
    assert_eq!(app.view.mode, Mode::Search);
    for character in "older".chars() {
        app.edit_search(Key::char(character));
    }
    app.cancel_search();
    assert_eq!(app.view.mode, Mode::Normal);
    assert_eq!(app.search_filter, None);

    app.press_key(Key::char('/'));
    for character in "older".chars() {
        app.edit_search(Key::char(character));
    }
    app.finish_search();
    assert_eq!(app.search_filter.as_deref(), Some("older"));
}

#[test]
fn command_parsing_covers_actions_not_bound_to_keys() {
    let defaults = crate::action::ActionDefaults::default();
    let cases = [
        ("rate 1.5", "set-rate"),
        ("seek 12:30", "seek"),
        ("silence-goto 3", "silence-goto"),
        ("queue random", "queue-random"),
        ("delete-job /media/a.flac", "delete-job"),
    ];
    for (line, name) in cases {
        let command = super::command::parse(line, &defaults).expect(line);
        match command {
            super::command::UiCommand::Actions(actions) => {
                assert_eq!(actions[0].name(), name, "{line}")
            }
            other => panic!("{line} parsed as {other:?}"),
        }
    }
}

#[test]
fn the_browser_opens_directories_and_selects_a_file_without_a_mouse() {
    let mut app = playing_app();
    app.open_browser(Some(PathBuf::from("fixtures/media")));
    let browser = app.browser.as_ref().expect("browser");
    assert!(browser.error.is_none(), "{:?}", browser.error);
    assert!(browser
        .entries
        .iter()
        .any(|entry| entry.name == "tone-3s.flac"));
    app.browser_edge(true);
    let selected = app.browser_activate().expect("selected file");
    assert!(selected.ends_with("tone-6s.flac") || selected.ends_with("tone-3s.flac"));
    assert!(app.browser.is_none());
}

#[test]
fn every_mode_and_pane_has_a_snapshot() {
    let mut queue = panel_app();
    queue.focus(Pane::Queue);
    assert_snapshot("panels-queue-100x30.txt", &render(&queue, 100, 30));

    let mut recent = panel_app();
    recent.focus(Pane::Recent);
    recent.selection_bottom();
    assert_snapshot("panels-recent-100x30.txt", &render(&recent, 100, 30));

    let mut log = panel_app();
    for index in 0..20 {
        log.report(format!("log line {index:02}"));
    }
    log.focus(Pane::Log);
    log.scroll_log(3);
    assert_snapshot("panels-log-100x30.txt", &render(&log, 100, 30));

    let mut insert = playing_app();
    insert.view.mode = Mode::Insert;
    assert_snapshot("mode-insert-100x30.txt", &render(&insert, 100, 30));

    let mut visual = playing_app();
    visual.view.mode = Mode::Visual;
    assert_snapshot("mode-visual-100x30.txt", &render(&visual, 100, 30));

    let mut command = playing_app();
    command.press_key(Key::char(':'));
    for character in "queue a".chars() {
        command.edit_command(Key::char(character));
    }
    assert_snapshot("mode-command-100x30.txt", &render(&command, 100, 30));

    let mut search = playing_app();
    search.press_key(Key::char('/'));
    for character in "interview".chars() {
        search.edit_search(Key::char(character));
    }
    assert_snapshot("mode-search-100x30.txt", &render(&search, 100, 30));

    let mut help = playing_app();
    help.toggle_help();
    assert_snapshot("overlay-help-100x30.txt", &render(&help, 100, 30));

    let mut browser = playing_app();
    browser.open_browser(Some(PathBuf::from("fixtures/media")));
    assert_snapshot("overlay-browser-100x30.txt", &render(&browser, 100, 30));
}
