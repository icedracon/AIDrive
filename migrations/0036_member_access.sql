-- Three access hooks on the existing memberships table: the owner of a space
-- adds, changes and removes members; the installation's owner creates an
-- account for one email; a member approves a pairing into a space they belong
-- to, up to what their own role allows. Assistants can do none of these.

-- The highest assistant scope (app.scope_rank) a member's key may have.
CREATE FUNCTION app.role_scope_cap(p_role text) RETURNS int
LANGUAGE sql IMMUTABLE SET search_path = pg_catalog, pg_temp
AS $$ SELECT CASE p_role WHEN 'owner' THEN 5 WHEN 'editor' THEN 3 WHEN 'viewer' THEN 2 END $$;
REVOKE ALL ON FUNCTION app.role_scope_cap(text) FROM PUBLIC;

-- Checked on every assistant request. The issuer's current role must still
-- allow the key's scope, so a key never exceeds the person who issued it.
CREATE OR REPLACE FUNCTION app.validate_agent_grant(p_workspace uuid, p_hash bytea, p_scope text)
RETURNS TABLE (grant_id uuid, issuer uuid, scope text)
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
    v_issuer uuid;
    v_role text;
    v_grant uuid;
    v_scope text;
    v_expiry timestamptz;
BEGIN
    SELECT g.issued_by INTO v_issuer FROM public.agent_grants g
    WHERE g.workspace_id = p_workspace AND g.token_hash = p_hash;
    IF NOT FOUND THEN RETURN; END IF;
    SELECT m.role INTO v_role FROM public.memberships m
    WHERE m.workspace_id = p_workspace AND m.user_id = v_issuer
    FOR SHARE;
    IF NOT FOUND THEN RETURN; END IF;
    SELECT g.id, g.scope, g.expires_at INTO v_grant, v_scope, v_expiry FROM public.agent_grants g
    WHERE g.workspace_id = p_workspace AND g.token_hash = p_hash
      AND g.revoked_at IS NULL AND g.expires_at > clock_timestamp()
    FOR SHARE;
    IF NOT FOUND OR v_expiry <= clock_timestamp() THEN RETURN; END IF;
    IF app.scope_rank(v_scope) > app.role_scope_cap(v_role) THEN RETURN; END IF;
    IF app.scope_rank(v_scope) < app.scope_rank(p_scope) THEN
        RAISE EXCEPTION 'insufficient agent scope' USING ERRCODE = 'AD403';
    END IF;
    RETURN QUERY SELECT v_grant, v_issuer, v_scope;
END
$$;

-- Leaving a space or losing rank in it ends every key that person issued
-- there, for good: a later return or promotion does not revive them.
CREATE OR REPLACE FUNCTION app.revoke_departed_owner_grants() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
    IF TG_OP = 'DELETE' OR NEW.user_id <> OLD.user_id OR NEW.workspace_id <> OLD.workspace_id
       OR app.role_scope_cap(NEW.role) < app.role_scope_cap(OLD.role) THEN
        UPDATE public.agent_grants SET revoked_at = coalesce(revoked_at, clock_timestamp())
        WHERE workspace_id = OLD.workspace_id AND issued_by = OLD.user_id AND revoked_at IS NULL;
    END IF;
    RETURN NULL;
END
$$;

CREATE OR REPLACE FUNCTION app.list_agent_grants(p_workspace uuid)
RETURNS TABLE (id uuid, name text, scope text, created_at timestamptz, expires_at timestamptz, status text)
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
    PERFORM app.lock_grant_owner(p_workspace);
    RETURN QUERY SELECT g.id, g.name, g.scope, g.created_at, g.expires_at,
        CASE WHEN g.revoked_at IS NOT NULL THEN 'revoked'
             WHEN g.expires_at <= clock_timestamp() THEN 'expired'
             WHEN NOT EXISTS (SELECT 1 FROM public.memberships m
                 WHERE m.workspace_id = g.workspace_id AND m.user_id = g.issued_by
                   AND app.scope_rank(g.scope) <= app.role_scope_cap(m.role))
                 THEN 'issuer_unavailable'
             ELSE 'active' END
    FROM public.agent_grants g WHERE g.workspace_id = p_workspace
    ORDER BY g.created_at, g.id;
END
$$;

-- A pairing approved by any member of the space. The key belongs to the
-- member who approved it. Issuing a key directly stays owner-only
-- (app.issue_agent_grant).
CREATE FUNCTION app.issue_member_grant(p_workspace uuid, p_id uuid, p_name text, p_hash bytea, p_scope text)
RETURNS void LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, pg_temp
AS $$
DECLARE v_role text;
BEGIN
    PERFORM app.require_human_member(p_workspace);
    SELECT m.role INTO v_role FROM public.memberships m
    WHERE m.workspace_id = p_workspace AND m.user_id = app.current_user_id();
    IF app.scope_rank(p_scope) > app.role_scope_cap(v_role) THEN
        RAISE EXCEPTION 'scope above the member role' USING ERRCODE = 'AD403';
    END IF;
    INSERT INTO public.agent_grants (id, workspace_id, issued_by, name, token_hash, scope)
    VALUES (p_id, p_workspace, app.current_user_id(), btrim(p_name), p_hash, p_scope);
END
$$;
REVOKE ALL ON FUNCTION app.issue_member_grant(uuid, uuid, text, bytea, text) FROM PUBLIC;

CREATE OR REPLACE FUNCTION app.decide_pairing(p_code text, p_workspace uuid, p_scope text, p_decision text) RETURNS text
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
    v_row public.agent_pairings%ROWTYPE;
    v_grant uuid := gen_random_uuid();
BEGIN
    IF nullif(current_setting('app.agent_id', true), '') IS NOT NULL THEN
        RAISE EXCEPTION 'agents cannot approve pairings' USING ERRCODE = 'insufficient_privilege';
    END IF;
    IF p_decision NOT IN ('approved', 'denied') THEN
        RAISE EXCEPTION 'invalid decision' USING ERRCODE = 'check_violation';
    END IF;
    v_row := app.find_pairing(p_code);
    IF v_row.id IS NULL THEN RETURN 'not_found'; END IF;
    PERFORM 1 FROM public.agent_pairings WHERE id = v_row.id FOR UPDATE;
    SELECT * INTO v_row FROM public.agent_pairings WHERE id = v_row.id;
    IF v_row.status <> 'pending' THEN RAISE EXCEPTION 'already decided' USING ERRCODE = 'AD409'; END IF;
    IF p_decision = 'denied' THEN
        UPDATE public.agent_pairings SET status = 'denied', decided_by = app.current_user_id() WHERE id = v_row.id;
        RETURN 'denied';
    END IF;
    PERFORM app.issue_member_grant(p_workspace, v_grant, v_row.client_name, v_row.token_hash, p_scope);
    UPDATE public.agent_pairings
    SET status = 'approved', workspace_id = p_workspace, grant_id = v_grant, decided_by = app.current_user_id()
    WHERE id = v_row.id;
    RETURN v_grant::text;
END
$$;

-- The space row is locked first, so two owners changing members at the same
-- time run one after the other and the second is checked again. NO KEY UPDATE
-- does not block inserts that reference the space.
CREATE FUNCTION app.lock_member_owner(p_workspace uuid) RETURNS void
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
    IF nullif(current_setting('app.agent_id', true), '') IS NOT NULL THEN
        RAISE EXCEPTION 'assistants cannot change members' USING ERRCODE = 'insufficient_privilege';
    END IF;
    -- Outsiders learn nothing, not even that the space exists.
    IF NOT app.has_role(p_workspace, 'viewer') THEN
        RAISE EXCEPTION 'not found' USING ERRCODE = 'no_data_found';
    END IF;
    PERFORM 1 FROM public.workspaces w WHERE w.id = p_workspace FOR NO KEY UPDATE;
    PERFORM 1 FROM public.memberships m
    WHERE m.workspace_id = p_workspace AND m.user_id = app.current_user_id() AND m.role = 'owner'
    FOR SHARE;
    IF NOT FOUND THEN RAISE EXCEPTION 'owner required' USING ERRCODE = 'insufficient_privilege'; END IF;
END
$$;
REVOKE ALL ON FUNCTION app.lock_member_owner(uuid) FROM PUBLIC;

CREATE FUNCTION app.add_member(p_workspace uuid, p_email text, p_role text)
RETURNS TABLE (user_id uuid, email text, role text)
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, pg_temp
AS $$
#variable_conflict use_column
DECLARE
    v_user uuid;
    v_email text;
BEGIN
    PERFORM app.lock_member_owner(p_workspace);
    SELECT u.id, u.email INTO v_user, v_email FROM public.users u WHERE lower(btrim(u.email)) = lower(btrim(p_email));
    IF NOT FOUND THEN RAISE EXCEPTION 'no such account' USING ERRCODE = 'AD404'; END IF;
    INSERT INTO public.memberships (workspace_id, user_id, role) VALUES (p_workspace, v_user, p_role);
    RETURN QUERY SELECT v_user, v_email, p_role;
END
$$;
REVOKE ALL ON FUNCTION app.add_member(uuid, text, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION app.add_member(uuid, text, text) TO aidrive_app;

-- memberships_protect_last_owner refuses the last owner's demotion or removal.
CREATE FUNCTION app.set_member_role(p_workspace uuid, p_user uuid, p_role text)
RETURNS TABLE (user_id uuid, email text, role text)
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, pg_temp
AS $$
#variable_conflict use_column
BEGIN
    PERFORM app.lock_member_owner(p_workspace);
    UPDATE public.memberships m SET role = p_role WHERE m.workspace_id = p_workspace AND m.user_id = p_user;
    IF NOT FOUND THEN RAISE EXCEPTION 'not found' USING ERRCODE = 'no_data_found'; END IF;
    RETURN QUERY SELECT u.id, u.email, p_role FROM public.users u WHERE u.id = p_user;
END
$$;
REVOKE ALL ON FUNCTION app.set_member_role(uuid, uuid, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION app.set_member_role(uuid, uuid, text) TO aidrive_app;

CREATE FUNCTION app.remove_member(p_workspace uuid, p_user uuid) RETURNS void
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
    PERFORM app.lock_member_owner(p_workspace);
    DELETE FROM public.memberships m WHERE m.workspace_id = p_workspace AND m.user_id = p_user;
    IF NOT FOUND THEN RAISE EXCEPTION 'not found' USING ERRCODE = 'no_data_found'; END IF;
END
$$;
REVOKE ALL ON FUNCTION app.remove_member(uuid, uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION app.remove_member(uuid, uuid) TO aidrive_app;

-- The installation's owner is its first account. Owning a space is not
-- enough: every account can create a space, so that would let anyone with an
-- account create more accounts while sign-up is off.
CREATE FUNCTION app.create_account(p_email text, p_password_hash text) RETURNS uuid
LANGUAGE plpgsql VOLATILE SECURITY DEFINER
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
    IF nullif(current_setting('app.agent_id', true), '') IS NOT NULL OR app.current_user_id() IS DISTINCT FROM
       (SELECT u.id FROM public.users u ORDER BY u.created_at, u.id LIMIT 1) OR app.current_user_id() IS NULL THEN
        RAISE EXCEPTION 'installation owner required' USING ERRCODE = 'insufficient_privilege';
    END IF;
    RETURN app.register_user(p_email, p_password_hash);
END
$$;
REVOKE ALL ON FUNCTION app.create_account(text, text) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION app.create_account(text, text) TO aidrive_app;
