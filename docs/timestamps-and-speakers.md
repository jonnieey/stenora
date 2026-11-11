# Timestamps and speakers

Stenora reproduces the legacy timestamp formatter byte-for-byte, so a timestamp inserted in Writer matches the document's existing stamps — including its quirks. The formatter is pinned by `fixtures/timestamp-golden.json` (2016 generated cases); see `docs/notes/timestamp-golden.md`.

## The request kinds

Nine request kinds, each resolving to a `Style_type` row:

| `--type` | Meaning |
| --- | --- |
| `standard` | Plain timestamp `(MM:SS)` |
| `unclear` | `[Unclear MM:SS]` |
| `unclearends` | `[unclear MM:SS]` |
| `user1` · `user2` · `user3` | User customisations |
| `bookmark` | Bookmark timestamp (Timestamp-style alias, plus a desktop notification in the legacy GUI) |
| `comment` | Comment timestamp |
| `table` | Table timestamp |
| `on-screen-display` | Timecode (OSD) timestamp — the only kind the timecode offset applies to |

`unclearends` is locked to the **Unclear** client column: the client lookup uses `Unclear_style`, then selects the `Unclearends` `TimeStampStyles` row.

## Style resolution (the fallback chain)

For a requested kind, the engine resolves in this order:

1. **Explicit override** — `timestamp<N>` n the protocol / `--style-id` on the CLI (per request / per session; `0` disables it).
2. **Client style** — the current client's configured style column for that kind.
3. **Style 0** — the base row shipped in the seed data.
4. **Generated default** — a synthesised `(Prefix MM:SS)` with `Normal/Normal/Normal` and no font; the reference also raises a non-fatal `TimeStamp is missing` desktop notification when this step is reached from the client/style-0 path (a requested-but-missing override falls back silently).

`ts --json` prints `resolved_from` and every fallback warning so you can see which step won. The TUI `:stamps` overlay shows the same resolution live, at the current position and client.

A style row carries: text (prefix/suffix/delimiter), weight/slant/underline (`Normal`/`Italic`/`Bold`…), optional font + size, text colour and background colour. `--stamp-string` prints the multi-line block the LibreOffice macro consumes:

```text
(02:00)
Normal
Normal
Normal
TextColour

TextBgColour

```

## `stenora ts` — check a style without audio

```sh
stenora ts --at 1:02:03.456 --type standard
stenora ts --at 59:59.5 --type on-screen-display --timecode-offset 500ms
stenora ts --at 2:00 --style-id 3 --database /path/to/stenora.db
stenora ts --at 2:00 --type user1 --json
```

- `--at` accepts `[[HH:]MM:]SS[.fff]`; a plain number is seconds.
- `--style-id` is the explicit override; `--client ID` enables the client-style step of the chain.
- `--timecode-offset` is ignored (with a warning) unless the kind is `on-screen-display`. A negative result is an error.
- `--stamp-string` prints the macro block; `--json` prints every resolved field, `position_ms`, `timecode_offset_ms`, `resolved_from` and the fallback messages. The two are mutually exclusive.
- Exit codes: `0` success, `1` runtime failure (e.g. a `--database` path that does not exist), `2` usage error (bad position, unknown flag or type). A missing *default* database silently uses generated styles; a missing *explicit* database is an error.

`ts` opens the database read-only and never rewrites it.

## Formatting rules

- `precision` (0–3 decimals) controls fractional seconds; `time_display` `H` (hours) vs `M` (minutes-only/resume minute form) controls whether the hour appears in `format_hms`/`calc_Timestamp` output (see `timestamps` in [Configuration](configuration.md)).
- `Stamp_hmformat` `0` omits the time component entirely and renders only `prefix + suffix` (so a style like prefix `[?`, suffix `]` produces `[?]`). `Stamp_format`, `precision` and the delimiter do not apply in that case. Values `1`–`7` correspond to the legacy `0`–`6` formats (shifted by one).
- `Time_stamp` in the database is carried through unchanged and never drives behaviour — it is dead in the reference.
- The padded prefix for large hours (e.g. `01:00:00`) is exactly as the golden table pins it.

## Custom styles in the TUI (`:stamps`)

```
:stamps                 show the resolved format for the current kind
:stamps standard        :stamps unclear | unclearends | user1 | user2 | user3
:stamps new [kind]      clone the resolved style and create a custom row
:stamps delete ID [kind]  delete a custom style row by id (style 0 is never deletable)
```

The overlay shows the resolved format, the client context (`#id name`) and whether the row is a shipped vs custom style. `j`/`k` move between fields, `i` edits, `enter` commits/saves, `u` uses the format now, `a` assigns it to a client, `Esc` abandons. Custom rows live in the database, so a `serve`/`play` session sees them on the next style read over SQLite WAL — no restart required.

## Speakers and phrases (`speaker<N>`)

Dialogue attribution rows live in config-dir `speakers.txt`, one per line:

```text
phrase||timestamp||style_id||message_style
```

The shipped table is used when the file cannot be read, so Writer speaker macros work on a fresh install. The protocol's `speaker<N>` command (emitted by `fsSpeaker.py` and `fsPhrases.py`) replies with `<phrase>\n` + the styled stamp block (+ `Extend` when the row's `message_style` is `True`) + `\n`. Details:

- If a row's `timestamp_no` is non-zero, that reply temporarily uses it as the style override and restores it afterwards.
- If a row's `timestamp` is `False`, the stamp's first line is removed (leaving a leading blank line — a deliberate quirk) but font/weight/colour lines remain.
- An out-of-range (or negative) index replies `Unknown Speaker\n`.
- Exact reply bytes, including trailing-newline counts, are specified in [protocol](protocol.md) §5.8 and replayable in `fixtures/protocol/transcripts.json`.

Edit `speakers.txt` and restart the session to pick changes up; keep the `||` separators — malformed rows reply `Unknown Speaker` rather than crashing.

> **Next:** [Audio processing — silences, equaliser, waveform](audio-processing.md).
