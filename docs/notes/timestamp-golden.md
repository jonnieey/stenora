# Timestamp golden table — provenance

`fixtures/timestamp-golden.json` pins the behaviour of the timestamp
formatter. It was generated **during foundation work** from the never-committed
Python reference sources, not written by hand and not ported from memory.

## Sources (local to the maintainer machine, deliberately not committed)

| Version | File | sha256 |
| --- | --- | --- |
| Footswitch3 8.1.0 (daily-driver baseline) | `fs3.py` | `5117a9ccbbfd06772f7b7a553c41b1e48360ee8da46b30e6ec809c7bc4b78557` |
| Footswitch3 8.6.0 (shipped in the Debian distribution) | `FS3_NON_DEBIAN/usr/share/footswitch3/fs3.py` | `831da70bed50b938cea69d734d95479b6a26bcb764cf7b49d387eb66f89619a2` |

Both versions' `macro_calc_Timestamp` are byte-identical apart from trailing
whitespace (verified by extracting both with the Python `ast` module and
diffing the segments), so one table covers both. `calc_Timestamp` (the plain
`hh:mm:ss` display function) is identical across versions as well but is not
covered here — it is not a timestamp-insertion path.

## Method

1. `macro_calc_Timestamp` was extracted from the reference file(s) with
   `ast.parse` + `ast.get_source_segment`, dedented, and `exec`'d — the real
   code ran, unmodified, never a reimplementation.
2. It was driven through a mocked `self` (a fake cursor whose `fetchone()`
   returns the style row, `style_id_override = 1` to take the override path),
   with `Notify` stubbed to a no-op and `fsColours` empty. Style inputs are
   passed pre-stripped and pre-mapped (as the reference's own DB row would be).
3. Every combination was executed against the real function; the returned
   `(time_stamp, …, stamp_string)` tuple was recorded verbatim.
4. Outputs produced from 8.1.0 were compared case-by-case against 8.6.0: all
   2016 identical, otherwise generation aborted.
5. The committed table is the result of that run. Nothing was edited by hand.

## Axes covered

- `Stamp_hmformat` 0–6 × `Stamp_format` 0–3 × `Precision` 0–3 = 112 combos.
- Positions (milliseconds): 0, 1, 500, 999, 1000, 1234, 1250, 2675, 59995,
  61500, 120000, 3599500, 3600000, 3661234, 59999500, 360000000 — sub-second,
  exact-second, exact-minute, minute-rounding carry, over-one-hour, and
  100-hour positions.
- Two styles: `default` (`(`…`)`, `:` delimiter, Normal everything, no font)
  for all 112 combos × 16 positions (1792 cases), and `custom` (`[`…`]`, `.`
  delimiter, Bold/Italic/Underline, `monospace` 12, hex colours) at positions
  120000 and 3661234 × all 112 combos (224 cases) to pin prefix/suffix/
  delimiter pass-through and the font path of `stamp_string`.

## What it pins beyond the strings

`stamp_string` is recorded verbatim, pinning the second return value of
`macro_calc_Timestamp`: the `\n`-separated weight/slant/underline/font/
textcolour layout consumed by the LibreOffice macro to apply character
formatting on insertion.

## How Rust consumes it

`src/golden_timestamps.rs` (a crate unit test) embeds the fixture with `include_str!`, asserts
that every one of the 112 default combos appears, runs `format_timestamp` over
every case, and fails with the list of mismatches. This is the gate for any
change to `src/timestamp.rs`. Issue 03 exposes the same formatter through
`stenora ts --at`; the style-resolution and CLI rules are recorded in
`docs/notes/timestamp-cli.md`.

The Python percentage semantics (`%#06.3f` and friends, including the
`%#02d`-at-precision-0 quirk and half-even ties) are deliberately pinned here
instead of being reproduced from memory. See `docs/notes/reference-traps.md`.

## Regenerating (if ever needed)

Requires a checkout of the two reference sources (they are `.gitignore`d and
must stay uncommitted). The generation script was kept out of the repository
on purpose: the table is the artefact; the sources stay out. A faithful
regeneration is: extract `macro_calc_Timestamp` via `ast`, `exec` it with the
mocked context described above, iterate the axes and positions listed here,
and require the two versions to agree — then overwrite this file.
