# ADR-0002: ratatui + crossterm for the terminal interface

- Status: accepted
- Date: 2026-11-06

## Context

The legacy UI is a mouse- and menu-heavy wxPython window: one hand on a
pedal, two on a keyboard, and menus/dialogs interrupt the transcription loop.
Stenora's primary surface is a keyboard-first, vim-modal interface; a
keyboard-driven mouse layer is optional. The interface must render on Linux
(and later Windows/macOS) terminals without a GUI toolkit.

## Decision

The TUI is built on [ratatui](https://ratatui.rs/) with
[crossterm](https://github.com/crossterm-rs/crossterm).

- Modes: Normal, Command, Search, Insert, Visual. Vim bindings by default; a
  `classic` preset reproduces the historical F1–F10 behaviour.
- Prefix keys, numeric counts and a which-key hint bar are supported.
- No async runtime: playback and pedal run on their own threads and
  communicate with the engine over channels; the TUI polls engine events on a
  timer.
- Mouse support is additive and can be disabled at runtime so terminal text
  selection always works.
- No modal dialogs: errors and notices go to a status line and a scrollable
  log pane.
- Rendering is snapshot-tested with ratatui's test backend.

## Consequences

- The whole interface is scriptable and testable headlessly.
- No dependency on wx, GTK, X11 or a display server — the X11 stack that made
  the legacy Linux-only restriction is not present.
- Running under tmux/screen over SSH is supported for free.
- The TUI is a terminal application: window focus following, rich widgets or
  IME handling are limited to what the terminal offers. Accepted.
- Accessibility tooling for terminals is thinner than for native GUIs; the
  keyboard-first design is the mitigation.
