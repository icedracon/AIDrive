-- scripts/db-check-private.sh: one leased claim of :chat by the Claude key
-- of the "Leases" space :ws (chat_leases.sql), racing another chat; prints
-- the ids it was handed.
\set ON_ERROR_STOP 1
\set QUIET 1
BEGIN; SELECT app.begin_agent_request(:'ws', decode(repeat('e3', 32), 'hex'), 'files:write') IS NOT NULL AS ok \gset
SELECT pg_sleep(0.2) AS slept \gset
\t on
SELECT m->>'id' FROM jsonb_array_elements(app.claim_chat_messages(:'ws', :'chat'::uuid, false, 60)->'messages') m;
COMMIT;
