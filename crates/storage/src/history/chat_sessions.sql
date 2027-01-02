SELECT id, s.title,
COALESCE((SELECT MIN(sequence)-1 FROM session_events WHERE session_id='chat-'||s.id
  AND turn_no=(SELECT MAX(turn_no) FROM turns WHERE session_id='chat-'||s.id)),0), c.provider_id,c.model_id,c.effort,s.workspace_id,s.mode,
  cli.chat IS NOT NULL,s.pinned,s.planner,cli.profile_id,
  COALESCE((SELECT group_concat(tag,char(31)) FROM session_tags
            WHERE session_id='chat-'||s.id),'')
FROM desktop_sessions s LEFT JOIN desktop_choices c ON c.chat=s.id
LEFT JOIN desktop_cli_choices cli ON cli.chat=s.id
WHERE archived=?1 AND (s.pinned,s.updated_at,s.id)<(?2,?3,?4)
ORDER BY s.pinned DESC,s.updated_at DESC,s.id DESC LIMIT 51
