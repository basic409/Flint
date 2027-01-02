SELECT id, s.title,
COALESCE((SELECT MIN(sequence)-1 FROM session_events WHERE session_id='chat-'||s.id
  AND turn_no=(SELECT MAX(turn_no) FROM turns WHERE session_id='chat-'||s.id)),0), c.provider_id,c.model_id,c.effort,s.workspace_id,s.mode,
  cli.chat IS NOT NULL,s.pinned,s.planner,cli.profile_id,s.parent_session_id,s.forked_from_turn
FROM desktop_sessions s LEFT JOIN desktop_choices c ON c.chat=s.id
LEFT JOIN desktop_cli_choices cli ON cli.chat=s.id
