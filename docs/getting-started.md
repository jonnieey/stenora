# Getting started

Stenora is a single, cross-platform Rust binary for keyboard-first transcription. It plays audio through [mpv](https://mpv.io/), works with a USB foot pedal and a LibreOffice extension, and supports job database and timestamp conventions compatible with existing FS3-style transcription workflows.

Credit: [FS3 (footswitch3)](https://sourceforge.net/projects/footswitch3/) by RolfofSaxony is a key reference for this project.

This page is the shortest path from a fresh checkout to a playing file. Everything here assumes Linux; the binary itself is portable, but the foot pedal backend and the `ffmpeg`/`sox` helpers described later are Linux-oriented.

## Prerequisites

| Tool | Needed for | Check |
| --- | --- | --- |
| Rust toolchain (≥ 1.85) | Building | `cargo --version` |
| `mpv` on `PATH` | All playback (`play`, `serve`, `tui`) | `mpv --version` |
| `ffmpeg` | Silence detection, waveform peaks in the TUI | `ffmpeg -version` |
| `sox` | `silence-reduce` (writing a shortened copy) | `sox --version` |
| `sqlite3` (optional) | Inspecting the database by hand | `sqlite3 --version` |
| LibreOffice Writer (optional) | Timestamps, speakers, document linking, monitored logging | `lowriter --version` |
| USB foot pedal (optional) | Renumbered-device auto-detection, pedal bindings | — |

If `mpv` is missing, `play`/`serve`/`tui` print one clear error and exit non-zero; nothing is installed automatically. You can point at a non-`PATH` binary with `--mpv /opt/mpv/bin/mpv`.

## Build and first run

From the repository root:

```sh
cargo build
cargo test
./target/release/stenora --version   # after `cargo build --release`
```

On first run Stenora creates three commented skeleton config files and an empty database — see [Configuration](configuration.md) for where they live and when to edit them. Materialising every default key is optional:

```sh
stenora config init    # writes missing default keys, preserving your edits
stenora config check   # report unknown keys / wrong types / out-of-range values
stenora config show    # effective values, each tagged [file] or [default]
```

## Pick a surface

Three commands play the same file through the same engine and the same action vocabulary, so anything you can do on one you can do on the others:

| Command | Shape | Use when |
| --- | --- | --- |
| `stenora play FILE` | Foreground REPL, human lines, `stenora> ` prompt | Learning, one-off sessions, scripting by hand |
| `stenora serve FILE` | One JSON event per line on stdout; reads the same action lines from stdin | Piping into a script, GUI glue, automated checks |
| `stenora tui [FILE]` | Full-screen terminal UI with panes, modes, mouse | Everyday transcription (recommended) |

```sh
stenora play interview.flac            # playback starts immediately
stenora serve interview.flac           # {"event":"file","path":"interview.flac"} ...
stenora tui interview.flac             # add a file, or run bare: `stenora tui`
```

All three also start the LibreOffice protocol listener and the foot pedal reader if available — a missing pedal or a taken protocol port is a warning, never a fatal error.

## Stateless commands (no audio, no mpv)

These never start playback, so they are safe on a machine without `mpv`:

```sh
stenora ts --at 1:02:03.456 --type standard     # check one timestamp
stenora db list                                  # jobs, statuses, statistics
stenora queue list                               # the job queue
stenora client list                              # stamp-context clients
stenora config show                              # effective settings
stenora generate-oxt stenora.oxt                # write the standalone LibreOffice extension
```

## A five-minute first session

```sh
stenora tui interview.flac
```

- `space` toggles play/pause; `h`/`l` jump back/forward; `[`/`]` step between detected silences (once detected).
- `t` inserts a standard timestamp in the Writer document via the extension (if installed and listening); `u` is unclear; `T b` is a bookmark.
- `enter` on a queue/recent row opens it; `e` opens the keyboard file browser; `?` shows every key, mode and command.
- `:` opens the command line (`:seek 12:30`, `:rate 1.5`, `:eq preset Telephone`, …).
- `q` / `Esc` / `Ctrl+C` quit and restore your terminal.

> **Next:** [Configuration](configuration.md) — where everything lives, and how `[file]` vs `[default]` works.
