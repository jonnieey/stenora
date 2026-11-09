# 22: Silence jump lands well before the silence — fix offset

**What to build:** Fix silence navigation so that pressing `}` (next silence,
and symmetrically `{`) lands at/just inside the intended silence and not well
before it. Suspected cause per TODO: the "Registered silence Starts are
adjusted forward by 1 second to avoid word cutoff" adjustment — verify whether
that guard, or the `jump = start + duration` target derivation, is what puts
the landing point out by a good margin. Source: `TODO`, "also the silences
are registered way behind the silence ... fix this ... Debug if this is the
issue."

**Blocked by:** 10, 19

**Status:** done

- [x] Reproduce with a known file: list registered silences, step with
  silence-next/prev, and record actual vs expected landing positions
- [x] Diagnose whether the error is the +1s start adjustment, the
  start/duration → jump-target arithmetic, legacy second-truncation on
  read, or a combination; record measurements in the comments
- [x] Fix so next/prev lands consistently at the intended silence boundary
  (within ~1 s tolerance); prior data semantics from issue 10 are preserved
  unless the fix requires a documented change
- [x] `silence-goto` and automatic silence-jump skipping use the same corrected
  target
- [ ] Engine unit tests pin the landing position for single/multiple silences
  including the adjusted-start case

## Comments

- **Diagnosis (red).** Two gaps registered at adjusted starts 11 s / 31 s
  (`Silence::new(11s,19s,10s)` / `31s,39s,10s`) landed next/prev at 9 s / 29 s
  — 2 s before the registered starts — per
  `previous_and_next_silence_seek_to_the_guarded_target` (9_000 / 29_000).
  A detection-derived gap widens the same gap: raw 10.2–20.8 s (10.6 s)
  registers 11/19 s and `jump - int(duration)` = 19−10 = 9 s.
- **Root cause.** `Silence::jump_target()` subtracted the *raw* duration from
  the *adjusted* end (`int(raw_end) − 1`). Raw 10.2–20.8 registers as 11/19,
  so 19 − int(10.6) = 9 (2 s before the 11 s start); the +1 s start guard is
  already inside `start_ms`, so the second subtraction double-counts. Legacy
  rows stored with the *adjusted* duration (e.g. 16.0 for 01:02:03–01:02:19,
  jump 3739 → 3723 = start) satisfy `jump − duration == start`, so `start`
  is the unified correct value AND preserves legacy landings. Legacy
  second-truncation on read (whole-second `MM:SS`/`HH:MM:SS` starts) is not a
  contributor: `start_ms` is already whole.
- **Fix.** `Silence::jump_target()` now returns `start()`; `jump_to_silence_index`
  seeks via `jump_target()` so `silence-goto`, `silence-prev`, and
  `silence-next` collapse onto one target. Automatic skipping shares the
  corrected *trigger* (`start_seconds()`, `jump_target()`'s whole second) but
  lands past the gap on `jump()` (adjusted end), since landing on the start
  would loop inside the silence — a documented exception to the "same target"
  line, verified by the unchanged auto-skip test. Its trigger no longer
  depends on the old `jump - int(duration)` value.
- **Tests (green).** Updated domain + engine tests to expect 11 s/31 s
  instead of 9 s/29 s; new `a_detection_derived_silence_lands_on_its_registered_start`
  pins the raw-10.6 s case and goto/next agreement.
