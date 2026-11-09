# Equaliser and filters

Stenora replaces the legacy app's GStreamer/LADSPA audio chain with one mpv `af`
chain. The 15 bands use ffmpeg's `equalizer` biquad and the three filters use
`lowpass`, `highpass` and `bandreject` through mpv's `lavfi` bridge.

## The presets

The distribution's `stenoraequaliser/*.pre` files are converted into
`assets/eq/presets.toml`, one `[[preset]]` table per file, with the 15 gains in
the same order as the reference:

```
50, 100, 156, 220, 311, 440, 622, 880,
1250, 1750, 2500, 3500, 5000, 10000, 20000 Hz
```

All 23 shipped presets are available by name (`Bass`, `CleanLowSpeed`,
`Female_Voice`, `Telephone`, …). `Default` is flat. A user may add presets in
`<data dir>/eq/`:

```toml
# One preset per file; the file name is the preset name unless `name` is set.
name = "Interview room"
gains = [-3.0, -3.0, 0.0, 0.0, 1.0, 1.5, 1.5, 1.0, 0.0, 0.0, 0.0, -1.0, -1.0, -2.0, -2.0]
```

A legacy comma-separated `<name>.pre` file in the same directory is accepted
too, so a personal legacy-format preset keeps working. A user preset overrides a
shipped preset of the same name. A malformed file is reported as a warning and
skipped. A requested preset that does not exist degrades to `Default` with a
notice; the session never fails.

## The documented range

Each band accepts **−70 dB to +30 dB**, the range of the reference's sliders.
`eq gain` rejects a value outside it; `eq adjust` clamps to it. The command
line numbers bands 1–15 in the frequency order above.

## Per-job power

The active preset is stored in the existing `Stenora.Eq_setting` column. A plain
preset name keeps the reference's format. When the live settings differ from
the preset and configuration, the changed fields are appended:

```
Default
Default|gains=-16,-16,6.5,...|enabled=1|hpf=1|lpf=0|notch=0
```

That keeps an old database readable and lets live band and filter changes
survive a restart for the same job. Opening a different job restores that
job's setting; a job with no setting uses `eq.preset` from `config.toml`.

The configured filter defaults live in `config.toml`:

```toml
[eq]
preset = "Default"
enabled = false

[eq.high_pass]
enabled = false
cutoff_hz = 36.11
stages = 1

[eq.low_pass]
enabled = false
cutoff_hz = 8000.0
stages = 1

[eq.notch]
enabled = false
center_hz = 3000.0
bandwidth_hz = 295.83
stages = 1
```

The constants come from the reference: `mbeq`'s 15 centres and gain range,
high-pass 36.11 Hz, low-pass 8000 Hz, notch 3000 Hz with 295.83 Hz bandwidth,
one stage each. Each filter's `stages` accepts 1–10, matching the reference's
spinners. The status line marks a manually changed preset with `*`
(for example `eq Bass *`) so the active name is not silently misleading.

## Output is not sample-identical

This is deliberate and important when comparing a rendered file with the old
application:

- **Different filter topology.** LADSPA `mbeq` uses its own biquad
  coefficients. ffmpeg's `equalizer` is a peaking EQ with Q/bandwidth
  parameters; Stenora uses a one-octave width. The same gain curve therefore
  does not produce bit-identical samples.
- **Different IIR filters.** LADSPA's `iir` high-pass, low-pass and notch use a
  different coefficient set and `stages` model from ffmpeg's second-order
  filters. Stenora repeats the ffmpeg filter once per stage, which is
  functionally similar but not the same arithmetic.
- **Different summing and rounding.** Each implementation accumulates the
  bands in its own precision. Levels within a fraction of a dB can differ.

The presets are **functionally similar, not sample-identical**, to the previous
equaliser. Use them to shape speech, not as a bit-exact migration oracle.

## Live changes

Changing a preset, band or filter replaces mpv's `af` property. mpv rebuilds
the chain on the fly and may briefly interrupt audio. This is expected; it is
also the reason the engine applies the chain once when a file opens and only
sends a new one when something actually changes.

## Commands

```
eq                    list the available presets
eq on | off | toggle  enable the 15 bands
eq preset NAME        load a preset
eq gain BAND DB       set a band (1-15) within -70..+30 dB
eq adjust BAND DB     add to a band, clamped to the range
eq highpass [on|off|toggle]
eq lowpass  [on|off|toggle]
eq notch    [on|off|toggle]
```

They are ordinary actions, so they work from the `play`/`serve` command line,
the `:` palette in the TUI, and any key or pedal binding.
