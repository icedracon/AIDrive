-- Who changed a file version, by name: the person's email and the assistant
-- key's name, as the activity timeline already shows them to any viewer of
-- the space. users and agent_grants stay closed to aidrive_app.
CREATE FUNCTION app.version_authors(p_workspace uuid, p_versions uuid[])
RETURNS TABLE (version_id uuid, actor_email text, agent_name text)
LANGUAGE plpgsql STABLE SECURITY DEFINER
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
    IF NOT app.has_role(p_workspace, 'viewer') THEN
        RAISE EXCEPTION 'not found' USING ERRCODE = 'no_data_found';
    END IF;
    RETURN QUERY
    SELECT v.id, u.email, g.name
    FROM public.file_versions v
    LEFT JOIN public.users u ON u.id = v.actor_id
    LEFT JOIN public.agent_grants g ON g.id = v.agent_id
    WHERE v.workspace_id = p_workspace AND v.id = ANY (p_versions[1:200]);
END
$$;
REVOKE ALL ON FUNCTION app.version_authors(uuid, uuid[]) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION app.version_authors(uuid, uuid[]) TO aidrive_app;
