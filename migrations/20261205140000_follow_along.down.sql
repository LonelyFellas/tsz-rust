DO $$ BEGIN
    IF EXISTS (SELECT 1 FROM follow_along_runs) THEN
        RAISE EXCEPTION 'refusing to delete recorded follow-along practice';
    END IF;
END $$;
DROP TABLE follow_along_run_operations, follow_along_start_operations,
    follow_along_attempts, follow_along_questions, follow_along_runs;
