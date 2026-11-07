# ADR-0003: One binary, `clap` subcommands, cargo-dist for releases

- Status: accepted
- Date: 2026-11-06

## Context

Footswitch3 ships as a dozen system packages plus a LibreOffice extension,
Python dependencies and system tools — a heavy install surface. Stenora's
premise is a single, self-contained binary that carries the CLI, the TUI and
the LibreOffice protocol listener, with mpv and ffmpeg as documented runtime
dependencies.

## Decision

Stenora is one Cargo package producing one binary, `stenora`.

- All functionality is exposed through `clap` subcommands. `stenora tui` and
  `stenora serve` own sessions; all other subcommands are stateless and exit.
- No daemon, no auto-attach, no background service: one process per
  invocation; the IPC socket name is process-specific.
- Distribution via `cargo-dist`; release archives carry the binary, the
  licence (`LICENSE`, `copyright`), third-party notices, the LibreOffice
  extension (`footswitch3.oxt`), the udev/hwdb rules and the shell completions.
- Module structure stays a single Cargo package (`config`, `store`, `action`,
  `engine`, `player`, `pedal`, `proto`, `macros`, `tui`, `session`, `cli`);
  `action` is the domain verb vocabulary and `session` is the foreground
  driver shared by `play` and `serve`. Splitting into crates is allowed only if
  compile times demand it.
- mpv and ffmpeg are documented runtime dependencies, never vendored.

## Consequences

- One artefact to download, verify and install; reproducing a release from a
  clean checkout is a single `cargo-dist` run.
- Long-running state cannot hide in a daemon; every surface is a
  `Command → Event` path through the engine, which keeps the module boundary
  honest.
- Licence bundling is simple: the binary is GPL-3.0-or-later plus notices.
- Native package managers (deb, rpm, brew) are not built in 1.0.0; users
  install from the release archive. Accepted as a 1.0.0 scope cut.
- Static vs dynamic linking of SQLite: `rusqlite`'s bundled SQLite keeps the
  binary self-contained; no system libsqlite dependency.
