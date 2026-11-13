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

use super::app::{App, Pane, UiAction};
use super::state::{GlobalTab, UtilTab};
use super::theme::Theme;
use super::ui;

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
    let mut app = app.clone();
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| ui::draw(frame, &mut app))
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
    assert!(screen.contains("2.6%"), "{screen}");
    assert!(screen.contains("Last action"), "{screen}");
    assert_snapshot("playing-80x24.txt", &screen);
}

#[test]
fn the_eq_preset_chip_is_visible_at_narrow_widths() {
    // Regression: the EQ chip sat last in the deck's drop-if-it-does-not-fit
    // control chain, so it disappeared at ordinary (80-column) widths.
    for (width, height) in [(80, 24), (100, 30), (160, 48)] {
        let mut app = playing_app();
        app.view.eq_preset = "Telephone".to_string();
        let screen = render(&app, width, height);
        assert!(
            screen.contains("EQ: Telephone"),
            "EQ chip must show at {width}x{height}\n{screen}"
        );
        // Exactly one chip: it must not be duplicated on the control row.
        assert_eq!(
            screen.matches("EQ: Telephone").count(),
            1,
            "EQ chip shown once at {width}x{height}\n{screen}"
        );
    }
}

#[test]
fn paused_screen_renders_at_80x24() {
    let app = paused_app();
    let screen = render(&app, 80, 24);
    assert!(screen.contains("01:33.250"), "{screen}");
    assert_snapshot("paused-80x24.txt", &screen);
}

#[test]
fn stopped_screen_renders_at_80x24() {
    let app = stopped_app();
    let screen = render(&app, 80, 24);
    assert!(screen.contains("00:00.000"), "{screen}");
    assert_snapshot("stopped-80x24.txt", &screen);
}

#[test]
fn no_file_screen_renders_at_80x24() {
    let app = base_app();
    let screen = render(&app, 80, 24);
    assert!(screen.contains("No file loaded"), "{screen}");
    assert!(screen.contains("--:--.---"), "{screen}");
    assert_snapshot("no-file-80x24.txt", &screen);
}

#[test]
fn screen_reflows_at_a_large_terminal_size() {
    let app = playing_app();
    let screen = render(&app, 160, 48);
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

    assert!(screen.contains("jump"), "{screen}");
    assert!(screen.contains("seek15"), "{screen}");
    assert!(screen.contains("silence jumping: on"), "{screen}");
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
    assert!(screen.contains("INSERT"), "{screen}");
    assert!(screen.contains("Esc"), "{screen}");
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
    assert!(screen.contains("T"), "{screen}");
    assert!(!screen.contains("unclearends"), "{screen}");
}

#[test]
fn a_numeric_count_is_shown_before_the_motion() {
    // 1-4 are the lexi-tui global tabs, so counts start at 5-9.
    let mut app = playing_app();
    assert_eq!(app.press_key(Key::char('5')), KeyResult::Pending);
    assert_eq!(app.which_key_hint().as_deref(), Some("5   type a motion"));

    let outcome = app.press_key(Key::char('L'));
    assert!(matches!(
        outcome,
        KeyResult::Resolved {
            action: KeyAction::Playback(_),
            count: 5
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
    assert!(screen.contains("not listening"), "{screen}");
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
        .draw(|frame| ui::draw(frame, &mut app))
        .expect("initial frame");

    terminal.backend_mut().resize(160, 48);
    terminal.autoresize().expect("resize");
    terminal
        .draw(|frame| ui::draw(frame, &mut app))
        .expect("resized frame");

    let screen = buffer_text(terminal.backend().buffer(), 160, 48);
    assert_eq!(screen.lines().count(), 48);
    assert!(screen.contains("very-long-very-long-"), "{screen}");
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

#[test]
fn the_default_theme_is_the_tokyo_night_reference_palette() {
    use super::theme::{BG, BORDER, FG, PURPLE};
    use ratatui::style::Color;

    let theme = Theme::default();
    assert_eq!(theme.accent, PURPLE);
    assert_eq!(theme.purple, Color::Rgb(187, 154, 247));
    assert_eq!(theme.panel, BORDER);
    assert_eq!(theme.border, Color::Rgb(59, 66, 97));
    assert_eq!(theme.bg, BG);
    assert_eq!(theme.fg, FG);
    assert_ne!(theme.accent, Color::Yellow);
    assert_ne!(theme.panel, Color::Rgb(218, 165, 32));

    // The shipped tui.toml defaults resolve to the same palette.
    let from_config = Theme::from(&crate::config::ColourConfig {
        accent: "#bb9af7".to_string(),
        panel: "#3b4261".to_string(),
        text_on_light: "#1a1b26".to_string(),
        text_on_dark: "#c0caf5".to_string(),
    });
    assert_eq!(from_config.accent, Color::Rgb(187, 154, 247));
    assert_eq!(from_config.panel, Color::Rgb(59, 66, 97));
    assert_eq!(from_config.text_on_dark, Color::Rgb(192, 202, 245));
    assert_eq!(from_config.text_on_light, Color::Rgb(26, 27, 38));
}

// ---------------------------------------------------------------------------
// Panels, browser, command line, help and mouse
// ---------------------------------------------------------------------------

fn panel_app() -> App {
    let mut app = playing_app();
    app.apply_event(&Event::Queue {
        state: QueueState {
            entries: vec![
                QueueEntry {
                    filename: PathBuf::from("/media/first-interview.flac"),
                    status: Some(JobStatus::Finished),
                    client_id: 0,
                },
                QueueEntry {
                    filename: PathBuf::from("/media/second-interview.flac"),
                    status: Some(JobStatus::InProgress),
                    client_id: 0,
                },
                QueueEntry {
                    filename: PathBuf::from("/media/third-interview.flac"),
                    status: None,
                    client_id: 0,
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
    app.focus_util(UtilTab::Queue);
    assert_eq!(app.panels.focus, Pane::Status);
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
fn nav_moves_the_cursor_in_every_context() {
    // lexi-tui nav(): global tab first, then pane, then sub-tab.
    let mut app = panel_app();
    // Default focus is Status: j moves the focused pane's cursor.
    assert_eq!(app.panels.focus, Pane::Status);
    app.focus(Pane::Recent);
    app.nav(1);
    assert_eq!(app.panels.recent_selected, 1);
    app.nav_edge(true);
    assert_eq!(app.panels.recent_selected, app.panels.recent.len() - 1);
    app.nav_edge(false);
    assert_eq!(app.panels.recent_selected, 0);

    // Files / Settings lists move independently of the panes.
    app.set_global(GlobalTab::Files);
    app.nav(1);
    assert_eq!(app.files_selected, 1);
    app.set_global(GlobalTab::Settings);
    app.nav(1);
    assert_eq!(app.settings_selected, 1);
    app.set_global(GlobalTab::About);
    app.nav(1); // no-op, must not panic or move pane selections
    assert_eq!(app.panels.recent_selected, 0);

    // Queue / log move via the Status sub-tabs; j in the log goes down
    // toward the newest line.
    app.set_global(GlobalTab::Transcription);
    app.focus_util(UtilTab::Queue);
    app.nav(1);
    assert_eq!(app.panels.queue_selected, 2);
    app.focus_util(UtilTab::Log);
    app.nav(-1);
    assert_eq!(app.panels.log_offset, 1);
    app.nav(1);
    assert_eq!(app.panels.log_offset, 0);

    // h/l cycles sub-tabs inside Transcription, global tabs outside it.
    app.focus_util(UtilTab::Status);
    app.sub_tab(true);
    assert_eq!(app.util, UtilTab::Queue);
    app.set_global(GlobalTab::Files);
    app.sub_tab(true);
    assert_eq!(app.global, GlobalTab::Settings);
}

#[test]
fn the_log_scrolls_independently_of_the_list_panes() {
    let mut app = panel_app();
    for index in 0..30 {
        app.report(format!("message {index:02}"));
    }
    let before = app.panels.queue_selected;
    app.focus_util(UtilTab::Log);
    app.focus(Pane::Status);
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
    app.focus_util(UtilTab::Queue);
    let mut hit_app = app.clone();
    {
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|frame| ui::draw(frame, &mut hit_app))
            .expect("render frame");
    }
    let hit = hit_app
        .hits
        .iter()
        .find(|hit| hit.action == UiAction::QueueItem(2))
        .cloned()
        .expect("queue row hit");
    let pane_rect = hit_app.pane_rects[Pane::Status.index()];
    super::click_list(&mut app, pane_rect, hit.rect.y, true);
    assert_eq!(app.panels.focus, Pane::Status);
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
    assert!(app.help.as_ref().expect("help").scroll > 0);
    app.help_edge(false);
    assert_eq!(app.help.as_ref().expect("help").scroll, 0);
}

#[test]
fn help_search_filters_and_highlights() {
    let mut app = playing_app();
    app.toggle_help();
    let unfiltered = ui::help_line_count(&app);
    assert!(unfiltered > 40);

    app.open_help_search();
    assert!(app.help_searching());
    for c in "timestamp".chars() {
        app.edit_help_search(Key::char(c));
    }
    assert_eq!(app.help_search_query(), "timestamp");
    let filtered = ui::help_line_count(&app);
    assert!(filtered < unfiltered, "filter should shrink help");
    assert!(filtered > 0);

    let screen = render(&app, 100, 40);
    assert!(
        screen.contains("timestamp"),
        "search bar shows query\n{screen}"
    );
    assert!(
        screen.contains("match"),
        "search bar shows match count\n{screen}"
    );
    // A matching line survives; an unrelated section heading does not.
    assert!(screen.contains("Timestamp") || screen.contains("timestamp"));
    assert!(
        !screen.contains("FILE BROWSER"),
        "unrelated heading filtered\n{screen}"
    );
}

#[test]
fn help_search_enter_applies_and_esc_clears_then_closes() {
    let mut app = playing_app();
    app.toggle_help();
    // '/' opens, Ctrl+F also opens.
    super::handle_help_key(&mut app, Key::char('/'));
    assert!(app.help_searching());
    for c in "mouse".chars() {
        app.edit_help_search(Key::char(c));
    }
    // Enter applies: input closes, filter stays.
    super::handle_help_key(&mut app, Key::plain(KeyKind::Enter));
    assert!(!app.help_searching());
    assert_eq!(app.help_search_query(), "mouse");
    let screen = render(&app, 100, 40);
    assert!(
        screen.contains("mouse capture"),
        "filtered line visible\n{screen}"
    );
    // Esc clears the filter first, help stays open.
    super::handle_help_key(&mut app, Key::plain(KeyKind::Esc));
    assert!(app.help.is_some());
    assert_eq!(app.help_search_query(), "");
    // Next Esc closes help.
    super::handle_help_key(&mut app, Key::plain(KeyKind::Esc));
    assert!(app.help.is_none());

    // Ctrl+F opens from a fresh help overlay.
    app.toggle_help();
    super::handle_help_key(
        &mut app,
        Key {
            kind: KeyKind::Char('f'),
            ctrl: true,
            alt: false,
            shift: false,
        },
    );
    assert!(app.help_searching());
    // Esc while editing cancels and clears, help stays open.
    for c in "seek".chars() {
        app.edit_help_search(Key::char(c));
    }
    super::handle_help_key(&mut app, Key::plain(KeyKind::Esc));
    assert!(app.help.is_some());
    assert!(!app.help_searching());
    assert_eq!(app.help_search_query(), "");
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
fn palette_enter_accepts_the_remaining_suggestion() {
    let mut app = playing_app();
    app.press_key(Key::char(':'));
    for character in "uti".chars() {
        app.edit_command(Key::char(character));
    }
    // First Enter selects the only suggestion instead of submitting the
    // prefix and logging `unknown command "uti"`.
    assert_eq!(app.palette_enter(), None);
    assert_eq!(app.command_text(), "util");
    // Second Enter submits the exact token.
    assert_eq!(app.palette_enter(), Some("util".to_string()));
}

#[test]
fn palette_normal_mode_scrolls_and_esc_closes() {
    use crate::engine::Engine;
    use crate::player::FakePlayer;

    let mut engine = Engine::new(FakePlayer::new(), 100);
    let mut app = playing_app();
    app.press_key(Key::char(':'));
    for character in "s".chars() {
        app.edit_command(Key::char(character));
    }
    assert!(!app.palette_normal);
    // Esc: insert -> palette normal. j/k scroll, i returns to insert.
    super::handle_command_key(&mut engine, &mut app, Key::plain(KeyKind::Esc)).expect("esc");
    assert!(app.palette_normal);
    assert_eq!(app.view.mode, Mode::Command);
    super::handle_command_key(&mut engine, &mut app, Key::char('j')).expect("j");
    assert_eq!(app.completion_index, Some(1));
    super::handle_command_key(&mut engine, &mut app, Key::char('k')).expect("k");
    assert_eq!(app.completion_index, Some(0));
    super::handle_command_key(&mut engine, &mut app, Key::char('i')).expect("i");
    assert!(!app.palette_normal);
    // Esc twice from insert: first to normal, second closes.
    super::handle_command_key(&mut engine, &mut app, Key::plain(KeyKind::Esc)).expect("esc");
    assert!(app.palette_normal);
    super::handle_command_key(&mut engine, &mut app, Key::plain(KeyKind::Esc)).expect("esc");
    assert_eq!(app.view.mode, Mode::Normal);
    assert!(!app.palette_normal);
}

#[test]
fn the_palette_aligns_all_descriptions_in_one_column() {
    let mut app = playing_app();
    app.press_key(Key::char(':'));
    for character in "si".chars() {
        app.edit_command(Key::char(character));
    }
    let screen = render(&app, 100, 40);
    // Descriptions must not truncate in the box and must share one column.
    assert!(
        screen.contains("detect silences [min seconds] [dB modifier]"),
        "{screen}"
    );
    let desc_columns: Vec<usize> = screen
        .lines()
        .filter_map(|line| match line.find("detect silences") {
            Some(_) => line.find("detect silences"),
            None => line.find("jump to"),
        })
        .collect();
    assert!(
        desc_columns.len() >= 2 && desc_columns.iter().all(|column| *column == desc_columns[0]),
        "descriptions must share a column, got {desc_columns:?}\n{screen}"
    );
}

#[test]
fn the_browser_starts_in_the_start_dir_without_a_file() {
    let mut app = playing_app();
    app.view.file = None;
    app.set_start_dir(Some(PathBuf::from("fixtures/media")));
    app.open_browser(None);
    let browser = app.browser.as_ref().expect("browser");
    assert_eq!(browser.directory, PathBuf::from("fixtures/media"));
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
fn dummy_waveform_is_replaced_by_real_peaks_in_place() {
    use crate::engine::Event;

    let mut app = playing_app();
    let screen_before = render(&app, 100, 24);
    assert!(
        screen_before.contains("█") || screen_before.contains("▁"),
        "{screen_before}"
    );

    // Real peaks: a single loud bucket at the start, silence elsewhere.
    let mut peaks = vec![0u8; crate::peaks::BUCKET_COUNT];
    peaks[0] = 255;
    app.apply_event(&Event::Peaks {
        path: "/media/interview.flac".to_string(),
        peaks: peaks.clone(),
    });
    assert_eq!(app.view.peaks, Some(peaks));
    assert_eq!(
        app.view.peaks_file.as_deref(),
        Some("/media/interview.flac")
    );

    // Stale peaks for another file must not be drawn.
    app.apply_event(&Event::Peaks {
        path: "/media/other.flac".to_string(),
        peaks: vec![255u8; crate::peaks::BUCKET_COUNT],
    });
    assert_eq!(
        app.view.peaks_file.as_deref(),
        Some("/media/interview.flac")
    );
}

#[test]
fn peaks_arriving_while_waveform_is_off_show_immediately_when_toggled_on() {
    use crate::engine::Event;

    let mut app = playing_app();
    app.show_wave = false;
    let peaks = vec![255u8; crate::peaks::BUCKET_COUNT];
    app.apply_event(&Event::Peaks {
        path: "/media/interview.flac".to_string(),
        peaks,
    });
    // Toggle on after ready: real peaks are already stored.
    assert!(app.view.peaks.is_some());
    app.toggle_setting(
        app.settings()
            .iter()
            .position(|setting| setting.label == "Deck waveform")
            .expect("waveform setting"),
    );
    assert!(app.show_wave);
    assert!(app.view.peaks.is_some());
    // A new file clears peaks so stale peaks are never drawn.
    app.apply_event(&Event::File {
        path: "/media/other.flac".to_string(),
    });
    assert!(app.view.peaks.is_none());
    assert!(app.view.peaks_file.is_none());
}

#[test]
fn a_rejected_file_is_reported_and_notified_instead_of_exiting() {
    use crate::engine::Engine;
    use crate::notify::tests::FakeNotifier;
    use crate::player::FakePlayer;
    use std::sync::Arc;

    let mut app = base_app();
    let notifier = Arc::new(FakeNotifier::default());
    app.notifier = Arc::clone(&notifier) as Arc<dyn crate::notify::Notifier>;
    let mut player = FakePlayer::new();
    player.fail_next("mpv rejected loadfile");
    let mut engine = Engine::new(player, 100);

    let outcome = super::open_file(&mut engine, &mut app, PathBuf::from("/media/notes.txt"));
    assert!(
        outcome.is_ok(),
        "a bad file must not close the app: {outcome:?}"
    );
    assert!(!app.quit);
    assert!(app.view.file.is_none());
    assert!(app
        .view
        .messages
        .iter()
        .any(|message| message.contains("mpv rejected loadfile")));
    assert_eq!(
        notifier.calls.lock().expect("lock").len(),
        1,
        "a desktop notification should be attempted"
    );
}

#[test]
fn an_unavailable_notifier_is_logged_and_the_session_continues() {
    use crate::engine::Engine;
    use crate::notify::tests::FakeNotifier;
    use crate::player::FakePlayer;
    use std::sync::Arc;

    let mut app = base_app();
    let notifier = Arc::new(FakeNotifier {
        fail: true,
        ..FakeNotifier::default()
    });
    app.notifier = Arc::clone(&notifier) as Arc<dyn crate::notify::Notifier>;
    let mut player = FakePlayer::new();
    player.fail_next("mpv rejected loadfile");
    let mut engine = Engine::new(player, 100);

    let outcome = super::open_file(&mut engine, &mut app, PathBuf::from("/media/notes.txt"));
    assert!(outcome.is_ok());
    assert!(app
        .view
        .messages
        .iter()
        .any(|message| message.contains("desktop notification unavailable")));
    assert!(app
        .view
        .messages
        .iter()
        .any(|message| message.contains("mpv rejected loadfile")));
}

#[test]
fn command_parsing_covers_actions_not_bound_to_keys() {
    let defaults = crate::action::ActionDefaults::default();
    let cases = [
        ("rate 1.5", "set-rate"),
        ("seek 12:30", "seek"),
        ("seek 50%", "seek"),
        ("seek +25%", "jump"),
        ("jump 25%", "jump"),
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
fn global_tabs_cycle_through_the_reference_layout() {
    let mut app = playing_app();
    app.set_global(GlobalTab::Files);
    assert_eq!(app.global, GlobalTab::Files);
    let screen = render(&app, 100, 30);
    assert!(screen.contains("Files"), "{screen}");
    assert!(screen.contains("interview.flac"), "{screen}");

    app.cycle_global(true);
    assert_eq!(app.global, GlobalTab::Settings);
    let screen = render(&app, 100, 30);
    assert!(screen.contains("Settings"), "{screen}");

    app.toggle_pane_visible(Pane::Status);
    assert!(!app.pane(Pane::Status).visible);
    app.show_all_panes();
    assert!(app.pane(Pane::Status).visible);
}

#[test]
fn every_mode_and_pane_has_a_snapshot() {
    let mut queue = panel_app();
    queue.focus_util(UtilTab::Queue);
    assert_snapshot("panels-queue-100x30.txt", &render(&queue, 100, 30));

    let mut recent = panel_app();
    recent.focus(Pane::Recent);
    recent.selection_bottom();
    assert_snapshot("panels-recent-100x30.txt", &render(&recent, 100, 30));

    let mut log = panel_app();
    for index in 0..20 {
        log.report(format!("log line {index:02}"));
    }
    log.focus_util(UtilTab::Log);
    log.scroll_log(3);
    assert_snapshot("panels-log-100x30.txt", &render(&log, 100, 30));

    let mut files = panel_app();
    files.set_global(GlobalTab::Files);
    assert_snapshot("tab-files-100x30.txt", &render(&files, 100, 30));

    let mut settings = panel_app();
    settings.set_global(GlobalTab::Settings);
    assert_snapshot("tab-settings-100x30.txt", &render(&settings, 100, 30));

    let mut about = panel_app();
    about.set_global(GlobalTab::About);
    assert_snapshot("tab-about-100x30.txt", &render(&about, 100, 30));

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

#[test]
fn silence_detection_progress_and_summary_are_shown_in_the_log() {
    let mut app = playing_app();
    let silence = crate::domain::Silence::new(7_338_000.0, 7_341_000.0, 7_333.469);
    app.apply_events(&[
        Event::SilenceDetectStarted {
            path: "/media/interview.flac".to_string(),
        },
        Event::SilenceDetected {
            path: "/media/interview.flac".to_string(),
            silence,
        },
        Event::SilenceDetectionFinished {
            path: "/media/interview.flac".to_string(),
            silences: vec![silence],
        },
    ]);
    let messages = &app.view.messages;
    assert!(
        messages.iter().any(|message| message.contains(
            "silence_start: - 02:02:17 - silence_end: - 02:02:22 - silence_duration: - 7.333469"
        )),
        "{messages:?}"
    );
    assert!(messages.iter().any(|message| message == "-- Finished! --"));
    assert!(messages
        .iter()
        .any(|message| message.contains("Total silence in seconds = 7.333469")));
    assert!(messages
        .iter()
        .any(|message| message.contains("adjusted forward by 1 second")));
    // The finished set populates the silences table.
    assert_eq!(app.panels.silences.len(), 1);
    assert_eq!(app.panels.silences[0].start_ms, 7_338_000.0);
}

#[test]
fn silence_jump_indicator_shows_off_then_on_and_stays_in_sync() {
    let mut app = playing_app();
    assert!(!app.view.silence_jump);
    let screen = render(&app, 100, 30);
    assert!(screen.contains("Silence: Off"), "{screen}");
    assert!(!screen.contains("Silence: On"), "{screen}");

    app.apply_event(&Event::SilenceJump { enabled: true });
    assert!(app.view.silence_jump);
    assert_eq!(app.silence_jump_label(), "Silence: On");
    let screen = render(&app, 100, 30);
    assert!(screen.contains("Silence: On"), "{screen}");

    // Engine cleared the flag (file change / stop) -> indicator drops back.
    app.apply_event(&Event::SilenceJump { enabled: false });
    assert!(!app.view.silence_jump);
    let screen = render(&app, 100, 30);
    assert!(screen.contains("Silence: Off"), "{screen}");
}

/// An engine opened on `/media/interview.flac` with one registered silence,
/// plus a TUI app that has applied its open and detection events.
fn engine_with_one_silence() -> (crate::engine::Engine<crate::player::FakePlayer>, App) {
    use crate::action::Action;
    use crate::engine::{Command, Engine};
    use crate::player::FakePlayer;

    struct SeqRunner {
        outputs: std::collections::VecDeque<crate::silence::ProcessOutput>,
    }
    impl crate::silence::ProcessRunner for SeqRunner {
        fn run(
            &mut self,
            _request: &crate::silence::ProcessRequest,
        ) -> Result<crate::silence::ProcessOutput, crate::silence::ProcessError> {
            Ok(self
                .outputs
                .pop_front()
                .unwrap_or(crate::silence::ProcessOutput {
                    status: Some(0),
                    stdout: String::new(),
                    stderr: String::new(),
                }))
        }
    }

    let mut engine = Engine::new(FakePlayer::new(), 100);
    engine.set_process_runner(SeqRunner {
        outputs: [
            crate::silence::ProcessOutput {
                status: Some(0),
                stdout: String::new(),
                stderr: "mean_volume: -20.2 dB\n".to_string(),
            },
            crate::silence::ProcessOutput {
                status: Some(0),
                stdout: String::new(),
                stderr: "silence_start: 3.0\nsilence_end: 12.0 | silence_duration: 9.0\n"
                    .to_string(),
            },
        ]
        .into(),
    });
    let mut app = base_app();
    let events = engine
        .handle(Command::Open(PathBuf::from("/media/interview.flac")))
        .expect("open");
    app.apply_events(&events);
    engine
        .handle(Command::Action(Action::DetectSilences {
            min_seconds: None,
            db_modifier: None,
        }))
        .expect("detect");
    for _ in 0..200 {
        let batch = engine.handle(Command::Poll).expect("poll");
        app.apply_events(&batch);
        if batch
            .iter()
            .any(|event| matches!(event, Event::SilenceDetectionFinished { .. }))
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(app.panels.silences.len(), 1, "detection seeded the table");
    (engine, app)
}

#[test]
fn silence_jump_indicator_syncs_with_the_command_toggle() {
    let (mut engine, mut app) = engine_with_one_silence();
    assert!(!app.view.silence_jump);

    // The existing command drives the same engine flag the indicator shows.
    super::execute_command(&mut engine, &mut app, "silence-jump on").expect("on");
    assert!(
        app.view.silence_jump,
        "silence-jump on turns the indicator on"
    );
    let screen = render(&app, 100, 30);
    assert!(screen.contains("Silence: On"), "{screen}");
    assert_snapshot("silence-on-command-100x30.txt", &screen);

    super::execute_command(&mut engine, &mut app, "silence-jump off").expect("off");
    assert!(!app.view.silence_jump, "silence-jump off turns it back off");
    let screen = render(&app, 100, 30);
    assert!(screen.contains("Silence: Off"), "{screen}");
}

#[test]
fn silence_jump_indicator_turns_off_on_file_change_and_stop() {
    let mut app = playing_app();
    app.apply_event(&Event::SilenceJump { enabled: true });
    assert!(app.view.silence_jump);

    // The engine clears the flag on stop and on opening a new file and
    // emits `SilenceJump { enabled: false }`; the indicator follows.
    app.apply_event(&Event::SilenceJump { enabled: false });
    assert!(!app.view.silence_jump, "stop clears the indicator");

    app.apply_event(&Event::SilenceJump { enabled: true });
    app.apply_event(&Event::File {
        path: "/media/other.flac".to_string(),
    });
    assert!(!app.view.silence_jump, "file change clears the indicator");
    let screen = render(&app, 100, 30);
    assert!(screen.contains("Silence: Off"), "{screen}");
}

#[test]
fn silence_jump_indicator_is_clickable_and_toggles_the_engine() {
    let (mut engine, mut app) = engine_with_one_silence();
    assert!(!app.view.silence_jump);

    let mut hit_app = app.clone();
    {
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|frame| ui::draw(frame, &mut hit_app))
            .expect("render frame");
    }
    let hit = hit_app
        .hits
        .iter()
        .find(|hit| hit.action == UiAction::ToggleSilenceJump)
        .cloned()
        .expect("silence jump indicator hit");
    super::handle_hit(&mut engine, &mut app, hit, hit.rect.x).expect("toggle");
    assert!(app.view.silence_jump, "clicking the indicator toggles on");
    assert_snapshot("silence-on-100x30.txt", &render(&app, 100, 30));
}

#[test]
fn silences_table_renders_the_reference_columns_and_rows() {
    let mut app = playing_app();
    app.apply_event(&Event::Silences {
        silences: vec![
            crate::domain::Silence::new(3_626_000.0, 3_632_000.0, 8_222.0),
            crate::domain::Silence::new(7_338_000.0, 7_341_000.0, 7_333.469),
        ],
    });
    app.focus_util(UtilTab::Silences);
    let screen = render(&app, 100, 30);
    assert!(
        screen.contains("silence start | silence end | Duration"),
        "{screen}"
    );
    assert!(screen.contains("01:00:26"), "{screen}");
    assert!(screen.contains("01:00:32"), "{screen}");
    assert!(screen.contains("8.222"), "{screen}");
    assert!(screen.contains("02:02:18"), "{screen}");
    assert!(screen.contains("02:02:21"), "{screen}");
    // The top line sums the Duration column (8.222 + 7.333) as `HH:MM:SS`.
    assert!(
        screen.contains("Total silence duration: 00:00:15"),
        "{screen}"
    );
    // Keyboard navigation moves like the queue pane.
    assert_eq!(app.panels.silences_selected, 0);
    app.nav(1);
    assert_eq!(app.panels.silences_selected, 1);
    app.nav_edge(false);
    assert_eq!(app.panels.silences_selected, 0);
    app.nav_edge(true);
    assert_eq!(app.panels.silences_selected, 1);
    assert_snapshot("silences-table-100x30.txt", &render(&app, 100, 30));
}

#[test]
fn silences_table_shows_a_clear_empty_state() {
    let mut app = playing_app();
    app.focus_util(UtilTab::Silences);
    let screen = render(&app, 100, 30);
    assert!(
        screen.contains("silence start | silence end | Duration"),
        "{screen}"
    );
    assert!(screen.contains("No silences"), "{screen}");
    assert!(
        screen.contains("Total silence duration: 00:00:00"),
        "{screen}"
    );
    assert_snapshot("silences-empty-100x30.txt", &render(&app, 100, 30));
}

fn stamped_app() -> App {
    use crate::engine::StyleView;
    use crate::style::{StampKind, StyleResolution};
    use crate::timestamp::StampStyle;

    let mut app = playing_app();
    let style = StampStyle {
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
        format: 1,
        hmformat: 1,
        precision: 1,
    };
    let resolution: StyleResolution = StyleResolution {
        style,
        style_type: crate::style::StyleType::Timestamp,
        style_id: Some(2),
        resolved_from: crate::style::ResolvedFrom::Override,
        fallbacks: vec![],
    };
    app.style_views.insert(
        StampKind::Standard,
        StyleView {
            kind: StampKind::Standard,
            resolution,
            position_ms: app.view.position_ms,
            clients: vec![],
            client: None,
        },
    );
    app
}

#[test]
fn the_stamps_overlay_shows_the_resolved_format() {
    let mut app = stamped_app();
    app.open_stamps(crate::style::StampKind::Standard);
    let screen = render(&app, 100, 40);
    assert!(screen.contains("Stamps · Timestamp"), "{screen}");
    assert!(screen.contains("Text colour"), "{screen}");
    assert!(screen.contains("H:M format"), "{screen}");
    assert!(screen.contains("(00:00:00)"), "{screen}");
    assert!(screen.contains("[ e.g. Arial ]"), "{screen}");
    assert!(screen.contains("[ e.g. #FFFFFF ▾ ]"), "{screen}");
    assert!(screen.contains("[ 1 ▾ ]"), "{screen}");
    assert!(
        screen.contains("space cycles ▾ fields · u/a on Save fields"),
        "{screen}"
    );
    assert!(screen.contains("Preview:"), "{screen}");
    assert_snapshot("stamps-seeded-100x40.txt", &screen);

    // The generated default renders the same grouped form, cloned from the
    // resolved style, even without a cached row.
    let mut app = playing_app();
    app.open_stamps(crate::style::StampKind::Unclear);
    let screen = render(&app, 100, 40);
    assert!(screen.contains("Prefix"), "{screen}");
    assert!(screen.contains("[Unclear"), "{screen}");

    let mut app = playing_app();
    let resolution = crate::style::generated_default(crate::style::StyleType::Unclear, vec![]);
    app.style_views.insert(
        crate::style::StampKind::Unclear,
        crate::engine::StyleView {
            kind: crate::style::StampKind::Unclear,
            resolution,
            position_ms: app.view.position_ms,
            clients: vec![],
            client: None,
        },
    );
    app.open_stamps(crate::style::StampKind::Unclear);
    let screen = render(&app, 100, 40);
    assert!(screen.contains("Stamps · Unclear"), "{screen}");
    assert!(screen.contains("[Unclear"), "{screen}");
    assert!(screen.contains("[ e.g. #FFFFFF ▾ ]"), "{screen}");
    assert_snapshot("stamps-generated-default-100x40.txt", &screen);
}

#[test]
fn space_cycles_colours_through_the_normalized_key() {
    use crate::engine::Engine;
    use crate::player::FakePlayer;

    // The terminal normalizes space to KeyKind::Space (keymap::Key::from_event),
    // so the form must cycle on that kind, not Char(' ').
    let mut engine = Engine::new(FakePlayer::new(), 100);
    let mut app = stamped_app();
    app.open_stamps(crate::style::StampKind::Standard);
    {
        let form = app.stamp_form.as_mut().expect("form");
        form.focus = 8; // Text colour
        form.values[8] = String::new();
    }
    super::handle_stamp_form_key(
        &mut engine,
        &mut app,
        crate::keymap::Key::plain(KeyKind::Space),
    )
    .expect("space");
    assert_eq!(
        app.stamp_form.as_ref().expect("form").values[8],
        "#FFFFFF",
        "space must land on the first preset"
    );
    super::handle_stamp_form_key(
        &mut engine,
        &mut app,
        crate::keymap::Key::plain(KeyKind::Space),
    )
    .expect("space");
    assert_eq!(
        app.stamp_form.as_ref().expect("form").values[8],
        "#000000",
        "second space cycles to the next preset"
    );

    // Typing a space inside a text field (editing) inserts a space, too,
    // because the normalized key is KeyKind::Space there as well.
    {
        let form = app.stamp_form.as_mut().expect("form");
        form.focus = 6; // Font
        form.values[6] = String::new();
        form.begin_edit();
    }
    super::handle_stamp_form_key(
        &mut engine,
        &mut app,
        crate::keymap::Key::plain(KeyKind::Space),
    )
    .expect("space in edit");
    assert_eq!(
        app.stamp_form.as_ref().expect("form").edit_buffer,
        " ",
        "space while editing must insert a space"
    );
}

#[test]
fn the_stamp_form_names_invalid_fields_and_saves_valid_ones() {
    let mut app = stamped_app();
    app.open_stamps(crate::style::StampKind::Standard);
    assert!(app.stamp_form.is_some(), "open_stamps builds the form");
    let mut form = app.stamp_form.clone().expect("form");
    form.values[2] = "::".to_string();
    let error = form.validate().expect_err("delimiter must be 1 char");
    assert!(error.contains("Stamp_delimiter"), "{error}");
    form.error = Some(error);
    app.stamp_form = Some(form);
    let screen = render(&app, 100, 40);
    assert!(
        screen.contains("error: Delimiter must be exactly 1 character"),
        "{screen}"
    );
    assert!(!screen.contains("Stamp_delimiter"), "{screen}");
    assert!(screen.contains("●"), "dirty dot on edit\n{screen}");

    let form = app.stamp_form.clone().expect("form");
    let view = app.style_views[&crate::style::StampKind::Standard].clone();
    let cloned = crate::style::stamp_style_fields(&view.resolution.style);
    assert_eq!(form.values[10], cloned[10].1);
    assert_eq!(form.values[10], "1");
}

#[test]
fn stamps_commands_complete_and_help_covers_them() {
    use super::command::{suggestions, COMMANDS};
    let verbs: Vec<&str> = COMMANDS.iter().map(|(verb, _)| *verb).collect();
    assert!(verbs.contains(&"stamps"), "{verbs:?}");

    let first = suggestions("stam", 4);
    assert_eq!(first[0].value, "stamps");
    let subs = suggestions("stamps ", 7);
    assert!(subs.iter().any(|s| s.value == "new"), "{subs:?}");
    assert!(subs.iter().any(|s| s.value == "delete"), "{subs:?}");

    assert_eq!(
        super::command::parse("stamps unclear", &crate::action::ActionDefaults::default())
            .map(|c| matches!(c, super::command::UiCommand::Stamps { .. })),
        Ok(true)
    );
    assert!(
        super::command::parse("stamps delete 0", &crate::action::ActionDefaults::default()).is_ok()
    );

    let app = base_app();
    let help = super::ui::help_line_count(&app);
    assert!(help > 40, "help grew with stamps section, {help}");
}

#[test]
fn stamps_keys_do_not_collide_with_the_t_and_u_timestamp_prefixes() {
    use crate::style::StampKind;
    let kinds = [
        StampKind::Standard,
        StampKind::Unclear,
        StampKind::Unclearends,
        StampKind::User1,
        StampKind::User2,
        StampKind::User3,
    ];
    assert!(kinds.iter().all(
        |kind| kind.style_type() != crate::style::StyleType::Timestamp
            || *kind == crate::style::StampKind::Standard
    ));
    // ':' opens the command palette; stamps is command-only (no new global
    // bindings), so the t/u/T prefixes keep resolving as timestamp actions.
    let app = base_app();
    for sequence in ["t", "u", "T e"] {
        assert!(
            app.keymap.bindings().any(|(_, seq, action)| {
                seq.to_string() == sequence && action.label().contains("timestamp")
            }),
            "prefix {sequence} must remain a timestamp action"
        );
    }
}

fn client_app() -> App {
    let mut app = playing_app();
    app.clients = vec![
        crate::style::ClientOption {
            client_id: 1,
            name: "Example Client Ltd".to_string(),
        },
        crate::style::ClientOption {
            client_id: 2,
            name: "Acme Audio".to_string(),
        },
    ];
    app
}

#[test]
fn the_clients_window_shows_the_list_and_add_form_on_one_surface() {
    let mut app = client_app();
    app.open_clients();
    let screen = render(&app, 100, 40);
    assert!(screen.contains("Clients"), "{screen}");
    assert!(
        screen.contains("j/k move · i edit · Enter save · Esc close"),
        "{screen}"
    );
    assert!(screen.contains("#1  Example Client Ltd"), "{screen}");
    assert!(screen.contains("#2  Acme Audio"), "{screen}");
    assert!(screen.contains("NAME"), "{screen}");
    assert!(screen.contains("[ e.g. Example Client Ltd ]"), "{screen}");
    assert!(
        screen.contains("d delete selected · r rename · Enter add"),
        "{screen}"
    );
    assert_snapshot("clients-populated-100x40.txt", &screen);

    // Empty state still shows the whole form.
    let mut empty = playing_app();
    empty.open_clients();
    let screen = render(&empty, 100, 40);
    assert!(screen.contains("No clients yet"), "{screen}");
    assert!(screen.contains("[ e.g. Example Client Ltd ]"), "{screen}");
    assert_snapshot("clients-empty-100x40.txt", &screen);

    // Errors name the field, on the same surface.
    let mut error = client_app();
    error.open_clients();
    if let Some(form) = error.client_form.as_mut() {
        form.error = Some("client name \"Acme Audio\" already exists (#{})".replace("{}", "2"));
    }
    let screen = render(&error, 100, 40);
    assert!(screen.contains("error: client name"), "{screen}");
    assert_snapshot("clients-error-100x40.txt", &screen);

    // Delete confirmation replaces the footer inline (no modal).
    let mut confirm = client_app();
    confirm.open_clients();
    if let Some(form) = confirm.client_form.as_mut() {
        form.request_delete();
    }
    let screen = render(&confirm, 100, 40);
    assert!(
        screen.contains("delete #1 Example Client Ltd? y/Enter confirm · Esc cancel"),
        "{screen}"
    );
    assert_snapshot("clients-confirm-100x40.txt", &screen);
}

#[test]
fn the_clients_command_parses_and_completes() {
    use super::command::{suggestions, COMMANDS};
    let verbs: Vec<&str> = COMMANDS.iter().map(|(verb, _)| *verb).collect();
    assert!(verbs.contains(&"clients"), "{verbs:?}");

    let first = suggestions("clie", 4);
    assert_eq!(first[0].value, "clients");

    assert_eq!(
        super::command::parse("clients", &crate::action::ActionDefaults::default())
            .map(|c| matches!(c, super::command::UiCommand::Clients)),
        Ok(true)
    );
}

#[test]
fn the_clients_window_adds_renames_and_deletes_via_the_engine() {
    use crate::engine::{Command, Engine};
    use crate::player::FakePlayer;
    use crate::store::SqliteJobStore;
    use crate::style::StyleAdminStore;

    let directory = tempfile::TempDir::new().expect("temp dir");
    let path = directory.path().join("stenora.db");
    let mut style_store = SqliteJobStore::open(&path).expect("style store");
    let id = style_store.add_client("Acme").expect("seed client");
    let mut engine = Engine::new(FakePlayer::new(), 100);
    engine.set_style_store(Box::new(style_store));

    let mut app = playing_app();
    let events = engine.handle(Command::Clients).expect("clients");
    app.apply_events(&events);
    assert_eq!(app.clients.len(), 1);
    app.open_clients();

    // Enter adds and stays on the window with the new row selected.
    {
        let form = app.client_form.as_mut().expect("form");
        form.name = "Example Client Ltd".to_string();
        form.editing = true;
        form.rename_target = None;
    }
    super::handle_client_form_key(&mut engine, &mut app, Key::plain(KeyKind::Enter))
        .expect("enter add");
    assert_eq!(app.clients.len(), 2, "new client must appear in the list");
    assert_eq!(app.client_form.as_ref().expect("form").selected, 1);
    assert!(app.client_form.is_some(), "the window stays open after add");
    let screen = render(&app, 100, 40);
    assert!(screen.contains("Example Client Ltd"), "{screen}");

    // r renames the selected row.
    super::handle_client_form_key(&mut engine, &mut app, Key::char('r')).expect("r");
    assert_eq!(
        app.client_form.as_ref().expect("form").rename_target,
        Some(2)
    );
    super::handle_client_form_key(&mut engine, &mut app, Key::plain(KeyKind::Esc))
        .expect("esc cancel rename");
    assert!(!app.client_form.as_ref().expect("form").editing);

    // d alone only arms the inline confirmation: nothing is deleted yet.
    super::handle_client_form_key(&mut engine, &mut app, Key::char('d')).expect("d");
    assert!(
        app.client_form
            .as_ref()
            .expect("form")
            .confirm_delete
            .is_some(),
        "d must arm the inline confirmation"
    );
    assert_eq!(app.clients.len(), 2, "d alone must not delete");
    // Any other key leaves the confirmation pending and deletes nothing.
    super::handle_client_form_key(&mut engine, &mut app, Key::char('x')).expect("x");
    assert_eq!(app.clients.len(), 2);
    // Esc cancels without deleting.
    super::handle_client_form_key(&mut engine, &mut app, Key::plain(KeyKind::Esc))
        .expect("esc cancels delete");
    assert!(app
        .client_form
        .as_ref()
        .expect("form")
        .confirm_delete
        .is_none());
    assert_eq!(app.clients.len(), 2, "cancelled delete must not delete");

    // y confirms and only then detaches+deletes.
    super::handle_client_form_key(&mut engine, &mut app, Key::char('d')).expect("d again");
    super::handle_client_form_key(&mut engine, &mut app, Key::char('y')).expect("y");
    assert_eq!(app.clients.len(), 1, "confirm must delete exactly one");
    assert_eq!(app.clients[0].client_id, id);
    assert!(app.client_form.is_some(), "delete never detaches the list");

    // Esc closes the window.
    super::handle_client_form_key(&mut engine, &mut app, Key::plain(KeyKind::Esc))
        .expect("esc closes");
    assert!(app.client_form.is_none());
}

#[test]
fn the_s_key_toggles_silence_jump_from_the_keyboard() {
    let mut app = playing_app();
    let outcome = app.press_key(Key::char('S'));
    assert_eq!(
        outcome,
        KeyResult::Resolved {
            action: KeyAction::Playback(crate::action::Action::ToggleSilenceJump),
            count: 1,
        }
    );
}

#[test]
fn assigned_rows_show_the_client_chip_and_unassigned_show_nothing() {
    use crate::engine::Event;
    use crate::style::ClientOption;

    let mut app = panel_app();
    app.clients = vec![ClientOption {
        client_id: 3,
        name: "Acme".to_string(),
    }];
    // Mark the second queue entry and the first recent entry assigned.
    app.panels.queue[1].client_id = 3;
    app.panels.recent[0].client_id = 3;

    app.focus_util(UtilTab::Queue);
    let screen = render(&app, 100, 30);
    assert!(screen.contains("#3 Acme"), "queue chip missing\n{screen}");
    assert_snapshot("panels-queue-assigned-100x30.txt", &screen);
    // Unassigned queue rows show no chip and no placeholder dash.
    assert!(
        !screen.contains("—"),
        "unassigned must show nothing\n{screen}"
    );

    app.focus(Pane::Recent);
    let screen = render(&app, 100, 30);
    assert!(screen.contains("#3 Acme"), "recent chip missing\n{screen}");

    // Files tab carries the same chips.
    app.set_global(GlobalTab::Files);
    let screen = render(&app, 100, 30);
    assert!(screen.contains("#3 Acme"), "files chip missing\n{screen}");
    assert_snapshot("tab-files-assigned-100x30.txt", &screen);

    // ClientAssigned updates the inline copies immediately.
    app.apply_event(&Event::ClientAssigned {
        client_id: 3,
        name: "Acme".to_string(),
        path: "/media/third-interview.flac".to_string(),
    });
    assert_eq!(app.panels.queue[2].client_id, 3);
}

#[test]
fn stamps_title_carries_the_current_client_and_plain_when_unassigned() {
    use crate::engine::{Event, StyleView};
    use crate::style::{ClientOption, StampKind, StyleResolution, StyleType};

    let mut app = stamped_app();
    app.open_stamps(StampKind::Standard);
    let screen = render(&app, 100, 40);
    assert!(screen.contains("Stamps · Timestamp"), "{screen}");
    assert!(
        !screen.contains("#3 Acme"),
        "unassigned title must be plain\n{screen}"
    );

    // The engine reports the current job's client on the Styles view.
    let resolution: StyleResolution = StyleResolution {
        style: app.style_views[&StampKind::Standard]
            .resolution
            .style
            .clone(),
        style_type: StyleType::Timestamp,
        style_id: Some(2),
        resolved_from: crate::style::ResolvedFrom::Override,
        fallbacks: vec![],
    };
    app.apply_event(&Event::Styles {
        view: StyleView {
            kind: StampKind::Standard,
            resolution,
            position_ms: app.view.position_ms,
            clients: vec![ClientOption {
                client_id: 3,
                name: "Acme".to_string(),
            }],
            client: Some(ClientOption {
                client_id: 3,
                name: "Acme".to_string(),
            }),
        },
    });
    assert_eq!(app.current_client.as_ref().map(|c| c.client_id), Some(3));
    let screen = render(&app, 100, 40);
    assert!(
        screen.contains("Stamps · Timestamp · #3 Acme"),
        "assigned title must carry the client\n{screen}"
    );
    assert_snapshot("stamps-seeded-assigned-100x40.txt", &screen);
}

#[test]
fn client_assign_palette_and_c_key_cycle_assign_and_unassign() {
    use crate::action::ActionDefaults;
    use crate::engine::{Command, Engine};
    use crate::player::FakePlayer;
    use crate::store::SqliteJobStore;

    // Palette parsing.
    let parsed = super::command::parse(
        "client assign 3 /media/song.mp3",
        &ActionDefaults::default(),
    )
    .expect("assign parse");
    assert!(matches!(
        parsed,
        super::command::UiCommand::ClientAssign { ref client, ref files }
            if client == "3" && files.len() == 1
    ));
    let parsed = super::command::parse(
        "client assign \"Acme Audio\" /media/song.mp3 /media/other.mp3",
        &ActionDefaults::default(),
    )
    .expect("quoted assign parse");
    assert!(matches!(
        parsed,
        super::command::UiCommand::ClientAssign { ref client, ref files }
            if client == "Acme Audio" && files.len() == 2
    ));
    let parsed = super::command::parse(
        "client unassign /media/song.mp3",
        &ActionDefaults::default(),
    )
    .expect("unassign parse");
    assert!(matches!(
        parsed,
        super::command::UiCommand::ClientUnassign { ref files } if files.len() == 1
    ));

    // `C` is bound to assign-client and the help documents it.
    let app = base_app();
    assert!(app
        .keymap
        .bindings()
        .any(|(_, seq, action)| { seq.to_string() == "C" && action.label() == "assign-client" }));
    let screen = {
        let mut help = playing_app();
        help.toggle_help();
        render(&help, 100, 100)
    };
    assert!(
        screen.contains(":client assign"),
        "help must document palette\n{screen}"
    );
    assert!(screen.contains("C"), "help must document the key\n{screen}");

    // Cycle behaviour against a real store.
    let directory = tempfile::TempDir::new().expect("temp dir");
    let path = directory.path().join("stenora.db");
    let store = SqliteJobStore::open(&path).expect("store");
    let mut engine = Engine::with_jobs(
        FakePlayer::new(),
        100,
        store,
        crate::clock::SystemClock::new(),
        crate::engine::EngineSettings::default(),
    );
    // The engine's style/admin store is a second read-write connection to
    // the same file, so the engine sees its own client writes via WAL.
    engine.set_style_store(Box::new(SqliteJobStore::open(&path).expect("style store")));
    engine
        .handle(Command::AddClient {
            name: "One".to_string(),
        })
        .expect("add one");
    engine
        .handle(Command::AddClient {
            name: "Two".to_string(),
        })
        .expect("add two");

    // Seed the engine queue with the same three files the panel shows, so
    // refresh_lists (which replaces the panel from the engine) keeps them.
    for queued in [
        "/media/first-interview.flac",
        "/media/second-interview.flac",
        "/media/third-interview.flac",
    ] {
        engine
            .handle(Command::Action(crate::action::Action::QueueAdd {
                paths: vec![PathBuf::from(queued)],
            }))
            .expect("queue add");
    }

    let mut app = panel_app();
    let clients = engine.handle(Command::Clients).expect("clients");
    app.apply_events(&clients);
    assert_eq!(app.clients.len(), 2);
    app.focus_util(UtilTab::Queue);
    // Select the third (unassigned) entry.
    app.panels.queue_selected = 2;

    super::assign_selected_client(&mut engine, &mut app).expect("first C");
    // The engine auto-creates the job row; refresh pulls the chip back.
    super::refresh_lists(&mut engine, &mut app, true).expect("refresh");
    assert_eq!(app.panels.queue[2].client_id, 1);

    super::assign_selected_client(&mut engine, &mut app).expect("second C cycles");
    super::refresh_lists(&mut engine, &mut app, true).expect("refresh");
    assert_eq!(app.panels.queue[2].client_id, 2);

    super::assign_selected_client(&mut engine, &mut app).expect("third C unassigns");
    super::refresh_lists(&mut engine, &mut app, true).expect("refresh");
    assert_eq!(app.panels.queue[2].client_id, 0);
}

#[test]
fn reopening_via_recent_restores_the_recorded_client() {
    use crate::engine::{Command, Engine, EngineSettings};
    use crate::player::FakePlayer;
    use crate::store::SqliteJobStore;
    use crate::time::Millis;

    let directory = tempfile::TempDir::new().expect("temp dir");
    let path = directory.path().join("stenora.db");
    let store = SqliteJobStore::open(&path).expect("store");
    let mut engine = Engine::with_jobs(
        FakePlayer::new(),
        100,
        store,
        crate::clock::SystemClock::new(),
        EngineSettings {
            recent_max: 50,
            ..EngineSettings::default()
        },
    );
    engine.set_style_store(Box::new(SqliteJobStore::open(&path).expect("style store")));
    engine
        .handle(Command::AddClient {
            name: "Acme".to_string(),
        })
        .expect("add client");
    let file = PathBuf::from("/media/tone.flac");
    engine
        .handle(Command::AssignClient {
            client: "Acme".to_string(),
            files: vec![file.clone()],
        })
        .expect("assign");
    engine.handle(Command::Open(file.clone())).expect("open");
    engine
        .handle(Command::Action(crate::action::Action::Seek {
            position: Millis::new(65_000.0),
        }))
        .expect("seek");
    engine.handle(Command::Close).expect("close");

    // Reopen via Recent: the resumed job must carry the recorded client so
    // :stamps resolves through it.
    let recents = engine.handle(Command::Recent).expect("recent");
    let entry = match &recents[0] {
        crate::engine::Event::Recent { entries } => entries
            .iter()
            .find(|entry| entry.filename == file)
            .cloned()
            .expect("recent entry"),
        other => panic!("expected Recent: {other:?}"),
    };
    assert_eq!(entry.client_id, 1, "recent must carry the play-time client");

    let mut reopened = Engine::with_jobs(
        FakePlayer::new(),
        100,
        SqliteJobStore::open(&path).expect("reopen store"),
        crate::clock::SystemClock::new(),
        EngineSettings {
            recent_max: 50,
            ..EngineSettings::default()
        },
    );
    reopened.set_style_store(Box::new(SqliteJobStore::open(&path).expect("style store")));
    let mut app = base_app();
    app.apply_event(&crate::engine::Event::Recent {
        entries: vec![entry.clone()],
    });
    app.apply_events(&reopened.handle(Command::Clients).expect("clients"));
    app.focus(crate::tui::app::Pane::Recent);
    app.panels.recent_selected = 0;
    super::activate_pane(&mut reopened, &mut app).expect("activate recent");

    assert_eq!(
        reopened
            .current_job_settings()
            .map(|settings| settings.client_id),
        Some(1),
        "resume must set the job's client from the recent row"
    );
    // A fresh Styles view (what :stamps shows) must resolve with the client.
    app.open_stamps(crate::style::StampKind::Standard);
    super::open_file(&mut reopened, &mut app, file.clone()).expect("reopen noop");
    let styles = reopened
        .handle(Command::Styles {
            kind: crate::style::StampKind::Standard,
        })
        .expect("styles");
    let crate::engine::Event::Styles { view } = &styles[0] else {
        panic!("expected Styles: {styles:?}");
    };
    assert_eq!(view.client.as_ref().map(|client| client.client_id), Some(1));
    app.apply_event(&styles[0].clone());
    assert_eq!(
        app.current_client.as_ref().map(|client| client.client_id),
        Some(1)
    );
}
