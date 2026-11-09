# Live LibreOffice transcription test guide

This guide walks through exercising issue 16 in a real Writer session, before
the release-packaging ticket. It covers monitored logging, sentence storage,
search-and-seek, shortcut expansion, key tracking, focus changes, and the
no-extension case.

The reference Python implementation and its `.oxt` are intentionally **not**
committed to this repository. You need an existing `stenora.oxt` to
overlay; the build script copies every original entry unchanged.

## 1. Prerequisites

- Linux with a working audio output and `mpv` on `PATH`.
- LibreOffice Writer with Python scripting enabled.
- Rust toolchain (`cargo`).
- `sqlite3` for inspecting the test database.
- A short audio file and a Writer document you are happy to use as scratch.

Check the basics:

```sh
mpv --version
sqlite3 --version
lowriter --version
```

## 2. Build Stenora

From the repository root:

```sh
cargo build --release
./target/release/stenora --version
```

Optional, but useful while testing: create the default configuration files.

```sh
./target/release/stenora config init
```

On Linux this writes:

| File | Path |
| --- | --- |
| Behaviour | `~/.config/stenora/config.toml` |
| Key bindings | `~/.config/stenora/keybind.toml` |
| TUI | `~/.config/stenora/tui.toml` |
| Database | `~/.local/share/stenora/stenora.db` |
| Shortcuts | `~/.config/stenora/shortcuts.txt` (created by you) |

`XDG_CONFIG_HOME` / `XDG_DATA_HOME` are respected.

## 3. Configure monitoring for the test

Edit `~/.config/stenora/config.toml`:

```toml
[monitoring]
enabled = true
background = false
background_wait = false
# Character 1 fires the macro named in keybind.toml's [macros] hotkeys[0].
track_keys = [".", "?", "None"]
```

Edit `~/.config/stenora/keybind.toml`:

```toml
[macros]
# "S" = standard timestamp, "B" = bookmark, "A" = annotation,
# "U" = unclear, "OSD" = time code, "TABLE" = table timestamp.
hotkeys = ["S", "B", "None"]
```

Create `~/.config/stenora/shortcuts.txt`, one abbreviation per line:

```text
btw|by the way
tyvm|thank you very much
multi|first line\nsecond line
```

The extension reads this file directly; Stenora only reports its path.

## 4. Build and install the standalone extension

Generate the complete extension — manifest, description, full macro
library and the three Stenora macros — from the binary itself; no legacy
`stenora.oxt` is required:

```sh
stenora generate-oxt /tmp/stenora.oxt
```

The committed package `extension/stenora.oxt` is embedded in the binary and
copied verbatim. It includes the original 55 shipped macros, accelerators
and add-on definitions, renamed to Stenora, plus `stenoraWriterMonitor`,
`stenoraSentenceSearch` and `stenoraStart`.

Install it:

1. Open LibreOffice Writer.
2. **Tools → Extension Manager → Add…**
3. Select `/tmp/stenora.oxt`.
4. Restart LibreOffice when prompted.

Confirm the macros are visible under
**Tools → Macros → Organize Macros → Python → stenora.oxt → macros**:

- `stenoraWriterMonitor`
- `stenoraSentenceSearch`

If they are not there, verify that Python macros are enabled and that the
extension installed for the current user profile.

## 5. Start a session and open the document

Start a session with an audio file. The terminal interface shows the last
extension request and session notices, which is the easiest place to watch the
test:

```sh
./target/release/stenora tui /path/to/interview.flac
```

`stenora play /path/to/interview.flac` also listens on the protocol port, and
`stenora serve /path/to/interview.flac` prints events for scripted checks.

Then open your Writer document. Keep both windows open.

Confirm the protocol is listening:

```sh
ss -ltn | grep 5005
```

If the port is taken, Stenora prints a warning and continues without the
protocol; stop the other process or change `[protocol] port` in
`config.toml`.

## 6. Start monitored logging

In Writer, run
**Tools → Macros → Run Macro → stenora.oxt → macros → stenoraWriterMonitor →
stenora_WriterMonitor**.

Expected: a message says monitored logging is ON and how many shortcuts
loaded. The Stenora status area should show `get_monitoring`, then notices
`monitored logging is on` and `Writer key tracking is on`.

To make this convenient, assign a hotkey to the same macro with
**Tools → Customize → Keyboard**. The macro toggles on and off; Shift+Ctrl+Alt+K
also stops it.

## 7. Test sentence storage

Type several sentences into the Writer document, ending each with `.`, `!`,
`?`, Enter, or Tab. Use at least one sentence longer than three characters.

Inspect the database while the session is still running:

```sh
sqlite3 ~/.local/share/stenora/stenora.db \
  "SELECT filename, timestamp, words FROM Words ORDER BY rowid;"
```

Expected:

- one row per finished sentence;
- `filename` is the audio file currently loaded in Stenora;
- `timestamp` is the formatted audio position when the sentence ended
  (`MM:SS`, or `HH:MM:SS` with the default hour display);
- `words` is the sentence you typed.

Pause the audio at a known position before typing a test sentence to make the
timestamp easy to verify. Resume and repeat; the next row should carry the new
position.

Close the session and reopen the same audio. Confirm the rows are still there:

```sh
./target/release/stenora tui /path/to/interview.flac
sqlite3 ~/.local/share/stenora/stenora.db "SELECT count(*) FROM Words;"
```

Also test deletion: create a job record for the audio, then delete it with
`stenora db delete /path/to/interview.flac`. The `StenoraWordsT1` trigger should
remove that file's `Words` rows.

## 8. Test search and seek

1. Pause playback at a position well past the sentence you want to find.
2. Run **Tools → Macros → Run Macro → stenora.oxt → macros →
   stenoraSentenceSearch → stenora_SentenceSearch**.
3. Type a word from a logged sentence, or leave the selected text in the box,
   and press **Search**.
4. Select a result.

Expected:

- the dialog lists `timestamp words` rows for the loaded file;
- selecting a row closes the dialog and seeks the audio near the stored
  sentence end (the reference's five-second sentence-end pre-roll applies);
- a query that matches no words falls back to the timestamp search and then
  to every sentence for that file.

Check that results are scoped to the loaded audio: load a different file and
repeat. Sentences from the first file must not appear.

## 9. Test shortcut expansion

With monitored logging on, type `btw` and then a space.

Expected: the document replaces the typed abbreviation with `by the way` and
the sentence log contains the expanded text, not `btw`.

Test the multi-line entry by typing `multi`. The document should contain two
paragraphs. `get_Shortcut` should now answer for the shipped macro path; if you
run `fsShortcut` from the old toolbar, it should expand the last reported
abbreviation rather than close silently.

Toggle shortcuts off from the shipped `fsShortcutOn` macro, type another
abbreviation, and confirm it stays literal. Toggle it back on.

## 10. Test tracked-key timestamps

With `track_keys = [".", ...]` and `hotkeys = ["S", ...]`, type a full stop.
The extension should fire `fsTimeStamp.py$fs_TimeStamp` through `lowriter`, as
the shipped tracker did.

Expected: a timestamp is inserted in the document at the cursor. The first run
may take a moment because LibreOffice starts a helper process. If nothing
appears, check that `lowriter` is on `PATH` and that the shipped
`fsTimeStamp` macro is present in the installed extension.

## 11. Test focus loss and regain

1. Start monitored logging and type a sentence.
2. Switch to another application (browser, terminal, another Writer document).
3. Switch back to the original Writer document.
4. Type another sentence.

Expected: the handler is still attached to the original document and records
the second sentence. Sentences typed while another Writer document has focus
belong to that document's controller; the original handler is unaffected.
Closing the original document disposes its controller and the handler with it.

## 12. Test stopping monitoring

Run `stenora_WriterMonitor` again, or press Shift+Ctrl+Alt+K.

Expected:

- the message says monitored logging is OFF;
- the session notice says monitoring/tracking are off;
- typing no longer adds `Words` rows or fires tracked timestamps;
- the existing `fsMonitor` / `fsShortcutOn` toolbar buttons still toggle their
  session state and produce notices.

## 13. Test the no-extension case

1. Stop Stenora.
2. Disable or uninstall the test extension in the Extension Manager, or use a
   fresh LibreOffice profile without it.
3. Start `stenora tui /path/to/interview.flac`.

Expected: the session starts normally, playback and timestamps work, and the
TUI reports that Writer is not listening. Nothing crashes when no extension
connects.

If you want to test the opposite direction, start Stenora and then run a
shipped macro that expects the session; the session continues normally even
when the macro is absent.

## 14. Troubleshooting

| Symptom | Check |
| --- | --- |
| “Stenora is not running, or its protocol port is closed” | Start the session first; check `ss -ltn \| grep 5005`. |
| “Open a Writer document first” | Run the macro with a Writer document focused. |
| Sentences never appear in `Words` | Is audio loaded and positioned? `sentence` is dropped when the session has no file or a negative position. |
| Timestamps look wrong | Confirm the audio position in Stenora and `[timestamps] time_display`. |
| Search lists nothing | Confirm the search is for the loaded file; try a timestamp such as `01:`. |
| Shortcut does not expand | `[monitoring] enabled = true`, `~/.config/stenora/shortcuts.txt` exists and uses `abbr\|expansion`, and the session `shortcuts` toggle is on. |
| Tracked key does nothing | `track_keys` and `[macros] hotkeys` must line up by position; `lowriter` must be on `PATH`. |
| Extension macros are missing | Restart LibreOffice and confirm the `.oxt` is enabled for the current user profile. |

For a quieter trace of protocol traffic, run `stenora serve` in one terminal
and watch the newline-delimited events while driving Writer. The TUI status
area also shows the last extension request (`get_monitoring`, `sentence`,
`search`, `shortcut`, `monitor`, `trackon`, …).

## 15. Cleanup

- Stop the session with `q` / `quit`.
- Remove `/tmp/stenora-test.oxt`.
- Disable the test extension in the Extension Manager if you do not want it.
- Back up or remove the test database at
  `~/.local/share/stenora/stenora.db`.
- Restore `config.toml` / `keybind.toml` if you changed them only for the test.

## What to record

For the ticket, note:

- the audio file and approximate positions used;
- the exact `Words` rows produced (timestamp and text);
- whether search selected the right row and where playback landed;
- which shortcuts expanded and whether `get_Shortcut` answered afterwards;
- whether tracked-key timestamps fired;
- what happened across focus loss and regain;
- the session notices for start/stop;
- any LibreOffice or Stenora errors, with the console output.
