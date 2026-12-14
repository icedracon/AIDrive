-- Leased claims (plan risk R11). A plain claim marks messages delivered at
-- once, so a client that claims and then fails to push them into its chat
-- loses them. A claim with a lease holds the messages for that chat until
-- the lease expires instead; the client acks the lease after a successful
-- push, and the ack records the delivery exactly as a plain claim does. A
-- lease that expires without an ack frees its messages for the next claim.
-- Holds are per key, like deliveries: a live hold hides the message from
-- every chat of that key, other keys are unaffected.
-- All claims and acks of one key are serialized with an advisory lock, so a
-- plain claim and a leased claim in two chats of one key cannot both take a
-- message (a plain claim also clears the stale hold of what it delivers).

CREATE TABLE message_leases (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id uuid NOT NULL,
    chat_id uuid NOT NULL,
    agent_id uuid NOT NULL REFERENCES agent_grants(id),
    wake boolean NOT NULL,
    message_ids uuid[] NOT NULL DEFAULT '{}',
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz NOT NULL,
    acked_at timestamptz,
    UNIQUE (workspace_id, id),
    FOREIGN KEY (workspace_id, chat_id) REFERENCES chats(workspace_id, id) ON DELETE CASCADE
);
CREATE INDEX message_leases_chat_idx ON message_leases (chat_id, created_at);

-- The lease that currently holds a message for a key.
CREATE TABLE message_lease_holds (
    workspace_id uuid NOT NULL,
    message_id uuid NOT NULL,
    agent_id uuid NOT NULL REFERENCES agent_grants(id),
    lease_id uuid NOT NULL,
    expires_at timestamptz NOT NULL,
    PRIMARY KEY (message_id, agent_id),
    FOREIGN KEY (workspace_id, message_id) REFERENCES messages(workspace_id, id) ON DELETE CASCADE,
    FOREIGN KEY (workspace_id, lease_id) REFERENCES message_leases(workspace_id, id) ON DELETE CASCADE
);
CREATE INDEX message_lease_holds_lease_idx ON message_lease_holds (lease_id);

ALTER TABLE message_leases ENABLE ROW LEVEL SECURITY;
ALTER TABLE message_lease_holds ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON message_leases, message_lease_holds FROM PUBLIC, aidrive_app;
GRANT SELECT ON message_leases, message_lease_holds TO aidrive_app;
CREATE POLICY message_leases_read ON message_leases FOR SELECT USING (app.has_role(workspace_id, 'viewer'));
CREATE POLICY message_lease_holds_read ON message_lease_holds FOR SELECT USING (app.has_role(workspace_id, 'viewer'));

-- Internal: the claim's view of one message.
CREATE FUNCTION app.chat_message_json(p_msg public.messages) RETURNS jsonb
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
AS $$
    SELECT jsonb_build_object(
        'id', p_msg.id, 'thread_id', p_msg.thread_id, 'reply_to', p_msg.reply_to,
        'subject', p_msg.subject, 'body', p_msg.body,
        'created_at', to_char(p_msg.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"'),
        'from_agent_name', (SELECT g.name FROM public.agent_grants g WHERE g.id = p_msg.agent_id),
        'from_email', CASE WHEN p_msg.agent_id IS NULL THEN (SELECT u.email FROM public.users u WHERE u.id = p_msg.actor_id) END,
        'from_chat', p_msg.from_chat,
        'from_client', (SELECT c.client FROM public.chats c WHERE c.id = p_msg.from_chat),
        'from_cwd', (SELECT c.cwd FROM public.chats c WHERE c.id = p_msg.from_chat),
        'to_chat', p_msg.to_chat)
$$;
REVOKE ALL ON FUNCTION app.chat_message_json(public.messages) FROM PUBLIC;

-- Internal: record one delivery and the key's read, as a plain claim does.
-- false when the key already has a delivery for the message.
CREATE FUNCTION app.deliver_chat_message(p_workspace uuid, p_message uuid, p_agent uuid, p_chat uuid, p_wake boolean)
RETURNS boolean
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
    INSERT INTO public.message_deliveries (workspace_id, message_id, agent_id, chat_id, wake)
    VALUES (p_workspace, p_message, p_agent, p_chat, coalesce(p_wake, false))
    ON CONFLICT DO NOTHING;
    IF NOT FOUND THEN RETURN false; END IF;
    INSERT INTO public.message_reads (workspace_id, message_id, reader_actor, reader_agent)
    VALUES (p_workspace, p_message, app.current_user_id(), p_agent)
    ON CONFLICT DO NOTHING;
    RETURN true;
END
$$;
REVOKE ALL ON FUNCTION app.deliver_chat_message(uuid, uuid, uuid, uuid, boolean) FROM PUBLIC;

-- `p_lease_seconds` NULL: today's claim (messages delivered). Otherwise
-- (clamped to 10..600) the messages are held for this chat and the result
-- adds `lease_id`; the wake guards are applied now, the delivery, read and
-- wake time are recorded by app.ack_chat_claim. A live unacked wake lease
-- counts as a wake in flight for the chat's 30-second wake limit.
CREATE FUNCTION app.claim_chat_messages(p_workspace uuid, p_chat uuid, p_wake boolean, p_lease_seconds integer) RETURNS jsonb
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
    v_me uuid := nullif(current_setting('app.agent_id', true), '')::uuid;
    v_chat public.chats%ROWTYPE;
    v_msg public.messages%ROWTYPE;
    v_out jsonb := '[]';
    v_paused jsonb := '[]';
    v_since timestamptz;
    v_wakes int;
    v_owner_since timestamptz;
    v_chat_wakes int;
    v_lease uuid;
    v_expires timestamptz;
    v_ids uuid[] := '{}';
BEGIN
    PERFORM app.lock_file_access(p_workspace, false);
    IF v_me IS NULL THEN RAISE EXCEPTION 'assistant key required' USING ERRCODE = 'insufficient_privilege'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('chat-claim' || v_me::text, 0));
    SELECT * INTO v_chat FROM public.chats c WHERE c.workspace_id = p_workspace AND c.id = p_chat FOR UPDATE;
    IF NOT FOUND OR v_chat.agent_id <> v_me THEN RAISE EXCEPTION 'unknown chat' USING ERRCODE = 'AD422'; END IF;
    UPDATE public.chats SET last_seen = clock_timestamp() WHERE id = p_chat;
    IF p_lease_seconds IS NOT NULL THEN
        DELETE FROM public.message_leases l WHERE l.chat_id = p_chat AND l.created_at < clock_timestamp() - interval '1 day';
        v_expires := clock_timestamp() + make_interval(secs => least(greatest(p_lease_seconds, 10), 600));
        INSERT INTO public.message_leases (workspace_id, chat_id, agent_id, wake, expires_at)
        VALUES (p_workspace, p_chat, v_me, coalesce(p_wake, false), v_expires)
        RETURNING id INTO v_lease;
    END IF;
    IF coalesce(p_wake, false) AND (v_chat.last_wake_at > clock_timestamp() - interval '30 seconds'
       OR EXISTS (SELECT 1 FROM public.message_leases l
                  WHERE l.chat_id = p_chat AND l.wake AND l.acked_at IS NULL AND l.expires_at > clock_timestamp()
                    AND cardinality(l.message_ids) > 0)) THEN
        IF v_lease IS NULL THEN
            RETURN jsonb_build_object('messages', v_out, 'paused_threads', v_paused, 'rate_limited', true);
        END IF;
        RETURN jsonb_build_object('messages', v_out, 'paused_threads', v_paused, 'rate_limited', true, 'lease_id', v_lease);
    END IF;
    IF coalesce(p_wake, false) THEN
        SELECT max(x.created_at) INTO v_owner_since FROM public.messages x
        WHERE x.workspace_id = p_workspace AND x.agent_id IS NULL AND x.recipient <> 'owner';
        SELECT count(*) INTO v_chat_wakes FROM public.message_deliveries d
        WHERE d.chat_id = p_chat AND d.wake AND d.delivered_at > coalesce(v_owner_since, '-infinity'::timestamptz);
    END IF;
    FOR v_msg IN
        SELECT m.* FROM public.messages m
        WHERE m.workspace_id = p_workspace
          AND m.created_at > clock_timestamp() - interval '24 hours'
          AND m.from_chat IS DISTINCT FROM p_chat
          AND (m.to_chat = p_chat
               OR (m.to_chat IS NULL AND m.agent_id IS DISTINCT FROM v_me
                   AND (m.recipient = 'assistants' OR m.recipient_agent = v_me)
                   AND NOT EXISTS (SELECT 1 FROM public.message_reads r WHERE r.message_id = m.id AND r.reader_agent = v_me)))
          AND NOT EXISTS (SELECT 1 FROM public.message_deliveries d WHERE d.message_id = m.id AND d.agent_id = v_me)
          AND NOT EXISTS (SELECT 1 FROM public.message_lease_holds h
                          WHERE h.message_id = m.id AND h.agent_id = v_me AND h.expires_at > clock_timestamp())
        ORDER BY m.created_at, m.id
        LIMIT 5
    LOOP
        IF coalesce(p_wake, false) AND v_chat_wakes >= 12 THEN
            INSERT INTO public.messages (workspace_id, thread_id, reply_to, actor_id, agent_id, recipient, subject, body, request_id)
            VALUES (p_workspace, v_msg.thread_id, v_msg.id, app.current_user_id(), v_me, 'owner', 'Automatic wakes paused for a chat',
                    'AIDrive stopped waking this chat automatically after 12 automatic wakes, across all threads, without a message from you. '
                    || 'The pending messages wait for the chat''s next turn. Write any message in this space to let the assistants continue.',
                    md5('chat-wake-pause' || p_chat::text || coalesce(v_owner_since::text, ''))::uuid)
            ON CONFLICT DO NOTHING;
            EXIT;
        END IF;
        IF coalesce(p_wake, false) THEN
            SELECT max(x.created_at) INTO v_since FROM public.messages x
            WHERE x.workspace_id = p_workspace AND x.thread_id = v_msg.thread_id AND x.agent_id IS NULL AND x.recipient <> 'owner';
            SELECT count(*) INTO v_wakes FROM public.message_deliveries d
            JOIN public.messages x ON x.id = d.message_id
            WHERE x.workspace_id = p_workspace AND x.thread_id = v_msg.thread_id AND d.wake
              AND d.delivered_at > coalesce(v_since, '-infinity'::timestamptz);
            IF v_wakes >= 6 THEN
                INSERT INTO public.messages (workspace_id, thread_id, reply_to, actor_id, agent_id, recipient, subject, body, request_id)
                VALUES (p_workspace, v_msg.thread_id, v_msg.id, app.current_user_id(), v_me, 'owner', 'Automatic replies paused',
                        'AIDrive stopped waking chats automatically in this thread after 6 automatic wakes without a message from you. '
                        || 'The pending messages wait for each chat''s next turn. Reply in this thread to let the assistants continue.',
                        md5('wake-pause' || v_msg.thread_id::text || coalesce(v_since::text, ''))::uuid)
                ON CONFLICT DO NOTHING;
                IF NOT v_paused ? v_msg.thread_id::text THEN
                    v_paused := v_paused || to_jsonb(v_msg.thread_id::text);
                END IF;
                CONTINUE;
            END IF;
        END IF;
        IF v_lease IS NULL THEN
            IF NOT app.deliver_chat_message(p_workspace, v_msg.id, v_me, p_chat, p_wake) THEN CONTINUE; END IF;
            DELETE FROM public.message_lease_holds h WHERE h.message_id = v_msg.id AND h.agent_id = v_me;
        ELSE
            INSERT INTO public.message_lease_holds AS h (workspace_id, message_id, agent_id, lease_id, expires_at)
            VALUES (p_workspace, v_msg.id, v_me, v_lease, v_expires)
            ON CONFLICT (message_id, agent_id) DO UPDATE SET lease_id = excluded.lease_id, expires_at = excluded.expires_at
                WHERE h.expires_at <= clock_timestamp();
            IF NOT FOUND THEN CONTINUE; END IF;
            v_ids := v_ids || v_msg.id;
        END IF;
        IF coalesce(p_wake, false) THEN v_chat_wakes := v_chat_wakes + 1; END IF;
        v_out := v_out || app.chat_message_json(v_msg);
    END LOOP;
    IF v_lease IS NOT NULL THEN
        UPDATE public.message_leases SET message_ids = v_ids WHERE id = v_lease;
        RETURN jsonb_build_object('messages', v_out, 'paused_threads', v_paused, 'rate_limited', false, 'lease_id', v_lease);
    END IF;
    IF coalesce(p_wake, false) AND jsonb_array_length(v_out) > 0 THEN
        UPDATE public.chats SET last_wake_at = clock_timestamp() WHERE id = p_chat;
    END IF;
    RETURN jsonb_build_object('messages', v_out, 'paused_threads', v_paused, 'rate_limited', false);
END
$$;
REVOKE ALL ON FUNCTION app.claim_chat_messages(uuid, uuid, boolean, integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION app.claim_chat_messages(uuid, uuid, boolean, integer) TO aidrive_app;

CREATE OR REPLACE FUNCTION app.claim_chat_messages(p_workspace uuid, p_chat uuid, p_wake boolean) RETURNS jsonb
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
AS $$ SELECT app.claim_chat_messages(p_workspace, p_chat, p_wake, NULL::integer) $$;

-- Ack a leased claim after the messages reached the chat: records their
-- delivery as a plain claim would. Idempotent. An expired lease still
-- delivers unless one of its messages was taken since by another lease or
-- delivered by another claim (AD425, nothing delivered); then the client
-- may receive it again and must dedup by message id.
CREATE FUNCTION app.ack_chat_claim(p_workspace uuid, p_chat uuid, p_lease uuid) RETURNS jsonb
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
    v_me uuid := nullif(current_setting('app.agent_id', true), '')::uuid;
    v_chat public.chats%ROWTYPE;
    v_lease public.message_leases%ROWTYPE;
    v_id uuid;
    v_holder uuid;
    v_delivered uuid[] := '{}';
BEGIN
    PERFORM app.lock_file_access(p_workspace, false);
    IF v_me IS NULL THEN RAISE EXCEPTION 'assistant key required' USING ERRCODE = 'insufficient_privilege'; END IF;
    PERFORM pg_advisory_xact_lock(hashtextextended('chat-claim' || v_me::text, 0));
    SELECT * INTO v_chat FROM public.chats c WHERE c.workspace_id = p_workspace AND c.id = p_chat FOR UPDATE;
    IF NOT FOUND OR v_chat.agent_id <> v_me THEN RAISE EXCEPTION 'unknown chat' USING ERRCODE = 'AD422'; END IF;
    SELECT * INTO v_lease FROM public.message_leases l
    WHERE l.workspace_id = p_workspace AND l.id = p_lease AND l.chat_id = p_chat AND l.agent_id = v_me FOR UPDATE;
    IF NOT FOUND THEN RAISE EXCEPTION 'unknown lease' USING ERRCODE = 'AD424'; END IF;
    IF v_lease.acked_at IS NOT NULL THEN
        RETURN jsonb_build_object('lease_id', v_lease.id, 'delivered', to_jsonb(v_lease.message_ids), 'already_acked', true);
    END IF;
    FOREACH v_id IN ARRAY v_lease.message_ids LOOP
        SELECT h.lease_id INTO v_holder FROM public.message_lease_holds h WHERE h.message_id = v_id AND h.agent_id = v_me;
        IF (FOUND AND v_holder <> v_lease.id)
           OR (NOT FOUND AND EXISTS (SELECT 1 FROM public.message_deliveries d WHERE d.message_id = v_id AND d.agent_id = v_me)) THEN
            RAISE EXCEPTION 'lease expired and its messages were claimed again' USING ERRCODE = 'AD425';
        END IF;
    END LOOP;
    FOREACH v_id IN ARRAY v_lease.message_ids LOOP
        IF EXISTS (SELECT 1 FROM public.messages m WHERE m.workspace_id = p_workspace AND m.id = v_id)
           AND app.deliver_chat_message(p_workspace, v_id, v_me, p_chat, v_lease.wake) THEN
            v_delivered := v_delivered || v_id;
        END IF;
    END LOOP;
    UPDATE public.message_leases SET acked_at = clock_timestamp(), message_ids = v_delivered WHERE id = v_lease.id;
    UPDATE public.chats SET last_seen = clock_timestamp(),
        last_wake_at = CASE WHEN v_lease.wake AND cardinality(v_delivered) > 0 THEN clock_timestamp() ELSE last_wake_at END
    WHERE id = p_chat;
    RETURN jsonb_build_object('lease_id', v_lease.id, 'delivered', to_jsonb(v_delivered), 'already_acked', false);
END
$$;
REVOKE ALL ON FUNCTION app.ack_chat_claim(uuid, uuid, uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION app.ack_chat_claim(uuid, uuid, uuid) TO aidrive_app;
