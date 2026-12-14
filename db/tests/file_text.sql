-- Run as aidrive_app on a database migrated through 0042 (scripts/db-check-private.sh).
\set ON_ERROR_STOP 1
\set QUIET 1
SET client_min_messages = notice;
\set hash '$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g'

SELECT app.register_user('text-owner@example.test', :'hash') AS owner_id \gset
SELECT app.register_user('text-viewer@example.test', :'hash') AS viewer_id \gset
SELECT app.register_user('text-outsider@example.test', :'hash') AS outsider_id \gset
BEGIN; SELECT set_config('app.user_id', :'owner_id', true) \gset
SELECT app.create_workspace('Texts') AS ws \gset
SELECT set_config('app.workspace_id', :'ws', true) \gset
SELECT app.write_file(:'ws', gen_random_uuid(), 'create', NULL, NULL, 'report.pdf', NULL,
    '\x255044462d312e370a01'::bytea, NULL, 'application/pdf', 26214400) AS pdf_v \gset
SELECT app.write_file(:'ws', gen_random_uuid(), 'create', NULL, NULL, 'logo.png', NULL,
    '\x89504e470d0a1a0a'::bytea, NULL, 'image/png', 26214400) AS png_v \gset
SELECT app.write_text_file(:'ws', gen_random_uuid(), 'create', NULL, NULL, 'notes.md', 'hello', NULL) AS md_v \gset
SELECT app.request_text(:'ws', :'pdf_v', 'p1', false) AS first_status \gset
SELECT app.request_text(:'ws', :'pdf_v', 'p1', false) AS again_status \gset
COMMIT;
SELECT set_config('test.ws', :'ws', false), set_config('test.pdf_v', :'pdf_v', false),
       set_config('test.png_v', :'png_v', false), set_config('test.md_v', :'md_v', false) \gset
SELECT (:'first_status' = 'queued' AND :'again_status' = 'queued') AS ok \gset
\if :ok
\echo 'PASS T01 a PDF version queues one extraction job; asking again keeps the same job'
\else
\echo 'FAIL T01 queueing'
SELECT 1/0;
\endif

-- Admin adds the viewer (as in other suites, membership comes from the owner).
BEGIN; SELECT set_config('app.user_id', :'owner_id', true), set_config('app.workspace_id', :'ws', true) \gset
SELECT count(*) = 1 AS added FROM app.add_member(:'ws', 'text-viewer@example.test', 'viewer') \gset
COMMIT;

BEGIN; SELECT set_config('app.user_id', :'owner_id', true), set_config('app.workspace_id', :'ws', true) \gset
DO $$ BEGIN
    PERFORM app.request_text(current_setting('test.ws')::uuid, current_setting('test.png_v')::uuid, 'p1', true);
    RAISE EXCEPTION 'FAIL T02a: a PNG was queued for text';
EXCEPTION WHEN SQLSTATE 'AD415' THEN RAISE NOTICE 'PASS T02a only PDF and XLSX files are queued';
END $$;
DO $$ BEGIN
    PERFORM app.request_text(current_setting('test.ws')::uuid, current_setting('test.md_v')::uuid, 'p1', true);
    RAISE EXCEPTION 'FAIL T02b: a text file was queued';
EXCEPTION WHEN SQLSTATE 'AD415' THEN RAISE NOTICE 'PASS T02b text files are not queued';
END $$;
ROLLBACK;

BEGIN; SELECT set_config('app.user_id', :'viewer_id', true), set_config('app.workspace_id', :'ws', true) \gset
DO $$ BEGIN
    PERFORM app.request_text(current_setting('test.ws')::uuid, current_setting('test.pdf_v')::uuid, 'p1', true);
    RAISE EXCEPTION 'FAIL T03: a viewer queued a job';
EXCEPTION WHEN insufficient_privilege THEN RAISE NOTICE 'PASS T03 viewers cannot queue extraction';
END $$;
ROLLBACK;

-- The worker takes the job and finishes it.
SELECT workspace_id::text = :'ws' AND bytes = '\x255044462d312e370a01'::bytea AS ok, encode(blob_sha256, 'hex') AS sha
FROM app.next_text_job('p1', interval '2 minutes') \gset
SELECT set_config('test.sha', :'sha', false) \gset
SELECT count(*) = 0 AS none_left FROM app.next_text_job('p1', interval '2 minutes') \gset
SELECT (:'ok' AND :'none_left') AS ok \gset
\if :ok
\echo 'PASS T04 the worker gets the queued job with its bytes, once'
\else
\echo 'FAIL T04 next_text_job'
SELECT 1/0;
\endif

DO $$ BEGIN
    PERFORM app.finish_text_job(current_setting('test.ws')::uuid, decode(current_setting('test.sha'), 'hex'), 'p1', 'done', NULL, '{}',
        jsonb_build_array(jsonb_build_object('locator', '{"page":1}'::jsonb, 'text', repeat('x', 8193))));
    RAISE EXCEPTION 'FAIL T05a: a chunk over 8 KiB was stored';
EXCEPTION WHEN check_violation THEN RAISE NOTICE 'PASS T05a chunks over 8 KiB are refused';
END $$;
DO $$ BEGIN
    PERFORM app.finish_text_job(current_setting('test.ws')::uuid, decode(current_setting('test.sha'), 'hex'), 'p1', 'done', NULL, '{}',
        (SELECT jsonb_agg(jsonb_build_object('locator', '{"page":1}'::jsonb, 'text', repeat('y', 8000))) FROM generate_series(1, 300)));
    RAISE EXCEPTION 'FAIL T05b: more than 2 MiB was stored';
EXCEPTION WHEN check_violation THEN RAISE NOTICE 'PASS T05b more than 2 MiB of text is refused';
END $$;
DO $$ BEGIN
    PERFORM app.finish_text_job(current_setting('test.ws')::uuid, decode(current_setting('test.sha'), 'hex'), 'p1', 'invented', NULL, '{}', '[]');
    RAISE EXCEPTION 'FAIL T05c: an unknown status was stored';
EXCEPTION WHEN check_violation THEN RAISE NOTICE 'PASS T05c unknown statuses are refused';
END $$;

SELECT app.finish_text_job(:'ws', decode(:'sha', 'hex'), 'p1', 'done', NULL, '{"pages_total":1}',
    '[{"locator":{"page":1},"text":"Quarterly ZEPHYRQUOTA report"}]') AS stored \gset
SELECT app.finish_text_job(:'ws', decode(:'sha', 'hex'), 'p1', 'failed', 'late', '{}', '[]') AS late \gset
SELECT (:'stored' AND NOT :'late') AS ok \gset
\if :ok
\echo 'PASS T06 a finished job is stored once; a late or repeated finish is ignored'
\else
\echo 'FAIL T06 finish_text_job'
SELECT 1/0;
\endif

BEGIN; SELECT set_config('app.user_id', :'viewer_id', true), set_config('app.workspace_id', :'ws', true) \gset
SELECT (SELECT status FROM file_texts WHERE workspace_id = :'ws') = 'done'
   AND (SELECT count(*) FROM file_text_chunks WHERE tsv @@ to_tsquery('simple', 'zephyrquota')) = 1 AS ok \gset
COMMIT;
\if :ok
\echo 'PASS T07 a viewer reads the status and finds the text through full-text search'
\else
\echo 'FAIL T07 viewer read'
SELECT 1/0;
\endif

BEGIN; SELECT set_config('app.user_id', :'outsider_id', true), set_config('app.workspace_id', :'ws', true) \gset
SELECT (SELECT count(*) FROM file_texts) = 0 AND (SELECT count(*) FROM file_text_chunks) = 0 AS ok \gset
COMMIT;
\if :ok
\echo 'PASS T08 a non-member sees no text of the space'
\else
\echo 'FAIL T08 outsider read'
SELECT 1/0;
\endif

DO $$ BEGIN
    INSERT INTO file_text_chunks (workspace_id, blob_sha256, profile, ordinal, locator, text)
    VALUES (current_setting('test.ws')::uuid, decode(current_setting('test.sha'), 'hex'), 'p1', 99, '{}', 'forged');
    RAISE EXCEPTION 'FAIL T09: runtime role wrote text directly';
EXCEPTION WHEN insufficient_privilege THEN RAISE NOTICE 'PASS T09 text is written only through finish_text_job';
END $$;

-- A failed job is retried only on request.
BEGIN; SELECT set_config('app.user_id', :'owner_id', true), set_config('app.workspace_id', :'ws', true) \gset
SELECT app.request_text(:'ws', :'pdf_v', 'p2', false) AS p2 \gset
COMMIT;
SELECT encode(blob_sha256, 'hex') AS sha2 FROM app.next_text_job('p2', interval '2 minutes') \gset
SELECT app.finish_text_job(:'ws', decode(:'sha2', 'hex'), 'p2', 'failed', 'broken', '{}', '[]') AS f \gset
BEGIN; SELECT set_config('app.user_id', :'owner_id', true), set_config('app.workspace_id', :'ws', true) \gset
SELECT app.request_text(:'ws', :'pdf_v', 'p2', false) AS auto_again, app.request_text(:'ws', :'pdf_v', 'p2', true) AS manual \gset
COMMIT;
SELECT (:'auto_again' = 'failed' AND :'manual' = 'queued') AS ok \gset
\if :ok
\echo 'PASS T10 a failed job stays failed for new uploads and is queued again by Extract text'
\else
\echo 'FAIL T10 retry'
SELECT 1/0;
\endif
