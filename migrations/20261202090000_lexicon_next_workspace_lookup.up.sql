-- Include unnumbered drafts so both workspace homonyms and exact headword lookups use the index.
CREATE INDEX active_entry_headword_idx ON lexicon_next.entries (
    lexicon_next.headword_key(headword) COLLATE "und-x-icu", target_language, medium_locale, kind
) WHERE status <> 'archived';
