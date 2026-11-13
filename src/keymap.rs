//! Configurable, modal key sequences.
//!
//! A keymap is a set of [`KeySequence`]s per [`Mode`]. Each complete sequence
//! resolves to one [`KeyAction`]: playback actions reuse the engine's single
//! [`Action`] vocabulary, while mode switches, quitting and timestamp requests
//! are screen-level actions.
//!
//! The built-in vim and classic presets live here; `[keys]` in `keybind.toml`
//! overrides individual bindings. Invalid entries and conflicting sequences
//! are reported with the offending sequence instead of stopping the session.
//! Numeric counts are handled by [`KeySession`], which buffers a prefix and
//! reports the valid continuations for the which-key bar.

use std::collections::BTreeMap;
use std::fmt;

use crossterm::event::{KeyCode as TerminalKeyCode, KeyEvent, KeyModifiers};

use crate::action::{parse_action, Action, ActionDefaults};
use crate::config::KeybindPreset;
use crate::style::StampKind;
use crate::tui::{GlobalTab, PaneId};

/// The input mode whose bindings apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Mode {
    Normal,
    Insert,
    Visual,
    Command,
    Search,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Insert => "insert",
            Self::Visual => "visual",
            Self::Command => "command",
            Self::Search => "search",
        }
    }

    /// The upper-case label shown in the status area.
    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "NORMAL",
            Self::Insert => "INSERT",
            Self::Visual => "VISUAL",
            Self::Command => "COMMAND",
            Self::Search => "SEARCH",
        }
    }

    /// The key shown in the footer when the mode has no pending sequence.
    pub fn hint(self) -> &'static str {
        match self {
            Self::Normal => {
                "space play/pause   H/L seek   tab pane   j/k move   h/l sub-tab   enter open   : command   ? help   i insert   q quit"
            }
            Self::Insert => "esc normal   ctrl+c quit",
            Self::Visual => "esc normal   ctrl+c quit",
            Self::Command => "esc normal   ctrl+c quit",
            Self::Search => "esc normal   ctrl+c quit",
        }
    }
}

impl fmt::Display for Mode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The key itself, independent of modifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum KeyKind {
    Char(char),
    Space,
    Esc,
    Enter,
    Tab,
    Backspace,
    Delete,
    Insert,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Function(u8),
}

/// One key press, including its modifiers.
///
/// Capitalisation encodes shift for character keys: `H` is stored as
/// `Char('H')` with no shift flag, which is also what crossterm reports for
/// Shift+H. Non-character keys keep an explicit shift modifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Key {
    pub kind: KeyKind,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl Key {
    pub const fn plain(kind: KeyKind) -> Self {
        Self {
            kind,
            ctrl: false,
            alt: false,
            shift: false,
        }
    }

    pub fn char(character: char) -> Self {
        Self::plain(KeyKind::Char(character))
    }

    /// Parse one token: `h`, `H`, `space`, `ctrl+c`, `<c-p>`, `f5`.
    pub fn parse_token(token: &str) -> Result<Self, KeyParseError> {
        let token = token.trim();
        if token.is_empty() {
            return Err(KeyParseError::new(token, "the key name is empty"));
        }
        if token.starts_with('<') && token.ends_with('>') && token.len() > 2 {
            return parse_angle(&token[1..token.len() - 1]);
        }
        parse_word(token)
    }

    /// Convert a crossterm event into the canonical form used by bindings.
    pub fn from_event(event: KeyEvent) -> Option<Self> {
        let ctrl = event.modifiers.contains(KeyModifiers::CONTROL);
        let alt = event.modifiers.contains(KeyModifiers::ALT);
        let back_tab = matches!(event.code, TerminalKeyCode::BackTab);
        let shift = event.modifiers.contains(KeyModifiers::SHIFT) || back_tab;

        let kind = match event.code {
            TerminalKeyCode::Char(' ') => KeyKind::Space,
            TerminalKeyCode::Char('\t') => KeyKind::Tab,
            TerminalKeyCode::Char('\r') | TerminalKeyCode::Char('\n') => KeyKind::Enter,
            TerminalKeyCode::Char('\u{7f}') | TerminalKeyCode::Char('\u{8}') => KeyKind::Backspace,
            TerminalKeyCode::Char(character) => KeyKind::Char(canonical_char(character, shift)),
            TerminalKeyCode::Esc => KeyKind::Esc,
            TerminalKeyCode::Enter => KeyKind::Enter,
            TerminalKeyCode::Tab => KeyKind::Tab,
            // Terminals report Shift+Tab as BackTab. Keep the shift flag so
            // `shift+tab` resolves to the previous-pane binding.
            TerminalKeyCode::BackTab => KeyKind::Tab,
            TerminalKeyCode::Backspace => KeyKind::Backspace,
            TerminalKeyCode::Delete => KeyKind::Delete,
            TerminalKeyCode::Insert => KeyKind::Insert,
            TerminalKeyCode::Up => KeyKind::Up,
            TerminalKeyCode::Down => KeyKind::Down,
            TerminalKeyCode::Left => KeyKind::Left,
            TerminalKeyCode::Right => KeyKind::Right,
            TerminalKeyCode::Home => KeyKind::Home,
            TerminalKeyCode::End => KeyKind::End,
            TerminalKeyCode::PageUp => KeyKind::PageUp,
            TerminalKeyCode::PageDown => KeyKind::PageDown,
            TerminalKeyCode::F(number) => KeyKind::Function(number),
            _ => return None,
        };

        // Character keys already carry their case, so a `Char` never keeps the
        // shift flag; special keys do.
        let shift = shift && !matches!(kind, KeyKind::Char(_) | KeyKind::Space);
        Some(Self {
            kind,
            ctrl,
            alt,
            shift,
        })
    }

    pub fn digit(self) -> Option<u32> {
        match self.kind {
            KeyKind::Char(character) if !self.ctrl && !self.alt && character.is_ascii_digit() => {
                character.to_digit(10)
            }
            _ => None,
        }
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.ctrl {
            f.write_str("ctrl+")?;
        }
        if self.alt {
            f.write_str("alt+")?;
        }
        if self.shift {
            f.write_str("shift+")?;
        }
        match self.kind {
            KeyKind::Char(character) => f.write_str(&character.to_string()),
            KeyKind::Space => f.write_str("space"),
            KeyKind::Esc => f.write_str("esc"),
            KeyKind::Enter => f.write_str("enter"),
            KeyKind::Tab => f.write_str("tab"),
            KeyKind::Backspace => f.write_str("backspace"),
            KeyKind::Delete => f.write_str("delete"),
            KeyKind::Insert => f.write_str("insert"),
            KeyKind::Up => f.write_str("up"),
            KeyKind::Down => f.write_str("down"),
            KeyKind::Left => f.write_str("left"),
            KeyKind::Right => f.write_str("right"),
            KeyKind::Home => f.write_str("home"),
            KeyKind::End => f.write_str("end"),
            KeyKind::PageUp => f.write_str("pageup"),
            KeyKind::PageDown => f.write_str("pagedown"),
            KeyKind::Function(number) => write!(f, "f{number}"),
        }
    }
}

fn canonical_char(character: char, shift: bool) -> char {
    if shift && character.is_ascii_lowercase() {
        character.to_ascii_uppercase()
    } else {
        character
    }
}

fn parse_word(token: &str) -> Result<Key, KeyParseError> {
    let mut rest = token;
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;

    loop {
        let lower = rest.to_ascii_lowercase();
        if lower.starts_with("ctrl+") {
            ctrl = true;
            rest = &rest[5..];
        } else if lower.starts_with("control+") {
            ctrl = true;
            rest = &rest[8..];
        } else if lower.starts_with("alt+") {
            alt = true;
            rest = &rest[4..];
        } else if lower.starts_with("shift+") {
            shift = true;
            rest = &rest[6..];
        } else if lower.starts_with("shft+") {
            shift = true;
            rest = &rest[5..];
        } else {
            break;
        }
    }

    if rest.is_empty() {
        return Err(KeyParseError::new(
            token,
            format!("missing key after a modifier in {token:?}"),
        ));
    }

    Ok(assemble_key(parse_kind(rest)?, ctrl, alt, shift))
}

fn parse_angle(inner: &str) -> Result<Key, KeyParseError> {
    let mut rest = inner;
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;

    while rest.len() > 2 && rest.as_bytes()[1] == b'-' {
        match rest.as_bytes()[0].to_ascii_lowercase() {
            b'c' => {
                ctrl = true;
                rest = &rest[2..];
            }
            b'a' => {
                alt = true;
                rest = &rest[2..];
            }
            b's' => {
                shift = true;
                rest = &rest[2..];
            }
            _ => break,
        }
    }

    Ok(assemble_key(parse_kind(rest)?, ctrl, alt, shift))
}

/// Canonicalise a parsed key. Character capitalisation carries shift, so a
/// shifted letter becomes the upper-case character; shifted non-letters keep
/// the explicit modifier so they cannot collide with the unshifted key.
fn assemble_key(kind: KeyKind, ctrl: bool, alt: bool, shift: bool) -> Key {
    let (kind, shift) = if shift {
        match kind {
            KeyKind::Char(character) if character.is_ascii_alphabetic() => {
                (KeyKind::Char(character.to_ascii_uppercase()), false)
            }
            KeyKind::Space => (KeyKind::Space, false),
            other => (other, true),
        }
    } else {
        (kind, false)
    };

    Key {
        kind,
        ctrl,
        alt,
        shift,
    }
}

fn parse_kind(token: &str) -> Result<KeyKind, KeyParseError> {
    if let Some(character) = token.chars().next() {
        if token.chars().count() == 1 {
            return Ok(KeyKind::Char(character));
        }
    }
    let lower = token.to_ascii_lowercase();
    let kind = match lower.as_str() {
        "space" | "spc" => KeyKind::Space,
        "esc" | "escape" => KeyKind::Esc,
        "enter" | "return" | "cr" => KeyKind::Enter,
        "tab" => KeyKind::Tab,
        "backspace" | "bs" => KeyKind::Backspace,
        "delete" | "del" => KeyKind::Delete,
        "insert" | "ins" => KeyKind::Insert,
        "up" => KeyKind::Up,
        "down" => KeyKind::Down,
        "left" => KeyKind::Left,
        "right" => KeyKind::Right,
        "home" => KeyKind::Home,
        "end" => KeyKind::End,
        "pageup" | "pgup" | "page-up" => KeyKind::PageUp,
        "pagedown" | "pgdn" | "page-down" => KeyKind::PageDown,
        other => {
            if let Some(number) = other.strip_prefix('f') {
                if let Ok(number) = number.parse::<u8>() {
                    if (1..=24).contains(&number) {
                        return Ok(KeyKind::Function(number));
                    }
                }
            }
            return Err(KeyParseError::new(token, format!("unknown key {token:?}")));
        }
    };
    Ok(kind)
}

/// A sequence of one or more keys.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeySequence(Vec<Key>);

impl KeySequence {
    pub fn empty() -> Self {
        Self(Vec::new())
    }

    pub fn parse(text: &str) -> Result<Self, KeyParseError> {
        let tokens: Vec<&str> = text.split_whitespace().collect();
        if tokens.is_empty() {
            return Err(KeyParseError::new(
                text,
                format!("empty key sequence {text:?}"),
            ));
        }
        let mut keys = Vec::with_capacity(tokens.len());
        for token in tokens {
            keys.push(Key::parse_token(token)?);
        }
        Ok(Self(keys))
    }

    pub fn keys(&self) -> &[Key] {
        &self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn push(&mut self, key: Key) {
        self.0.push(key);
    }

    pub fn pop(&mut self) -> Option<Key> {
        self.0.pop()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn starts_with(&self, prefix: &[Key]) -> bool {
        self.0.starts_with(prefix)
    }

    pub fn is_prefix_of(&self, other: &KeySequence) -> bool {
        self.len() < other.len() && other.starts_with(&self.0)
    }
}

impl fmt::Display for KeySequence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, key) in self.0.iter().enumerate() {
            if index > 0 {
                f.write_str(" ")?;
            }
            write!(f, "{key}")?;
        }
        Ok(())
    }
}

/// A key token that could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyParseError {
    token: String,
    message: String,
}

impl KeyParseError {
    fn new(token: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            token: token.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for KeyParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.token.is_empty() {
            f.write_str(&self.message)
        } else {
            write!(f, "key {:?}: {}", self.token, self.message)
        }
    }
}

impl std::error::Error for KeyParseError {}

/// A screen-only action that does not belong to playback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenAction {
    /// Move focus to the next pane.
    FocusNext,
    /// Move focus to the previous pane.
    FocusPrevious,
    /// Move the selection or scroll position up.
    Up,
    /// Move the selection or scroll position down.
    Down,
    /// Jump to the first entry or the top of the log.
    Top,
    /// Jump to the last entry or the bottom of the log.
    Bottom,
    /// Act on the focused pane's selected row.
    Activate,
    /// Remove or delete the focused pane's selected row.
    Remove,
    /// Open the keyboard file browser.
    Browse,
    /// Toggle the help overlay.
    Help,
    /// Scroll the log up one line.
    ScrollUp,
    /// Scroll the log down one line.
    ScrollDown,
    /// Scroll the log up one page.
    PageUp,
    /// Scroll the log down one page.
    PageDown,
    /// Reload the queue and recent lists.
    Refresh,
    /// Toggle mouse capture at runtime.
    ToggleMouse,
    /// Switch to a global tab.
    Global(GlobalTab),
    /// Move to the next global tab.
    TabNext,
    /// Move to the previous global tab.
    TabPrevious,
    /// Move to the next Status sub-tab.
    UtilNext,
    /// Move to the previous Status sub-tab.
    UtilPrevious,
    /// Show or hide one workspace pane.
    TogglePane(PaneId),
    /// Collapse or expand the focused pane.
    CollapsePane,
    /// Make every pane visible again.
    ShowAllPanes,
    /// Toggle the minimal playback-only view.
    Minimal,
    /// Open the command palette.
    Palette,
    /// Cycle the equaliser preset (lexi-tui `e`).
    CycleEq,
    /// Cycle the focused row's client assignment.
    AssignClient,
}

impl ScreenAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FocusNext => "focus-next",
            Self::FocusPrevious => "focus-previous",
            Self::Up => "pane-up",
            Self::Down => "pane-down",
            Self::Top => "pane-top",
            Self::Bottom => "pane-bottom",
            Self::Activate => "pane-activate",
            Self::Remove => "pane-remove",
            Self::Browse => "browse",
            Self::Help => "help",
            Self::ScrollUp => "scroll-up",
            Self::ScrollDown => "scroll-down",
            Self::PageUp => "page-up",
            Self::PageDown => "page-down",
            Self::Refresh => "refresh",
            Self::ToggleMouse => "toggle-mouse",
            Self::Global(tab) => match tab {
                GlobalTab::Transcription => "tab-transcription",
                GlobalTab::Files => "tab-files",
                GlobalTab::Settings => "tab-settings",
                GlobalTab::About => "tab-about",
            },
            Self::TabNext => "tab-next",
            Self::TabPrevious => "tab-previous",
            Self::UtilNext => "util-next",
            Self::UtilPrevious => "util-previous",
            Self::TogglePane(pane) => match pane {
                PaneId::Status => "toggle-status",
                PaneId::Recent => "toggle-recent",
            },
            Self::CollapsePane => "collapse-pane",
            Self::ShowAllPanes => "show-all-panes",
            Self::Minimal => "minimal",
            Self::Palette => "palette",
            Self::CycleEq => "cycle-eq",
            Self::AssignClient => "assign-client",
        }
    }
}

impl fmt::Display for ScreenAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What one complete binding does.
#[derive(Debug, Clone, PartialEq)]
pub enum KeyAction {
    /// Dispatch through the engine's single action dispatcher.
    Playback(Action),
    /// Switch the input mode.
    Mode(Mode),
    /// Leave the screen.
    Quit,
    /// Select a timestamp kind for the status area. Insertion belongs to the
    /// Writer extension's timestamp macros; the TUI has no reverse channel.
    Timestamp(StampKind),
    /// Control the panels, overlays or terminal behaviour.
    Screen(ScreenAction),
}

impl KeyAction {
    pub fn label(&self) -> String {
        match self {
            Self::Playback(action) => action.name().to_string(),
            Self::Mode(mode) => format!("mode {}", mode.as_str()),
            Self::Quit => "quit".to_string(),
            Self::Timestamp(kind) => format!("timestamp {}", kind.as_str()),
            Self::Screen(action) => action.as_str().to_string(),
        }
    }
}

impl fmt::Display for KeyAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label())
    }
}

/// An invalid or conflicting binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeymapIssue {
    pub sequence: String,
    pub message: String,
}

impl fmt::Display for KeymapIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "key binding {:?}: {}", self.sequence, self.message)
    }
}

/// One valid continuation of a pending prefix.
#[derive(Debug, Clone, PartialEq)]
pub struct Continuation {
    pub key: Key,
    /// The action when this continuation completes a sequence, or `None`
    /// when another key is still required.
    pub action: Option<KeyAction>,
}

/// All bindings for every mode.
#[derive(Debug, Clone, PartialEq)]
pub struct Keymap {
    preset: KeybindPreset,
    modes: BTreeMap<Mode, BTreeMap<KeySequence, KeyAction>>,
}

impl Default for Keymap {
    fn default() -> Self {
        let (keymap, issues) =
            Self::preset_with_issues(KeybindPreset::Vim, &ActionDefaults::default());
        debug_assert!(issues.is_empty(), "built-in vim keymap issues: {issues:?}");
        keymap
    }
}

impl Keymap {
    /// Build a keymap from a preset plus the `[keys]` overrides.
    ///
    /// Invalid entries are reported and skipped. A sequence can be unbound by
    /// giving it an empty action.
    pub fn from_config(
        preset: KeybindPreset,
        overrides: &BTreeMap<String, String>,
        defaults: &ActionDefaults,
    ) -> (Self, Vec<KeymapIssue>) {
        let (mut keymap, mut issues) = Self::preset_with_issues(preset, defaults);
        let mut seen: BTreeMap<KeySequence, (String, String)> = BTreeMap::new();

        for (spelling, action_name) in overrides {
            let sequence = match KeySequence::parse(spelling) {
                Ok(sequence) => sequence,
                Err(error) => {
                    issues.push(KeymapIssue {
                        sequence: spelling.clone(),
                        message: error.to_string(),
                    });
                    continue;
                }
            };

            if action_name.trim().is_empty() {
                keymap.remove(Mode::Normal, &sequence);
                continue;
            }

            if let Some((previous, previous_action)) = seen.get(&sequence) {
                if previous_action != action_name {
                    issues.push(KeymapIssue {
                        sequence: spelling.clone(),
                        message: format!(
                            "conflicts with {previous:?}, which already binds this sequence to {previous_action:?}"
                        ),
                    });
                    continue;
                }
            }

            let action = match parse_key_action(action_name, defaults) {
                Ok(action) => action,
                Err(message) => {
                    issues.push(KeymapIssue {
                        sequence: spelling.clone(),
                        message,
                    });
                    continue;
                }
            };

            if let Some((other, other_action)) = keymap.prefix_conflict(Mode::Normal, &sequence) {
                issues.push(KeymapIssue {
                    sequence: spelling.clone(),
                    message: format!(
                        "conflicts with the existing binding {other:?} ({other_action})"
                    ),
                });
                continue;
            }

            // An override of the same complete sequence is deliberate.
            keymap.insert(Mode::Normal, sequence.clone(), action);
            seen.insert(sequence, (spelling.clone(), action_name.clone()));
        }

        (keymap, issues)
    }

    /// Build a preset without overrides.
    pub fn preset(preset: KeybindPreset, defaults: &ActionDefaults) -> (Self, Vec<KeymapIssue>) {
        Self::preset_with_issues(preset, defaults)
    }

    fn preset_with_issues(
        preset: KeybindPreset,
        defaults: &ActionDefaults,
    ) -> (Self, Vec<KeymapIssue>) {
        let mut keymap = Self {
            preset,
            modes: BTreeMap::new(),
        };
        let mut issues = Vec::new();

        for &(mode, sequence, action) in preset_spec(preset) {
            let sequence = match KeySequence::parse(sequence) {
                Ok(sequence) => sequence,
                Err(error) => {
                    issues.push(KeymapIssue {
                        sequence: sequence.to_string(),
                        message: error.to_string(),
                    });
                    continue;
                }
            };
            let action = match parse_key_action(action, defaults) {
                Ok(action) => action,
                Err(message) => {
                    issues.push(KeymapIssue {
                        sequence: sequence.to_string(),
                        message,
                    });
                    continue;
                }
            };
            if let Some((other, other_action)) = keymap.prefix_conflict(mode, &sequence) {
                issues.push(KeymapIssue {
                    sequence: sequence.to_string(),
                    message: format!(
                        "conflicts with the existing binding {other:?} ({other_action})"
                    ),
                });
                continue;
            }
            keymap.insert(mode, sequence, action);
        }

        (keymap, issues)
    }

    /// The footer hint when no prefix is pending.
    pub fn hint(&self, mode: Mode) -> &'static str {
        if self.preset == KeybindPreset::Classic && mode == Mode::Normal {
            "f1/f3 jump   f2 play/pause   f4 stop   f7 loop   f10 finished   tab pane   up/down move   enter open   ? help"
        } else {
            mode.hint()
        }
    }

    fn insert(&mut self, mode: Mode, sequence: KeySequence, action: KeyAction) {
        self.modes.entry(mode).or_default().insert(sequence, action);
    }

    fn remove(&mut self, mode: Mode, sequence: &KeySequence) {
        if let Some(entries) = self.modes.get_mut(&mode) {
            entries.remove(sequence);
        }
    }

    /// The action a complete sequence resolves to.
    pub fn action(&self, mode: Mode, sequence: &[Key]) -> Option<&KeyAction> {
        self.modes
            .get(&mode)
            .and_then(|entries| entries.get(&KeySequence(sequence.to_vec())))
    }

    /// Whether any longer binding starts with this sequence.
    pub fn has_prefix(&self, mode: Mode, sequence: &[Key]) -> bool {
        self.modes.get(&mode).is_some_and(|entries| {
            entries.keys().any(|candidate| {
                candidate.len() > sequence.len() && candidate.starts_with(sequence)
            })
        })
    }

    /// The valid next keys after `prefix`, in key order.
    pub fn continuations(&self, mode: Mode, prefix: &[Key]) -> Vec<Continuation> {
        let Some(entries) = self.modes.get(&mode) else {
            return Vec::new();
        };
        let mut next: BTreeMap<Key, Option<KeyAction>> = BTreeMap::new();
        for (sequence, action) in entries {
            if sequence.len() <= prefix.len() || !sequence.starts_with(prefix) {
                continue;
            }
            let key = sequence.keys()[prefix.len()];
            let slot = next.entry(key).or_insert(None);
            if sequence.len() == prefix.len() + 1 {
                *slot = Some(action.clone());
            }
        }
        next.into_iter()
            .map(|(key, action)| Continuation { key, action })
            .collect()
    }

    /// Every binding in mode order, then sequence order.
    pub fn bindings(&self) -> impl Iterator<Item = (Mode, &KeySequence, &KeyAction)> {
        self.modes.iter().flat_map(|(mode, entries)| {
            entries
                .iter()
                .map(move |(sequence, action)| (*mode, sequence, action))
        })
    }

    fn prefix_conflict(
        &self,
        mode: Mode,
        sequence: &KeySequence,
    ) -> Option<(KeySequence, KeyAction)> {
        let entries = self.modes.get(&mode)?;
        for (existing, action) in entries {
            if existing == sequence {
                continue;
            }
            if existing.is_prefix_of(sequence) || sequence.is_prefix_of(existing) {
                return Some((existing.clone(), action.clone()));
            }
        }
        None
    }
}

fn parse_screen_action(value: &str) -> Option<ScreenAction> {
    match value {
        "focus-next" | "pane-next" | "next-pane" => Some(ScreenAction::FocusNext),
        "focus-previous" | "focus-prev" | "pane-previous" => Some(ScreenAction::FocusPrevious),
        "pane-up" | "list-up" => Some(ScreenAction::Up),
        "pane-down" | "list-down" => Some(ScreenAction::Down),
        "pane-top" | "list-top" => Some(ScreenAction::Top),
        "pane-bottom" | "list-bottom" => Some(ScreenAction::Bottom),
        "pane-activate" | "list-activate" => Some(ScreenAction::Activate),
        "pane-remove" | "list-remove" => Some(ScreenAction::Remove),
        "browse" | "file-browser" => Some(ScreenAction::Browse),
        "help" => Some(ScreenAction::Help),
        "scroll-up" => Some(ScreenAction::ScrollUp),
        "scroll-down" => Some(ScreenAction::ScrollDown),
        "page-up" | "scroll-page-up" => Some(ScreenAction::PageUp),
        "page-down" | "scroll-page-down" => Some(ScreenAction::PageDown),
        "refresh" | "reload" => Some(ScreenAction::Refresh),
        "toggle-mouse" | "mouse-toggle" => Some(ScreenAction::ToggleMouse),
        "palette" | "command-palette" => Some(ScreenAction::Palette),
        "tab-next" | "global-next" => Some(ScreenAction::TabNext),
        "tab-previous" | "global-previous" => Some(ScreenAction::TabPrevious),
        "util-next" | "subtab-next" => Some(ScreenAction::UtilNext),
        "util-previous" | "subtab-previous" => Some(ScreenAction::UtilPrevious),
        "collapse-pane" | "pane-collapse" | "collapse" => Some(ScreenAction::CollapsePane),
        "show-all-panes" | "show-panes" => Some(ScreenAction::ShowAllPanes),
        "minimal" | "minimal-view" => Some(ScreenAction::Minimal),
        "tab-transcription" | "tab-transcript" | "tab-1" => {
            Some(ScreenAction::Global(GlobalTab::Transcription))
        }
        "tab-files" | "tab-2" => Some(ScreenAction::Global(GlobalTab::Files)),
        "tab-settings" | "tab-3" => Some(ScreenAction::Global(GlobalTab::Settings)),
        "tab-about" | "tab-4" => Some(ScreenAction::Global(GlobalTab::About)),
        "cycle-eq" | "eq-cycle" => Some(ScreenAction::CycleEq),
        "assign-client" | "client-cycle" => Some(ScreenAction::AssignClient),
        "toggle-status" => Some(ScreenAction::TogglePane(PaneId::Status)),
        "toggle-recent" => Some(ScreenAction::TogglePane(PaneId::Recent)),
        "util-status" => Some(ScreenAction::UtilNext),
        _ => None,
    }
}

fn parse_key_action(value: &str, defaults: &ActionDefaults) -> Result<KeyAction, String> {
    let value = value.trim();
    if value.is_empty() {
        return Err("the action is empty; use an empty action to unbind".to_string());
    }

    let lower = value.to_ascii_lowercase();
    if let Some(mode) = lower.strip_prefix("mode-") {
        let mode = match mode {
            "normal" => Mode::Normal,
            "insert" => Mode::Insert,
            "visual" => Mode::Visual,
            "command" => Mode::Command,
            "search" => Mode::Search,
            other => return Err(format!("unknown mode {other:?}")),
        };
        return Ok(KeyAction::Mode(mode));
    }
    if lower == "quit" || lower == "exit" {
        return Ok(KeyAction::Quit);
    }
    if let Some(screen) = parse_screen_action(&lower) {
        return Ok(KeyAction::Screen(screen));
    }
    if let Some(kind) = lower.strip_prefix("timestamp-") {
        let kind = match kind {
            "standard" | "timestamp" | "time" => StampKind::Standard,
            "unclear" => StampKind::Unclear,
            "unclearends" | "unclear-end" => StampKind::Unclearends,
            "user1" | "user-1" => StampKind::User1,
            "user2" | "user-2" => StampKind::User2,
            "user3" | "user-3" => StampKind::User3,
            "bookmark" | "time-b" => StampKind::Bookmark,
            "comment" | "annotation" => StampKind::Comment,
            "table" => StampKind::Table,
            "osd" | "on-screen-display" | "timecode" => StampKind::OnScreenDisplay,
            other => return Err(format!("unknown timestamp kind {other:?}")),
        };
        return Ok(KeyAction::Timestamp(kind));
    }

    parse_action(value, defaults)
        .map(KeyAction::Playback)
        .map_err(|error| format!("unknown action {value:?}: {error}"))
}

/// The result of feeding one key to a session.
#[derive(Debug, Clone, PartialEq)]
pub enum KeyResult {
    /// A prefix or count is in progress; show which-key and wait.
    Pending,
    /// A complete binding fired.
    Resolved { action: KeyAction, count: u32 },
    /// Escape or backspace cleared a pending prefix or count.
    Cancelled,
    /// The key does not continue any binding.
    Unbound { sequence: KeySequence },
}

/// Buffered prefix and numeric count state.
#[derive(Debug, Clone, PartialEq)]
pub struct KeySession {
    mode: Mode,
    pending: KeySequence,
    count: Option<u32>,
}

impl Default for KeySession {
    fn default() -> Self {
        Self {
            mode: Mode::Normal,
            pending: KeySequence::empty(),
            count: None,
        }
    }
}

impl KeySession {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
        self.reset();
    }

    pub fn pending(&self) -> &KeySequence {
        &self.pending
    }

    pub fn count(&self) -> Option<u32> {
        self.count
    }

    pub fn reset(&mut self) {
        self.pending.clear();
        self.count = None;
    }

    pub fn continuations(&self, keymap: &Keymap) -> Vec<Continuation> {
        if self.pending.is_empty() {
            Vec::new()
        } else {
            keymap.continuations(self.mode, self.pending.keys())
        }
    }

    /// Feed one key through the keymap.
    pub fn press(&mut self, key: Key, keymap: &Keymap) -> KeyResult {
        // Escape cancels a half-typed sequence or count before it can be a
        // normal-mode quit.
        if key.kind == KeyKind::Esc && (!self.pending.is_empty() || self.count.is_some()) {
            self.reset();
            return KeyResult::Cancelled;
        }

        if self.pending.is_empty() {
            // Counts are a normal-mode motion prefix. In the other modes a
            // digit is ordinary input (or, today, an unbound key).
            // lexi-tui's `1`-`4` global tabs take precedence over starting a
            // count: a lone 1-4 with an exact binding resolves immediately.
            // Counts still work from 5-9 (and 0 continues an existing count).
            if self.mode == Mode::Normal {
                if let Some(digit) = key.digit() {
                    let is_tab_key = self.count.is_none()
                        && (1..=4).contains(&digit)
                        && keymap.action(self.mode, &[key]).is_some();
                    if !is_tab_key && (self.count.is_some() || digit != 0) {
                        let count = self
                            .count
                            .unwrap_or(0)
                            .saturating_mul(10)
                            .saturating_add(digit)
                            .min(999);
                        self.count = Some(count);
                        return KeyResult::Pending;
                    }
                }
                if key.kind == KeyKind::Backspace && self.count.is_some() {
                    let count = self.count.unwrap_or(0) / 10;
                    self.count = (count > 0).then_some(count);
                    return KeyResult::Pending;
                }
            }
        } else if key.kind == KeyKind::Backspace {
            self.pending.pop();
            return KeyResult::Pending;
        }

        let mut candidate = self.pending.clone();
        candidate.push(key);

        let exact = keymap.action(self.mode, candidate.keys()).cloned();
        let is_prefix = keymap.has_prefix(self.mode, candidate.keys());

        if is_prefix {
            self.pending = candidate;
            return KeyResult::Pending;
        }

        if let Some(action) = exact {
            let count = self.count.take().unwrap_or(1);
            self.pending.clear();
            if let KeyAction::Mode(mode) = &action {
                self.mode = *mode;
            }
            return KeyResult::Resolved { action, count };
        }

        self.pending.clear();
        self.count = None;
        KeyResult::Unbound {
            sequence: candidate,
        }
    }
}

/// Expand a count into the number of times a motion should run.
///
/// Additive actions (jumps, frame steps, rate and volume steps, silence and
/// queue movement) repeat; every other action runs once, so `3 space` does not
/// toggle playback three times.
pub fn repeat_action(action: Action, count: u32) -> Vec<Action> {
    let count = count.max(1) as usize;
    let repeatable = matches!(
        &action,
        Action::Jump { .. }
            | Action::JumpPercent { .. }
            | Action::StepFrame { .. }
            | Action::AdjustRate { .. }
            | Action::AdjustVolume { .. }
            | Action::PreviousSilence
            | Action::NextSilence
            | Action::QueueNext
            | Action::QueuePrevious
    );
    if count == 1 || !repeatable {
        vec![action]
    } else {
        vec![action; count]
    }
}

fn preset_spec(preset: KeybindPreset) -> &'static [(Mode, &'static str, &'static str)] {
    match preset {
        KeybindPreset::Vim => VIM_SPEC,
        KeybindPreset::Classic => CLASSIC_SPEC,
    }
}

const VIM_SPEC: &[(Mode, &str, &str)] = &[
    // Transport (lexi-tui key_normal).
    (Mode::Normal, "space", "play-pause"),
    (Mode::Normal, "p", "play"),
    (Mode::Normal, "P", "pause"),
    (Mode::Normal, "s", "stop"),
    (Mode::Normal, "H", "long-jump-back"),
    (Mode::Normal, "L", "long-jump-forward"),
    (Mode::Normal, "0", "seek-start"),
    (Mode::Normal, "$", "seek-end"),
    (Mode::Normal, "[", "queue-prev"),
    (Mode::Normal, "]", "queue-next"),
    (Mode::Normal, "<", "speed-down"),
    (Mode::Normal, ">", "speed-up"),
    (Mode::Normal, "+", "volume-up"),
    (Mode::Normal, "=", "volume-up"),
    (Mode::Normal, "-", "volume-down"),
    (Mode::Normal, "o", "instant-loop"),
    (Mode::Normal, "e", "cycle-eq"),
    (Mode::Normal, "C", "assign-client"),
    // Timestamps. `t`/`u` are the common ones; `T` is a discoverable prefix.
    (Mode::Normal, "t", "timestamp-standard"),
    (Mode::Normal, "u", "timestamp-unclear"),
    (Mode::Normal, "T e", "timestamp-unclearends"),
    (Mode::Normal, "T 1", "timestamp-user1"),
    (Mode::Normal, "T 2", "timestamp-user2"),
    (Mode::Normal, "T 3", "timestamp-user3"),
    (Mode::Normal, "T b", "timestamp-bookmark"),
    (Mode::Normal, "T c", "timestamp-comment"),
    (Mode::Normal, "T t", "timestamp-table"),
    (Mode::Normal, "T o", "timestamp-osd"),
    // Loop.
    (Mode::Normal, "z s", "loop-start"),
    (Mode::Normal, "z e", "loop-end"),
    (Mode::Normal, "z i", "instant-loop"),
    (Mode::Normal, "z c", "loop-clear"),
    // Rate and volume.
    (Mode::Normal, "r", "reset-speed"),
    (Mode::Normal, "m", "mute"),
    // Silences (stenora extra; lexi-tui has no silence keys).
    (Mode::Normal, "{", "silence-prev"),
    (Mode::Normal, "}", "silence-next"),
    (Mode::Normal, "S", "silence-jump"),
    // Vim navigation (lexi-tui nav / sub_tab / global_step).
    (Mode::Normal, "h", "util-previous"),
    (Mode::Normal, "l", "util-next"),
    (Mode::Normal, "left", "util-previous"),
    (Mode::Normal, "right", "util-next"),
    (Mode::Normal, "j", "pane-down"),
    (Mode::Normal, "k", "pane-up"),
    (Mode::Normal, "down", "pane-down"),
    (Mode::Normal, "up", "pane-up"),
    (Mode::Normal, "n", "pane-down"),
    (Mode::Normal, "N", "pane-up"),
    (Mode::Normal, "g g", "pane-top"),
    (Mode::Normal, "G", "pane-bottom"),
    (Mode::Normal, "g t", "tab-next"),
    (Mode::Normal, "g T", "tab-previous"),
    (Mode::Normal, "ctrl+d", "page-down"),
    (Mode::Normal, "ctrl+u", "page-up"),
    (Mode::Normal, "tab", "focus-next"),
    (Mode::Normal, "shift+tab", "focus-previous"),
    (Mode::Normal, "enter", "pane-activate"),
    (Mode::Normal, "d", "pane-remove"),
    (Mode::Normal, "?", "help"),
    (Mode::Normal, "pageup", "page-up"),
    (Mode::Normal, "pagedown", "page-down"),
    (Mode::Normal, "R", "refresh"),
    (Mode::Normal, "ctrl+t", "toggle-mouse"),
    // Global tabs, pane visibility, collapse and minimal view.
    (Mode::Normal, "1", "tab-transcription"),
    (Mode::Normal, "2", "tab-files"),
    (Mode::Normal, "3", "tab-settings"),
    (Mode::Normal, "4", "tab-about"),
    (Mode::Normal, "f1", "toggle-status"),
    (Mode::Normal, "f2", "toggle-recent"),
    (Mode::Normal, "f5", "toggle-status"),
    (Mode::Normal, "f6", "toggle-recent"),
    (Mode::Normal, "ctrl+b", "collapse-pane"),
    (Mode::Normal, "c", "collapse-pane"),
    (Mode::Normal, "M", "minimal"),
    (Mode::Normal, "ctrl+m", "minimal"),
    (Mode::Normal, "ctrl+left", "util-previous"),
    (Mode::Normal, "ctrl+right", "util-next"),
    (Mode::Normal, "ctrl+p", "palette"),
    // Mode switching and quitting.
    (Mode::Normal, "i", "mode-insert"),
    (Mode::Normal, "a", "mode-insert"),
    (Mode::Normal, "v", "mode-visual"),
    (Mode::Normal, ":", "mode-command"),
    (Mode::Normal, "/", "mode-search"),
    (Mode::Normal, "Q", "queue-add-current"),
    (Mode::Normal, "q", "quit"),
    (Mode::Normal, "ctrl+c", "quit"),
    (Mode::Normal, "esc", "quit"),
    // Non-normal modes return to Normal. Text entry belongs to a later ticket.
    (Mode::Insert, "esc", "mode-normal"),
    (Mode::Insert, "ctrl+c", "quit"),
    (Mode::Visual, "esc", "mode-normal"),
    (Mode::Visual, "ctrl+c", "quit"),
    (Mode::Command, "esc", "mode-normal"),
    (Mode::Command, "ctrl+c", "quit"),
    (Mode::Search, "esc", "mode-normal"),
    (Mode::Search, "ctrl+c", "quit"),
];

const CLASSIC_SPEC: &[(Mode, &str, &str)] = &[
    // The historical F1-F9 transport keys.
    (Mode::Normal, "f1", "jump-back"),
    (Mode::Normal, "f2", "play-pause"),
    (Mode::Normal, "f3", "jump-forward"),
    (Mode::Normal, "f4", "stop"),
    (Mode::Normal, "f5", "step-frame-back"),
    (Mode::Normal, "f6", "step-frame-forward"),
    (Mode::Normal, "f7", "instant-loop"),
    (Mode::Normal, "f8", "silence-prev"),
    (Mode::Normal, "f9", "silence-next"),
    (Mode::Normal, "f10", "mark-finished"),
    // Reference menu accelerators.
    (Mode::Normal, "ctrl+p", "play"),
    (Mode::Normal, "ctrl+left", "long-jump-back"),
    (Mode::Normal, "ctrl+right", "long-jump-forward"),
    (Mode::Normal, "alt+up", "volume-up"),
    (Mode::Normal, "alt+down", "volume-down"),
    (Mode::Normal, "alt+m", "mute"),
    (Mode::Normal, "alt+q", "queue-play"),
    (Mode::Normal, "ctrl+alt+q", "queue-next"),
    (Mode::Normal, "shift+alt+q", "queue-prev"),
    (Mode::Normal, "alt+r", "queue-random"),
    // Panels, overlays and the file browser.
    (Mode::Normal, "tab", "focus-next"),
    (Mode::Normal, "shift+tab", "focus-previous"),
    (Mode::Normal, "up", "pane-up"),
    (Mode::Normal, "down", "pane-down"),
    (Mode::Normal, "home", "pane-top"),
    (Mode::Normal, "end", "pane-bottom"),
    (Mode::Normal, "enter", "pane-activate"),
    (Mode::Normal, "delete", "pane-remove"),
    (Mode::Normal, "alt+e", "browse"),
    (Mode::Normal, "C", "assign-client"),
    (Mode::Normal, "?", "help"),
    (Mode::Normal, "pageup", "page-up"),
    (Mode::Normal, "pagedown", "page-down"),
    (Mode::Normal, "R", "refresh"),
    (Mode::Normal, "ctrl+t", "toggle-mouse"),
    (Mode::Normal, "M", "minimal"),
    (Mode::Normal, "ctrl+m", "minimal"),
    (Mode::Normal, "ctrl+b", "collapse-pane"),
    (Mode::Normal, ":", "palette"),
    (Mode::Normal, "ctrl+c", "quit"),
    (Mode::Normal, "esc", "quit"),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::DEFAULT_RATE_STEP;
    use crate::time::{Millis, Secs};

    fn defaults() -> ActionDefaults {
        ActionDefaults::new(4.0, 20)
    }

    fn vim() -> Keymap {
        let (keymap, issues) = Keymap::preset(KeybindPreset::Vim, &defaults());
        assert!(issues.is_empty(), "{issues:?}");
        keymap
    }

    fn classic() -> Keymap {
        let (keymap, issues) = Keymap::preset(KeybindPreset::Classic, &defaults());
        assert!(issues.is_empty(), "{issues:?}");
        keymap
    }

    fn sequence(text: &str) -> KeySequence {
        KeySequence::parse(text).expect("valid sequence")
    }

    fn resolve(keymap: &Keymap, mode: Mode, text: &str) -> KeyAction {
        keymap
            .action(mode, sequence(text).keys())
            .cloned()
            .unwrap_or_else(|| panic!("{text:?} should resolve in {mode}"))
    }

    #[test]
    fn every_vim_sequence_resolves_to_the_intended_action() {
        let keymap = vim();
        let cases = [
            ("space", KeyAction::Playback(Action::PlayPause)),
            ("p", KeyAction::Playback(Action::Play)),
            ("P", KeyAction::Playback(Action::Pause)),
            ("s", KeyAction::Playback(Action::Stop)),
            ("h", KeyAction::Screen(ScreenAction::UtilPrevious)),
            ("l", KeyAction::Screen(ScreenAction::UtilNext)),
            (
                "H",
                KeyAction::Playback(Action::Jump {
                    by: Secs::new(-10.0),
                }),
            ),
            (
                "L",
                KeyAction::Playback(Action::Jump {
                    by: Secs::new(10.0),
                }),
            ),
            (
                "1",
                KeyAction::Screen(ScreenAction::Global(GlobalTab::Transcription)),
            ),
            (
                "2",
                KeyAction::Screen(ScreenAction::Global(GlobalTab::Files)),
            ),
            (
                "3",
                KeyAction::Screen(ScreenAction::Global(GlobalTab::Settings)),
            ),
            (
                "4",
                KeyAction::Screen(ScreenAction::Global(GlobalTab::About)),
            ),
            (
                "f1",
                KeyAction::Screen(ScreenAction::TogglePane(PaneId::Status)),
            ),
            (
                "f2",
                KeyAction::Screen(ScreenAction::TogglePane(PaneId::Recent)),
            ),
            ("g g", KeyAction::Screen(ScreenAction::Top)),
            ("g t", KeyAction::Screen(ScreenAction::TabNext)),
            ("g T", KeyAction::Screen(ScreenAction::TabPrevious)),
            ("0", KeyAction::Playback(Action::SeekStart)),
            ("$", KeyAction::Playback(Action::SeekEnd)),
            ("t", KeyAction::Timestamp(StampKind::Standard)),
            ("u", KeyAction::Timestamp(StampKind::Unclear)),
            ("T e", KeyAction::Timestamp(StampKind::Unclearends)),
            ("T 1", KeyAction::Timestamp(StampKind::User1)),
            ("T 2", KeyAction::Timestamp(StampKind::User2)),
            ("T 3", KeyAction::Timestamp(StampKind::User3)),
            ("T b", KeyAction::Timestamp(StampKind::Bookmark)),
            ("T c", KeyAction::Timestamp(StampKind::Comment)),
            ("T t", KeyAction::Timestamp(StampKind::Table)),
            ("T o", KeyAction::Timestamp(StampKind::OnScreenDisplay)),
            ("z s", KeyAction::Playback(Action::MarkLoopStart)),
            ("z e", KeyAction::Playback(Action::MarkLoopEnd)),
            (
                "z i",
                KeyAction::Playback(Action::InstantLoop {
                    seconds: Secs::new(10.0),
                }),
            ),
            ("z c", KeyAction::Playback(Action::ClearLoop)),
            ("r", KeyAction::Playback(Action::SetRate { rate: 1.0 })),
            ("+", KeyAction::Playback(Action::AdjustVolume { delta: 20 })),
            (
                "-",
                KeyAction::Playback(Action::AdjustVolume { delta: -20 }),
            ),
            (
                ">",
                KeyAction::Playback(Action::AdjustRate {
                    delta: DEFAULT_RATE_STEP,
                }),
            ),
            (
                "<",
                KeyAction::Playback(Action::AdjustRate {
                    delta: -DEFAULT_RATE_STEP,
                }),
            ),
            (
                "o",
                KeyAction::Playback(Action::InstantLoop {
                    seconds: Secs::new(10.0),
                }),
            ),
            ("e", KeyAction::Screen(ScreenAction::CycleEq)),
            ("m", KeyAction::Playback(Action::ToggleMute)),
            ("[", KeyAction::Playback(Action::QueuePrevious)),
            ("]", KeyAction::Playback(Action::QueueNext)),
            ("{", KeyAction::Playback(Action::PreviousSilence)),
            ("}", KeyAction::Playback(Action::NextSilence)),
            ("S", KeyAction::Playback(Action::ToggleSilenceJump)),
            ("i", KeyAction::Mode(Mode::Insert)),
            ("a", KeyAction::Mode(Mode::Insert)),
            ("c", KeyAction::Screen(ScreenAction::CollapsePane)),
            ("Q", KeyAction::Playback(Action::QueueAdd { paths: vec![] })),
            ("v", KeyAction::Mode(Mode::Visual)),
            (":", KeyAction::Mode(Mode::Command)),
            ("/", KeyAction::Mode(Mode::Search)),
            ("q", KeyAction::Quit),
            ("ctrl+c", KeyAction::Quit),
            ("esc", KeyAction::Quit),
        ];

        for (text, expected) in cases {
            assert_eq!(resolve(&keymap, Mode::Normal, text), expected, "{text}");
        }
    }

    #[test]
    fn the_r_binding_says_reset_rate_not_set_rate() {
        let keymap = vim();
        let action = resolve(&keymap, Mode::Normal, "r");
        assert_eq!(action.label(), "reset-rate");
        assert!(resolve(&keymap, Mode::Normal, ">")
            .label()
            .contains("adjust-rate"));
    }

    #[test]
    fn every_classic_sequence_resolves_to_the_intended_action() {
        let keymap = classic();
        let cases = [
            (
                "f1",
                KeyAction::Playback(Action::Jump {
                    by: Secs::new(-4.0),
                }),
            ),
            ("f2", KeyAction::Playback(Action::PlayPause)),
            (
                "f3",
                KeyAction::Playback(Action::Jump { by: Secs::new(4.0) }),
            ),
            ("f4", KeyAction::Playback(Action::Stop)),
            (
                "f5",
                KeyAction::Playback(Action::StepFrame { forward: false }),
            ),
            (
                "f6",
                KeyAction::Playback(Action::StepFrame { forward: true }),
            ),
            (
                "f7",
                KeyAction::Playback(Action::InstantLoop {
                    seconds: Secs::new(10.0),
                }),
            ),
            ("f8", KeyAction::Playback(Action::PreviousSilence)),
            ("f9", KeyAction::Playback(Action::NextSilence)),
            ("f10", KeyAction::Playback(Action::MarkFinished)),
            ("ctrl+p", KeyAction::Playback(Action::Play)),
            (
                "ctrl+left",
                KeyAction::Playback(Action::Jump {
                    by: Secs::new(-10.0),
                }),
            ),
            (
                "ctrl+right",
                KeyAction::Playback(Action::Jump {
                    by: Secs::new(10.0),
                }),
            ),
            (
                "alt+up",
                KeyAction::Playback(Action::AdjustVolume { delta: 20 }),
            ),
            (
                "alt+down",
                KeyAction::Playback(Action::AdjustVolume { delta: -20 }),
            ),
            ("alt+m", KeyAction::Playback(Action::ToggleMute)),
            ("alt+q", KeyAction::Playback(Action::QueuePlay)),
            ("ctrl+alt+q", KeyAction::Playback(Action::QueueNext)),
            ("shift+alt+q", KeyAction::Playback(Action::QueuePrevious)),
            ("alt+r", KeyAction::Playback(Action::QueueRandom)),
            ("ctrl+c", KeyAction::Quit),
            ("esc", KeyAction::Quit),
        ];

        for (text, expected) in cases {
            assert_eq!(resolve(&keymap, Mode::Normal, text), expected, "{text}");
        }
    }

    #[test]
    fn screen_bindings_cover_panels_browser_help_and_mouse() {
        let keymap = vim();
        let cases = [
            ("tab", ScreenAction::FocusNext),
            ("shift+tab", ScreenAction::FocusPrevious),
            ("j", ScreenAction::Down),
            ("k", ScreenAction::Up),
            ("g g", ScreenAction::Top),
            ("G", ScreenAction::Bottom),
            ("g t", ScreenAction::TabNext),
            ("g T", ScreenAction::TabPrevious),
            ("enter", ScreenAction::Activate),
            ("d", ScreenAction::Remove),
            ("e", ScreenAction::CycleEq),
            ("?", ScreenAction::Help),
            ("pageup", ScreenAction::PageUp),
            ("pagedown", ScreenAction::PageDown),
            ("ctrl+d", ScreenAction::PageDown),
            ("ctrl+u", ScreenAction::PageUp),
            ("R", ScreenAction::Refresh),
            ("ctrl+t", ScreenAction::ToggleMouse),
        ];
        for (text, expected) in cases {
            assert_eq!(
                resolve(&keymap, Mode::Normal, text),
                KeyAction::Screen(expected),
                "{text}"
            );
        }
    }

    #[test]
    fn every_screen_action_has_a_configurable_spelling() {
        for action in [
            ScreenAction::FocusNext,
            ScreenAction::FocusPrevious,
            ScreenAction::Up,
            ScreenAction::Down,
            ScreenAction::Top,
            ScreenAction::Bottom,
            ScreenAction::Activate,
            ScreenAction::Remove,
            ScreenAction::Browse,
            ScreenAction::Help,
            ScreenAction::ScrollUp,
            ScreenAction::ScrollDown,
            ScreenAction::PageUp,
            ScreenAction::PageDown,
            ScreenAction::Refresh,
            ScreenAction::ToggleMouse,
            ScreenAction::CycleEq,
            ScreenAction::Global(GlobalTab::Transcription),
            ScreenAction::TabNext,
            ScreenAction::TabPrevious,
            ScreenAction::UtilNext,
            ScreenAction::UtilPrevious,
            ScreenAction::TogglePane(PaneId::Status),
            ScreenAction::CollapsePane,
            ScreenAction::ShowAllPanes,
            ScreenAction::Minimal,
            ScreenAction::Palette,
        ] {
            let parsed = parse_key_action(action.as_str(), &defaults())
                .unwrap_or_else(|_| panic!("{}", action.as_str()));
            assert_eq!(parsed, KeyAction::Screen(action));
        }
    }

    #[test]
    fn non_normal_modes_return_to_normal() {
        let keymap = vim();
        for mode in [Mode::Insert, Mode::Visual, Mode::Command, Mode::Search] {
            assert_eq!(
                keymap.action(mode, sequence("esc").keys()),
                Some(&KeyAction::Mode(Mode::Normal)),
                "{mode}"
            );
            assert_eq!(
                keymap.action(mode, sequence("ctrl+c").keys()),
                Some(&KeyAction::Quit),
                "{mode}"
            );
        }
    }

    #[test]
    fn a_prefix_is_buffered_and_lists_its_continuations() {
        let keymap = vim();
        let mut session = KeySession::new();

        assert_eq!(session.press(Key::char('T'), &keymap), KeyResult::Pending);
        assert_eq!(session.pending().to_string(), "T");

        let continuations = session.continuations(&keymap);
        let keys: Vec<String> = continuations.iter().map(|c| c.key.to_string()).collect();
        assert_eq!(keys, ["1", "2", "3", "b", "c", "e", "o", "t"]);
        assert!(continuations.iter().any(|c| c.key == Key::char('e')
            && c.action == Some(KeyAction::Timestamp(StampKind::Unclearends))));

        assert_eq!(
            session.press(Key::char('e'), &keymap),
            KeyResult::Resolved {
                action: KeyAction::Timestamp(StampKind::Unclearends),
                count: 1,
            }
        );
        assert!(session.pending().is_empty());
    }

    #[test]
    fn a_count_repeats_jumps_and_movements() {
        let keymap = vim();

        // Counts start at 5-9: 1-4 are the lexi-tui global tabs.
        let mut session = KeySession::new();
        assert_eq!(session.press(Key::char('5'), &keymap), KeyResult::Pending);
        assert_eq!(session.count(), Some(5));
        let outcome = session.press(Key::char('H'), &keymap);
        assert_eq!(
            outcome,
            KeyResult::Resolved {
                action: KeyAction::Playback(Action::Jump {
                    by: Secs::new(-10.0),
                }),
                count: 5,
            }
        );
        // A lone 1-4 resolves as a global tab, not a count.
        let mut session = KeySession::new();
        assert_eq!(
            session.press(Key::char('3'), &keymap),
            KeyResult::Resolved {
                action: KeyAction::Screen(ScreenAction::Global(GlobalTab::Settings)),
                count: 1,
            }
        );

        let actions = repeat_action(
            Action::Jump {
                by: Secs::new(-4.0),
            },
            3,
        );
        assert_eq!(actions.len(), 3, "{actions:?}");
        assert!(actions.iter().all(|action| action
            == &Action::Jump {
                by: Secs::new(-4.0)
            }));

        let actions = repeat_action(Action::QueueNext, 4);
        assert_eq!(actions, vec![Action::QueueNext; 4]);
        assert_eq!(repeat_action(Action::PlayPause, 4).len(), 1);
    }

    #[test]
    fn zero_is_a_binding_alone_and_a_count_after_a_digit() {
        let keymap = vim();

        let mut session = KeySession::new();
        assert_eq!(
            session.press(Key::char('0'), &keymap),
            KeyResult::Resolved {
                action: KeyAction::Playback(Action::SeekStart),
                count: 1,
            }
        );

        let mut session = KeySession::new();
        session.press(Key::char('5'), &keymap);
        session.press(Key::char('0'), &keymap);
        assert_eq!(session.count(), Some(50));

        let outcome = session.press(Key::char('L'), &keymap);
        assert_eq!(
            outcome,
            KeyResult::Resolved {
                action: KeyAction::Playback(Action::Jump {
                    by: Secs::new(10.0)
                }),
                count: 50,
            }
        );
    }

    #[test]
    fn backspace_edits_a_count_and_the_count_is_capped() {
        let keymap = vim();
        let mut session = KeySession::new();

        session.press(Key::char('9'), &keymap);
        session.press(Key::char('9'), &keymap);
        assert_eq!(session.count(), Some(99));
        assert_eq!(
            session.press(Key::plain(KeyKind::Backspace), &keymap),
            KeyResult::Pending
        );
        assert_eq!(session.count(), Some(9));
        session.press(Key::plain(KeyKind::Backspace), &keymap);
        assert_eq!(session.count(), None);

        for _ in 0..8 {
            session.press(Key::char('9'), &keymap);
        }
        assert_eq!(session.count(), Some(999));
    }

    #[test]
    fn escape_cancels_a_prefix_and_a_count() {
        let keymap = vim();

        let mut session = KeySession::new();
        session.press(Key::char('T'), &keymap);
        assert_eq!(
            session.press(Key::plain(KeyKind::Esc), &keymap),
            KeyResult::Cancelled
        );
        assert!(session.pending().is_empty());

        session.press(Key::char('5'), &keymap);
        assert_eq!(session.count(), Some(5));
        assert_eq!(
            session.press(Key::plain(KeyKind::Esc), &keymap),
            KeyResult::Cancelled
        );
        assert_eq!(session.count(), None);
    }

    #[test]
    fn mode_switch_changes_the_active_bindings() {
        let keymap = vim();
        let mut session = KeySession::new();

        assert_eq!(
            session.press(Key::char('i'), &keymap),
            KeyResult::Resolved {
                action: KeyAction::Mode(Mode::Insert),
                count: 1,
            }
        );
        assert_eq!(session.mode(), Mode::Insert);

        // `h` is a jump in Normal, but only `esc` is bound in Insert.
        assert_eq!(
            session.press(Key::char('h'), &keymap),
            KeyResult::Unbound {
                sequence: sequence("h")
            }
        );
        assert_eq!(
            session.press(Key::plain(KeyKind::Esc), &keymap),
            KeyResult::Resolved {
                action: KeyAction::Mode(Mode::Normal),
                count: 1,
            }
        );
        assert_eq!(session.mode(), Mode::Normal);
    }

    #[test]
    fn overrides_replace_preset_bindings_and_empty_unbinds() {
        let mut overrides = BTreeMap::new();
        overrides.insert("h".to_string(), "play".to_string());
        overrides.insert("u".to_string(), String::new());
        let (keymap, issues) = Keymap::from_config(KeybindPreset::Vim, &overrides, &defaults());
        assert!(issues.is_empty(), "{issues:?}");

        assert_eq!(
            resolve(&keymap, Mode::Normal, "h"),
            KeyAction::Playback(Action::Play)
        );
        assert_eq!(keymap.action(Mode::Normal, sequence("u").keys()), None);
    }

    #[test]
    fn invalid_bindings_name_the_offending_sequence() {
        let mut overrides = BTreeMap::new();
        overrides.insert("g hyper".to_string(), "play".to_string());
        overrides.insert("h".to_string(), "wobble".to_string());
        let (keymap, issues) = Keymap::from_config(KeybindPreset::Vim, &overrides, &defaults());

        assert_eq!(issues.len(), 2, "{issues:?}");
        assert!(issues.iter().any(|issue| issue.sequence == "g hyper"));
        assert!(issues
            .iter()
            .any(|issue| issue.sequence == "h" && issue.message.contains("wobble")));

        // The preset binding survives a rejected override.
        assert_eq!(
            resolve(&keymap, Mode::Normal, "h"),
            KeyAction::Screen(ScreenAction::UtilPrevious)
        );
    }

    #[test]
    fn conflicting_bindings_are_reported_at_load_time() {
        let mut overrides = BTreeMap::new();
        overrides.insert("x".to_string(), "play".to_string());
        overrides.insert("x x".to_string(), "stop".to_string());
        let (_, issues) = Keymap::from_config(KeybindPreset::Vim, &overrides, &defaults());
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert_eq!(issues[0].sequence, "x x");
        assert!(issues[0].message.contains("conflicts"), "{issues:?}");

        let mut overrides = BTreeMap::new();
        overrides.insert("space".to_string(), "play".to_string());
        overrides.insert("<space>".to_string(), "stop".to_string());
        let (_, issues) = Keymap::from_config(KeybindPreset::Vim, &overrides, &defaults());
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert!(
            issues[0].message.contains("<space>") && issues[0].message.contains("space"),
            "{issues:?}"
        );
    }

    #[test]
    fn key_tokens_parse_names_modifiers_and_vim_notation() {
        assert_eq!(
            Key::parse_token("space").expect("space"),
            Key::plain(KeyKind::Space)
        );
        assert_eq!(
            Key::parse_token("<space>").expect("space"),
            Key::plain(KeyKind::Space)
        );
        assert_eq!(Key::parse_token("H").expect("H"), Key::char('H'));
        assert_eq!(
            Key::parse_token("shift+h").expect("shift+h"),
            Key::char('H')
        );
        assert_eq!(
            Key::parse_token("ctrl+c").expect("ctrl+c"),
            Key {
                kind: KeyKind::Char('c'),
                ctrl: true,
                alt: false,
                shift: false,
            }
        );
        assert_eq!(
            Key::parse_token("<c-a-x>").expect("angle"),
            Key {
                kind: KeyKind::Char('x'),
                ctrl: true,
                alt: true,
                shift: false,
            }
        );
        assert_eq!(
            Key::parse_token("f12").expect("f12"),
            Key::plain(KeyKind::Function(12))
        );
        assert_eq!(
            Key::parse_token("shift+space").expect("shift+space"),
            Key::plain(KeyKind::Space)
        );
        assert_ne!(
            Key::parse_token("shift+1").expect("shift+1"),
            Key::plain(KeyKind::Char('1'))
        );
        assert!(Key::parse_token("hyper").is_err());
        assert!(Key::parse_token("ctrl+").is_err());
    }

    #[test]
    fn crossterm_events_use_the_same_canonical_keys() {
        let event = KeyEvent::new(TerminalKeyCode::Char('H'), KeyModifiers::SHIFT);
        assert_eq!(Key::from_event(event), Some(Key::char('H')));

        let event = KeyEvent::new(TerminalKeyCode::Char(' '), KeyModifiers::NONE);
        assert_eq!(Key::from_event(event), Some(Key::plain(KeyKind::Space)));

        let event = KeyEvent::new(TerminalKeyCode::Left, KeyModifiers::CONTROL);
        assert_eq!(
            Key::from_event(event),
            Some(Key {
                kind: KeyKind::Left,
                ctrl: true,
                alt: false,
                shift: false,
            })
        );

        let event = KeyEvent::new(TerminalKeyCode::BackTab, KeyModifiers::SHIFT);
        assert_eq!(
            Key::from_event(event),
            Some(Key {
                kind: KeyKind::Tab,
                ctrl: false,
                alt: false,
                shift: true,
            })
        );
    }

    #[test]
    fn repeat_action_keeps_seeks_and_toggles_single() {
        assert_eq!(
            repeat_action(
                Action::Seek {
                    position: Millis::new(2_000.0)
                },
                4
            )
            .len(),
            1
        );
        assert_eq!(repeat_action(Action::Stop, 4), vec![Action::Stop]);
        assert_eq!(
            repeat_action(Action::AdjustVolume { delta: 20 }, 3).len(),
            3
        );
    }

    #[test]
    fn the_footer_hint_follows_the_selected_preset() {
        assert!(vim().hint(Mode::Normal).contains("i insert"));
        assert!(classic().hint(Mode::Normal).contains("f1/f3 jump"));
    }

    #[test]
    fn insert_mode_bindings_are_separate_from_normal_mode() {
        let keymap = vim();
        assert_eq!(
            keymap.action(Mode::Insert, sequence("esc").keys()),
            Some(&KeyAction::Mode(Mode::Normal))
        );
        assert_eq!(keymap.action(Mode::Insert, sequence("h").keys()), None);
    }
}
