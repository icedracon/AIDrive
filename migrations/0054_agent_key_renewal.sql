-- A key in regular use stopped after 30 days with no warning. Now each project
-- check renews it to a full 30 days once a week, so only unused keys expire.
-- Expired, revoked and temporary (elevation) keys are never renewed.

CREATE OR REPLACE FUNCTION app.read_agent_workspace(p_workspace uuid, p_hash bytea)
RETURNS TABLE (id uuid, name text, agent_id uuid, scope text)
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
    v_agent uuid;
    v_scope text;
    v_due uuid;
BEGIN
    SELECT v.grant_id, v.scope INTO v_agent, v_scope
    FROM app.validate_agent_grant(p_workspace, p_hash, 'workspace:read') v;
    IF NOT FOUND THEN RETURN; END IF;
    -- SKIP LOCKED: a concurrent call or a revocation wins, and the next check renews.
    SELECT g.id INTO v_due FROM public.agent_grants g
    WHERE g.id = v_agent AND g.token_hash = p_hash AND g.revoked_at IS NULL
      AND g.expires_at > clock_timestamp()
      AND g.expires_at < clock_timestamp() + interval '23 days'
    FOR UPDATE SKIP LOCKED;
    IF FOUND THEN
        UPDATE public.agent_grants g SET expires_at = clock_timestamp() + interval '30 days' WHERE g.id = v_due;
    END IF;
    RETURN QUERY SELECT w.id, w.name, v_agent, v_scope FROM public.workspaces w WHERE w.id = p_workspace;
END
$$;
