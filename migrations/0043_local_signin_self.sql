-- A signed-in owner approves a browser's sign-in request from the console
-- (the browser then redeems the one-time code like any other local login).
-- Unlike app.issue_local_login, which a device token authorises, this one
-- mints a code only for the user the request itself is scoped to, and only
-- when that user is the owner of this install (has an unrevoked device).
CREATE FUNCTION app.issue_local_login_self(p_code_hash bytea) RETURNS boolean
LANGUAGE plpgsql VOLATILE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
AS $$
DECLARE v_user uuid := app.current_user_id();
BEGIN
    IF v_user IS NULL OR NOT EXISTS (
        SELECT 1 FROM public.owner_devices d WHERE d.user_id = v_user AND d.revoked_at IS NULL
    ) THEN
        RETURN false;
    END IF;
    DELETE FROM public.local_login_codes WHERE expires_at < clock_timestamp() - interval '1 day';
    INSERT INTO public.local_login_codes (code_hash, user_id) VALUES (p_code_hash, v_user);
    RETURN true;
END
$$;
REVOKE ALL ON FUNCTION app.issue_local_login_self(bytea) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION app.issue_local_login_self(bytea) TO aidrive_app;
