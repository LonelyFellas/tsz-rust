-- This is the existing workspace homonym comparison, including its ICU case rules.
CREATE FUNCTION lexicon_next.headword_key(value text) RETURNS text
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS $$
    SELECT lower(translate(
        btrim(regexp_replace(normalize(value, NFKC) COLLATE "und-x-icu", '[[:space:]]+', ' ', 'g')),
        '‘’ʼ‐‑‒–—−', repeat(chr(39), 3) || repeat('-', 6)
    ) COLLATE "und-x-icu")
$$;

-- A duplicate aborts the migration and leaves all editor-assigned numbers intact.
CREATE UNIQUE INDEX active_entry_annotation_unique ON lexicon_next.entries (
    target_language, medium_locale, kind, lexicon_next.headword_key(headword) COLLATE "und-x-icu", annotation
) WHERE status <> 'archived' AND annotation IS NOT NULL;

ALTER TABLE lexicon_next.draft_revisions ADD CONSTRAINT draft_document_v1 CHECK ((
    jsonb_typeof(document) = 'object' AND jsonb_typeof(document->'schema_version') = 'number'
    AND document->>'schema_version' = '1'
) IS TRUE) NOT VALID;
ALTER TABLE lexicon_next.sentences ADD CONSTRAINT sentence_document_v1 CHECK ((
    jsonb_typeof(document) = 'object' AND jsonb_typeof(document->'schema_version') = 'number'
    AND document->>'schema_version' = '1'
) IS TRUE) NOT VALID;

-- A permanent business deletion leaves the key reserved without retaining the entry content.
CREATE TABLE lexicon_next.create_commands (
    actor_id uuid NOT NULL REFERENCES admins(id),
    request_id uuid NOT NULL,
    request_hash bytea NOT NULL CHECK (octet_length(request_hash) = 32),
    entry_id uuid REFERENCES lexicon_next.entries(id) ON DELETE SET NULL,
    -- A fixture's registration owns its receipt, including during mixed-version purges.
    test_entry_id uuid REFERENCES lexicon_next.test_resource_entries(entry_id) ON DELETE CASCADE,
    PRIMARY KEY (actor_id, request_id)
);
CREATE INDEX create_commands_test_entry_idx ON lexicon_next.create_commands (test_entry_id)
    WHERE test_entry_id IS NOT NULL;
CREATE UNIQUE INDEX create_commands_entry_idx ON lexicon_next.create_commands (entry_id)
    WHERE entry_id IS NOT NULL;
