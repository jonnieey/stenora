# LibreOffice integration — using Writer with Stenora

While a session runs (`play`, `serve` or `tui`), Stenora listens for the shipped `stenora.oxt` macros on the configured `[protocol] server`/`port` (default loopback `localhost:5005`). The extension contract is preserved byte-for-byte so the 55 shipped macros work unchanged.

## What works from Writer

### Timestamps and speakers (inserts into the document)

- `get_time` / `get_timeB` (bookmark notification) / `get_timecode` (adds the job's `Timecode_diff`) / `get_unclear` / `get_unclearends` / `get_user1`–`get_user3` reply with byte-identical stamp blocks — but only when the position is > 0. At position zero (or nothing loaded) the reply is **silent**: the macro inserts nothing. After a stop with a retained duration, timestamps are computed from that retained length.
- `timestamp<N>` selects the style override and always replies `Ok\n`.
- `speaker<N>` inserts the speaker phrase plus its timestamp (see [Timestamps and speakers](timestamps-and-speakers.md)).
- `get_frameno` (frame = `round(position_seconds × fps)`, default 25 fps), `get_length` (`MM:SS`, or `HH:MM:SS` past an hour), `pause` (replies `pausing at <T>\n` — note the legacy quirk: the millisecond position is reinterpreted as seconds, so `120 000 ms` answers `33:20:00`; no shipped macro reads this reply).

### Transport from Writer

`pause`, `seek<N>` (seconds, with the timecode-diff subtraction), `back`, `forward`, `faster` / `slower` (0.10 per notch, as the reference), `normal`, `volup`, `voldown`, `loop` (instant loop), `speed` (instant-speed toggle), `zoom`, `mark` and `pedal1`–`pedal4` dispatch through the same `Action` vocabulary as keyboard/pedal/CLI. Most are fire-and-forget (no bytes); `seek` never replies. Unknown requests reply `Invalid request\n`.

### Document pairing: `link` and `load`

- `link` stores the Writer document name (percent-decoded, verbatim) on the current job and always replies `Ok\n`. `link\nUnlink\n` clears it (exact, case-sensitive sentinel). With no media loaded the name is held in memory only and the reply is unchanged.
- `load` matches the decoded name against `Stenora.Document` by substring (`LIKE '%…%'`); on a hit it opens that audio through the engine. Replies: `<audio-path>\nLoaded\n`, `Linked audio is already loaded\n`, or `Stenora - No linked audio found for this Document\n`. Opening a job that has a stored document emits one notice (available / missing) instead of the reference's modal dialog.

### Invoices and clients (reads)

- `filename` replies `<master-audio-id>\n<format>\n` (client `Doc_format`, else `playback.autosave_format`). "Master audio id" swaps the real name back in when the played file is a temporary decryption of an encrypted job.
- `invoice` replies one `<file>\t<dd/mm/yy>\t<min>\t@<rate>\t<value>\n` line per finished job for the selected client, a totals line, and an `END\t<InvoiceNo>\t<Doc_Tablename>\t<Doc_Cell>\t<Calc_Cell>\n` line. Minutes round up when `sec > 29`; values are `min × Rate / 100`. **Deliberate deviation:** the legacy "Ok to mark records as Invoiced" dialog (default YES) has no non-interactive equivalent, so Stenora sends the same bytes and leaves `Status`/`InvoiceNo` untouched. A client with no finished jobs gets no bytes and a session notice instead of a dialog.
- `client` replies the eight-line client block (name, four address lines, postcode, phone, email). Unknown client: silent, with a notice.
- `invoicenumber` replies `<InvoiceNo>\n` and unconditionally increments the row (the next call returns the next number). It is the one mutating invoice read.
- `get_pedals` renders the fixed-width assignment listing from your `[pedal]` bindings (`Jump Back` / `Play/Pause` / `Jump Forward` / `*Pedal De-activated*`, …). `get_shortcuts` reports the `shortcuts.txt` path and whether monitored logging is running; `get_Shortcut` answers the last expansion after at least one expansion has happened (before that it closes silently, matching the reference).

## Transport contract (the byte level)

One request per TCP connection, at most 512 bytes read, connection closed after the reply. Command recognition is exact except the `seek<N>` / `timestamp<N>` / `speaker<N>` families; `Invalid request\n` is the catch-all. The full wire contract — every command's bytes, the reply/silence/crash matrix, the 8.1.0 → 8.6.0 deltas, the 17 documented quirks, and the 80-case replay corpus — is in [protocol.md](protocol.md). If that document and the corpus ever disagree, the corpus (derived by executing the reference) is correct.

Starting a second session while the port is held prints a warning and continues without the protocol, so a stray process never blocks transcription. Only loopback addresses are accepted; a non-loopback `protocol.server` warns and disables the listener.

## Monitored logging, search and shorten

Key capture lives in the LibreOffice extension, not in Stenora ([extension and monitoring](extension-and-monitoring.md)). The session only records state (`monitor`, `shortcuts`, `trackon`/`trackoff`) and serves `get_monitoring`, `sentence`, `search` and `shortcut` for it. A session runs normally when the extension is not installed.

> **Next:** [Extension and monitoring](extension-and-monitoring.md) — generating the standalone `stenora.oxt`, the three added macros, sentence logging, search-and-seek and shortcut expansion.
