-- Only transient checks are discarded. Published documents and bindings live separately.
DROP TABLE lexicon_next.form_audio_preparation_assets;
DROP TABLE lexicon_next.form_audio_preparations;
ALTER TABLE lexicon_next.test_resource_runs DROP COLUMN publication_audio_used;
