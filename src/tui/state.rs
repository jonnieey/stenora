//! Navigation state shared by the renderer, the keymap and the command line.
//!
//! The reference interface has four global tabs and three workspace panes.
//! Only the pane enums live here so that `keymap` can name screen actions
//! without depending on the whole application state.

/// The four global tabs in the header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GlobalTab {
    Transcription,
    Files,
    Settings,
    About,
}

impl GlobalTab {
    pub const ALL: [Self; 4] = [
        Self::Transcription,
        Self::Files,
        Self::Settings,
        Self::About,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Transcription => "Transcription",
            Self::Files => "Files",
            Self::Settings => "Settings",
            Self::About => "About",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Transcription => "transcription",
            Self::Files => "files",
            Self::Settings => "settings",
            Self::About => "about",
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::Transcription => 0,
            Self::Files => 1,
            Self::Settings => 2,
            Self::About => 3,
        }
    }

    pub fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }

    pub fn previous(self) -> Self {
        Self::ALL[(self.index() + Self::ALL.len() - 1) % Self::ALL.len()]
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "transcription" | "transcript" | "1" => Some(Self::Transcription),
            "files" | "file" | "2" => Some(Self::Files),
            "settings" | "config" | "3" => Some(Self::Settings),
            "about" | "4" => Some(Self::About),
            _ => None,
        }
    }
}

impl Default for GlobalTab {
    fn default() -> Self {
        Self::Transcription
    }
}

/// The workspace panes. `Status` owns the Status / Queue / Log sub-tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PaneId {
    Status,
    Recent,
}

impl PaneId {
    pub const ALL: [Self; 2] = [Self::Status, Self::Recent];
    /// Order used by Tab / Shift+Tab.
    pub const FOCUS_ORDER: [Self; 2] = [Self::Status, Self::Recent];

    pub fn title(self) -> &'static str {
        match self {
            Self::Status => "Status",
            Self::Recent => "Recent",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Recent => "recent",
        }
    }

    /// The short label used in the footer and log messages.
    pub fn label(self) -> &'static str {
        self.as_str()
    }

    pub fn index(self) -> usize {
        match self {
            Self::Status => 0,
            Self::Recent => 1,
        }
    }

    pub fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }

    pub fn previous(self) -> Self {
        Self::ALL[(self.index() + Self::ALL.len() - 1) % Self::ALL.len()]
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "status" => Some(Self::Status),
            "recent" | "files" => Some(Self::Recent),
            _ => None,
        }
    }
}

/// The sub-tabs inside the Status pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum UtilTab {
    Status,
    Queue,
    Silences,
    Log,
}

impl UtilTab {
    pub const ALL: [Self; 4] = [Self::Status, Self::Queue, Self::Silences, Self::Log];

    pub fn title(self) -> &'static str {
        match self {
            Self::Status => "Status",
            Self::Queue => "Queue",
            Self::Silences => "Silences",
            Self::Log => "Log",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Queue => "queue",
            Self::Silences => "silences",
            Self::Log => "log",
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::Status => 0,
            Self::Queue => 1,
            Self::Silences => 2,
            Self::Log => 3,
        }
    }

    pub fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }

    pub fn previous(self) -> Self {
        Self::ALL[(self.index() + Self::ALL.len() - 1) % Self::ALL.len()]
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "status" => Some(Self::Status),
            "queue" => Some(Self::Queue),
            "silences" | "silence" => Some(Self::Silences),
            "log" | "messages" => Some(Self::Log),
            _ => None,
        }
    }
}

/// Per-pane visibility and collapse state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaneState {
    pub visible: bool,
    pub collapsed: bool,
}

impl PaneState {
    pub const fn visible() -> Self {
        Self {
            visible: true,
            collapsed: false,
        }
    }

    pub const fn hidden() -> Self {
        Self {
            visible: false,
            collapsed: false,
        }
    }
}

impl Default for PaneState {
    fn default() -> Self {
        Self::visible()
    }
}
