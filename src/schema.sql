-- Runtime schema, version 1 (the legacy 8.6.0 layout).
--
-- This is the steady-state legacy 8.6.0 layout: legacy table and column
-- names, the 8.2.0 menu-rebuild telemetry tables, and the cascade triggers.
-- It must stay identical to `fixtures/db/schema.sql` at the table/column level;
-- `store::tests::a_fresh_database_matches_the_legacy_fixture` enforces that.
--
-- `Words` is deliberately absent here: monitoring data arrives in the version
-- 2 migration (`schema_v2.sql`). `PRAGMA user_version` is set by the migration
-- runner in `store.rs`.

CREATE TABLE IF NOT EXISTS Stenora (
    AudioFile CHAR(150) PRIMARY KEY NOT NULL,
    Start_date INT DEFAULT CURRENT_DATE,
    Last_date INT DEFAULT CURRENT_DATE,
    Run_time INT,
    Work_time NUMERIC,
    Pause INT,
    Jump_fwd INT,
    Jump_bwd INT,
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
