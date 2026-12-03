-- Only a currently approved publication can supply a new learning reference.
CREATE VIEW learning_source.next_search_surfaces AS
SELECT e.id AS entry_id, n.publication_id, n.surface, n.surface AS normalized_surface
FROM learning_source.next_entries e
JOIN learning_source.next_surfaces n ON n.publication_id = e.current_publication_id;

-- The dictionary exposes the latest frozen publication independently of teaching review.
CREATE VIEW lexicon_next.dictionary_publications AS
SELECT e.id AS entry_id, e.kind, e.medium_locale, p.id AS publication_id, p.snapshot
FROM lexicon_next.entries e
JOIN LATERAL (
    SELECT id, snapshot FROM lexicon_next.publications
    WHERE entry_id=e.id ORDER BY lifecycle_revision DESC LIMIT 1
) p ON true
WHERE e.status='published' AND e.target_language='en'
  AND NOT EXISTS (SELECT FROM lexicon_next.test_resource_entries t WHERE t.entry_id=e.id);
