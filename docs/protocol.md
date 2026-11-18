# LibreOffice extension ↔ session protocol

**What this is:** the byte-level contract between the LibreOffice extension
(`stenora.oxt`, 8.6.0) and the FS3 (footswitch3) 8.6.0 session process, so
Stenora can serve the 55 shipped macros **unchanged**. Derived mechanically —
never from prose or memory — by extracting the reference handler and executing
it against a mocked GStreamer/wx/database context (see
`fixtures/protocol/README.md`). Every expectation cites the macro
(`macros/<file>:<line>`) and/or the reference branch it came from.

**Port target:** FS3 **8.6.0** (`reference/usr/share/stenora/reference.py`,
sha256 `831da70bed50b938cea69d734d95479b6a26bcb764cf7b49d387eb66f89619a2`).
The 8.1.0 deltas are listed in §8; nothing in this document is asserted about
any other version. Reference sources are not committed to this repository.

FS3 (footswitch3) by RolfofSaxony: <https://sourceforge.net/projects/footswitch3/>.

**Byte notation:** `\n` below is a single `0x0A`. No `0x0D` appears anywhere
in the protocol. All payloads are UTF-8 (both directions; decode failures
happen on the receiving side). A trailing `\n` inside a `request` or
`response` line is significant and is always shown explicitly.

**Machine-checked counterpart:** `fixtures/protocol/transcripts.json` —
80 replayable cases covering every command the macros emit; this document's
§5/§6 values are those bytes. If the two ever disagree, the corpus (produced
by executing the reference) is right and this document is stale.

### Sources (all local)

| Role | File | Notes |
| --- | --- | --- |
| Server handler | `reference/usr/share/stenora/reference.py` (8.6.0) | `OnTcpThreadEvent` and its callees |
| Extension clients | `reference/usr/share/stenora/stenora.oxt` → `macros/*.py` | the 55 shipped macros; emit side of every request |
| Backing data | `fixtures/db/seed.sql` | mock cursor rows for derivations |
| Byte oracle | `fixtures/timestamp-golden.json` | derivation harness validated 2016/2016 against it |

---

## 1. Transport and connection lifecycle

- **TCP, port 5005**, both directions by default. The session binds
  `(TCP_SERVER, TCP_PORT)` where both come from `[control]` in
  `~/.config/stenora/stenora.cfg` with fallbacks `localhost` / `5005`
  (`reference.py:1254`, `:1256`, `reference.py:1030-1032` fallback `5005`); `SO_REUSEADDR` is set
  and the queue size is **1** (`reference.py:1595-1608`). The extension reads the
  same two keys with the same fallbacks (`macros/fs_config.py:8-9`).
- **Loopback only by default.** Stenora keeps 5005 and loopback-only (spec,
  user story 53).
- **One request per connection.** Each exchange is:
  connect → (client) write request → (server) `recv(512)` **once** →
  handle → (usually) reply → server closes. The client closes after reading
  (or immediately, for fire-and-forget commands).
- **At most 512 bytes of the request are ever read** (`conn.recv(512)`,
  `reference.py:18933`). There is no read loop. A longer request is truncated
  silently — relevant only for `link` with full document statistics
  (§3, Quirk 9.11).
- The server **decodes UTF-8 in a thread**; a decode failure raises, the
  handler never runs, and the connection is left open (§6.4).
- **The whole request is `.strip()`ed** before parsing (`reference.py:7321`),
  then split on line boundaries (`splitlines`): **first line = command**,
  remaining lines = payload lines (`lodata`).
- The handler runs inside the GUI process on a wx event; **after any
  completed handler the connection is closed** (`event.target.close()` at
  the end of `OnTcpThreadEvent`, 8.6.0 `reference.py:7622`). Timestamps stop
  working if the session process exits — this is the entire reason the
  extension needs the app open.
- Client-side timeouts: most macros `settimeout(0.5)` and read with
  `recv(1024)`; `fsClientdata*`, `fsInvoiceLines*` read with `recv(4096)`;
  `fsload.py:46` uses `settimeout(5.0)`; `fsPedal.py` sets **no timeout**
  (blocking connect). Timeout/refused/reset is never reported into Writer;
  the macros simply do nothing.

## 2. Request grammar

```
request   = command LF [ payload-line LF ]*
command   = exact-ASCII-token | "seek" digits | "timestamp" digits | "speaker" digits
```

Command recognition is **exact string equality** for all commands except the
three parameterised families:

| Family | Match | Argument | Handler |
| --- | --- | --- | --- |
| `seek<N>` | `data[:4] == "seek"` | `int(data[4:])`, **seconds** | `reference.py:7501` |
| `timestamp<N>` | `data[:9] == "timestamp"` | `int(data[9:])` (style id, any sign) | `reference.py:7587` |
| `speaker<N>` | `data[:7] == "speaker"` | `int(data[7:])` (index into `G_speakers`) | `reference.py:7524` |

Everything else fails every test and falls into the final `else`, which
replies **`Invalid request\n`** (`reference.py:7619`).

Payload lines are ignored by every command **except `link` and `load`**.
This is deliberate in 8.6.0 — 8.1.0 applied the document-name machinery to
**any** request carrying a second line (see §8).

`load`/`link` never take a third meaning: `lodata[0]` is the document
name; further lines are statistics for display only (§3).

## 3. The document-name convention (`link`, `load`)

The second line of the request is a **URL-encoded document name**, exactly
as LibreOffice reports it from `currentDoc.getLocation()` (e.g.
`file:///home/user/My%20Interview.odt`). The server decodes it with
`urllib.parse.unquote` — **percent-decoding into UTF-8; `+` is a literal
plus sign, not a space** (`reference.py:7327`).

- **Sentinel:** if the decoded name is exactly **`Unlink`**, the stored
  name is cleared (stored as `""`). It is not a filename; the macros send
  literal `link\nUnlink\n` (`macros/fsDocumentUnLink.py:36`). Case-sensitive.
- **Storage:** the decoded string is stored verbatim in `Stenora.Document`
  (8.6.0 steady state). A second decode never happens — double-encoded
  input is stored double-decoded only once.
- **Lookup on `load`:** `SELECT AudioFile FROM Stenora WHERE Document LIKE
  '%<decoded>%'` (`reference.py:500-510`) — a **substring** match. The decoded
  request line must appear inside the stored value. Real databases store
  the full URL (the macro sent it, the server stored it decoded), so real
  `load` requests match. The synthetic fixture stores bare titles
  (`'Interview One - Example Client Ltd.odt'`), which is why the corpus
  `load-full-url-does-not-match-bare-title` case does **not** match:
  a full `file:///…` needle is not a substring of a bare title
  (documented in the fixture README; corpus `load-found-and-not-current`
  uses the bare needle).
- **Statistics lines** (e.g. `Words 1234`, `LO Editing time: 00:10:00`)
  produced by `fsDocumentLink.py:34-41` are **only** echoed into a desktop
  notification when the link changes; they are never parsed or persisted.
- The `unquote` happens for `link` **and** `load` only; no other command
  looks at the second line.
- Truncation: `recv(512)` may cut a long statistics block mid-line; the
  URL on line 2 normally survives (it comes first), but a > ~500-byte
  document path can be stored truncated. This is the reference's behaviour
  (§9.11), not a recommendation.

**Worked examples** (all in the corpus):

| Request (bytes) | Stored / result |
| --- | --- |
| `link\nfile:///home/example/docs/Interview%20One%20-%20Example%20Client%20Ltd.odt\nWords 1234\nLO Editing time: 00:10:00\n` | stored: `file:///home/example/docs/Interview One - Example Client Ltd.odt`; reply `Ok\n` |
| `link\nUnlink\n` | stored: `""`; reply `Ok\n` |
| `link\n` | stored name unchanged; reply `Ok\n` |

## 4. Units — read this before wiring anything

Mixed units are the single biggest trap in the reference.

| Quantity | Unit | Derivation |
| --- | --- | --- |
| `running_length` | **seconds** | `int(Gplayer.query_duration(Gst.Format.TIME)[1] / Gst.SECOND)` (ns/1e9) — `reference.py:2628` |
| `stopped_length` | **milliseconds** | `running_length * 1000` at stop — `reference.py:6401` |
| `ptime` | **milliseconds**, possibly negative | `query_position / Gst.MSECOND` — `reference.py:7358` |
| `timecode_diff` | **milliseconds** | added to `ptime` for OSD timecode; divided by 1000 in `seek` — `reference.py:7372`, `reference.py:7504` |
| `seek<N>` operand | **seconds** | `'seek'+str(secs)+'\n'` (macros); `sk_time * Gst.SECOND` to GStreamer — `reference.py:7502-7507` |
| `get_frameno` base | **seconds** (float) | `ns / Gst.SECOND`; `frame = int(round(sec * fps))` — `reference.py:7421-7422` |
| `calc_Timestamp` input | **seconds** | `int(ctime)`, `divmod(sec, 60)` — `reference.py:6835` |
| `macro_calc_Timestamp` input | **milliseconds** | `int(ctime / 1000)` — `reference.py:6931` |

## 5. Command reference — complete 8.6.0 set

Reply notation: `<T>` = formatted timestamp; `stamp_string` = the multi-line
styled-timestamp block built from `macro_calc_Timestamp` (`reference.py:7004-7011`):

```
stamp_string = time_stamp "\n" Weight "\n" Slant "\n" Underline "\n"
  [ "Font\n" Fontname "\n" "Size\n" str(Fontsize) "\n" ]
  "TextColour\n" Fontcolour "\n" "TextBgColour\n" Fontbgcolour "\n"
```

Seeded styles (Timestamp/Unclear/Unclearends style `0`,
`fixtures/db/seed.sql`) produce, at position 120 000 ms (2:00):

```
(02:00)\nNormal\nNormal\nNormal\nTextColour\n\nTextBgColour\n\n          <- Timestamp style 0
[Unclear 02:00]\nNormal\nItalic\nNormal\nTextColour\n\nTextBgColour\n\n      <- Unclear style 0
[unclear 02:00]\nNormal\nItalic\nNormal\nTextColour\n\nTextBgColour\n\n      <- Unclearends style 0
```

When the requested style row is missing entirely, the reference emits
`(User1 02:00)\n…`-style **generated default** (prefix `(UserN `,
Normal/Normal/Normal, no font) **and** raises a `TimeStamp is missing`
desktop notification — see §5.5 / `get_user1-missing-style` in the corpus.
Note a *requested-but-missing* override (`timestamp<N>` with non-existent
`Style_id`) falls back silently without notification — executed and
recorded as `get_time-override-missing-style`; only the
client-style/style-0 path notifies.

### 5.1 `get_time` — plain timestamp

- **Request:** `get_time\n`
- **Emitted by:** `macros/fsTimeStamp.py:79`, `macros/fsAnnotationTimeStamp.py:61`,
  `macros/fsStatistics.py:87`, `macros/fsTableAutoTimeStamp.py:84`
- **Reply (ptime > 0):** `stamp_string` for Timestamp style resolution
  (client override → client `Timestamp_style` → style 0 → generated
  default). At 120 000 ms, seeded client 1:
  `(02:00)\nNormal\nNormal\nNormal\nTextColour\n\nTextBgColour\n\n`
- **Otherwise (position ≤ 0, nothing loaded):** **no bytes**; connection
  closed. (Notify side effect none.)
- **Corpus:** `get_time-playing`, `get_time-position-zero`, `get_time-no-media`,
  `get_time-stopped-with-length`

### 5.2 `get_timeB` — bookmark timestamp

- **Request:** `get_timeB\n`
- **Emitted by:** `macros/fsBookmark.py:66`
- **Reply:** byte-identical to `get_time`; in addition a desktop
  notification `BookMark<stamp>` is raised. Same position-zero silence.
- **Corpus:** `get_timeB-playing`, `get_timeB-position-zero`

### 5.3 `get_timecode` — OSD/timecode timestamp

- **Request:** `get_timecode\n`
- **Emitted by:** `macros/fsTimeCode.py:76`
- **Reply (ptime > 0):** `stamp_string` after adding `timecode_diff`
  (ms) to `ptime`. Example: 3599 500 ms + 500 ms offset → 3600 000 ms →
  `(01:00:00)\nNormal\nNormal\nNormal\nTextColour\n\nTextBgColour\n\n`
  (corpus `get_timecode-playing`)
- **Extra side effect when `timecode_diff == 0`:** a modal
  `wx.MessageBox('You have not defined the difference between Audio time
  and Timecode time…')` is shown — **the reply is still sent** (Quirk 9.13).
- **Corpus:** `get_timecode-playing`, `get_timecode-position-zero`,
  `get_timecode-no-media`

### 5.4 `get_unclear` — `[Unclear …]`

- **Request:** `get_unclear\n` · **Emitted by:** `macros/fsUnclear.py:78`
- **Reply (ptime > 0):** Timestamp-formula `stamp_string` with the
  **Unclear** client style resolution (Unclear override → client
  `Unclear_style` → Unclear style 0 → generated default `[Unclear …]`).
  Seeded: `[Unclear 02:00]\nNormal\nItalic\nNormal\nTextColour\n\nTextBgColour\n\n`
- **Corpus:** `get_unclear-playing`, `get_unclear-position-zero`

### 5.5 `get_unclearends` — `[unclear …]`

- **Request:** `get_unclearends\n` · **Emitted by:** `macros/fsunclearend.py:74`
- **Reply:** as 5.4 with **Unclearends** resolution; the client lookup
  uses the **Unclear** column (`SELECT Unclear_style FROM Clients`) —
  Unclearends is locked to the Unclear client style (`reference.py:6860`),
  then the Unclearends `TimeStampStyles` row is selected. Missing → the
  generated default + notification uses type `Unclearends`
  (`(Unclearends …)`).
  Seeded: `[unclear 02:00]\nNormal\nItalic\nNormal\nTextColour\n\nTextBgColour\n\n`
- **Corpus:** `get_unclearends-playing`, `get_unclearends-position-zero`

### 5.6 `get_user1` / `get_user2` / `get_user3` — user styles

- **Requests:** `get_user1\n`, `get_user2\n`, `get_user3\n`
- **Emitted by:** `macros/fsTimeUser.py:73` (wrappers `fs_TimeUser1..3` at `:158/163/168`)
- **Reply (ptime > 0):** stamp_string via `User1|2|3` style resolution.
  **No User style rows are seeded**, so the reply is the generated
  default and a `TimeStamp is missing` notification is raised:
  `(User1 02:00)\nNormal\nNormal\nNormal\nTextColour\n\nTextBgColour\n\n`
  (corpus `get_user1-missing-style` … `get_user3-missing-style`)
- **Corpus:** the three missing-style cases + the shared position-zero cases

### 5.7 `timestamp<N>` — select timestamp style override

- **Request:** `timestamp` + decimal integer + `\n` (e.g. `timestamp0\n`,
  `timestamp3\n`) · **Emitted by:** `macros/fsStamps.py:218`
- **Effect:** `tsstyleid.SetValue(N)` + `OnStyleid(None)` — selects (and
  applies) the override style id for subsequent timestamps.
- **Reply:** **always** `Ok\n` (not position-guarded).
- **Invalid N** (`timestampfoo\n`): `int()` raises `ValueError` **before**
  `sendall`; no reply, connection left open (Quirk 9.3). Macros only ever
  send integers from the stamps dialog.
- **Corpus:** `timestamp-select-0`, `timestamp-select-3`, `timestamp-invalid-style-id`

### 5.8 `speaker<N>` — dialogue attribution

- **Request:** `speaker` + decimal integer + `\n` — the shipped macros
  emit `speaker0\n` … `speaker9\n` · **Emitted by:** `macros/fsSpeaker.py:71`,
  `macros/fsPhrases.py:240`
- **Server side:** `N` indexes `G_speakers`, loaded at startup from
  `conf_dir/speakers.txt` in the form `phrase||timestamp||timestamp_no||message_style`
  (all rows padded to ≥ 10 entries with empty rows).
- **Override rule:** if `int(timestamp_no) != 0`, the request temporarily
  sets `style_id_override = timestamp_no` **for this reply only** — and is
  restored afterwards; if that style row is missing it falls back to the
  client/style-0 resolution **without** notification
  (corpus `speaker0-interviewer`: override 1 missing, `notify` is empty).
- **Reply shape:**
  `<phrase>\n` + (`stamp_string` for style resolution) + `Extend` (only
  when the row's `message_style` is `True`) + `\n`

The corpus speaker cases use the **shipped `speakers.txt`** (sha256
`0ffb5dd6be8021cf81c9a36121e90863f2753215be2dd9b6e80d29104f344211`),
loaded exactly as the reference loads it.
- **Timestamp suppressed** (row's `timestamp` is `False`): the stamp_string
  has its first line removed via `stamp_string.replace(_stamp, "")` — a
  leading blank line remains (Quirk 9.6); font/weight/colour lines are
  retained.
- **Index out of range** (e.g. `speaker99`): `G_speakers[99]` raises
  `IndexError`, the reference catches it, and replies **`Unknown Speaker\n`**
  (`reference.py:7547`).
- **Exact replies at 120 000 ms** (corpus cases; indices into the shipped `speakers.txt`):

| Case | Request | Reply |
| --- | --- | --- |
| Interviewer (timestamp, Extend) | `speaker0\n` | `Interviewer\n(02:00)\nNormal\nNormal\nNormal\nTextColour\n\nTextBgColour\n\nExtend\n` |
| Participant 1 (timestamp) | `speaker1\n` | `Participant 1\n(02:00)\nNormal\nNormal\nNormal\nTextColour\n\nTextBgColour\n\n\n` |
| Laughs (no timestamp) | `speaker5\n` | `Laughs\n\nNormal\nNormal\nNormal\nTextColour\n\nTextBgColour\n\n\n` |
| Index 99 | `speaker99\n` | `Unknown Speaker\n` |

Note the trailing-newline counts are intentional byte output of the
reference (`stamp_string` ends with `\n\n`; the speaker wrapper appends one
more `\n`) — see Quirk 9.7.

### 5.9 `get_frameno` — frame number

- **Request:** `get_frameno\n` · **Emitted by:** `macros/fsFrameStamp.py:57`
- **Reply:** **always** `<int>\n`; `fps = videoFps` or `25` when 0
  (`reference.py:7416-7423`); `frame = int(round(position_seconds * fps))`.
  At 120 s and default fps: `3000\n`; at position zero: `0\n`.
- **Not** position-guarded — it replies even with nothing loaded
  (the position query then yields whatever GStreamer returns; the corpus
  records the grounded position-zero case only).
- **Corpus:** `get_frameno-25fps-default`, `get_frameno-position-zero`

### 5.10 `get_length` — file length

- **Request:** `get_length\n` · **Emitted by:** **no shipped macro**
  (the branch exists; kept for the full 8.6.0 surface — spec milestone 6).
- **Reply:** **always** `<len>\n`, `calc_Timestamp` form: `MM:SS\n` below
  one hour (`750 s → 12:30\n`), else `HH:MM:SS\n`
  (`3723 s → 01:02:03\n`).
- **Corpus:** `get_length-over-one-hour`, `get_length-under-one-hour`

### 5.11 `pause` — pause and report position

- **Request:** `pause\n` · **Emitted by:** `macros/fsPlayPause.py:41`
- **Action:** `OnPause(None)`.
- **Reply:** **always** `pausing at <T>\n` where `<T> =
  calc_Timestamp(ptime)` — and `ptime` is **milliseconds passed to a
  seconds function** (Quirk 9.1). At 120 000 ms the reply is
  **`pausing at 33:20:00\n`**, not `00:02:00`. Bytewise this is what the
  reference emits; no shipped macro reads the reply.
- **Corpus:** `pause-playing`

### 5.12 `seek<N>` — seek to position

- **Request:** `seek` + decimal integer + `\n`, in **seconds** —
  `'seek'+str(secs)+'\n'` (`macros/fsGoToTimestamp.py:303`,
  `macros/fsFindTimestamp.py:268`, `macros/fsGoToVariant.py:159`,
  `macros/fsMonitorSearch.py:357`)
- **Handler:** `sk = int(N)`; `sk = int(sk - timecode_diff/1000)`
  (`int()` truncates toward zero); if `sk < running_length` (seconds)
  → `OnSeek(sk * Gst.SECOND)` (ns); else nothing happens.
- **Reply:** **NONE — never**, in either branch. The macro learns nothing.
- **No lower clamp:** with `timecode_diff = 1500`, `seek0\n` calls
  `OnSeek(-1000000000)` (Quirk 9.8).
- **Corpus:** `seek-in-range`, `seek-with-timecode-diff`,
  `seek-beyond-length`, `seek-negative-with-timecode`

### 5.13 `filename` — save-as target

- **Request:** `filename\n` · **Emitted by:** `macros/fssaveas.py:50`,
  `macros/fssaveother.py:51`, `macros/fsMonitorSearch.py:96`
- **Reply:** **always** `<master-audio-id>\n<format>\n` where
  `master-audio-id = GetMasterAudioId()` — the current media, **swapped
  back to the real name when the played file is a temporary decryption of
  an encrypted job** (`reference.py:5466`). `<format>` = client `Doc_format`
  (`Client_autosaveformat`) when the selected client sets one, else the
  `AUTOSAVEFORMAT` fallback (default `.odt`) (`reference.py:7516-7522`).
- At 120 s, client 1 (Doc_format `''`):
  `/home/example/audio/interview-001.mp3\n.odt\n`
- **Corpus:** `filename-playing`

### 5.14 `link` — store / clear document pairing

- **Request:** `link\n<urlencoded-docname>\n[stats lines…]\n`
  (`macros/fsDocumentLink.py:55`, `macros/bookmarkchecker.py:107`; the
  unlink form is `link\nUnlink\n`, `macros/fsDocumentUnLink.py:36`)
- **Effect:** second line is unquoted (§3) and stored as the new
  `Stenora.Document`; `Unlink` clears it. If nothing is playing, the
  in-memory name is set but **persistence is refused**
  (`database_UpdDocument`: `Notify("Store filename refused")`,
  `reference.py:5691-5695`). If the current file has no stored record yet, the
  update silently no-ops for the DB.
- **Reply:** **always** `Ok\n` — even with no second line, even with no
  media loaded, even when persistence was refused.
- **Corpus:** `link-with-statistics`, `link-unlink-sentinel`,
  `link-without-document-line`, `link-no-media`

### 5.15 `load` — open the audio linked to this document

- **Request:** `load\n<urlencoded-docname>\n` (`macros/fsload.py:60`;
  the macro falls back to launching legacy if connect fails)
- **Effect:** decoded name is matched against `Stenora.Document` with
  `LIKE '%…%'` (**substring** match, §3). On a hit and not already current:
  stop current, set `currentlyplaying`, load the file
  (`Gplayer.set_property('uri', …)`), and report it. If already current:
  no restart. Otherwise nothing happens.
- **Replies:**
  - hit, not current → `<audio-path>\nLoaded\n`
    (e.g. `/home/example/audio/interview-001.mp3\nLoaded\n`)
  - hit, already current → `Linked audio is already loaded\n`
  - no hit → `Stenora - No linked audio found for this Document\n`
- **No second line:** `load_result` is never bound → `UnboundLocalError`,
  **no reply, connection never closed** (Quirk 9.4). The shipped macros
  never do this.
- **Corpus:** `load-found-and-not-current`, `load-already-loaded`,
  `load-not-found`, `load-full-url-does-not-match-bare-title`,
  `load-without-document-line`

### 5.16 `invoice` — invoice lines for the current client

- **Request:** `invoice\n` · **Emitted by:** `macros/fsInvoiceLinesCalc.py:63`,
  `macros/fsInvoiceLinesDoc.py:65`
- **Preconditions:** the currently selected client; all `Stenora` rows with
  `Status = 2` (finished, not yet invoiced) are included.
- **Reply (when ≥ 1 row):** one line per job
  `<file>\t<dd/mm/yy>\t<min>\t@<rate>\t<value>\n`, then a totals line
  `\t\t\tTotal\t<total>\n`, then an `END` line
  `END\t<InvoiceNo>\t<Doc_Tablename>\t<Doc_Cell>\t<Calc_Cell>\n`.
  Minutes round up when `sec > 29`; `value = min * Rate / 100` (rates are
  stored in hundredths) and `Total` is the sum of the per-line values —
  `send_value`/`Total` are rendered with `"%.2f"`. `Rate` comes from the
  job's `Rate` column verbatim.
  Fixture (job 2, 5400 s → 90 min, rate 2):
  `panel-discussion.mp4\t01/02/24\t90\t@2\t1.80\n\t\t\tTotal\t1.80\nEND\t10000\tTable1\tF2\tInvoice_Number\n`
- **When no finished jobs:** nothing is sent; a modal error dialog is
  shown instead; connection closed (Quirk 9.10).
- **Side effect after send:** an **`Ok to mark records as Invoiced`
  Yes/No dialog whose default is YES**; on yes, the rows are set
  `Status = 3`, given the current `InvoiceNo`, and `Invoices.InvoiceNo`
  is incremented (Quirk 9.9). Invoice generation itself (the `END` line's
  Calc/Doc targets) is out of scope for the rewrite.
- **Corpus:** `invoice-one-finished-job`, `invoice-no-finished-jobs`

### 5.17 `client` — client block

- **Request:** `client\n` · **Emitted by:** `macros/fsClientdataCalc.py:60`,
  `macros/fsClientdataDoc.py:64`
- **Reply (client found):** eight lines —
  `<name>\n<addr1>\n<addr2>\n<addr3>\n<addr4>\n<postcode>\n<phone>\n<email>\n`
  (every line present, even when empty). Fixture client 1:
  `Example Client Ltd\n1 Example Street\nExampleville\nExample County\n\nEXAMPLE1\n+44 0000 000000\nbilling@example.com\n`
- **Client not found:** nothing sent; modal error dialog shown;
  connection closed (Quirk 9.10).
- **Corpus:** `client-found`, `client-not-found`

### 5.18 `invoicenumber` — next invoice number

- **Request:** `invoicenumber\n` · **Emitted by:** `macros/fsInvoiceNo.py:72`
- **Reply:** **always** `<InvoiceNo>\n` (e.g. `10000\n`), and the
  `Invoices` row's `InvoiceNo` is **incremented** (fallback `+1`) as a
  side effect — the *next* call returns `10001\n` (`reference.py:6727-6733`).
- **Corpus:** `invoicenumber-and-increment`

### 5.19 `get_pedals` — pedal assignment listing

- **Request:** `get_pedals\n` · **Emitted by:** `macros/fsPedals.py:70`
- **Reply:** **always** the human-readable assignment block. With the
  shipped defaults (`/dev/input/eventx` ⇒ "No pedal defined"; pedals
  0/1/2, everything else `9` = `*Pedal De-activated*`):

```
Pedal event Id             No pedal defined

Pedal 1                    Jump Back
Pedal 2                    Play/Pause
Pedal 3                    Jump Forward
Pedal 4                    *Pedal De-activated*

Alt  + Pedal 1             *Pedal De-activated*
Alt  + Pedal 2             *Pedal De-activated*
Alt  + Pedal 3             *Pedal De-activated*

Ctrl + Pedal 1             *Pedal De-activated*
Ctrl + Pedal 2             *Pedal De-activated*
Ctrl + Pedal 3             *Pedal De-activated*

Shft + Pedal 1             *Pedal De-activated*
Shft + Pedal 2             *Pedal De-activated*
Shft + Pedal 3             *Pedal De-activated*
```

With a configured `HID_FILE_ID`, line 1 shows the id instead of
`No pedal defined`; the spacing runs are literal (13 and 20 spaces).
- **Corpus:** `get_pedals-default-config`

### 5.20 `get_shortcuts` — shortcut state

- **Request:** `get_shortcuts\n` · **Emitted by:** `macros/fsShortcutList.py:67`
- **Reply:** `<shortcuts_file>\n<True|False>\n` when shortcuts are enabled;
  otherwise `Shortcuts Disabled\n<True|False>\n`. The boolean is
  `str(bool(monitor_listener))` — i.e. **monitoring is running**, not
  shortcuts. `shortcuts_file = conf_dir + '/shortcuts.txt'` is
  machine-specific (corpus uses the invented `/example/stenora/shortcuts.txt`).
- **Corpus:** `get_shortcuts-disabled`, `get_shortcuts-enabled-monitor-off`,
  `get_shortcuts-enabled-monitor-on`

### 5.21 `get_Shortcut` — last expanded abbreviation

- **Request:** `get_Shortcut\n` (capital S in `Shortcut`) ·
  **Emitted by:** `macros/fsShortcut.py:62`
- **Reply (after at least one expansion):** `<abbrev>|<expansion>\n`
  (corpus `get_Shortcut-after-expansion` → `q|Question\n`)
- **Before the first expansion:** `shortcut_chars`/`shortcut` are never
  initialised; `AttributeError`, **no reply**, connection left open
  (Quirk 9.5).
- **Corpus:** `get_Shortcut-after-expansion`, `get_Shortcut-before-any-expansion`

### 5.22 Fire-and-forget commands — never reply

The reference performs the action and closes the connection **without
sending a single byte**. Macros never wait for a reply to these.

| Request | Macro | Action in reference |
| --- | --- | --- |
| `back\n` | `fsJumpBack.py:41` | jump back; statistics `Jump_bwd+1` |
| `forward\n` | `fsJumpForward.py:41` | jump forward; `Jump_fwd+1` |
| `faster\n` | `fsFaster.py:37` | speed up one notch |
| `slower\n` | `fsSlower.py:34` | speed down one notch |
| `normal\n` | `fsNormalSpeed.py:35` | speed 1.0 |
| `voldown\n` | `fsVoldown.py:37` | volume −= 20 (VOLUME_ADJ fallback) |
| `volup\n` | `fsVolup.py:36` | volume += 20 |
| `loop\n` | `fsLoop.py:36` | instant loop of the last seconds |
| `speed\n` | `fsSpeed.py:36` | instant speed toggle |
| `zoom\n` | `fsZoom.py:36` | time-zoom toggle |
| `mark\n` | `fsMarkFinished.py:36` | set job `Status = 2` (finished); refused if already `3` (invoiced); removes it from the queue |
| `pedal1\n`…`pedal4\n` | `fsPedal.py:33` | emits a synthetic pedal event (`pedal_event(button=…, action="Down", macro=True)`) |
| `trackon\n` / `trackoff\n` | `fsTracker.py:89` / `:112` | toggle keyboard tracking (X11 `XRecord` in 8.6.0) |
| `monitor\n` | `fsMonitor.py:38` | toggle monitored logging |
| `shortcuts\n` | `fsShortcutOn.py:39` | toggle text shortcuts |

All appear in the corpus with `response: null` (e.g. `back-no-reply`).
`mark` sets the job finished via `OnMarkasFinished` (statistics/status
bookkeeping; no wire bytes).

### 5.23 Unknown requests

- **Request:** anything unrecognised — e.g. `frobnicate\n`, `get_timeEXTRA\n`
  (exact-match semantics), or a known command with extra payload lines
  (`frobnicate\nfile:///x\n`).
- **Reply:** **always** `Invalid request\n`.
- **Corpus:** `unknown-request`, `unknown-request-with-payload-line`,
  `get_time-suffix-is-not-get_time`

### 5.24 Stenora additions — monitored sentences

These commands have no 8.6.0 counterpart. They implement ADR-0005: the
extension captures keys inside Writer, stores finished sentences through the
session, and searches them without a second database.

- **`sentence\n<text>\n`** — one finished sentence from the extension's key
  handler. Stenora stamps it with the loaded file and the audio position at
  the moment the request arrives, using the configured timestamp display
  (`calc_Timestamp`), and inserts a `Words` row. Fire-and-forget: no bytes.
  With no loaded file, or no position, the sentence is dropped.
- **`search\n<query>\n`** — search the loaded file's `Words` rows. The reply
  is one tab-separated line per match, `\t` between timestamp and words:
  `<timestamp>\t<words>\n`. Matching follows `fsMonitorSearch`: `words` first,
  then `timestamp`, then every sentence for the file when neither matches.
  `%` and `_` remain SQL wildcards. Selecting a row sends the ordinary
  `seek<N>` command, so the jump uses the existing playback path.
- **`get_monitoring\n`** — the extension's key-handler configuration, one
  value per line: shortcuts file, shortcuts flag, monitor flag, tracker flag,
  three tracked characters joined by `|`, and the three timestamp macros they
  fire joined by `|`.
- **`shortcut\n<abbr>|<expansion>\n`** — the extension's local expansion. It
  records the pair so `get_Shortcut` still answers the shipped macro.
  Fire-and-forget.
- **State.** `monitor` and `shortcuts` keep toggling the session booleans and
  now also emit a status notice. `trackon`/`trackoff` record the extension
  tracker state (and emit a notice) without capturing keys in Stenora.

## 6. Who gets bytes and who doesn't — the matrix

State as the reference leaves it: server closes the connection after every
completed handler; crash paths never reach `close()` (§6.4).

### 6.1 Always replies (bytes on the wire)

`get_frameno`, `get_length`, `pause`, `filename`, `link`, `load`\*,
`invoice`\*, `client`\*, `invoicenumber`, `get_pedals`, `get_shortcuts`,
`get_Shortcut`\*, `timestamp<N>`, `speaker<N>`, `get_monitoring` and `search`
(Stenora additions), `Invalid request`.

\* conditional: see below — the starred ones can collapse into §6.4.

### 6.2 Replies only when media is positioned (ptime > 0)

`get_time`, `get_timeB`, `get_timecode`, `get_unclear`, `get_unclearends`,
`get_user1`, `get_user2`, `get_user3`.

Position ≤ 0 (stopped at 0, or nothing loaded) → **no bytes**, connection
closed. Exception: with a retained `stopped_length > 0` and nothing loaded,
the timestamp commands **do** reply, computed from the stopped length
(corpus `get_time-stopped-with-length`).

### 6.3 Never replies (connection closed silently)

`back`, `forward`, `faster`, `slower`, `normal`, `voldown`, `volup`,
`loop`, `speed`, `zoom`, `mark`, `pedal1..pedal4`, `trackon`, `trackoff`,
`monitor`, `shortcuts`, `sentence` and `shortcut` (Stenora additions),
`seek<N>` (both in-range and beyond-length),
`invoice` when the client has no finished jobs (modal dialog instead),
`client` when the client id is unknown (modal dialog instead).

### 6.4 Crash paths — no reply, connection left open

| Request | Failure in handler | Corpus |
| --- | --- | --- |
| `""` (empty/whitespace) | `data.splitlines()` is empty → unpack `ValueError` | `empty-request` |
| `timestampfoo\n` (or any non-integer) | `int(stamp)` `ValueError`, before `sendall` | `timestamp-invalid-style-id` |
| `get_Shortcut\n` before any expansion | `shortcut_chars` never initialised → `AttributeError` | `get_Shortcut-before-any-expansion` |
| `load\n` (no document line) | `load_result` unbound → `UnboundLocalError` | `load-without-document-line` |
| undecodable UTF-8 in request | `conn.recv(512).decode('UTF-8')` raises in the TCP thread; handler never runs | (not recorded — transport-level, not exercised by macros) |

These are reference defects, recorded as-found; Stenora's conformance
harness may choose to close or error on them, but must do so as a
**deliberate, documented decision** (issue 08/09), not by accident.

### 6.5 What this means for the macros

On any timeout/refused/reset there is **no error surface in Writer**: the
buttons silently do nothing. Reply parsing is permissive
(`s_list = reply.split("\n")`; missing lines are treated as empty), and
unknown payloads are tolerated; missing lines decode as empty strings.

## 7. Macro inventory and coverage

All 55 shipped macros and their protocol role. `S` = opens a socket.
Machine check: every `sock.send` site in the 47 socket-using macros was
enumerated; the table covers all of them; the corpus covers all 41
distinct command bases plus `get_length`.

| Macro | S | Command(s) | Macro | S | Command(s) |
| --- | --- | --- | --- | --- | --- |
| `bookmarkchecker` | ✓ | `link` (same payload as fsDocumentLink) | `fsJumpBack` | ✓ | `back` |
| `fsAnnotationTimeStamp` | ✓ | `get_time` | `fsJumpForward` | ✓ | `forward` |
| `fsAudioLink` | — | — (direct SQLite only) | `fsload` | ✓ | `load` |
| `fsBookmark` | ✓ | `get_timeB` | `fsLoop` | ✓ | `loop` |
| `fsBrowser` | — | — (local browser UI) | `fsMarkFinished` | ✓ | `mark` |
| `fsClientdataCalc` | ✓ | `client` | `fsMonitor` | ✓ | `monitor` |
| `fsClientdataDoc` | ✓ | `client` | `fsMonitorSearch` | ✓ | `filename`, `seek<N>` |
| `fs_config` | — | — (shared config module in the .oxt; not an exported macro) | `fsNormalSpeed` | ✓ | `normal` |
| `fsDocumentLink` | ✓ | `link` | `fsPedal` | ✓ | `pedal1..pedal4` |
| `fsDocumentUnLink` | ✓ | `link\nUnlink\n` | `fsPedals` | ✓ | `get_pedals` |
| `fsFaster` | ✓ | `faster` | `fsPhrases` | ✓ | `speaker<N>` |
| `fsFindTimestamp` | ✓ | `seek<N>` | `fsPlayPause` | ✓ | `pause` |
| `fsFrameStamp` | ✓ | `get_frameno` | `fssaveas` | ✓ | `filename` |
| `fsGoToTimestamp` | ✓ | `seek<N>` | `fssaveother` | ✓ | `filename` |
| `fsGoToVariant` | ✓ | `seek<N>` | `fsShortcut` | ✓ | `get_Shortcut` |
| `fsHelp` | — | — (local help) | `fsShortcutList` | ✓ | `get_shortcuts` |
| `fsHighlightTimeStamps` | — | — (document highlighter) | `fsShortcutOn` | ✓ | `shortcuts` |
| `fsInvoiceLinesCalc` | ✓ | `invoice` | `fsShowHideBookmarks` | — | — |
| `fsInvoiceLinesDoc` | ✓ | `invoice` | `fsSlower` | ✓ | `slower` |
| `fsInvoiceNo` | ✓ | `invoicenumber` | `fsSpeaker` | ✓ | `speaker<N>` |
| `stenoraStart` | — | — | `fsSpeed` | ✓ | `speed` |
| `fsStatistics` | ✓ | `get_time` | `fsStamps` | ✓ | `timestamp<N>` |
| `fsTableAutoTimeStamp` | ✓ | `get_time` | `fsTimeCode` | ✓ | `get_timecode` |
| `fsTimeStamp` | ✓ | `get_time` | `fsTracker` | ✓ | `trackon`, `trackoff` |
| `fsTimeUser` | ✓ | `get_user1..3` | `fsunclearend` | ✓ | `get_unclearends` |
| `fsUnclear` | ✓ | `get_unclear` | `fsVoldown` | ✓ | `voldown` |
| `fsVolup` | ✓ | `volup` | `fsZoom` | ✓ | `zoom` |
| `RemoveBookmarksComments` | — | — | | | |

Every command cited above appears in `fixtures/protocol/transcripts.json`.
Macros marked `—` never touch the socket; nothing in this document
constrains them.

## 8. 8.1.0 → 8.6.0 deltas relevant to the wire

(Full delta record: `docs/notes/8.1.0-to-8.6.0-delta.md`.)

| Change | 8.1.0 | 8.6.0 |
| --- | --- | --- |
| `link` document-name handling | applied to **any** request with a second line | restricted to `link` / `load` |
| `load` branch | absent (→ `Invalid request\n`) | full branch incl. `load_result` |
| `get_pedals`, `pedal1`–`pedal4` | absent (→ `Invalid request\n`) | present |
| `filename` format line | always `AUTOSAVEFORMAT` | client `Doc_format`, else fallback |
| stopped-length timestamp fallback | absent | `ptime < 0 && stopped_length > 0` → stamp from stopped length |
| `timecode_diff` | module global | `self.timecode_diff` |

Everything else on the wire is identical; the corpus derives from 8.6.0
only. Porting to the 8.1.0 surface is explicitly out of scope.

## 9. Known quirks — decide, don't "fix" silently

Each of these is observed behaviour, executed and recorded. Issues 08/09
must either reproduce them deliberately or document the deviation next to
the code.

1. **`pause` reply uses milliseconds as seconds** — `calc_Timestamp`
   receives `ptime` (ms) and reinterprets as seconds
   (`reference.py:7361`); at 120 000 ms the reply is `pausing at 33:20:00\n`.
2. **Empty request** → `ValueError`, connection left open (§6.4).
3. **`timestamp<N>` non-integer** → `ValueError` before `sendall`;
   connection left open.
4. **`load` without a document line** → `UnboundLocalError`; no
   reply; connection never closed.
5. **`get_Shortcut` before the first expansion** → `AttributeError`;
   no reply; connection never closed.
6. **Timestamp suppressed but font/attributes kept** — the speaker's
   non-timestamp reply retains the font block and starts with a blank
   line (`stamp_string.replace(_stamp, "")`).
7. **Speaker reply trailing newlines** — `stamp_string` ends `\n\n`;
   the wrapper appends another `\n` (two or three trailing newlines
   depending on the row).
8. **`seek` has no lower bound** — `int(0 - 1.5) = -1` passes the
   `sk < running_length` test; `OnSeek` is called with negative ns.
   Also `int()` truncation toward zero on the OSD subtraction.
9. **`invoice` reply precedes the Mark-as-Invoiced dialog, whose default
   is YES** — pressing Enter marks the jobs invoiced (`Status=3`,
   `InvoiceNo` stamped) and increments `Invoices.InvoiceNo`.
10. **`client` / `invoice` failures are GUI-modal and wire-silent** —
    no bytes are sent; the legacy GUI shows an error box.
11. **`recv(512)`** — request bodies past 512 bytes are truncated
    silently (affects `link` with long statistics/paths).
12. **`get_frameno` always replies**, even with nothing loaded; the
    value depends on the (unguarded) position query.
13. **`get_timecode` with `timecode_diff == 0`** — still replies, but
    also pops a modal "define the difference" box on the legacy GUI.
14. **Position zero is wire-silent** for all timestamp commands
    (§6.2) — macros see a closed connection with no data and insert
    nothing.
15. **Stopped-with-length fallback** — after `OnStop`, timestamp
    commands reply from the retained stopped length even with no media
    loaded (§6.2).
16. **`link` without a document line still returns `Ok\n`** and leaves
    the stored document name unchanged.
17. **`Unlink` sentinel is exact** — `Unlink` after one percent-decode,
    case-sensitive; anything else is stored verbatim.

## 10. The transcript corpus

- **File:** `fixtures/protocol/transcripts.json` (80 cases; `meta.case_count`
  must equal the array length) — format and rules in
  `fixtures/protocol/README.md`.
- **Replay:** build the `preconditions`, send `request`, read to close,
  byte-compare to `response`; `null` ⇒ silence.
- **Coverage:** every command in §5 (all 41 command bases the macros
  emit, plus the server-only `get_length`), the mandated edge cases
  (**no-media**, **position-zero**, **missing-style** — including
  `get_time-override-missing-style`, the silent override-missing fallback —
  and **unknown-request**),
  the crash paths (`error` set), and side effects (`notify`,
  `message_boxes`, recorded calls such as `OnSeek(88000000000)`).
- **Derivation integrity:** the harness that produced the corpus
  reproduced all 2016 `fixtures/timestamp-golden.json` cases first
  (0 mismatches), so the extracted reference code path is known-good.
  Nothing in the corpus is handwritten or assumed.
- **When the contract changes** (e.g. part of §9 is deliberately fixed):
  bump the affected cases, note the deviation in §9 of this document, and
  keep the `derived_from` citations honest — a case without a source is a
  bug in the corpus.

## 11. What this document does not decide

What Stenora keeps, changes or drops on the wire is decided in the
implementation tickets (protocol work: issues 08–09; monitoring relocation:
issue 16, ADR-0005) and the spec — not here. This document records **what
the 8.6.0 reference does**; where Stenora departs from it deliberately
(e.g. part of §9 is fixed), the deviation must be recorded in this document
alongside the bytes it changes, with the decision's rationale.

## 12. Traceability

- Every request byte string derives from a `sock.send` site in the 47
  socket-using macros (or, for `get_length`, from the reference branch
  itself); citations are inline in §5.
- Every reply byte string was produced by executing the 8.6.0 reference
  handler with mocked `Gst`/`wx`/database (validation: 2016/2016 golden
  rows reproduced). Citations are inline in §5 and in every corpus case's
  `derived_from`.
- The three fixture artefacts — `fixtures/timestamp-golden.json`,
  `fixtures/db/…`, `fixtures/protocol/transcripts.json` — are mutually
  consistent: the corpus's mock cursor returns exactly the seed rows, and
  the seed's three base styles reproduce the golden table's `default`
  style rows.

## 13. Stenora implementation decisions (tickets 08–09)

Sections 1–12 record what the 8.6.0 reference does. This section records where
the Stenora server deliberately differs, so a diff is a decision rather than an
accident. Everything not listed here is byte-identical for the commands in
tickets 08–09 (timestamps, length, frame number, transport, linking, loading,
speakers, pedals, invoices, clients and the shortcut reads).

- **Crashes close instead of hanging.** The reference leaves the connection
  open on an empty request, `timestamp<N>` with a non-integer argument,
  `seek<N>` with a non-integer argument, and undecodable UTF-8 (§6.4). Stenora
  sends no bytes and closes the connection. Macros only time out either way;
  closing releases the descriptor. The corpus expectation (`response: null`) is
  unchanged.
- **`get_timecode` with a zero offset.** The reference replies and pops a modal
  "define the difference" dialog (Quirk 9.13). Stenora sends the identical
  reply and shows no dialog; the modal has no wire representation.
- **Notifications are not raised.** `get_timeB`'s `BookMark…` notification and
  the missing-style `TimeStamp is missing` notification are GUI side effects
  with no wire bytes. The reply bytes are identical; the status/log surface
  arrives with the TUI ticket.
- **Negative seeks are no-ops.** `seek<N>` still computes
  `int(N - timecode_diff/1000)` with truncation toward zero, matching the
  reference arithmetic. When the result is `<= 0` the reference calls
  `OnSeek`, which returns immediately (Quirk 9.8); Stenora dispatches no seek
  action. No bytes differ.
- **Stopped-length substitution applies before dispatch.** The reference
  computes `ptime`, substitutes `stopped_length` when the position is negative,
  and only then branches on the command (`reference.py:7358-7361`). Stenora therefore
  uses the retained length for the `pause` reply as well as the timestamp
  commands. After end-of-file or stop the last known duration is retained so
  this fallback and the resume position keep working.
- **Per-file style and timecode settings.** `timestamp<N>` updates the session
  override and stores it as the job's `Style_id`; opening a file adopts a
  non-zero `Style_id`, while `0` leaves the current selection in place, matching
  `database_NewRec` and `OnStyleid` (`reference.py:3688-3702`, `:5594-5599`).
  `get_timecode` and `seek<N>` read the job's `Timecode_diff` unchanged.
- **Frame number without media.** `get_frameno` replies `0` when no file is
  loaded; the reference queries GStreamer's position, which is effectively
  zero there, so the rounded frame is zero. `get_length` renders with the
  configured `timedisplay` (`H`/`M`), exactly as `calc_Timestamp` does.
- **Transport guards.** `back`, `forward`, `faster`, `slower`, `normal`, `loop`
  and `speed` act only while playback is playing or paused, as the reference's
  `OnBack`/`OnForward`/`OnFast`/`OnSlow`/`OnNorm`/`InstantLoop`/`InstantSpeed`
  guards do. `volup`/`voldown` are not guarded, matching `MacroVolume`.
  `faster` adds 0.10 while the rate is below 2.0 and `slower` subtracts 0.10
  while it is above 0.6, matching the reference rather than the command line's
  larger step.
- **Listener scope.** The configured `protocol.server` is accepted only when it
  resolves to a loopback address; otherwise the session warns and runs without
  the protocol. A bind failure (for example a second session) behaves the same
  way. One request is read per connection with a single 512-byte read and the
  connection is closed after the reply.
- **Linking goes through the session.** `link` always replies `Ok\n` and
  returns the decoded document name (or the `Unlink` clear) as a session
  update. The engine stores it on the current job and writes the row. With no
  media loaded there is no job to hold the name; the reply is unchanged and
  the refusal becomes a notice instead of the reference's "Store filename
  refused" dialog.
- **Loading starts a session.** `load` performs the reference's substring
  lookup, then asks the engine to open the matched audio. The reply bytes are
  computed from the pre-request state, so they match the reference even though
  the file is opened before the connection closes.
- **Reopening a linked job is a notice, not a dialog.** When an audio job with
  a stored `Document` is opened, the session emits one notice: the document is
  available, or it is missing. The reference offers a modal open dialog and
  warns on a vanished file; a foreground session has neither.
- **Speakers come from `config_dir/speakers.txt`.** The shipped table is
  embedded as the fallback. Parsing, row padding, the per-reply style override,
  timestamp suppression (including the leading blank line) and `Extend` are
  byte-identical. An out-of-range index or a malformed row replies
  `Unknown Speaker\n`; a negative index is treated as unknown rather than
  Python's negative-index wrap-around.
- **Pedal listing is rendered from bindings.** `get_pedals` translates the
  configured `[pedal]` bindings to the reference labels (`Jump Back`,
  `Play/Pause`, `Jump Forward`, `*Pedal De-activated*`, …) and prints the same
  fixed-width block and blank lines. Actions outside the reference's choice
  list use a descriptive fallback label.
- **Synthetic pedals use the same binding policy.** `pedal1`–`pedal4` dispatch
  a synthetic `Down` event for the configured `pedal.key_1`–`key_4` through the
  same controller as a physical pedal, including classic hold modes, and never
  send bytes. The controller is attached even when no device exists.
- **Invoice and client failures are notices.** A missing finished job or
  unknown client sends no bytes, as the reference does, and surfaces a session
  notice instead of a GUI dialog.
- **The default invoice row is seeded on a write-open.** A database that has no
  `Invoices` row gets the reference's `10000/Table1/F2/Invoice_Number` row when
  a playback or protocol session opens it, because `invoicenumber` assumes it
  exists. `db list`, `db show` and `ts` stay read-only and do not add it.
- **`invoice` does not mark jobs as invoiced.** The reply, totals and `END`
  line are identical, but the reference's "Ok to mark records as Invoiced"
  Yes/No dialog defaults to YES. There is no non-interactive equivalent, so
  Stenora sends the same bytes and leaves `Stenora.Status` and `InvoiceNo`
  untouched. `invoicenumber` still returns the current number and increments
  it, which is the reference's unconditional behaviour.
- **Shortcut state is session state.** `get_shortcuts` reports the configured
  shortcuts flag and whether monitored logging is running; `shortcuts` and
  `monitor` toggle those booleans without wire bytes. `trackon`/`trackoff`
  record the extension tracker state, which is separate from the monitor
  listener, so they do not change this report. `get_Shortcut` replies only
  after an expansion has been recorded; before that it closes silently,
  matching Quirk 9.5. The actual monitoring, tracking and text expansion live
  in the LibreOffice extension (ADR-0005); the extension reports finished
  sentences with `sentence` and searches them with `search`. Monitoring,
  tracking and shortcut toggles also emit a session notice so the TUI status
  area reflects the change.
- **Zoom is a session event.** `zoom` toggles the enlarged time display and
  emits a session event; it never sends bytes. `get_length` continues to use
  the configured hour/minute display.
- **`mark` sets the job finished.** It moves `Stenora.Status` to `2` unless the row
  is already invoiced, matching the reference's refusal. The same action removes
  the job from the queue; the wire remains silent.
- **Corpus coverage.** The replay test in `src/proto/tests.rs` now executes all
  80 corpus cases, compares every reply byte, checks the recorded
  `method_calls` against dispatched actions, and additionally asserts the
  document update and load target for the linking cases.

> **Next:** refer back to [LibreOffice integration](libreoffice-integration.md) for the usage-level view, [Extension and monitoring](extension-and-monitoring.md) for the added macros, and [Development](development.md) for how the corpus stays honest.
