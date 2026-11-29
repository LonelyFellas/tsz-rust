WITH current_publications AS MATERIALIZED (
    SELECT e.id, e.medium_locale, p.snapshot, p.revision, p.published_at, p.id AS publication_id
    FROM lexicon_next.entries e
    CROSS JOIN LATERAL (
        SELECT snapshot, revision, published_at, id
        FROM lexicon_next.publications
        WHERE entry_id = e.id
        ORDER BY lifecycle_revision DESC
        LIMIT 1
    ) p
    WHERE e.status = 'published'
),
-- Reject documents without a matching target before expanding their individual links.
entry_documents AS MATERIALIZED (
    SELECT *
    FROM (
        SELECT e.id, e.medium_locale, e.status = 'archived' AS archived,
               r.document, NULL::jsonb AS relation_targets,
               false AS published, e.updated_at AS version_at
        FROM lexicon_next.entries e
        JOIN lexicon_next.draft_revisions r ON r.entry_id = e.id AND r.revision = e.revision
        UNION ALL
        SELECT p.id, p.medium_locale, false, p.snapshot->'draft',
               p.snapshot->'relation_targets', true, p.published_at
        FROM current_publications p
    ) documents
    WHERE id <> $1 AND (
        jsonb_path_exists(document, '$.senses[*] ? (
            exists(@.relations[*] ? (@.target_word_id == $id)) ||
            exists(@.component_usages[*] ? (@.target_source == "lexicon_next" &&
                   @.usage.state == "resolved" && @.usage.target_word_id == $id))
        )', jsonb_build_object('id', $1::uuid))
        OR (published AND jsonb_path_exists(
            document, '$.grammar_structures[*].variants[*].form_links[*] ? (
                @.target_source == "lexicon_next" && @.target_word_id == $id
            )', jsonb_build_object('id', $1::uuid)
        ))
    )
),
-- A pair is current only if both selected revisions retain the same pair ID.
pair_endpoints AS (
    SELECT id, CASE WHEN gb_entry = $1 THEN us_entry ELSE gb_entry END AS peer_id
    FROM lexicon_next.dialect_pairs
    WHERE $1 IN (gb_entry, us_entry)
),
pair_documents AS (
    SELECT e.id, e.medium_locale, e.status = 'archived' AS archived, r.document,
           r.dialect_senses, NULL::uuid AS publication_id, false AS published, e.updated_at AS version_at
    FROM (SELECT $1 AS id UNION SELECT peer_id FROM pair_endpoints) selected
    JOIN lexicon_next.entries e ON e.id = selected.id
    JOIN lexicon_next.draft_revisions r ON r.entry_id = e.id AND r.revision = e.revision
    UNION ALL
    SELECT p.id, p.medium_locale, false, p.snapshot->'draft', r.dialect_senses, p.publication_id, true, p.published_at
    FROM (SELECT $1 AS id UNION SELECT peer_id FROM pair_endpoints) selected
    JOIN current_publications p ON p.id = selected.id
    JOIN lexicon_next.draft_revisions r ON r.entry_id = p.id AND r.revision = p.revision
),
entry_links AS (
    SELECT 'relation' AS kind, e.id AS source_id, e.medium_locale, e.archived, e.document,
           sense->>'id' AS source_node_id, rel->>'id' AS link_id,
           rel->>'relation' AS relation_type, NULL::text AS source_text,
           NULL::jsonb AS source_segments, rel AS target,
           pinned.target_publication_id, e.published, e.version_at
    FROM entry_documents e
    CROSS JOIN LATERAL jsonb_array_elements(e.document->'senses') sense
    CROSS JOIN LATERAL jsonb_array_elements(sense->'relations') rel
    LEFT JOIN LATERAL (
        SELECT item->>'publication_id' AS target_publication_id
        FROM jsonb_array_elements(e.relation_targets) item
        WHERE item->>'entry_id' = $1::uuid::text AND item->>'sense_id' = rel->>'target_sense_id'
        LIMIT 1
    ) pinned ON e.published
    WHERE rel->>'target_word_id' = $1::uuid::text

    UNION ALL

    SELECT 'phrase_component', e.id, e.medium_locale, e.archived, e.document,
           sense->>'id', component->'usage'->>'id', NULL, component->'usage'->>'literal',
           NULL, component->'usage', component->'usage'->>'target_publication_id',
           e.published, e.version_at
    FROM entry_documents e
    CROSS JOIN LATERAL jsonb_array_elements(e.document->'senses') sense
    CROSS JOIN LATERAL jsonb_array_elements(sense->'component_usages') component
    WHERE component->>'target_source' = 'lexicon_next'
      AND component->'usage'->>'state' = 'resolved'
      AND component->'usage'->>'target_word_id' = $1::uuid::text

    UNION ALL

    SELECT 'grammar_form', e.id, e.medium_locale, e.status = 'archived', r.document,
           link.source_variant_id::text, link.id::text, NULL,
           variant->'content'->>'text',
           jsonb_build_array(jsonb_build_object(
               'start', link.source_start, 'end', link.source_end, 'surface', link.source_surface
           )),
           jsonb_build_object(
               'target_form_id', link.target_form_id, 'target_variant_id', link.target_variant_id,
               'target_sense_id', link.reading_reference->>'sense_id'
           ),
           link.target_publication_id::text, false, e.updated_at
    FROM lexicon_next.grammar_form_links link
    JOIN lexicon_next.entries e ON e.id = link.entry_id
    JOIN lexicon_next.draft_revisions r ON r.entry_id = e.id AND r.revision = e.revision
    CROSS JOIN LATERAL jsonb_path_query(
        r.document, '$.grammar_structures[*].variants[*] ? (@.id == $id)',
        jsonb_build_object('id', link.source_variant_id)
    ) variant
    WHERE link.target_source = 'lexicon_next' AND link.target_word_id = $1

    UNION ALL

    SELECT 'grammar_form', e.id, e.medium_locale, e.archived, e.document,
           variant->>'id', link->>'id', NULL, variant->'content'->>'text', link->'source_segments',
           link || jsonb_build_object('target_sense_id', link->'reading_reference'->>'sense_id'),
           link->>'target_publication_id', true, e.version_at
    FROM entry_documents e
    CROSS JOIN LATERAL jsonb_path_query(e.document, '$.grammar_structures[*].variants[*]') variant
    CROSS JOIN LATERAL jsonb_array_elements(variant->'form_links') link
    WHERE e.published AND link->>'target_source' = 'lexicon_next'
      AND link->>'target_word_id' = $1::uuid::text

    UNION ALL

    SELECT 'dialect_pair', peer.id, peer.medium_locale, peer.archived, peer.document,
           binding->>'sense_id', local_binding->>'pair_id', NULL, NULL,
           NULL, jsonb_build_object('target_sense_id', local_binding->>'sense_id'),
           target.publication_id::text, peer.published, peer.version_at
    FROM pair_documents target
    CROSS JOIN LATERAL jsonb_array_elements(target.dialect_senses) local_binding
    JOIN pair_endpoints pair ON pair.id = (local_binding->>'pair_id')::uuid
    JOIN pair_documents peer ON peer.id = pair.peer_id AND peer.published = target.published
    CROSS JOIN LATERAL jsonb_array_elements(peer.dialect_senses) binding
    WHERE target.id = $1
      AND binding->>'pair_id' = local_binding->>'pair_id'
),
sentence_links AS (
    SELECT s.id AS source_id, link.source_variant_id::text AS source_node_id,
           link.id::text AS link_id, variant->'content'->>'text' AS source_text,
           link.source_segments, jsonb_build_object(
               'target_form_id', link.target_form_id, 'target_variant_id', link.target_variant_id,
               'target_sense_id', link.target_sense_id
           ) AS target,
           link.target_publication_id::text AS target_publication_id,
           false AS published, s.updated_at AS version_at
    FROM lexicon_next.sentence_associations link
    JOIN lexicon_next.sentences s ON s.id = link.sentence_id
    CROSS JOIN LATERAL jsonb_path_query(
        s.document, '$.variants[*] ? (@.id == $id)', jsonb_build_object('id', link.source_variant_id)
    ) variant
    WHERE $2 AND link.target_source = 'lexicon_next' AND link.target_word_id = $1
      AND link.state IN ('linked', 'entry_only')

    UNION ALL

    SELECT (sentence->>'id')::uuid, variant->>'id', link->>'id',
           variant->'content'->>'text', link->'source_segments', link->'target',
           link->'target'->>'target_publication_id', true, p.published_at
    FROM current_publications p
    CROSS JOIN LATERAL jsonb_array_elements(p.snapshot->'sentence_resources') sentence
    CROSS JOIN LATERAL jsonb_array_elements(sentence->'draft'->'variants') variant
    CROSS JOIN LATERAL jsonb_array_elements(variant->'associations') link
    WHERE $2 AND jsonb_path_exists(
        p.snapshot, '$.sentence_resources[*].draft.variants[*].associations[*].target ? (
            @.target_source == "lexicon_next" && @.target_entry_id == $id
        )', jsonb_build_object('id', $1::uuid)
    )
      AND link->'target'->>'target_source' = 'lexicon_next'
      AND link->'target'->>'target_entry_id' = $1::uuid::text
      AND link->'target'->>'state' IN ('linked', 'entry_only')
),
candidates AS (
    SELECT kind, source_id, medium_locale AS source_medium_locale, archived AS source_archived,
           NULLIF(document->>'headword', '') AS source_name,
           source_node_id, link_id, relation_type, source_text, source_segments, target,
           target_publication_id, published, version_at
    FROM entry_links
    UNION ALL
    SELECT 'sentence', source_id, NULL, false, NULL, source_node_id, link_id,
           NULL, source_text, source_segments, target, target_publication_id, published, version_at
    FROM sentence_links
),
revisions AS (
    SELECT *, bool_or(NOT published) OVER reference AS in_draft,
           bool_or(published) OVER reference AS in_publication,
           row_number() OVER (reference ORDER BY published, version_at DESC, source_text) AS version_rank
    FROM candidates
    WINDOW reference AS (
        PARTITION BY kind, source_id, source_node_id, link_id, relation_type,
                     target->>'target_sense_id', target->>'target_form_id', target->>'target_variant_id'
    )
),
references_page AS (
    SELECT kind, source_id, source_medium_locale, source_archived, source_name, source_node_id,
           link_id, relation_type, source_text, COALESCE(source_segments, '[]') AS source_segments,
           target->>'target_sense_id' AS target_sense_id, target->>'target_form_id' AS target_form_id,
           target->>'target_variant_id' AS target_variant_id, target_publication_id,
           in_draft, in_publication
    FROM revisions
    WHERE version_rank = 1
    ORDER BY in_publication DESC, source_archived, kind, source_id, source_node_id, link_id,
             relation_type, target_sense_id, target_form_id, target_variant_id
    LIMIT $3 OFFSET $4
)
SELECT (SELECT count(*) FROM revisions WHERE version_rank = 1),
       COALESCE(
           (SELECT jsonb_agg(to_jsonb(p) ORDER BY in_publication DESC, source_archived, kind,
                       source_id, source_node_id, link_id, relation_type, target_sense_id,
                       target_form_id, target_variant_id) FROM references_page p),
           '[]'::jsonb
       )
