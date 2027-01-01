-- 0054 renewed a key only when an assistant asked about its project. One that
-- only read and saved files, or only had its session captured, still stopped
-- after 30 days. Now every accepted request renews the key it came with, at
-- most once a day, so a key ends 30 days after its last use and not a week sooner.
-- Expired, revoked and temporary (elevation) keys are never renewed.

CREATE FUNCTION app.renew_agent_key(p_grant uuid, p_hash bytea) RETURNS void
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
    v_due uuid;
BEGIN
    -- SKIP LOCKED: a parallel request or a revocation wins, and a later request renews.
    -- NO KEY: records that name this key as their author are not held up.
    SELECT g.id INTO v_due FROM public.agent_grants g
    WHERE g.id = p_grant AND g.token_hash = p_hash AND g.revoked_at IS NULL
      AND g.expires_at > clock_timestamp()
      AND g.expires_at < clock_timestamp() + interval '29 days'
    FOR NO KEY UPDATE SKIP LOCKED;
    IF FOUND THEN
        UPDATE public.agent_grants g SET expires_at = clock_timestamp() + interval '30 days' WHERE g.id = v_due;
    END IF;
END
$$;
REVOKE ALL ON FUNCTION app.renew_agent_key(uuid, bytea) FROM PUBLIC;

CREATE OR REPLACE FUNCTION app.read_agent_workspace(p_workspace uuid, p_hash bytea)
RETURNS TABLE (id uuid, name text, agent_id uuid, scope text)
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
    v_agent uuid;
    v_scope text;
BEGIN
    SELECT v.grant_id, v.scope INTO v_agent, v_scope
    FROM app.validate_agent_grant(p_workspace, p_hash, 'workspace:read') v;
    IF NOT FOUND THEN RETURN; END IF;
    PERFORM app.renew_agent_key(v_agent, p_hash);
    RETURN QUERY SELECT w.id, w.name, v_agent, v_scope FROM public.workspaces w WHERE w.id = p_workspace;
END
$$;

CREATE OR REPLACE FUNCTION app.begin_agent_request(p_workspace uuid, p_hash bytea, p_scope text)
RETURNS uuid LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
    v_grant uuid;
    v_issuer uuid;
BEGIN
    SELECT v.grant_id, v.issuer INTO v_grant, v_issuer FROM app.validate_agent_grant(p_workspace, p_hash, p_scope) v;
    IF v_grant IS NULL THEN RETURN NULL; END IF;
    PERFORM app.renew_agent_key(v_grant, p_hash);
    PERFORM set_config('app.user_id', v_issuer::text, true),
            set_config('app.workspace_id', p_workspace::text, true),
            set_config('app.agent_id', v_grant::text, true);
    RETURN v_grant;
END
$$;
