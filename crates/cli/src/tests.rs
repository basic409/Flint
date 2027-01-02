use super::*;
use flint_daemon::LocalHistoryServer;
use serde_json::{Value, json};
use std::env;

mod arguments;
#[path = "../tests/common/mod.rs"]
mod common;
mod decisions;
mod parity;
mod project_views;
mod workflows;

fn dispatch(args: &[&str], execute: impl FnOnce(Action<'_>) -> Result<ExitCode>) -> ExitCode {
    super::dispatch(args, &mut io::sink(), &mut io::sink(), |action, _, _| {
        execute(action)
    })
}

#[test]
fn requires_explicit_confirmation_and_rejects_ambiguous_arguments() {
    assert!(matches!(parse(&["status"]), Some(Action::Status)));
    assert!(matches!(parse(&["workspaces"]), Some(Action::Workspaces)));
    assert!(matches!(
        parse(&["approve", "chat-1", "task-1", "req-1", "--allow-once"]),
        Some(Action::Approve { approved: true, .. })
    ));
    assert!(matches!(
        parse(&["approve", "chat-1", "task-1", "req-1", "--deny"]),
        Some(Action::Approve {
            approved: false,
            ..
        })
    ));
    assert!(matches!(
        parse(&["check-worktree", "chat-1", "turn-1"]),
        Some(Action::CheckWorktree("chat-1", "turn-1"))
    ));
    assert!(matches!(
        parse(&["terminal", "chat-1", "turn-1", "--follow"]),
        Some(Action::Terminal("chat-1", "turn-1", true))
    ));
    assert!(matches!(
        parse(&["send", "chat-1", "--planner", "--text"]),
        Some(Action::Send {
            route: Route::Planner,
            text: true,
            detach: false,
            ..
        })
    ));
    for (args, expected) in [
        (&["undo", "chat-1", "turn-1"][..], false),
        (&["undo", "chat-1", "turn-1", "--confirm"], true),
    ] {
        assert!(matches!(
            parse(args),
            Some(Action::Undo {session: "chat-1", turn: "turn-1", confirm}) if confirm == expected
        ));
    }
    for args in [
        &["status", "--before", "2"][..],
        &["workspaces", "extra"],
        &["add-workspace"],
        &["add-workspace", "relative/path"],
        &["undo", "chat-1"],
        &["undo", "", "turn-1"],
        &["undo", "chat-1", " "],
        &["undo", "chat-1", "--confirm"],
        &["undo", "chat-1", "turn-1", "--force"],
        &["undo", "chat-1", "turn-1", "--confirm", "--confirm"],
        &["approve", "chat-1", "task-1", "req-1"],
        &[
            "approve",
            "chat-1",
            "task-1",
            "req-1",
            "--allow-once",
            "--deny",
        ],
        &["check-worktree", "chat-1"],
        &["terminal", "chat-1", "turn-1", "--follow", "--follow"],
        &["send", "chat-1", "--planner", "--planner"],
    ] {
        assert_eq!(
            dispatch(args, |_| panic!("invalid command must not connect")),
            ExitCode::from(2)
        );
    }
}

#[test]
fn rejects_ambiguous_commands_and_bounds_utf8_input() -> Result<()> {
    for args in [
        &["send", "chat-1", "--planner", "--cli"][..],
        &["send", "chat-1", "unintended-prompt"],
        &["send", "--cli"],
        &["sessions", "--before", "0"],
        &["events", "chat-1", "--after", "01"],
        &["events", "chat-1", "--after", "18446744073709551616"],
        &["cancel", "chat-1"],
        &["new", "-1"],
    ] {
        assert!(parse(args).is_none());
    }
    assert!(matches!(
        parse(&[
            "events",
            "chat-1",
            "--after",
            "9007199254740993",
            "--follow"
        ]),
        Some(Action::Events(_, WireU64(9007199254740993), true))
    ));
    let mut input = "测试\n第二行".as_bytes();
    assert_eq!(prompt(&mut input, true)?, "测试\n");
    assert_eq!(prompt(&mut input, false)?, "第二行");
    assert!(prompt(&mut b" \n".as_slice(), false).is_err());
    assert!(prompt(&mut [0xff].as_slice(), false).is_err());
    assert_eq!(
        prompt(&mut vec![b'a'; 65536].as_slice(), false)?.len(),
        65536
    );
    let oversized = vec![b'a'; 70000];
    let mut borrowed = oversized.as_slice();
    assert!(prompt(&mut borrowed, false).is_err());
    assert_eq!(borrowed.len(), 70000 - 65537);
    Ok(())
}

fn invoke(server: &LocalHistoryServer, args: &[&str], text: &str) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let status = run(
        parse(args).expect("valid command"),
        server.endpoint(),
        &mut text.as_bytes(),
        false,
        &mut out,
    )
    .inspect_err(|_| eprintln!("CLI command failed: {}", args[0]))?;
    assert_eq!(status, ExitCode::SUCCESS, "CLI command: {}", args[0]);
    Ok(out)
}

fn query(server: &LocalHistoryServer, args: &[&str]) -> Result<Value> {
    Ok(serde_json::from_slice(&invoke(server, args, "")?)?)
}

fn assert_failure(endpoint: &LocalHistoryEndpoint, args: &[&str], message: &str) {
    assert_error_code(endpoint, args, message, ExitCode::FAILURE);
}

fn assert_error_code(
    endpoint: &LocalHistoryEndpoint,
    args: &[&str],
    message: &str,
    expected: ExitCode,
) {
    let mut out = Vec::new();
    let code = dispatch(args, |action| {
        let result = run(action, endpoint, &mut io::empty(), false, &mut out);
        assert!(
            result
                .as_ref()
                .is_err_and(|err| err.to_string().contains(message))
        );
        result
    });
    assert_eq!(code, expected);
    assert!(out.is_empty());
}

#[test]
fn server_identity_and_idle_shutdown_release_the_endpoint_and_owner() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = temp.path().join("store");
    let server = LocalHistoryServer::desktop(&store)?;
    let identity = query(&server, &["server-info"])?;
    assert_eq!(identity["pid"], std::process::id());
    assert_eq!(
        identity["executable"],
        env::current_exe()?.to_string_lossy().as_ref()
    );
    assert_eq!(identity["version"], env!("CARGO_PKG_VERSION"));
    assert!(parse(&["daemon-stop", "--yes"]).is_none());
    assert!(matches!(
        parse(&["daemon", "stop", "--force"]),
        Some(Action::Shutdown(true))
    ));
    let _idle = connect(server.endpoint())?;
    query(&server, &["new"])?;
    assert_eq!(query(&server, &["daemon-stop"])?["type"], "Accepted");
    server.wait()?;
    let reopened = LocalHistoryServer::desktop(&store)?;
    assert_eq!(query(&reopened, &["status"])?["sessions"], 1);
    reopened.shutdown()?;
    Ok(())
}

#[test]
fn workspace_commands_share_registration_and_report_daemon_failures() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let project = temp.path().join("本地 项目");
    let path = project.to_str().expect("path");
    assert!(matches!(parse(&["add-workspace", path]), Some(Action::AddWorkspace(p)) if p == path));
    assert_failure(
        server.endpoint(),
        &["add-workspace", path],
        "项目目录不可用",
    );
    assert_eq!(query(&server, &["workspaces"])?, json!([]));
    assert_eq!(
        query(&server, &["status"])?,
        json!({
            "ok": true, "version": env!("CARGO_PKG_VERSION"), "sessions": 0, "workspaces": 0
        })
    );
    std::fs::create_dir(&project)?;
    let added = query(&server, &["add-workspace", path])?;
    assert_eq!(added["name"], "本地 项目");
    assert_eq!(added["workspace_id"], 1);
    assert_eq!(query(&server, &["add-workspace", path])?, added);
    assert_eq!(query(&server, &["workspaces"])?, json!([added]));
    query(&server, &["new", "1"])?;
    assert_failure(
        server.endpoint(),
        &["undo", "chat-1", "unknown"],
        "没有待撤销",
    );
    assert_failure(
        server.endpoint(),
        &["undo", "chat-1", "unknown", "--confirm"],
        "没有可安全撤销",
    );
    assert_error_code(
        server.endpoint(),
        &["approve", "chat-1", "task-1", "request-1", "--allow-once"],
        "没有找到对应的 ApprovalRequested",
        ExitCode::from(4),
    );
    let endpoint = server.endpoint().to_owned();
    server.shutdown()?;
    assert_error_code(
        &endpoint,
        &["status"],
        "flint-daemon desktop-serve",
        ExitCode::from(3),
    );
    Ok(())
}

#[test]
fn preview_pages_only_through_changes_and_rejects_stalled_cursors() -> Result<()> {
    let mut out = Vec::new();
    let mut cursors = Vec::new();
    preview_undo(
        "chat-1",
        "older",
        |request| {
            let Command::Changes { session_id, before } = request else {
                panic!("preview must only read changes")
            };
            assert_eq!(session_id, "chat-1");
            cursors.push(before);
            let (turn, number, path) = match before {
                None => ("recent", 3, "other.txt"),
                Some(3) => ("older", 2, "target.txt"),
                _ => panic!("unexpected cursor"),
            };
            Ok(serde_json::from_value(json!({
                "type":"Changes", "next_before":number, "files":[{
                    "turn_id":turn,"number":number,"path":path,"undone":false,
                    "diff":{"call_id":"edit","kind":"Diff","body":{"type":"Inline","text":"private diff"}}
                }]
            }))?)
        },
        &mut out,
    )?;
    assert_eq!(cursors, [None, Some(3)]);
    let preview: Value = serde_json::from_slice(&out)?;
    assert_eq!(preview["files"], json!(["target.txt"]));
    assert_eq!(preview["confirmed"], false);
    assert!(!preview.to_string().contains("private diff"));
    for (before, next) in [(None, 0), (Some(3), 3), (Some(3), 4)] {
        assert!(matches!(
            next_cursor(before, next),
            Err(LocalIpcError::InvalidFrame)
        ));
    }
    Ok(())
}

#[test]
fn catalog_actions_require_explicit_deletion_and_preserve_workspaces() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = temp.path().join("store");
    let root = temp.path().join("fixture");
    std::fs::create_dir(&root)?;
    std::fs::write(root.join("keep"), "data")?;
    let server = LocalHistoryServer::desktop(&store)?;
    query(&server, &["add-workspace", root.to_str().expect("root")])?;
    assert_eq!(query(&server, &["new", "1"])?["label"], "新对话");
    query(&server, &["new"])?;
    query(&server, &["rename", "chat-1", "测试"])?;
    query(&server, &["pin", "chat-1"])?;
    assert_eq!(
        query(&server, &["sessions"])?["sessions"][0]["pinned"],
        true
    );
    query(&server, &["archive", "chat-1"])?;
    assert_eq!(
        query(&server, &["sessions"])?["sessions"][0]["session_id"],
        "chat-2"
    );
    let archived = query(&server, &["sessions", "--archived"])?;
    assert_eq!(archived["sessions"][0]["label"], "测试");
    assert_eq!(archived["sessions"][0]["archived"], true);
    assert_eq!(query(&server, &["events", "chat-1"])?["head"], "0");
    assert!(parse(&["delete", "chat-1"]).is_none());
    assert!(parse(&["remove-workspace", "1"]).is_none());
    query(&server, &["remove-workspace", "1", "--confirm"])?;
    assert_eq!(std::fs::read_to_string(root.join("keep"))?, "data");
    assert_eq!(query(&server, &["workspaces"])?, json!([]));
    query(&server, &["archive", "chat-1", "--undo"])?;
    query(&server, &["pin", "chat-1", "--undo"])?;
    assert!(query(&server, &["sessions"])?["sessions"][0]["workspace_id"].is_null());
    assert_eq!(
        query(&server, &["export", "chat-1", "--format", "json"])?["turns"],
        json!([])
    );
    query(&server, &["delete", "chat-2", "--confirm"])?;
    server.shutdown()?;
    let reopened = LocalHistoryServer::desktop(&store)?;
    assert_eq!(query(&reopened, &["new"])?["session_id"], "chat-3");
    assert_eq!(
        query(&reopened, &["add-workspace", root.to_str().expect("root")])?["workspace_id"],
        2
    );
    reopened.shutdown()?;
    Ok(())
}

#[test]
fn finds_older_sessions_and_shares_one_owner_with_other_clients() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut desktop = connect(server.endpoint())?;
    let root = temp.path().join("项目");
    std::fs::create_dir(&root)?;
    desktop.command(&Command::AddWorkspace {
        root_path: root.to_string_lossy().into_owned(),
    })?;
    assert_eq!(query(&server, &["new", "1"])?["workspace_id"], 1);
    for _ in 0..50 {
        desktop.command(&Command::Create { workspace_id: None })?;
    }
    let list = query(&server, &["sessions"])?;
    assert_eq!(list["next_before"], 2);
    assert_eq!(
        query(&server, &["status"])?,
        json!({
            "ok":true, "version":env!("CARGO_PKG_VERSION"), "sessions":51, "workspaces":1
        })
    );
    let older = query(&server, &["sessions", "--before", "2"])?;
    assert_eq!(older["sessions"][0]["session_id"], "chat-1");
    assert_eq!(older["workspaces"][0]["name"], "项目");
    assert!(older.get("settings").is_none());
    assert_eq!(
        query(&server, &["history", "chat-1"])?["turns"],
        serde_json::json!([])
    );
    assert_eq!(query(&server, &["events", "chat-1"])?["head"], "0");
    assert_eq!(
        query(&server, &["usage", "chat-1"])?["totals"]["request_count"],
        "0"
    );
    assert_eq!(
        query(&server, &["changes", "chat-1"])?["files"],
        serde_json::json!([])
    );
    assert!(query(&server, &["events", "chat-1", "--after", "1"]).is_err());
    assert!(query(&server, &["events", "chat-52"]).is_err());
    assert!(invoke(&server, &["send", "chat-1", "--cli"], "测试").is_err());
    assert!(invoke(&server, &["send", "chat-1", "--planner"], "测试").is_err());
    assert_eq!(events::sync(&mut desktop, "chat-1")?, WireU64(0));
    drop(desktop);
    server.shutdown()?;
    Ok(())
}

#[cfg(windows)]
mod windows {
    mod actions;

    use super::*;
    use flint_protocol::{
        ByokFormat, EventDelta, ModelConfig, ModelRef, Payload, ProviderConfig, RoleRouting,
        TaskState,
    };
    use std::{
        io::BufReader,
        net::{TcpListener, TcpStream},
        thread,
        time::{Duration, Instant},
    };

    #[test]
    fn full_pipe_refuses_admission_before_a_mutation_and_recovers_after_release() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
        let endpoint = server.endpoint();
        // Hold all eight daemon slots with confirmed live clients.
        let mut clients = (0..8)
            .map(|_| connect(endpoint))
            .collect::<Result<Vec<_>>>()?;
        let mut delays = Vec::new();
        let blocked = handshake(endpoint, |delay| delays.push(delay));
        assert!(blocked.is_err());
        assert_eq!(delays.len(), 3);
        let mut retries = 0;
        let (mut admitted, _) = handshake(endpoint, |delay| {
            if retries == 0 {
                drop(clients.pop().expect("occupied slot"));
            }
            retries += 1;
            thread::sleep(delay);
        })?;
        assert!(retries > 0);
        assert!(matches!(
            admitted.command(&Command::Create { workspace_id: None })?,
            Reply::Created { session } if session.session_id == "chat-1"
        ));
        drop(admitted);
        drop(clients);
        assert_eq!(query(&server, &["status"])?["sessions"], 1);
        server.shutdown()?;
        Ok(())
    }

    fn configure(server: &LocalHistoryServer) -> Result<TcpListener> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        listener.set_nonblocking(true)?;
        let mut client = connect(server.endpoint())?;
        client.command(&Command::SaveProvider {
            provider: ProviderConfig {
                id: "fixture".into(),
                name: "测试".into(),
                enabled: true,
                format: ByokFormat::OpenAiCompatible,
                base_url: format!("http://{}", listener.local_addr()?),
            },
            credential: Some(format!("fixture-{}", std::process::id())),
        })?;
        client.command(&Command::SaveModel {
            model: ModelConfig {
                provider_id: "fixture".into(),
                model_id: "local".into(),
                display_name: "local".into(),
                enabled: true,
                context_limit: Some(8192),
                custom_pricing: None,
                input_tier: None,
                supports_reasoning: None,
                input_price: None,
                output_price: None,
                cache_read_price: None,
                cache_write_price: None,
                multiplier: "1".into(),
            },
        })?;
        client.command(&Command::SetRouting {
            routing: RoleRouting {
                executor: Some(ModelRef {
                    provider_id: "fixture".into(),
                    model_id: "local".into(),
                    reasoning_effort: None,
                }),
                ..Default::default()
            },
        })?;
        assert_eq!(query(server, &["new"])?["session_id"], "chat-1");
        Ok(listener)
    }

    fn request(listener: &TcpListener) -> io::Result<TcpStream> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(err)
                    if err.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(err) => return Err(err),
            }
        };
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut reader = BufReader::new((&stream).take(128 * 1024));
        let mut length = None;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            if line == "\r\n" {
                break;
            }
            if let Some((k, v)) = line.split_once(':')
                && k.eq_ignore_ascii_case("content-length")
            {
                length = v.trim().parse::<u64>().ok();
            }
        }
        let len = length.expect("content length");
        assert_eq!(io::copy(&mut reader.take(len), &mut io::sink())?, len);
        Ok(stream)
    }

    fn decode(bytes: &[u8]) -> Result<Vec<EventDelta>> {
        Ok(serde_json::Deserializer::from_slice(bytes)
            .into_iter()
            .collect::<serde_json::Result<_>>()?)
    }

    fn serve_edits(listener: TcpListener, paths: &[&str]) -> io::Result<()> {
        for path in paths {
            let args = json!({"path":path, "text":"created"});
            let call = json!({"index":0,"id":"add","type":"function",
                    "function":{"name":"create_file","arguments":args.to_string()}});
            for delta in [
                json!({"choices":[{"delta":{"tool_calls":[call]},"finish_reason":"tool_calls"}]}),
                json!({"choices":[{"delta":{"content":"done"}}]}),
            ] {
                let body = format!("data: {delta}\n\ndata: [DONE]\n\n");
                write!(
                    request(&listener)?,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )?;
            }
        }
        Ok(())
    }

    #[test]
    fn cockpit_preflights_real_conflicts_and_reclaims_only_clean_checkouts() -> Result<()> {
        use super::{
            common::{git, init_repo},
            parity::review_command,
        };
        let temp = tempfile::tempdir()?;
        let repo = init_repo(temp.path())?;
        let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
        let listener = configure(&server)?;
        let project = repo.to_str().expect("repo");
        query(&server, &["add-workspace", project])?;
        query(&server, &["new", "1"])?;
        let name = "待 合并.txt";
        let worker = thread::spawn(move || serve_edits(listener, &[name]));
        let events = decode(&invoke(&server, &["send", "chat-2"], "创建文件")?)?;
        worker.join().expect("loopback fixture")?;
        let turn = events.first().ok_or("missing turn")?.turn_id.as_str();
        let tree = events
            .iter()
            .find_map(|event| match &event.payload {
                Payload::WorktreeUpdated { path, .. } => Some(Path::new(path)),
                _ => None,
            })
            .ok_or("missing checkout")?;
        let list = ["worktrees", "list", "--workspace", project, "--json"];
        let inventory = query(&server, &list)?;
        let item = &inventory["worktrees"][0];
        let id = item["worktree_id"].as_str().ok_or("worktree id")?;
        assert_eq!(id, format!("1:chat-2:{turn}"));
        assert_eq!(item["stats"]["dirty_files"], 1);
        assert_eq!(item["stats"]["insertions"], 1);
        let table = String::from_utf8(invoke(&server, &list[..4], "")?)?;
        assert!(table.contains("BRANCH\tACTIVE\tDIRTY") && table.contains("\tfalse\t1\t"));
        assert!(table.contains(id) && table.contains("+1 -0\t0\t0"));
        let check = ["worktrees", "preflight", id, "--json"];
        assert_eq!(query(&server, &check)?["merge_check"], "Clean");
        let prune = [
            "worktrees",
            "prune",
            "--workspace",
            "1",
            "--json",
            "--apply",
        ];
        let dirty = query(&server, &prune)?;
        assert_eq!(dirty["candidates"][0]["status"], "Dirty");
        assert_eq!(dirty["pruned"], json!([]));

        std::fs::write(repo.join(name), "other\n")?;
        git(&repo, &["add", "--", name])?;
        git(
            &repo,
            &["commit", "-q", "--no-gpg-sign", "-m", "parallel edit"],
        )?;
        std::fs::write(repo.join(name), "uncommitted\n")?;
        let admin = git(tree, &["rev-parse", "--absolute-git-dir"])?;
        let snapshot = || -> Result<_> {
            Ok((
                std::fs::read(repo.join(".git/index"))?,
                std::fs::read(Path::new(&admin).join("index"))?,
                git(&repo, &["show-ref"])?,
                git(&repo, &["count-objects", "-v"])?,
            ))
        };
        let before = snapshot()?;
        let forecast = query(&server, &check)?;
        assert_eq!(forecast["merge_check"], "Conflicts");
        assert_eq!(forecast["target_branch"], "main");
        assert_eq!(forecast["conflicts"], json!([name]));
        let text = String::from_utf8(invoke(&server, &check[..3], "")?)?;
        assert!(text.contains("Conflicts") && text.contains(name));
        let merge = ["worktrees", "merge", id, "--json"];
        let preview = query(&server, &merge)?;
        assert_eq!(preview["dry_run"], true);
        assert_eq!(preview["conflicts"], json!([name]));
        let table = String::from_utf8(invoke(&server, &merge[..3], "")?)?;
        assert!(table.contains("Conflicts") && table.contains(name) && table.contains("main"));
        assert_failure(
            server.endpoint(),
            &["worktrees", "merge", id, "--apply"],
            "冲突",
        );
        assert_eq!(snapshot()?, before);
        assert_eq!(std::fs::read_to_string(tree.join(name))?, "created");

        let (_, commit) = review_command(
            &server,
            &[
                "git",
                "commit",
                "chat-2",
                turn,
                "--message",
                "finished",
                "--approve",
            ],
            true,
        )?;
        let before_preview = snapshot()?;
        let preview = query(&server, &prune[..5])?;
        assert_eq!(preview["dry_run"], true);
        assert_eq!(preview["candidates"][0]["status"], "Eligible");
        assert_eq!(preview["pruned"], json!([]));
        assert_eq!(snapshot()?, before_preview);
        assert!(tree.exists());
        let (approval, result) = review_command(&server, &prune, true)?;
        assert_eq!(approval["arguments"][2], item["branch"]);
        assert_eq!(result["pruned"], json!([item["branch"]]));
        assert!(!tree.exists());
        assert_eq!(query(&server, &list)?["worktrees"], json!([]));
        let branch = item["branch"].as_str().ok_or("branch")?;
        assert_eq!(git(&repo, &["rev-parse", branch])?, commit["head"]);
        assert_eq!(std::fs::read_to_string(repo.join(name))?, "uncommitted\n");
        server.shutdown()?;
        Ok(())
    }

    #[test]
    fn reviewed_delivery_keeps_changes_isolated_through_commit_merge_and_discard() -> Result<()> {
        use super::parity::{init_repo, review_command};
        let temp = tempfile::tempdir()?;
        let repo = init_repo(temp.path())?;
        let file = repo.join("review.txt");
        let store = temp.path().join("store");
        let server = LocalHistoryServer::desktop(&store)?;
        let listener = configure(&server)?;
        query(&server, &["add-workspace", repo.to_str().expect("repo")])?;
        query(&server, &["new", "1"])?;
        let worker = thread::spawn(move || serve_edits(listener, &["review.txt"]));
        let events = decode(&invoke(&server, &["send", "chat-2"], "本轮交付")?)?;
        worker.join().expect("loopback fixture")?;
        let turn = events.first().ok_or("missing turn")?.turn_id.as_str();
        let hits = query(&server, &["search", "done", "--workspace", "1"])?;
        assert_eq!(hits["results"][0]["turn_no"], 1);
        let body = query(
            &server,
            &["sessions", "search", "done", "--workspace", "1", "--json"],
        )?;
        assert_eq!(body["results"][0]["turn_no"], 1);
        assert_eq!(
            body["results"][0]["updated_at_ms"],
            events.last().expect("last event").timestamp.0
        );
        assert!(
            body["results"][0]["snippet"]
                .as_str()
                .is_some_and(|text| text.contains("done") && !text.contains(['\x02', '\x03']))
        );
        let text = invoke(&server, &["search", "done", "--text"], "")?;
        assert!(String::from_utf8(text)?.contains("chat-2\t第 1 轮\t本轮交付\t"));
        let summary = ["git", "summary", "chat-2", turn];
        let initial = query(&server, &summary)?;
        assert_eq!(initial["dirty"], true);
        assert!(!file.exists());
        let mut commit = vec!["git", "commit", "chat-2", turn, "--message", "交付样例"];
        let (preview, _) = review_command(&server, &commit, false)?;
        assert_eq!(preview["arguments"][5], "review.txt");
        assert_eq!(query(&server, &summary)?, initial);
        commit.push("--approve");
        let (_, result) = review_command(&server, &commit, true)?;
        assert_eq!(result["operation"], "git_commit");
        assert_ne!(result["head"], initial["head"]);
        assert!(!file.exists());
        server.shutdown()?;

        let server = LocalHistoryServer::desktop(&store)?;
        let committed = query(&server, &summary)?;
        assert_eq!(committed["dirty"], false);
        assert_eq!(committed["head"], result["head"]);
        assert_eq!(committed["commits"][0]["subject"], "交付样例");
        let mut merge = ["git", "merge", "chat-2", turn, "main", "--deny"];
        let (preview, _) = review_command(&server, &merge, false)?;
        assert_eq!(preview["commits"], committed["commits"]);
        assert!(!file.exists());
        merge[5] = "--approve";
        let (_, merged) = review_command(&server, &merge, true)?;
        assert_eq!(merged["head"], result["head"]);
        assert_eq!(std::fs::read_to_string(&file)?, "created");

        let mut discard = vec!["git", "discard", "chat-2", turn, "--confirm"];
        review_command(&server, &discard, false)?;
        assert_eq!(query(&server, &summary)?["head"], result["head"]);
        discard.push("--approve");
        let (_, removed) = review_command(&server, &discard, true)?;
        assert_eq!(removed["operation"], "git_discard");
        assert!(query(&server, &summary).is_err());
        assert_eq!(std::fs::read_to_string(&file)?, "created");
        server.shutdown()?;
        Ok(())
    }

    #[test]
    fn export_replays_multiple_live_history_pages_in_both_formats() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
        let listener = configure(&server)?;
        let turns = 21;
        let worker = thread::spawn(move || -> io::Result<()> {
            for n in 1..=turns {
                let delta = json!({"choices":[{"delta":{"content":format!("response-{n}")}}]});
                let body = format!("data: {delta}\n\ndata: [DONE]\n\n");
                write!(
                    request(&listener)?,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )?;
            }
            Ok(())
        });
        for n in 1..=turns {
            let prompt = if n == 2 {
                concat!("pass", "word").to_owned()
            } else {
                format!("question-{n}")
            };
            let reply = invoke(&server, &["send", "chat-1", "--text"], &prompt)?;
            assert!(reply == format!("response-{n}").as_bytes());
        }
        worker.join().expect("fixture server")?;
        let summary = query(&server, &["sessions", "show", "chat-1", "--json"])?;
        assert_eq!(summary["turns"].as_array().expect("summary").len(), 20);
        assert_eq!(summary["turns"][0]["number"], turns);
        assert_eq!(summary["turns"][19]["user"], "[redacted]");
        assert_eq!(summary["next_before"], 2);
        let exported = query(&server, &["export", "chat-1", "--format", "json"])?;
        let items = exported["turns"].as_array().expect("turn list");
        assert_eq!(items.len(), turns);
        assert!(items[1]["user"] == "[redacted]");
        let markdown = String::from_utf8(invoke(&server, &["export", "chat-1"], "")?)?;
        assert!(!markdown.contains(concat!("pass", "word")));
        let mut remaining = markdown.as_str();
        for (n, item) in (1..=turns).zip(items) {
            assert!(item["turn_no"] == n);
            assert!(item["assistant"] == format!("response-{n}"));
            let heading = format!("## 第 {n} 轮\n");
            remaining = remaining.split_once(&heading).expect("ordered heading").1;
        }
        server.shutdown()?;
        Ok(())
    }

    #[test]
    fn detached_text_receipt_stays_off_stdout() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
        let listener = configure(&server)?;
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let status = run_with_err(
            parse(&["send", "chat-1", "--text", "--detach"]).expect("send"),
            server.endpoint(),
            &mut "input".as_bytes(),
            false,
            &mut stdout,
            &mut stderr,
        )?;
        assert_eq!(status, ExitCode::SUCCESS);
        assert!(stdout.is_empty());
        let receipt: Value = serde_json::from_slice(&stderr)?;
        let task = receipt["task_id"].as_str().expect("task");
        let _stream = request(&listener)?;
        query(&server, &["cancel", "chat-1", task])?;
        server.shutdown()?;
        Ok(())
    }

    #[test]
    fn full_auto_and_export_use_the_live_pipe_and_respect_saved_mode() -> Result<()> {
        use super::parity::init_repo;
        let temp = tempfile::tempdir()?;
        let repo = init_repo(temp.path())?;
        let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
        let listener = configure(&server)?;
        query(&server, &["add-workspace", repo.to_str().expect("repo")])?;
        query(&server, &["new", "1"])?;

        // A missing mode would be accepted here. A conflicting one must be rejected
        // by the daemon, before it can contact the local response fixture.
        accepted(connect(server.endpoint())?.command(&Command::SelectMode {
            session_id: "chat-1".into(),
            mode: AgentMode::Ask,
        })?)?;
        let mut stdout = Vec::new();
        let error = run(
            parse(&["send", "chat-1", "--full-auto"]).expect("send"),
            server.endpoint(),
            &mut "input".as_bytes(),
            false,
            &mut stdout,
        )
        .expect_err("saved mode must be honored");
        assert!(matches!(error.downcast_ref::<LocalIpcError>(),
            Some(LocalIpcError::Backend(flint_protocol::BackendError::Rejected { reason }))
            if reason == "会话权限已变化，请刷新后重试"));
        assert!(stdout.is_empty());

        let worker = thread::spawn(move || serve_edits(listener, &["note.txt"]));
        let mut progress = Vec::new();
        let result = run_with_err(
            parse(&["send", "chat-2", "--full-auto", "--text"]).expect("send"),
            server.endpoint(),
            &mut "create note".as_bytes(),
            false,
            &mut stdout,
            &mut progress,
        );
        worker.join().expect("fixture server")?;
        assert_eq!(result?, ExitCode::SUCCESS);
        assert!(stdout == b"done");
        let progress = String::from_utf8(progress)?;
        assert!(progress.lines().any(|line| line.starts_with("[tool] ")));
        assert!(!progress.contains(r"\\?\"));

        let summary = query(&server, &["sessions", "show", "chat-2", "--json"])?;
        assert_eq!(summary["turns"][0]["user"], "create note");
        assert_eq!(summary["turns"][0]["assistant"], "done");
        assert_eq!(summary["turns"][0]["state"], "Answered");
        assert_eq!(
            summary["changed_files"],
            json!([
                {"number": 1, "path": "note.txt", "undone": false}
            ])
        );
        assert!(
            summary["session"]["updated_at_ms"]
                .as_u64()
                .is_some_and(|ms| ms > 0)
        );
        query(&server, &["pin", "chat-1"])?;
        let recent = query(&server, &["sessions", "list", "--limit", "1", "--json"])?;
        assert_eq!(recent["sessions"][0], summary["session"]);
        let text = String::from_utf8(invoke(&server, &["sessions", "show", "chat-2"], "")?)?;
        assert!(text.contains("note.txt") && text.contains("Answered"));
        assert!(!text.contains("base_commit"));

        let json = query(&server, &["export", "chat-2", "--format", "json"])?;
        assert!(json["turns"][0]["assistant"] == "done");
        assert!(
            json["turns"][0]["tools"]
                .as_array()
                .is_some_and(|tools| !tools.is_empty())
        );
        let without_tools = query(
            &server,
            &["sessions", "export", "chat-2", "--format", "json"],
        )?;
        assert_eq!(without_tools["turns"][0]["tools"], json!([]));
        let with_tools = query(
            &server,
            &[
                "sessions",
                "export",
                "chat-2",
                "--format",
                "json",
                "--include-tools",
            ],
        )?;
        assert_eq!(with_tools["turns"][0]["tools"], json["turns"][0]["tools"]);
        let file = temp.path().join("记录.md");
        std::fs::write(&file, "old")?;
        let args = [
            "export",
            "chat-2",
            "--format",
            "markdown",
            "--output",
            file.to_str().expect("path"),
        ];
        assert!(invoke(&server, &args, "")?.is_empty());
        let body = std::fs::read_to_string(file)?;
        assert!(body.contains("create note") && body.contains("### 工具") && body.contains("done"));
        server.shutdown()?;
        Ok(())
    }

    #[test]
    fn preview_is_read_only_and_confirm_respects_turns_and_external_edits() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
        let listener = configure(&server)?;
        // Direct edits beneath a parent .git are refused. Give the fixture
        // its own repository when TEMP is nested in a checkout.
        let project = if temp.path().ancestors().any(|p| p.join(".git").exists()) {
            super::parity::init_repo(temp.path())?
        } else {
            let project = temp.path().join("project");
            std::fs::create_dir(&project)?;
            project
        };
        query(&server, &["add-workspace", project.to_str().expect("path")])?;
        assert_eq!(query(&server, &["new", "1"])?["session_id"], "chat-2");
        assert_eq!(
            query(&server, &["status"])?,
            json!({
                "ok":true, "version":env!("CARGO_PKG_VERSION"), "sessions":2, "workspaces":1
            })
        );
        let worker = thread::spawn(move || serve_edits(listener, &["first.txt", "second.txt"]));
        let send = |prompt, name: &str| -> Result<_> {
            let events = decode(&invoke(&server, &["send", "chat-2"], prompt)?)?;
            let root = events
                .iter()
                .find_map(|event| match &event.payload {
                    Payload::WorktreeUpdated { path, .. } => Some(Path::new(path)),
                    _ => None,
                })
                .unwrap_or(&project);
            assert!(root.starts_with(temp.path()));
            Ok((events[0].turn_id.clone(), root.join(name)))
        };
        let (first, file1) = send("create first", "first.txt")?;
        let (second, file2) = send("create second", "second.txt")?;
        worker.join().expect("loopback fixture")?;
        let preview = query(&server, &["undo", "chat-2", &first])?;
        assert_eq!(preview["files"], json!(["first.txt"]));
        assert_eq!(preview["confirmed"], false);
        assert!(
            preview["hint"]
                .as_str()
                .expect("hint")
                .contains("--confirm")
        );
        assert_eq!(std::fs::read_to_string(&file1)?, "created");
        assert_eq!(
            query(&server, &["undo", "chat-2", &first, "--confirm"])?["type"],
            "Accepted"
        );
        assert!(!file1.exists());
        assert_eq!(std::fs::read_to_string(&file2)?, "created");
        assert_failure(server.endpoint(), &["undo", "chat-2", &first], "没有待撤销");
        std::fs::write(&file2, "manual edit")?;
        assert_failure(
            server.endpoint(),
            &["undo", "chat-2", &second, "--confirm"],
            "文件已被其他操作修改",
        );
        assert_eq!(std::fs::read_to_string(&file2)?, "manual edit");
        server.shutdown()?;
        Ok(())
    }

    #[test]
    fn send_streams_once_and_reconnect_replays_only_unconsumed_events() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = temp.path().join("store");
        let server = LocalHistoryServer::desktop(&store)?;
        let listener = configure(&server)?;
        let worker = thread::spawn(move || -> io::Result<()> {
            let mut stream = request(&listener)?;
            let body = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}\n\n",
                "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":4}}\n\n",
                "data: [DONE]\n\n",
            );
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
        });
        let output = invoke(&server, &["send", "chat-1"], "第一行\n第二行")?;
        worker.join().expect("fixture server")?;
        let events = decode(&output)?;
        assert!(
            events
                .iter()
                .any(|e| matches!(&e.payload, Payload::TextDelta { text } if text == "你好"))
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e.payload, Payload::UsageUpdated { .. }))
        );
        assert!(matches!(
            events.last().expect("end").payload,
            Payload::TaskStateChanged {
                state: TaskState::Completed
            }
        ));
        let mut text = Vec::new();
        let mut status = Vec::new();
        assert_eq!(
            events::follow_text(
                server.endpoint(),
                connect(server.endpoint())?,
                "chat-1",
                WireU64(0),
                Some(&events[0].task_id),
                &mut text,
                &mut status,
            )?,
            ExitCode::SUCCESS
        );
        assert_eq!(String::from_utf8(text)?, "你好");
        assert!(String::from_utf8(status)?.contains("Completed"));
        for (i, event) in events.iter().enumerate() {
            assert_eq!(event.sequence.0, i as u64 + 1);
            assert_eq!(event.task_id, events[0].turn_id);
        }
        let mut stale = connect(server.endpoint())?;
        events::sync(&mut stale, "chat-1")?;
        server.shutdown()?;
        let server = LocalHistoryServer::desktop(&store)?;
        let mut replay = Vec::new();
        let status = events::follow(
            server.endpoint(),
            stale,
            "chat-1",
            events[0].sequence,
            Some(&events[0].task_id),
            &mut replay,
        )?;
        assert_eq!(status, ExitCode::SUCCESS);
        assert_eq!(decode(&replay)?, events[1..]);
        let summary = query(&server, &["sessions", "show", "cha", "--json"])?;
        assert_eq!(
            summary["session"]["updated_at_ms"],
            events.last().expect("end").timestamp.0
        );
        assert_eq!(summary["turns"][0]["user"], "第一行 第二行");
        let history = query(&server, &["history", "chat-1"])?;
        assert_eq!(history["turns"].as_array().expect("turns").len(), 1);
        assert_eq!(history["turns"][0]["user_text"], "第一行\n第二行");
        assert_eq!(
            query(&server, &["sessions"])?["sessions"][0]["label"],
            "第一行"
        );
        let exported = query(&server, &["export", "chat-1", "--format", "json"])?;
        assert_eq!(exported["turns"][0]["assistant"], "你好");
        assert_eq!(exported["usage"]["request_count"], "1");
        assert!(String::from_utf8(invoke(&server, &["export", "chat-1"], "")?)?.contains("第二行"));
        assert_eq!(
            query(&server, &["usage", "chat-1"])?["totals"]["request_count"],
            "1"
        );
        server.shutdown()?;
        Ok(())
    }

    #[test]
    fn live_reports_distinguish_free_and_unpriced_requests_and_opt_in_to_thinking() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
        let listener = configure(&server)?;
        let mut diagnosis = Vec::new();
        let result = run(
            parse(&["doctor", "--json"]).expect("doctor"),
            server.endpoint(),
            &mut io::empty(),
            false,
            &mut diagnosis,
        )?;
        let report: Value = serde_json::from_slice(&diagnosis)?;
        assert_eq!(result, ExitCode::SUCCESS, "{report}");
        assert_eq!(report["ok"], true);
        assert_eq!(report["strict"], false);
        assert!(
            report["checks"]
                .as_array()
                .expect("checks")
                .iter()
                .all(|c| c["status"] != "error")
        );
        assert_eq!(report["catalog"]["models"]["count"], 1);
        assert!(!report.to_string().contains("fixture"));
        assert!(!report.to_string().contains("127.0.0.1"));
        let worker = thread::spawn(move || -> io::Result<()> {
            let body = concat!(
                "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"片段\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"合并\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"回答\"}}]}\n\n",
                "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":12,\"completion_tokens\":4,\"prompt_tokens_details\":{\"cached_tokens\":0}}}\n\n",
                "data: [DONE]\n\n",
            );
            for _ in 0..2 {
                write!(
                    request(&listener)?,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )?;
            }
            Ok(())
        });
        // Removing a zero-width character must not reconstruct the configured
        // fixture value in the generated title or the transcript.
        let split = format!("fixture-\u{200b}{}", std::process::id());
        invoke(&server, &["send", "chat-1"], &split)?;
        let mut client = connect(server.endpoint())?;
        let Reply::Sessions { mut settings, .. } = client.command(&Command::Sessions {
            before: None,
            archived: None,
        })?
        else {
            panic!("expected settings");
        };
        let mut model = settings.models.remove(0);
        model.custom_pricing = Some(true);
        model.input_price = Some("0".into());
        model.output_price = Some("0".into());
        model.cache_read_price = Some("0".into());
        model.cache_write_price = Some("0".into());
        assert!(matches!(
            client.command(&Command::SaveModel { model })?,
            Reply::Settings { .. }
        ));
        drop(client);
        invoke(&server, &["send", "chat-1"], "second")?;
        worker.join().expect("fixture server")?;
        for args in [
            &["sessions", "list"][..],
            &["sessions", "list", "--json"],
            &["sessions", "show", "chat-1"],
            &["sessions", "show", "cha", "--json"],
        ] {
            let view = String::from_utf8(invoke(&server, args, "")?)?;
            assert!(
                !view.contains("fixture-"),
                "{args:?} exposed a configured value"
            );
            assert!(view.contains("[redacted]"));
        }
        let summary = query(&server, &["sessions", "show", "chat-1", "--json"])?;
        assert_eq!(summary["session"]["title"], "[redacted]");
        assert_eq!(summary["turns"][1]["user"], "[redacted]");
        assert_eq!(summary["turns"][0]["user"], "second");
        for args in [
            &["sessions", "search", "second"][..],
            &["sessions", "search", "second", "--json"],
        ] {
            let view = String::from_utf8(invoke(&server, args, "")?)?;
            assert!(view.contains("chat-1") && !view.contains("fixture-"));
        }
        // The CLI cannot identify a configured value locally. A rejected
        // filter must still be an argument error, with no partial report.
        let private_tag = split.replace('\u{200b}', "");
        assert_error_code(
            server.endpoint(),
            &[
                "sessions",
                "search",
                "second",
                "--tag",
                &private_tag,
                "--json",
            ],
            "搜索词或标签无效",
            ExitCode::from(ARGUMENT),
        );
        let value = query(&server, &["usage", "--days", "1", "--json"])?;
        assert_eq!(value["sessions"], 1);
        assert_eq!(value["messages"], 4);
        assert_eq!(value["requests"], 2);
        assert_eq!(value["tokens"]["input"], 24);
        assert_eq!(value["tokens"]["output"], 8);
        assert_eq!(value["costs"]["unknown_pricing_requests"], 1);
        assert_eq!(value["costs"]["known"][0]["amount"], "0");
        assert_eq!(value["costs"]["known"][0]["requests"], 1);
        let text = String::from_utf8(invoke(&server, &["stats"], "")?)?;
        assert!(text.contains("0 USD") && text.contains("未定价请求数：1"));
        for format in ["json", "md", "txt"] {
            let mut args = vec!["sessions", "export", "chat-1", "--format", format];
            let compact = String::from_utf8(invoke(&server, &args, "")?)?;
            assert!(!compact.contains("片段"));
            assert!(!compact.contains("fixture-") && compact.contains("[redacted]"));
            args.push("--include-thinking");
            let expanded = String::from_utf8(invoke(&server, &args, "")?)?;
            assert_eq!(expanded.matches("片段合并").count(), 2);
            assert!(!expanded.contains("fixture-"));
        }
        server.shutdown()?;
        Ok(())
    }

    #[test]
    fn terminal_snapshot_returns_while_the_producer_is_live() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
        let listener = configure(&server)?;
        let receipt: Value =
            serde_json::from_slice(&invoke(&server, &["send", "chat-1", "--detach"], "等待")?)?;
        let task = receipt["task_id"].as_str().expect("task");
        let stream = request(&listener)?;
        assert!(query(&server, &["delete", "chat-1", "--confirm"]).is_err());
        // Bound a regression even if a non-following client waits for EOF.
        let reader = thread::scope(|scope| {
            let snapshot = scope.spawn(|| {
                invoke(&server, &["terminal", "chat-1", task], "")
                    .map_err(|error| error.to_string())
            });
            let deadline = Instant::now() + Duration::from_secs(2);
            while !snapshot.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(10));
            }
            let live = snapshot.is_finished();
            drop(stream);
            let output = snapshot.join().expect("terminal client");
            assert!(
                live,
                "terminal snapshot waited for a running task to finish"
            );
            output
        });
        assert!(reader?.is_empty());
        server.shutdown()?;
        Ok(())
    }

    #[test]
    fn detach_keeps_task_live_until_explicit_cancel() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
        let listener = configure(&server)?;
        let receipt: Value =
            serde_json::from_slice(&invoke(&server, &["send", "chat-1", "--detach"], "等待")?)?;
        assert_eq!(receipt["after"], "0");
        let task = receipt["task_id"].as_str().expect("task");
        let _stream = request(&listener)?;
        assert!(query(&server, &["cancel", "chat-1", "wrong"]).is_err());
        assert_eq!(
            query(&server, &["cancel", "chat-1", task])?["type"],
            "Accepted"
        );
        let mut client = connect(server.endpoint())?;
        events::sync(&mut client, "chat-1")?;
        let mut out = Vec::new();
        assert_eq!(
            events::follow(
                server.endpoint(),
                client,
                "chat-1",
                WireU64(0),
                Some(task),
                &mut out
            )?,
            ExitCode::FAILURE
        );
        assert!(matches!(
            decode(&out)?.last().expect("end").payload,
            Payload::TaskStateChanged {
                state: TaskState::Cancelled
            }
        ));
        server.shutdown()?;
        Ok(())
    }
}

#[test]
fn send_modes_reach_the_serialized_command_and_conflicts_never_connect() -> Result<()> {
    for (flags, expected) in [
        (&[][..], None),
        (&["--full-auto"], Some(AgentMode::FullAuto)),
        (&["--mode", "full-auto"], Some(AgentMode::FullAuto)),
        (&["--mode", "sandbox-auto"], Some(AgentMode::SandboxAuto)),
        (&["--mode", "ask"], Some(AgentMode::Ask)),
        (&["--mode", "plan"], Some(AgentMode::Plan)),
    ] {
        let mut args = vec!["send", "chat-1", "--planner", "--text"];
        args.extend_from_slice(flags);
        let Some(Action::Send {
            session,
            route,
            mode,
            text: true,
            ..
        }) = parse(&args)
        else {
            panic!("valid send rejected");
        };
        let command = send_command(session, "turn", route, mode, "input".into());
        let wire = serde_json::to_vec(&command)?;
        let Command::Send {
            mode,
            role: ModelRole::Planner,
            ..
        } = serde_json::from_slice(&wire)?
        else {
            panic!("unexpected send command");
        };
        assert_eq!(mode, expected);
    }
    assert!(matches!(
        parse(&["send", "chat-1", "--full-auto", "--detach"]),
        Some(Action::Send {
            mode: Some(AgentMode::FullAuto),
            route: Route::Executor,
            detach: true,
            ..
        })
    ));
    for flags in [
        &["--mode"][..],
        &["--mode", "auto"],
        &["--mode", "plan", "--mode", "ask"],
        &["--full-auto", "--full-auto"],
        &["--full-auto", "--mode", "full-auto"],
        &["--mode", "ask", "--full-auto"],
        &["--cli", "--full-auto"],
        &["--mode", "plan", "--cli"],
    ] {
        let mut args = vec!["send", "chat-1"];
        args.extend_from_slice(flags);
        assert_eq!(
            dispatch(&args, |_| panic!("unexpected connection")),
            ExitCode::from(2)
        );
    }
    Ok(())
}

#[test]
fn export_arguments_require_unique_flags_and_a_file_name() {
    assert!(matches!(
        parse(&["export", "chat-1"]),
        Some(Action::Export(ExportOptions {
            format: ExportFormat::Markdown,
            output: None,
            ..
        }))
    ));
    assert!(
        matches!(parse(&["export", "chat-1", "--output", "记录 1.json", "--format", "json"]),
        Some(Action::Export(ExportOptions { format: ExportFormat::Json, output: Some(path), .. }))
        if path == Path::new("记录 1.json"))
    );
    for args in [
        &["export"][..],
        &["export", " "],
        &["export", "--format", "json"],
        &["export", "chat-1", "--format"],
        &["export", "chat-1", "--format", "plain"],
        &[
            "export", "chat-1", "--format", "json", "--format", "markdown",
        ],
        &["export", "chat-1", "--output"],
        &["export", "chat-1", "--output", "--format"],
        &["export", "chat-1", "--output", "a", "--output", "b"],
        &["export", "chat-1", "--output", ""],
        &["export", "chat-1", "--output", "  "],
        &["export", "chat-1", "--output", "a\0b"],
        &["export", "chat-1", "--output", "."],
        &["export", "chat-1", "--output", "some/"],
        &["export", "chat-1", "--output", "some/."],
        &["export", "chat-1", "--output", ".."],
    ] {
        assert_eq!(
            dispatch(args, |_| panic!("unexpected connection")),
            ExitCode::from(2)
        );
    }
    #[cfg(windows)]
    for name in [
        "NUL.txt",
        "file:stream",
        "COM1",
        "a?.md",
        "trailing.",
        r"\\fixture.invalid\share\report",
    ] {
        assert!(parse(&["export", "chat-1", "--output", name]).is_none());
    }
}

#[test]
fn report_errors_do_not_echo_backend_or_file_details() {
    let backend = LocalIpcError::Backend(flint_protocol::BackendError::Rejected {
        reason: "omitted details".into(),
    });
    let file = io::Error::other("omitted details");
    assert!(!report_message(&backend).contains("omitted"));
    assert!(!report_message(&file).contains("omitted"));
    assert!(report_message(&io::Error::from(io::ErrorKind::AlreadyExists)).contains("--force"));
}

#[test]
fn power_tools_parse_doctor_and_stats_options() {
    assert!(matches!(
        parse(&["doctor", "--json"]),
        Some(Action::Doctor {
            json: true,
            strict: false
        })
    ));
    for args in [
        ["doctor", "--json", "--strict"],
        ["doctor", "--strict", "--json"],
    ] {
        assert!(matches!(
            parse(&args),
            Some(Action::Doctor {
                json: true,
                strict: true
            })
        ));
    }
    assert!(parse(&["doctor", "--strict", "--strict"]).is_none());
    assert!(matches!(
        parse(&["stats", "--days", "7", "--json"]),
        Some(Action::Stats {
            days: Some(7),
            json: true
        })
    ));
    assert!(matches!(
        parse(&["usage", "--days", "3"]),
        Some(Action::Stats {
            days: Some(3),
            json: false
        })
    ));
    assert!(parse(&["sessions", "export", "--force"]).is_none());
    assert!(parse(&["stats", "--days", "0"]).is_none());
    assert!(parse(&["stats", "--json", "--json"]).is_none());
    assert!(parse(&["doctor", "--json", "--json"]).is_none());
}

#[test]
fn sessions_export_accepts_md_txt_json_and_safety_flags() {
    assert!(matches!(
        parse(&["sessions", "export", "chat-1", "--format", "md"]),
        Some(Action::Export(ExportOptions {
            format: ExportFormat::Markdown,
            include_tools: false,
            replace: false,
            ..
        }))
    ));
    assert!(matches!(
        parse(&[
            "sessions",
            "export",
            "chat-1",
            "--format",
            "txt",
            "--include-tools",
            "--include-thinking",
            "--force"
        ]),
        Some(Action::Export(ExportOptions {
            format: ExportFormat::Text,
            include_tools: true,
            include_thinking: true,
            replace: true,
            ..
        }))
    ));
    assert!(parse(&["sessions", "export", "chat-1", "--format", "plain"]).is_none());
    assert!(parse(&["sessions", "export", "chat-1", "--force", "--force"]).is_none());
}

#[test]
fn sessions_export_empty_session_writes_plain_text_and_json() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    query(&server, &["new"])?;
    let text = String::from_utf8(invoke(
        &server,
        &["sessions", "export", "chat-1", "--format", "txt"],
        "",
    )?)?;
    assert!(text.contains("Flint") && text.contains("标题") && !text.contains("# Flint"));
    let data = query(
        &server,
        &["sessions", "export", "chat-1", "--format", "json"],
    )?;
    assert_eq!(data["session_id"], "chat-1");
    assert_eq!(data["turns"], json!([]));
    server.shutdown()?;
    Ok(())
}

#[test]
fn sessions_export_defaults_to_simplified_markdown() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    query(&server, &["new"])?;
    let body = String::from_utf8(invoke(&server, &["sessions", "export", "chat-1"], "")?)?;
    assert!(body.starts_with("# Flint\n"));
    assert!(body.contains("## 用量"));
    assert!(!body.contains("### 工具"));
    server.shutdown()?;
    Ok(())
}

#[test]
fn sessions_export_rejects_existing_output_without_force() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    query(&server, &["new"])?;
    let target = temp.path().join("export.txt");
    let output = invoke(
        &server,
        &[
            "sessions",
            "export",
            "chat-1",
            "--format",
            "txt",
            "--output",
            target.to_str().expect("target"),
        ],
        "",
    )?;
    assert!(output.is_empty());
    let original = std::fs::read_to_string(&target)?;
    assert!(original.starts_with("Flint"));
    let mut out = Vec::new();
    let error = run(
        parse(&[
            "sessions",
            "export",
            "chat-1",
            "--format",
            "txt",
            "--output",
            target.to_str().expect("target"),
        ])
        .expect("export command"),
        server.endpoint(),
        &mut io::empty(),
        false,
        &mut out,
    )
    .expect_err("existing output must be protected");
    assert!(error.to_string().contains("--force"));
    assert_eq!(std::fs::read_to_string(&target)?, original);
    server.shutdown()?;
    Ok(())
}

#[test]
fn sessions_export_force_publishes_atomically() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    query(&server, &["new"])?;
    let target = temp.path().join("export.md");
    std::fs::write(&target, "旧内容")?;
    let output = invoke(
        &server,
        &[
            "sessions",
            "export",
            "chat-1",
            "--output",
            target.to_str().expect("target"),
            "--force",
        ],
        "",
    )?;
    assert!(output.is_empty());
    let body = std::fs::read_to_string(&target)?;
    assert!(body.starts_with("# Flint\n") && !body.contains("旧内容"));
    assert!(!std::fs::read_dir(temp.path())?.any(|entry| {
        entry
            .ok()
            .and_then(|entry| entry.file_name().into_string().ok())
            .is_some_and(|name| name.starts_with(".flint-") && name.ends_with(".tmp"))
    }));
    server.shutdown()?;
    Ok(())
}

#[test]
fn sessions_export_rejects_duplicate_and_directory_outputs() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    query(&server, &["new"])?;
    let directory = temp.path().join("directory");
    std::fs::create_dir(&directory)?;
    assert!(
        parse(&[
            "sessions",
            "export",
            "chat-1",
            "--output",
            directory.to_str().expect("directory"),
            "--output",
            "other"
        ])
        .is_none()
    );
    let error = run(
        parse(&[
            "sessions",
            "export",
            "chat-1",
            "--output",
            directory.to_str().expect("directory"),
        ])
        .expect("export command"),
        server.endpoint(),
        &mut io::empty(),
        false,
        &mut Vec::new(),
    )
    .expect_err("directory output must fail");
    assert!(error.to_string().contains("普通文件"));
    server.shutdown()?;
    Ok(())
}

#[test]
fn usage_stats_empty_store_has_zero_counts_and_no_unknown_costs() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    query(&server, &["new"])?;
    let value = query(&server, &["usage", "--json"])?;
    assert_eq!(value["tokens"]["input"], 0);
    assert_eq!(value["sessions"], 1);
    assert_eq!(value["messages"], 0);
    assert_eq!(value["requests"], 0);
    assert_eq!(value["costs"]["known"], json!([]));
    assert_eq!(value["costs"]["unknown_pricing_requests"], 0);
    server.shutdown()?;
    Ok(())
}

#[test]
fn stats_alias_supports_days_and_human_output() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    query(&server, &["new"])?;
    let mut out = Vec::new();
    let status = run(
        parse(&["stats", "--days", "30"]).expect("stats command"),
        server.endpoint(),
        &mut io::empty(),
        false,
        &mut out,
    )?;
    assert_eq!(status, ExitCode::SUCCESS);
    let body = String::from_utf8(out)?;
    assert!(body.contains("最近 30 天") && body.contains("会话数：0"));
    server.shutdown()?;
    Ok(())
}

#[test]
fn doctor_json_reports_each_offline_check_without_private_paths() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut out = Vec::new();
    let status = run(
        parse(&["doctor", "--json", "--strict"]).expect("doctor command"),
        server.endpoint(),
        &mut io::empty(),
        false,
        &mut out,
    )?;
    assert_eq!(status, ExitCode::FAILURE);
    let value: Value = serde_json::from_slice(&out)?;
    assert_eq!(value["ok"], false);
    assert_eq!(value["strict"], true);
    assert_eq!(value["checks"].as_array().expect("checks").len(), 6);
    assert_eq!(value["schema_version"], 11);
    assert_eq!(value["catalog"]["providers"]["count"], 0);
    assert!(!value.to_string().contains("history.sqlite3"));
    assert!(
        !value
            .to_string()
            .contains(temp.path().to_string_lossy().as_ref())
    );
    server.shutdown()?;
    Ok(())
}

#[test]
fn doctor_text_includes_plain_repair_guidance() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut out = Vec::new();
    let status = run(
        parse(&["doctor", "--strict"]).expect("doctor command"),
        server.endpoint(),
        &mut io::empty(),
        false,
        &mut out,
    )?;
    assert_eq!(status, ExitCode::FAILURE);
    let body = String::from_utf8(out)?;
    assert!(body.contains("体检结果：需要处理"));
    assert!(body.contains("建议："));
    assert!(!body.contains("history.sqlite3"));
    server.shutdown()?;
    Ok(())
}

#[test]
fn doctor_json_missing_store_is_nonzero_and_stays_sanitized() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let missing = temp.path().join("missing");
    std::fs::create_dir(&missing)?;
    let endpoint = LocalHistoryEndpoint::for_directory(&missing)?;
    let mut out = Vec::new();
    let status = run(
        parse(&["doctor", "--json"]).expect("doctor command"),
        &endpoint,
        &mut io::empty(),
        false,
        &mut out,
    )?;
    assert_eq!(status, ExitCode::from(3));
    let value: Value = serde_json::from_slice(&out)?;
    assert_eq!(value["ok"], false);
    assert_eq!(std::fs::read_dir(&missing)?.count(), 0);
    assert!(
        value["checks"]
            .as_array()
            .expect("checks")
            .iter()
            .any(|check| { check["name"] == "sqlite" && check["status"] == "error" })
    );
    assert!(
        !value
            .to_string()
            .contains(temp.path().to_string_lossy().as_ref())
    );
    Ok(())
}

#[test]
fn doctor_and_stats_parse_reject_unknown_flags_before_connecting() {
    for args in [
        &["doctor", "--output", "x"][..],
        &["usage", "--force"][..],
        &["stats", "--days"][..],
        &[
            "sessions",
            "export",
            "chat-1",
            "--include-thinking",
            "--include-thinking",
        ][..],
    ] {
        assert_eq!(
            dispatch(args, |_| panic!("invalid command must not connect")),
            ExitCode::from(2)
        );
    }
}

#[test]
fn offline_reports_leave_a_closed_store_untouched() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("store #100%");
    let server = LocalHistoryServer::desktop(&root)?;
    query(&server, &["new"])?;
    let endpoint = server.endpoint().clone();
    server.shutdown()?;
    let entries = || -> io::Result<_> {
        std::fs::read_dir(&root)?
            .map(|entry| Ok(entry?.file_name()))
            .collect::<io::Result<std::collections::BTreeSet<_>>>()
    };
    let before = entries()?;
    let db = root.join("history.sqlite3");
    let original = std::fs::read(&db)?;
    for command in ["doctor", "stats"] {
        let mut output = Vec::new();
        let status = run(
            parse(&[command, "--json"]).expect("report"),
            &endpoint,
            &mut io::empty(),
            false,
            &mut output,
        )?;
        let value: Value = serde_json::from_slice(&output)?;
        if command == "doctor" {
            assert_eq!(status, ExitCode::from(3));
            assert_eq!(value["schema_version"], 11, "{value}");
            assert_eq!(value["catalog"]["models"]["count"], 0);
        } else {
            assert_eq!(status, ExitCode::SUCCESS);
            assert_eq!(value["sessions"], 1);
        }
        assert!(!value.to_string().contains("store #100%"));
        assert_eq!(entries()?, before);
        assert!(std::fs::read(&db)? == original);
    }
    Ok(())
}
