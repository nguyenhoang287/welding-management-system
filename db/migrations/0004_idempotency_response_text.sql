-- 0004 — The replayed response must be the bytes the server sent, verbatim.
--
-- response_body was JSONB, and JSONB is not storage for JSON TEXT: it parses the
-- document and writes back its own canonical formatting — a space after every
-- colon and comma, keys reordered, 1.0 rewritten as 1. The idempotency contract
-- (api-contract §1.7) promises the caller the SAME response for the SAME key;
-- a replay that is semantically equal but byte-different is a response a client
-- with a checksum or a byte comparison cannot trust, and a lie the test suite
-- caught on the first run against a real database.
ALTER TABLE idempotency_record
    ALTER COLUMN response_body TYPE text USING response_body::text;
