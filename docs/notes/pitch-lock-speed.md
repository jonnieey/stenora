# Pitch lock on speed change (research)

Research for ticket 24 (`24-pitch-lock-on-speed-change.md`), from the
`TODO` line "check how we can maintain pitch while we increase speed
(pitch lock)".

## TL;DR

**No change needed.** The mpv backend already pitch-locks: it launches
mpv with `--audio-pitch-correction=yes` (since ticket 05 / ADR-0001), and
this was verified directly in mpv's rendered audio at 1.5× and 2.0×
(peak stays at the source frequency; durations shrink exactly as
expected — see "mpv's rendered audio" below). The remaining gap is
test strength, not functionality: the existing real-media test cannot
distinguish pitch-locked from chipmunk playback (see "Why the current
test is weak" below).

## Current behaviour (measured, not assumed)

Environment: mpv 0.41.0, FFmpeg n9.0.1, development machine (Intel
i5-5300U, 4 cores, 7.5 GiB), fixture `fixtures/media/tone-6s.flac`
(440 Hz tone). mpv was driven the same way `MpvPlayer` drives it:
`--idle --no-video --no-config --audio-pitch-correction=yes
--input-ipc-server=<socket>`, live JSON IPC, `set_property speed …`
then `get_property` reads.

| `speed` | `speed` property | `pitch` property | `af` chain |
| ------- | ---------------- | ---------------- | ---------- |
| 0.5× | 0.5 | 1.0 | `[]` |
| 0.75× | 0.75 | 1.0 | `[]` |
| 1.0× | 1.0 | 1.0 | `[]` |
| 1.25× | 1.25 | 1.0 | `[]` |
| 1.5× | 1.5 | 1.0 | `[]` |
| 2.0× | 2.0 | 1.0 | `[]` |
| 3.0× | 3.0 | 1.0 | `[]` |
| 4.0× | 4.0 | 1.0 | `[]` |

Two important readings of this table:

- The `af` chain stays empty during speed changes: the correction does
  **not** live in the user-visible filter chain. mpv implements it
  inside its audio pipeline (its `scaletempo2` stage), so
  `PlayerCommand::SetAudioFilter` (the EQ chain) never collides with it.
  A native `scaletempo2` filter is also directly settable via `af`
  (verified: `set_property af scaletempo2` succeeds), which confirms the
  machinery is present in this build — but setting it manually would
  duplicate what the flag already does.
- The `pitch` **property is not the effective pitch**. It is an
  independent, user-requested pitch shift (`set_property pitch` accepts
  e.g. `0.5`, `1.2`, `2.0` at `speed=1.0` and leaves `speed` untouched).
  It reads `1.0` even with `--audio-pitch-correction=no` at
  `speed=1.5`/`2.0`. So the property table above does not by itself
  prove audible pitch-lock.

## mpv's rendered audio (the pitch result)

The chipmunk effect (raising pitch by exactly the speed factor) is what
rate-change *without* correction produces; tempo-preserving time-stretch
does not. This was measured on **mpv's own output**: mpv rendering the
6 s / 440 Hz fixture through `--ao=pcm`, with the dominant frequency
taken from a DFT scan of the middle second and the output duration
checked against `6 s / speed`:

| mpv flags | Rate | Output duration | Peak | Verdict |
| --------- | ---- | --------------- | ---- | ------- |
| `--audio-pitch-correction=yes` | 1.0× | 6.00 s | 440 Hz | source, pitch-correct |
| `--audio-pitch-correction=yes` | 1.5× | 4.00 s | **440 Hz** | **pitch-locked** |
| `--audio-pitch-correction=yes` | 2.0× | 3.00 s | **440 Hz** | **pitch-locked** |
| `--audio-pitch-correction=no` | 1.5× | 4.00 s | **660 Hz** | chipmunk (control case) |

The correction-off control matters: it proves the measurement itself
can tell pitch-lock from chipmunk — only the flag flips the result.
One incidental observation, consistent with the correction running
through mpv's float scaletempo2 stage: with correction on and
speed ≠ 1.0, mpv's PCM output switches from 16-bit int to 32-bit
IEEE float; the correction-off renders stay 16-bit.

Supporting context (FFmpeg offline, same 440 Hz tone, 1.5×):
`atempo=1.5` (WSOLA time-stretch, pitch-preserved) holds the peak at
440 Hz, while `asetrate=×1.5` (resample, pitch = speed) shifts it to
660 Hz. That is the family of processing the flag enables inside mpv —
the mpv table above is the direct measurement.

## Alternatives compared

CPU comparison (offline decode + tempo of the 6 s fixture, dev
machine): `atempo=2.0` 0.087 s; `rubberband=tempo=2.0` 0.293 s — i.e.
rubberband costs ~3.4× atempo's CPU, both far below realtime budget
for a single transcript stream (worst case ~5% of one core).

| Approach | Quality (1.5×/2× speech) | CPU cost | Verdict |
| -------- | ------------------------ | -------- | ------- |
| `--audio-pitch-correction=yes` (`speed` property) — **current** | Good; scaletempo2 is tuned for speech at 1.5–2×, warbles increasingly above ~3× but stays intelligible | Lowest (native WSOLA, built into the pipeline) | **Keep** |
| `speed` + `pitch` properties | `pitch` shifts pitch independently; it is not a tempo mechanism, offers nothing here | n/a | Not applicable |
| `af` = `lavfi=[atempo=…]` | Lower than scaletempo2 (classic WSOLA artifacts on transients) | Low (~atempo offline cost) | Duplicative; requires pinning `speed=1.0` and manual tempo↔rate sync + an engine event. No benefit over the built-in stage |
| `af` = `lavfi=[rubberband=tempo=…]` | Highest (librubberband phase processing) | ~3.4× atempo, still cheap in realtime; needs librubberband-enabled FFmpeg in mpv's build (present here — filter verified installable) | Only if built-in quality ever proves insufficient on real speech; couples the EQ-owned `af` chain to rate state |
| `af` = `scaletempo2=…` | Same engine as the built-in stage | Same as built-in | Duplicative; same sync/ownership cost as atempo with zero quality gain |

Note on the slow end: property reads swept 0.5×–4.0× (table above);
the rendered-audio capture covered 1.0×/1.5×/2.0×. Rates below that are
WSOLA stretch territory — pitch stays correct, intelligibility more
than transcription needs — but were not separately sampled. The
reference's instant-speed toggle (`playback.instant_speed`, default
0.75×, shared with ticket 05's rate handling) sits inside the
property-measured region.

## Recommendation

**Configuration-only: no change.** Keep
`--audio-pitch-correction=yes` in `MpvPlayer::launch`
(`src/player/mpv.rs`), keep `SetSpeed` as a bare `set_property speed`,
keep EQ in `af` untouched. There is no flag/filter swap to make.

## Follow-up build ticket (optional hardening, not required)

If triage wants the guarantee made durable, the only gap worth closing
is the weakness of `changing_speed_preserves_pitch`
(`tests/playback_real_media.rs`): it asserts `pitch == 1.0`, which
holds even with correction off. A stronger feature-gated test would
render audio at 1.5×/2× (e.g. capture a short window and assert the
peak frequency stays ≈440 Hz rather than 660/880 Hz). No engine event
or launch-flag change is involved; estimate ≤ half a day including the
capture plumbing.

Only if real-speech listening ever reports unacceptable warbling at
≥3× should a filter-chain change be considered
(`lavfi=[rubberband=tempo=…]` with `speed` pinned to 1.0, a new engine
rate event, and `af` ownership shared with EQ), at roughly half a day
for the rework. Not recommended now.

The `TODO` line this ticket answers can be struck from `TODO` on
triage; this note is the record it points at.

## Reproducing

```sh
# Property sweep (speed/pitch/audio-pitch-correction/af):
#   drive mpv over a JSON IPC socket, set_property speed, get_property reads.
# Rendered-audio table (the pitch result):
for sp in 1.0 1.5 2.0; do
  mpv --no-video --no-terminal --really-quiet --audio-pitch-correction=yes \
      --ao=pcm --ao-pcm-file=/tmp/mpv-$sp.wav --speed=$sp fixtures/media/tone-6s.flac
done
mpv --no-video --no-terminal --really-quiet --audio-pitch-correction=no \
    --ao=pcm --ao-pcm-file=/tmp/mpv-nocorr.wav --speed=1.5 fixtures/media/tone-6s.flac
```

Expect: durations 6.00 s / 4.00 s / 3.00 s and middle-second peaks of
440 Hz for every correction-on render, 660 Hz for the correction-off
control. (Correction-on renders at speed ≠ 1.0 are 32-bit float WAV;
a plain s16 `wave`-module read will mis-parse them — parse the `data`
chunk as `<%df`, which the table's authors did.)
