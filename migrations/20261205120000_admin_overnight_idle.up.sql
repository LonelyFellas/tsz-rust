ALTER TABLE admin_refresh_tokens ADD COLUMN session_id UUID, ADD COLUMN last_activity_at TIMESTAMPTZ;

CREATE FUNCTION admin_session_within_activity_window(
    signed_in_at TIMESTAMPTZ, last_activity_at TIMESTAMPTZ, checked_at TIMESTAMPTZ
) RETURNS BOOLEAN LANGUAGE sql IMMUTABLE STRICT AS $$
    SELECT (signed_in_at AT TIME ZONE 'Asia/Singapore')::date =
           (checked_at AT TIME ZONE 'Asia/Singapore')::date
        OR last_activity_at > checked_at - INTERVAL '60 minutes'
$$;

CREATE FUNCTION admin_session_is_active(
    session_uuid UUID, owner_uuid UUID, checked_at TIMESTAMPTZ
) RETURNS BOOLEAN LANGUAGE sql STABLE AS $$
    SELECT session_uuid IS NULL OR EXISTS (
        SELECT 1 FROM admin_refresh_tokens AS login
        WHERE login.id = session_uuid AND login.session_id = login.id
          AND login.admin_id = owner_uuid AND login.revoked_at IS NULL
          AND login.expires_at > checked_at
          AND admin_session_within_activity_window(login.created_at, login.last_activity_at, checked_at)
    )
$$;
