# 26: Command palette descriptions align and fit

**What to build:** The command palette's description column must start at
one shared position for every row and fit the description text in the box —
fix `draw_palette`'s fixed `kw = 12` column, which truncated nearly every
description past 12 characters.

**Status:** done

- [x] Description column is sized to the longest command in the current
  candidate list plus a two-space gap, so all descriptions share one
  start column
- [x] Description takes the remaining width and fits in the default
  72-wide palette box (longest row `silence-detect` + its help text)
- [x] TUI snapshot of the palette is regenerated; the old snapshot had
  enshrined the truncation (`add … add files t…`)

## Comments

- **Decision.** Dynamic column sizing over wrapping: wrapping would need
  multi-line rows and break `draw_list`'s one-line-per-candidate selection
  and click mapping. Resizing the column to the actual candidate widths
  gives uniform alignment with no box growth; on a narrow terminal the
  description falls back to ellipsis truncation, still aligned.
- **Implementation excerpt (src/tui/ui.rs).** `palette_column_widths`
  computes `command_width = max(value.len()) + 2` and
  `description_width = total − command_width`; `draw_palette` renders
  `fit(value, command_width)` and `fit(description, description_width)` in
  the same order for every row.
- **Tests.** New `the_palette_aligns_all_descriptions_in_one_column` pins
  the `si`-filtered palette: `detect silences [min seconds] [dB modifier]`
  fully visible and every description beginning at the same byte column.
  `every_mode_and_pane_has_a_snapshot` regenerated.
- **No push performed.**
