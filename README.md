# Stenora

Stenora is a keyboard-first audio transcription tool written in Rust. It provides a terminal interface (TUI), local playback through mpv, USB foot-pedal support on Linux, silence detection and navigation, an equaliser, job/queue management, and a byte-compatible protocol for controlling playback and inserting timestamps from LibreOffice Writer.

Stenora is inspired by and designed for workflow compatibility with [FS3 (footswitch3)](https://sourceforge.net/projects/footswitch3/) by RolfofSaxony. This project gives credit to FS3 as an important reference for its transcription workflow, pedal-driven control model, and LibreOffice integration approach.

This repository is in active development. Implemented features include the timestamp formatter and `ts --at`, configuration files, style resolution, local playback (`play` and `serve`), silence detection/navigation/reduction, the 15-band equaliser and filters, Linux foot-pedal input, the job/recent database, the job queue and batch play-through, the LibreOffice protocol (document linking/loading, speaker/phrase insertion, pedal enumeration, invoice/client reads, shortcut state, and more), and the keyboard-first TUI (`stenora tui`) with configurable vim/classic keymaps, queue/recent/log panes, a file browser, command line, and help overlay. Behaviour is pinned by committed fixtures and tests so changes can be verified against known outputs.

## Layout

| Path | What it is |
| --- | --- |
| `src/` | Rust library and binary — formatter, config, action vocabulary, session engine, mpv adapter, TUI, protocol, store |
| `fixtures/timestamp-golden.json` | Timestamp golden table used to pin formatter behaviour |
| `fixtures/db/` | Synthetic database fixture (`schema.sql`, `seed.sql`) — no personal data |
| `fixtures/media/` | Synthetic tone corpus for the feature-gated real-playback tests |
| `extension/` | LibreOffice extension package and macro sources |
| `docs/adr/` | Architecture decision records |
| `docs/notes/` | Reference notes: behaviour deltas, traps, golden-table provenance, latency, equaliser notes |
| `LICENSE` | GNU General Public License v3.0 or later |
| `copyright` | Copyright and provenance notes |

## Checking a timestamp

`stenora ts --at` formats one position against the same `TimeStampStyles` and
`Clients` rows the session uses, so a style can be checked without playing
audio:

```sh
stenora ts --at 1:02:03.456 --type standard
stenora ts --at 59:59.5 --type on-screen-display --timecode-offset 500ms
stenora ts --at 2:00 --style-id 3 --database /path/to/stenora.db
stenora ts --at 2:00 --type user1 --json
```

`--at` accepts `[[HH:]MM:]SS[.fff]`; a plain number is seconds. `--type`
selects the request kind (`standard`, `unclear`, `unclearends`, `user1`–`3`,
`bookmark`, `comment`, `table`, `on-screen-display`). `--style-id` is the
reference's explicit override, and `--client` enables the client-style step of
the fallback chain. The timecode offset is applied only to
`on-screen-display`. `--stamp-string` prints the multi-line block consumed by
the LibreOffice macro; `--json` prints every resolved style field.

Exit codes are `0` for success, `1` for a runtime failure and `2` for a usage
error (bad position, unknown flag or type).

## Configuration

Settings live in three purpose-specific TOML files under the per-OS
configuration directory (Linux: `$XDG_CONFIG_HOME/stenora` or
`~/.config/stenora`):

| File | What it holds |
| --- | --- |
| `config.toml` | Behaviour, paths, playback, timestamps, silence, equaliser, protocol, pedal, logging, monitoring and LibreOffice |
| `keybind.toml` | Key sequences, pedal bindings, macro hotkeys and the keymap preset |
| `tui.toml` | Theme, colours and layout |

All three are created on first run as commented skeletons. Defaults come from Stenora's built-in fallbacks. The database defaults to `stenora.db` in
the per-OS data directory and can be changed with `database.path`.

```sh
stenora config show   # effective settings, each labelled [file] or [default]
stenora config check  # unknown keys, wrong types and out-of-range values
stenora config init   # add missing default keys, preserving edits and unknowns
```

`[default]` means the key was absent, so the shipped default applies; `[file]`
means the file supplied the value. Unknown keys are warnings and survive a
rewrite. `config check` exits `1` for wrong types or out-of-range values and
`0` when only unknown keys were found.

Speaker and phrase rows live in `speakers.txt` in the configuration directory,
one `phrase||timestamp||style_id||message_style` row per line. The shipped
table is used when the file cannot be read, so the Writer speaker macros work
on a fresh install.

## Playing a file

`stenora play` opens a local file in a foreground command session. Playback
starts immediately:

```sh
stenora play interview.flac
stenora play interview.flac --mpv /opt/mpv/bin/mpv
```

The command line and the session engine share one action vocabulary, so keyboard,
pedal and later protocol handlers cannot drift apart:

```text
play | pause | play-pause | stop
seek POSITION|PERCENT     e.g. `seek 1:02:03.5`, `seek 50%`, `seek +25%`
jump OFFSET|PERCENT        e.g. `jump -4`, `jump 25%`
back [SECONDS] | forward [SECONDS]
rate SPEED                 e.g. `rate 1.5`; `rate +0.10` steps
faster | slower | normal
volume N | volume +N | volume -N | volume-up | volume-down
mute [on|off|toggle]
loop START END | loop start | loop end | loop off
silence-detect
silences
silence-prev | silence-next
silence-goto N
silence-jump [on|off|toggle]
silence-reduce [SECONDS]
queue-add [FILE ...]
queue | queue-list
queue-remove [FILE]
queue-clear
queue-next | queue-prev
queue-play | queue-random
delete-job [FILE]
status
quit
```

`status` prints position, duration, state, rate, volume and loop points. End of
file is reported as an `ended` event. Speed changes use mpv's pitch correction,
so a faster pass does not raise the voice.

`stenora serve FILE` runs the same session and emits one JSON object per line,
suitable for a pipe:

```sh
stenora serve interview.flac
# {"event":"file","path":"interview.flac"}
# {"event":"state","state":"playing"}
# {"event":"duration","duration_ms":6000.0}
# {"event":"position","position_ms":1250.4,"duration_ms":6000.0}
# {"event":"ended","reason":"eof"}
```

It reads the same action lines from standard input (`seek 2`, `mute on`,
`quit`, …) and exits when the file ends or `quit` is received. Closing stdin
does not stop the stream.

mpv is a runtime dependency. If the binary is missing, `play`/`serve` print one
clear error and exit non-zero. `--mpv PATH` overrides the binary.

## Terminal interface

`stenora tui` replaces the old window for everyday work. It shows the file,
position, total length, progress bar and playback state, a status area for the
last action and the last LibreOffice request, and three panes: the job queue,
recent files with their resume positions, and an independently scrolling log:

```sh
stenora tui interview.flac
stenora tui            # start with no file loaded
```

The screen refreshes from engine observations only, so a paused file leaves the
display still while the pedal, Writer and keyboard remain responsive. Terminal
resizing reflows the layout, and quitting (`q`, `Esc` or `Ctrl+C`) restores the
alternate screen, cursor and raw mode even if the session fails. The active
mode is shown in the status area.

The default `vim` preset in `keybind.toml` covers the whole transcription loop:

| Keys | Action |
| --- | --- |
| `space` / `p` / `P` / `s` | play-pause / play / pause / stop |
| `h` / `l`, `H` / `L` | ordinary and long jumps |
| `0` / `$` | seek to start / end |
| `t` / `u` | standard / unclear timestamp |
| `T e`, `T 1`–`T 3`, `T b`, `T c`, `T t`, `T o` | other timestamp kinds |
| `z s`, `z e`, `z i`, `z c` | loop start, loop end, instant loop, clear |
| `+` / `-`, `r` | faster / slower, normal speed |
| `>` / `<`, `m` | volume up / down, mute |
| `[` / `]` | previous / next silence |
| `tab` / `shift+tab` | focus the next / previous pane |
| `j` / `k`, `g` / `G` | move the selection or scroll the focused pane |
| `enter` | open the selected queue or recent file |
| `d` | remove the selected queue entry |
| `e` | open the keyboard file browser |
| `?` | show the help overlay |
| `R` | reload the queue and recent lists |
| `ctrl+t` | toggle mouse capture |
| `i`, `v`, `:`, `/` | insert, visual, command and search modes |

`Esc` or `Ctrl+C` quits from normal mode. A prefix such as `T` or `z` opens the
which-key bar, which lists the valid continuations; `Esc` cancels it. A numeric
count repeats a motion: `3h` jumps back three steps, `10]` advances ten
silences. `preset = "classic"` switches to the historical function keys
(`F1`–`F10`) and the reference's `Ctrl`/`Alt` menu accelerators. Individual
normal-mode sequences override the preset in `[keys]`; an empty action unbinds
one, and invalid or conflicting sequences are reported by
`stenora config check` and when the screen starts. `?` lists every mode, key
sequence and command in one place; inside help, `/` or `Ctrl+F` opens a
case-insensitive search that live-filters the help to matching lines and
highlights every match (`Enter` applies the filter for scrolling, `Esc`
clears it).

The file browser is entirely keyboard-driven: `j`/`k` move, `enter` or `l`
opens a directory or chooses a file, `h` goes to the parent, `.` toggles
dotfiles, `a` adds the selected file to the queue and `Esc` closes it. Queue
rows are opened with `enter`; `d` removes the selected queue entry. Opening a
recent entry seeks to its saved resume position.

`:` opens the command line when an action has no comfortable binding. It
accepts every playback spelling (`:rate 1.5`, `:seek 12:30`, `:seek 50%`, `:jump -4`), a
bare position or percentage (`:12:30`, `:50%`), and screen commands: `open`, `browse`, `recent`,
`focus queue|recent|log`, `mouse on|off|toggle`,
`queue add|list|remove|clear|next|prev|play|random`, `delete-job`, and `quit`. `Tab` completes command names,
queue subcommands and file paths; `Up`/`Down` walk the history; quoted arguments
keep paths with spaces. `/` filters the queue and recent panes, and `Esc`
clears a pending prompt.

Mouse capture is on by default (`layout.mouse = true`). Clicking the progress
bar seeks, clicking a list row focuses and selects it, and the wheel scrolls the
pane under the pointer. Every pointer action has a keyboard equivalent. Toggle
capture with `ctrl+t` or `:mouse off` to restore the terminal's own text
selection; the status line shows `mouse off`.

## Silences

`silence-detect [MIN_SECONDS DB_MODIFIER]` runs ffmpeg's `volumedetect` to find the file's mean volume,
then `silencedetect` at `mean - db_modifier` dB with minimum `min_seconds`.
When omitted, the values come from `config.toml` (`silence.min_duration_seconds`
2–120 and `silence.db_modifier` −8–5, mirroring the reference `TestSilence`
dialog). Each gap is stored per
job in the `silence` table with its start, end, jump point and duration.
As in the reference, a start is moved one second forward and an end one second
back so words at either edge are not cut, and re-running detection replaces the
previous rows instead of appending.

`silence-prev`/`silence-next` (the reference's F8/F9) and `silence-goto N`
seek to the registered start of the previous, next, or indexed gap — at or
just inside it, since the start already carries the one-second forward guard. `silence-jump on` makes
playback skip a registered gap automatically when it reaches the gap's start;
it refuses to turn on when no silences are registered. `silences` lists what is
registered. A file with no rows reports that clearly instead of failing.

`silence-reduce [SECONDS]` writes a new `<name>_reduced<ext>` file beside the
original using sox, capping every gap at the configured
`silence.reduce_max_seconds` (or the given number). The original is never
modified.

ffmpeg and sox are runtime dependencies of the silence commands.

## Equaliser and filters

The 15-band equaliser and the high-pass, low-pass and notch filters are built
as one mpv `af` chain. The 23 shipped `.pre` presets are converted to
`assets/eq/presets.toml` and load by name; add your own TOML (or `.pre`)
preset in `<data dir>/eq/`. A missing or malformed preset degrades to `Default`
with a warning instead of stopping the session.

```sh
stenora play interview.flac
:eq list                    # Bass, CleanLowSpeed, Telephone, …
:eq on                      # enable the 15 bands
:eq preset Telephone        # load a preset by name
:eq gain 1 -16              # band 1 (50 Hz), in dB
:eq adjust 3 +2.5           # relative, clamped to the range
:eq highpass on             # also lowpass and notch
```

Bands accept **−70 to +30 dB**, the reference's slider range. The active preset
is written to the job's `Eq_setting`, so reopening the file restores it; live
band and filter changes are stored with it and survive a restart. Defaults live
in `config.toml` under `[eq]`. `eq` commands work from the `play`/`serve` line,
the TUI `:` palette and any key or pedal binding.

The output is **functionally similar but not sample-identical** to the old
LADSPA `mbeq` equaliser: the filter topology, coefficient arithmetic and
rounding differ. `docs/notes/equaliser.md` records the differences. Changing a
preset, band or filter replaces mpv's filter chain and may briefly interrupt
audio.

## LibreOffice protocol

While a session runs, Stenora listens on the configured
`[protocol] server`/`port` (default loopback `localhost:5005`) for the shipped
`stenora.oxt` macros. It accepts one request per connection, reads at most
512 bytes, and closes after the reply, matching the reference.

Implemented in this phase (ticket 08):

- `get_time`, `get_timeB`, `get_timecode`, `get_unclear`, `get_unclearends`,
  `get_user1`–`get_user3` with byte-identical stamp blocks;
- `timestamp<N>` style selection, `get_length`, `get_frameno`;
- `pause`, `seek<N>`, `back`, `forward`, `faster`, `slower`, `normal`, `volup`,
  `voldown`, `loop` and `speed`, dispatched through the same `Action`
  vocabulary as the command line;
- `Invalid request` for unknown commands.

Linking, speakers, pedal enumeration, invoice/client reads and the remaining
commands land with ticket 09. They close silently for now rather than
returning `Invalid request`, so an unsupported macro does not insert that text
into a document. The byte-level contract and the deliberate deviations are in
`docs/protocol.md`; the replay corpus is
`fixtures/protocol/transcripts.json`.

Starting a second session while the port is held prints a warning and
continues without the protocol, so a stray process never blocks transcription.

## Monitored logging and shortcuts

Key capture lives in the LibreOffice extension, not in Stenora (ADR-0005).
The three added macros in `extension/macros/` install the same
`com.sun.star.awt.XKeyHandler` the shipped tracker already uses:

- `StWriterMonitor` accumulates sentences, sends each finished sentence with
  the `sentence` command (Stenora stores it in `Words` with the audio position
  at that moment), expands abbreviations in the document from `shortcuts.txt`,
  and fires a timestamp for a configured tracked character.
- `StSentenceSearch` asks the session for logged sentences, lists them, and
  sends an ordinary `seek<N>` when a row is chosen.
- `StStart` launches `stenora tui` in a terminal emulator from Writer,
  passing the document's folder via `--start-dir` / `$STENORA_START_DIR`.

Stenora never captures keys itself: `monitor`, `shortcuts`, `trackon` and
`trackoff` only record state and emit a status notice, and the extension reads
its configuration through `get_monitoring`. A session runs normally when the
extension is not installed. The complete standalone extension is committed at
`extension/stenora.oxt`, embedded in the binary, and written out verbatim by
`stenora generate-oxt <output>` — see `extension/README.md` for packaging.

## Foot pedal

A supported USB pedal works alongside the keyboard in `play` and `serve`.
Bindings live in `keybind.toml` and use the same action vocabulary as the
command line:

```toml
[pedal]
BTN_0 = "jump-back"
BTN_1 = "play-pause"
BTN_2 = "jump-forward"
BTN_3 = "mute"                 # optional fourth pedal
"alt+BTN_2" = "stop"           # modifier alternates
```

Known pedals are detected by vendor:product from the shipped list, so an event
node renumbering needs no configuration change. `pedal.vpid_lock` follows a
specific device; `pedal.lock_device = true` pins `pedal.device` instead.
`pedal.classic` selects the reference's hold-to-play or hold-to-pause mode for
the play/pause pedal. A missing, unreadable or disconnected pedal produces one
clear message and the session continues without it. See
[`docs/pedal.md`](docs/pedal.md) for precedence, the classic modes and failure
messages.

## Job records and the database

Opening a file creates or updates its row in the `Stenora` table. Start and
last dates use the local day; the file length becomes `Run_time`; pauses,
forward jumps, backward jumps and work time are accumulated in every session.
A new job is `loaded` (status 0) until its first play, then `in progress`
(status 1); finished (2) and invoiced (3) jobs are never moved backwards. Work
time is monotonic, so a system clock change cannot corrupt it.

A `Recent` list is kept too, with the position where the file was
last stopped (`MM:SS` or `HH:MM:SS`). `playback.max_recent` controls how many
entries survive; oldest entries are dropped first. A file may have several resume points in the list.

Inspect the database without starting playback:

```sh
stenora db list                       # status, run/work time, pauses and jumps
stenora db show interview.flac         # one job in detail
stenora db list --json                # machine-readable
stenora db show interview.flac --json
stenora db delete interview.flac      # removes the job and cascaded rows
stenora db list --database /path/to/old.db
```

`db show` for a file with no row prints `no job record for …` and exits `0`:
an absent row is a normal answer, not a database failure.

The database lives at `database.path`, defaulting to `stenora.db` in the
per-OS data directory. A fresh database is created with the expected table and
column names and `PRAGMA user_version = 2`. A playback session pointed at an
older compatible database upgrades it in place; `db list`, `db show` and `ts`
open an existing database read-only and never rewrite it, so an older file can
be inspected safely. WAL mode and a busy timeout let those commands read the
database while a session is writing it. `Time_stamp` is carried through
unchanged and never drives behaviour.

## Job queue

The `Queue` table drives batch work. Add files, inspect the queue with
each file's job status, and move through it from the keyboard or the foot
pedal:

```sh
stenora queue add interview-001.flac interview-002.flac
stenora queue list
stenora queue list --json
stenora queue remove interview-001.flac
stenora queue clear
```

`queue add` stores the file in the same `file://`/plain-path spelling its `Stenora`
row uses, so an entry that has been played shows `in-progress`, `finished` or
`invoiced`; an entry with no job row shows `unplayed`. Adding the same file
twice is a no-op, and the queue is capped at 98 entries. The
queue lives in SQLite, so it survives restarts and is visible to a stateless
command while a session is open.

Inside `play`/`serve`, the same operations are commands and pedal actions.
`queue-next` and `queue-prev` move through insertion order and report the
1-based position and how many entries remain; `queue-play` starts an in-order
play-through from the next entry, and `queue-random` does the same in random
order. The queue event states the order, so a script can tell random from
sequential. At end of file a play-through loads the next queued job, carrying
the previous job's statistics and resume position into the database first. At
the end of the queue the session reports it, clears play-through and stays
usable; the next forward step starts from the beginning.

`queue-remove` takes effect immediately. `mark` (or `mark-finished`) removes
the current job from the queue. `delete-job` removes the
job record, and the database cascade also removes its queue entry, recent rows,
silences and bookmarks. `stenora db delete FILE` performs the same cascade
from a stateless command, and an absent row is reported without an error.

## Building and testing

```sh
cargo build
cargo test
```

The default suite asserts the Rust timestamp formatter against the committed
golden table, exercises the style fallback chain, runs the `ts` command against
the synthetic database, drives the engine with a deterministic `FakePlayer`,
and exercises the Linux pedal reader against simulated `uinput` devices. The
pedal tests skip cleanly when `/dev/uinput` is unavailable.

Real playback is an opt-in feature because mpv is a runtime dependency:

```sh
cargo test --features real-media -- --nocapture
```

That suite uses `fixtures/media/` to assert duration, position, end-of-file,
pause/stop/reload, loop wrapping, pitch-preserving speed changes, player and
socket cleanup on normal exit and panic, the `play`/`serve` surfaces, and the
latency budgets recorded in `docs/notes/playback-latency.md`.

## Licence

Stenora is free software licensed under the **GNU General Public License v3.0 or later (GPL-3.0-or-later)**. See [`LICENSE`](LICENSE) for the full license text and [`copyright`](copyright) for copyright and provenance notes.

## Credits

- **[FS3 (footswitch3)](https://sourceforge.net/projects/footswitch3/)** by RolfofSaxony — credited as a key reference and inspiration for Stenora's transcription workflow, foot-pedal model, and LibreOffice integration.
- Committed fixtures and tests in this repository pin expected behaviour; see `docs/notes/timestamp-golden.md` and the `fixtures/` directory for provenance details.

## Documentation

Feature-by-feature documentation lives in
[`docs/`](docs/index.md), grouped by context (setup, playback, TUI,
timestamps, audio, jobs, LibreOffice, pedal). Start at
[`docs/index.md`](docs/index.md); each guide ends with a **Next:** link to
the most relevant follow-up. The recommended reading order is: getting
started → configuration → playback → TUI → timestamps and speakers →
audio processing → jobs, queue and clients → LibreOffice integration →
extension and monitoring → foot pedal → protocol → development.
