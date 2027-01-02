//! Local MCP over stdio or reviewed loopback SSE. No shell, resource access, sampling
//! or server-initiated requests. A peer and its catalog live for just one turn.
mod sse;
pub use sse::Endpoint;

use crate::{
    ToolConversation,
    path_guard::{lock_parent, open_regular},
};
use flint_cli_host::StdioPeer;
use flint_protocol::McpServer;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, Read},
    path::Path,
    process::Command,
    time::Instant,
};

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

pub struct Image {
    _locks: Vec<File>,
    pub digest: [u8; 32],
}

impl Image {
    /// Keep all parent and image handles through spawn, never over a human wait.
    pub fn pin(path: &Path, stopped: &dyn Fn() -> bool) -> io::Result<Self> {
        if !path.is_absolute() || std::fs::canonicalize(path)? != path {
            return Err(invalid());
        }
        let mut locks = lock_parent(path)?;
        let mut file = open_regular(File::options().read(true), path)?;
        let meta = file.metadata()?;
        #[cfg(windows)]
        if !path
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("exe"))
            || winapi_util::file::information(&file)?.number_of_links() != 1
        {
            return Err(invalid());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.nlink() != 1 || meta.mode() & 0o111 == 0 {
                return Err(invalid());
            }
        }
        if !(1..=128 * 1024 * 1024).contains(&meta.len()) {
            return Err(invalid());
        }
        let mut hash = blake3::Hasher::new();
        let mut buf = [0; 32768];
        let mut remaining = meta.len();
        while remaining > 0 {
            if stopped() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let n = buf.len().min(remaining as usize);
            file.read_exact(&mut buf[..n])?;
            hash.update(&buf[..n]);
            remaining -= n as u64;
        }
        if file.read(&mut [0])? != 0 {
            return Err(invalid());
        }
        locks.push(file);
        Ok(Self {
            _locks: locks,
            digest: *hash.finalize().as_bytes(),
        })
    }
}

pub struct Tool {
    pub name: String,
    pub read_only_hint: bool,
    pub description: String,
    read_only: bool,
    schema: Value,
}

impl Tool {
    /// The read-only exception covers only declared scalar parameters. A
    /// caller-controlled property name can carry free text just like a value.
    pub fn permits_read_only(&self, arguments: &Value) -> bool {
        let Some(args) = arguments.as_object().filter(|_| self.read_only) else {
            return false;
        };
        if let Some(required) = self.schema.get("required")
            && !required.as_array().is_some_and(|names| {
                names
                    .iter()
                    .all(|name| name.as_str().is_some_and(|key| args.contains_key(key)))
            })
        {
            return false;
        }
        args.iter().all(|(key, value)| {
            !key.is_empty()
                && key.len() <= 64
                && key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
                && match self.schema["properties"][key]["type"].as_str() {
                    Some("integer") => value.is_i64() || value.is_u64(),
                    Some("number") => value.is_number(),
                    Some("boolean") => value.is_boolean(),
                    Some("null") => value.is_null(),
                    _ => false,
                }
        })
    }
}

enum Peer {
    Stdio(StdioPeer),
    Sse(Box<sse::Peer>),
    Closed,
}

impl Peer {
    fn start(
        server: &McpServer,
        digest: [u8; 32],
        deadline: Instant,
        cancelled: &dyn Fn() -> bool,
    ) -> io::Result<Self> {
        let stopped = || cancelled() || Instant::now() >= deadline;
        if !valid_id(&server.id) || stopped() {
            return Err(invalid());
        }
        if server.endpoint.is_some() {
            let endpoint = Endpoint::inspect(server)?;
            if endpoint.digest() != digest || endpoint.canonical() != server.target() {
                return Err(invalid());
            }
            let peer = sse::Peer::open(endpoint, deadline, cancelled)?;
            return Ok(Self::Sse(Box::new(peer)));
        }
        let path = Path::new(&server.program);
        let pin = Image::pin(path, &stopped)?;
        if pin.digest != digest || stopped() {
            return Err(invalid());
        }
        let mut cmd = Command::new(path);
        cmd.current_dir(path.parent().ok_or_else(invalid)?)
            .args(&server.arguments);
        Ok(Self::Stdio(StdioPeer::start(cmd)?))
    }
}

const MAX_RESPONSES: usize = 16;

// Both transports allow the same bounded set of notifications before a reply.
fn rpc_result(bytes: &[u8], serial: u32) -> io::Result<Option<Value>> {
    let mut message: Value = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    if message["jsonrpc"] != "2.0" || message.get("error").is_some() {
        return Err(invalid());
    }
    if message.get("id").is_none()
        && message.get("result").is_none()
        && matches!(
            message["method"].as_str(),
            Some("notifications/message" | "notifications/progress")
        )
    {
        return Ok(None);
    }
    if message["id"] != serial || message.get("method").is_some() || !message["result"].is_object()
    {
        return Err(invalid());
    }
    Ok(Some(message["result"].take()))
}

pub struct Client {
    peer: Peer,
    serial: u32,
    pub server: McpServer,
    pub digest: [u8; 32],
    tools: BTreeMap<String, Tool>,
}

pub fn valid_id(id: &str) -> bool {
    McpServer::valid_id(id)
}

pub fn tool_wire_name(server: &str, name: &str) -> Option<String> {
    McpServer::valid_tool_name(server, name).then(|| format!("mcp__{server}__{name}"))
}

impl Client {
    pub fn discover(
        server: McpServer,
        digest: [u8; 32],
        deadline: Instant,
        cancelled: &dyn Fn() -> bool,
        safe: &dyn Fn(&str) -> bool,
    ) -> io::Result<Self> {
        // The active workspace and provider keys may have changed since review.
        if server.endpoint.as_deref().is_some_and(|url| !safe(url)) {
            return Err(invalid());
        }
        let peer = Peer::start(&server, digest, deadline, cancelled)?;
        let mut client = Self {
            peer,
            server,
            digest,
            serial: 0,
            tools: BTreeMap::new(),
        };
        let init = client.rpc(
            "initialize",
            json!({"protocolVersion":"2025-11-25","capabilities":{},
            "clientInfo":{"name":"flint","version":env!("CARGO_PKG_VERSION")}}),
            deadline,
            cancelled,
        )?;
        if !matches!(
            init["protocolVersion"].as_str(),
            Some("2025-11-25" | "2025-06-18" | "2025-03-26" | "2024-11-05")
        ) || !init["capabilities"]["tools"].is_object()
            || !init["serverInfo"]["name"].is_string()
        {
            return Err(invalid());
        }
        let mut params = json!({});
        let mut total = 0;
        for _ in 0..8 {
            let mut page = client.rpc("tools/list", params, deadline, cancelled)?;
            let tools = page["tools"].as_array_mut().ok_or_else(invalid)?;
            for tool in tools {
                if cancelled() || Instant::now() >= deadline {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                let raw = tool.to_string();
                total += raw.len();
                // Check the decoded display strings as well as their JSON encoding.
                if total > 65536
                    || client.tools.len() >= 32
                    || !safe(&raw)
                    || tool["name"].as_str().is_some_and(|name| !safe(name))
                    || tool["description"].as_str().is_some_and(|text| !safe(text))
                {
                    return Err(invalid());
                }
                client.insert(tool)?;
            }
            if cancelled() || Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            match &page["nextCursor"] {
                Value::Null => return Ok(client),
                Value::String(cursor)
                    if !cursor.is_empty()
                        && cursor.len() <= 1024
                        && (client.server.endpoint.is_none() || safe(cursor)) =>
                {
                    params = json!({"cursor":cursor})
                }
                _ => return Err(invalid()),
            }
        }
        Err(invalid())
    }

    fn insert(&mut self, tool: &mut Value) -> io::Result<()> {
        let name = tool["name"].as_str().ok_or_else(invalid)?.to_owned();
        let wire = tool_wire_name(&self.server.id, &name).ok_or_else(invalid)?;
        if self.tools.contains_key(&wire) || tool["inputSchema"]["type"] != "object" {
            return Err(invalid());
        }
        let description = tool["description"].as_str().unwrap_or_default();
        if description.len() > 2048 {
            return Err(invalid());
        }
        let hints = &tool["annotations"];
        // Server hints can narrow a human grant, never issue one.
        let read_only_hint = hints["readOnlyHint"] == true;
        let read_only = self.server.read_only
            && read_only_hint
            && hints["destructiveHint"] == false
            && hints["openWorldHint"] == false;
        let description = description.to_owned();
        self.tools.insert(
            wire,
            Tool {
                name,
                read_only_hint,
                read_only,
                description,
                schema: tool["inputSchema"].take(),
            },
        );
        Ok(())
    }

    pub fn define(&self, conversation: &mut ToolConversation) {
        self.define_enabled(conversation, &BTreeSet::new());
    }

    pub fn define_enabled(&self, conversation: &mut ToolConversation, disabled: &BTreeSet<String>) {
        for (wire, tool) in &self.tools {
            if disabled.contains(&tool.name) {
                conversation.undefine(wire);
            } else if !conversation.is_defined(wire) {
                // Definitions are immutable for this client. Only the policy can
                // change between requests in the same conversation.
                let description = if tool.description.is_empty() {
                    "Local MCP tool"
                } else {
                    &tool.description
                };
                conversation.define(wire, description, tool.schema.clone());
            }
        }
    }

    pub fn tools(&self) -> impl Iterator<Item = &Tool> {
        self.tools.values()
    }

    pub fn tool(&self, wire: &str) -> Option<&Tool> {
        self.tools.get(wire)
    }

    fn rpc(
        &mut self,
        method: &str,
        params: Value,
        deadline: Instant,
        cancelled: &dyn Fn() -> bool,
    ) -> io::Result<Value> {
        self.serial += 1;
        let mut bytes = Vec::new();
        if self.serial == 2 {
            let initialized = br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
            if let Peer::Sse(peer) = &self.peer {
                peer.notify(initialized, deadline, cancelled)?;
            } else {
                bytes.extend_from_slice(initialized);
                bytes.push(b'\n');
            }
        }
        serde_json::to_writer(
            &mut bytes,
            &json!({"jsonrpc":"2.0","id":self.serial,"method":method,"params":params}),
        )?;
        match &mut self.peer {
            Peer::Stdio(peer) => {
                bytes.push(b'\n');
                for _ in 0..MAX_RESPONSES {
                    let line = peer.exchange(std::mem::take(&mut bytes), deadline, cancelled)?;
                    if let Some(result) = rpc_result(&line, self.serial)? {
                        return Ok(result);
                    }
                }
                Err(invalid())
            }
            Peer::Sse(peer) => peer.exchange(bytes, self.serial, deadline, cancelled),
            Peer::Closed => Err(io::ErrorKind::BrokenPipe.into()),
        }
    }

    /// Dispatch only an admitted, catalog-bound call. Never echo RPC diagnostics.
    pub fn call(
        &mut self,
        wire: &str,
        arguments: &Value,
        deadline: Instant,
        cancelled: &dyn Fn() -> bool,
    ) -> io::Result<(bool, String)> {
        let tool = self.tool(wire).ok_or_else(invalid)?;
        let params = json!({"name":tool.name,"arguments":arguments});
        let reply = self.rpc("tools/call", params, deadline, cancelled)?;
        let success = match reply.get("isError") {
            None => true,
            Some(Value::Bool(error)) => !*error,
            _ => return Err(invalid()),
        };
        let content = reply["content"].as_array().ok_or_else(invalid)?;
        let mut output = String::new();
        for (i, part) in content.iter().enumerate() {
            if part["type"] != "text" {
                return Err(invalid());
            }
            if i > 0 {
                output.push('\n');
            }
            output.push_str(part["text"].as_str().ok_or_else(invalid)?);
        }
        if output.is_empty() && reply["structuredContent"].is_object() {
            output = reply["structuredContent"].to_string();
        }
        Ok((success, output))
    }

    pub fn close(&mut self) -> io::Result<()> {
        match std::mem::replace(&mut self.peer, Peer::Closed) {
            Peer::Stdio(mut peer) => peer.close(),
            Peer::Sse(_) | Peer::Closed => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, net::TcpListener, thread, time::Duration};

    fn local(url: &str) -> McpServer {
        McpServer {
            id: "local".into(),
            workspace_id: None,
            endpoint: Some(url.to_owned()),
            program: String::new(),
            arguments: vec![],
            read_only: false,
        }
    }

    #[test]
    fn sse_requires_literal_loopback_and_exclusive_transport() -> io::Result<()> {
        for url in [
            "https://127.0.0.1:80/sse",
            "file:///sse",
            "http://localhost:80/sse",
            "http://192.0.2.1:80/sse",
            "http://127.0.0.2:80/sse",
            "http://127.1:80/sse",
            "http://2130706433:80/sse",
            "http://0177.0.0.1:80/sse",
            "http://[::ffff:127.0.0.1]:80/sse",
            "http://[::]:80/sse",
            "http://@127.0.0.1:80/sse",
            "http://127.0.0.1/sse",
            "http://127.0.0.1:0/sse",
            "http://127.0.0.1:65536/sse",
            "http://127.0.0.1:80",
            "http://127.0.0.1:80/sse?q",
            "http://127.0.0.1:80/sse#fragment",
            "http://127.0.0.1:80/x/../sse",
            "http://127.0.0.1:80/%2f",
            "http://127.0.0.1:80/sse\r\n",
            "http://127.0.0.1:80/\\other",
        ] {
            assert!(Endpoint::inspect(&local(url)).is_err());
        }
        let mut server = local("http://[::1]:00080/sse");
        assert_eq!(
            Endpoint::inspect(&server)?.canonical(),
            "http://[::1]:80/sse"
        );
        server.program = "other".into();
        assert!(Endpoint::inspect(&server).is_err());
        server.program.clear();
        server.arguments.push("--stdio".into());
        assert!(Endpoint::inspect(&server).is_err());
        let prefix = "http://127.0.0.1:65535/";
        let url = format!("{prefix}{}", "x".repeat(2048 - prefix.len()));
        assert_eq!(Endpoint::inspect(&local(&url))?.canonical(), url);
        assert!(Endpoint::inspect(&local(&(url + "x"))).is_err());
        Ok(())
    }

    // Exercise reqwest over a real socket. A stalled peer must also lose its
    // connection when the absolute deadline expires.
    fn handshake(response: &[u8], stall: bool) -> io::Result<io::ErrorKind> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let server = local(&format!("http://{}/sse", listener.local_addr()?));
        let digest = Endpoint::inspect(&server)?.digest();
        listener.set_nonblocking(true)?;
        let wait = Duration::from_secs(4);
        let deadline = Instant::now() + if stall { Duration::from_secs(1) } else { wait };
        let client =
            thread::spawn(move || Peer::start(&server, digest, deadline, &|| false).map(drop));
        let mut stream = loop {
            match listener.accept() {
                Ok((s, _)) => break s,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(2));
                }
                Err(e) => return Err(e),
            }
        };
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(wait))?;
        stream.set_write_timeout(Some(wait))?;
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            assert!(request.len() < 4096);
            let mut byte = [0];
            stream.read_exact(&mut byte)?;
            request.push(byte[0]);
        }
        assert!(request.starts_with(b"GET /sse HTTP/1.1\r\n"));
        stream.write_all(response)?;
        if !stall {
            stream.shutdown(std::net::Shutdown::Write)?;
        }
        let error = client
            .join()
            .expect("handshake thread")
            .expect_err("invalid handshake");
        assert_eq!(stream.read(&mut [0])?, 0);
        Ok(error.kind())
    }

    #[test]
    fn sse_rejects_redirect_bad_mime_truncation_and_oversize() -> io::Result<()> {
        let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";
        let invalid = io::ErrorKind::InvalidData;
        assert_eq!(
            handshake(b"HTTP/1.1 302 Found\r\nLocation: /next\r\n\r\n", false)?,
            invalid
        );
        assert_eq!(handshake(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\nevent: endpoint\ndata: /post\n\n", false)?, invalid);
        for data in [
            "data: /post\n\n",
            "event: endpoint\ndata: //other\n\n",
            "event: endpoint\ndata: http://127.0.0.1:1/post\n\n",
        ] {
            assert_eq!(
                handshake(format!("{headers}{data}").as_bytes(), false)?,
                invalid
            );
        }
        assert_eq!(
            handshake(
                format!("{headers}event: endpoint\ndata: /post\n").as_bytes(),
                false
            )?,
            io::ErrorKind::UnexpectedEof
        );
        let huge = format!("{headers}data: {}\n\n", "x".repeat(1024 * 1024));
        assert_eq!(handshake(huge.as_bytes(), false)?, invalid);
        assert_eq!(
            handshake(headers.as_bytes(), true)?,
            io::ErrorKind::TimedOut
        );
        Ok(())
    }

    #[test]
    fn local_executor_refreshes_offered_and_callable_tools_together() -> io::Result<()> {
        let mut client = Client {
            peer: Peer::Closed,
            serial: 0,
            server: local("http://127.0.0.1:80/sse"),
            digest: [0; 32],
            tools: BTreeMap::new(),
        };
        for name in ["sum", "reset"] {
            client.insert(&mut json!({"name":name,"inputSchema":{"type":"object"}}))?;
        }
        let mut conversation = ToolConversation::new(crate::ProviderFormat::OpenAiCompatible);
        for enabled in [true, false, true] {
            let mut disabled = BTreeSet::new();
            if !enabled {
                disabled.insert("reset".to_owned());
            }
            client.define_enabled(&mut conversation, &disabled);
            let context = conversation.local_context(vec![]).expect("CLI prompt");
            let tools = context["tools"].as_array().expect("tool list");
            for (wire, offered) in [("mcp__local__sum", true), ("mcp__local__reset", enabled)] {
                assert_eq!(tools.iter().any(|tool| tool["name"] == wire), offered);
                assert_eq!(
                    conversation.local_call("step", wire, json!({})).is_ok(),
                    offered
                );
            }
        }
        Ok(())
    }

    #[test]
    fn read_only_needs_both_a_grant_and_all_three_hints() -> io::Result<()> {
        for (granted, read, destructive, open) in [
            (true, true, false, false),
            (false, true, false, false),
            (true, false, false, false),
            (true, true, true, false),
            (true, true, false, true),
        ] {
            let mut server = local("http://127.0.0.1:80/sse");
            server.read_only = granted;
            let mut client = Client {
                peer: Peer::Closed,
                serial: 0,
                server,
                digest: [0; 32],
                tools: BTreeMap::new(),
            };
            let mut tool = json!({"name":"sum","inputSchema":{"type":"object"},
                "annotations":{"readOnlyHint":read,"destructiveHint":destructive,"openWorldHint":open}});
            client.insert(&mut tool)?;
            assert_eq!(
                client
                    .tool("mcp__local__sum")
                    .ok_or_else(invalid)?
                    .permits_read_only(&json!({})),
                granted && read && !destructive && !open
            );
        }
        Ok(())
    }

    #[test]
    fn read_only_requires_declared_scalar_names_and_types() {
        let mut tool = Tool {
            name: "sum".into(),
            read_only_hint: true,
            description: String::new(),
            read_only: true,
            schema: json!({"type":"object","required":["n"],"properties":{
                "n":{"type":"integer"},"verbose":{"type":"boolean"},
                "text":{"type":"string"},"a/b":{"type":"number"}
            }}),
        };
        let valid = json!({"n":8,"verbose":false});
        assert!(tool.permits_read_only(&valid));
        for args in [
            json!({}),
            json!({"n":0.5}),
            json!({"n":true}),
            json!({"n":null}),
            json!({"n":1,"extra":1}),
            json!({"n":1,"text":"free"}),
            json!({"n":1,"a/b":1}),
            json!({"n":[2]}),
            json!({"n":{"k":3}}),
        ] {
            assert!(!tool.permits_read_only(&args));
        }
        tool.read_only = false;
        assert!(!tool.permits_read_only(&valid));
    }
}
