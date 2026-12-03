SELECT q.row_number::bigint, matched.entry_id, matched.publication_id
FROM unnest($1::text[]) WITH ORDINALITY AS q(surface, row_number)
CROSS JOIN LATERAL (
    SELECT p.entry_id,p.id AS publication_id
    FROM learning_source.next_surfaces n
    JOIN learning_source.reviewed_publications p ON p.id=n.publication_id
    JOIN learning_source.next_entries e ON e.id=p.entry_id AND e.current_publication_id=p.id
    WHERE n.surface=q.surface
    ORDER BY entry_id
    LIMIT 3
) matched
ORDER BY q.row_number, matched.entry_id
