//! A small single-line text editor shared by the command and search modes.
//!
//! The cursor is a byte offset into the UTF-8 text; movement always lands on a
//! character boundary, so editing never splits a multi-byte character.

use crate::keymap::{Key, KeyKind};

/// What one key did to the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputEdit {
    /// The text or cursor changed.
    Edited,
    /// Enter was pressed; the caller should submit the text.
    Submit,
    /// Escape was pressed; the caller should abandon the line.
    Cancel,
    /// Tab was pressed; the caller should offer a completion.
    Complete,
}

/// One line of editable text with optional command history.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextInput {
    text: String,
    /// Byte offset of the insertion point.
    cursor: usize,
    history: Vec<String>,
    history_index: Option<usize>,
    /// The text that was being edited before history navigation began.
    draft: String,
}

impl TextInput {
    pub fn new() -> Self {
        Self::default()
    }

    /// Start a fresh line, showing `prefill`.
    pub fn begin(&mut self, prefill: &str) {
        self.text = prefill.to_string();
        self.cursor = self.text.len();
        self.history_index = None;
        self.draft.clear();
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn set_text(&mut self, text: &str) {
        self.text = text.to_string();
        self.cursor = self.text.len();
    }

    pub fn set_cursor(&mut self, cursor: usize) {
        self.cursor = cursor.min(self.text.len());
        while !self.text.is_char_boundary(self.cursor) {
            self.cursor -= 1;
        }
    }

    /// Add a submitted line to the history, dropping immediate duplicates.
    pub fn remember(&mut self, line: &str) {
        let line = line.trim();
        if line.is_empty() {
            return;
        }
        if self.history.last().is_some_and(|last| last == line) {
            return;
        }
        self.history.push(line.to_string());
    }

    pub fn history(&self) -> &[String] {
        &self.history
    }

    /// Apply one key. The caller handles the returned intent.
    pub fn edit(&mut self, key: Key) -> InputEdit {
        match key.kind {
            KeyKind::Esc => InputEdit::Cancel,
            KeyKind::Enter => InputEdit::Submit,
            KeyKind::Tab => InputEdit::Complete,
            KeyKind::Backspace => {
                self.backspace();
                InputEdit::Edited
            }
            KeyKind::Delete => {
                self.delete();
                InputEdit::Edited
            }
            KeyKind::Left => {
                self.move_left();
                InputEdit::Edited
            }
            KeyKind::Right => {
                self.move_right();
                InputEdit::Edited
            }
            KeyKind::Home => {
                self.cursor = 0;
                InputEdit::Edited
            }
            KeyKind::End => {
                self.cursor = self.text.len();
                InputEdit::Edited
            }
            KeyKind::Up => {
                self.history_previous();
                InputEdit::Edited
            }
            KeyKind::Down => {
                self.history_next();
                InputEdit::Edited
            }
            KeyKind::Space => {
                if !key.ctrl && !key.alt {
                    self.insert_char(' ');
                }
                InputEdit::Edited
            }
            KeyKind::Char(character) => {
                if key.ctrl {
                    match character.to_ascii_lowercase() {
                        'a' => self.cursor = 0,
                        'e' => self.cursor = self.text.len(),
                        'w' => self.delete_word(),
                        'u' => {
                            self.text.drain(..self.cursor);
                            self.cursor = 0;
                        }
                        _ => {}
                    }
                } else if !key.alt {
                    self.insert_char(character);
                }
                InputEdit::Edited
            }
            _ => InputEdit::Edited,
        }
    }

    pub fn insert_char(&mut self, character: char) {
        self.text.insert(self.cursor, character);
        self.cursor += character.len_utf8();
    }

    pub fn backspace(&mut self) {
        if let Some(previous) = self.previous_boundary() {
            self.text.remove(previous);
            self.cursor = previous;
        }
    }

    pub fn delete(&mut self) {
        if self.cursor < self.text.len() {
            self.text.remove(self.cursor);
        }
    }

    pub fn move_left(&mut self) {
        if let Some(previous) = self.previous_boundary() {
            self.cursor = previous;
        }
    }

    pub fn move_right(&mut self) {
        if let Some(next) = self.next_boundary() {
            self.cursor = next;
        }
    }

    fn delete_word(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let mut start = self.cursor;
        while let Some(previous) = self.text[..start]
            .char_indices()
            .next_back()
            .map(|(index, _)| index)
        {
            if self.text[previous..start]
                .chars()
                .next()
                .is_some_and(char::is_whitespace)
            {
                break;
            }
            start = previous;
        }
        self.text.drain(start..self.cursor);
        self.cursor = start;
    }

    fn previous_boundary(&self) -> Option<usize> {
        self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map(|(index, _)| index)
    }

    fn next_boundary(&self) -> Option<usize> {
        self.text[self.cursor..]
            .chars()
            .next()
            .map(|character| self.cursor + character.len_utf8())
    }

    fn history_previous(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let index = match self.history_index {
            Some(index) => index.saturating_sub(1),
            None => {
                self.draft = self.text.clone();
                self.history.len() - 1
            }
        };
        self.history_index = Some(index);
        self.text = self.history[index].clone();
        self.cursor = self.text.len();
    }

    fn history_next(&mut self) {
        let Some(index) = self.history_index else {
            return;
        };
        if index + 1 < self.history.len() {
            self.history_index = Some(index + 1);
            self.text = self.history[index + 1].clone();
        } else {
            self.history_index = None;
            self.text = std::mem::take(&mut self.draft);
        }
        self.cursor = self.text.len();
    }
}

/// The whitespace-delimited token around `cursor`.
pub fn token_range(text: &str, cursor: usize) -> (usize, usize) {
    let cursor = cursor.min(text.len());
    let start = text[..cursor]
        .char_indices()
        .rev()
        .find(|(_, character)| character.is_whitespace())
        .map(|(index, character)| index + character.len_utf8())
        .unwrap_or(0);
    let end = text[cursor..]
        .char_indices()
        .find(|(_, character)| character.is_whitespace())
        .map(|(index, _)| cursor + index)
        .unwrap_or(text.len());
    (start, end)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(character: char) -> Key {
        Key::char(character)
    }

    #[test]
    fn typing_and_editing_respect_character_boundaries() {
        let mut input = TextInput::new();
        input.begin("");
        input.edit(key('a'));
        input.edit(key('é'));
        input.edit(key('b'));
        assert_eq!(input.text(), "aéb");

        input.edit(Key::plain(KeyKind::Left));
        input.edit(Key::plain(KeyKind::Left));
        input.edit(Key::plain(KeyKind::Backspace));
        assert_eq!(input.text(), "éb");
        assert_eq!(input.cursor(), 0);

        input.edit(Key::plain(KeyKind::End));
        input.edit(Key::plain(KeyKind::Delete));
        assert_eq!(input.text(), "éb");
    }

    #[test]
    fn history_walks_back_to_the_draft() {
        let mut input = TextInput::new();
        input.remember("play");
        input.remember("seek 1:00");
        input.begin("half");
        input.edit(Key::plain(KeyKind::Up));
        assert_eq!(input.text(), "seek 1:00");
        input.edit(Key::plain(KeyKind::Up));
        assert_eq!(input.text(), "play");
        input.edit(Key::plain(KeyKind::Down));
        assert_eq!(input.text(), "seek 1:00");
        input.edit(Key::plain(KeyKind::Down));
        assert_eq!(input.text(), "half");
    }
}
