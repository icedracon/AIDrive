-- Leased chat claims (migration 0032). Run as the cluster superuser on a
-- database migrated through the latest migration: expiring a lease early
-- runs as the superuser, everything under test runs as aidrive_app.
\set ON_ERROR_STOP 1
\set QUIET 1
SET client_min_messages = notice;
\set hash '$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g'

SET ROLE aidrive_app;
SELECT app.register_user('lease-owner@example.test', :'hash') AS owner_id \gset
BEGIN; SELECT set_config('app.user_id', :'owner_id', true) \gset
SELECT app.create_workspace('Leases') AS ws \gset
SELECT set_config('app.workspace_id', :'ws', true) \gset
SELECT app.issue_agent_grant(:'ws', 'e3000000-0000-4000-8000-0000000000a1', 'Claude', decode(repeat('e3', 32), 'hex'), 'files:write');
SELECT app.issue_agent_grant(:'ws', 'e3000000-0000-4000-8000-0000000000a2', 'Codex', decode(repeat('e4', 32), 'hex'), 'files:write');
COMMIT;
BEGIN; SELECT app.begin_agent_request(:'ws', decode(repeat('e3', 32), 'hex'), 'files:write') IS NOT NULL AS ok \gset
SELECT app.upsert_chat(:'ws', 'claude', 'lease-a', NULL) AS chat_a \gset
SELECT app.upsert_chat(:'ws', 'claude', 'lease-b', NULL) AS chat_b \gset
COMMIT;
BEGIN; SELECT app.begin_agent_request(:'ws', decode(repeat('e4', 32), 'hex'), 'files:write') IS NOT NULL AS ok \gset
SELECT app.upsert_chat(:'ws', 'codex', 'lease-x', NULL) AS chat_x \gset
COMMIT;
SELECT set_config('test.ws', :'ws', false), set_config('test.a', :'chat_a', false),
       set_config('test.b', :'chat_b', false), set_config('test.x', :'chat_x', false) \gset

-- Codex writes to all assistants: any chat of the Claude key may take it.

\set text 'first'
\ir chat_leases_send.sql
SELECT set_config('test.m1', :'msg', false) \gset
BEGIN; SELECT app.begin_agent_request(:'ws', decode(repeat('e3', 32), 'hex'), 'files:write') IS NOT NULL AS ok \gset
SELECT app.claim_chat_messages(:'ws', :'chat_a', false, 60) AS leased \gset
COMMIT;
SELECT set_config('test.leased', :'leased', false) \gset
BEGIN; SELECT app.begin_agent_request(:'ws', decode(repeat('e3', 32), 'hex'), 'files:write') IS NOT NULL AS ok \gset
DO $$ DECLARE v jsonb := current_setting('test.leased')::jsonb; BEGIN
    IF jsonb_array_length(v->'messages') <> 1 OR v->'messages'->0->>'id' <> current_setting('test.m1')
       OR NOT (v ? 'lease_id') OR v->>'rate_limited' <> 'false' THEN
        RAISE EXCEPTION 'FAIL L01: lease claim returned %', v;
    END IF;
    IF jsonb_array_length(app.claim_chat_messages(current_setting('test.ws')::uuid, current_setting('test.b')::uuid, false)->'messages') <> 0
       OR jsonb_array_length(app.claim_chat_messages(current_setting('test.ws')::uuid, current_setting('test.b')::uuid, false, 60)->'messages') <> 0
       OR jsonb_array_length(app.claim_chat_messages(current_setting('test.ws')::uuid, current_setting('test.a')::uuid, false)->'messages') <> 0 THEN
        RAISE EXCEPTION 'FAIL L01: a message under a live lease was handed out again';
    END IF;
    IF EXISTS (SELECT 1 FROM message_deliveries WHERE message_id = current_setting('test.m1')::uuid) THEN
        RAISE EXCEPTION 'FAIL L01: a leased message counts as delivered before the ack';
    END IF;
    RAISE NOTICE 'PASS L01 a leased message is returned once with a lease_id, hidden from every claim of the key while the lease lives, not delivered yet';
END $$;
COMMIT;

BEGIN; SELECT app.begin_agent_request(:'ws', decode(repeat('e3', 32), 'hex'), 'files:write') IS NOT NULL AS ok \gset
DO $$ DECLARE v_lease uuid := (current_setting('test.leased')::jsonb->>'lease_id')::uuid; v jsonb; w jsonb; BEGIN
    v := app.ack_chat_claim(current_setting('test.ws')::uuid, current_setting('test.a')::uuid, v_lease);
    w := app.ack_chat_claim(current_setting('test.ws')::uuid, current_setting('test.a')::uuid, v_lease);
    IF v->'delivered' <> jsonb_build_array(current_setting('test.m1')) OR v->>'already_acked' <> 'false'
       OR w->'delivered' <> v->'delivered' OR w->>'already_acked' <> 'true' THEN
        RAISE EXCEPTION 'FAIL L02: ack % then %', v, w;
    END IF;
    IF (SELECT count(*) FROM message_deliveries d WHERE d.message_id = current_setting('test.m1')::uuid
          AND d.chat_id = current_setting('test.a')::uuid AND NOT d.wake) <> 1
       OR NOT EXISTS (SELECT 1 FROM message_reads r WHERE r.message_id = current_setting('test.m1')::uuid
                      AND r.reader_agent = 'e3000000-0000-4000-8000-0000000000a1') THEN
        RAISE EXCEPTION 'FAIL L02: the ack did not record one delivery and the read';
    END IF;
    IF jsonb_array_length(app.claim_chat_messages(current_setting('test.ws')::uuid, current_setting('test.b')::uuid, false, 60)->'messages') <> 0 THEN
        RAISE EXCEPTION 'FAIL L02: an acked message was handed out again';
    END IF;
    BEGIN
        PERFORM app.ack_chat_claim(current_setting('test.ws')::uuid, current_setting('test.b')::uuid, v_lease);
        RAISE EXCEPTION 'FAIL L02: another chat acked the lease';
    EXCEPTION WHEN SQLSTATE 'AD424' THEN NULL;
    END;
    BEGIN
        PERFORM app.ack_chat_claim(current_setting('test.ws')::uuid, current_setting('test.a')::uuid, gen_random_uuid());
        RAISE EXCEPTION 'FAIL L02: an unknown lease was acked';
    EXCEPTION WHEN SQLSTATE 'AD424' THEN NULL;
    END;
    RAISE NOTICE 'PASS L02 the ack delivers once (delivery and read recorded); a repeated ack is idempotent; other chats and unknown leases are refused';
END $$;
COMMIT;
BEGIN; SELECT app.begin_agent_request(:'ws', decode(repeat('e4', 32), 'hex'), 'files:write') IS NOT NULL AS ok \gset
DO $$ BEGIN
    PERFORM app.ack_chat_claim(current_setting('test.ws')::uuid, current_setting('test.x')::uuid,
                               (current_setting('test.leased')::jsonb->>'lease_id')::uuid);
    RAISE EXCEPTION 'FAIL L02: another key acked the lease';
EXCEPTION WHEN SQLSTATE 'AD424' THEN
    RAISE NOTICE 'PASS L02b another key cannot ack the lease';
END $$;
ROLLBACK;

-- Expiry, then a claim by another chat of the key: handed out again; the
-- late ack of the first lease is refused and delivers nothing.
\set text 'second'
\ir chat_leases_send.sql
SELECT set_config('test.m2', :'msg', false) \gset
BEGIN; SELECT app.begin_agent_request(:'ws', decode(repeat('e3', 32), 'hex'), 'files:write') IS NOT NULL AS ok \gset
SELECT app.claim_chat_messages(:'ws', :'chat_a', false, 30)->>'lease_id' AS lease_a \gset
COMMIT;
RESET ROLE;
UPDATE message_leases SET expires_at = clock_timestamp() - interval '1 second' WHERE id = :'lease_a';
UPDATE message_lease_holds SET expires_at = clock_timestamp() - interval '1 second' WHERE lease_id = :'lease_a';
SET ROLE aidrive_app;
BEGIN; SELECT app.begin_agent_request(:'ws', decode(repeat('e3', 32), 'hex'), 'files:write') IS NOT NULL AS ok \gset
SELECT app.claim_chat_messages(:'ws', :'chat_b', false, 30) AS released \gset
COMMIT;
SELECT set_config('test.lease_a', :'lease_a', false), set_config('test.released', :'released', false) \gset
BEGIN; SELECT app.begin_agent_request(:'ws', decode(repeat('e3', 32), 'hex'), 'files:write') IS NOT NULL AS ok \gset
DO $$ DECLARE v jsonb := current_setting('test.released')::jsonb; BEGIN
    IF jsonb_array_length(v->'messages') <> 1 OR v->'messages'->0->>'id' <> current_setting('test.m2') THEN
        RAISE EXCEPTION 'FAIL L03: an expired lease was not handed out again (%)', v;
    END IF;
    BEGIN
        PERFORM app.ack_chat_claim(current_setting('test.ws')::uuid, current_setting('test.a')::uuid, current_setting('test.lease_a')::uuid);
        RAISE EXCEPTION 'FAIL L03: a late ack succeeded after the message was leased again';
    EXCEPTION WHEN SQLSTATE 'AD425' THEN NULL;
    END;
    IF EXISTS (SELECT 1 FROM message_deliveries WHERE message_id = current_setting('test.m2')::uuid) THEN
        RAISE EXCEPTION 'FAIL L03: the refused ack delivered';
    END IF;
    IF app.ack_chat_claim(current_setting('test.ws')::uuid, current_setting('test.b')::uuid, (v->>'lease_id')::uuid)->'delivered'
       <> jsonb_build_array(current_setting('test.m2'))
       OR (SELECT chat_id FROM message_deliveries WHERE message_id = current_setting('test.m2')::uuid) <> current_setting('test.b')::uuid THEN
        RAISE EXCEPTION 'FAIL L03: the new lease did not deliver to chat B';
    END IF;
    RAISE NOTICE 'PASS L03 an expired lease is handed out again (another chat of the key); the late ack gets AD425 and delivers nothing; the new lease delivers';
END $$;
COMMIT;

-- Expired but nobody claimed it since: the late ack still delivers.
\set text 'third'
\ir chat_leases_send.sql
SELECT set_config('test.m3', :'msg', false) \gset
BEGIN; SELECT app.begin_agent_request(:'ws', decode(repeat('e3', 32), 'hex'), 'files:write') IS NOT NULL AS ok \gset
SELECT app.claim_chat_messages(:'ws', :'chat_a', false, 30)->>'lease_id' AS lease_late \gset
COMMIT;
RESET ROLE;
UPDATE message_leases SET expires_at = clock_timestamp() - interval '1 second' WHERE id = :'lease_late';
UPDATE message_lease_holds SET expires_at = clock_timestamp() - interval '1 second' WHERE lease_id = :'lease_late';
SET ROLE aidrive_app;
SELECT set_config('test.lease_late', :'lease_late', false) \gset
BEGIN; SELECT app.begin_agent_request(:'ws', decode(repeat('e3', 32), 'hex'), 'files:write') IS NOT NULL AS ok \gset
DO $$ BEGIN
    IF app.ack_chat_claim(current_setting('test.ws')::uuid, current_setting('test.a')::uuid, current_setting('test.lease_late')::uuid)->'delivered'
       <> jsonb_build_array(current_setting('test.m3')) THEN
        RAISE EXCEPTION 'FAIL L04: an expired, unclaimed lease did not deliver on ack';
    END IF;
    RAISE NOTICE 'PASS L04 an expired lease whose messages nobody took since still delivers on ack';
END $$;
COMMIT;

-- Expired, then a plain claim takes it: the late ack is refused too.
\set text 'fourth'
\ir chat_leases_send.sql
SELECT set_config('test.m4', :'msg', false) \gset
BEGIN; SELECT app.begin_agent_request(:'ws', decode(repeat('e3', 32), 'hex'), 'files:write') IS NOT NULL AS ok \gset
SELECT app.claim_chat_messages(:'ws', :'chat_a', false, 30)->>'lease_id' AS lease_plain \gset
COMMIT;
RESET ROLE;
UPDATE message_leases SET expires_at = clock_timestamp() - interval '1 second' WHERE id = :'lease_plain';
UPDATE message_lease_holds SET expires_at = clock_timestamp() - interval '1 second' WHERE lease_id = :'lease_plain';
SET ROLE aidrive_app;
SELECT set_config('test.lease_plain', :'lease_plain', false) \gset
BEGIN; SELECT app.begin_agent_request(:'ws', decode(repeat('e3', 32), 'hex'), 'files:write') IS NOT NULL AS ok \gset
DO $$ DECLARE v jsonb; BEGIN
    v := app.claim_chat_messages(current_setting('test.ws')::uuid, current_setting('test.b')::uuid, false);
    IF jsonb_array_length(v->'messages') <> 1 OR v->'messages'->0->>'id' <> current_setting('test.m4') THEN
        RAISE EXCEPTION 'FAIL L05: a plain claim did not take the expired lease''s message (%)', v;
    END IF;
    IF (SELECT array_agg(k ORDER BY k) FROM jsonb_object_keys(v) k) <> ARRAY['messages', 'paused_threads', 'rate_limited'] THEN
        RAISE EXCEPTION 'FAIL L06: the plain claim result changed shape (%)', v;
    END IF;
    BEGIN
        PERFORM app.ack_chat_claim(current_setting('test.ws')::uuid, current_setting('test.a')::uuid, current_setting('test.lease_plain')::uuid);
        RAISE EXCEPTION 'FAIL L05: a late ack succeeded after a plain claim delivered the message';
    EXCEPTION WHEN SQLSTATE 'AD425' THEN NULL;
    END;
    RAISE NOTICE 'PASS L05 a plain claim takes an expired lease''s message; the late ack gets AD425';
    RAISE NOTICE 'PASS L06 a claim without lease_seconds keeps its result shape (no lease_id)';
END $$;
COMMIT;

-- Lease length is clamped; an empty claim still returns a lease.
BEGIN; SELECT app.begin_agent_request(:'ws', decode(repeat('e3', 32), 'hex'), 'files:write') IS NOT NULL AS ok \gset
DO $$ DECLARE v_short jsonb; v_long jsonb; v_s interval; v_l interval; BEGIN
    v_short := app.claim_chat_messages(current_setting('test.ws')::uuid, current_setting('test.a')::uuid, false, 1);
    v_long := app.claim_chat_messages(current_setting('test.ws')::uuid, current_setting('test.a')::uuid, false, 100000);
    SELECT expires_at - created_at INTO v_s FROM message_leases WHERE id = (v_short->>'lease_id')::uuid;
    SELECT expires_at - created_at INTO v_l FROM message_leases WHERE id = (v_long->>'lease_id')::uuid;
    IF v_s NOT BETWEEN interval '9.9 seconds' AND interval '10.1 seconds' OR v_l NOT BETWEEN interval '599.9 seconds' AND interval '600.1 seconds'
       OR jsonb_array_length(v_short->'messages') <> 0 THEN
        RAISE EXCEPTION 'FAIL L07: lease lengths % and %', v_s, v_l;
    END IF;
    IF app.ack_chat_claim(current_setting('test.ws')::uuid, current_setting('test.a')::uuid, (v_short->>'lease_id')::uuid)->'delivered' <> '[]' THEN
        RAISE EXCEPTION 'FAIL L07: an empty lease delivered something';
    END IF;
    RAISE NOTICE 'PASS L07 lease_seconds is clamped to 10..600; an empty claim returns a lease whose ack delivers nothing';
END $$;
COMMIT;

-- Wake: the ack records the wake (delivery flag and the chat's wake time);
-- a live wake lease counts as a wake in flight for the 30-second limit.
\set text 'fifth'
\ir chat_leases_send.sql
SELECT set_config('test.m5', :'msg', false) \gset
BEGIN; SELECT app.begin_agent_request(:'ws', decode(repeat('e3', 32), 'hex'), 'files:write') IS NOT NULL AS ok \gset
SELECT app.claim_chat_messages(:'ws', :'chat_a', true, 60) AS woke \gset
COMMIT;
SELECT set_config('test.woke', :'woke', false) \gset
\set text 'sixth'
\ir chat_leases_send.sql
BEGIN; SELECT app.begin_agent_request(:'ws', decode(repeat('e3', 32), 'hex'), 'files:write') IS NOT NULL AS ok \gset
DO $$ DECLARE v jsonb := current_setting('test.woke')::jsonb; w jsonb; BEGIN
    IF jsonb_array_length(v->'messages') <> 1 OR (SELECT last_wake_at FROM chats WHERE id = current_setting('test.a')::uuid) IS NOT NULL THEN
        RAISE EXCEPTION 'FAIL L08: wake lease %', v;
    END IF;
    w := app.claim_chat_messages(current_setting('test.ws')::uuid, current_setting('test.a')::uuid, true, 60);
    IF w->>'rate_limited' <> 'true' OR NOT (w ? 'lease_id') OR jsonb_array_length(w->'messages') <> 0 THEN
        RAISE EXCEPTION 'FAIL L08: a second wake while a wake lease is in flight returned %', w;
    END IF;
    PERFORM app.ack_chat_claim(current_setting('test.ws')::uuid, current_setting('test.a')::uuid, (v->>'lease_id')::uuid);
    IF NOT (SELECT wake FROM message_deliveries WHERE message_id = current_setting('test.m5')::uuid)
       OR (SELECT last_wake_at FROM chats WHERE id = current_setting('test.a')::uuid) IS NULL THEN
        RAISE EXCEPTION 'FAIL L08: the ack did not record the wake';
    END IF;
    w := app.claim_chat_messages(current_setting('test.ws')::uuid, current_setting('test.a')::uuid, true, 60);
    IF w->>'rate_limited' <> 'true' THEN
        RAISE EXCEPTION 'FAIL L08: the acked wake did not start the 30-second limit';
    END IF;
    IF jsonb_array_length(app.claim_chat_messages(current_setting('test.ws')::uuid, current_setting('test.b')::uuid, false)->'messages') <> 1 THEN
        RAISE EXCEPTION 'FAIL L08: the message held back by the wake limit did not arrive on the next plain claim';
    END IF;
    RAISE NOTICE 'PASS L08 a wake lease applies the wake limits now and records the wake on ack';
END $$;
COMMIT;

-- Leases are readable like the chat tables (viewer RLS), never writable.
BEGIN; SELECT app.begin_agent_request(:'ws', decode(repeat('e3', 32), 'hex'), 'files:write') IS NOT NULL AS ok \gset
DO $$ BEGIN
    BEGIN
        UPDATE message_leases SET acked_at = clock_timestamp();
        RAISE EXCEPTION 'FAIL L09: the app role wrote message_leases';
    EXCEPTION WHEN insufficient_privilege THEN NULL;
    END;
    IF (SELECT count(*) FROM message_leases WHERE workspace_id = current_setting('test.ws')::uuid) = 0 THEN
        RAISE EXCEPTION 'FAIL L09: a member cannot read its leases';
    END IF;
    RAISE NOTICE 'PASS L09 leases are read-only to the app role and readable within the space';
END $$;
COMMIT;
RESET ROLE;
