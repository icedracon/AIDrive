-- chat_leases.sql: Codex sends :text to all assistants (the Claude key takes it); sets :msg.
BEGIN; SELECT app.begin_agent_request(:'ws', decode(repeat('e4', 32), 'hex'), 'files:write') IS NOT NULL AS ok \gset
SELECT app.send_message(:'ws', gen_random_uuid(), 'assistants', NULL, :'text', NULL, '[]', :'chat_x', NULL) AS msg \gset
COMMIT;
