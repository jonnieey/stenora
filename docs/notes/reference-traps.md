# Reference traps worth committing to memory

Things in the FS3 (footswitch3) reference behaviour that look meaningful but
are not, or look wrong but are deliberate. Recorded so nobody rediscovers them
mid-ticket. Credit: [FS3 (footswitch3)](https://sourceforge.net/projects/footswitch3/) by RolfofSaxony.

## `Stenora.Time_stamp` — the dead column

- The `Stenora` table has a `Time_stamp INT` column that is **never incremented
  anywhere in the reference code** (both 8.1.0 and 8.6.0).
- The main loop writes run time into `self.database['Time_stamp'] = 0` and
  never reads it back for logic; it is retained purely so an old database
  remains readable after a migration.
- **Rule:** Stenora keeps the column for schema compatibility. It must not
  drive any UI, any statistics, or any "last position" logic — per-file
  last-position memory (the recent list) is the replacement.
- The fixture seeds `Time_stamp = 0` throughout to model this.

## The packaged reference configuration is stale

- The configuration file shipped in the distribution predates several code
  generations: it contains keys the code never reads, and values of the wrong
  type for keys it does read.
- Canonical example: `AUTOTIMESTAMP` is read by the code as an integer but
  stored as a string in the packaged file; `int(cfg['AUTOTIMESTAMP'])` and
  friends are the workarounds sprinkled through the reference.
- **Rule:** Stenora's defaults come from the reference's in-code fallback
  chain (the values the code uses when a key is missing), never from the
  packaged reference configuration, and `ConfigObj` compatibility is explicitly not
  required. Configuration is three purpose-specific TOML files with
  unknown keys producing warnings instead of parse errors.

## The "100 minutes" comment lies

- The reference comments say the default timestamp format "contracts to mm:ss
  … less than 100 minutes". The code does `if h > 0: … else collapse`, i.e. it
  collapses only **under one hour**. The comment is stale; the behaviour is
  the oracle.

## Python `%#` alternate-form formatting and rounding

- The reference formats with `"%#06.3f"`, `"%#02d"` and friends. The `#`
  forces a decimal point; the width/precision matrix is not obvious;
  `"%#02d"` at precision 0 prints no decimal point at all; sub-second carry
  (`59.95` → `60.0`) falls out of `round()`-then-`divmod` ordering; ties are
  resolved half-to-even on the binary value.
- **Rule:** never reimplement this from memory. The behaviour is pinned by
  `fixtures/timestamp-golden.json` and `src/golden_timestamps.rs`.

## Milliseconds vs seconds in the same variable

- The reference passes milliseconds on the macro path and seconds elsewhere
  for the same concept, in the same variable, relying on each call site to
  know which one it has. This is the class of bug the `Secs`/`Millis`
  newtypes remove. On the macro path, `ctime` is milliseconds; the
  sub-second arithmetic only works because `ctime / 1000` is used
  immediately.

## `Unclearends` is locked to the client's `Unclear` style id

- When resolving a client's `Unclearends_style`, the reference instead looks
  up `Unclear_style` (`sty_type = "Unclear"`). That is deliberate: unclears
  and unclear-ends share one style id. Stenora preserves the rule; it is
  attributed to the `Unclearends` type but reads the `Unclear` setting.

## Monitoring lives in a separate database in the reference

- The reference keeps `fsMonitor.db` (`Words` table) next to the main
  database, and it is excluded from main-database backups. Stenora instead
  stores `Words` in the main database (see the domain spec); the fixture
  deliberately lacks `Words` so the legacy schema stays unpolluted.

## Trigger names are referenced by string

- Trigger names (`main.StenoraRecentT1`, …) are created with `IF NOT EXISTS`
  and never versioned or migrated. If the schema later gains migrations,
  drop-and-recreate of triggers must be part of them, in
  `PRAGMA user_version` order.
