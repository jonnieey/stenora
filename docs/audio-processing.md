# Audio processing — silences, equaliser, waveform

Three independent "shaping" features share the one mpv audio chain and the one background-process plumbing: silence detection/navigation/reduction, the 15-band equaliser with three filters, and the TUI's whole-file waveform.

## Silences

`silence-detect [MIN_SECONDS DB_MODIFIER]` runs ffmpeg's `volumedetect` to find the file's mean volume, then `silencedetect` at `mean − db_modifier` dB with a minimum length of `min_seconds`. Omitted values come from `config.toml` (`silence.min_duration_seconds` 2–120, `silence.db_modifier` −8–5 — the reference `TestSilence` dialog's ranges). Detection runs in the background and streams progress; it replaces the previous rows instead of appending.

Each registered gap is stored per job in the legacy `silence` table with its start, end, jump point and duration. As in the reference, a start is moved **1 s forward** and an end **1 s back** so words at either edge are not cut — which is why the jump point (a "jump guard") sits just inside the start.

| Command | Meaning |
| --- | --- |
| `silence-detect [MIN_SECONDS DB_MODIFIER]` | Detect and register silences (needs `ffmpeg`) |
| `silences` *(silence-list)* | List what is registered; a file with no rows reports that clearly instead of failing |
| `silence-prev` · `silence-next` | Seek to the registered jump point of the previous/next gap (the reference's F8/F9) |
| `silence-goto N` | Seek to the start of the 1-based silence *N* |
| `silence-jump [on\|off\|toggle]` | Make playback skip a registered gap automatically when it reaches its start; refuses to turn on when no silences are registered |
| `silence-reduce [SECONDS]` | Write a new `<name>_reduced<ext>` beside the original with every gap capped at the given seconds (or `silence.reduce_max_seconds`, default 0.5 s). The original is never modified. Needs `sox` |

In the TUI the `:silences` sub-tab shows the registered gaps in a table; `[`/`]` step between them. `silence-jump` shows as a toggleable icon.

## Equaliser and filters

The 15-band equaliser plus high-pass / low-pass / notch filters are built as one mpv `af` chain (ffmpeg `equalizer` biquads for the bands; `lowpass`/`highpass`/`bandreject` through mpv's `lavfi` bridge for the filters). The output is **functionally similar but not sample-identical** to the old LADSPA `mbeq`: filter topology, coefficient arithmetic and rounding differ — see `docs/notes/equaliser.md`.

### Bands

| # | Centre (Hz) |
| --- | --- |
| 1 | 50 |
| 2 | 100 |
| 3 | 156 |
| 4 | 220 |
| 5 | 311 |
| 6 | 440 |
| 7 | 622 |
| 8 | 880 |
| 9 | 1250 |
| 10 | 1750 |
| 11 | 2500 |
| 12 | 3500 |
| 13 | 5000 |
| 14 | 10000 |
| 15 | 20000 |

Each band accepts **−70 to +30 dB** (the reference slider range). `eq adjust` clamps; `eq gain` rejects out-of-range values.

### Presets

The 23 shipped `.pre` presets were converted to `assets/eq/presets.toml` and load by name (`Bass`, `CleanLowSpeed`, `Default` (flat), `Telephone`, …). Add your own in `<data dir>/eq/` as TOML (one preset per file; the filename is the name unless `name` is set) or as a legacy comma-separated `.pre` file. A user preset overrides a shipped one of the same name. A missing or malformed preset degrades to `Default` with a warning instead of stopping the session.

### Per-job persistence

The active preset is written to the job's `Eq_setting`. A plain name keeps the reference format; when live band/filter changes differ from the preset and config, the changed fields are appended (`Default|gains=…|enabled=1|hpf=1|lpf=0|notch=0`). Reopening the file restores it; a job with no setting uses `config.toml`'s `eq.preset` (default `Default`, bands off). The status line marks a manually changed preset with `*` (e.g. `eq Bass *`). Changing a preset, band or filter replaces mpv's filter chain and may briefly interrupt audio — expected.

### Commands

```text
eq                          list presets
eq on | off | toggle        enable/disable the 15 bands
eq preset NAME              load a preset by name (also: `eq NAME`)
eq gain BAND DB             set one band (1–15) in dB
eq adjust BAND DB           add to one band, clamped (aliases: boost, cut)
eq highpass [on|off|toggle] (hpf/hp)
eq lowpass  [on|off|toggle] (lpf/lp)
eq notch    [on|off|toggle]
```

They are ordinary actions, so they work from the `play`/`serve` line, the TUI `:` palette, and any key or pedal binding. Configure file defaults in `config.toml` `[eq]`, `[eq.high_pass]` (`cutoff_hz = 36.11`), `[eq.low_pass]` (`8000.0`), `[eq.notch]` (`center_hz = 3000.0`, `bandwidth_hz = 295.83`), each with `enabled` and `stages` 1–10.

## Waveform peaks (TUI)

The transcription deck shows a whole-file waveform overview. Peaks are decoded once per file, in a background thread, by streaming mono `f32le` PCM from `ffmpeg` at 11 025 Hz and folding samples into 2048 RMS buckets (~4 KB of `u8`). RMS (not max-per-bucket) preserves quiet/loud contrast on long files; the render averages buckets into screen columns and normalises to the loudest column for display — the stored peaks stay linear RMS. Missing `ffmpeg` or a decode failure is reported once and never cached. Clicking the deck seeks. This data is display-only; it does not affect audio.

> **Next:** [Jobs, queue and clients](jobs-queue-and-clients.md).
