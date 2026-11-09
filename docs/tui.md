# Terminal interface (`tui`)

`stenora tui` is the everyday workspace: one screen with the file, position, total length, progress bar, playback state, a status area (last action + last LibreOffice request + notices), a whole-file waveform and three panes. The screen refreshes from engine observations only, so a paused file leaves the display still while pedal, Writer and keyboard stay responsive. Resizing reflows the layout; quitting (`q`, `Esc` or `Ctrl+C` in normal mode) restores the alternate screen, cursor and raw mode even if the session fails.

```sh
stenora tui interview.flac
stenora tui                                  # start with no file loaded
stenora tui --start-dir /docs                # browser start dir (or $STENORA_START_DIR)
```

## Tabs, panes and the waveform

- **Global tabs:** `Transcription` (default), `Files`, `Settings`, `About` — `1`–`4` jump directly, `h`/`l` cycle, `gt`/`gT` cycle, `tab` / `:tab <name>` switch by command.
- **Status sub-tabs** (`h`/`l` when focus is on Status): `Status` (file/state/rate/volume/loop/eq summary), `Queue`, `Silences`, `Log`. `tab` moves focus to the next pane; `shift+tab` moves back.
- **Recent pane:** recent files with resume positions; `enter` reopens a recent entry at its saved position. `:recent` / `R` reloads the queue and recent lists.
- **Queue pane:** queued files with job-status labels and client chips; `enter` opens, `d` removes the selected entry, `Q` adds the current file, `C` cycles the focused row's client (last stop: unassigned).
- **Log pane:** independently scrolling session notices, protocol requests and errors (`j`/`k` scroll the focused pane, `gg`/`G` first/last row).
- **Waveform deck:** whole-file overview decoded in the background by ffmpeg (2048 RMS buckets at 11 025 Hz, downsampled/averaged per column, loudest column normalised for display). Until peaks arrive a placeholder envelope is shown. Clicking the deck seeks; the toggle is in the minimal view and `layout` settings. The deck's top row also carries the `EQ: <preset> ▾` chip (next to the file name, so it survives narrow terminals where the control row drops chips): clicking it — or pressing `e` — cycles the equaliser preset (see [Audio processing](audio-processing.md#presets)).

Commands to reshape the screen: `:pane status|recent show|hide|toggle|collapse`, `:panes` (show all), `:minimal`, `:mouse on|off|toggle`.

## Modes and keymaps

Two presets in `keybind.toml` (`preset = "vim"` default, `"classic"` historical). The vim preset follows lexi-tui's modal model:

| Mode | Enter | Notes |
| --- | --- | --- |
| normal | default | Full transcription loop; `Esc` cancels a prefix or quits |
| insert (`i`) | `i` | Plain text entry (rename/client forms) |
| visual (`v`) | `v` | Selection in lists |
| command (`:`) | `:` | Command line (below) |
| search (`/`) | `/` | Incremental filter of the queue/recent panes; `Esc` clears |

A prefix (`T`, `z`, `g`) opens the which-key bar listing valid continuations; `Esc` cancels. A count repeats a motion (`3h` jumps back three steps, `10]` ten silences). `?` lists every mode, key sequence and command. Inside help, `/` or `Ctrl+F` opens a case-insensitive search: typing live-filters the help to matching lines (keeping their section heading) and highlights every match, `Enter` applies the filter so `j`/`k` scroll it, `Esc` clears the filter (a second `Esc` closes help). Individual `[keys]` overrides beat the preset; an empty action unbinds; bad sequences are reported by `config check` and on screen start.

### Reference vim keys (abridged — press `?` for the full table)

| Keys | Action |
| --- | --- |
| `space` / `p` / `P` / `s` | play-pause / play / pause / stop |
| `h` / `l`, `H` / `L` | ordinary and long jumps (`H`/`L` also cycle sub-tabs in some contexts) |
| `0` / `$` | seek to start / end |
| `t` / `u` | standard / unclear timestamp |
| `T e`, `T 1`–`T 3`, `T b`, `T c`, `T t`, `T o` | unclear-ends, user1–3, bookmark, comment, table, on-screen-display timestamps |
| `z s`, `z e`, `z i`, `z c` | loop start, loop end, instant loop, clear |
| `+` / `-`, `r` | faster / slower, normal speed |
| `>` / `<`, `m` | volume up / down, mute |
| `[` / `]` | previous / next silence |
| `tab` / `shift+tab` | focus the next / previous pane |
| `j` / `k` | move selection / scroll focused pane |
| `enter` | open selected queue or recent file |
| `d` | remove selected queue entry |
| `e` | open the keyboard file browser |
| `o` | toggle loop (best-effort "instant") |
| `e` (eq cycle) / `c` | cycle equaliser preset / collapse focused pane |
| `^T` | timestamp at cursor (Timestamp context menu action) |
| `ctrl+t` | toggle mouse capture |

`preset = "classic"` switches to `F1`–`F10` function keys and the reference's `Ctrl`/`Alt` menu accelerators.

## Command line (`:`)

`:` accepts every playback action spelling (`:rate 1.5`, `:seek 12:30`, `:jump -4`, `:eq preset Telephone`, `:silence-detect`), a bare position (`:12:30`), and screen commands. `Tab` completes command names, queue/eq subcommands and file paths; `Up`/`Down` walk history; quoted arguments keep spaces in paths.

| Command | Meaning |
| --- | --- |
| `open FILE` · `browse [DIR]` | Open a file directly; open the keyboard file browser (optionally at a directory) |
| `recent` | Reload recent files |
| `tab transcription\|files\|settings\|about` · `tab-next` · `tab-previous` | Switch global tab |
| `focus status\|queue\|recent\|log` · `util status\|queue\|silences\|log` | Focus a pane / select a Status sub-tab |
| `pane status\|recent show\|hide\|toggle\|collapse` · `panes` · `minimal` | Show, hide, collapse panes; show all; toggle minimal view |
| `mouse on\|off\|toggle` | Mouse capture |
| `queue add\|list\|remove\|clear\|next\|prev\|play\|random` | Queue operations (see [Jobs, queue and clients](jobs-queue-and-clients.md)) |
| `delete [FILE]` | Delete a job record |
| `mark-finished` | Mark current job finished |
| `stamps [kind]` · `stamps new [kind]` · `stamps delete ID [kind]` | Show the resolved format; clone-and-create a custom style; delete a custom style (style 0 is never deletable). See [Timestamps and speakers](timestamps-and-speakers.md) |
| `clients` | List/add/rename/delete stamp-context clients (see jobs doc) |
| `client assign <id/name> FILE...` · `client unassign FILE...` | Assign files to a client |
| `help` · `quit` | Help overlay; leave the screen |

## File browser

Entirely keyboard-driven (`e`): `j`/`k` move, `enter`/`l` open a directory or choose a file, `h` goes to the parent, `.` toggles dotfiles, `a` adds the file to the queue, `Esc` closes. It starts in `--start-dir` / `$STENORA_START_DIR` / the working directory (the LibreOffice `StStart` macro passes the Writer document's folder), then `$HOME`.

## Help overlay

`?` (or `:help`) opens the help overlay: every mode, key sequence and command in one scrollable list (`j`/`k`, `PgUp`/`PgDn`, `gg`/`G`; `Esc`, `q` or `?` closes). Inside help, `/` or `Ctrl+F` opens a case-insensitive search: typing live-filters the help to matching lines (keeping each match's section heading) and highlights every match, with a match count in the search bar. `Enter` applies the filter so `j`/`k` scroll the narrowed list; `Esc` cancels and clears the filter (a second `Esc` closes help).

## Mouse

On by default (`layout.mouse = true`). Click the progress bar / waveform to seek, click a list row to focus and select, wheel-scroll the pane under the pointer. Every pointer action has a keyboard equivalent. `ctrl+t` or `:mouse off` restores the terminal's own text selection — the status line shows `mouse off`.

## Stamps and clients inside the TUI

The `:stamps` overlay shows the resolved timestamp format for a kind, at the current position and current client, and lets you clone it into a custom style (`j`/`k` move between fields, `i` edits, `enter` saves/uses, `Esc` abandons, `a` assigns to a client). The `:clients` overlay manages clients. See [Timestamps and speakers](timestamps-and-speakers.md) and [Jobs, queue and clients](jobs-queue-and-clients.md).

> **Next:** [Timestamps and speakers](timestamps-and-speakers.md) — the formatter, the fallback chain, `stenora ts` and custom styles.
