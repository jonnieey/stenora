-- Runtime schema, version 4: RMS peaks replace max peaks.
--
-- Version 3 stored the max amplitude per bucket, which saturates on long
-- files (one loud transient per seconds-long bucket fills the whole deck).
-- Storing RMS instead preserves loudness contrast, so old rows must be
-- dropped and recomputed rather than reinterpreted.

DROP TABLE IF EXISTS Peaks;

CREATE TABLE IF NOT EXISTS Peaks (
    AudioFile TEXT PRIMARY KEY NOT NULL,
    size INTEGER NOT NULL DEFAULT 0,
    mtime INTEGER NOT NULL DEFAULT 0,
    data BLOB
);

CREATE TRIGGER IF NOT EXISTS "main"."StenoraPeaksT1" AFTER DELETE ON "Stenora"
FOR EACH ROW BEGIN delete from Peaks where AudioFile=OLD.AudioFile; END;
