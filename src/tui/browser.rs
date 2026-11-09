//! A keyboard-only file browser.
//!
//! The browser is a value, not a terminal widget: it reads directories through
//! `std::fs` and exposes navigation as ordinary methods, so the event loop and
//! the snapshot renderer use exactly the same state.

use std::fs;
use std::path::{Path, PathBuf};

/// One visible directory entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserEntry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
}

/// What activating the selection did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserActivation {
    /// The selection was a directory and the browser moved into it.
    Navigated,
    /// The selection was a file, which the caller should open.
    Selected(PathBuf),
}

/// Directory listing and selection state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileBrowser {
    pub directory: PathBuf,
    pub entries: Vec<BrowserEntry>,
    pub selected: usize,
    pub show_hidden: bool,
    pub error: Option<String>,
}

impl FileBrowser {
    /// Open the browser at `directory`, or the nearest existing ancestor.
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        let mut browser = Self {
            directory: PathBuf::new(),
            entries: Vec::new(),
            selected: 0,
            show_hidden: false,
            error: None,
        };
        browser.set_directory(nearest_directory(&directory.into()));
        browser
    }

    /// Open at the parent of the current file, or the home directory.
    pub fn for_current_file(file: Option<&Path>) -> Self {
        Self::for_current_file_starting_at(file, None)
    }

    /// Open at the parent of the current file, else `start_dir` (the
    /// Writer document's folder when launched via LibreOffice's `StenoraStart`),
    /// else the working directory, else the home directory.
    pub fn for_current_file_starting_at(
        file: Option<&Path>,
        start_dir: Option<&Path>,
    ) -> Self {
        let directory = file
            .and_then(Path::parent)
            .filter(|parent| parent.is_dir())
            .map(Path::to_path_buf)
            .or_else(|| start_dir.filter(|dir| dir.is_dir()).map(Path::to_path_buf))
            .or_else(|| std::env::current_dir().ok().filter(|dir| dir.is_dir()))
            .or_else(home_directory)
            .unwrap_or_else(|| PathBuf::from("."));
        Self::new(directory)
    }

    /// Re-read the current directory.
    pub fn refresh(&mut self) {
        self.set_directory(self.directory.clone());
    }

    /// Change directory and select the first entry.
    pub fn set_directory(&mut self, directory: PathBuf) {
        self.directory = directory;
        self.selected = 0;
        self.error = None;
        let read = match fs::read_dir(&self.directory) {
            Ok(read) => read,
            Err(error) => {
                self.entries.clear();
                self.error = Some(format!("cannot read {}: {error}", self.directory.display()));
                return;
            }
        };

        let mut entries = Vec::new();
        for entry in read {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    self.error = Some(format!("cannot read an entry: {error}"));
                    continue;
                }
            };
            let name = entry.file_name().to_string_lossy().to_string();
            if !self.show_hidden && name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            let is_dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
            entries.push(BrowserEntry { name, path, is_dir });
        }
        entries.sort_by(|left, right| {
            right
                .is_dir
                .cmp(&left.is_dir)
                .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
        });
        self.entries = entries;
    }

    /// Move up one entry, stopping at the first.
    pub fn move_up(&mut self) {
        self.selected = self.selected.saturating_sub(1);
    }

    /// Move down one entry, stopping at the last.
    pub fn move_down(&mut self) {
        if self.selected + 1 < self.entries.len() {
            self.selected += 1;
        }
    }

    /// Move by a signed number of rows for a mouse wheel or page key.
    pub fn move_by(&mut self, delta: isize) {
        if self.entries.is_empty() {
            return;
        }
        let last = self.entries.len() - 1;
        let selected = self.selected as isize + delta;
        self.selected = selected.clamp(0, last as isize) as usize;
    }

    /// Select the first entry.
    pub fn top(&mut self) {
        self.selected = 0;
    }

    /// Select the last entry.
    pub fn bottom(&mut self) {
        self.selected = self.entries.len().saturating_sub(1);
    }

    /// Move to the parent directory, stopping at the filesystem root.
    pub fn parent(&mut self) {
        if let Some(parent) = self.directory.parent() {
            if parent != self.directory {
                let previous = self.directory.clone();
                self.set_directory(parent.to_path_buf());
                self.select_nearest(&previous);
            }
        }
    }

    /// Toggle dotfiles and re-read the listing.
    pub fn toggle_hidden(&mut self) {
        self.show_hidden = !self.show_hidden;
        self.refresh();
    }

    /// The selected entry, if the listing is not empty.
    pub fn selected_entry(&self) -> Option<&BrowserEntry> {
        self.entries.get(self.selected)
    }

    /// Activate the selection: enter a directory or return the chosen file.
    pub fn activate(&mut self) -> Option<BrowserActivation> {
        let entry = self.selected_entry()?.clone();
        if entry.is_dir {
            self.set_directory(entry.path);
            Some(BrowserActivation::Navigated)
        } else {
            Some(BrowserActivation::Selected(entry.path))
        }
    }

    /// The first row visible in a list of `height` rows, keeping the selection
    /// in view.
    pub fn window_start(&self, height: usize) -> usize {
        window_start(self.selected, self.entries.len(), height)
    }

    fn select_nearest(&mut self, path: &Path) {
        if let Some(index) = self.entries.iter().position(|entry| entry.path == path) {
            self.selected = index;
        }
    }
}

/// First visible index for a selection kept inside a window.
pub(crate) fn window_start(selected: usize, len: usize, height: usize) -> usize {
    if height == 0 || len <= height {
        return 0;
    }
    let selected = selected.min(len - 1);
    let start = selected.saturating_sub(height - 1);
    start.min(len - height)
}

fn nearest_directory(path: &Path) -> PathBuf {
    let mut candidate = path.to_path_buf();
    loop {
        if candidate.is_dir() {
            return candidate;
        }
        match candidate.parent() {
            Some(parent) if parent != candidate => candidate = parent.to_path_buf(),
            _ => return PathBuf::from("."),
        }
    }
}

fn home_directory() -> Option<PathBuf> {
    // `HOME` is used on Unix and `USERPROFILE` on Windows; no configuration
    // or directory crate is needed for the browser's fallback start point.
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|home| home.is_dir())
}

/// Expand a leading `~` so `:browse ~/audio` works.
pub fn expand_path(text: &str) -> PathBuf {
    if text == "~" {
        return home_directory().unwrap_or_else(|| PathBuf::from("~"));
    }
    if let Some(rest) = text.strip_prefix("~/") {
        if let Some(home) = home_directory() {
            return home.join(rest);
        }
    }
    PathBuf::from(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};

    #[test]
    fn directories_sort_before_files_and_navigation_stops_at_the_edges() {
        let directory = tempfile::tempdir().expect("temp");
        fs::create_dir(directory.path().join("z-dir")).expect("dir");
        File::create(directory.path().join("a-file")).expect("file");
        File::create(directory.path().join("b-file")).expect("file");

        let mut browser = FileBrowser::new(directory.path());
        assert!(browser.error.is_none(), "{:?}", browser.error);
        let names: Vec<&str> = browser
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(names, ["z-dir", "a-file", "b-file"]);

        browser.move_up();
        assert_eq!(browser.selected, 0);
        browser.bottom();
        assert_eq!(browser.selected, 2);
        browser.move_down();
        assert_eq!(browser.selected, 2);
    }

    #[test]
    fn activating_a_directory_moves_into_it_and_a_file_is_selected() {
        let directory = tempfile::tempdir().expect("temp");
        fs::create_dir(directory.path().join("inner")).expect("dir");
        File::create(directory.path().join("take.flac")).expect("file");

        let mut browser = FileBrowser::new(directory.path());
        assert_eq!(browser.activate(), Some(BrowserActivation::Navigated));
        assert_eq!(browser.directory, directory.path().join("inner"));

        browser.parent();
        browser.bottom();
        let selected = browser.activate().expect("activation");
        assert_eq!(
            selected,
            BrowserActivation::Selected(directory.path().join("take.flac"))
        );
    }

    #[test]
    fn hidden_files_are_toggled() {
        let directory = tempfile::tempdir().expect("temp");
        File::create(directory.path().join(".secret")).expect("file");
        File::create(directory.path().join("shown")).expect("file");

        let mut browser = FileBrowser::new(directory.path());
        assert_eq!(browser.entries.len(), 1);
        browser.toggle_hidden();
        assert_eq!(browser.entries.len(), 2);
    }

    #[test]
    fn the_window_keeps_the_selection_visible() {
        assert_eq!(window_start(0, 10, 4), 0);
        assert_eq!(window_start(5, 10, 4), 2);
        assert_eq!(window_start(9, 10, 4), 6);
        assert_eq!(window_start(3, 3, 4), 0);
        assert_eq!(window_start(3, 3, 0), 0);
    }
}
