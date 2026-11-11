-- Runtime schema, version 7: "no time" hmformat and renumbered time formats.
--
-- Stamp_hmformat 0 now means "no time" (prefix + suffix only). Legacy
-- formats 0-6 are shifted to 1-7 so migrated rows keep their rendering:
--   0 -> 1, 1 -> 2, 2 -> 3, 3 -> 4, 4 -> 5, 5 -> 6, 6 -> 7.

UPDATE TimeStampStyles
SET Stamp_hmformat = Stamp_hmformat + 1
WHERE Stamp_hmformat BETWEEN 0 AND 6;
