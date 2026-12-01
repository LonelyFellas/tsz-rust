-- The previous migration already protects writes. Invalid history reports the
-- affected table and constraint; inspect the original rows before retrying.
ALTER TABLE lexicon_next.draft_revisions VALIDATE CONSTRAINT draft_document_v1;
ALTER TABLE lexicon_next.sentences VALIDATE CONSTRAINT sentence_document_v1;
