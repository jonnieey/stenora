-- Synthetic Stenora database fixture — schema.
--
-- Legacy table and column names, matching the reference database
-- as shipped in the 8.6.0 distribution (reference Debian package, build of
-- 2023-03). This file is derived from the reference CREATE TABLE / CREATE
-- TRIGGER statements with no data copied; no personal data appears anywhere in
-- this fixture.
--
-- Differences from the reference DDL, all deliberate:
--   * Directories table retained as is; Invoices.Inv_addr4 (no type in the
--     reference DDL) is normalised to TEXT. Column name unchanged.
--   * TimeStampStyles.Precision and the Stenora Timecode_diff / Eq_setting /
--     Volume / Style_id / Document columns and Clients.Doc_format appear
--     inline in the CREATE TABLEs, i.e. this file describes the steady-state
--     layout of an 8.6.0 database after its historical ALTER TABLE
--     migrations, not the incremental 6.0.0/8.0.0 upgrade path.
--   * NOT NULL / DEFAULT clauses are preserved exactly as the reference
--     declares them (including quirks such as Stenora.Start_date having
--     DEFAULT CURRENT_DATE but being typed INT).
--   * RecentUpd / QueueUpd / Bookmark exist in 8.6.0 (8.2.0+) and are kept,
--     because real 8.6.0 databases carry them. Their triggers use
--     single-quoted string literals where the reference ships double-quoted
--     ones (a SQLite misfeature disabled in modern builds); semantics
--     identical.
--   * The separate fsMonitor.db Words table is NOT included: monitoring data
--     lives in the main database in Stenora's own design, and nothing in the
--     legacy schema requires a Words table to read historical rows.
--   * Stenora adds its own Words table in the schema version 2 migration;
--     it is intentionally absent here so this fixture exercises the pure
--     legacy schema.

PRAGMA foreign_keys = OFF;
BEGIN;

CREATE TABLE IF NOT EXISTS Stenora (
    AudioFile CHAR(150) PRIMARY KEY NOT NULL,
    Start_date INT DEFAULT CURRENT_DATE,
    Last_date INT DEFAULT CURRENT_DATE,
    Run_time INT,
    Work_time NUMERIC,
    Pause INT,
    Jump_fwd INT,
    Jump_bwd INT,
    -- Dead column: never incremented anywhere in the reference code. Kept for
    -- schema compatibility only; must not drive any UI or logic.
    Time_stamp INT,
    Level NUMERIC,
    Client_id INT,
    Rate INT DEFAULT 0,
    Status INT DEFAULT 0,
    InvoiceNo INT DEFAULT 0,
    Timecode_diff INT DEFAULT 0,
    Eq_setting TEXT DEFAULT '',
    Volume INT DEFAULT 0,
    Style_id INT DEFAULT 0,
    Document TEXT DEFAULT ''
);

CREATE TABLE IF NOT EXISTS Clients (
    Client_id INT PRIMARY KEY NOT NULL,
    Client_name TEXT NOT NULL,
    Address_line1 TEXT,
    Address_line2 TEXT,
    Address_line3 TEXT,
    Address_line4 TEXT,
    Postal_code TEXT,
    Phone_number TEXT,
    Email TEXT,
    Rate1 INT DEFAULT 0,
    Rate2 INT DEFAULT 0,
    Rate3 INT DEFAULT 0,
    Rate4 INT DEFAULT 0,
    Rate5 INT DEFAULT 0,
    Timestamp_style INT,
    Unclear_style INT,
    User1_style INT,
    User2_style INT,
    User3_style INT,
    Doc_format TEXT DEFAULT ''
);

CREATE TABLE IF NOT EXISTS Directories (
    Client_id INT PRIMARY KEY NOT NULL,
    Client_directory TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS Invoices (
    InvoiceNo INT PRIMARY KEY DEFAULT 10000,
    Doc_Tablename TEXT,
    Doc_Cell TEXT,
    Calc_Cell TEXT,
    Inv_name TEXT,
    Inv_addr1 TEXT,
    Inv_addr2 TEXT,
    Inv_addr3 TEXT,
    Inv_addr4 TEXT,
    Inv_postcode TEXT,
    Inv_Pay_days INT
);

CREATE TABLE IF NOT EXISTS Recent (
    Filename TEXT,
    TimeStamp TEXT,
    Icon TEXT
);

-- 8.2.0+ menu-rebuild telemetry, present in 8.6.0 databases.
CREATE TABLE IF NOT EXISTS RecentUpd (
    Updated TEXT PRIMARY KEY NOT NULL,
    Ind INT
);

CREATE TABLE IF NOT EXISTS Queue (
    Filename TEXT
);

CREATE TABLE IF NOT EXISTS QueueUpd (
    Updated TEXT PRIMARY KEY NOT NULL,
    Ind INT
);

CREATE TABLE IF NOT EXISTS Bookmark (
    Filename TEXT,
    TimeStamp TEXT,
    Tag TEXT
);

CREATE TABLE IF NOT EXISTS TimeStampStyles (
    Style_type CHAR NOT NULL,
    Style_id INTEGER NOT NULL,
    Stamp_prefix CHAR,
    Stamp_suffix CHAR,
    Stamp_delimiter CHAR,
    Stamp_weight CHAR,
    Stamp_slant CHAR,
    Stamp_underline CHAR,
    Stamp_font CHAR,
    Stamp_fontsize INT,
    Stamp_textcolour char,
    Stamp_bgcolour char,
    Stamp_format int,
    Stamp_hmformat int,
    Precision int,
    PRIMARY KEY (Style_type, Style_id)
);

CREATE TABLE IF NOT EXISTS AltPedals (
    Ap_id INTEGER PRIMARY KEY NOT NULL,
    ap_name CHAR,
    ap_pedal_1 INT,
    ap_pedal_2 INT,
    ap_pedal_3 INT,
    ap_jump_length NUMERIC,
    ap_pause_jump NUMERIC,
    ap_classic INT
);

CREATE TABLE IF NOT EXISTS Notes (
    AudioFile CHAR PRIMARY KEY,
    Transcription_type CHAR,
    Number_speakers INTEGER,
    Notes TEXT,
    -- 8.4.0+ (Deadlines)
    Deadline INT DEFAULT 0
);

CREATE TABLE IF NOT EXISTS silence (
    AudioFile TEXT,
    silence_start TEXT,
    silence_end TEXT,
    jump NUMERIC,
    duration NUMERIC,
    PRIMARY KEY (AudioFile, silence_start)
);

CREATE TABLE IF NOT EXISTS encrypted (
    AudioFile TEXT PRIMARY KEY NOT NULL,
    DecryptedFile TEXT,
    Key TEXT
);

-- Cascade triggers, exactly as the reference defines them.
CREATE TRIGGER IF NOT EXISTS "main"."StenoraRecentT1" AFTER DELETE ON "Stenora"
FOR EACH ROW BEGIN delete from Recent where Filename=OLD.AudioFile; END;

CREATE TRIGGER IF NOT EXISTS "main"."StenoraQueueT1" AFTER DELETE ON "Stenora"
FOR EACH ROW BEGIN delete from Queue where Filename=OLD.AudioFile; END;

CREATE TRIGGER IF NOT EXISTS "main"."StenoraNotesT1" AFTER DELETE ON "Stenora"
FOR EACH ROW BEGIN delete from Notes where AudioFile=OLD.AudioFile; END;

CREATE TRIGGER IF NOT EXISTS "main"."StenorasilenceT1" AFTER DELETE ON "Stenora"
FOR EACH ROW BEGIN delete from silence where AudioFile=OLD.AudioFile; END;

CREATE TRIGGER IF NOT EXISTS "main"."StenoraencryptedT1" AFTER DELETE ON "Stenora"
FOR EACH ROW BEGIN delete from encrypted where AudioFile=OLD.AudioFile; END;

CREATE TRIGGER IF NOT EXISTS "main"."StenoraBookmarkT1" AFTER DELETE ON "Stenora"
FOR EACH ROW BEGIN delete from Bookmark where Filename=OLD.AudioFile; END;

CREATE TRIGGER IF NOT EXISTS "main"."RecentUpdT1" AFTER DELETE ON "Recent"
FOR EACH ROW BEGIN replace into RecentUpd (Updated, Ind) values ('Deletions',1); END;

CREATE TRIGGER IF NOT EXISTS "main"."RecentUpdT2" AFTER INSERT ON "Recent"
FOR EACH ROW BEGIN replace into RecentUpd (Updated, Ind) values ('Additions',1); END;

CREATE TRIGGER IF NOT EXISTS "main"."QueueUpdT1" AFTER DELETE ON "Queue"
FOR EACH ROW BEGIN replace into QueueUpd (Updated, Ind) values ('Deletions',1); END;

CREATE TRIGGER IF NOT EXISTS "main"."QueueUpdT2" AFTER INSERT ON "Queue"
FOR EACH ROW BEGIN replace into QueueUpd (Updated, Ind) values ('Additions',1); END;

COMMIT;
