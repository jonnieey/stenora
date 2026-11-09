# ADR-0004: Per-OS data locations via platform directories

- Status: accepted; amended by ADR-0006 (configured legacy databases)
- Date: 2026-11-06

## Context

The legacy app historically stored settings in `~/stenora`, moved to
`~/.config/stenora` in 8.2.0, kept its SQLite database in `~/stenora/`, and wrote the
foot pedal socket and debug log into the same directory. The rewrite targets
Linux first, then Windows and macOS, and must not read, import or depend on
the user's existing legacy data.

## Decision

All paths come from the platform-directories crate (XDG on Linux, known-folder
resolution on Windows, `~/Library` locations on macOS), never from hard-coded
home-relative paths.

- **Config directory** (`config.toml`, `keybind.toml`, `tui.toml`): per-OS
  config location (Linux: `$XDG_CONFIG_HOME/stenora` or
  `~/.config/stenora`).
- **Data directory**: the database (`stenora.db`), logs, and generated assets,
  per-OS data location (Linux: `$XDG_DATA_HOME/stenora` or
  `~/.local/share/stenora`).
- **Runtime directory**: the mpv IPC socket and any pid/lock files, per-OS
  runtime location (Linux: `$XDG_RUNTIME_DIR/stenora` or a
  process-specific subdirectory of the temp dir as fallback); cleaned up on
  exit and on panic.
- **Logs**: rolling `tracing` log under the data directory (or a per-OS state
  location where one exists), level configurable.

The database is created **fresh** on first run in the data directory. There is
no automatic import of `~/stenora` or the old config directory; a configurable
database path can point at an old database later. A playback session pointed
at such a file upgrades it in place, while inspection commands stay read-only;
see ADR-0006 for that split and its consequences.

Assets (colours, EQ presets, manuals, the extension) ship beside the binary
or into the data directory — never under `/usr/share`.

## Consequences

- Fresh installs are predictable on every supported OS and never disturb
  the legacy app's files.
- The foot pedal socket no longer lands in a user-visible directory.
- One extra crate dependency and a documented table of locations in the
  install docs (release ticket).
- Old data is the user's to migrate manually (export via the old tool or
  query the old database read-only); no wizard is provided. Accepted and
  documented.
