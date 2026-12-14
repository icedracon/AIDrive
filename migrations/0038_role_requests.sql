-- Role requests: an assistant asks for medium (review:accept) or grand for
-- one chat; only the owner decides, never an assistant key. An approval
-- does not change the key: the requesting chat's MCP process claims a
-- separate, time-boxed child token with a secret only it holds, so other
-- chats of the same key keep the key's own role. A child token ends at its
-- expiry, when the owner revokes it, or with its parent key, and it cannot
-- ask for another. Chats of one key run as the same person on the same
-- computer: this prevents accidental and cross-session use of a raised role,
-- not a hostile program of that person.

CREATE TABLE role_requests (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    agent_id uuid NOT NULL REFERENCES agent_grants(id) ON DELETE CASCADE,
    chat_id uuid NOT NULL,
    scope text NOT NULL CHECK (scope IN ('review:accept', 'grand')),
    reason text NOT NULL CHECK (length(btrim(reason)) BETWEEN 1 AND 500),
    chat_label text CHECK (chat_label IS NULL OR length(chat_label) <= 300),
    requested_minutes integer CHECK (requested_minutes IS NULL OR requested_minutes IN (60, 480, 1440)),
    claim_hash bytea NOT NULL CHECK (length(claim_hash) = 32),
    status text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'approved', 'denied', 'expired', 'claimed')),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz NOT NULL DEFAULT clock_timestamp() + interval '24 hours',
    decided_by uuid REFERENCES users(id),
    decided_at timestamptz,
    granted_minutes integer CHECK (granted_minutes IS NULL OR granted_minutes IN (60, 480, 1440)),
    until_revoked boolean NOT NULL DEFAULT false,
    UNIQUE (workspace_id, id),
    FOREIGN KEY (workspace_id, chat_id) REFERENCES chats(workspace_id, id) ON DELETE CASCADE
);
CREATE UNIQUE INDEX role_requests_one_pending_idx ON role_requests (chat_id) WHERE status = 'pending';
CREATE INDEX role_requests_open_idx ON role_requests (workspace_id, status, created_at DESC);

CREATE TABLE agent_elevations (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    parent_agent_id uuid NOT NULL REFERENCES agent_grants(id) ON DELETE CASCADE,
    chat_id uuid NOT NULL,
    request_id uuid NOT NULL UNIQUE REFERENCES role_requests(id) ON DELETE CASCADE,
    scope text NOT NULL CHECK (scope IN ('review:accept', 'grand')),
    token_hash bytea NOT NULL UNIQUE CHECK (length(token_hash) = 32),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz,
    revoked_at timestamptz,
    revoked_by uuid REFERENCES users(id)
);
CREATE INDEX agent_elevations_parent_idx ON agent_elevations (parent_agent_id) WHERE revoked_at IS NULL;

ALTER TABLE role_requests ENABLE ROW LEVEL SECURITY;
ALTER TABLE agent_elevations ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON role_requests, agent_elevations FROM PUBLIC, aidrive_app;

CREATE FUNCTION app.role_word(p_scope text) RETURNS text
LANGUAGE sql IMMUTABLE SET search_path = pg_catalog, pg_temp
AS $$ SELECT CASE p_scope WHEN 'review:accept' THEN 'medium' WHEN 'grand' THEN 'grand' ELSE p_scope END $$;

-- A key's token, or a child token of one chat: the request then acts as the
-- parent key with the child's role, and app.elevation_id names the child.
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
    v_elevation uuid;
    v_elevated text;
BEGIN
    PERFORM set_config('app.elevation_id', '', true);
    SELECT g.issued_by INTO v_issuer FROM public.agent_grants g
    WHERE g.workspace_id = p_workspace AND g.token_hash = p_hash;
    IF NOT FOUND THEN
        SELECT e.id, e.scope, e.parent_agent_id INTO v_elevation, v_elevated, v_grant
        FROM public.agent_elevations e
        WHERE e.workspace_id = p_workspace AND e.token_hash = p_hash AND e.revoked_at IS NULL
          AND (e.expires_at IS NULL OR e.expires_at > clock_timestamp());
        IF NOT FOUND THEN RETURN; END IF;
        SELECT g.issued_by INTO v_issuer FROM public.agent_grants g WHERE g.id = v_grant;
    END IF;
    SELECT m.role INTO v_role FROM public.memberships m
    WHERE m.workspace_id = p_workspace AND m.user_id = v_issuer
    FOR SHARE;
    IF NOT FOUND THEN RETURN; END IF;
    SELECT g.id, g.scope, g.expires_at INTO v_grant, v_scope, v_expiry FROM public.agent_grants g
    WHERE g.workspace_id = p_workspace
      AND CASE WHEN v_elevation IS NULL THEN g.token_hash = p_hash ELSE g.id = v_grant END
      AND g.revoked_at IS NULL AND g.expires_at > clock_timestamp()
    FOR SHARE;
    IF NOT FOUND OR v_expiry <= clock_timestamp() THEN RETURN; END IF;
    IF app.scope_rank(v_scope) > app.role_scope_cap(v_role) THEN RETURN; END IF;
    IF v_elevation IS NOT NULL THEN
        IF app.scope_rank(v_elevated) > app.scope_rank(v_scope) THEN
            v_scope := v_elevated;
        END IF;
        -- The issuer must still be able to grant it.
        IF app.scope_rank(v_scope) > app.role_scope_cap(v_role) THEN RETURN; END IF;
        PERFORM set_config('app.elevation_id', v_elevation::text, true);
    END IF;
    IF app.scope_rank(v_scope) < app.scope_rank(p_scope) THEN
        RAISE EXCEPTION 'insufficient agent scope' USING ERRCODE = 'AD403';
    END IF;
    RETURN QUERY SELECT v_grant, v_issuer, v_scope;
END
$$;

-- The role of the assistant this request acts for: its key's, raised by the
-- child token this request came with (and only that request).
CREATE OR REPLACE FUNCTION app.agent_rank(p_workspace uuid) RETURNS int
LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
    v_agent uuid := nullif(current_setting('app.agent_id', true), '')::uuid;
    v_elevation uuid := nullif(current_setting('app.elevation_id', true), '')::uuid;
    v_rank int;
    v_raised int;
BEGIN
    IF v_agent IS NULL THEN RETURN NULL; END IF;
    SELECT app.scope_rank(g.scope) INTO v_rank FROM public.agent_grants g
    WHERE g.id = v_agent AND g.workspace_id = p_workspace AND g.issued_by = app.current_user_id()
      AND g.revoked_at IS NULL AND g.expires_at > clock_timestamp();
    IF NOT FOUND THEN RAISE EXCEPTION 'agent context invalid' USING ERRCODE = 'insufficient_privilege'; END IF;
    IF v_elevation IS NOT NULL THEN
        SELECT app.scope_rank(e.scope) INTO v_raised FROM public.agent_elevations e
        WHERE e.id = v_elevation AND e.parent_agent_id = v_agent AND e.workspace_id = p_workspace
          AND e.revoked_at IS NULL AND (e.expires_at IS NULL OR e.expires_at > clock_timestamp());
        IF FOUND AND v_raised > v_rank THEN
            v_rank := v_raised;
        END IF;
    END IF;
    IF v_rank > 3 AND NOT EXISTS (
        SELECT 1 FROM public.memberships m
        WHERE m.workspace_id = p_workspace AND m.user_id = app.current_user_id() AND m.role = 'owner'
    ) THEN
        v_rank := 3;
    END IF;
    RETURN v_rank;
END
$$;

-- An assistant asks, for the chat it runs in. Errors carry their own codes:
-- AD411 already has that role, AD414 this chat has a pending request,
-- AD413 the key's issuer cannot grant it, AD423 a child token asking,
-- AD429 more than 10 requests an hour for one key (all its chats).
CREATE FUNCTION app.request_role(p_workspace uuid, p_chat uuid, p_scope text, p_reason text,
                                 p_minutes int, p_label text, p_claim_hash bytea)
RETURNS TABLE (request_id uuid, request_expires timestamptz)
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
    v_agent uuid := nullif(current_setting('app.agent_id', true), '')::uuid;
    v_id uuid;
    v_expires timestamptz;
BEGIN
    IF v_agent IS NULL THEN
        RAISE EXCEPTION 'assistant key required' USING ERRCODE = 'insufficient_privilege';
    END IF;
    IF nullif(current_setting('app.elevation_id', true), '') IS NOT NULL THEN
        RAISE EXCEPTION 'an elevated session cannot ask for more' USING ERRCODE = 'AD423';
    END IF;
    IF p_scope IS NULL OR p_scope NOT IN ('review:accept', 'grand')
       OR p_reason IS NULL OR length(btrim(p_reason)) NOT BETWEEN 1 AND 500
       OR p_claim_hash IS NULL OR length(p_claim_hash) <> 32
       OR (p_minutes IS NOT NULL AND p_minutes NOT IN (60, 480, 1440))
       OR (p_label IS NOT NULL AND (length(p_label) > 300 OR p_label ~ '[[:cntrl:]]')) THEN
        RAISE EXCEPTION 'invalid role request' USING ERRCODE = 'check_violation';
    END IF;
    IF NOT EXISTS (SELECT 1 FROM public.chats c
                   WHERE c.workspace_id = p_workspace AND c.id = p_chat AND c.agent_id = v_agent) THEN
        RAISE EXCEPTION 'not this key''s chat' USING ERRCODE = 'no_data_found';
    END IF;
    IF app.agent_rank(p_workspace) >= app.scope_rank(p_scope) THEN
        RAISE EXCEPTION 'already has that role' USING ERRCODE = 'AD411';
    END IF;
    IF NOT EXISTS (SELECT 1 FROM public.agent_grants g
                   JOIN public.memberships m ON m.workspace_id = g.workspace_id AND m.user_id = g.issued_by
                   WHERE g.id = v_agent AND m.role = 'owner') THEN
        RAISE EXCEPTION 'only an owner''s key can be raised' USING ERRCODE = 'AD413';
    END IF;
    UPDATE public.role_requests r SET status = 'expired'
    WHERE r.chat_id = p_chat AND r.status = 'pending' AND r.expires_at <= clock_timestamp();
    IF EXISTS (SELECT 1 FROM public.role_requests r WHERE r.chat_id = p_chat AND r.status = 'pending') THEN
        RAISE EXCEPTION 'this chat already has a pending request' USING ERRCODE = 'AD414';
    END IF;
    IF (SELECT count(*) FROM public.role_requests r
        WHERE r.agent_id = v_agent AND r.created_at > clock_timestamp() - interval '1 hour') >= 10 THEN
        RAISE EXCEPTION 'too many role requests' USING ERRCODE = 'AD429';
    END IF;
    INSERT INTO public.role_requests (workspace_id, agent_id, chat_id, scope, reason, chat_label,
                                      requested_minutes, claim_hash)
    VALUES (p_workspace, v_agent, p_chat, p_scope, btrim(p_reason), nullif(btrim(p_label), ''), p_minutes, p_claim_hash)
    RETURNING role_requests.id, role_requests.expires_at INTO v_id, v_expires;
    RETURN QUERY SELECT v_id, v_expires;
END
$$;

-- The asking key reads where its own request stands.
CREATE FUNCTION app.role_request_status(p_workspace uuid, p_request uuid)
RETURNS TABLE (status text, scope text, granted_minutes int, until_revoked boolean, decided_at timestamptz)
LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
    v_agent uuid := nullif(current_setting('app.agent_id', true), '')::uuid;
BEGIN
    RETURN QUERY
    SELECT CASE WHEN r.status = 'pending' AND r.expires_at <= clock_timestamp() THEN 'expired' ELSE r.status END,
           r.scope, r.granted_minutes, r.until_revoked, r.decided_at
    FROM public.role_requests r
    WHERE r.workspace_id = p_workspace AND r.id = p_request AND r.agent_id = v_agent;
END
$$;

-- Owner only, and never through an assistant key. The chat that asked hears
-- the outcome in its inbox.
CREATE FUNCTION app.decide_role_request(p_workspace uuid, p_request uuid, p_approve boolean, p_minutes int)
RETURNS text
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
    v public.role_requests%ROWTYPE;
    v_for text;
BEGIN
    IF nullif(current_setting('app.agent_id', true), '') IS NOT NULL
       OR NOT EXISTS (SELECT 1 FROM public.memberships m
                      WHERE m.workspace_id = p_workspace AND m.user_id = app.current_user_id() AND m.role = 'owner') THEN
        RAISE EXCEPTION 'owner required' USING ERRCODE = 'insufficient_privilege';
    END IF;
    IF p_approve AND p_minutes IS NOT NULL AND p_minutes NOT IN (60, 480, 1440) THEN
        RAISE EXCEPTION 'invalid duration' USING ERRCODE = 'check_violation';
    END IF;
    SELECT * INTO v FROM public.role_requests r WHERE r.workspace_id = p_workspace AND r.id = p_request FOR UPDATE;
    IF NOT FOUND THEN RETURN 'not_found'; END IF;
    IF v.status <> 'pending' THEN RETURN v.status; END IF;
    IF v.expires_at <= clock_timestamp() THEN
        UPDATE public.role_requests SET status = 'expired' WHERE id = v.id;
        RETURN 'expired';
    END IF;
    UPDATE public.role_requests SET
        status = CASE WHEN p_approve THEN 'approved' ELSE 'denied' END,
        decided_by = app.current_user_id(),
        decided_at = clock_timestamp(),
        granted_minutes = CASE WHEN p_approve THEN p_minutes END,
        until_revoked = p_approve AND p_minutes IS NULL
    WHERE id = v.id;
    v_for := CASE WHEN p_minutes IS NULL THEN 'until the owner revokes it'
                  WHEN p_minutes = 60 THEN 'for 1 hour' ELSE format('for %s hours', p_minutes / 60) END;
    INSERT INTO public.messages (workspace_id, thread_id, actor_id, recipient, recipient_agent, subject, body,
                                 request_id, to_chat)
    VALUES (p_workspace, gen_random_uuid(), app.current_user_id(), 'agent', v.agent_id, 'Role request',
            CASE WHEN p_approve
                 THEN format('Your request for %s was approved %s. This session gets it on its next AIDrive call; other sessions keep their own role.',
                             app.role_word(v.scope), v_for)
                 ELSE format('Your request for %s was denied. Your role is unchanged.', app.role_word(v.scope)) END,
            gen_random_uuid(), v.chat_id);
    RETURN CASE WHEN p_approve THEN 'approved' ELSE 'denied' END;
END
$$;

-- The asking chat's process, with the secret only it holds, turns an
-- approval into its child token once. Time counts from the approval.
CREATE FUNCTION app.claim_role_elevation(p_workspace uuid, p_request uuid, p_claim_hash bytea, p_token_hash bytea)
RETURNS TABLE (elevation_id uuid, elevation_scope text, elevation_expires timestamptz)
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
    v_agent uuid := nullif(current_setting('app.agent_id', true), '')::uuid;
    v public.role_requests%ROWTYPE;
    v_id uuid;
    v_expires timestamptz;
BEGIN
    IF v_agent IS NULL THEN
        RAISE EXCEPTION 'assistant key required' USING ERRCODE = 'insufficient_privilege';
    END IF;
    IF nullif(current_setting('app.elevation_id', true), '') IS NOT NULL THEN
        RAISE EXCEPTION 'an elevated session cannot claim more' USING ERRCODE = 'AD423';
    END IF;
    IF p_token_hash IS NULL OR length(p_token_hash) <> 32 THEN
        RAISE EXCEPTION 'invalid token' USING ERRCODE = 'check_violation';
    END IF;
    SELECT * INTO v FROM public.role_requests r
    WHERE r.workspace_id = p_workspace AND r.id = p_request AND r.agent_id = v_agent FOR UPDATE;
    IF NOT FOUND OR v.claim_hash IS DISTINCT FROM p_claim_hash THEN
        RAISE EXCEPTION 'not found' USING ERRCODE = 'no_data_found';
    END IF;
    IF v.status <> 'approved' THEN
        RAISE EXCEPTION 'not claimable' USING ERRCODE = 'AD412';
    END IF;
    v_expires := CASE WHEN v.until_revoked THEN NULL
                      ELSE v.decided_at + make_interval(mins => v.granted_minutes) END;
    IF v_expires IS NOT NULL AND v_expires <= clock_timestamp() THEN
        UPDATE public.role_requests SET status = 'expired' WHERE id = v.id;
        RAISE EXCEPTION 'approval has ended' USING ERRCODE = 'AD412';
    END IF;
    INSERT INTO public.agent_elevations (workspace_id, parent_agent_id, chat_id, request_id, scope, token_hash, expires_at)
    VALUES (p_workspace, v_agent, v.chat_id, v.id, v.scope, p_token_hash, v_expires)
    RETURNING agent_elevations.id INTO v_id;
    UPDATE public.role_requests SET status = 'claimed' WHERE id = v.id;
    RETURN QUERY SELECT v_id, v.scope, v_expires;
END
$$;

-- Owner only: end a session's raised role now.
CREATE FUNCTION app.revoke_elevation(p_workspace uuid, p_elevation uuid) RETURNS boolean
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
    IF nullif(current_setting('app.agent_id', true), '') IS NOT NULL
       OR NOT EXISTS (SELECT 1 FROM public.memberships m
                      WHERE m.workspace_id = p_workspace AND m.user_id = app.current_user_id() AND m.role = 'owner') THEN
        RAISE EXCEPTION 'owner required' USING ERRCODE = 'insufficient_privilege';
    END IF;
    UPDATE public.agent_elevations SET revoked_at = clock_timestamp(), revoked_by = app.current_user_id()
    WHERE workspace_id = p_workspace AND id = p_elevation AND revoked_at IS NULL;
    RETURN FOUND;
END
$$;

-- What waits for the owner, in every space they own (or one), and the
-- raised sessions still running there.
CREATE FUNCTION app.owner_role_requests(p_workspace uuid)
RETURNS TABLE (id uuid, workspace_id uuid, workspace_name text, agent_name text, client text, chat_id uuid,
               chat_label text, chat_cwd text, scope text, reason text, requested_minutes int,
               created_at timestamptz, expires_at timestamptz)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
AS $$
    SELECT r.id, r.workspace_id, w.name, g.name, c.client, r.chat_id, r.chat_label, c.cwd, r.scope, r.reason,
           r.requested_minutes, r.created_at, r.expires_at
    FROM public.role_requests r
    JOIN public.workspaces w ON w.id = r.workspace_id
    JOIN public.agent_grants g ON g.id = r.agent_id
    JOIN public.chats c ON c.workspace_id = r.workspace_id AND c.id = r.chat_id
    WHERE r.status = 'pending' AND r.expires_at > clock_timestamp()
      AND (p_workspace IS NULL OR r.workspace_id = p_workspace)
      AND nullif(current_setting('app.agent_id', true), '') IS NULL
      AND EXISTS (SELECT 1 FROM public.memberships m
                  WHERE m.workspace_id = r.workspace_id AND m.user_id = app.current_user_id() AND m.role = 'owner')
    ORDER BY r.created_at
$$;

CREATE FUNCTION app.workspace_elevations(p_workspace uuid)
RETURNS TABLE (id uuid, agent_name text, chat_id uuid, chat_label text, scope text,
               created_at timestamptz, expires_at timestamptz)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
AS $$
    SELECT e.id, g.name, e.chat_id, r.chat_label, e.scope, e.created_at, e.expires_at
    FROM public.agent_elevations e
    JOIN public.agent_grants g ON g.id = e.parent_agent_id
    JOIN public.role_requests r ON r.id = e.request_id
    WHERE e.workspace_id = p_workspace AND e.revoked_at IS NULL
      AND (e.expires_at IS NULL OR e.expires_at > clock_timestamp())
      AND g.revoked_at IS NULL
      AND nullif(current_setting('app.agent_id', true), '') IS NULL
      AND EXISTS (SELECT 1 FROM public.memberships m
                  WHERE m.workspace_id = p_workspace AND m.user_id = app.current_user_id() AND m.role = 'owner')
    ORDER BY e.created_at
$$;

REVOKE ALL ON FUNCTION app.role_word(text), app.request_role(uuid, uuid, text, text, int, text, bytea),
    app.role_request_status(uuid, uuid), app.decide_role_request(uuid, uuid, boolean, int),
    app.claim_role_elevation(uuid, uuid, bytea, bytea), app.revoke_elevation(uuid, uuid),
    app.owner_role_requests(uuid), app.workspace_elevations(uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION app.request_role(uuid, uuid, text, text, int, text, bytea),
    app.role_request_status(uuid, uuid), app.decide_role_request(uuid, uuid, boolean, int),
    app.claim_role_elevation(uuid, uuid, bytea, bytea), app.revoke_elevation(uuid, uuid),
    app.owner_role_requests(uuid), app.workspace_elevations(uuid) TO aidrive_app;

-- The activity timeline: asked, decided, ended or revoked, naming the chat.
CREATE OR REPLACE FUNCTION app.workspace_activity(p_workspace uuid, p_before timestamptz, p_limit int)
RETURNS TABLE (
    at timestamptz,
    kind text,
    actor_email text,
    agent_id uuid,
    agent_name text,
    subject text,
    file_id uuid,
    version_id uuid,
    revision bigint,
    handoff_id uuid
)
LANGUAGE plpgsql STABLE SECURITY DEFINER
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
    IF NOT app.has_role(p_workspace, 'viewer') THEN
        RAISE EXCEPTION 'not found' USING ERRCODE = 'no_data_found';
    END IF;
    RETURN QUERY
    SELECT e.at, e.kind, u.email, e.agent_id, g.name, e.subject, e.file_id, e.version_id, e.revision, e.handoff_id
    FROM (
        SELECT a.created_at AS at, 'file.' || a.operation AS kind, a.actor_id AS actor, a.agent_id,
               f.name AS subject, a.file_id, a.version_id, v.revision, NULL::uuid AS handoff_id
        FROM public.file_actions a
        JOIN public.file_versions v ON v.id = a.version_id
        JOIN public.files f ON f.workspace_id = a.workspace_id AND f.id = a.file_id
        WHERE a.workspace_id = p_workspace
        UNION ALL
        SELECT h.created_at, 'handoff.proposed', h.actor_id, h.agent_id,
               left(h.summary, 200), NULL, NULL, NULL, h.id
        FROM public.handoffs h WHERE h.workspace_id = p_workspace
        UNION ALL
        SELECT h.decided_at,
               CASE WHEN h.auto_accepted THEN 'handoff.auto_accepted'
                    WHEN h.status = 'rejected' THEN 'handoff.rejected' ELSE 'handoff.approved' END,
               h.decided_by, CASE WHEN h.auto_accepted THEN h.agent_id ELSE h.decided_agent END, left(h.summary, 200), NULL, NULL, NULL, h.id
        FROM public.handoffs h WHERE h.workspace_id = p_workspace AND h.decided_at IS NOT NULL
        UNION ALL
        SELECT h.confirmed_at, 'handoff.kept', h.confirmed_by, h.acted_agent, left(h.summary, 200), NULL, NULL, NULL, h.id
        FROM public.handoffs h WHERE h.workspace_id = p_workspace AND h.confirmed_at IS NOT NULL
        UNION ALL
        SELECT h.undone_at, 'handoff.undone', h.undone_by, h.acted_agent, left(h.summary, 200), NULL, NULL, NULL, h.id
        FROM public.handoffs h WHERE h.workspace_id = p_workspace AND h.undone_at IS NOT NULL
        UNION ALL
        SELECT k.created_at, 'knowledge.proposed', k.actor_id, k.agent_id, left(k.statement, 200), NULL, NULL, NULL, NULL
        FROM public.knowledge_items k
        WHERE k.workspace_id = p_workspace AND NOT app.is_derived_item(k.decision_note)
          AND NOT EXISTS (SELECT 1 FROM public.knowledge_items o WHERE o.workspace_id = k.workspace_id AND o.superseded_by = k.id
                          AND o.decision_note = 'Approved with edits as ' || k.id::text)
          AND app.can_see(k.workspace_id, k.visibility, k.actor_id)
        UNION ALL
        SELECT k.decided_at,
               CASE WHEN k.auto_accepted THEN 'knowledge.auto_accepted'
                    WHEN k.status = 'rejected' THEN 'knowledge.rejected' ELSE 'knowledge.approved' END,
               k.decided_by, CASE WHEN k.auto_accepted THEN k.agent_id ELSE k.decided_agent END, left(k.statement, 200), NULL, NULL, NULL, NULL
        FROM public.knowledge_items k
        WHERE k.workspace_id = p_workspace AND (k.valid_from IS NOT NULL OR k.status = 'rejected')
          AND NOT app.is_derived_item(k.decision_note) AND app.can_see(k.workspace_id, k.visibility, k.actor_id)
        UNION ALL
        SELECT k.confirmed_at, 'knowledge.kept', k.confirmed_by, k.acted_agent, left(k.statement, 200), NULL, NULL, NULL, NULL
        FROM public.knowledge_items k
        WHERE k.workspace_id = p_workspace AND k.confirmed_at IS NOT NULL AND NOT app.is_derived_item(k.decision_note)
          AND app.can_see(k.workspace_id, k.visibility, k.actor_id)
        UNION ALL
        SELECT k.invalid_at,
               CASE WHEN k.auto_accepted AND k.confirmed_at IS NULL THEN 'knowledge.undone' ELSE 'knowledge.retired' END,
               k.invalidated_by, k.acted_agent, left(k.statement, 200), NULL, NULL, NULL, NULL
        FROM public.knowledge_items k
        WHERE k.workspace_id = p_workspace AND k.status = 'retired'
          AND k.invalidation_note IS DISTINCT FROM 'Handoff undone by owner'
          AND app.can_see(k.workspace_id, k.visibility, k.actor_id)
        UNION ALL
        SELECT g.created_at, 'agent.issued', g.issued_by, g.id, g.scope, NULL, NULL, NULL, NULL
        FROM public.agent_grants g WHERE g.workspace_id = p_workspace
        UNION ALL
        SELECT g.revoked_at, 'agent.revoked', NULL, g.id, g.scope, NULL, NULL, NULL, NULL
        FROM public.agent_grants g WHERE g.workspace_id = p_workspace AND g.revoked_at IS NOT NULL
        UNION ALL
        SELECT m.created_at, 'message.sent', m.actor_id, m.agent_id, left(coalesce(m.subject, m.body), 200),
               NULL, NULL, NULL, NULL
        FROM public.messages m WHERE m.workspace_id = p_workspace
        UNION ALL
        SELECT a.created_at, 'artifact.registered', a.actor_id, a.agent_id, left(a.path, 200), NULL, NULL, NULL, NULL
        FROM public.artifacts a WHERE a.workspace_id = p_workspace
        UNION ALL
        SELECT a.closed_at, 'artifact.' || a.status, a.closed_by, a.closed_agent, left(a.path, 200), NULL, NULL, NULL, NULL
        FROM public.artifacts a WHERE a.workspace_id = p_workspace AND a.closed_at IS NOT NULL
        UNION ALL
        SELECT r.created_at, 'role.requested', NULL, r.agent_id,
               left(app.role_word(r.scope) || ' for ' || coalesce(r.chat_label, 'a chat') || ': ' || r.reason, 200),
               NULL, NULL, NULL, NULL
        FROM public.role_requests r WHERE r.workspace_id = p_workspace
        UNION ALL
        SELECT r.decided_at, CASE WHEN r.status = 'denied' THEN 'role.denied' ELSE 'role.approved' END, r.decided_by, r.agent_id,
               left(app.role_word(r.scope) || ' for ' || coalesce(r.chat_label, 'a chat') || ', '
                    || CASE WHEN r.status = 'denied' THEN 'denied'
                            WHEN r.until_revoked THEN 'until revoked'
                            ELSE (r.granted_minutes / 60)::text || ' h' END, 200),
               NULL, NULL, NULL, NULL
        FROM public.role_requests r WHERE r.workspace_id = p_workspace AND r.decided_at IS NOT NULL
        UNION ALL
        SELECT r.expires_at, 'role.request_expired', NULL, r.agent_id,
               left(app.role_word(r.scope) || ' for ' || coalesce(r.chat_label, 'a chat'), 200), NULL, NULL, NULL, NULL
        FROM public.role_requests r
        WHERE r.workspace_id = p_workspace AND r.decided_at IS NULL AND r.expires_at <= clock_timestamp()
        UNION ALL
        SELECT e.expires_at, 'role.ended', NULL, e.parent_agent_id,
               left(app.role_word(e.scope) || ' for ' || coalesce(r.chat_label, 'a chat'), 200), NULL, NULL, NULL, NULL
        FROM public.agent_elevations e JOIN public.role_requests r ON r.id = e.request_id
        WHERE e.workspace_id = p_workspace AND e.revoked_at IS NULL AND e.expires_at <= clock_timestamp()
        UNION ALL
        SELECT e.revoked_at, 'role.revoked', e.revoked_by, e.parent_agent_id,
               left(app.role_word(e.scope) || ' for ' || coalesce(r.chat_label, 'a chat'), 200), NULL, NULL, NULL, NULL
        FROM public.agent_elevations e JOIN public.role_requests r ON r.id = e.request_id
        WHERE e.workspace_id = p_workspace AND e.revoked_at IS NOT NULL
    ) e
    LEFT JOIN public.users u ON u.id = e.actor
    LEFT JOIN public.agent_grants g ON g.id = e.agent_id
    WHERE p_before IS NULL OR e.at < p_before
    ORDER BY e.at DESC, e.kind
    LIMIT least(greatest(coalesce(p_limit, 50), 1), 100);
END
$$;
