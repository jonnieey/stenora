# Jobs, queue and clients

Opening a file creates or updates its row in the legacy `Stenora` table, so every session accumulates statistics and every stateless command sees a database a legacy installation would recognise.

## Job records

- **Dates:** start and last dates use the local day (`YYYYMMDD`).
- **`Run_time`:** the file length. Pauses, forward jumps, backward jumps and work time accumulate in every session. Work time is monotonic, so a system-clock change cannot corrupt it.
- **Status:** a new job is `loaded` (0) until its first play, then `in progress` (1). `finished` (2) and `invoiced` (3) jobs are never moved backwards.
- **Per-job settings:** the active equaliser preset (`Eq_setting`), volume, style id, timecode offset (`Timecode_diff`), client id, rate, invoice number and the linked Writer document (`Document`) live on the row and are restored when the file is reopened. A linked-document job emits one notice on open (document available or missing) — no modal dialog.
- **`Time_stamp`** is carried through unchanged and never drives behaviour (dead in the reference).

Inspect without starting playback:

```sh
stenora db list                    # status, run/work time, pauses, jumps
stenora db list --json
stenora db show interview.flac     # one job in detail
stenora db show interview.flac --json
stenora db delete interview.flac   # removes the job and cascaded rows
stenora db list --database /old/stenora.db
```

`db show`/`db delete` for a file with no row print `no job record for …` and exit `0` — absence is a normal answer, not a failure. `file://` URIs and canonicalised paths are both accepted.

## Recent files

The legacy `Recent` list keeps the position where each file was last stopped (`MM:SS` or `HH:MM:SS`, per `timestamps.time_display`). `playback.max_recent` (default 50) caps the list; oldest entries drop first. As in the reference, a file may hold several resume points — opening a recent entry seeks to its saved position.

## Database lifecycle

- **Fresh database:** created with the legacy 8.6.0 table/column names and `PRAGMA user_version = 2`.
- **Older database:** a write-open (any playback/TUI session) upgrades it in place with the reference's historical `ALTER TABLE` columns including the `Fs3` → `Stenora` rename.
- **Read-only:** `db list/show`, `ts` and `client list` open an existing database read-only and never rewrite it, so a legacy file can be inspected safely. A playback session seeds the default `Invoices` row (`10000/Table1/F2/Invoice_Number`) on write-open because `invoicenumber` assumes it exists.
- **Concurrency:** WAL mode plus a busy timeout lets stateless commands read the database while a session writes it.

## Job queue

The legacy `Queue` table (capped at the reference's **98 entries**) drives batch work. It lives in SQLite, so it survives restarts and is visible to a stateless command while a session is open.

```sh
stenora queue add interview-001.flac interview-002.flac
stenora queue list            # with each file's job status (unplayed if no job row)
stenora queue list --json
stenora queue remove interview-001.flac
stenora queue clear
```

`queue add` stores the file in the same `file://`/plain-path spelling its `Stenora` row uses, so an entry that has been played shows `in-progress`/`finished`/`invoiced`; adding the same file twice is a no-op; a full queue reports `job queue is full (98 entries): …`. In `play`/`serve` and the TUI the same operations are commands (`queue-add [FILE …]`, `queue`, `queue-remove [FILE]`, `queue-clear`, `queue-next`, `queue-prev`) and pedal actions.

**Play-through:** `queue-play` starts an in-order play from the next entry; `queue-random` the same in random order (the queue event states the order so scripts can tell them apart). At end of file the engine carries the previous job's statistics and resume position into the database, loads the next job, and continues. At the end of the queue the session reports that, clears play-through and stays usable; the next forward step restarts from the beginning. `queue-next`/`queue-prev` report the 1-based position and remaining count.

**Removal semantics (subtle):**

| Operation | Removes |
| --- | --- |
| `queue-remove` | The queue entry only |
| `mark` / `mark-finished` (session command or Writer macro) | The current job from the queue (sets `Status = 2`) |
| `delete-job` (session) · `stenora db delete FILE` | The job record; the legacy cascade also removes its queue entry, recent rows, silences, bookmarks and `Words` rows |

## Clients (stamp-context markers)

Clients are the `Clients` table rows the timestamp fallback chain consults. They are managed both statelessly and in the TUI:

```sh
stenora client list                                   # #id  name, ordered by id (read-only)
stenora client add Example Client Ltd                 # name trimmed before storing
stenora client rename 2 New Name                      # by id or exact name
stenora client delete 2                               # detaches its jobs (Client_id -> NULL)
stenora client assign 2 interview.flac                # auto-creates a job row if needed
stenora client unassign interview.flac
```

Assign/unassign take one or more files (shell glob); each file with no job row is auto-created for `assign`, each row is written independently and prints its mapping; partial failures are reported per file and exit non-zero. A bare filename that matches exactly one job resolves to it; an ambiguous basename is refused. The TUI `:clients` overlay lists/adds/renames/deletes, `:client assign <id/name> FILE...` / `:client unassign` assign files, and `C` cycles the focused Files/Queue row's client (last stop: unassigned). Deleting a client prints how many jobs and recents were detached.

> **Next:** [LibreOffice integration — using Writer with Stenora](libreoffice-integration.md).
