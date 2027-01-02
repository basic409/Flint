-- Drive LIMIT from one ordered cursor. Each optional owner is a unique
-- lookup, so even a missing owner reaches the reader as an invalid row.
SELECT e.sequence,e.timestamp_ms,
       CASE WHEN c.run_id IS NULL THEN a.stream_task
            WHEN a.stream_task IS NULL THEN t.task_id END,
       coalesce(a.stream_turn,t.turn_id),e.payload_json
FROM session_events e
LEFT JOIN ask_requests a USING(session_id,turn_no)
LEFT JOIN code_tasks c USING(session_id,turn_no)
LEFT JOIN task_executions t ON t.run_id=c.run_id AND t.session_id=e.session_id
WHERE e.session_id=?1 AND e.sequence>?2
ORDER BY e.sequence LIMIT ?3
