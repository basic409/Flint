use super::*;

#[test]
fn parses_reviewed_commands_without_granting_by_default() -> Result<()> {
    for (args, expected) in [
        (
            &["git", "switch", "7", "topic", "--create"][..],
            json!({"type":"GitSwitchBranch", "workspace_id":7, "branch":"topic", "create":true}),
        ),
        (
            &["git", "commit", "chat-1", "turn", "--message", "本轮修改"],
            json!({"type":"WorktreeCommit", "session_id":"chat-1", "turn_id":"turn", "message":"本轮修改"}),
        ),
        (
            &["git", "merge", "chat-1", "turn", "main"],
            json!({"type":"WorktreeMerge", "session_id":"chat-1", "turn_id":"turn", "target_branch":"main"}),
        ),
        (
            &["git", "discard", "chat-1", "turn", "--confirm"],
            json!({"type":"WorktreeDiscard", "session_id":"chat-1", "turn_id":"turn", "confirm":true}),
        ),
        (
            &["git", "push", "7", "origin", "main", "topic"],
            json!({"type":"GitPush", "workspace_id":7, "remote":"origin", "source_branch":"main", "target_branch":"topic"}),
        ),
    ] {
        for (flag, grant) in [
            (None, false),
            (Some("--deny"), false),
            (Some("--approve"), true),
        ] {
            let mut args = args.to_vec();
            args.extend(flag);
            let Some(Action::Review { proposal, approve }) = parse(&args) else {
                panic!("expected a reviewed operation")
            };
            assert_eq!(approve, grant);
            assert_eq!(serde_json::to_value(proposal)?, expected);
            for extra in ["--approve", "--deny", "--force"] {
                if flag.is_some() || extra == "--force" {
                    args.push(extra);
                    assert!(parse(&args).is_none());
                    args.pop();
                }
            }
        }
    }
    assert!(matches!(parse(&["git", "summary", "chat-1", "turn"]),
        Some(Action::Catalog(Command::WorktreeSummary { session_id, turn_id }))
            if session_id == "chat-1" && turn_id == "turn"));
    Ok(())
}

#[test]
fn rejects_ambiguous_options_before_connecting() {
    for args in [
        &["search", " "][..],
        &["search", "查询", "--limit", "101"],
        &["search", "查询", "--workspace", "0"],
        &["search", "查询", "--text", "--text"],
        &["git", "branches", "0"],
        &["git", "remotes", "1", "--approve"],
        &["git", "summary", "chat-1", ""],
        &["git", "switch", "1", "topic", "--approve", "--deny"],
        &["git", "commit", "chat-1", "turn", "--message", "--approve"],
        &["git", "merge", "chat-1", "turn", "--deny"],
        &["git", "discard", "chat-1", "turn", "--approve"],
        &["git", "push", "1", "origin", "main", "topic", "--force"],
        &["prompts", "--workspace", "01"],
        &["shortcuts", "set"],
        &["shortcuts", "set", "search="],
        &["shortcuts", "reset", "search"],
        &["mcp", "list", "--approve"],
        &["mcp", "register", "calc", "relative"],
        &["mcp", "remove", "calc"],
    ] {
        assert!(parse(args).is_none(), "{args:?}");
    }
}

#[test]
fn text_search_distinguishes_titles_and_turns_and_scrubs_highlighted_markers() -> Result<()> {
    let reply = serde_json::from_value(json!({"type":"SearchResults", "results":[
        {"session_id":"chat-1", "turn_no":0, "title":"项目", "snippet":"\u{2}项目\u{3}"},
        {"session_id":"chat-1", "turn_no":5, "title":"项目", "snippet":"一行\n\u{2}中文\u{3}"},
        {"session_id":"chat-2", "turn_no":1, "title":"摘要",
            "snippet":concat!("priv", "\u{2}ate\u{3}", " key")}
    ]}))?;
    let mut out = Vec::new();
    manage::search_results(reply, true, &mut out)?;
    assert_eq!(
        String::from_utf8(out)?,
        "chat-1\t标题\t项目\t项目\nchat-1\t第 5 轮\t项目\t一行 中文\nchat-2\t第 1 轮\t摘要\t[redacted]\n"
    );
    Ok(())
}

#[test]
fn search_templates_and_shortcuts_share_the_daemon_without_exposing_settings() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = temp.path().join("store");
    let root = temp.path().join("workspace");
    let prompts = root.join(".flint/prompts");
    std::fs::create_dir_all(&prompts)?;
    std::fs::write(prompts.join("review.md"), "审阅本轮修改")?;
    let server = LocalHistoryServer::desktop(&store)?;
    query(
        &server,
        &["add-workspace", root.to_str().expect("workspace")],
    )?;
    query(&server, &["new", "1"])?;
    query(&server, &["new"])?;
    query(&server, &["rename", "chat-1", "项目检索"])?;
    query(&server, &["rename", "chat-2", "全局检索"])?;
    let all = query(&server, &["search", "检索"])?;
    assert_eq!(all["results"].as_array().expect("hits").len(), 2);
    let hits = query(
        &server,
        &["search", "检索", "--limit", "1", "--workspace", "1"],
    )?;
    assert_eq!(hits["type"], "SearchResults");
    assert_eq!(hits["results"][0]["session_id"], "chat-1");
    assert_eq!(hits["results"][0]["turn_no"], 0);
    assert!(
        hits["results"][0]["snippet"]
            .as_str()
            .expect("snippet")
            .contains('\u{2}')
    );
    assert_eq!(query(&server, &["prompts"])?["templates"], json!([]));
    let scoped = query(&server, &["prompts", "--workspace", "1"])?;
    assert_eq!(
        scoped["templates"],
        json!([{
            "name":"review", "content":"审阅本轮修改", "workspace_id":1
        }])
    );
    let default = json!({"shortcuts":null});
    assert_eq!(query(&server, &["shortcuts"])?, default);
    let changed = query(&server, &["shortcuts", "set", "search=Ctrl+K", "help=F1"])?;
    assert_eq!(
        changed,
        json!({"shortcuts":[
            {"action":"search", "chord":"Ctrl+K"}, {"action":"help", "chord":"F1"}
        ]})
    );
    assert_eq!(query(&server, &["shortcuts"])?, changed);
    assert_eq!(query(&server, &["shortcuts", "reset"])?, default);
    assert_eq!(query(&server, &["shortcuts"])?, default);
    server.shutdown()?;
    Ok(())
}

pub(super) fn review_command(
    server: &LocalHistoryServer,
    args: &[&str],
    grant: bool,
) -> Result<(Value, Value)> {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let status = run_with_err(
        parse(args).expect("reviewable command"),
        server.endpoint(),
        &mut io::empty(),
        false,
        &mut out,
        &mut err,
    )?;
    let disclosure: Value =
        serde_json::from_slice(err.split(|b| *b == b'\n').next().expect("disclosure"))?;
    assert!(
        !disclosure["request_id"]
            .as_str()
            .expect("request")
            .is_empty()
    );
    assert!(!disclosure["risk"].as_str().expect("risk").is_empty());
    assert!(
        disclosure["expires_at_ms"]
            .as_str()
            .expect("expiry")
            .parse::<u64>()?
            > 0
    );
    if grant {
        assert_eq!(status, ExitCode::SUCCESS);
        assert_eq!(serde_json::from_slice::<Value>(&err)?, disclosure);
        Ok((disclosure, serde_json::from_slice(&out)?))
    } else {
        assert_eq!(status, ExitCode::FAILURE);
        assert!(std::str::from_utf8(&err)?.contains("已拒绝"));
        assert!(out.is_empty());
        Ok((disclosure, Value::Null))
    }
}

pub(super) use super::common::init_repo;

#[test]
fn git_switch_refuses_preview_then_approves_on_the_proposing_connection() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let repo = init_repo(temp.path())?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    query(&server, &["add-workspace", repo.to_str().expect("repo")])?;
    assert_eq!(
        query(&server, &["git", "remotes", "1"])?["remotes"],
        json!([])
    );
    let branches = || query(&server, &["git", "branches", "1"]);
    let before = branches()?;
    let mut args = vec!["git", "switch", "1", "topic", "--create"];
    let (proposal, _) = review_command(&server, &args, false)?;
    assert_eq!(proposal["type"], "GitApproval");
    assert_eq!(proposal["operation"], "git_switch");
    assert_eq!(proposal["arguments"][2], "topic");
    assert!(proposal["target"].is_string() && proposal["impact"].is_string());
    assert_eq!(proposal["commits"], json!([]));
    assert_eq!(branches()?, before);
    args.push("--deny");
    let (denied, _) = review_command(&server, &args, false)?;
    assert_ne!(denied["request_id"], proposal["request_id"]);
    assert_eq!(branches()?, before);
    args.pop();
    args.push("--approve");
    let (approved, result) = review_command(&server, &args, true)?;
    assert_ne!(approved["request_id"], denied["request_id"]);
    assert_eq!(result["type"], "GitResult");
    assert_eq!(result["operation"], "git_switch");
    assert!(
        branches()?["branches"]
            .as_array()
            .expect("branches")
            .iter()
            .any(|branch| branch["current"] == true && branch["name"] == "topic")
    );
    server.shutdown()?;
    Ok(())
}

#[test]
fn mcp_registration_discloses_a_short_digest_and_requires_explicit_approval() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let bin = temp.path().join("bin");
    std::fs::create_dir(&bin)?;
    let program = bin.join("fixture.exe");
    // Build the daemon's standalone peer. Registration pins it without launching it.
    let status = std::process::Command::new("rustc")
        .arg("--edition=2024")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../daemon/tests/fixtures/mcp.rs"))
        .arg("-o")
        .arg(&program)
        .status()?;
    assert!(status.success(), "MCP fixture build");
    let program = std::fs::canonicalize(&program)?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut args = vec![
        "mcp",
        "register",
        "calc",
        program.to_str().expect("program"),
        "--read-only",
        "--arg",
        "--stdio",
        "--arg",
        "local",
    ];
    let (proposal, _) = review_command(&server, &args, false)?;
    assert_eq!(proposal["type"], "McpApproval");
    assert_eq!(proposal["server"]["id"], "calc");
    assert_eq!(proposal["server"]["arguments"], json!(["--stdio", "local"]));
    assert_eq!(proposal["server"]["read_only"], true);
    assert_eq!(proposal["digest"].as_str().expect("short digest").len(), 8);
    let list = || query(&server, &["mcp", "list"]);
    assert_eq!(list()?["servers"], json!([]));
    args.push("--deny");
    let (denied, _) = review_command(&server, &args, false)?;
    assert_ne!(denied["request_id"], proposal["request_id"]);
    assert_eq!(list()?["servers"], json!([]));
    args.pop();
    args.push("--approve");
    let (approved, result) = review_command(&server, &args, true)?;
    assert_ne!(approved["request_id"], denied["request_id"]);
    assert_eq!(result["type"], "Accepted");
    assert_eq!(list()?["servers"][0], proposal["server"]);
    query(&server, &["mcp", "remove", "calc", "--confirm"])?;
    assert_eq!(list()?["servers"], json!([]));
    server.shutdown()?;
    Ok(())
}
