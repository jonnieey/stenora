# `stenora ts --at` — style resolution notes

`stenora ts --at` is a pure formatting surface over the same rows the session
reads. It exists so a transcriber can check a style without playing audio;
later protocol and insertion paths reuse the formatter and resolver.

## Command shape

```sh
stenora ts --at [[HH:]MM:]SS[.fff] \
            [--type standard|unclear|unclearends|user1|user2|user3|bookmark|comment|table|on-screen-display] \
            [--style-id N] [--client N] [--database PATH] \
            [--timecode-offset DURATION] [--stamp-string | --json]
```

- `--at` is a position. A plain number is seconds; `ms`/`s` suffixes are also
  accepted. `HH:MM:SS` requires minutes and seconds below 60; `MM:SS` allows
  minutes above 59 (the reference renders total minutes above an hour). A
  leading decimal point (`.5`) is rejected; write `0.5`.
- `--style-id` is the reference's `style_id_override`; `0` disables it. IDs are
  scoped to a `Style_type`: `--style-id 7` finds the `Timestamp` row 7 unless
  `--type` selects another type.
- `--client` selects the row used for the client-style step. Omitting it (or
  passing `0`, the reference's spin-control sentinel) models "no client
  selected", which goes to style 0. A client row with a NULL style column also
  falls back to style 0, with a report; the reference itself would raise on
  `int(None)`, so this is a deliberate robustness extension.
- `--database` (visible alias `--db`) defaults to the per-OS data location from
  ADR-0004. A missing *default* database uses the empty store, which resolves
  through the generated default and reports the fallback; an explicit
  `--database` that does not exist is an error.
- `--stamp-string` prints the block consumed by the LibreOffice macro;
  `--json` prints the timestamp, every style field and the resolution
  provenance.

## Exit codes

| Code | Meaning |
| --- | --- |
| `0` | Success (also `--help` / `--version`) |
| `1` | Runtime failure: missing explicit database, position out of range, unreadable style row |
| `2` | Usage failure: bad `--at`/offset value, unknown flag or type |

## Request types vs stored style types

The reference has ten timestamp requests but only six `TimeStampStyles`
types. Bookmarks, comments, table timestamps and the OSD timecode request all
resolve through the `Timestamp` style. `Unclearends` reads the client's
**`Unclear_style`** column, while its row is looked up as type `Unclearends`.
Only the OSD request adds the per-file timecode offset.

## Fallback order

The resolver reproduces the reference's `macro_calc_Timestamp`
(`reference/usr/share/stenora/reference.py:6849`):

1. explicit override id, when nonzero;
2. the selected client's style id for the type;
3. style id 0 (only when no client row was found);
4. the generated default.

Every fallback is reported on stderr (and in `--json`'s `fallbacks`). This
includes the override-missing path, which the reference falls through
silently.

One reference nuance is deliberately preserved. The source branches on whether
the `Clients` query returned a row, not on whether the style lookup succeeded:

- no client row → look up style 0;
- client row present → use its style id, and if that row is missing go straight
  to the generated default (no style-0 retry).

So style 0 is reached when no client row is found (including the
"no client selected" id `0`) or, in this implementation, when the client's
column is NULL. It is **not** retried when a client points at a deleted style
row. See `missing_client_style_row_goes_straight_to_generated_default` and the
`reference.py:6864-6871` branch that this mirrors.

## Generated default

When no row can be found, the reference builds a style in code:

| Type | Prefix | Suffix | Other fields |
| --- | --- | --- | --- |
| `Timestamp` | `(` | `)` | `:` delimiter, Normal/Normal/Normal, no font, format 0, hmformat 0, precision 1 |
| `Unclear` | `[Unclear ` | `]` | same |
| anything else | `(<Type> ` | `)` | same |

Colours are carried through with `#` stripped from both ends, exactly as the
reference's `.strip("#")`. A named colour (for example `red`) is left as the
name here; resolving names to hex happens on the insertion path.

## What the tests pin

- All 2016 golden-table cases still go through `format_timestamp`.
- The CLI is run for all 112 `format` × `hmformat` × `precision` combinations
  against a real SQLite fixture (one row per combo) at four positions: zero,
  below one second, exactly two minutes, and above one hour.
- Seeded `Timestamp`/`Unclear`/`Unclearends` rows, missing user styles,
  override fallback, missing client, NULL client style, a client pointing at a
  deleted style row, style-0 fallback with a distinct row, and the generated
  default are all exercised.
- `Unclearends` is run against SQLite with distinct `Unclear_style` and
  `Unclearends_style` columns, so the shared-column rule is tested through the
  real query rather than only the in-memory store.
- The timecode offset applies to OSD and is ignored (with a warning) for other
  types; a negative effective position is an error, while a negative offset
  that stays positive is applied.
- Positions above one hour, below one second and exactly on a minute boundary
  are covered, as are JSON and `--stamp-string` field pass-through.
