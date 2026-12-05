DROP FUNCTION admin_session_is_active(UUID, UUID, TIMESTAMPTZ);
DROP FUNCTION admin_session_within_activity_window(TIMESTAMPTZ, TIMESTAMPTZ, TIMESTAMPTZ);
ALTER TABLE admin_refresh_tokens DROP COLUMN session_id, DROP COLUMN last_activity_at;
