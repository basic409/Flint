SELECT e.sequence,e.timestamp_ms,a.stream_task,a.stream_turn,e.payload_json
FROM session_events e JOIN turn_owners a USING(session_id,turn_no)
WHERE e.session_id=?1 AND e.sequence>?2
  AND e.sequence<=coalesce((
      SELECT sequence FROM session_events
      WHERE session_id=?1 AND sequence>?2
      ORDER BY sequence LIMIT 1 OFFSET ?3-1
  ),9223372036854775807)
ORDER BY e.sequence LIMIT ?3
