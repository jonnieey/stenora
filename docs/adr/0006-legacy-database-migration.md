# ADR-0006: Upgrading a configured legacy database in place

- Status: accepted; amends ADR-0004
- Date: 2026-11-07

## Context

ADR-0004 creates Stenora's database fresh in the per-OS data directory and
says the old Footswitch3 data is the user's to migrate manually. The product
spec also allows `database.path` to point at an old database later, and the
reference implementation upgrades an old file in place with
`CREATE TABLE IF NOT EXISTS` plus `ALTER TABLE ADD COLUMN` on every start.

Two commands have different needs:

- A playback session must write job statistics, so a configured old database
  needs the columns the session writes (`Timecode_diff`, `Eq_setting`,
  `Volume`, `Style_id`, `Document`, `Clients.Doc_format`,
  `TimeStampStyles.Precision`, `Notes.Deadline`).
- Inspection (`db list`, `db show`) and `ts` read only. They must not rewrite
  a user's legacy file, and they must work on a read-only file.

## Decision

- `play`/`serve` open `database.path` read-write, run the ordered migrations,
  and set `PRAGMA user_version`. A database whose version is newer than this
  build is rejected with a clear error.
- `db list`, `db show` and `ts` open an existing database read-only. They run
  no migrations and never change the file. Job reads resolve columns by name
  and treat columns an old file lacks as zero/empty, so a pre-8.6 database is
  still readable.
- Only a *missing* database is created, with the fresh schema. This lets the
  inspection commands succeed on a new install.
- A fresh database uses the legacy table and column names, then applies every
  migration in order; the current version is 2 (`Words` arrives in the
  version-2 migration).
- A write-opened database also receives the reference's default `Invoices` row
  when that table is empty, because `invoicenumber` and `invoice` assume it
  exists. Inspection commands remain read-only and never add it.

## Consequences

- Pointing a playback session at an old database is a write: the file gains
  columns and a schema version. The user should back it up first; there is no
  automatic copy, import or migration wizard (ADR-0004's "no automatic import"
  still holds).
- Inspection stays safe and works while a session holds the write connection,
  because WAL mode permits concurrent readers.
- Schema changes must be expressed as ordered migrations, and the read path
  must tolerate columns missing from older files.
