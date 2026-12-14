-- Text files up to 4 MiB (was 256 KiB): long specs, logs and exported
-- notes fit. Content is not full-text indexed, so no search vector limit
-- applies; agents read large files in windows (read_file offset/max_bytes).
DO $$
DECLARE c text;
BEGIN
    SELECT conname INTO c FROM pg_constraint
    WHERE conrelid = 'public.file_versions'::regclass AND contype = 'c'
      AND pg_get_constraintdef(oid) LIKE '%octet_length(content)%262144%';
    EXECUTE format('ALTER TABLE public.file_versions DROP CONSTRAINT %I', c);
END $$;
ALTER TABLE public.file_versions ADD CONSTRAINT file_versions_content_size CHECK (octet_length(content) <= 4194304);

CREATE OR REPLACE FUNCTION app.write_text_file(
    p_workspace uuid, p_request uuid, p_operation text, p_file uuid,
    p_base uuid, p_name text, p_content text, p_source uuid
) RETURNS uuid
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
    fingerprint bytea;
    prior public.file_actions%ROWTYPE;
    target uuid := p_file;
    head uuid;
    revision_number bigint := 1;
    version_id uuid := gen_random_uuid();
    bytes text := p_content;
BEGIN
    PERFORM app.lock_file_access(p_workspace, true);
    IF p_request IS NULL OR p_operation IS NULL OR p_operation NOT IN ('create', 'update', 'restore') THEN
        RAISE EXCEPTION 'invalid request' USING ERRCODE = 'check_violation';
    END IF;
    IF p_operation = 'create' THEN
        IF p_file IS NOT NULL OR p_base IS NOT NULL OR p_source IS NOT NULL OR p_name IS NULL
           OR p_name <> btrim(p_name) OR length(p_name) NOT BETWEEN 1 AND 255
           OR p_name ~ '[[:cntrl:]/\\]' OR p_name !~* '\.(txt|md)$' THEN
            RAISE EXCEPTION 'invalid name or create parameters' USING ERRCODE = 'check_violation';
        END IF;
    ELSIF p_file IS NULL OR p_base IS NULL OR p_name IS NOT NULL
          OR (p_operation = 'update' AND p_source IS NOT NULL)
          OR (p_operation = 'restore' AND (p_source IS NULL OR p_content IS NOT NULL)) THEN
        RAISE EXCEPTION 'invalid change parameters' USING ERRCODE = 'check_violation';
    END IF;
    IF p_operation <> 'restore' AND (p_content IS NULL OR octet_length(p_content) > 4194304) THEN
        RAISE EXCEPTION 'invalid text size' USING ERRCODE = 'check_violation';
    END IF;
    fingerprint := sha256(convert_to(jsonb_build_array(p_operation, p_file, p_base, p_name, p_content, p_source)::text, 'UTF8'));
    -- Serialize identical request IDs before checking their durable result.
    PERFORM pg_advisory_xact_lock(hashtextextended(p_workspace::text || app.current_user_id()::text || p_request::text, 0));
    SELECT * INTO prior FROM public.file_actions a
    WHERE a.workspace_id = p_workspace AND a.actor_id = app.current_user_id() AND a.request_id = p_request;
    IF FOUND THEN
        IF prior.fingerprint <> fingerprint THEN
            RAISE EXCEPTION 'request ID reused with different input' USING ERRCODE = 'AD409';
        END IF;
        RETURN prior.version_id;
    END IF;
    IF p_operation = 'create' THEN
        target := gen_random_uuid();
        INSERT INTO public.files (id, workspace_id, name, object_key, content_type, byte_size, created_by)
        VALUES (target, p_workspace, p_name, 'pg-text/' || target::text, 'text/plain; charset=utf-8', octet_length(bytes), app.current_user_id());
    ELSE
        SELECT f.current_version_id INTO head FROM public.files f
        WHERE f.workspace_id = p_workspace AND f.id = target AND f.current_version_id IS NOT NULL FOR UPDATE;
        IF NOT FOUND THEN RAISE EXCEPTION 'not found' USING ERRCODE = 'no_data_found'; END IF;
        IF head <> p_base THEN RAISE EXCEPTION 'stale version' USING ERRCODE = 'AD412'; END IF;
        SELECT v.revision + 1 INTO revision_number FROM public.file_versions v WHERE v.id = head;
        IF p_operation = 'restore' THEN
            SELECT v.content INTO bytes FROM public.file_versions v
            WHERE v.workspace_id = p_workspace AND v.file_id = target AND v.id = p_source;
            IF NOT FOUND THEN RAISE EXCEPTION 'not found' USING ERRCODE = 'no_data_found'; END IF;
        END IF;
    END IF;
    INSERT INTO public.file_versions (id, workspace_id, file_id, revision, parent_version_id, restored_from, content, content_hash, actor_id)
    VALUES (version_id, p_workspace, target, revision_number, head, p_source, bytes, sha256(convert_to(bytes, 'UTF8')), app.current_user_id());
    UPDATE public.files SET current_version_id = version_id, byte_size = octet_length(bytes)
    WHERE workspace_id = p_workspace AND id = target AND current_version_id IS NOT DISTINCT FROM head;
    IF NOT FOUND THEN RAISE EXCEPTION 'stale version' USING ERRCODE = 'AD412'; END IF;
    INSERT INTO public.file_actions (workspace_id, actor_id, request_id, file_id, version_id, operation, fingerprint)
    VALUES (p_workspace, app.current_user_id(), p_request, target, version_id, p_operation, fingerprint);
    RETURN version_id;
END
$$;
