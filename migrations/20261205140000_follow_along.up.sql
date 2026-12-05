-- Follow-along results are independent of spelling, memory, and rewards.
CREATE TABLE follow_along_runs (
    id uuid PRIMARY KEY,
    user_id uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    wordlist_id uuid NOT NULL,
    public_generation bigint,
    completed boolean NOT NULL DEFAULT false,
    UNIQUE (id, user_id, wordlist_id)
);
CREATE UNIQUE INDEX follow_along_active_run_per_wordlist
    ON follow_along_runs(user_id, wordlist_id) WHERE NOT completed;
CREATE INDEX follow_along_runs_by_user ON follow_along_runs(user_id);

CREATE TABLE follow_along_questions (
    id uuid PRIMARY KEY,
    run_id uuid NOT NULL REFERENCES follow_along_runs(id) ON DELETE CASCADE,
    position integer NOT NULL CHECK (position BETWEEN 1 AND 10),
    entry_id uuid NOT NULL,
    membership_id uuid NOT NULL,
    publication_id uuid NOT NULL,
    form_id uuid NOT NULL,
    asset_id uuid NOT NULL,
    snapshot jsonb NOT NULL CHECK (jsonb_typeof(snapshot) = 'object'),
    disposition text CHECK (disposition IN ('confirmed', 'uncertain', 'skipped', 'unpracticed')),
    UNIQUE (run_id, position)
);

CREATE TABLE follow_along_attempts (
    question_id uuid NOT NULL REFERENCES follow_along_questions(id) ON DELETE CASCADE,
    id uuid NOT NULL,
    lease_id uuid,
    lease_expires_at timestamptz,
    canceled boolean NOT NULL DEFAULT false,
    audio_digest bytea CHECK (octet_length(audio_digest) = 32),
    outcome text CHECK (outcome IN ('confirmed', 'uncertain', 'no_speech')),
    assessment_version text,
    PRIMARY KEY (question_id, id),
    CHECK ((lease_id IS NULL) = (lease_expires_at IS NULL)),
    CHECK ((outcome IS NULL) = (assessment_version IS NULL)),
    CHECK (
        (canceled AND outcome IS NULL AND audio_digest IS NULL)
        OR (NOT canceled AND audio_digest IS NOT NULL AND (lease_id IS NULL OR outcome IS NULL))
    )
);

CREATE INDEX follow_along_pending_attempts ON follow_along_attempts(question_id)
    WHERE lease_id IS NOT NULL;

CREATE TABLE follow_along_start_operations (
    user_id uuid NOT NULL,
    wordlist_id uuid NOT NULL,
    operation_id uuid NOT NULL,
    run_id uuid NOT NULL,
    PRIMARY KEY (user_id, wordlist_id, operation_id),
    FOREIGN KEY (run_id, user_id, wordlist_id)
        REFERENCES follow_along_runs(id, user_id, wordlist_id) ON DELETE CASCADE
);

CREATE TABLE follow_along_run_operations (
    run_id uuid NOT NULL REFERENCES follow_along_runs(id) ON DELETE CASCADE,
    operation_id uuid NOT NULL,
    kind text NOT NULL CHECK (kind IN ('advance', 'finish')),
    question_id uuid,
    attempt_id uuid,
    PRIMARY KEY (run_id, operation_id),
    CHECK (kind = 'advance' AND question_id IS NOT NULL
        OR kind = 'finish' AND question_id IS NULL AND attempt_id IS NULL)
);
