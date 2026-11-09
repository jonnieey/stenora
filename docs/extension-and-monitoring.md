# Extension and monitoring

Stenora never captures keys itself (ADR-0005). The shipped `stenora.oxt` is the compatibility contract: its 55 macros, accelerators and add-on definitions are not touched. Two added macros move monitored logging and text shortcuts into Writer, using the same `com.sun.star.awt.XKeyHandler` the shipped tracker already uses — no X11 RECORD, XTEST or window-title matching.

| Macro | Purpose |
| --- | --- |
| `stenoraWriterMonitor` | Start/stop monitored logging and key tracking; send finished sentences to the session; expand shortcuts in the document; fire a timestamp for a configured tracked character |
| `stenoraSentenceSearch` | Search the loaded file's logged sentences through the session; seek to a chosen row |

## Packaging onto the base extension

The base `.oxt` is reference-only and is not in this repository. Overlay the two macros onto a copy of your existing extension:

```sh
python3 extension/build_extension.py /path/to/base.oxt stenora-test.oxt
```

The script copies every original zip entry unchanged and only adds `macros/stenoraWriterMonitor.py` and `macros/stenoraSentenceSearch.py`. Install `stenora-test.oxt` via **Tools → Extension Manager → Add…**, restart LibreOffice, and confirm both macros appear under **Tools → Macros → Organize Macros → Python → stenora.oxt → macros**. Assign hotkeys from **Tools → Customize → Keyboard**, or run them from **Tools → Macros → Run Macro** (`stenora_WriterMonitor` is a toggle; Shift+Ctrl+Alt+K also stops it).

## Configuration

`config.toml`:

```toml
[monitoring]
enabled = true
background = false
background_wait = false
track_keys = [".", "?", "None"]
```

`keybind.toml`:

```toml
[macros]
hotkeys = ["S", "B", "None"]
```

Create `~/.config/stenora/shortcuts.txt` (one abbreviation per line, `abbr|expansion`; a literal `\n` in an expansion makes two paragraphs):

```text
btw|by the way
tyvm|thank you very much
multi|first line\nsecond line
```

The extension reads this file directly; Stenora only reports its path through `get_monitoring`, together with the shortcuts flag, monitor flag, tracker flag, the three tracked characters joined by `|`, and the three timestamp macros they fire.

## Monitored logging

Run `stenora_WriterMonitor` in Writer. Expected: a message says monitored logging is ON with the count of loaded shortcuts; the Stenora status area shows `get_monitoring` followed by `monitored logging is on` and `Writer key tracking is on`.

- Typing a sentence ending with `.`, `!`, `?`, Enter or Tab (at least 3 characters) sends it with the `sentence` command. The session stamps it with the loaded file, the audio position at that moment, and the configured timestamp display, and inserts a `Words` row. With no loaded file or a non-positive position, the sentence is dropped.
- Inspect live while the session runs: `sqlite3 ~/.local/share/stenora/stenora.db "SELECT filename, timestamp, words FROM Words ORDER BY rowid;"`. Rows survive a restart; `stenora db delete <file>` cascades to that file's `Words` rows.
- The handler is attached to the document's controller, so focus changes between Writer documents keep it attached to the original; closing that document disposes it. Running the macro again (or Shift+Ctrl+Alt+K) removes the handler and sends `monitor`/`trackoff`; typing then adds no rows.
- `trackon`/`trackoff` only record extension tracker state and emit a notice — Stenora captures nothing.

### Search-and-seek

Run `stenora_SentenceSearch` in Writer, type a word (or leave selected text) and press **Search**. The dialog lists `<timestamp>\t<words>` rows for the **loaded file only**; selecting a row sends the ordinary `seek<N>` command, so playback lands near the stored sentence end (the reference five-second pre-roll applies). A query matching no words falls back to timestamp search, then to every sentence for that file. `%` and `_` remain SQL wildcards.

### Shortcut expansion

With monitored logging on, type `btw` and a space: the document replaces it with `by the way`, and the sentence log contains the expanded text. Multi-line entries insert two paragraphs. The `shortcut` command records the expansion locally so the shipped `get_Shortcut` still answers the last pair afterwards. The shipped `fsShortcutOn` toggle still works; with shortcuts toggled off, abbreviations stay literal.

### Tracked-key timestamps

With `track_keys = [".", …]` and `hotkeys = ["S", …]` aligned by position, typing `.` fires `fsTimeStamp.py$fs_TimeStamp` through `lowriter`, exactly as the shipped tracker did. `lowriter` must be on `PATH`. The first run may take a moment while LibreOffice starts its helper.

## Troubleshooting

| Symptom | Check |
| --- | --- |
| "Stenora is not running, or its protocol port is closed" | Start the session first; `ss -ltn \| grep 5005` |
| "Open a Writer document first" | Run the macro with a Writer document focused |
| Sentences never appear in `Words` | Audio loaded and positioned? |
| Timestamps look wrong | Audio position vs `timestamps.time_display` |
| Shortcuts don't expand | `[monitoring] enabled = true`, `shortcuts.txt` uses `abbr\|expansion`, session `shortcuts` toggle on |
| Tracked key does nothing | `track_keys` and `[macros] hotkeys` lined up; `lowriter` on `PATH` |
| Extension macros are missing | Restart LibreOffice; `.oxt` enabled for the current user profile |

A full step-by-step live test walk-through is in `guide.md` at the repository root.

> **Next:** [Foot pedal](pedal.md) — Linux `evdev` bindings, device resolution, classic hold modes and the VEC quirk.
