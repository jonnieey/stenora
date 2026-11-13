//! Command-mode parsing, completion and history.
//!
//! A command is either a screen command (`open`, `browse`, `focus`, …), a
//! queue subcommand, or any playback action the command line understands. The
//! last form keeps every action reachable even when it has no key binding.

use std::fs;
use std::path::{Path, PathBuf};

use crate::action::{parse_action, Action, ActionDefaults};
use crate::duration::parse_position;
use crate::style::StampKind;

use super::app::Pane;
use super::browser::expand_path;
use super::input::{token_range, TextInput};
use super::state::{GlobalTab, PaneId, UtilTab};

/// A screen command or one or more playback actions.
#[derive(Debug, Clone, PartialEq)]
pub enum UiCommand {
    /// Dispatch through the engine's action vocabulary.
    Actions(Vec<Action>),
    /// Open a file directly.
    Open(PathBuf),
    /// Open the file browser, optionally at a directory.
    Browse(Option<PathBuf>),
    /// Reload the recent list.
    Recent,
    /// Focus a panel.
    Focus(Pane),
    /// Switch the global tab.
    Global(GlobalTab),
    /// Cycle the global tabs.
    GlobalNext,
    GlobalPrevious,
    /// Select a Status sub-tab.
    Util(UtilTab),
    /// Show or hide a pane.
    PaneVisible(PaneId, Option<bool>),
    /// Collapse a pane.
    PaneCollapse(PaneId),
    /// Show every pane again.
    ShowAllPanes,
    /// Toggle the minimal view.
    Minimal,
    /// Enable, disable or toggle mouse capture.
    Mouse(Option<bool>),
    /// Show the help overlay.
    Help,
    /// Show or create timestamp styles (`:stamps [kind]`, `:stamps new`,
    /// `:stamps delete <id>`).
    Stamps {
        kind: Option<StampKind>,
        action: StampsAction,
    },
    /// Manage clients (`:clients`).
    Clients,
    /// Assign files to a client (`:client assign <id/name> <file>...`).
    ClientAssign {
        client: String,
        files: Vec<PathBuf>,
    },
    /// Unassign files (`:client unassign <file>...`).
    ClientUnassign {
        files: Vec<PathBuf>,
    },
    /// Leave the screen.
    Quit,
}

/// The sub-action of `:stamps`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StampsAction {
    /// Display the resolved style.
    Show,
    /// Clone and create a custom style.
    New,
    /// Delete a custom row by id.
    Delete(i64),
}

/// A completion candidate and its short description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub value: String,
    pub description: String,
}

/// Commands offered by completion, in display order.
pub const COMMANDS: &[(&str, &str)] = &[
    ("help", "show modes, keys and commands"),
    ("open", "open a media file"),
    ("browse", "keyboard file browser"),
    ("recent", "reload recent files"),
    ("tab", "switch transcription, files, settings or about"),
    ("tab-next", "next global tab"),
    ("tab-previous", "previous global tab"),
    ("focus", "focus status or recent"),
    ("util", "select status, queue, silences or log"),
    ("pane", "show, hide or collapse status or recent"),
    ("panes", "show all panes"),
    ("minimal", "toggle the minimal view"),
    ("queue", "add, list, remove or play the queue"),
    ("mouse", "enable, disable or toggle mouse capture"),
    ("stamps", "show timestamp format and create custom styles"),
    ("clients", "list, add, rename or delete clients"),
    ("client", "assign or unassign files to a client"),
    ("quit", "leave the screen"),
    ("play", "start or resume playback"),
    ("pause", "pause playback"),
    ("play-pause", "toggle playback"),
    ("stop", "stop and unload"),
    ("seek", "seek to seconds, time, or %, e.g. seek 12:30"),
    ("jump", "jump by seconds or %, e.g. jump -4"),
    ("back", "jump back"),
    ("forward", "jump forward"),
    ("rate", "set the playback rate"),
    ("faster", "increase the rate"),
    ("slower", "decrease the rate"),
    ("normal", "return to normal speed"),
    ("volume", "set or step volume"),
    ("volume-up", "raise volume"),
    ("volume-down", "lower volume"),
    ("mute", "toggle mute"),
    ("loop", "set, mark or clear loop points"),
    (
        "silence-detect",
        "detect silences [min seconds] [dB modifier]",
    ),
    ("silences", "list registered silences"),
    ("silence-prev", "jump to the previous silence"),
    ("silence-next", "jump to the next silence"),
    ("silence-goto", "jump to silence N"),
    ("silence-jump", "toggle automatic silence skipping"),
    ("silence-reduce", "write a reduced copy"),
    ("eq", "list, load, toggle or tune the equaliser"),
    ("queue-add", "add a file to the queue"),
    ("queue-list", "list the queue"),
    ("queue-remove", "remove a file from the queue"),
    ("queue-clear", "clear the queue"),
    ("queue-next", "open the next queued file"),
    ("queue-prev", "open the previous queued file"),
    ("queue-play", "play the queue in order"),
    ("queue-random", "play the queue at random"),
    ("delete-job", "delete a job record"),
    ("mark-finished", "mark the current job finished"),
];

const CLIENT_SUBCOMMANDS: &[(&str, &str)] = &[
    (
        "assign",
        "assign files to a client: assign <id/name> <file>...",
    ),
    ("unassign", "unassign files: unassign <file>..."),
];

const QUEUE_SUBCOMMANDS: &[(&str, &str)] = &[
    ("add", "add files to the queue"),
    ("list", "list the queue"),
    ("remove", "remove files from the queue"),
    ("clear", "clear the queue"),
    ("next", "open the next queued file"),
    ("prev", "open the previous queued file"),
    ("play", "play the queue in order"),
    ("random", "play the queue at random"),
];

const EQ_SUBCOMMANDS: &[(&str, &str)] = &[
    ("list", "list the available presets"),
    ("on", "enable the 15 bands"),
    ("off", "disable the 15 bands"),
    ("toggle", "flip the 15 bands"),
    ("preset", "load a preset by name"),
    ("gain", "set one band, e.g. eq gain 1 -16"),
    ("adjust", "add to one band, clamped to the range"),
    ("highpass", "toggle the high-pass filter"),
    ("lowpass", "toggle the low-pass filter"),
    ("notch", "toggle the notch filter"),
];

/// Parse one submitted command line.
pub fn parse(line: &str, defaults: &ActionDefaults) -> Result<UiCommand, String> {
    let words = split_words(line)?;
    let Some(verb) = words.first() else {
        return Err("empty command".to_string());
    };
    let verb = verb.to_ascii_lowercase();

    match verb.as_str() {
        "help" => no_args(&words, UiCommand::Help),
        "quit" | "exit" | "q" => no_args(&words, UiCommand::Quit),
        "recent" => no_args(&words, UiCommand::Recent),
        "open" | "edit" => {
            let path = path_argument(&words, "open needs a file path")?;
            Ok(UiCommand::Open(expand_path(&path)))
        }
        "browse" | "files" => {
            let path = if words.len() > 1 {
                Some(expand_path(&words[1..].join(" ")))
            } else {
                None
            };
            Ok(UiCommand::Browse(path))
        }
        "tab-next" => no_args(&words, UiCommand::GlobalNext),
        "tab-previous" => no_args(&words, UiCommand::GlobalPrevious),
        "tab" | "tabs" => {
            let target = words
                .get(1)
                .ok_or("tab needs transcription, files, settings or about")?;
            let tab = GlobalTab::parse(target).ok_or(format!(
                "unknown tab {target:?}; use transcription, files, settings or about"
            ))?;
            ok_exact(&words, 2, UiCommand::Global(tab))
        }
        "util" => {
            let target = words
                .get(1)
                .ok_or("util needs status, queue, silences or log")?;
            let util = UtilTab::parse(target).ok_or(format!(
                "unknown util {target:?}; use status, queue, silences or log"
            ))?;
            ok_exact(&words, 2, UiCommand::Util(util))
        }
        "pane" => {
            let target = words.get(1).ok_or("pane needs status or recent")?;
            let pane = PaneId::parse(target)
                .ok_or(format!("unknown pane {target:?}; use status or recent"))?;
            let action = match words.get(2).map(|v| v.to_ascii_lowercase()).as_deref() {
                None | Some("toggle") => UiCommand::PaneVisible(pane, None),
                Some("show") | Some("on") => UiCommand::PaneVisible(pane, Some(true)),
                Some("hide") | Some("off") => UiCommand::PaneVisible(pane, Some(false)),
                Some("collapse") => UiCommand::PaneCollapse(pane),
                Some(other) => {
                    return Err(format!(
                        "unknown pane action {other:?}; use show, hide or collapse"
                    ))
                }
            };
            ok_exact(&words, words.len().min(3), action)
        }
        "panes" => no_args(&words, UiCommand::ShowAllPanes),
        "minimal" => no_args(&words, UiCommand::Minimal),
        "focus" => {
            let target = words
                .get(1)
                .ok_or("focus needs status, queue, recent or log")?;
            match target.to_ascii_lowercase().as_str() {
                "queue" => ok_exact(&words, 2, UiCommand::Focus(Pane::Status)),
                "log" | "messages" => ok_exact(&words, 2, UiCommand::Focus(Pane::Status)),
                _ => {
                    let pane = PaneId::parse(target).ok_or(format!(
                        "unknown pane {target:?}; use status, queue, recent or log"
                    ))?;
                    ok_exact(&words, 2, UiCommand::Focus(pane))
                }
            }
        }
        "mouse" => {
            let mode = match words.get(1).map(|value| value.to_ascii_lowercase()) {
                None => None,
                Some(value) if value == "on" => Some(true),
                Some(value) if value == "off" => Some(false),
                Some(value) if value == "toggle" => None,
                Some(other) => {
                    return Err(format!(
                        "unknown mouse mode {other:?}; use on, off or toggle"
                    ))
                }
            };
            ok_exact(&words, 2, UiCommand::Mouse(mode))
        }
        "stamps" => parse_stamps(&words),
        "clients" if words.len() == 1 => no_args(&words, UiCommand::Clients),
        "clients" | "client" => parse_client(&words),
        "queue" => parse_queue(&words),
        "delete" => {
            let path = if words.len() > 1 {
                Some(expand_path(&words[1..].join(" ")))
            } else {
                None
            };
            Ok(UiCommand::Actions(vec![Action::DeleteJob { path }]))
        }
        _ => {
            if words.len() == 1 {
                if let Ok(position) = parse_position(&verb) {
                    return Ok(UiCommand::Actions(vec![Action::Seek { position }]));
                }
                if let Ok(percent) = crate::duration::parse_percent(&verb) {
                    if let crate::duration::Percent::Absolute(percent) = percent {
                        return Ok(UiCommand::Actions(vec![Action::SeekPercent { percent }]));
                    }
                }
            }
            parse_action(line, defaults)
                .map(|action| UiCommand::Actions(vec![action]))
                .map_err(|error| error.to_string())
        }
    }
}

fn parse_stamps_kind(word: &str) -> Result<StampKind, String> {
    StampKind::parse_word(word).ok_or_else(|| {
        format!(
            "unknown stamp kind {word:?}; use standard, unclear, unclearends, user1, user2 or user3"
        )
    })
}

fn parse_stamps(words: &[String]) -> Result<UiCommand, String> {
    if words.len() == 1 {
        return Ok(UiCommand::Stamps {
            kind: None,
            action: StampsAction::Show,
        });
    }
    let subcommand = words[1].to_ascii_lowercase();
    match subcommand.as_str() {
        "new" => {
            let kind = if words.len() > 2 {
                Some(parse_stamps_kind(&words[2])?)
            } else {
                None
            };
            if words.len() > 3 {
                return Err("stamps new takes at most one argument (the kind)".to_string());
            }
            Ok(UiCommand::Stamps {
                kind,
                action: StampsAction::New,
            })
        }
        "delete" => {
            let Some(id_word) = words.get(2) else {
                return Err("stamps delete needs a style id, e.g. :stamps delete 3".to_string());
            };
            let id = id_word
                .parse::<i64>()
                .map_err(|_| format!("stamps delete id must be a whole number, got {id_word:?}"))?;
            // Ids are only unique per Style_type, so an explicit kind is
            // supported: `:stamps delete 3 unclear`. Without one, the
            // TUI falls back to the open overlay's kind (or Standard).
            let kind = if words.len() > 3 {
                Some(parse_stamps_kind(&words[3])?)
            } else {
                None
            };
            if words.len() > 4 {
                return Err("stamps delete takes at most two arguments (id, kind)".to_string());
            }
            Ok(UiCommand::Stamps {
                kind,
                action: StampsAction::Delete(id),
            })
        }
        other => {
            // `:stamps <kind>` shows that kind.
            let kind = parse_stamps_kind(other)?;
            if words.len() > 2 {
                return Err("stamps takes at most one argument (the kind)".to_string());
            }
            Ok(UiCommand::Stamps {
                kind: Some(kind),
                action: StampsAction::Show,
            })
        }
    }
}

fn parse_client(words: &[String]) -> Result<UiCommand, String> {
    // `:client`/`?:clients` with no subcommand opens the `:clients` window.
    if words.len() == 1 {
        return Ok(UiCommand::Clients);
    }
    let subcommand = words[1].to_ascii_lowercase();
    match subcommand.as_str() {
        "assign" => {
            let Some(client) = words.get(2) else {
                return Err(
                    "client assign needs a client id or name and at least one file, e.g. :client assign 3 song.mp3"
                        .to_string(),
                );
            };
            if words.len() < 4 {
                return Err(
                    "client assign needs at least one file, e.g. :client assign 3 song.mp3"
                        .to_string(),
                );
            }
            Ok(UiCommand::ClientAssign {
                client: client.clone(),
                files: words[3..].iter().map(|path| expand_path(path)).collect(),
            })
        }
        "unassign" => {
            if words.len() < 3 {
                return Err(
                    "client unassign needs at least one file, e.g. :client unassign song.mp3"
                        .to_string(),
                );
            }
            Ok(UiCommand::ClientUnassign {
                files: words[2..].iter().map(|path| expand_path(path)).collect(),
            })
        }
        other => Err(format!(
            "unknown client subcommand {other:?}; use assign or unassign"
        )),
    }
}

fn parse_queue(words: &[String]) -> Result<UiCommand, String> {
    let subcommand = words
        .get(1)
        .ok_or("queue needs add, list, remove, clear, next, prev, play or random")?
        .to_ascii_lowercase();
    let arguments = &words[2..];
    let action = match subcommand.as_str() {
        "add" => Action::QueueAdd {
            paths: arguments.iter().map(|path| expand_path(path)).collect(),
        },
        "list" => {
            if !arguments.is_empty() {
                return Err("queue list takes no arguments".to_string());
            }
            Action::QueueList
        }
        "remove" => {
            if arguments.is_empty() {
                Action::QueueRemove { path: None }
            } else if arguments.len() == 1 {
                Action::QueueRemove {
                    path: Some(expand_path(&arguments[0])),
                }
            } else {
                return Ok(UiCommand::Actions(
                    arguments
                        .iter()
                        .map(|path| Action::QueueRemove {
                            path: Some(expand_path(path)),
                        })
                        .collect(),
                ));
            }
        }
        "clear" => {
            if !arguments.is_empty() {
                return Err("queue clear takes no arguments".to_string());
            }
            Action::QueueClear
        }
        "next" => Action::QueueNext,
        "prev" | "previous" => Action::QueuePrevious,
        "play" => Action::QueuePlay,
        "random" => Action::QueueRandom,
        other => {
            return Err(format!(
                "unknown queue subcommand {other:?}; use add, list, remove, clear, next, prev, play or random"
            ))
        }
    };
    Ok(UiCommand::Actions(vec![action]))
}

fn no_args(words: &[String], command: UiCommand) -> Result<UiCommand, String> {
    if words.len() == 1 {
        Ok(command)
    } else {
        Err(format!("{} takes no arguments", words[0]))
    }
}

fn ok_exact(words: &[String], expected: usize, command: UiCommand) -> Result<UiCommand, String> {
    if words.len() <= expected {
        Ok(command)
    } else {
        Err(format!(
            "{} takes at most {} argument",
            words[0],
            expected - 1
        ))
    }
}

fn path_argument(words: &[String], message: &str) -> Result<String, String> {
    if words.len() < 2 {
        return Err(message.to_string());
    }
    Ok(words[1..].join(" "))
}

/// Split a command line into words, honouring single and double quotes and
/// backslash escapes.
pub fn split_words(line: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut started = false;

    for character in line.chars() {
        if escaped {
            current.push(character);
            escaped = false;
            started = true;
            continue;
        }
        if character == '\\' && quote != Some('\'') {
            escaped = true;
            started = true;
            continue;
        }
        match quote {
            Some(open) if character == open => {
                quote = None;
                started = true;
            }
            Some(_) => current.push(character),
            None if character == '\'' || character == '"' => {
                quote = Some(character);
                started = true;
            }
            None if character.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            None => {
                current.push(character);
                started = true;
            }
        }
    }
    if escaped {
        current.push('\\');
    }
    if let Some(open) = quote {
        return Err(format!("unclosed {open} quote"));
    }
    if started {
        words.push(current);
    }
    Ok(words)
}

/// Completion candidates for the token at the cursor.
pub fn suggestions(line: &str, cursor: usize) -> Vec<Suggestion> {
    let (start, end) = token_range(line, cursor);
    let token = &line[start..end];
    let before = line[..start].trim_end();

    let words = split_words(before).unwrap_or_default();
    if words.is_empty() {
        return matching_commands(token);
    }

    match words[0].to_ascii_lowercase().as_str() {
        "queue" if words.len() == 1 => matching(token, QUEUE_SUBCOMMANDS),
        "client" | "clients" if words.len() == 1 => matching(token, CLIENT_SUBCOMMANDS),
        "eq" | "equaliser" | "equalizer" if words.len() == 1 => matching(token, EQ_SUBCOMMANDS),
        "queue" if words.len() == 2 && matches!(words[1].as_str(), "add" | "remove") => {
            path_suggestions(token)
        }
        "focus" if words.len() == 1 => matching(
            token,
            &[
                ("status", "status, queue, silences and log"),
                ("queue", "queue sub-tab"),
                ("log", "log sub-tab"),
                ("recent", "recent files"),
            ],
        ),
        "tab" if words.len() == 1 => matching(
            token,
            &[
                ("transcription", "transcription workspace"),
                ("files", "files"),
                ("settings", "settings"),
                ("about", "about"),
            ],
        ),
        "util" if words.len() == 1 => matching(
            token,
            &[
                ("status", "status summary"),
                ("queue", "job queue"),
                ("silences", "registered silences"),
                ("log", "message log"),
            ],
        ),
        "pane" if words.len() == 1 => matching(
            token,
            &[("status", "status pane"), ("recent", "recent pane")],
        ),
        "pane" if words.len() == 2 => matching(
            token,
            &[
                ("show", "make visible"),
                ("hide", "hide the pane"),
                ("toggle", "flip visibility"),
                ("collapse", "collapse the pane"),
            ],
        ),
        "mouse" if words.len() == 1 => matching(
            token,
            &[
                ("on", "capture mouse events"),
                ("off", "restore terminal text selection"),
                ("toggle", "flip mouse capture"),
            ],
        ),
        "stamps" if words.len() == 1 => matching(
            token,
            &[
                ("new", "clone the resolved style and create a custom format"),
                ("delete", "delete a custom style by id"),
                ("standard", "standard (Timestamp) timestamps"),
                ("unclear", "unclear timestamps"),
                ("unclearends", "unclear-ends timestamps"),
                ("user1", "user1 timestamps"),
                ("user2", "user2 timestamps"),
                ("user3", "user3 timestamps"),
                ("bookmark", "bookmark timestamps (Timestamp alias)"),
                ("comment", "comment timestamps (Timestamp alias)"),
                ("table", "table timestamps (Timestamp alias)"),
                ("on-screen-display", "OSD timestamps (Timestamp alias)"),
            ],
        ),
        "stamps" if words.len() == 2 && words[1] == "new" => matching(
            token,
            &[
                ("standard", "standard (Timestamp) timestamps"),
                ("unclear", "unclear timestamps"),
                ("unclearends", "unclear-ends timestamps"),
                ("user1", "user1 timestamps"),
                ("user2", "user2 timestamps"),
                ("user3", "user3 timestamps"),
            ],
        ),
        "open" | "edit" | "browse" | "files" | "delete" => path_suggestions(token),
        _ => Vec::new(),
    }
}

fn matching_commands(prefix: &str) -> Vec<Suggestion> {
    matching(prefix, COMMANDS)
}

fn matching(prefix: &str, table: &[(&str, &str)]) -> Vec<Suggestion> {
    let lower = prefix.to_ascii_lowercase();
    table
        .iter()
        .filter(|(value, _)| value.starts_with(&lower))
        .map(|(value, description)| Suggestion {
            value: (*value).to_string(),
            description: (*description).to_string(),
        })
        .collect()
}

fn path_suggestions(token: &str) -> Vec<Suggestion> {
    let expanded = expand_path(token);
    let (directory, prefix, display_prefix) = if token.is_empty() {
        (PathBuf::from("."), String::new(), String::new())
    } else if token.ends_with('/') {
        (expanded.clone(), String::new(), token.to_string())
    } else {
        let directory = expanded
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let prefix = expanded
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        let display_prefix = token
            .char_indices()
            .rev()
            .find(|(_, character)| *character == '/')
            .map(|(index, character)| token[..index + character.len_utf8()].to_string())
            .unwrap_or_default();
        (directory, prefix, display_prefix)
    };

    let Ok(read) = fs::read_dir(&directory) else {
        return Vec::new();
    };
    let mut entries: Vec<(String, bool)> = read
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            if !prefix.starts_with('.') && name.starts_with('.') {
                return None;
            }
            if !name
                .to_ascii_lowercase()
                .starts_with(&prefix.to_ascii_lowercase())
            {
                return None;
            }
            let is_dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
            Some((name, is_dir))
        })
        .collect();
    entries.sort_by(|left, right| {
        right
            .1
            .cmp(&left.1)
            .then_with(|| left.0.to_lowercase().cmp(&right.0.to_lowercase()))
    });

    entries
        .into_iter()
        .take(20)
        .map(|(name, is_dir)| {
            let mut value = format!("{display_prefix}{name}");
            if is_dir {
                value.push('/');
            }
            Suggestion {
                value: quote_if_needed(&value),
                description: if is_dir { "directory" } else { "file" }.to_string(),
            }
        })
        .collect()
}

fn quote_if_needed(value: &str) -> String {
    if value.contains(' ') || value.contains('\t') {
        format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        value.to_string()
    }
}

/// Apply the selected completion to the input.
///
/// No trailing space is inserted, so pressing Tab again cycles through the
/// remaining candidates for the same token.
pub fn apply(input: &mut TextInput, value: &str) {
    let (start, end) = token_range(input.text(), input.cursor());
    let mut replacement = input.text().to_string();
    replacement.replace_range(start..end, value);
    input.set_text(&replacement);
    input.set_cursor(start + value.len());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defaults() -> ActionDefaults {
        ActionDefaults::default()
    }

    #[test]
    fn playback_actions_and_numeric_seeks_parse() {
        assert_eq!(
            parse("jump -4", &defaults()).expect("jump"),
            UiCommand::Actions(vec![Action::Jump {
                by: crate::time::Secs::new(-4.0)
            }])
        );
        assert_eq!(
            parse("1:02", &defaults()).expect("seek"),
            UiCommand::Actions(vec![Action::Seek {
                position: crate::time::Millis::new(62_000.0)
            }])
        );
        assert_eq!(
            parse("50%", &defaults()).expect("bare percent"),
            UiCommand::Actions(vec![Action::SeekPercent { percent: 50.0 }])
        );
        assert_eq!(
            parse("seek +25%", &defaults()).expect("seek percent"),
            UiCommand::Actions(vec![Action::JumpPercent { percent: 25.0 }])
        );
        assert_eq!(
            parse("jump 25%", &defaults()).expect("jump percent"),
            UiCommand::Actions(vec![Action::JumpPercent { percent: 25.0 }])
        );
    }

    #[test]
    fn screen_and_queue_commands_parse() {
        assert_eq!(parse("help", &defaults()), Ok(UiCommand::Help));
        assert_eq!(
            parse("focus log", &defaults()),
            Ok(UiCommand::Focus(Pane::Status))
        );
        assert_eq!(
            parse("tab files", &defaults()),
            Ok(UiCommand::Global(GlobalTab::Files))
        );
        assert_eq!(
            parse("mouse off", &defaults()),
            Ok(UiCommand::Mouse(Some(false)))
        );
        assert_eq!(
            parse("queue add one.flac two.flac", &defaults()),
            Ok(UiCommand::Actions(vec![Action::QueueAdd {
                paths: vec![PathBuf::from("one.flac"), PathBuf::from("two.flac")]
            }]))
        );
        assert_eq!(
            parse("queue next", &defaults()),
            Ok(UiCommand::Actions(vec![Action::QueueNext]))
        );
    }

    #[test]
    fn quoted_paths_are_one_argument() {
        assert_eq!(
            split_words("open \"a file.flac\"").expect("split"),
            ["open", "a file.flac"]
        );
        assert_eq!(
            parse("open 'dir/a file.flac'", &defaults()).expect("open"),
            UiCommand::Open(PathBuf::from("dir/a file.flac"))
        );
        assert!(split_words("open 'unclosed").is_err());
    }

    #[test]
    fn unknown_commands_report_a_useful_error() {
        let error = parse("wobble", &defaults()).expect_err("unknown");
        assert!(error.contains("wobble"), "{error}");
    }

    #[test]
    fn suggestions_complete_commands_subcommands_and_arguments() {
        let commands = suggestions("he", 2);
        assert_eq!(commands[0].value, "help");

        let queue = suggestions("queue a", 7);
        assert_eq!(queue[0].value, "add");

        let focus = suggestions("focus ", 6);
        assert!(focus.iter().any(|suggestion| suggestion.value == "queue"));

        let eq = suggestions("eq g", 4);
        assert_eq!(eq[0].value, "gain");

        let actions = COMMANDS.iter().map(|(verb, _)| *verb).collect::<Vec<_>>();
        for verb in ["seek", "rate", "queue-play", "silence-goto"] {
            assert!(actions.contains(&verb), "{verb}");
        }
    }
}
