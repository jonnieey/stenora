# Synthetic database fixture

A small, fictional Stenora-format database for exercising the legacy
schema without touching real data. It contains **no personal data**: every
name, address, phone number, e-mail address, date and file path is invented.

| File | Purpose |
| --- | --- |
| `schema.sql` | Legacy table/column layout (see below) — build first |
| `seed.sql` | Fictional client, jobs, silences, recent/queue entries, and the three base `TimeStampStyles` rows the reference seeds at first run |

Build a throwaway database:

```sh
sqlite3 example.db < schema.sql
sqlite3 example.db < seed.sql
```

## What this layout represents

The steady-state layout of a real **8.6.0** database after its historical
`ALTER TABLE` migrations — the reference shipped to users today, and the
layout Stenora's store layer reads. Legacy table and column names are kept
exactly (`Stenora`, `AudioFile`, `Work_time`, `Time_stamp`, …) so an old database
stays readable.

Tables: `Stenora`, `Clients`, `Directories`, `Invoices`, `Recent`, `Queue`,
`Bookmark`, `TimeStampStyles`, `AltPedals`, `Notes`, `silence`, `encrypted`,
plus the 8.2.0 menu-rebuild telemetry tables `RecentUpd`/`QueueUpd` with their
triggers. Delete-cascade triggers match the reference: removing a `Stenora` row
clears the matching `Recent`, `Queue`, `Notes`, `silence`, `encrypted` and
`Bookmark` rows.

Notable contents of the seed:

- `Time_stamp` is **zero everywhere on purpose** — it is a dead column in the
  reference (see `docs/notes/reference-traps.md`).
- One video job carries `Timecode_diff = 1500` to exercise the on-screen
  timecode offset path, and `Eq_setting = 'Bass.pre'`.
- `Clients.Doc_format` and `Stenora.Style_id`/`Document` are present (8.6.0).

## Deliberate deviations from the reference DDL

- `Invoices.Inv_addr4` (untyped in the reference) is declared `TEXT`; the
  column name is unchanged.
- TimeStampStyles `Precision`, and the 6.0.0+/8.0.0+ `Stenora` columns, are inline
  in `CREATE TABLE` instead of behind `ALTER TABLE`.
- The menu-rebuild triggers use single-quoted string literals where the
  reference ships double-quoted ones (a SQLite misfeature disabled in modern
  builds); the stored values are identical (`Deletions`/`Additions`).
- The separate `fsMonitor.db` `Words` table is absent. Stenora stores
  monitoring data in the main database instead (its own `Words` table, added
  by migration), so this fixture isolates the legacy schema.

## Rules for editing

- Synthetic data only. Never paste rows from a real database or log.
- Keep legacy names verbatim; Stenora's migration layer relies on them.
- If the store layer gains a reader for a table, extend this fixture to cover
  it rather than introducing a second fixture.
