-- Re-filing a captured session into another space the same person owns, for
-- sessions captured into "Unsorted" because their folder was not bound to a
-- space yet. Owner of both spaces only, never an assistant. Events and pending
-- fragments are copied into the target (or merged into the target's copy of
-- the same session: event keys are idempotent), then the source is deleted.
-- A session that knowledge in its space cites as evidence is not moved: the
-- evidence would go with it.
CREATE FUNCTION app.move_session(p_workspace uuid, p_session uuid, p_target uuid) RETURNS uuid
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
    v public.sessions%ROWTYPE;
    v_target uuid;
BEGIN
    IF nullif(current_setting('app.agent_id', true), '') IS NOT NULL
       OR NOT app.has_role(p_workspace, 'owner')
       OR NOT EXISTS (SELECT 1 FROM public.memberships m
                      WHERE m.workspace_id = p_target AND m.user_id = app.current_user_id() AND m.role = 'owner') THEN
        RAISE EXCEPTION 'owner of both spaces required' USING ERRCODE = 'insufficient_privilege';
    END IF;
    SELECT * INTO v FROM public.sessions WHERE workspace_id = p_workspace AND id = p_session FOR UPDATE;
    IF NOT FOUND THEN
        RETURN NULL;
    END IF;
    IF p_target = p_workspace THEN
        RETURN p_session;
    END IF;
    IF EXISTS (SELECT 1 FROM public.knowledge_evidence k WHERE k.session_id = p_session) THEN
        RAISE EXCEPTION 'session is cited as evidence' USING ERRCODE = 'AD410';
    END IF;

    SELECT s.id INTO v_target FROM public.sessions s
    WHERE s.workspace_id = p_target AND s.client = v.client AND s.external_id = v.external_id FOR UPDATE;
    IF v_target IS NULL THEN
        INSERT INTO public.sessions (workspace_id, actor_id, agent_id, client, external_id, label, capture_origin,
                                     coverage, started_at, ended_at, event_count, captured_at, visibility)
        VALUES (p_target, v.actor_id, v.agent_id, v.client, v.external_id, v.label, v.capture_origin,
                v.coverage, v.started_at, v.ended_at, 0, v.captured_at, v.visibility)
        RETURNING id INTO v_target;
    ELSE
        UPDATE public.sessions s SET
            started_at = least(s.started_at, v.started_at),
            ended_at = greatest(s.ended_at, v.ended_at),
            coverage = CASE WHEN v.coverage = 'complete' THEN 'complete' ELSE s.coverage END
        WHERE s.id = v_target;
    END IF;

    INSERT INTO public.session_events (workspace_id, session_id, event_key, ordinal, role, at, body,
                                       capture_version, capture_provenance_known, capture_agent_id, capture_source_key)
    SELECT p_target, v_target, e.event_key, e.ordinal, e.role, e.at, e.body,
           e.capture_version, e.capture_provenance_known, e.capture_agent_id, e.capture_source_key
    FROM public.session_events e WHERE e.session_id = p_session
    ON CONFLICT DO NOTHING;
    INSERT INTO public.session_event_chunks (workspace_id, session_id, event_key, writer_agent_id, legacy_sha256,
                                             content_sha256, chunk_index, chunk_count, ordinal, role, at, body)
    SELECT p_target, v_target, c.event_key, c.writer_agent_id, c.legacy_sha256,
           c.content_sha256, c.chunk_index, c.chunk_count, c.ordinal, c.role, c.at, c.body
    FROM public.session_event_chunks c WHERE c.session_id = p_session
    ON CONFLICT DO NOTHING;
    UPDATE public.sessions s
    SET event_count = (SELECT count(*) FROM public.session_events e WHERE e.session_id = v_target)
    WHERE s.id = v_target;

    DELETE FROM public.sessions WHERE workspace_id = p_workspace AND id = p_session;
    RETURN v_target;
END
$$;
REVOKE ALL ON FUNCTION app.move_session(uuid, uuid, uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION app.move_session(uuid, uuid, uuid) TO aidrive_app;
