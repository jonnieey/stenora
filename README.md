# Stenora

Stenora is a single, cross-platform Rust binary that replaces the Footswitch3
transcription driver while keeping the workflow: keyboard-first TUI, USB foot
pedal control, byte-compatible LibreOffice extension protocol, and the
timestamp conventions the existing documents rely on.

This repository is in its **foundation** phase: the build is green with no
product functionality yet. What exists today is the pinned oracle of the
Python implementation's behaviour, a synthetic database fixture, and the
decisions recorded so that later tickets can be verified against committed
artefacts rather than against memory.

## Layout

| Path | What it is |
| --- | --- |
| `src/` | Rust library — currently only `timestamp`, behaviour pinned by the golden table |
| `fixtures/timestamp-golden.json` | Timestamp golden table, generated from the never-committed Python sources (see `docs/notes/timestamp-golden.md`) |
| `fixtures/db/` | Synthetic legacy-schema database fixture (`schema.sql`, `seed.sql`) — no personal data |
| `docs/adr/` | Architecture decision records |
| `docs/notes/` | Reference notes: 8.1.0 → 8.6.0 delta, reference traps, golden-table provenance |
| `LICENSE` | GNU GPL v3 or later (inherited from Footswitch3) |
| `copyright` | The inherited Footswitch3 copyright notice and provenance note |

## Building and testing

```sh
cargo build
cargo test
```

The test suite asserts the Rust timestamp formatter against the committed
golden table; nothing else is implemented yet.

## Licence

GPL-3.0-or-later, inherited from Footswitch3. See `LICENSE` and `copyright`.
Nothing in this repository is derived from the Footswitch3 source code; the
Python sources are reference-only and are not part of it.
