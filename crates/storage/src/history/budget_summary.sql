WITH day(start_ms) AS MATERIALIZED (
   SELECT unixepoch('now','start of day')*1000
)
SELECT session_id IS ?1,
       coalesce(recorded_at_ms>=start_ms AND recorded_at_ms<start_ms+86400000,0),
       json_extract(snapshot_json,'$.cost'),
       request_id IS json_extract(snapshot_json,'$.request_id')
FROM day CROSS JOIN usage_snapshots
WHERE inherited=0 AND (session_id=?1 OR
   (recorded_at_ms>=start_ms AND recorded_at_ms<start_ms+86400000))
