# Playback latency budgets

The player ticket (05) requires the pedal-to-action and seek paths to be
measured, not assumed. These are the budgets and the measurements from the
development machine used for this ticket.

## What is measured

| Path | Start | End | Budget |
| --- | --- | --- | --- |
| Action | `Engine::handle(Command::Action(..))` | mpv has acknowledged the command over IPC | p95 ≤ 50 ms |
| Seek command | `Engine::handle(Command::Action(Seek))` | mpv has acknowledged `seek absolute+exact` | p95 ≤ 200 ms |
| Seek observable | `Engine::handle(Command::Action(Seek))` | first post-seek `Position` event from mpv | p95 ≤ 500 ms |

The pedal's evdev decode (ticket 07) is not part of the action budget: this
measures everything after an input has already resolved to an `Action`. The
action sample uses volume steps, which exercise the same engine dispatch and
IPC path as a pedal-triggered action without moving playback.

The pedal path adds at most one session poll interval (20 ms) plus the action
path above, because the reader thread decodes `evdev` events as they arrive and
the engine drains the channel on every `Command::Poll`. `tests/pedal_device.rs`
measures that path against a simulated device, including a 20 ms poll interval;
the development machine measured p95 20.17 ms (10 samples), well inside the
50 ms budget.

The seek observable figure includes the deliberate 120 ms position-event
suppression window in `MpvPlayer`; it prevents an in-flight pre-seek position
from making the displayed clock jump backwards.

## Measurements

Environment: Linux, mpv 0.41.0, `fixtures/media/tone-6s.flac`, 40 action
samples and 20 seek-command samples, debug build (`cargo test` profile).

| Path | p95 | max |
| --- | --- | --- |
| Action | 0.53 ms | 1.59 ms |
| Seek command | 0.93 ms | 0.93 ms |
| Seek observable | 154.29 ms | 154.29 ms |

Run-to-run variance is small (earlier runs measured 0.33 ms, 3.16 ms and
154.39 ms respectively); all runs are far inside the budgets.

All three are comfortably inside their budgets. The observable figure is
dominated by the intentional suppression window; without it, mpv's next
position update typically arrives within one polling interval.

## Reproducing

```sh
cargo test --features real-media --test playback_real_media latency \
    -- --nocapture --test-threads=1
```

The test prints the measured values before asserting the budgets. The budgets
are deliberately loose enough for a loaded CI machine; they are regression
guards, not a benchmark.
