-- Text extracted from PDF and XLSX files, per blob and extraction profile.
-- The bytes are content-addressed (file_blobs), so a restored version or an
-- identical upload reuses the text already extracted. A short-lived helper
-- process extracts it (see ARCHITECTURE.md "File text"); the API stores the
-- result only through app.finish_text_job, which checks every size limit.
CREATE TABLE file_texts (
    workspace_id uuid NOT NULL,
    blob_sha256 bytea NOT NULL,
    profile text NOT NULL CHECK (profile ~ '^[a-z0-9.+-]{1,80}$'),
    status text NOT NULL CHECK (status IN ('queued', 'running', 'done', 'partial', 'empty', 'password', 'unsupported', 'failed')),
    detail text CHECK (char_length(detail) <= 500),
    coverage jsonb NOT NULL DEFAULT '{}'::jsonb CHECK (octet_length(coverage::text) <= 65536),
    attempts integer NOT NULL DEFAULT 0,
    requested_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    started_at timestamptz,
    finished_at timestamptz,
    PRIMARY KEY (workspace_id, blob_sha256, profile),
    FOREIGN KEY (workspace_id, blob_sha256) REFERENCES file_blobs(workspace_id, sha256) ON DELETE CASCADE
);
CREATE INDEX file_texts_queue ON file_texts (requested_at) WHERE status IN ('queued', 'running');

CREATE TABLE file_text_chunks (
    workspace_id uuid NOT NULL,
    blob_sha256 bytea NOT NULL,
    profile text NOT NULL,
    ordinal integer NOT NULL CHECK (ordinal >= 0),
    locator jsonb NOT NULL CHECK (octet_length(locator::text) <= 600),
    text text NOT NULL CHECK (octet_length(text) BETWEEN 1 AND 8192),
    tsv tsvector GENERATED ALWAYS AS (to_tsvector('simple'::regconfig, text)) STORED,
    PRIMARY KEY (workspace_id, blob_sha256, profile, ordinal),
    FOREIGN KEY (workspace_id, blob_sha256, profile) REFERENCES file_texts(workspace_id, blob_sha256, profile) ON DELETE CASCADE
);
CREATE INDEX file_text_chunks_search ON file_text_chunks USING gin (tsv);

ALTER TABLE file_texts ENABLE ROW LEVEL SECURITY;
ALTER TABLE file_text_chunks ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON file_texts, file_text_chunks FROM PUBLIC, aidrive_app;
GRANT SELECT ON file_texts, file_text_chunks TO aidrive_app;
CREATE POLICY file_texts_read ON file_texts FOR SELECT USING (app.has_role(workspace_id, 'viewer'));
CREATE POLICY file_text_chunks_read ON file_text_chunks FOR SELECT USING (app.has_role(workspace_id, 'viewer'));

-- Queues extraction of one file version. Called by the API in the same
-- transaction as a new PDF/XLSX version (p_manual false) and by the explicit
-- "extract text" action (p_manual true, which also retries a failed job).
-- Writers only. Returns the job's status after the call.
CREATE FUNCTION app.request_text(p_workspace uuid, p_version uuid, p_profile text, p_manual boolean)
RETURNS text
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
    sha bytea;
    file_name text;
    result text;
BEGIN
    PERFORM app.lock_file_access(p_workspace, true);
    SELECT v.blob_sha256, f.name INTO sha, file_name
    FROM public.file_versions v JOIN public.files f ON f.workspace_id = v.workspace_id AND f.id = v.file_id
    WHERE v.workspace_id = p_workspace AND v.id = p_version;
    IF NOT FOUND THEN RAISE EXCEPTION 'not found' USING ERRCODE = 'no_data_found'; END IF;
    IF sha IS NULL OR lower(file_name) !~ '\.(pdf|xlsx)$' THEN
        RAISE EXCEPTION 'text extraction reads PDF and XLSX files only' USING ERRCODE = 'AD415';
    END IF;
    INSERT INTO public.file_texts (workspace_id, blob_sha256, profile, status)
    VALUES (p_workspace, sha, p_profile, 'queued')
    ON CONFLICT (workspace_id, blob_sha256, profile) DO UPDATE
        SET status = 'queued', attempts = 0, detail = NULL, requested_at = clock_timestamp(),
            started_at = NULL, finished_at = NULL
        WHERE p_manual AND public.file_texts.status = 'failed';
    SELECT status INTO result FROM public.file_texts
    WHERE workspace_id = p_workspace AND blob_sha256 = sha AND profile = p_profile;
    RETURN result;
END
$$;
REVOKE ALL ON FUNCTION app.request_text(uuid, uuid, text, boolean) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION app.request_text(uuid, uuid, text, boolean) TO aidrive_app;

-- The API's extraction worker takes the oldest queued job (or one left
-- running longer than p_stale by a crashed run) and gets its bytes. A job is
-- tried at most three times. Runs without a user: it only hands bytes to the
-- helper process and never returns them to a client.
CREATE FUNCTION app.next_text_job(p_profile text, p_stale interval)
RETURNS TABLE (workspace_id uuid, blob_sha256 bytea, bytes bytea)
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
    job public.file_texts%ROWTYPE;
BEGIN
    UPDATE public.file_texts t SET status = 'failed', detail = 'Extraction stopped three times; use Extract text to try again.',
        finished_at = clock_timestamp()
    WHERE t.profile = p_profile AND t.status = 'running' AND t.started_at < clock_timestamp() - p_stale AND t.attempts >= 3;
    SELECT * INTO job FROM public.file_texts t
    WHERE t.profile = p_profile
      AND (t.status = 'queued' OR (t.status = 'running' AND t.started_at < clock_timestamp() - p_stale))
    ORDER BY t.requested_at
    LIMIT 1
    FOR UPDATE SKIP LOCKED;
    IF NOT FOUND THEN RETURN; END IF;
    UPDATE public.file_texts t SET status = 'running', started_at = clock_timestamp(), attempts = t.attempts + 1
    WHERE t.workspace_id = job.workspace_id AND t.blob_sha256 = job.blob_sha256 AND t.profile = job.profile;
    RETURN QUERY SELECT job.workspace_id, job.blob_sha256, b.bytes
    FROM public.file_blobs b WHERE b.workspace_id = job.workspace_id AND b.sha256 = job.blob_sha256;
END
$$;
REVOKE ALL ON FUNCTION app.next_text_job(text, interval) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION app.next_text_job(text, interval) TO aidrive_app;

-- Stores a finished job. Every limit is checked again here, whatever the
-- helper printed: at most 2,000 chunks of at most 8 KiB, 2 MiB in total,
-- small locators. Only a job still marked running is updated.
CREATE FUNCTION app.finish_text_job(
    p_workspace uuid, p_sha bytea, p_profile text, p_status text, p_detail text, p_coverage jsonb, p_units jsonb
) RETURNS boolean
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
    total bigint;
BEGIN
    IF p_status NOT IN ('done', 'partial', 'empty', 'password', 'unsupported', 'failed') THEN
        RAISE EXCEPTION 'invalid status' USING ERRCODE = 'check_violation';
    END IF;
    IF jsonb_typeof(p_units) <> 'array' OR jsonb_array_length(p_units) > 2000 THEN
        RAISE EXCEPTION 'too many text chunks' USING ERRCODE = 'check_violation';
    END IF;
    SELECT coalesce(sum(octet_length(u->>'text')), 0) INTO total FROM jsonb_array_elements(p_units) u;
    IF total > 2097152 THEN
        RAISE EXCEPTION 'extracted text is larger than 2 MiB' USING ERRCODE = 'check_violation';
    END IF;
    PERFORM 1 FROM public.file_texts t
    WHERE t.workspace_id = p_workspace AND t.blob_sha256 = p_sha AND t.profile = p_profile AND t.status = 'running'
    FOR UPDATE;
    IF NOT FOUND THEN RETURN false; END IF;
    DELETE FROM public.file_text_chunks c
    WHERE c.workspace_id = p_workspace AND c.blob_sha256 = p_sha AND c.profile = p_profile;
    INSERT INTO public.file_text_chunks (workspace_id, blob_sha256, profile, ordinal, locator, text)
    SELECT p_workspace, p_sha, p_profile, (u.ordinality - 1)::integer, u.value->'locator', u.value->>'text'
    FROM jsonb_array_elements(p_units) WITH ORDINALITY u
    WHERE coalesce(u.value->>'text', '') <> '';
    UPDATE public.file_texts t SET status = p_status, detail = left(p_detail, 500),
        coverage = coalesce(p_coverage, '{}'::jsonb), finished_at = clock_timestamp()
    WHERE t.workspace_id = p_workspace AND t.blob_sha256 = p_sha AND t.profile = p_profile;
    RETURN true;
END
$$;
REVOKE ALL ON FUNCTION app.finish_text_job(uuid, bytea, text, text, text, jsonb, jsonb) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION app.finish_text_job(uuid, bytea, text, text, text, jsonb, jsonb) TO aidrive_app;
