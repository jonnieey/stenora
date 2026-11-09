-- Synthetic Stenora database fixture — seed data.
--
-- Fictional data only. All names, addresses, phone numbers, e-mail addresses,
-- file paths and dates are invented; example.com is reserved for examples and
-- the paths below point at no real machine. Contains no personal data.
--
-- Usage:
--   sqlite3 example.db < schema.sql
--   sqlite3 example.db < seed.sql
-- The defaults the reference inserts at first run are reproduced (the three
-- base TimeStampStyles and the placeholder Invoices row), plus one fictional
-- client and two jobs to exercise the Stenora/Silence/Notes surface.

BEGIN;

-- The three default styles the reference seeds when missing (id 0), plus the
-- placeholder invoice-number record.
INSERT INTO TimeStampStyles
    (Style_type, Style_id, Stamp_prefix, Stamp_suffix, Stamp_delimiter, Stamp_weight,
     Stamp_slant, Stamp_underline, Stamp_font, Stamp_fontsize, Stamp_textcolour,
     Stamp_bgcolour, Stamp_format, Stamp_hmformat, Precision)
VALUES
    ('Timestamp', 0, '(', ')', ':', 'Normal', 'Normal', 'Normal', '', 0, '', '', 0, 0, 1),
    ('Unclear',   0, '[Unclear ', ']', ':', 'Normal', 'Italic', 'Normal', '', 0, '', '', 0, 0, 1),
    ('Unclearends', 0, '[unclear ', ']', ':', 'Normal', 'Italic', 'Normal', '', 0, '', '', 0, 0, 1);

INSERT INTO Invoices
    (InvoiceNo, Doc_Tablename, Doc_Cell, Calc_Cell, Inv_name,
     Inv_addr1, Inv_addr2, Inv_addr3, Inv_addr4, Inv_postcode, Inv_Pay_days)
VALUES
    (10000, 'Table1', 'F2', 'Invoice_Number', 'Your Name', 'Address line 1',
     'Address line 2', 'Address line 3', 'Address line 4', 'Postcode', 7);

-- One fictional client. All fields invented.
INSERT INTO Clients
    (Client_id, Client_name, Address_line1, Address_line2, Address_line3, Address_line4,
     Postal_code, Phone_number, Email, Rate1, Rate2, Rate3, Rate4, Rate5,
     Timestamp_style, Unclear_style, User1_style, User2_style, User3_style, Doc_format)
VALUES
    (1, 'Example Client Ltd', '1 Example Street', 'Exampleville', 'Example County', '',
     'EXAMPLE1', '+44 0000 000000', 'billing@example.com', 25, 30, 35, 0, 0,
     0, 0, 0, 0, 0, '');

-- Two fictional jobs. Status: 1 = in progress. AudioFile uses invented paths.
-- Time_stamp is the legacy dead column and stays 0.
INSERT INTO Stenora
    (AudioFile, Start_date, Last_date, Run_time, Work_time, Pause,
     Jump_fwd, Jump_bwd, Time_stamp, Level, Client_id, Rate, Status,
     InvoiceNo, Timecode_diff, Eq_setting, Volume, Style_id, Document)
VALUES
    ('/home/example/audio/interview-001.mp3', 20240115, 20240122, 3723, 1845.5, 42,
     12, 310, 0, 0.75, 1, 1, 1, 0, 0, '', 0, 0, 'Interview One - Example Client Ltd.odt'),
    ('/home/example/audio/panel-discussion.mp4', 20240201, 20240203, 5400, 900.25, 15,
     3, 120, 0, 0.50, 1, 2, 2, 0, 1500, 'Bass.pre', 0, 0, 'Panel Discussion - Example Client Ltd.odt');

INSERT INTO silence (AudioFile, silence_start, silence_end, jump, duration)
VALUES
    ('/home/example/audio/interview-001.mp3', '00:12:30.000', '00:12:33.000', 1.5, 3.0),
    ('/home/example/audio/interview-001.mp3', '00:45:10.000', '00:45:14.500', 2.0, 4.5);

-- A linked document for the first job, matching the reference convention of a
-- file:// URL or plain path in Recent.
INSERT INTO Recent (Filename, TimeStamp, Icon)
VALUES
    ('/home/example/audio/interview-001.mp3', '2024-01-22 14:03', '');

INSERT INTO Queue (Filename)
VALUES
    ('/home/example/audio/panel-discussion.mp4');

COMMIT;
