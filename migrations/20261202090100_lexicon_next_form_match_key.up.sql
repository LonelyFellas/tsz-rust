CREATE INDEX forms_match_key_idx ON lexicon_next.forms (
    lexicon_next.headword_key(text) COLLATE "und-x-icu"
);
