-- Runtime schema, version 3: cached waveform peaks.
--
-- One row per audio file. `size`/`mtime` fingerprint the file, so editing the
-- audio invalidates the cached peaks instead of showing a stale waveform.
-- `data` holds BUCKET_COUNT u8 amplitudes.

CREATE TABLE IF NOT EXISTS Peaks (
    AudioFile TEXT PRIMARY KEY NOT NULL,
    size INTEGER NOT NULL DEFAULT 0,
    mtime INTEGER NOT NULL DEFAULT 0,
    data BLOB
);

CREATE TRIGGER IF NOT EXISTS "main"."StenoraPeaksT1" AFTER DELETE ON "Stenora"
FOR EACH ROW BEGIN delete from Peaks where AudioFile=OLD.AudioFile; END;
