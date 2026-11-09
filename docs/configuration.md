# Configuration

All settings live in three purpose-specific TOML files under the per-OS configuration directory. On Linux that is `$XDG_CONFIG_HOME/stenora` or `~/.config/stenora`; the database lives in the per-OS data directory (`~/.local/share/stenora/` on Linux, respecting `XDG_DATA_HOME`). The mpv socket and pid live in the per-OS runtime directory, falling back to a process-specific temp directory.

| File | Holds |
| --- | --- |
| `config.toml` | Behaviour, paths, playback, timestamps, silence, equaliser, protocol, pedal, logging, monitoring, LibreOffice |
| `keybind.toml` | Key sequences (`[keys]`), pedal bindings (`[pedal]`), macro hotkeys (`[macros]`), and the keymap preset |
| `tui.toml` | Theme colours and layout |

The legacy ConfigObj file is never read. Defaults are the legacy 8.6.0 in-code fallbacks shipped as templates in `src/config/defaults/` — not the stale packaged reference configuration file.

## Model: skeletons, defaults, overrides

- **First run** writes each file as a commented skeleton ("add only the keys you want to override"). Every key is absent, so the shipped default applies.
- **A missing key** falls back to the template value and is reported as `[default]`; a key present in your file is `[file]`.
- **Unknown keys** are warnings, not errors, and survive a rewrite untouched.
- **Wrong types / out-of-range values** are errors naming the offending key. `config check` exits `1` for those and `0` when only unknown keys were found; a session refuses to start on an invalid file.
- **`config init`** materialises every default key into the files (creating missing files), preserving existing values, comments and unknown keys; it only inserts keys the file lacks.

```sh
stenora config show    # effective settings, each labelled [file] or [default]
stenora config check   # unknown keys, wrong types, out-of-range values
stenora config init    # add missing default keys, preserving edits and unknowns
```

`config show` prints each file with its path, then `key = value [file|default]` lines in display order. Keymap problems (invalid or conflicting sequences) are also reported by `config check` and again when the TUI screen starts.

## `config.toml` — behaviour and session defaults

| Section | Key examples | Why it matters |
| --- | --- | --- |
| `database` | `path = ""` (empty = platform default `stenora.db`) | Point at a legacy database; `--database` on stateless commands overrides per invocation |
| `general` | `notification_millis = 5000`, `search_engine` | Desktop notification display time; help-browser engine |
| `playback` | `jump_seconds = 4.0`, `long_jump_seconds = 10.0`, `pause_jump_seconds = 2.0`, `volume = 100`, `volume_step = 20`, `rate_step = 0.10`, `instant_loop_seconds = 10.0`, `instant_loop_speed` / `instant_speed` / `fast_forward_speed`, `pause_on_last_frame`, `stay_on_top`, `default_open_dir` (empty = `$HOME`), `autosave_format = ".odt"`, `max_recent = 50` | Single source for the amounts the action vocabulary shares with keyboard, pedal and protocol |
| `timestamps` | `auto_interval_seconds = 60`, `precision = 1`, `time_display = "H"` (or `"M"`), `extended_bookmark = false` | Timestamp precision and hour display; resume-position format in `Recent` |
| `silence` | `min_duration_seconds = 5` (2–120), `db_modifier = -3` (−8–5), `reduce_max_seconds = 0.5` (0.2–2.0) | Defaults for `silence-detect` / `silence-reduce` when no arguments are given |
| `eq` | `preset = "Default"`, `enabled = false`, plus `[eq.high_pass]` (`cutoff_hz = 36.11`), `[eq.low_pass]` (`cutoff_hz = 8000.0`), `[eq.notch]` (`center_hz = 3000.0`, `bandwidth_hz = 295.83`), each with `enabled` and `stages` 1–10 | Equaliser defaults for files with no per-job `Eq_setting` |
| `protocol` | `port = 5005`, `server = "localhost"` | LibreOffice listener; only loopback addresses are accepted |
| `pedal` | `device = "/dev/input/eventx"`, `lock_device`, `vpid_lock`, `vpid_version`, `classic = "off"`, `key_1`…`key_4` | Device resolution (see [Foot pedal](pedal.md)) and classic hold modes |
| `logging` | `debug_level = 0` (0 off, 1 log, 2 log without notifications) | Legacy `DEBUG_LEVEL` |
| `monitoring` | `enabled`, `background`, `background_wait`, `track_keys = ["None","None","None"]` | Tracked characters reported to the extension via `get_monitoring` |
| `libreoffice` | `templates = []` | Extra directories searched for Writer templates |

Ranges enforced by `config check` (selected): `playback.volume` 0–100, `volume_step` 1–100, `rate_step` 0.01–2.0, jump seconds 0.1–3600, `silence.min_duration_seconds` 2–120, `silence.db_modifier` −8–5, `silence.reduce_max_seconds` 0.2–2.0, eq cutoffs/centre/bandwidth 1–22050 Hz, stages 1–10, `protocol.port` 1–65535, `max_recent` 0–10000, `timestamps.precision` 0–3, `tui` `log_height` 3–50.

## `keybind.toml` — keys, pedal, macro hotkeys

```toml
preset = "vim"            # or "classic"

[keys]                    # sequence = action; "..." for multi-key sequences
space = "play-pause"
"t e" = "timestamp-unclearends"

[pedal]                   # evdev key = action
BTN_0 = "jump-back"
BTN_1 = "play-pause"
BTN_2 = "jump-forward"

[macros]
hotkeys = ["None", "None", "None"]
```

- `preset = "vim"` selects the modal vim-style keymap (modal `i`/`v`/`:`/`/` modes, counts, `?` overlay); `"classic"` selects the historical function-key (`F1`–`F10`) and `Ctrl`/`Alt` menu accelerators.
- A `[keys]` entry overrides one preset binding; an empty action string unbinds that sequence. Sequences of two keys are written with a space (`"T e"`).
- `[pedal]` is covered in depth in [Foot pedal](pedal.md); it uses the same action vocabulary as the keyboard.
- `[macros].hotkeys` aligns positionally with `monitoring.track_keys`: when the extension sees tracked character `N`, it fires macro `N` through `lowriter`.

## `tui.toml` — theme and layout

```toml
[colours]
accent = "#bb9af7"
panel = "#3b4261"
text_on_light = "#1a1b26"
text_on_dark = "#c0caf5"

[layout]
show_status = true
show_which_key = true
show_log = true
log_height = 8
mouse = true
```

Colours default to the Tokyo Night palette. `layout.mouse = true` enables mouse capture (click progress bar to seek, click a row to focus/select, wheel to scroll the pane under the pointer); `ctrl+t` or `:mouse off` restores terminal text selection. Every pointer action has a keyboard equivalent.

## Data files beside the config

| File | Location | Notes |
| --- | --- | --- |
| Database | `<data dir>/stenora.db` (or `database.path`) | Legacy schema, `PRAGMA user_version = 2` on fresh creation; upgraded in place on write-open |
| `speakers.txt` | config dir | One `phrase\|\|timestamp\|\|style_id\|\|message_style` row per line; the shipped table is the fallback when unreadable |
| `shortcuts.txt` | config dir | `abbr\|expansion` per line (a literal `\n` in the expansion makes two paragraphs); read by the extension, not Stenora |
| EQ presets | `<data dir>/eq/*.toml` or legacy `*.pre` | Override shipped presets by name; malformed files warn and are skipped |

> **Next:** [Playback — `play` and `serve`](playback.md) — the shared action vocabulary every surface speaks.
