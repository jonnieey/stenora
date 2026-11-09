# Playback — `play` and `serve`

`play` and `serve` run the same session engine, the same pedal reader and the same LibreOffice protocol listener. They differ only in how the engine's events are rendered.

## `play` — foreground command session

```sh
stenora play interview.flac
stenora play interview.flac --mpv /opt/mpv/bin/mpv
```

Playback starts immediately. `play` prints human lines (`file:`, `state:`, `duration:`, `rate:`, `volume:`, `loop:`, …) and, after every action, the full status line:

```text
stenora> seek 12:30
00:12:30 / 01:05:00  playing  1.00x  vol 100  eq Default
```

Command words: `quit` / `exit` / `q` leave the session; `help` / `?` print the command list; `status` prints position, duration, state, rate, volume and loop points. When stdout is a terminal you get the `stenora> ` prompt; when piped, lines still work — there is just no prompt. End of file reports `ended: eof`. Output is flushed after every line, and a broken pipe (`| head`) ends the session cleanly after the job record is written.

## `serve` — newline-delimited JSON

```sh
stenora serve interview.flac
# {"event":"file","path":"interview.flac"}
# {"event":"state","state":"playing"}
# {"event":"duration","duration_ms":6000.0}
# {"event":"position","position_ms":1250.4,"duration_ms":6000.0}
# {"event":"ended","reason":"eof"}
```

`serve` reads the same action lines from standard input (`seek 2`, `mute on`, `quit`, …) and exits when the file ends (unless a queue play-through advanced to the next file) or `quit` is received. Closing stdin does **not** stop the stream — the session keeps polling the engine and the protocol until playback ends or `quit` arrives. Runtime pedal notices arrive as `{"event":"notice","message":"…"}`; parse errors as `{"event":"error",…}`. `help` is unavailable in `serve`.

## The action vocabulary

Keyboard, pedal, `:` and protocol all resolve to one `Action` enum, so the surfaces cannot drift apart. Parsing is case-insensitive; aliases are shown in *(italics)*.

### Transport and seeking

| Command | Meaning |
| --- | --- |
| `play` · `pause` · `play-pause` *(toggle, pp)* · `stop` | Start/resume, pause (keeping position), toggle, stop and unload |
| `seek POSITION` *(goto)* | Absolute seek; `[[HH:]MM:]SS[.fff]`, a plain number is seconds — `seek 1:02:03.5` |
| `seek-start` *(start)* · `seek-end` *(end)* | Seek to the beginning / end |
| `jump OFFSET` | Signed relative jump — `jump -4` |
| `back [SECONDS]` *(jump-back)* · `forward [SECONDS]` *(jump-forward)* | `playback.jump_seconds` (default 4 s) by default; an argument overrides it |
| `long-jump-back` *(long-back)* · `long-jump-forward` *(long-forward)* | `playback.long_jump_seconds` (default 10 s), optionally overridden |
| `step-frame-back` *(frame-back)* · `step-frame-forward` *(frame-forward)* | One video frame (25 fps fallback) |
| `status` · `quit` | Control words (session driver, not playback actions) |

### Speed and pitch

Speed changes use mpv's pitch correction, so a faster pass does not raise the voice. The `TUI` waveform documentation also notes the pitch-lock behaviour — see `docs/notes/pitch-lock-speed.md`.

| Command | Meaning |
| --- | --- |
| `rate SPEED` *(speed)* | Set an absolute rate; a signed value (`rate +0.10`) steps instead. Range 0.1–4.0 |
| `faster` *(speed-up)* · `slower` *(speed-down)* | One notch (`playback.rate_step`, default 0.10) up/down |
| `normal` *(reset-speed)* | Return to 1.0× |

### Volume and mute

| Command | Meaning |
| --- | --- |
| `volume N` | Set 0–100 |
| `volume +N` / `volume -N` | Step up/down by `N` |
| `volume-up` *(volup)* · `volume-down` *(voldown)* | One `playback.volume_step` (default 20) up/down |
| `mute [on\|off\|toggle]` | Set or flip mute (default: toggle) |

### Looping

| Command | Meaning |
| --- | --- |
| `loop START END` | Set both loop points; end must be after start |
| `loop start` · `loop end` | Mark the current position as start / end and activate |
| `loop off` *(loop clear, loop none)* | Remove the loop points |
| `instant-loop` | Mark the last `playback.instant_loop_seconds` (default 10 s) as a loop and jump to its start; if a loop is active, clears it |

### Done / zoom

| Command | Meaning |
| --- | --- |
| `mark` *(mark-finished)* | Mark the current job finished (Writer `mark` macro); refuses if already invoiced; removes it from the queue |
| `zoom` | Toggle the enlarged time display requested by the Writer zoom macro |

## Errors

Unknown commands, wrong argument counts and out-of-range values are reported by name (`unknown command "wobble"; type help for the command list`, `rate must be between 0.1 and 4`, …) and never end the session. A `--mpv` binary that fails to launch is fatal at startup; a mid-session player failure is fatal because there is nothing sensible left to play.

> **Next:** [Terminal interface (`tui`)](tui.md) — the keyboard-first screen the same actions drive with modes, panes and a file browser.
