-- Run as aidrive_app on a database migrated through 0041 (scripts/db-check-private.sh).
\set ON_ERROR_STOP 1
\set QUIET 1
SET client_min_messages = notice;
\set hash '$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g'

SELECT app.register_user('blob-owner@example.test', :'hash') AS owner_id \gset
SELECT app.register_user('blob-outsider@example.test', :'hash') AS outsider_id \gset
BEGIN; SELECT set_config('app.user_id', :'owner_id', true) \gset
SELECT app.create_workspace('Blobs') AS ws \gset
SELECT set_config('app.workspace_id', :'ws', true) \gset
SELECT app.write_file(:'ws', '65000000-0000-4000-8000-000000000001', 'create', NULL, NULL, 'deck.pdf', NULL,
    '\x255044462d312e370a00ff01'::bytea, NULL, 'application/pdf', 26214400) AS v1 \gset
SELECT id AS file FROM files WHERE workspace_id = :'ws' AND name = 'deck.pdf' \gset
COMMIT;
SELECT set_config('test.ws', :'ws', false), set_config('test.file', :'file', false), set_config('test.v1', :'v1', false) \gset

BEGIN; SELECT set_config('app.user_id', :'owner_id', true), set_config('app.workspace_id', :'ws', true) \gset
SELECT (v.content IS NULL AND v.blob_sha256 = sha256('\x255044462d312e370a00ff01'::bytea)
        AND v.content_hash = v.blob_sha256 AND v.byte_size = 12 AND f.byte_size = 12
        AND f.content_type = 'application/pdf'
        AND b.bytes = '\x255044462d312e370a00ff01'::bytea) AS ok
FROM file_versions v JOIN files f ON f.id = v.file_id
JOIN file_blobs b ON b.workspace_id = v.workspace_id AND b.sha256 = v.blob_sha256
WHERE v.id = :'v1' \gset
COMMIT;
\if :ok
\echo 'PASS B01 a binary file is stored with its bytes, hash, size and type'
\else
\echo 'FAIL B01 binary version row is wrong'
SELECT 1/0;
\endif

BEGIN; SELECT set_config('app.user_id', :'owner_id', true), set_config('app.workspace_id', :'ws', true) \gset
SELECT app.write_file(:'ws', gen_random_uuid(), 'update', :'file', :'v1', NULL, NULL, '\x0102'::bytea, NULL, NULL, 26214400) AS v2 \gset
SELECT app.write_file(:'ws', gen_random_uuid(), 'restore', :'file', :'v2', NULL, NULL, NULL, :'v1', NULL, 26214400) AS v3 \gset
SELECT (SELECT revision FROM file_versions WHERE id = :'v3') = 3
   AND (SELECT blob_sha256 FROM file_versions WHERE id = :'v3') = (SELECT blob_sha256 FROM file_versions WHERE id = :'v1')
   AND (SELECT byte_size FROM files WHERE id = :'file') = 12
   AND (SELECT count(*) FROM file_blobs WHERE workspace_id = :'ws') = 2 AS ok \gset
COMMIT;
\if :ok
\echo 'PASS B02 update adds a version; restore reuses the old bytes without copying them'
\else
\echo 'FAIL B02 update/restore of a binary file'
SELECT 1/0;
\endif

BEGIN; SELECT set_config('app.user_id', :'owner_id', true), set_config('app.workspace_id', :'ws', true) \gset
SELECT app.write_file(:'ws', gen_random_uuid(), 'create', NULL, NULL, 'copy.bin', NULL, '\x0102'::bytea, NULL, NULL, 26214400) IS NOT NULL AS created,
       (SELECT count(*) FROM file_blobs WHERE workspace_id = :'ws') = 2 AS ok \gset
COMMIT;
\if :ok
\echo 'PASS B03 identical bytes in another file are stored once'
\else
\echo 'FAIL B03 identical bytes were stored twice'
SELECT 1/0;
\endif

BEGIN; SELECT set_config('app.user_id', :'owner_id', true), set_config('app.workspace_id', :'ws', true) \gset
DO $$ BEGIN
    PERFORM app.write_file(current_setting('test.ws')::uuid, gen_random_uuid(), 'create', NULL, NULL, 'big.zip', NULL, '\x0102030405060708090a0b'::bytea, NULL, NULL, 10);
    RAISE EXCEPTION 'FAIL B04: a file above the configured limit was stored';
EXCEPTION WHEN SQLSTATE 'AD414' THEN RAISE NOTICE 'PASS B04 a file above the configured limit is refused';
END $$;
DO $$ BEGIN
    PERFORM app.write_file(current_setting('test.ws')::uuid, gen_random_uuid(), 'create', NULL, NULL, 'note.md', NULL, '\x6869'::bytea, NULL, NULL, 26214400);
    RAISE EXCEPTION 'FAIL B05a: a .md file was stored as bytes';
EXCEPTION WHEN check_violation THEN RAISE NOTICE 'PASS B05a .md names must be stored as text';
END $$;
DO $$ BEGIN
    PERFORM app.write_file(current_setting('test.ws')::uuid, gen_random_uuid(), 'create', NULL, NULL, 'photo.png', 'text', NULL, NULL, NULL, 26214400);
    RAISE EXCEPTION 'FAIL B05b: a .png file was stored as text';
EXCEPTION WHEN check_violation THEN RAISE NOTICE 'PASS B05b other names must be stored as bytes';
END $$;
DO $$ BEGIN
    PERFORM app.write_file(current_setting('test.ws')::uuid, gen_random_uuid(), 'update', current_setting('test.file')::uuid,
        (SELECT current_version_id FROM files WHERE id = current_setting('test.file')::uuid), NULL, 'text', NULL, NULL, NULL, 26214400);
    RAISE EXCEPTION 'FAIL B05c: a binary file was updated with text';
EXCEPTION WHEN check_violation THEN RAISE NOTICE 'PASS B05c a binary file stays binary';
END $$;
ROLLBACK;

BEGIN; SELECT set_config('app.user_id', :'owner_id', true), set_config('app.workspace_id', :'ws', true) \gset
SELECT app.write_text_file(:'ws', gen_random_uuid(), 'create', NULL, NULL, 'brief.md', 'hello', NULL) AS t1 \gset
SELECT id AS tfile FROM files WHERE workspace_id = :'ws' AND name = 'brief.md' \gset
SELECT set_config('test.tfile', :'tfile', false), set_config('test.t1', :'t1', false) \gset
DO $$ BEGIN
    PERFORM app.write_file(current_setting('test.ws')::uuid, gen_random_uuid(), 'update', current_setting('test.tfile')::uuid,
        current_setting('test.t1')::uuid, NULL, NULL, '\x00'::bytea, NULL, NULL, 26214400);
    RAISE EXCEPTION 'FAIL B06: a text file was updated with bytes';
EXCEPTION WHEN check_violation THEN RAISE NOTICE 'PASS B06 a text file stays text';
END $$;
SELECT (content = 'hello' AND blob_sha256 IS NULL AND byte_size = 5) AS ok FROM file_versions WHERE id = :'t1' \gset
COMMIT;
\if :ok
\echo 'PASS B07 text files written through write_text_file keep content and size'
\else
\echo 'FAIL B07 text version row is wrong'
SELECT 1/0;
\endif

BEGIN; SELECT set_config('app.user_id', :'owner_id', true), set_config('app.workspace_id', :'ws', true) \gset
SELECT app.write_file(:'ws', '65000000-0000-4000-8000-000000000001', 'create', NULL, NULL, 'deck.pdf', NULL,
    '\x255044462d312e370a00ff01'::bytea, NULL, 'application/pdf', 26214400) = :'v1' AS ok \gset
DO $$ BEGIN
    PERFORM app.write_file(current_setting('test.ws')::uuid, '65000000-0000-4000-8000-000000000001', 'create', NULL, NULL, 'deck.pdf', NULL,
        '\x00'::bytea, NULL, 'application/pdf', 26214400);
    RAISE EXCEPTION 'FAIL B08b: request ID reused with different bytes';
EXCEPTION WHEN SQLSTATE 'AD409' THEN RAISE NOTICE 'PASS B08b reusing a request ID with different bytes is refused';
END $$;
COMMIT;
\if :ok
\echo 'PASS B08a retrying a binary create returns the first version'
\else
\echo 'FAIL B08a retry returned another version'
SELECT 1/0;
\endif

DO $$ BEGIN
    INSERT INTO file_blobs (workspace_id, sha256, bytes) VALUES (current_setting('test.ws')::uuid, sha256('\x01'::bytea), '\x01'::bytea);
    RAISE EXCEPTION 'FAIL B09: runtime role inserted a blob directly';
EXCEPTION WHEN insufficient_privilege THEN RAISE NOTICE 'PASS B09 blobs are written only through write_file';
END $$;

BEGIN; SELECT set_config('app.user_id', :'outsider_id', true), set_config('app.workspace_id', :'ws', true) \gset
SELECT count(*) = 0 AS ok FROM file_blobs \gset
COMMIT;
\if :ok
\echo 'PASS B10 a non-member sees no blobs of the space'
\else
\echo 'FAIL B10 a non-member could read blobs'
SELECT 1/0;
\endif

BEGIN; SELECT set_config('app.user_id', :'owner_id', true), set_config('app.workspace_id', :'ws', true) \gset
SELECT (SELECT actor_email FROM app.version_authors(:'ws', ARRAY[:'v1'::uuid])) = 'blob-owner@example.test'
   AND (SELECT count(*) FROM app.version_authors(:'ws', ARRAY[:'v1'::uuid, gen_random_uuid()])) = 1 AS ok \gset
COMMIT;
\if :ok
\echo 'PASS B11 a member sees who saved each version of the space by name'
\else
\echo 'FAIL B11 version authors for a member'
SELECT 1/0;
\endif

BEGIN; SELECT set_config('app.user_id', :'outsider_id', true), set_config('app.workspace_id', :'ws', true) \gset
DO $$ BEGIN
    PERFORM app.version_authors(current_setting('test.ws')::uuid, ARRAY[current_setting('test.v1')::uuid]);
    RAISE EXCEPTION 'FAIL B12: a non-member read version authors';
EXCEPTION WHEN no_data_found THEN RAISE NOTICE 'PASS B12 a non-member cannot read version authors';
END $$;
COMMIT;
