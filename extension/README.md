# Stenora LibreOffice extension

These macros move monitored logging and text shortcuts into Writer
(ADR-0005), so key capture no longer needs X11 RECORD, XTEST or
window-title matching. They ship inside the committed `stenora.oxt` (see
Packaging below), together with the original 55 shipped macros whose
menus, toolbars, accelerators and message strings were renamed from
Footswitch to Stenora.

| Macro | Purpose |
| --- | --- |
| `macros/StWriterMonitor.py$St_WriterMonitor` | Start/stop monitored logging and key tracking with an `XKeyHandler`, send finished sentences to the session, expand shortcuts in the document, and fire a timestamp for a configured tracked key. |
| `macros/StSentenceSearch.py$St_SentenceSearch` | Search the loaded file's logged sentences through the session and seek to a selected row. |
| `macros/StStart.py$St_Start3` (plus `Start3b`/`Start2`/`Start2b`) | Launch `stenora tui` in a terminal emulator from Writer, passing the document's folder via `--start-dir` / `$STENORA_START_DIR`. |

## Packaging

The complete standalone extension is committed at `extension/stenora.oxt`
and embedded in the `stenora` binary. Generate it to any path:

```sh
stenora generate-oxt /tmp/stenora.oxt
```

No separate FS3 installation is required. The package contains the full macro
library (menus, toolbars, accelerators and message strings adapted for Stenora)
plus the three Stenora macros below. Credit: [FS3 (footswitch3)](https://sourceforge.net/projects/footswitch3/)
by RolfofSaxony. See the `COPYRIGHT` file inside the package for provenance
and licensing details.

The committed `stenora.oxt` is the source of truth for the package: if you
edit `extension/macros/*.py`, update those entries inside
`extension/stenora.oxt` (re-zip one entry at a time), and rebuild the
binary before distributing.

## Using the macros

Assign hotkeys to either macro from **Tools → Customize → Keyboard**, or run
them from **Tools → Macros → Run Macro** under
`My Macros → stenora.oxt → macros` (the extension id is `stenora.oxt`).

`St_WriterMonitor` is a toggle. Starting it installs the key handler, sends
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
