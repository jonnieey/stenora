-- Runtime schema, version 2: monitored sentences.
--
-- The reference kept these rows in a separate `fsMonitor.db` with the same
-- table and column names. Moving them into the main database lets monitoring
-- data be backed up, archived and deleted with the job record. The legacy
-- cascade trigger below removes a job's sentences along with the rest of its
-- data.
--
-- `timestamp` is the rendered `calc_Timestamp` text, matching the reference;
-- `words` is the sentence as typed. The index matches the reference's only
-- query pattern: all rows for one audio file, in position order.

CREATE TABLE IF NOT EXISTS Words (
    filename TEXT NOT NULL,
    timestamp TEXT,
    words TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS Words_filename ON Words (filename);

CREATE TRIGGER IF NOT EXISTS "main"."StenoraWordsT1" AFTER DELETE ON "Stenora"
FOR EACH ROW BEGIN delete from Words where filename=OLD.AudioFile; END;
