-- Binary files (PDF, Office, images, archives) next to text files. Bytes live
-- in a per-space content-addressed table, so a version commits with its bytes
-- in one transaction and a restore reuses them. See ARCHITECTURE.md
-- "Binary files — design 2026-12-07".
CREATE TABLE file_blobs (
    workspace_id uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    sha256 bytea NOT NULL CHECK (length(sha256) = 32),
    bytes bytea NOT NULL CHECK (octet_length(bytes) <= 104857600),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (workspace_id, sha256)
);
-- Office files, images and archives are already compressed; skip pglz.
ALTER TABLE file_blobs ALTER COLUMN bytes SET STORAGE EXTERNAL;
ALTER TABLE file_blobs ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON file_blobs FROM PUBLIC, aidrive_app;
GRANT SELECT ON file_blobs TO aidrive_app;
CREATE POLICY blobs_read ON file_blobs FOR SELECT USING (app.has_role(workspace_id, 'viewer'));

ALTER TABLE file_versions ALTER COLUMN content DROP NOT NULL;
ALTER TABLE file_versions ADD COLUMN blob_sha256 bytea;
ALTER TABLE file_versions ADD COLUMN byte_size bigint;
UPDATE file_versions SET byte_size = octet_length(content);
ALTER TABLE file_versions ALTER COLUMN byte_size SET NOT NULL;
ALTER TABLE file_versions ADD CONSTRAINT file_versions_one_body CHECK ((content IS NULL) <> (blob_sha256 IS NULL));
ALTER TABLE file_versions ADD CONSTRAINT file_versions_blob_fk
    FOREIGN KEY (workspace_id, blob_sha256) REFERENCES file_blobs(workspace_id, sha256);

CREATE FUNCTION app.write_file(
    p_workspace uuid, p_request uuid, p_operation text, p_file uuid, p_base uuid,
    p_name text, p_content text, p_bytes bytea, p_source uuid, p_content_type text, p_limit bigint
) RETURNS uuid
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
    fingerprint bytea;
    prior public.file_actions%ROWTYPE;
    target uuid := p_file;
    head uuid;
    is_text boolean;
    revision_number bigint := 1;
    version_id uuid := gen_random_uuid();
    body text := p_content;
    digest bytea;
    size bigint;
    max_bytes bigint := least(coalesce(p_limit, 26214400), 104857600);
BEGIN
    PERFORM app.lock_file_access(p_workspace, true);
    IF p_request IS NULL OR p_operation IS NULL OR p_operation NOT IN ('create', 'update', 'restore')
       OR (p_content IS NOT NULL AND p_bytes IS NOT NULL) THEN
        RAISE EXCEPTION 'invalid request' USING ERRCODE = 'check_violation';
    END IF;
    IF p_operation = 'create' THEN
        IF p_file IS NOT NULL OR p_base IS NOT NULL OR p_source IS NOT NULL OR p_name IS NULL
           OR p_name <> btrim(p_name) OR length(p_name) NOT BETWEEN 1 AND 255
           OR p_name ~ '[[:cntrl:]/\\]' THEN
            RAISE EXCEPTION 'invalid name or create parameters' USING ERRCODE = 'check_violation';
        END IF;
        is_text := p_name ~* '\.(txt|md)$';
        IF is_text <> (p_content IS NOT NULL) THEN
            RAISE EXCEPTION 'wrong file kind for this name' USING ERRCODE = 'check_violation';
        END IF;
    ELSIF p_file IS NULL OR p_base IS NULL OR p_name IS NOT NULL
          OR (p_operation = 'update' AND (p_source IS NOT NULL OR (p_content IS NULL AND p_bytes IS NULL)))
          OR (p_operation = 'restore' AND (p_source IS NULL OR p_content IS NOT NULL OR p_bytes IS NOT NULL)) THEN
        RAISE EXCEPTION 'invalid change parameters' USING ERRCODE = 'check_violation';
    END IF;
    IF p_content IS NOT NULL AND octet_length(p_content) > 4194304 THEN
        RAISE EXCEPTION 'invalid text size' USING ERRCODE = 'check_violation';
    END IF;
    IF p_bytes IS NOT NULL AND octet_length(p_bytes) > max_bytes THEN
        RAISE EXCEPTION 'file too large' USING ERRCODE = 'AD414';
    END IF;
    -- Text-only requests keep the 0031 fingerprint so retries across the
    -- upgrade still match; binary requests fingerprint the bytes' hash.
    IF p_bytes IS NULL THEN
        fingerprint := sha256(convert_to(jsonb_build_array(p_operation, p_file, p_base, p_name, p_content, p_source)::text, 'UTF8'));
    ELSE
        digest := sha256(p_bytes);
        fingerprint := sha256(convert_to(jsonb_build_array(p_operation, p_file, p_base, p_name, encode(digest, 'hex'), p_source, 'bytes')::text, 'UTF8'));
    END IF;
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
        size := coalesce(octet_length(p_bytes), octet_length(p_content));
        INSERT INTO public.files (id, workspace_id, name, object_key, content_type, byte_size, created_by)
        VALUES (target, p_workspace, p_name,
                CASE WHEN is_text THEN 'pg-text/' ELSE 'pg-blob/' END || target::text,
                CASE WHEN is_text THEN 'text/plain; charset=utf-8' ELSE coalesce(nullif(btrim(p_content_type), ''), 'application/octet-stream') END,
                size, app.current_user_id());
    ELSE
        SELECT f.current_version_id INTO head FROM public.files f
        WHERE f.workspace_id = p_workspace AND f.id = target AND f.current_version_id IS NOT NULL FOR UPDATE;
        IF NOT FOUND THEN RAISE EXCEPTION 'not found' USING ERRCODE = 'no_data_found'; END IF;
        IF head <> p_base THEN RAISE EXCEPTION 'stale version' USING ERRCODE = 'AD412'; END IF;
        SELECT v.revision + 1, v.content IS NOT NULL INTO revision_number, is_text FROM public.file_versions v WHERE v.id = head;
        IF p_operation = 'update' AND is_text <> (p_content IS NOT NULL) THEN
            RAISE EXCEPTION 'a file keeps its kind' USING ERRCODE = 'check_violation';
        END IF;
        IF p_operation = 'restore' THEN
            SELECT v.content, v.blob_sha256, v.byte_size INTO body, digest, size FROM public.file_versions v
            WHERE v.workspace_id = p_workspace AND v.file_id = target AND v.id = p_source;
            IF NOT FOUND THEN RAISE EXCEPTION 'not found' USING ERRCODE = 'no_data_found'; END IF;
        ELSE
            size := coalesce(octet_length(p_bytes), octet_length(p_content));
        END IF;
    END IF;
    IF p_bytes IS NOT NULL THEN
        INSERT INTO public.file_blobs (workspace_id, sha256, bytes) VALUES (p_workspace, digest, p_bytes)
        ON CONFLICT DO NOTHING;
    END IF;
    INSERT INTO public.file_versions (id, workspace_id, file_id, revision, parent_version_id, restored_from,
                                      content, blob_sha256, byte_size, content_hash, actor_id)
    VALUES (version_id, p_workspace, target, revision_number, head, p_source,
            body, digest, size, coalesce(digest, sha256(convert_to(body, 'UTF8'))), app.current_user_id());
    UPDATE public.files SET current_version_id = version_id, byte_size = size
    WHERE workspace_id = p_workspace AND id = target AND current_version_id IS NOT DISTINCT FROM head;
    IF NOT FOUND THEN RAISE EXCEPTION 'stale version' USING ERRCODE = 'AD412'; END IF;
    INSERT INTO public.file_actions (workspace_id, actor_id, request_id, file_id, version_id, operation, fingerprint)
    VALUES (p_workspace, app.current_user_id(), p_request, target, version_id, p_operation, fingerprint);
    RETURN version_id;
END
$$;
REVOKE ALL ON FUNCTION app.write_file(uuid, uuid, text, uuid, uuid, text, text, bytea, uuid, text, bigint) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION app.write_file(uuid, uuid, text, uuid, uuid, text, text, bytea, uuid, text, bigint) TO aidrive_app;

-- Old entry point: text only, but a restore now also works on binary files.
CREATE OR REPLACE FUNCTION app.write_text_file(
    p_workspace uuid, p_request uuid, p_operation text, p_file uuid,
    p_base uuid, p_name text, p_content text, p_source uuid
) RETURNS uuid
LANGUAGE sql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
AS $$
    SELECT app.write_file(p_workspace, p_request, p_operation, p_file, p_base, p_name, p_content, NULL, p_source, NULL, NULL);
$$;
