# ADR-0001: mpv, run as a subprocess, is the playback engine

- Status: accepted
- Date: 2026-11-06

## Context

The legacy app plays audio/video through GStreamer (`imagesink.set_window_handle`)
on Linux/X11 only. The rewrite needs accurate seeks (absolute+exact), variable
speed with pitch correction, broad format coverage and cross-platform support.
Two routes were available: link `libmpv`, or drive an `mpv` subprocess over its
JSON IPC socket.

## Decision

Stenora launches mpv as a subprocess with `--idle --no-video
--input-ipc-server=<path>` and `--audio-pitch-correction=yes`.

- The engine observes `time-pos`, `duration`, `pause`, `speed`, `volume`,
  `mute` and `end-file`, and issues `loadfile`, `seek … absolute+exact`,
  `set pause`, `set speed` and `set volume`.
- The IPC socket lives in the per-OS runtime directory with a process-specific
  name; stale sockets and orphaned mpv processes are cleaned up on exit and on
  panic.
- The player is reached through a `Player` trait; a `FakePlayer` drives
  deterministic tests.
- mpv is a documented runtime dependency, not a bundled/linked one.

## Consequences

- Builds stay simple and the licence position is unchanged (no LGPL-in-vendor
  questions, no GStreamer on the link line).
- Requires the mpv binary at runtime; a missing binary must produce one clear
  error and a non-zero exit code, not a panic.
- Windows and macOS playback work without OS-specific media code.
- Video is not rendered in the TUI. Enabling video later means telling mpv to
  open its own window over IPC; no X11 embedding is required.
- EQ and filter presets become an mpv `af`/`lavfi` chain rather than LADSPA.
- Subprocess + IPC adds a small hop for commands; acceptable for seek/jump
  work, and covered by latency measurement in the player tickets.
