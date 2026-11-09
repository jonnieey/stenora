# Stenora LibreOffice extension additions

The shipped `.oxt` stays the compatibility contract: its 55 macros,
accelerators and add-on definitions are not touched. These two new macros move
monitored logging and text shortcuts into Writer (ADR-0005), so key capture no
longer needs X11 RECORD, XTEST or window-title matching.

| Macro | Purpose |
| --- | --- |
| `macros/stenoraWriterMonitor.py$stenora_WriterMonitor` | Start/stop monitored logging and key tracking with an `XKeyHandler`, send finished sentences to the session, expand shortcuts in the document, and fire a timestamp for a configured tracked key. |
| `macros/stenoraSentenceSearch.py$stenora_SentenceSearch` | Search the loaded file's logged sentences through the session and seek to a selected row. |

## Packaging

The base extension is reference-only and is not in this repository. Overlay
the new macros onto a copy of the shipped file:

```sh
python3 extension/build_extension.py /path/to/base.oxt stenora-test.oxt
```

The script copies every original zip entry unchanged and only adds the files
in `macros/`.

## Using the macros

Assign hotkeys to either macro from **Tools → Customize → Keyboard**, or run
them from **Tools → Macros → Run Macro** under
`My Macros → stenora.oxt → macros` (the extension id is `stenora.oxt`).

`stenora_WriterMonitor` is a toggle. Starting it installs the key handler, sends
`monitor`/`trackon` to the session when those flags are not already on, and
loads the shortcuts file path reported by `get_monitoring`. Finishing a
sentence (`.`, `!`, `?`, Enter or Tab) sends it with the `sentence` command;
the session stamps it with the current audio position. Running it again, or
pressing Shift+Ctrl+Alt+K, removes the handler and sends `monitor`/`trackoff`.

The handler is attached to the document's controller, so changing Writer's
window focus does not stop it. If the document is closed, LibreOffice disposes
the controller and the handler with it.

## Constraints

- No synthetic keystrokes and no window-system capture. This is the same
  `com.sun.star.awt.XKeyHandler` path the shipped `fsTracker` macro uses.
- Shortcut expansion reads the shortcuts file directly; it does not round-trip
  through Stenora.
- If Stenora is not running, the macro reports it and leaves the document
  untouched. The session itself continues normally without the extension.
- Tracked keys use the `get_monitoring` reply for the configured characters
  and timestamp macros, so no separate INI file is read.
