-- Runtime schema, version 5: unique client names.
--
-- Client names are unique case-insensitively on the trimmed name (ASCII
-- fold), so "  Acme " collides with "acme". The store also checks this in
-- Rust on every write; the unique index is defense-in-depth. The migration
-- runner only applies this when a `Clients` table exists and holds no
-- duplicate normalized names, so legacy duplicates never block opening the
-- database (new writes are still rejected by the Rust check).

CREATE UNIQUE INDEX IF NOT EXISTS idx_clients_name_normalized
    ON Clients (lower(trim(Client_name)));
