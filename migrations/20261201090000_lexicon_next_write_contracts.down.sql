LOCK TABLE lexicon_next.create_commands IN ACCESS EXCLUSIVE MODE;
DO $$
BEGIN
    IF EXISTS (SELECT FROM lexicon_next.create_commands) THEN
        RAISE EXCEPTION 'lexicon-next creation receipts exist; retain migration to preserve replay protection';
    END IF;
END
$$;
DROP TABLE lexicon_next.create_commands;
ALTER TABLE lexicon_next.sentences DROP CONSTRAINT sentence_document_v1;
ALTER TABLE lexicon_next.draft_revisions DROP CONSTRAINT draft_document_v1;
DROP INDEX lexicon_next.active_entry_annotation_unique;
DROP FUNCTION lexicon_next.headword_key(text);
