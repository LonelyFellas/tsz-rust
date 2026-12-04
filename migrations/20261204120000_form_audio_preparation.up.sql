-- One pending check or completed rendering per entry. Published snapshots keep
-- their own immutable references when the next check replaces this one.
CREATE TABLE lexicon_next.form_audio_preparations (
    entry_id uuid PRIMARY KEY REFERENCES lexicon_next.entries(id) ON DELETE CASCADE,
    job_id uuid NOT NULL,
    revision bigint NOT NULL,
    lifecycle_revision bigint NOT NULL,
    catalog_key text NOT NULL,
    state text NOT NULL CHECK (state IN ('running','ready','failed')),
    heartbeat timestamptz NOT NULL DEFAULT clock_timestamp(),
    form_editor jsonb,
    failure text,
    failure_node_id uuid,
    progress_node_id uuid,
    progress text,
    CHECK ((state='ready') = (form_editor IS NOT NULL)),
    CHECK ((state='failed') = (failure IS NOT NULL))
);
CREATE TABLE lexicon_next.form_audio_preparation_assets (
    entry_id uuid NOT NULL REFERENCES lexicon_next.form_audio_preparations(entry_id) ON DELETE CASCADE,
    asset_id uuid NOT NULL REFERENCES lexicon.audio_assets(id),
    retained_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(entry_id,asset_id),
    UNIQUE(asset_id)
);

ALTER TABLE lexicon_next.test_resource_runs ADD COLUMN publication_audio_used boolean NOT NULL DEFAULT false;
