SELECT r.stream_turn,c.turn_no,c.path,c.diff_id,COALESCE(u.completed,0),
CASE WHEN u.completed THEN EXISTS(
    SELECT 1 FROM desktop_redo rd WHERE rd.session_id=c.session_id AND rd.turn_no=c.turn_no
) ELSE 0 END,
a.byte_len,a.inline_text,a.blob_hash,a.preview,w.repository,w.checkout,w.branch,w.base_commit
FROM desktop_changes c
JOIN ask_requests r USING(session_id,turn_no) LEFT JOIN desktop_undo u USING(session_id,turn_no)
LEFT JOIN desktop_worktrees w USING(session_id,turn_no)
JOIN artifacts a ON a.session_id=c.session_id AND a.turn_no=c.turn_no AND a.call_id=c.diff_id AND a.kind='diff'
WHERE c.session_id=?1 AND c.turn_no<?2 ORDER BY c.turn_no DESC,c.path LIMIT 97
