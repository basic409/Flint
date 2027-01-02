SELECT s.snapshot_id,s.turn_id,f.path,w.checkout,s.created_at_ms,f.existed,f.byte_len,w.repository
FROM snapshots s JOIN snapshot_files f USING(snapshot_id)
LEFT JOIN ask_requests r ON r.session_id=s.session_id AND r.stream_turn=s.turn_id
LEFT JOIN desktop_worktrees w ON w.session_id=s.session_id AND w.turn_no=r.turn_no
WHERE s.session_id=?1 AND f.target_index=0
  AND NOT EXISTS(SELECT 1 FROM snapshot_files extra
      WHERE extra.snapshot_id=s.snapshot_id AND extra.target_index>0)
ORDER BY s.created_at_ms DESC,s.snapshot_id DESC LIMIT 1025
