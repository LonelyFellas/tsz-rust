-- Restore the unvalidated state while continuing to protect new writes.
ALTER TABLE lexicon_next.draft_revisions DROP CONSTRAINT draft_document_v1,
    ADD CONSTRAINT draft_document_v1 CHECK ((
        jsonb_typeof(document) = 'object' AND jsonb_typeof(document->'schema_version') = 'number'
        AND document->>'schema_version' = '1'
    ) IS TRUE) NOT VALID;
ALTER TABLE lexicon_next.sentences DROP CONSTRAINT sentence_document_v1,
    ADD CONSTRAINT sentence_document_v1 CHECK ((
        jsonb_typeof(document) = 'object' AND jsonb_typeof(document->'schema_version') = 'number'
        AND document->>'schema_version' = '1'
    ) IS TRUE) NOT VALID;
