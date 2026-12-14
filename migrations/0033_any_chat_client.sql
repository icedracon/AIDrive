-- Any MCP client can register its chats under its own name instead of
-- 'other': a client name is 1-32 lowercase letters, digits or hyphens.
-- claude, codex, opencode and other keep their meaning; existing rows all
-- match the new rule.

ALTER TABLE chats DROP CONSTRAINT chats_client_check;
ALTER TABLE chats ADD CONSTRAINT chats_client_check CHECK (client ~ '^[a-z0-9-]{1,32}$');

CREATE OR REPLACE FUNCTION app.upsert_chat(p_workspace uuid, p_client text, p_session text, p_cwd text) RETURNS uuid
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
    v_me uuid := nullif(current_setting('app.agent_id', true), '')::uuid;
    v_id uuid;
BEGIN
    PERFORM app.lock_file_access(p_workspace, false);
    IF v_me IS NULL THEN RAISE EXCEPTION 'assistant key required' USING ERRCODE = 'insufficient_privilege'; END IF;
    IF p_client IS NULL OR p_client !~ '^[a-z0-9-]{1,32}$' OR p_session IS NULL OR p_session !~ '^[A-Za-z0-9._:-]{1,200}$'
       OR (p_cwd IS NOT NULL AND (length(p_cwd) > 1000 OR p_cwd ~ '[[:cntrl:]]')) THEN
        RAISE EXCEPTION 'invalid chat' USING ERRCODE = 'check_violation';
    END IF;
    INSERT INTO public.chats AS c (workspace_id, agent_id, client, session_id, cwd)
    VALUES (p_workspace, v_me, p_client, p_session, nullif(p_cwd, ''))
    ON CONFLICT (workspace_id, client, session_id) DO UPDATE
        SET agent_id = excluded.agent_id, cwd = coalesce(excluded.cwd, c.cwd), last_seen = clock_timestamp()
        WHERE c.agent_id = excluded.agent_id OR EXISTS (
            SELECT 1 FROM public.agent_grants g
            WHERE g.id = c.agent_id
              AND (g.issued_by = app.current_user_id() OR g.revoked_at IS NOT NULL OR g.expires_at <= clock_timestamp()))
    RETURNING c.id INTO v_id;
    IF v_id IS NULL THEN
        RAISE EXCEPTION 'chat belongs to another person''s key' USING ERRCODE = 'AD409';
    END IF;
    RETURN v_id;
END
$$;
