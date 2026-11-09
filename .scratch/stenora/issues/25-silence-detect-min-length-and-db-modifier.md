# 25: Silence detection takes minimum length and dB modifier

**What to build:** `silence-detect` accepts optional `[MIN_SECONDS DB_MODIFIER]`
arguments (stenora `TestSilence` dialog: `secs` spin 2–120 s default 5,
`db` spin −8…5 default −3), falling back to `config.toml`
`silence.min_duration_seconds` / `silence.db_modifier` when omitted.

**Status:** done

- [x] Command parses 0–2 args and rejects out-of-range/non-integer values
  (2–120 s, −8…5 dB)
- [x] Engine passes overrides to `detect_silences_with_progress` instead of
  config defaults; without args detection behaviour is unchanged
- [x] `:help`, command palette and README show the new syntax
- [x] Engine test pins the `silencedetect=noise=…dB:d=…` invocation for an override run

## Comments

- **Emulation.** `reference.py` `TestSilence.__init__` (`wx.SpinCtrl` at
  `17805..17815` in the 8.1.0 transcript): `secs = SpinCtrl("5", min=2, max=120)`,
  `db = SpinCtrl("-3", min=-8, max=5)`; `OnTest` computes
  `db_vol = mean_volume − db` (or −30 when mean is 0) and runs
  `silencedetect=noise=<db_vol>dB:d=<secs>`. Config ranges in
  `src/config/mod.rs` already mirrored these; only the in-app entry point was missing.
- **Surface added.** `Action::DetectSilences { min_seconds, db_modifier }` with
  both `Option<i64>`; `parse_silence_detect` validates the stenora ranges; `None`
  falls back to `EngineSettings` from config. The `(use config)` form keeps
  keymap/pedal bindings argument-less as before.
- **Tests.** Action parser (defaults, one-arg, both-args, five rejection cases)
  plus engine override run asserting `silencedetect=noise=-15dB:d=3` for
  `min 3 / modifier −5` with mean −20 dB.
- **No push performed.**
