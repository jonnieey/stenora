# Protocol transcript corpus

Replayable, byte-level transcripts for the LibreOffice extension protocol on
TCP 5005 — the fixture Stenora's protocol seam replays against the Rust
server (spec Testing Decisions, seam 3) and against which both directions of
conformance can be checked:

- **extension → session**: each case's `request` bytes are sent to the
  server; the reply must match `response` exactly, including trailing
  newlines.
- **session → extension**: the same bytes are what the shipped macros
  receive; they are recorded so the macros' parse paths can be audited
  against them (manually, in a real Writer session — see spec).

`transcripts.json` is the corpus. `docs/protocol.md` is the human contract;
every byte shown there is one of these cases or is cross-referenced to one.

## What this corpus is not

It is not a capture from a live session, and it is not handwritten. Every
`response` was produced by **executing the 8.6.0 reference handler
(`OnTcpThreadEvent`) with a mocked GStreamer/wx/database context** — the same
technique used to build `fixtures/timestamp-golden.json`. The harness first
reproduced all 2016 golden cases byte-for-byte (1792 default-style + 224
custom-style rows, 0 mismatches) before any transcript was recorded, so the
extracted reference code is known to run correctly under the mocks.

## Recorded reference sources

| Component | Identity |
| --- | --- |
| Server handler | `reference/usr/share/stenora/reference.py` (8.6.0, sha256 `831da70bed50b938cea69d734d95479b6a26bcb764cf7b49d387eb66f89619a2`) — `OnTcpThreadEvent` and callees extracted with `ast.get_source_segment` (see below) |
| Extension clients | `stenora.oxt` (8.6.0, sha256 `9f829e66fecc065416f244dfa4b502d3ef09304bb4b72f609cb220672ee01e01`) `macros/*.py` — the 55 shipped macros; every case cites the macro(s) that emit its request as `macros/<file>:<line>` (the 7 cases for requests no macro emits cite the reference branch only) |
| Speaker table | `speakers.txt` (sha256 `0ffb5dd6be8021cf81c9a36121e90863f2753215be2dd9b6e80d29104f344211`) — `G_speakers` source; parsed exactly as the reference parses it |
| Database backdrop | `fixtures/db/seed.sql` — the mock cursor answers with exactly these rows (client 1, two jobs, one invoice row, the three seeded `TimeStampStyles`) |
| Client config | defaults as shipped: `HID_FILE_ID=/dev/input/eventx`, `TCP_SERVER=localhost`, `TCP_PORT=5005`, `AUTOSAVEFORMAT=.odt`, `VOLUME_ADJ=20`; `shortcuts_file` is written as `/example/stenora/shortcuts.txt` (an invented path, documented as a precondition) |

The Python sources are reference-only and are not committed (both are
`.gitignore`d); the corpus is the committed artefact, exactly as
`fixtures/timestamp-golden.json` is.

## How to replay (future harness, issue 08/09)

1. Load the case; build the preconditions listed in `preconditions`
   (position, `running_length` in **seconds**, `stopped_length` in
   **milliseconds**, `timecode_diff` in milliseconds, `currentlyplaying`,
   stored `Stenora.Document`, overrides, client id).
2. Send `request` bytes verbatim; read until close.
3. Byte-compare against `response`. `null` means the reference sent nothing
   and closed the connection. Crash cases (`error` set) document the
   reference's exception path — the handler never reaches its `close()`; a
   conformant server may either reproduce the hang/close or reject the
   request, and the difference must be a deliberate, documented decision,
   not an accident.

## Field reference

| Field | Meaning |
| --- | --- |
| `name` | Stable id, kebab-case |
| `request` | Exact bytes sent (UTF-8; shown with `\n` escapes in JSON) |
| `response` | Exact bytes received, or `null` for no reply |
| `response_bytes` | Byte length of `response` (0 when `null`) |
| `closed` | Server closed the connection after the request |
| `error` | Exception raised inside the reference handler, if any |
| `player_calls` / `method_calls` | Recorded mock interactions (e.g. `OnSeek(90000000000)`, `MacroVolume(20)`) — evidence of the action taken, not part of the wire format |
| `notify` / `message_boxes` | Desktop notifications / dialogs the reference triggers as side effects |
| `preconditions` | State the reference observes (see keys in `meta.conventions.preconditions`) |
| `derived_from` | citations: the macro(s) that emit the request (`macros/<file>:<line>`) where applicable, plus the reference handler branch / callee it exercises (always present) |
| `tags` | Index tags: `no-media`, `position-zero`, `missing-style`, `unknown-request`, `no-reply`, `quirk`, `document-name`, … |

## Coverage

All 41 distinct command bases the macros can emit (verified mechanically by
scanning every `sock.send` site in the 47 socket-using macros) plus the
server-only `get_length` branch — 80 cases. The mandated edge cases are
present: **no-media** (`get_time-no-media`, `get_timecode-no-media`,
`get_time-stopped-with-length`, `link-no-media`), **position zero**
(`get_time-position-zero` … `get_user3-position-zero`,
`get_frameno-position-zero`), **missing style** (`get_user1..3-missing-style`:
no `UserN` row → generated default + notification; and
`get_time-override-missing-style`: requested-but-missing override →
silent fallback, no notification — asserted and recorded, not assumed),
and **unknown request** (`unknown-request`,
`unknown-request-with-payload-line`, `get_time-suffix-is-not-get_time`,
`empty-request`).

`get_length` and the `get_Shortcut`/`get_shortcuts` cases demonstrate the
two response shapes the macros tolerate but do not always validate; see
`docs/protocol.md` §7 for the quirks these cases pin down.

## Rules for editing

- Synthetic data only; never paste bytes from a real session with real names,
  paths or database contents. All paths/names here are invented;
  `/example/stenora` and `/home/example/...` point at no real machine.
- Never hand-write a `response`. Re-derive it by executing the reference
  with the mocks (or, once Stenora exists, by deciding the deviation
  deliberately and recording it in `docs/protocol.md` §9 — not by silently
  editing this file).
- New preconditions must be replayable from this file alone plus
  `fixtures/db/seed.sql` (or a new seed table, if the corpus grows one).
- Every case cites the reference branch it was derived from; where a
  macro emits the request, it is cited too (the handler-only cases are
  `get_length-*`, `unknown-request*`, `get_time-suffix-is-not-get_time`,
  `empty-request`, `timestamp-invalid-style-id` — no macro can emit these).
  Do not drop `derived_from`.
- Keep `meta.case_count` in sync with the cases array.
