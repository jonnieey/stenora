# ADR-0005: Monitoring and shortcuts move into the LibreOffice extension

- Status: accepted
- Date: 2026-11-06

## Context

Footswitch3's monitored logging and text expansion capture keystrokes with the
X11 RECORD extension plus XTEST synthetic keystrokes, and match the target
window by title. That ties the feature to X11, to session focus state, and to
the exact window title scheme — broken on Wayland, Windows, macOS, and fragile
even on X11. The proven in-extension alternative (an `XKeyHandler` in the
LibreOffice extension) already exists in the shipped tracker macro.

## Decision

Key capture happens **inside the LibreOffice extension**, via the same
`com.sun.star.awt.XKeyHandler` pattern the shipped tracker macro uses:

- The extension accumulates sentences and sends finished sentences to Stenora
  over the existing loopback TCP 5005 socket on a new command; Stenora stores
  them in its `Words` table with the audio position at the moment of
  sentence end.
- Text expansion (shortcuts/abbreviations) is performed by the extension in
  the document, reading the shortcuts file directly; no round-trip through
  Stenora for the expansion itself.
- Stenora keeps `monitor`, `shortcuts`, `trackon` and `trackoff` as state
  toggles so the existing extension UI keeps working, but it no longer
  captures keystrokes itself.
- Timestamp-on-typed-character (key tracking) fires from the extension, which
  sends the command over the same socket.
- No X11 RECORD, no XTest, no window-title matching, no synthetic keystrokes —
  on any platform.

The `footswitch3.oxt` may be amended by adding monitoring macros, but the
existing 55 macros and their accelerator/add-on definitions stay untouched.

## Consequences

- The feature becomes genuinely cross-platform and focus-independent: if the
  extension is installed and Writer has focus, monitoring works.
- The failure mode is explicit: without the extension there is no monitoring,
  and no X11-specific fallback remains to maintain. Accepted.
- Stenora's protocol surface grows with the new monitoring commands; they are
  ordinary commands on the existing socket and fall out of the protocol
  contract extraction naturally.
- Latency moves from "X11 RECORD delivery" to "UNO key handler", which is the
  same path the shipped tracker already uses in production.
- Encryption/notes/etc. stay read-only in both implementations; unaffected by
  this decision.
