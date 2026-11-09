-- Runtime schema, version 6: Recent remembers its client.
--
-- Recent gains `client_id INT NULL`. When a file plays, the recent row is
-- stamped with the current job's `client_id` (`0`/unassigned stays NULL),
-- not recomputed at resume. On resume, that id is the job's client, so
-- styles resolve with it immediately. Old rows stay NULL and resume
-- unassigned; a file reassigned after its recent was recorded keeps the
-- recorded value until it plays again.

ALTER TABLE Recent ADD COLUMN client_id INT;
