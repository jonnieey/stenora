# Stenora documentation index

Every Markdown file in this repository, grouped by the context you are in. Each guide ends with a **Next:** link to the most relevant follow-up, so you can read them like a tutorial. Start with [Getting started](getting-started.md) if you have not run the binary yet.

## By context

### Setup

- [Getting started](getting-started.md) — prerequisites, build, first run, and choosing `play` vs `serve` vs `tui`.
- [Configuration](configuration.md) — the three TOML files, `[file]` vs `[default]`, validation, paths and every setting with its range.
- [Development](development.md) — build/test, fixtures that pin behaviour, repository layout and ADRs.

### Playing audio

- [Playback — `play` and `serve`](playback.md) — the two session surfaces and the shared action vocabulary (transport, seeking, speed, volume, looping).
- [Terminal interface (`tui`)](tui.md) — tabs, panes, waveform, modes, vim/classic keymaps, `:` command line, file browser and mouse.
- [Audio processing](audio-processing.md) — silence detection/navigation/reduction, the 15-band equaliser and filters, and waveform peaks.

### Timestamps, speakers, jobs

- [Timestamps and speakers](timestamps-and-speakers.md) — request kinds, the style fallback chain, `stenora ts`, custom styles (`:stamps`) and `speakers.txt`.
- [Jobs, queue and clients](jobs-queue-and-clients.md) — job records and statuses, recent/resume, queue play-through, database lifecycle, and client assignment (`client` / `:clients`).

### LibreOffice and hardware

- [LibreOffice integration](libreoffice-integration.md) — what Writer macros can do in a session (timestamps, transport, `link`/`load`, invoices/clients) at usage level.
- [Foot pedal](pedal.md) — Linux `evdev` device resolution, bindings with modifiers, classic hold modes, failure messages and the VEC quirk.
- [Extension and monitoring](extension-and-monitoring.md) — the three added macros (`StWriterMonitor`, `StSentenceSearch`, `StStart`), generating the standalone `stenora.oxt` with `generate-oxt`, sentence logging, search-and-seek, shortcuts and tracked keys.
- [protocol.md](protocol.md) — the byte-level wire contract (every command's bytes, reply/silence/crash matrix, quirks, replay corpus). Reference depth; read after the integration guide.

## Notes and records

- `docs/adr/0001-mpv-subprocess-playback.md` — mpv as a runtime dependency.
- `docs/adr/0002-ratatui-crossterm-tui.md` — terminal UI stack.
- `docs/adr/0003-single-binary-packaging.md` — one cross-platform binary.
- `docs/adr/0004-per-os-data-locations.md` — per-OS config/data/runtime paths.
- `docs/adr/0005-monitoring-in-libreoffice-extension.md` — key capture in the extension.
- `docs/adr/0006-legacy-database-migration.md` — legacy schema upgrade.
- `docs/notes/8.1.0-to-8.6.0-delta.md` — wire-relevant reference deltas.
- `docs/notes/equaliser.md` — why the mpv equaliser is functionally similar, not sample-identical.
- `docs/notes/pitch-lock-speed.md` — pitch-preserving speed changes.
- `docs/notes/playback-latency.md` — latency budgets the real-media tests assert.
- `docs/notes/reference-traps.md` — reference behaviours that look like bugs but are contractual.
- `docs/notes/timestamp-cli.md` — `stenora ts` reference.
- `docs/notes/timestamp-golden.md` — golden-table provenance.
- `docs/agents/domain.md` — domain-model conventions for agents.
- `docs/agents/issue-tracker.md` — issue tracker layout (`.scratch/`).
- `docs/agents/triage-labels.md` — canonical triage roles.
- `extension/README.md` — packaging the three added macros into the standalone `stenora.oxt` (embedded in the binary, written out by `generate-oxt`).
- `fixtures/protocol/README.md` — transcript corpus format and rules.
- `guide.md` (repository root) — live LibreOffice transcription test walk-through.
- `AGENTS.md` (repository root) — agent skills entry point.

## Reading order

Getting started → Configuration → Playback → TUI → Timestamps and speakers → Audio processing → Jobs, queue and clients → LibreOffice integration → Extension and monitoring → Foot pedal → protocol.md → Development.

Return to the [README](../README.md) for the one-page summary.
