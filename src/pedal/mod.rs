//! Foot pedal input.
//!
//! The pedal is an evdev key device. A reader thread turns kernel events into
//! [`PedalEvent`]s; [`PedalBindings`] resolves each event against the same
//! [`Action`] vocabulary the keyboard and command line
//! use. The engine drains a [`PedalSource`] on every poll, so no playback path
//! exists outside the single dispatcher.
//!
//! Linux is the only backend in 1.0.0. The traits and the decoder are
//! platform-neutral and are exercised with a scripted source; see
//! `docs/pedal.md` for the device resolution rules and the classic hold modes.

use std::collections::BTreeMap;
use std::fmt;

use crate::action::{parse_action, Action, ActionDefaults};
use crate::config::{PedalClassic, PedalConfig};

#[cfg(target_os = "linux")]
pub mod linux;

/// Keyboard modifiers held while a pedal was pressed.
///
/// The reference implementation queried the X11 keyboard state at pedal-event
/// time; the Linux backend does the same with `EVIOCGKEY` on the keyboards it
/// can read. A combination of modifiers is represented as a bit set so a
/// future binding can use `ctrl+shift+BTN_0` without a new type.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Modifiers {
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
}

impl Modifiers {
    pub const NONE: Self = Self {
        alt: false,
        ctrl: false,
        shift: false,
    };

    /// A stable bit mask for binding lookup: Alt = 1, Ctrl = 2, Shift = 4.
    pub fn mask(self) -> u8 {
        let mut mask = 0;
        if self.alt {
            mask |= 1;
        }
        if self.ctrl {
            mask |= 2;
        }
        if self.shift {
            mask |= 4;
        }
        mask
    }

    pub fn count(self) -> u32 {
        self.mask().count_ones()
    }

    /// Parse the modifier part of a binding key such as `ctrl+shift`.
    fn from_prefix(prefix: &str) -> Result<Self, ModifierError> {
        let mut modifiers = Self::NONE;
        for name in prefix.split('+') {
            match name.to_ascii_lowercase().as_str() {
                "" => continue,
                "alt" => modifiers.alt = true,
                "ctrl" | "control" => modifiers.ctrl = true,
                "shift" | "shft" => modifiers.shift = true,
                other => return Err(ModifierError(other.to_string())),
            }
        }
        Ok(modifiers)
    }
}

/// One physical pedal transition.
///
/// The decoders keep presses and (in the classic modes) releases; the kernel's
/// auto-repeat value is filtered before a [`PedalEvent`] is produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PedalTransition {
    Up,
    Down,
}

/// One decoded pedal event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PedalEvent {
    /// The evdev key name, for example `BTN_0` or `KEY_F13`.
    pub key: String,
    pub transition: PedalTransition,
    pub modifiers: Modifiers,
}

/// What a pedal source produced since the previous poll.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PedalInput {
    /// A key transition, ready to resolve against the pedal bindings.
    Event(PedalEvent),
    /// A non-fatal problem: a disconnection, an unreadable device or an
    /// unknown key. The session continues without a pedal.
    Notice(String),
}

/// Something the engine can poll for pedal input.
pub trait PedalSource {
    /// Drain everything observed since the previous call. Never blocks.
    fn poll(&mut self) -> Vec<PedalInput>;
}

/// A source whose events are supplied by a test or another driver.
#[derive(Debug, Default)]
pub struct ScriptedPedal {
    queue: Vec<PedalInput>,
}

impl ScriptedPedal {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, input: PedalInput) {
        self.queue.push(input);
    }

    pub fn press(&mut self, key: &str, modifiers: Modifiers) {
        self.push(PedalInput::Event(PedalEvent {
            key: key.to_string(),
            transition: PedalTransition::Down,
            modifiers,
        }));
    }

    pub fn release(&mut self, key: &str, modifiers: Modifiers) {
        self.push(PedalInput::Event(PedalEvent {
            key: key.to_string(),
            transition: PedalTransition::Up,
            modifiers,
        }));
    }

    pub fn notice(&mut self, message: impl Into<String>) {
        self.push(PedalInput::Notice(message.into()));
    }
}

impl PedalSource for ScriptedPedal {
    fn poll(&mut self) -> Vec<PedalInput> {
        std::mem::take(&mut self.queue)
    }
}

/// What the engine should do with one pedal event.
#[derive(Debug, Clone, PartialEq)]
pub enum PedalAction {
    /// Dispatch this action through the one engine dispatcher.
    Action(Action),
    /// The event is deliberately swallowed (a release outside the classic
    /// modes, or a classic-mode edge that must not act).
    Ignored,
    /// A modifier combination that the reference treats as deactivated
    /// (`9`). It is silent: the key exists, but this alternate does not.
    Deactivated,
    /// The key has no binding; the session reports it once and continues.
    Unbound,
}

/// A binding table parsed from `[pedal]` in `keybind.toml`.
///
/// Flat keys are the base pedal bindings. A modifier combination is written
/// as a quoted key with the modifiers before the evdev name:
///
/// ```toml
/// [pedal]
/// BTN_0 = "jump-back"
/// "alt+BTN_0" = "play-pause"
/// "ctrl+shift+BTN_0" = "mute"
/// ```
///
/// A modifier with no matching binding is *deactivated*, exactly like the
/// reference's `ALT_PEDAL_1 = 9`; it does not silently fall back to the base
/// action. Two or more modifiers pressed together fall back to the base
/// action, matching the reference's override-mask behaviour.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PedalBindings {
    entries: BTreeMap<(u8, String), Action>,
}

impl PedalBindings {
    /// Parse a `[pedal]` table. Invalid entries are reported and skipped so a
    /// single typo cannot take the session down.
    pub fn parse(
        bindings: &BTreeMap<String, String>,
        defaults: &ActionDefaults,
    ) -> (Self, Vec<BindingIssue>) {
        let mut entries = BTreeMap::new();
        let mut issues = Vec::new();

        for (spelling, action) in bindings {
            if action.trim().is_empty() {
                // An empty action is an explicit "deactivated" binding.
                continue;
            }

            let (modifiers, key) = match split_binding_key(spelling) {
                Ok(parts) => parts,
                Err(issue) => {
                    issues.push(issue);
                    continue;
                }
            };

            match parse_action(action, defaults) {
                Ok(action) => {
                    entries.insert((modifiers.mask(), key.to_string()), action);
                }
                Err(error) => issues.push(BindingIssue {
                    binding: spelling.clone(),
                    message: error.to_string(),
                }),
            }
        }

        (Self { entries }, issues)
    }

    /// The action bound to a key with no modifiers held.
    pub fn base_action(&self, key: &str) -> Option<Action> {
        self.entries.get(&(0, key.to_string())).cloned()
    }

    /// Resolve an event's key and modifiers.
    ///
    /// A single modifier must have an exact binding or be deactivated. A
    /// combination with at least two modifiers falls back to the base action,
    /// because the reference only ever configured one-modifier alternates.
    pub fn action(&self, key: &str, modifiers: Modifiers) -> Option<Action> {
        let mask = modifiers.mask();
        if let Some(action) = self.entries.get(&(mask, key.to_string())) {
            return Some(action.clone());
        }
        if mask == 0 || modifiers.count() > 1 {
            return self.entries.get(&(0, key.to_string())).cloned();
        }
        None
    }

    /// Whether any binding (base or modifier) mentions this key.
    pub fn has_key(&self, key: &str) -> bool {
        self.entries.keys().any(|(_, bound)| bound.as_str() == key)
    }
}

/// An invalid `[pedal]` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingIssue {
    pub binding: String,
    pub message: String,
}

impl fmt::Display for BindingIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ignoring pedal binding {:?}: {}",
            self.binding, self.message
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ModifierError(String);

fn split_binding_key(spelling: &str) -> Result<(Modifiers, &str), BindingIssue> {
    let (prefix, key) = match spelling.rsplit_once('+') {
        Some((prefix, key)) => (Some(prefix), key),
        None => (None, spelling),
    };
    let key = key.trim();
    if key.is_empty() {
        return Err(BindingIssue {
            binding: spelling.to_string(),
            message: "the binding has no evdev key name".to_string(),
        });
    }

    let modifiers = match prefix {
        Some(prefix) => Modifiers::from_prefix(prefix).map_err(|error| BindingIssue {
            binding: spelling.to_string(),
            message: format!("unknown modifier {:?}; use alt, ctrl or shift", error.0),
        })?,
        None => Modifiers::NONE,
    };

    Ok((modifiers, key))
}

/// The engine-side pedal policy: bindings, classic mode and the play/pause
/// pedal special case.
#[derive(Debug, Clone)]
pub struct PedalController {
    bindings: PedalBindings,
    classic: PedalClassic,
    play_pause_key: Option<String>,
    keys: [String; 4],
}

impl PedalController {
    /// Build a controller from the configured bindings and `pedal.key_1..4`.
    ///
    /// The first of the three primary pedal codes bound to `play-pause` is
    /// the reference's `PlayPauseButton`. Without one the classic modes
    /// cannot work, so they are disabled with a notice rather than silently
    /// doing nothing.
    pub fn new(
        bindings: PedalBindings,
        classic: PedalClassic,
        pedal_keys: [&str; 4],
    ) -> (Self, Vec<String>) {
        let mut notices = Vec::new();
        let play_pause_key = pedal_keys
            .iter()
            .take(3)
            .find(|key| bindings.base_action(key) == Some(Action::PlayPause))
            .map(|key| key.to_string());

        let mut classic = classic;
        if classic != PedalClassic::Off && play_pause_key.is_none() {
            notices.push(
                "classic pedal mode is disabled because no primary pedal is bound to \
                 `play-pause`; check `pedal.key_1..3` and `[pedal]` in keybind.toml"
                    .to_string(),
            );
            classic = PedalClassic::Off;
        }

        (
            Self {
                bindings,
                classic,
                play_pause_key,
                keys: pedal_keys.map(str::to_string),
            },
            notices,
        )
    }

    pub fn classic(&self) -> PedalClassic {
        self.classic
    }

    /// The configured key for a zero-based pedal slot (`pedal1` is slot 0).
    pub fn key(&self, index: usize) -> Option<&str> {
        self.keys
            .get(index)
            .map(String::as_str)
            .filter(|key| !key.is_empty())
    }

    pub fn play_pause_key(&self) -> Option<&str> {
        self.play_pause_key.as_deref()
    }

    /// Resolve one event. `playing` and `paused` are the engine's current
    /// transport state; they only matter for the classic hold modes.
    pub fn action_for(&self, event: &PedalEvent, playing: bool, paused: bool) -> PedalAction {
        if self.classic != PedalClassic::Off
            && self.play_pause_key.as_deref() == Some(event.key.as_str())
        {
            let swallowed = match self.classic {
                PedalClassic::HoldToPlay => event.transition == PedalTransition::Down && playing,
                PedalClassic::HoldToPause => event.transition == PedalTransition::Down && paused,
                PedalClassic::Off => false,
            };
            return if swallowed {
                PedalAction::Ignored
            } else {
                PedalAction::Action(Action::PlayPause)
            };
        }

        if event.transition != PedalTransition::Down {
            return PedalAction::Ignored;
        }

        match self.bindings.action(&event.key, event.modifiers) {
            Some(action) => PedalAction::Action(action),
            None if self.bindings.has_key(&event.key) => PedalAction::Deactivated,
            None => PedalAction::Unbound,
        }
    }
}

/// Render the assignment block the `get_pedals` Writer macro displays.
///
/// The reference prints its configured numeric pedal choice; Stenora has one
/// action vocabulary, so each binding is translated to the closest reference
/// label. Unbound slots and single modifiers without a binding are the
/// reference's `*Pedal De-activated*` (choice 9).
pub fn writer_listing(config: &PedalConfig, bindings: &PedalBindings) -> String {
    let device = match config.device.trim() {
        "" | "/dev/input/eventx" | "none" => "No pedal defined".to_string(),
        device => device.to_string(),
    };
    let keys = [&config.key_1, &config.key_2, &config.key_3, &config.key_4];

    let mut text = format!("{:<27}{device}\n\n", "Pedal event Id");
    for (index, key) in keys.iter().enumerate() {
        let label = pedal_label(bindings.action(key, Modifiers::NONE));
        text.push_str(&format!("{:<27}{label}\n", format!("Pedal {}", index + 1)));
    }
    text.push('\n');

    for (prefix, modifiers) in [
        (
            "Alt  + Pedal",
            Modifiers {
                alt: true,
                ..Modifiers::NONE
            },
        ),
        (
            "Ctrl + Pedal",
            Modifiers {
                ctrl: true,
                ..Modifiers::NONE
            },
        ),
        (
            "Shft + Pedal",
            Modifiers {
                shift: true,
                ..Modifiers::NONE
            },
        ),
    ] {
        for (index, key) in keys.iter().take(3).enumerate() {
            let label = pedal_label(bindings.action(key, modifiers));
            text.push_str(&format!(
                "{:<27}{label}\n",
                format!("{prefix} {}", index + 1)
            ));
        }
        if !modifiers.shift {
            text.push('\n');
        }
    }

    text
}

fn pedal_label(action: Option<Action>) -> &'static str {
    match action {
        None => "*Pedal De-activated*",
        Some(Action::PlayPause) => "Play/Pause",
        Some(Action::Pause) => "Pause",
        Some(Action::Jump { by }) if by.as_f64() < 0.0 => "Jump Back",
        Some(Action::Jump { .. }) => "Jump Forward",
        Some(Action::JumpPercent { percent }) if percent < 0.0 => "Jump Back",
        Some(Action::JumpPercent { .. }) => "Jump Forward",
        Some(Action::StepFrame { forward: false }) => "Frame Back",
        Some(Action::StepFrame { forward: true }) => "Frame Forward",
        Some(Action::ToggleZoom) => "Time Zoom",
        Some(Action::SeekStart) => "Seek Start",
        Some(Action::SeekEnd) => "Seek End",
        Some(Action::Seek { position }) if position.as_f64() == 0.0 => "Seek Start",
        Some(Action::Seek { .. }) => "Seek",
        Some(Action::SeekPercent { .. }) => "Seek",
        Some(Action::SetRate { .. }) => "Instant Speed",
        Some(Action::AdjustRate { delta }) if delta > 0.0 => "Speed Up",
        Some(Action::AdjustRate { .. }) => "Speed Down",
        Some(Action::SetVolume { .. }) | Some(Action::AdjustVolume { .. }) => "Volume",
        Some(Action::SetMute { .. }) | Some(Action::ToggleMute) => "Mute",
        Some(Action::SetLoop { .. })
        | Some(Action::MarkLoopStart)
        | Some(Action::MarkLoopEnd)
        | Some(Action::InstantLoop { .. })
        | Some(Action::ClearLoop) => "Instant Loop",
        Some(Action::Play) => "Play",
        Some(Action::Stop) => "Stop",
        Some(Action::MarkFinished) => "Mark Finished",
        Some(Action::DetectSilences { .. }) => "Detect Silences",
        Some(Action::ListSilences) => "List Silences",
        Some(Action::PreviousSilence) => "Previous Silence",
        Some(Action::NextSilence) => "Next Silence",
        Some(Action::JumpToSilence { .. }) => "Jump to Silence",
        Some(Action::SetSilenceJump { .. }) | Some(Action::ToggleSilenceJump) => "Silence Jump",
        Some(Action::ReduceSilences { .. }) => "Reduce Silences",
        Some(Action::SetEqualizer { .. }) | Some(Action::ToggleEqualizer) => "Equaliser",
        Some(Action::SelectEqPreset { .. }) | Some(Action::ListEqPresets) => "Equaliser Preset",
        Some(Action::SetEqGain { .. }) | Some(Action::AdjustEqGain { .. }) => "Equaliser Gain",
        Some(Action::SetEqFilter { .. }) | Some(Action::ToggleEqFilter { .. }) => {
            "Equaliser Filter"
        }
        Some(Action::QueueAdd { .. }) => "Add to Job Queue",
        Some(Action::QueueList) => "Job Queue",
        Some(Action::QueueRemove { .. }) => "Remove from Job Queue",
        Some(Action::QueueClear) => "Clear Job Queue",
        Some(Action::QueueNext) => "Next Job",
        Some(Action::QueuePrevious) => "Previous Job",
        Some(Action::QueuePlay) => "Play Job Queue",
        Some(Action::QueueRandom) => "Random Job Queue",
        Some(Action::DeleteJob { .. }) => "Delete Job",
    }
}

/// Everything the session needs after trying to start a pedal.
pub struct PedalSetup {
    /// `None` when no usable device exists; the session still runs.
    pub source: Option<Box<dyn PedalSource>>,
    pub controller: PedalController,
    /// Human-readable, non-fatal problems encountered while starting up.
    pub notices: Vec<String>,
}

/// Start the platform pedal backend.
///
/// On Linux this resolves the device, builds the bindings and spawns the
/// reader thread. Other platforms keep the same shape and simply report that
/// pedal input is unavailable in 1.0.0.
pub fn start(
    config: &PedalConfig,
    keybinds: &BTreeMap<String, String>,
    defaults: &ActionDefaults,
) -> PedalSetup {
    #[cfg(target_os = "linux")]
    {
        linux::start(config, keybinds, defaults)
    }

    #[cfg(not(target_os = "linux"))]
    {
        let _ = (config, keybinds, defaults);
        let (bindings, issues) = PedalBindings::parse(keybinds, defaults);
        let (controller, mut notices) =
            PedalController::new(bindings, PedalClassic::Off, ["", "", "", ""]);
        notices.extend(issues.iter().map(ToString::to_string));
        notices.push(
            "foot pedal input is not available on this platform in 1.0.0; continuing without a pedal"
                .to_string(),
        );
        PedalSetup {
            source: None,
            controller,
            notices,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defaults() -> ActionDefaults {
        ActionDefaults::new(4.0, 20)
    }

    fn bindings(entries: &[(&str, &str)]) -> PedalBindings {
        let map: BTreeMap<String, String> = entries
            .iter()
            .map(|(key, action)| (key.to_string(), action.to_string()))
            .collect();
        let (bindings, issues) = PedalBindings::parse(&map, &defaults());
        assert!(issues.is_empty(), "{issues:?}");
        bindings
    }

    fn event(key: &str, transition: PedalTransition, modifiers: Modifiers) -> PedalEvent {
        PedalEvent {
            key: key.to_string(),
            transition,
            modifiers,
        }
    }

    fn ctrl() -> Modifiers {
        Modifiers {
            ctrl: true,
            ..Modifiers::NONE
        }
    }

    #[test]
    fn base_bindings_resolve_to_keyboard_actions() {
        let bindings = bindings(&[
            ("BTN_0", "jump-back"),
            ("BTN_1", "play-pause"),
            ("BTN_2", "jump-forward"),
        ]);
        assert_eq!(
            bindings.base_action("BTN_0"),
            Some(Action::Jump {
                by: crate::time::Secs::new(-4.0)
            })
        );
        assert_eq!(bindings.base_action("BTN_1"), Some(Action::PlayPause));
        assert_eq!(
            bindings.base_action("BTN_2"),
            Some(Action::Jump {
                by: crate::time::Secs::new(4.0)
            })
        );
    }

    #[test]
    fn modifier_bindings_select_alternate_actions() {
        let bindings = bindings(&[
            ("BTN_0", "jump-back"),
            ("alt+BTN_0", "play-pause"),
            ("ctrl+BTN_0", "mute"),
            ("shift+BTN_0", "stop"),
        ]);
        assert_eq!(
            bindings.action(
                "BTN_0",
                Modifiers {
                    alt: true,
                    ..Modifiers::NONE
                }
            ),
            Some(Action::PlayPause)
        );
        assert_eq!(bindings.action("BTN_0", ctrl()), Some(Action::ToggleMute));
        assert_eq!(
            bindings.action(
                "BTN_0",
                Modifiers {
                    shift: true,
                    ..Modifiers::NONE
                }
            ),
            Some(Action::Stop)
        );
    }

    #[test]
    fn a_single_modifier_without_a_binding_is_deactivated() {
        let bindings = bindings(&[("BTN_0", "jump-back")]);
        assert_eq!(bindings.action("BTN_0", ctrl()), None);

        let (controller, _) =
            PedalController::new(bindings, PedalClassic::Off, ["BTN_0", "", "", ""]);
        assert_eq!(
            controller.action_for(
                &event(
                    "BTN_0",
                    PedalTransition::Down,
                    Modifiers {
                        ctrl: true,
                        ..Modifiers::NONE
                    }
                ),
                true,
                false
            ),
            PedalAction::Deactivated
        );
    }

    #[test]
    fn combined_modifiers_fall_back_to_the_base_action_like_the_reference() {
        let bindings = bindings(&[("BTN_0", "jump-back")]);
        assert_eq!(
            bindings.action(
                "BTN_0",
                Modifiers {
                    alt: true,
                    ctrl: true,
                    shift: false
                }
            ),
            Some(Action::Jump {
                by: crate::time::Secs::new(-4.0)
            })
        );
    }

    #[test]
    fn an_exact_combination_binding_wins() {
        let bindings = bindings(&[("BTN_3", "stop"), ("ctrl+shift+BTN_3", "mute")]);
        assert_eq!(
            bindings.action(
                "BTN_3",
                Modifiers {
                    ctrl: true,
                    shift: true,
                    alt: false
                }
            ),
            Some(Action::ToggleMute)
        );
    }

    #[test]
    fn invalid_bindings_are_reported_and_skipped() {
        let map: BTreeMap<String, String> = [
            ("BTN_0".to_string(), "wobble".to_string()),
            ("hyper+BTN_1".to_string(), "play".to_string()),
            ("BTN_2".to_string(), "stop".to_string()),
        ]
        .into_iter()
        .collect();
        let (bindings, issues) = PedalBindings::parse(&map, &defaults());
        assert_eq!(issues.len(), 2, "{issues:?}");
        assert!(issues.iter().any(|issue| issue.binding == "BTN_0"));
        assert!(issues.iter().any(|issue| issue.binding == "hyper+BTN_1"));
        assert_eq!(bindings.base_action("BTN_2"), Some(Action::Stop));
    }

    #[test]
    fn empty_action_deactivates_a_pedal() {
        let bindings = bindings(&[("BTN_3", "")]);
        assert_eq!(bindings.base_action("BTN_3"), None);
    }

    #[test]
    fn classic_hold_to_play_plays_on_down_and_pauses_on_up() {
        let bindings = bindings(&[("BTN_1", "play-pause")]);
        let (controller, notices) =
            PedalController::new(bindings, PedalClassic::HoldToPlay, ["BTN_1", "", "", ""]);
        assert!(notices.is_empty(), "{notices:?}");

        assert_eq!(
            controller.action_for(
                &event("BTN_1", PedalTransition::Down, Modifiers::NONE),
                false,
                true
            ),
            PedalAction::Action(Action::PlayPause)
        );
        assert_eq!(
            controller.action_for(
                &event("BTN_1", PedalTransition::Down, Modifiers::NONE),
                true,
                false
            ),
            PedalAction::Ignored
        );
        assert_eq!(
            controller.action_for(
                &event("BTN_1", PedalTransition::Up, Modifiers::NONE),
                true,
                false
            ),
            PedalAction::Action(Action::PlayPause)
        );
    }

    #[test]
    fn classic_hold_to_pause_pauses_on_down_and_resumes_on_up() {
        let bindings = bindings(&[("BTN_1", "play-pause")]);
        let (controller, notices) =
            PedalController::new(bindings, PedalClassic::HoldToPause, ["BTN_1", "", "", ""]);
        assert!(notices.is_empty(), "{notices:?}");

        assert_eq!(
            controller.action_for(
                &event("BTN_1", PedalTransition::Down, Modifiers::NONE),
                true,
                false
            ),
            PedalAction::Action(Action::PlayPause)
        );
        assert_eq!(
            controller.action_for(
                &event("BTN_1", PedalTransition::Down, Modifiers::NONE),
                false,
                true
            ),
            PedalAction::Ignored
        );
        assert_eq!(
            controller.action_for(
                &event("BTN_1", PedalTransition::Up, Modifiers::NONE),
                false,
                true
            ),
            PedalAction::Action(Action::PlayPause)
        );
    }

    #[test]
    fn classic_mode_needs_a_play_pause_pedal() {
        let bindings = bindings(&[("BTN_0", "jump-back")]);
        let (controller, notices) =
            PedalController::new(bindings, PedalClassic::HoldToPlay, ["BTN_0", "", "", ""]);
        assert_eq!(controller.classic(), PedalClassic::Off);
        assert_eq!(notices.len(), 1);
        assert!(notices[0].contains("play-pause"), "{notices:?}");
    }

    #[test]
    fn the_play_pause_special_case_only_applies_to_the_primary_play_pause_pedal() {
        let bindings = bindings(&[("BTN_1", "play-pause"), ("BTN_3", "play-pause")]);
        let (controller, notices) = PedalController::new(
            bindings,
            PedalClassic::HoldToPlay,
            ["BTN_1", "", "", "BTN_3"],
        );
        assert!(notices.is_empty(), "{notices:?}");
        assert_eq!(controller.play_pause_key(), Some("BTN_1"));

        assert_eq!(
            controller.action_for(
                &event("BTN_3", PedalTransition::Down, Modifiers::NONE),
                true,
                false
            ),
            PedalAction::Action(Action::PlayPause)
        );
        assert_eq!(
            controller.action_for(
                &event("BTN_3", PedalTransition::Up, Modifiers::NONE),
                true,
                false
            ),
            PedalAction::Ignored
        );
    }

    #[test]
    fn releases_do_nothing_outside_the_classic_modes() {
        let bindings = bindings(&[("BTN_0", "jump-back")]);
        let (controller, _) =
            PedalController::new(bindings, PedalClassic::Off, ["BTN_0", "", "", ""]);
        assert_eq!(
            controller.action_for(
                &event("BTN_0", PedalTransition::Up, Modifiers::NONE),
                true,
                false
            ),
            PedalAction::Ignored
        );
    }

    #[test]
    fn the_writer_listing_matches_the_reference_defaults() {
        let config = PedalConfig {
            device: "/dev/input/eventx".to_string(),
            lock_device: false,
            vpid_lock: String::new(),
            vpid_version: String::new(),
            key_1: "BTN_0".to_string(),
            key_2: "BTN_1".to_string(),
            key_3: "BTN_2".to_string(),
            key_4: "BTN_3".to_string(),
            classic: PedalClassic::Off,
        };
        let bindings = bindings(&[
            ("BTN_0", "jump-back"),
            ("BTN_1", "play-pause"),
            ("BTN_2", "jump-forward"),
        ]);

        assert_eq!(
            writer_listing(&config, &bindings),
            crate::proto::DEFAULT_PEDAL_LISTING
        );
    }

    #[test]
    fn the_writer_listing_reports_configured_modifiers_and_device() {
        let config = PedalConfig {
            device: "/dev/input/event9".to_string(),
            lock_device: false,
            vpid_lock: String::new(),
            vpid_version: String::new(),
            key_1: "BTN_0".to_string(),
            key_2: "BTN_1".to_string(),
            key_3: "BTN_2".to_string(),
            key_4: "BTN_3".to_string(),
            classic: PedalClassic::Off,
        };
        let bindings = bindings(&[("BTN_0", "jump-back"), ("ctrl+BTN_0", "mute")]);

        let listing = writer_listing(&config, &bindings);
        assert!(listing.contains("Pedal event Id             /dev/input/event9"));
        assert!(listing.contains("Ctrl + Pedal 1             Mute"));
        assert!(listing.contains("Pedal 2                    *Pedal De-activated*"));
    }

    #[test]
    fn an_unbound_key_is_reported_not_dispatched() {
        let bindings = bindings(&[("BTN_0", "jump-back")]);
        let (controller, _) =
            PedalController::new(bindings, PedalClassic::Off, ["BTN_0", "", "", ""]);
        assert_eq!(
            controller.action_for(
                &event("BTN_9", PedalTransition::Down, Modifiers::NONE),
                true,
                false
            ),
            PedalAction::Unbound
        );
    }
}
