use super::{History, HistoryError, Result};
use flint_protocol::McpServer;
use rusqlite::params;
use std::collections::BTreeSet;

impl History {
    pub fn mcp_request_id(&self) -> Result<String> {
        Ok(self
            .db
            .query_row("SELECT 'mcp:'||lower(hex(randomblob(16)))", [], |row| {
                row.get(0)
            })?)
    }

    pub fn interrupt_mcp_approvals(&self, now: u64) -> Result<()> {
        let now = i64::try_from(now).map_err(|_| HistoryError::Invalid("MCP timestamp"))?;
        self.db.execute("UPDATE permission_requests SET state='denied',
            resolved_at_ms=COALESCE(resolved_at_ms,?1), revoked_at_ms=?1,revocation_reason='interrupted'
            WHERE operation='register_mcp' AND state IN ('pending','approved')",[now])?;
        Ok(())
    }

    pub fn register_mcp(&self, server: &McpServer, digest: [u8; 32], approval: &str) -> Result<()> {
        let data =
            serde_json::to_string(server).map_err(|_| HistoryError::Invalid("MCP config"))?;
        let binding = stored_binding(&data, digest)?;
        if self.db.execute(
            "INSERT INTO desktop_mcp(id,workspace_id,data,digest,approval,transport)
           SELECT ?1,?2,?3,?4,request_id,?7 FROM permission_requests
           WHERE request_id=?5 AND operation='register_mcp' AND state='consumed'
           AND operation_fingerprint=?6 AND (SELECT count(*) FROM desktop_mcp)<16",
            params![
                server.id,
                server.workspace_id,
                data,
                digest,
                approval,
                binding,
                transport(server)?
            ],
        )? != 1
        {
            return Err(HistoryError::Invalid("MCP registration refused"));
        }
        Ok(())
    }

    pub fn mcp_servers(&self) -> Result<Vec<(McpServer, [u8; 32])>> {
        let mut stmt = self.db.prepare(
            "SELECT m.id,m.workspace_id,m.data,m.digest,p.operation_fingerprint,m.transport
            FROM desktop_mcp m JOIN permission_requests p ON p.request_id=m.approval
            WHERE p.operation='register_mcp' AND p.state='consumed' ORDER BY m.id LIMIT 17",
        )?;
        let mut rows = stmt.query([])?;
        let mut servers = Vec::new();
        while let Some(row) = rows.next()? {
            let invalid = HistoryError::Invalid("invalid MCP registration");
            let data: String = row.get(2)?;
            let server: McpServer =
                serde_json::from_str(&data).map_err(|_| HistoryError::Invalid("MCP config"))?;
            let digest = row.get(3)?;
            if servers.len() >= 16
                || server.id != row.get::<_, String>(0)?
                || server.workspace_id != row.get::<_, Option<u32>>(1)?
                || transport(&server)? != row.get::<_, String>(5)?
                || stored_binding(&data, digest)? != row.get::<_, [u8; 32]>(4)?
            {
                return Err(invalid);
            }
            servers.push((server, digest));
        }
        Ok(servers)
    }

    /// Policy is mutable independently of the exact, approved registration bytes.
    pub fn set_mcp_tool_policy(&self, id: &str, disabled: &BTreeSet<String>) -> Result<()> {
        validate_policy(id, disabled)?;
        let data = serde_json::to_string(disabled)
            .map_err(|_| HistoryError::Invalid("invalid MCP tool policy"))?;
        if self.db.execute(
            "UPDATE desktop_mcp SET disabled_tools=?2 WHERE id=?1",
            params![id, data],
        )? != 1
        {
            return Err(HistoryError::Invalid("unknown MCP registration"));
        }
        Ok(())
    }

    pub fn mcp_disabled_tools(&self, id: &str) -> Result<BTreeSet<String>> {
        let data: String = self.db.query_row(
            "SELECT disabled_tools FROM desktop_mcp WHERE id=?1",
            [id],
            |row| row.get(0),
        )?;
        let disabled = serde_json::from_str(&data)
            .map_err(|_| HistoryError::Invalid("invalid MCP tool policy"))?;
        validate_policy(id, &disabled)?;
        Ok(disabled)
    }

    pub fn remove_mcp(&self, id: &str) -> Result<()> {
        if self
            .db
            .execute("DELETE FROM desktop_mcp WHERE id=?1", [id])?
            != 1
        {
            return Err(HistoryError::Invalid("unknown MCP registration"));
        }
        Ok(())
    }
}

fn validate_policy(id: &str, disabled: &BTreeSet<String>) -> Result<()> {
    if !McpServer::valid_id(id)
        || disabled.len() > McpServer::MAX_DISABLED_TOOLS
        || disabled
            .iter()
            .any(|name| !McpServer::valid_tool_name(id, name))
    {
        return Err(HistoryError::Invalid("invalid MCP tool policy"));
    }
    Ok(())
}

pub fn mcp_binding(server: &McpServer, digest: [u8; 32]) -> Result<[u8; 32]> {
    transport(server)?;
    let data = serde_json::to_string(server).map_err(|_| HistoryError::Invalid("MCP config"))?;
    stored_binding(&data, digest)
}

fn transport(server: &McpServer) -> Result<&'static str> {
    match server.endpoint.as_deref() {
        None if !server.program.is_empty() => Ok("stdio"),
        Some(url)
            if !url.is_empty() && server.program.is_empty() && server.arguments.is_empty() =>
        {
            Ok("sse")
        }
        _ => Err(HistoryError::Invalid("invalid MCP transport")),
    }
}

// Hash the original serialized tuple ("register_mcp", server, digest). Re-encoding
// a legacy server here would insert an explicit null and invalidate its approval.
fn stored_binding(data: &str, digest: [u8; 32]) -> Result<[u8; 32]> {
    let digest = serde_json::to_string(&digest).map_err(|_| HistoryError::Invalid("MCP digest"))?;
    let mut hash = blake3::Hasher::new();
    hash.update(br#"["register_mcp","#);
    hash.update(data.as_bytes());
    hash.update(b",");
    hash.update(digest.as_bytes());
    hash.update(b"]");
    Ok(*hash.finalize().as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PermissionRequestRecord, PermissionRequestState};

    #[test]
    fn mcp_migration_preserves_pre_endpoint_approval_and_bytes() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut db = History::open(temp.path())?;
        db.init_desktop()?;
        db.db.execute_batch(
            "ALTER TABLE desktop_mcp DROP COLUMN transport;
                            ALTER TABLE desktop_mcp DROP COLUMN disabled_tools",
        )?;
        let data = r#"{"id":"calc","workspace_id":null,"program":"/trusted/calc","arguments":[],"read_only":false}"#;
        let digest = [7_u8; 32];
        let bytes = format!(r#"["register_mcp",{data},{}]"#, serde_json::json!(digest));
        let binding = *blake3::hash(bytes.as_bytes()).as_bytes();
        let id = db.mcp_request_id()?;
        db.register_permission_request(&PermissionRequestRecord {
            request_id: id.clone(),
            session_id: "mcp-settings".into(),
            task_id: id.clone(),
            turn_id: id.clone(),
            operation_fingerprint: binding,
            operation: "register_mcp".into(),
            target: "/trusted/calc".into(),
            arguments: vec![],
            impact: "start".into(),
            risk: "local".into(),
            created_at_ms: 1,
            expires_at_ms: 100,
            state: PermissionRequestState::Pending,
            resolved_at_ms: None,
            consumed_at_ms: None,
        })?;
        assert!(db.reply_permission_request(&id, "mcp-settings", &id, true, 2)?);
        assert!(db.consume_permission_request(&id, "mcp-settings", &id, binding, 3)?);
        db.db.execute(
            "INSERT INTO desktop_mcp(id,data,digest,approval) VALUES ('calc',?1,?2,?3)",
            params![data, digest, id],
        )?;
        drop(db);
        let db = History::open(temp.path())?;
        db.init_desktop()?;
        db.init_desktop()?;
        let servers = db.mcp_servers()?;
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].0.target(), "/trusted/calc");
        assert!(servers[0].0.endpoint.is_none());
        assert_eq!(servers[0].1, digest);
        assert!(db.mcp_disabled_tools("calc")?.is_empty());
        let disabled = BTreeSet::from(["reset".to_owned(), "save".to_owned()]);
        assert!(db.set_mcp_tool_policy("unknown", &disabled).is_err());
        db.set_mcp_tool_policy("calc", &disabled)?;
        db.set_mcp_tool_policy("calc", &disabled)?;
        drop(db);
        let db = History::open(temp.path())?;
        db.init_desktop()?;
        assert_eq!(db.mcp_disabled_tools("calc")?, disabled);
        assert_eq!(db.mcp_servers()?[0].1, digest);
        let invalid = BTreeSet::from(["reset ".to_owned()]);
        assert!(db.set_mcp_tool_policy("calc", &invalid).is_err());
        assert_eq!(db.mcp_disabled_tools("calc")?, disabled);
        db.db.execute(
            "UPDATE desktop_mcp SET disabled_tools=?1 WHERE id='calc'",
            [r#"["reset "]"#],
        )?;
        assert!(db.mcp_disabled_tools("calc").is_err());
        db.set_mcp_tool_policy("calc", &BTreeSet::new())?;
        assert!(db.mcp_disabled_tools("calc")?.is_empty());
        let saved: String = db.db.query_row(
            "SELECT data FROM desktop_mcp WHERE transport='stdio'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(saved, data);
        db.db
            .execute("UPDATE desktop_mcp SET transport='sse'", [])?;
        assert!(db.mcp_servers().is_err());
        db.db.execute(
            "UPDATE desktop_mcp SET transport='stdio', data=replace(data, 'false', 'true')",
            [],
        )?;
        assert!(db.mcp_servers().is_err());
        drop(db);
        temp.close()?;
        Ok(())
    }

    #[test]
    fn sse_binding_includes_address_transport_and_read_only_grant() -> Result<()> {
        let mut server = McpServer {
            id: "local".into(),
            workspace_id: None,
            program: String::new(),
            arguments: vec![],
            read_only: false,
            endpoint: Some("http://127.0.0.1:80/sse".into()),
        };
        let digest = [2_u8; 32];
        let binding = mcp_binding(&server, digest)?;
        let bytes = serde_json::to_vec(&("register_mcp", &server, digest)).expect("approval tuple");
        assert_eq!(binding, *blake3::hash(&bytes).as_bytes());
        server.read_only = true;
        assert_ne!(binding, mcp_binding(&server, digest)?);
        server.read_only = false;
        server.endpoint = Some("http://127.0.0.1:81/sse".into());
        assert_ne!(binding, mcp_binding(&server, digest)?);
        server.program = "program".into();
        assert!(mcp_binding(&server, digest).is_err());
        server.program.clear();
        server.endpoint = None;
        assert!(mcp_binding(&server, digest).is_err());
        Ok(())
    }
}
