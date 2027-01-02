//! Exercise the production parser, transport, rendering and exit status against
//! an isolated desktop owner. Never connect to a developer's default endpoint.
use flint_cli::run_cli;
use flint_daemon::{LocalHistoryClient, LocalHistoryEndpoint, LocalHistoryServer};
use flint_protocol::{AgentMode, DesktopCommand, DesktopReply, WorkspaceMemoryDraft};
use serde_json::{Value, json};
use std::{
    fs, io,
    process::{Command, ExitCode},
};

mod common;

type Result = std::result::Result<(), Box<dyn std::error::Error>>;

fn invoke(endpoint: &LocalHistoryEndpoint, args: &[&str], expected: u8) -> String {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run_cli(
        args,
        Some(endpoint),
        &mut io::empty(),
        false,
        &mut out,
        &mut err,
    );
    let stdout = String::from_utf8(out).expect("UTF-8 stdout");
    let stderr = String::from_utf8(err).expect("UTF-8 stderr");
    assert_eq!(code, ExitCode::from(expected), "{args:?} {stderr}");
    if expected == 0 || args.first() == Some(&"doctor") {
        assert!(stderr.is_empty(), "{stderr}");
        stdout
    } else {
        assert!(stdout.is_empty(), "diagnostics must stay off stdout");
        assert!(!stderr.trim().is_empty());
        stderr
    }
}

fn report(endpoint: &LocalHistoryEndpoint, args: &[&str], code: u8) -> Value {
    let output = invoke(endpoint, args, code);
    assert_eq!(output.lines().count(), 1, "one complete JSON document");
    let value: Value = serde_json::from_str(&output).expect("parse JSON");
    assert!(value.is_object());
    assert_eq!(value["ok"], code == 0);
    value
}

#[test]
fn invalid_command_lines_fail_before_resolving_a_service() -> Result {
    for args in [
        &["sessions", "list", "--workspace"][..],
        &["sessions", "list", "--workspace", "0"],
        &["sessions", "list", "--limit", "-2"],
        &["sessions", "list", "--limit", "0"],
        &["sessions", "list", "--limit", "01"],
        &["sessions", "list", "--limit", "4294967296"],
        &["sessions", "list", "--limit", "2", "--limit", "3"],
        &["sessions", "list", "--workspace", "1", "--workspace", "2"],
        &["sessions", "list", "--json", "--json"],
        &["sessions", "list", "--archived", "--archived"],
        &["sessions", "list", "--before", "1"],
        &["sessions", "list", "--tag", " "],
        &["sessions", "list", "--tag", "x", "--tag", "y"],
        &["sessions", "search"],
        &["sessions", "search", "--json"],
        &["sessions", "search", ""],
        &["sessions", "search", " \t "],
        &["sessions", "search", "*():\""],
        &["sessions", "search", "（），。！？"],
        &["sessions", "search", "x", "--limit", "101"],
        &["sessions", "search", "x", "--limit", "0"],
        &["sessions", "search", "x", "--limit", "18446744073709551616"],
        &["sessions", "search", "x", "--workspace", "--json"],
        &["sessions", "search", "x", "--tag", "--archived"],
        &["sessions", "search", "x", "--json", "--json"],
        &["sessions", "tag", "chat-", "--clear"],
        &["sessions", "tag", "chat-1", "--remove"],
        &["sessions", "tag", "chat-1", "--add", "--json"],
        &["sessions", "tag", "chat-1", "--add", "one", "-h"],
        &["sessions", "tag", "chat-1", "--clear", "--clear"],
        &["sessions", "tag", "chat-1", "--remove", " "],
        &["sessions", "tag", "chat-1", "--add", "one", "--clear"],
        &["sessions", "tag", "chat-1", "--clear", "--remove", "one"],
        &["sessions", "tag", "chat-1", "--add", "a", "--remove", "A"],
        &["sessions", "show"],
        &["sessions", "show", "--json"],
        &["sessions", "show", "  "],
        &["sessions", "show", "chat-\n1"],
        &["sessions", "show", "chat-1", "--json", "--json"],
        &["sessions", "fork"],
        &["sessions", "fork", "chat-"],
        &["sessions", "fork", "chat-1", "--turn", "0"],
        &["sessions", "fork", "chat-1", "--turn", "4294967296"],
        &["sessions", "fork", "chat-1", "--turn", "1", "--turn", "2"],
        &["sessions", "fork", "chat-1", "--title", "--json"],
        &["sessions", "fork", "chat-1", "--title", "   "],
        &["sessions", "fork", "chat-1", "--json", "--json"],
        &["sessions", "show", "chat-1", "--force"],
        &["worktrees"],
        &["worktrees", "list", "--apply"],
        &["worktrees", "list", "--workspace", "--json"],
        &["worktrees", "create", "--base", "HEAD"],
        &["worktrees", "create", "--base", "flint/task-reserved"],
        &["worktrees", "create", "--base", "a", "--base", "b"],
        &["worktrees", "create", "--title", "bad\ntitle"],
        &["worktrees", "create", "--title", "a", "--title", "b"],
        &["worktrees", "create", "--apply"],
        &["worktrees", "merge"],
        &["worktrees", "merge", "1:chat-2:../t", "--apply"],
        &["worktrees", "merge", "1:chat-2:t", "--strategy", "rebase"],
        &[
            "worktrees",
            "merge",
            "1:chat-2:t",
            "--strategy",
            "merge",
            "--strategy",
            "squash",
        ],
        &["worktrees", "merge", "1:chat-2:t", "--approve"],
        &["worktrees", "merge", "1:chat-2:t", "--apply", "--apply"],
        &["worktrees", "preflight"],
        &["worktrees", "preflight", "1:chat-2:../t"],
        &["worktrees", "preflight", "1:chat-2:t", "--workspace", "1"],
        &["worktrees", "prune", "--apply", "--apply"],
        &["worktrees", "prune", "--approve"],
        &["worktrees", "prune", "--workspace", "0", "--apply"],
        &["memory", "list", "--workspace", "1", "--workspace", "2"],
        &["memory", "list", "--json", "--json"],
        &["memory", "list", "--apply"],
        &["doctor", "--json", "unexpected"],
        &["doctor", "--strict", "--json", "--strict"],
        &["doctor", "--strict", "--json", "--json"],
        &["usage", "--days", "0", "--json"],
        &["completions"],
        &["completions", "sh"],
        &["completions", "bash", "--json"],
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_flint"))
            .args(args)
            .output()?;
        assert_eq!(result.status.code(), Some(2), "{args:?}");
        assert!(result.stdout.is_empty());
        assert!(String::from_utf8(result.stderr)?.contains("flint --help"));
    }
    Ok(())
}

#[test]
fn memory_views_resolve_roots_omit_bodies_and_leave_notes_intact() -> Result {
    let tmp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&tmp.path().join("store"))?;
    let endpoint = server.endpoint();
    let root = tmp.path().join("项目 根");
    let child = root.join("src");
    fs::create_dir_all(&child)?;
    let path = root.to_str().expect("UTF-8");
    invoke(endpoint, &["add-workspace", path], 0);
    let empty = invoke(endpoint, &["memory", "list", "--workspace", path], 0);
    assert_eq!(empty.trim_end(), "ID\tPINNED\tENABLED\tTITLE");
    let absent = root.join("absent");
    let message = invoke(
        endpoint,
        &[
            "memory",
            "list",
            "--workspace",
            absent.to_str().expect("UTF-8"),
        ],
        4,
    );
    assert!(message.contains("flint workspaces") && !message.contains(path));
    let mut client = LocalHistoryClient::connect(endpoint)?;
    let title = "界🛠".repeat(30);
    let body = "仅供项目使用的正文";
    client.command(&DesktopCommand::UpsertWorkspaceMemory {
        workspace_id: 1,
        id: None,
        memory: WorkspaceMemoryDraft {
            title: title.clone(),
            content: body.into(),
            pinned: true,
            enabled: false,
        },
    })?;
    let table = invoke(endpoint, &["memory", "list", "--workspace", "1"], 0);
    assert!(table.contains(&format!("1\ttrue\tfalse\t{}…", "界🛠".repeat(24))));
    assert!(!table.contains(body));
    let output = invoke(
        endpoint,
        &["memory", "list", "--json", "--workspace", path],
        0,
    );
    assert_eq!(output.lines().count(), 1);
    assert_eq!(
        serde_json::from_str::<Value>(&output)?,
        json!({
            "workspace_id": 1,
            "memories": [{"id":1,"title":title,"pinned":true,"enabled":false}]
        })
    );
    let missing = invoke(
        endpoint,
        &[
            "memory",
            "list",
            "--workspace",
            child.to_str().expect("child"),
        ],
        4,
    );
    assert!(missing.contains("flint workspaces") && !missing.contains(path));
    invoke(endpoint, &["memory", "list", "--workspace", "99"], 4);
    let DesktopReply::WorkspaceMemories { memories, .. } =
        client.command(&DesktopCommand::ListWorkspaceMemories { workspace_id: 1 })?
    else {
        panic!("memory listing")
    };
    assert_eq!(memories[0].content, body);
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn memory_commands_preserve_text_and_scope_across_the_full_lifecycle() -> Result {
    let tmp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&tmp.path().join("store"))?;
    let endpoint = server.endpoint();
    let root = tmp.path().join("项目 根");
    fs::create_dir(&root)?;
    let path = root.to_str().expect("UTF-8");
    invoke(endpoint, &["add-workspace", path], 0);
    let other = tmp.path().join("other");
    fs::create_dir(&other)?;
    invoke(
        endpoint,
        &["add-workspace", other.to_str().expect("UTF-8")],
        0,
    );
    let body = "第一行\n保留原始格式\t包括空格 ";
    let memory = |args: &[&str], workspace: &str, code| {
        let args = [&["memory"][..], args, &["--workspace", workspace, "--json"]].concat();
        let output = invoke(endpoint, &args, code);
        assert!(!output.contains("保留原始格式"));
        if code == 0 {
            assert_eq!(output.lines().count(), 1);
            serde_json::from_str::<Value>(&output).expect("one object")
        } else {
            Value::String(output)
        }
    };
    let note = |pinned, enabled| json!({"id": 1, "title": "工作流程", "pinned": pinned, "enabled": enabled});
    assert_eq!(
        memory(
            &[
                "add",
                "工作流程",
                "--disabled",
                "--content",
                body,
                "--pinned"
            ],
            path,
            0
        ),
        json!({"workspace_id": 1, "memory": note(true, false)})
    );
    memory(&["enable", "1"], "2", 4);
    memory(&["remove", "1"], "2", 4);
    for (verb, pinned, enabled) in [
        ("unpin", false, false),
        ("enable", false, true),
        ("pin", true, true),
        ("pin", true, true),
        ("disable", true, false),
    ] {
        assert_eq!(
            memory(&[verb, "1"], "1", 0),
            json!({"workspace_id":1, "memory":note(pinned,enabled)})
        );
        assert_eq!(
            memory(&["list"], path, 0)["memories"],
            json!([note(pinned, enabled)])
        );
    }
    let mut client = LocalHistoryClient::connect(endpoint)?;
    let DesktopReply::WorkspaceMemories { memories, .. } =
        client.command(&DesktopCommand::ListWorkspaceMemories { workspace_id: 1 })?
    else {
        panic!("expected saved memory")
    };
    assert_eq!(memories[0].content, body);
    drop(client);
    assert_eq!(
        memory(&["remove", "1"], path, 0),
        json!({"workspace_id":1, "removed_id":1})
    );
    assert_eq!(memory(&["list"], "1", 0)["memories"], json!([]));
    for verb in ["pin", "unpin", "enable", "disable", "remove"] {
        memory(&[verb, "1"], "1", 4);
        for id in ["0", "01", "+1", "-1", "4294967296", "invalid-note-id"] {
            let error = memory(&[verb, id], "1", 2);
            assert!(error.as_str().is_some_and(|s| s.contains("前导零")));
            assert!(!error.to_string().contains("invalid-note-id"));
        }
    }
    let extra = memory(&["pin", "1", "--content", body], "1", 2);
    assert!(!extra.to_string().contains("记忆 ID"));
    let text = invoke(
        endpoint,
        &[
            "memory",
            "add",
            "默认",
            "--content",
            body,
            "--workspace",
            "1",
        ],
        0,
    );
    assert!(text.contains("2\tfalse\ttrue\t默认") && !text.contains("保留原始格式"));
    let rejected = memory(&["add", "拒绝", "--content", &"a".repeat(32)], "1", 1);
    assert!(!rejected.to_string().contains("aaaa"));
    let invalid = memory(&["add", "无效", "--content", &"界".repeat(2049)], "1", 2);
    assert!(!invalid.to_string().contains("界"));
    server.shutdown()?;
    Ok(())
}

#[test]
fn project_views_do_not_guess_an_unrelated_workspace_or_prune_unmanaged_files() -> Result {
    let tmp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&tmp.path().join("store"))?;
    let endpoint = server.endpoint();
    let repo = common::init_repo(tmp.path())?;
    let path = repo.to_str().expect("root");
    let file = repo.join("keep.txt");
    fs::write(&file, "keep")?;
    invoke(endpoint, &["add-workspace", path], 0);
    invoke(endpoint, &["worktrees", "prune", "--apply"], 4);
    let child = repo.join("src");
    fs::create_dir(&child)?;
    invoke(
        endpoint,
        &[
            "worktrees",
            "prune",
            "--workspace",
            child.to_str().expect("child"),
            "--apply",
        ],
        4,
    );
    let list = invoke(
        endpoint,
        &["worktrees", "list", "--workspace", path, "--json"],
        0,
    );
    let result: Value = serde_json::from_str(&list)?;
    assert_eq!(result["target_branch"], "main");
    assert_eq!(result["worktrees"], json!([]));
    let preview = invoke(endpoint, &["worktrees", "prune", "--workspace", "1"], 0);
    assert!(preview.contains("dry-run"));
    for apply in [false, true] {
        let mut args = vec!["worktrees", "prune", "--workspace", "1", "--json"];
        if apply {
            args.push("--apply");
        }
        let output = invoke(endpoint, &args, 0);
        assert_eq!(
            serde_json::from_str::<Value>(&output)?,
            json!({
                "workspace_id":1, "dry_run":!apply, "candidates":[], "pruned":[]
            })
        );
    }
    assert_eq!(fs::read_to_string(file)?, "keep");
    server.shutdown()?;
    Ok(())
}

#[test]
fn workspace_filter_reaches_later_pages_and_limit_applies_after_filtering() -> Result {
    let tmp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&tmp.path().join("store"))?;
    let endpoint = server.endpoint();
    let project = tmp.path().join("项目");
    fs::create_dir(&project)?;
    invoke(
        endpoint,
        &["add-workspace", project.to_str().expect("project")],
        0,
    );
    let mut client = LocalHistoryClient::connect(endpoint)?;
    for n in 1..=55 {
        client.command(&DesktopCommand::Create {
            workspace_id: (n <= 3).then_some(1),
        })?;
    }
    client.command(&DesktopCommand::SelectMode {
        session_id: "chat-3".into(),
        mode: AgentMode::Plan,
    })?;
    drop(client);

    let full = report(endpoint, &["sessions", "list", "--json"], 0);
    assert_eq!(full["total"], 55);
    assert_eq!(full["sessions"].as_array().expect("rows").len(), 20);
    let rows = report(
        endpoint,
        &[
            "sessions",
            "list",
            "--json",
            "--limit",
            "1",
            "--workspace",
            "1",
        ],
        0,
    );
    assert_eq!(
        rows,
        json!({
            "ok": true, "total": 3,
            "sessions": [{
                "session_id": "chat-3", "workspace_id": 1, "mode": "plan", "title": "新对话",
                "pinned": false, "archived": false, "planner": false, "updated_at_ms": null,
                "tags": []
            }]
        })
    );
    let all = report(
        endpoint,
        &["sessions", "list", "--limit", "4294967295", "--json"],
        0,
    );
    assert_eq!(all["sessions"].as_array().expect("rows").len(), 55);
    let text = invoke(
        endpoint,
        &["sessions", "list", "--workspace", "1", "--limit", "1"],
        0,
    );
    for label in [
        "ID",
        "MODE",
        "UPDATED (UTC)",
        "chat-3",
        "plan",
        "暂无",
        "新对话",
        "1 / 3",
    ] {
        assert!(text.contains(label), "{text}");
    }
    assert!(!text.contains("chat-2"));
    invoke(
        endpoint,
        &["sessions", "tag", "chat-1", "--add", "Later"],
        0,
    );
    let tagged = report(
        endpoint,
        &[
            "sessions", "list", "--tag", "later", "--limit", "1", "--json",
        ],
        0,
    );
    assert_eq!(tagged["total"], 1);
    assert_eq!(tagged["sessions"][0]["session_id"], "chat-1");
    assert_eq!(tagged["sessions"][0]["tags"], json!(["Later"]));
    assert!(
        invoke(
            endpoint,
            &["sessions", "list", "--workspace", "9", "--json"],
            4
        )
        .contains("flint workspaces")
    );
    // Exact IDs must win over matching prefixes even on the last catalog page.
    let exact = report(endpoint, &["sessions", "show", "chat-1", "--json"], 0);
    assert_eq!(exact["session"]["session_id"], "chat-1");
    assert_eq!(exact["session"]["workspace_id"], 1);
    let ambiguous = invoke(endpoint, &["sessions", "show", "chat-", "--json"], 2);
    let ids = (1..=55)
        .map(|n| format!("chat-{n}"))
        .collect::<Vec<_>>()
        .join("、");
    assert!(
        ambiguous.contains(&ids),
        "every catalog page must contribute candidates"
    );
    assert!(!ambiguous.contains("新对话"));
    server.shutdown()?;
    Ok(())
}

#[test]
fn session_tags_edit_once_preserve_spelling_and_validate_before_writing() -> Result {
    let tmp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&tmp.path().join("store"))?;
    let endpoint = server.endpoint();
    invoke(endpoint, &["new"], 0);
    let added = report(
        endpoint,
        &[
            "sessions",
            "tag",
            "chat-1",
            "--add",
            "  Café  A ",
            "项目",
            "--add",
            "CAFÉ A",
            "Next",
            "--json",
        ],
        0,
    );
    assert_eq!(
        added,
        json!({"ok":true,"session_id":"chat-1","tags":["Café A","Next","项目"]})
    );
    let noop = [
        "sessions", "tag", "chat-1", "--add", "NEXT", "--remove", "other",
    ];
    assert!(invoke(endpoint, &noop, 0).contains("标签未变"));
    assert_eq!(
        report(endpoint, &[&noop[..], &["--json"]].concat(), 0),
        added
    );
    for args in [
        &[
            "sessions", "tag", "chat-1", "--add", "valid", "密钥", "--json",
        ][..],
        &["sessions", "list", "--tag", "密钥", "--json"],
        &["sessions", "search", "test", "--tag", "密钥", "--json"],
    ] {
        let error = invoke(endpoint, args, 2);
        assert!(error.contains("标签") && !error.contains("密钥"));
    }
    assert_eq!(
        report(endpoint, &["sessions", "tag", "chat-1", "--json"], 0),
        added
    );
    let edited = report(
        endpoint,
        &[
            "sessions", "tag", "chat-1", "--remove", "项目", "NEXT", "--add", "Beta", "alpha",
            "café a", "--json",
        ],
        0,
    );
    assert_eq!(edited["tags"], json!(["alpha", "Beta", "Café A"]));
    assert!(invoke(endpoint, &["sessions", "list", "--tag", "CAFÉ  a"], 0).contains("Beta"));
    assert_eq!(
        report(
            endpoint,
            &["sessions", "list", "--tag", "项目", "--json"],
            0
        )["total"],
        0
    );
    invoke(
        endpoint,
        &[
            "sessions", "tag", "chat-1", "--add", "1", "2", "3", "4", "5", "6", "--json",
        ],
        2,
    );
    invoke(
        endpoint,
        &["sessions", "tag", "chat-99", "--clear", "--json"],
        4,
    );
    invoke(endpoint, &["archive", "chat-1"], 0);
    assert_eq!(
        report(endpoint, &["sessions", "tag", "chat-1", "--json"], 0),
        edited
    );
    assert!(invoke(endpoint, &["sessions", "tag", "chat-1"], 0).contains("alpha, Beta, Café A"));
    assert_eq!(
        report(
            endpoint,
            &["sessions", "tag", "chat-1", "--clear", "--json"],
            0
        )["tags"],
        json!([])
    );
    assert_eq!(
        report(endpoint, &["sessions", "show", "chat-1", "--json"], 0)["session"]["tags"],
        json!([])
    );
    server.shutdown()?;
    Ok(())
}

#[test]
fn session_search_uses_fts_with_workspace_tags_and_archive_filters() -> Result {
    let tmp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&tmp.path().join("store"))?;
    let endpoint = server.endpoint();
    let root = tmp.path().join("项目 A");
    fs::create_dir(&root)?;
    let path = root.to_str().expect("UTF-8");
    invoke(endpoint, &["add-workspace", path], 0);
    invoke(endpoint, &["new", "1"], 0);
    invoke(endpoint, &["rename", "chat-1", "中文检索 Flint roadmap"], 0);
    invoke(
        endpoint,
        &["sessions", "tag", "chat-1", "--add", "Sprint", "待办"],
        0,
    );
    for id in ["chat-2", "chat-3"] {
        invoke(endpoint, &["new"], 0);
        invoke(endpoint, &["rename", id, "Flint roadmap"], 0);
    }
    invoke(endpoint, &["archive", "chat-3"], 0);

    let chinese = report(
        endpoint,
        &["sessions", "search", "检索", "--workspace", path, "--json"],
        0,
    );
    assert_eq!(
        chinese,
        json!({"ok":true,"truncated":false,"results":[{
            "session_id":"chat-1", "workspace_id":1, "title":"中文检索 Flint roadmap",
            "tags":["Sprint","待办"], "snippet":"中文检索 Flint roadmap", "turn_no":0,
            "match_offset":2, "updated_at_ms":null, "pinned":false, "archived":false
        }]})
    );
    for filter in [["--tag", "sPRINT"], ["--workspace", "1"]] {
        let result = report(
            endpoint,
            &[
                "sessions",
                "search",
                "flint roa",
                filter[0],
                filter[1],
                "--json",
            ],
            0,
        );
        assert_eq!(result["results"].as_array().expect("hits").len(), 1);
        assert_eq!(result["results"][0]["session_id"], "chat-1");
    }
    let text = invoke(
        endpoint,
        &["sessions", "search", "Flint", "--tag", "待办"],
        0,
    );
    for value in [
        "WORKSPACE",
        "UPDATED (UTC)",
        "chat-1",
        "Sprint",
        "中文检索",
        "roadmap",
    ] {
        assert!(text.contains(value), "{text}");
    }
    assert!(!text.contains(['\x02', '\x03']) && !text.contains(path));
    let one = report(
        endpoint,
        &["sessions", "search", "Flint", "--limit", "1", "--json"],
        0,
    );
    assert_eq!(one["results"].as_array().expect("limited").len(), 1);
    assert_eq!(one["results"][0]["archived"], false);
    assert_eq!(one["truncated"], true);
    let note = invoke(
        endpoint,
        &["sessions", "search", "Flint", "--limit", "1"],
        0,
    );
    assert!(note.contains("前 1 条") && note.contains("--limit"));
    let archived = report(
        endpoint,
        &["sessions", "search", "Flint", "--archived", "--json"],
        0,
    );
    assert_eq!(archived["results"][0]["session_id"], "chat-3");
    assert_eq!(archived["results"][0]["archived"], true);
    for query in [
        "nohits",
        "flint\" OR (missing*)",
        "Flint NOT roadmap",
        "OR",
        "NOT",
        "title:missing",
        &"x".repeat(256),
    ] {
        assert_eq!(
            report(endpoint, &["sessions", "search", query, "--json"], 0),
            json!({"ok":true,"results":[],"truncated":false})
        );
    }
    for query in ["\"Flint\"", "(Flint*)", "（中文，检索）"] {
        let result = report(
            endpoint,
            &["sessions", "search", query, "--limit", "100", "--json"],
            0,
        );
        assert!(!result["results"].as_array().expect("matches").is_empty());
    }
    let empty = invoke(endpoint, &["sessions", "search", "nohits"], 0);
    assert!(empty.contains("未找到") && empty.contains("--archived"));
    let child = root.join("child");
    fs::create_dir(&child)?;
    for selector in [
        "99",
        child.to_str().expect("child"),
        root.join("missing").to_str().expect("missing"),
    ] {
        let error = invoke(
            endpoint,
            &[
                "sessions",
                "search",
                "Flint",
                "--workspace",
                selector,
                "--json",
            ],
            4,
        );
        assert!(error.contains("flint workspaces") && !error.contains(path));
    }
    let relative = tempfile::tempdir_in(".")?;
    let registered = relative.path().canonicalize()?;
    invoke(
        endpoint,
        &[
            "add-workspace",
            registered.to_str().expect("registered root"),
        ],
        0,
    );
    let relative_path = registered
        .file_name()
        .and_then(|name| name.to_str())
        .expect("relative root");
    let scoped = report(
        endpoint,
        &[
            "sessions",
            "search",
            "Flint",
            "--workspace",
            relative_path,
            "--json",
        ],
        0,
    );
    assert_eq!(scoped["results"], json!([]));
    server.shutdown()?;
    Ok(())
}

#[test]
fn show_resolves_archived_ids_and_rejects_cross_catalog_ambiguity() -> Result {
    let tmp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&tmp.path().join("store"))?;
    let endpoint = server.endpoint();
    assert_eq!(
        report(endpoint, &["sessions", "list", "--json"], 0),
        json!({"ok":true, "sessions":[], "total":0})
    );
    assert_eq!(
        report(endpoint, &["sessions", "list", "--archived", "--json"], 0),
        json!({"ok":true, "sessions":[], "total":0})
    );
    assert!(invoke(endpoint, &["sessions", "list"], 0).contains("暂无会话"));
    assert!(invoke(endpoint, &["sessions", "show", "chat-", "--json"], 4).contains("会话不存在"));
    invoke(endpoint, &["new"], 0);
    invoke(endpoint, &["rename", "chat-1", "终端🦀"], 0);
    invoke(endpoint, &["archive", "chat-1"], 0);
    assert_eq!(
        report(endpoint, &["sessions", "list", "--json"], 0)["total"],
        0
    );
    let archived = report(endpoint, &["sessions", "list", "--json", "--archived"], 0);
    assert_eq!(archived["total"], 1);
    assert_eq!(archived["sessions"][0]["archived"], true);
    let detail = report(endpoint, &["sessions", "show", "cha", "--json"], 0);
    assert_eq!(
        detail,
        json!({
            "ok": true, "session": archived["sessions"][0],
            "turns": [], "next_before": null, "changed_files": []
        })
    );
    assert_eq!(detail["session"]["mode"], "ask");
    let text = invoke(endpoint, &["sessions", "show", "chat-"], 0);
    for label in ["chat-1", "终端🦀", "已归档", "最近轮次", "变更文件"] {
        assert!(text.contains(label));
    }

    invoke(endpoint, &["new"], 0);
    let err = invoke(endpoint, &["sessions", "show", "chat-", "--json"], 2);
    assert!(err.contains("歧义") && err.contains("完整 ID"));
    assert!(err.contains("chat-1、chat-2") && !err.contains("终端"));
    assert_eq!(invoke(endpoint, &["sessions", "show", "cha"], 2), err);
    let active = report(endpoint, &["sessions", "list", "--json"], 0);
    assert_eq!(active["total"], 1);
    assert_eq!(active["sessions"][0]["session_id"], "chat-2");
    assert_eq!(
        report(endpoint, &["sessions", "show", "chat-1", "--json"], 0),
        detail
    );
    invoke(endpoint, &["archive", "chat-1", "--undo"], 0);
    assert_eq!(
        report(endpoint, &["sessions", "list", "--json"], 0)["total"],
        2
    );
    assert_eq!(
        report(endpoint, &["sessions", "list", "--archived", "--json"], 0)["total"],
        0
    );
    for args in [
        &["sessions", "show", "chat-99", "--json"][..],
        &["history", "chat-99"],
        &["sessions", "export", "chat-99", "--format", "json"],
        &["usage", "chat-99"],
        &["changes", "chat-99"],
    ] {
        assert!(invoke(endpoint, args, 4).contains("flint sessions list"));
    }
    server.shutdown()?;
    Ok(())
}

#[test]
fn terminal_preview_clips_on_character_boundaries_and_json_keeps_full_title() -> Result {
    let tmp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&tmp.path().join("store"))?;
    let endpoint = server.endpoint();
    invoke(endpoint, &["new"], 0);
    let head = format!("{}🦀", "x".repeat(47));
    let title = format!("{head}中文尾部");
    invoke(endpoint, &["rename", "chat-1", &title], 0);
    let table = invoke(endpoint, &["sessions", "list"], 0);
    assert!(table.contains(&format!("{head}…")));
    assert!(!table.contains("尾部"));
    assert_eq!(
        report(endpoint, &["sessions", "list", "--json"], 0)["sessions"][0]["title"],
        title
    );
    invoke(endpoint, &["rename", "chat-1", "a\u{202e}b\u{2069}c"], 0);
    let text = invoke(endpoint, &["sessions", "show", "chat-1"], 0);
    assert!(!text.contains(['\u{202e}', '\u{2069}']));
    let digest = "abcdef01".repeat(8);
    invoke(endpoint, &["rename", "chat-1", &digest], 0);
    let shown = report(endpoint, &["sessions", "show", "chat-1", "--json"], 0);
    assert_eq!(shown["session"]["title"], "abcdef01");
    server.shutdown()?;
    Ok(())
}

#[test]
fn disconnected_commands_keep_stdout_clean_and_doctor_reports_all_checks() -> Result {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("uninitialized");
    fs::create_dir(&dir)?;
    let endpoint = LocalHistoryEndpoint::for_directory(&dir)?;
    for args in [
        &["status"][..],
        &["sessions", "list", "--json"],
        &["sessions", "search", "query", "--json"],
        &["sessions", "tag", "chat-1", "--add", "one", "--json"],
        &["sessions", "show", "cha", "--json"],
        &["sessions", "export", "chat-1", "--format", "json"],
        &["memory", "list", "--workspace", "1", "--json"],
        &[
            "memory",
            "add",
            "title",
            "--content",
            "body",
            "--workspace",
            "1",
        ],
        &["memory", "pin", "1", "--workspace", "1"],
        &["memory", "remove", "1", "--workspace", "1"],
        &["worktrees", "prune", "--workspace", "1", "--apply"],
    ] {
        let message = invoke(&endpoint, args, 3);
        assert!(message.contains("flint-daemon desktop-serve"));
        assert!(!message.contains("uninitialized"));
    }
    invoke(&endpoint, &["usage", "--json"], 4);
    let data = report(&endpoint, &["doctor", "--json"], 3);
    let strict = report(&endpoint, &["doctor", "--strict", "--json"], 3);
    assert_eq!(strict["strict"], true);
    assert_eq!(strict["daemon_connected"], false);
    assert_eq!(data["cli_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(data["daemon_connected"], false);
    assert!(data["keyring_backend"].is_string());
    assert!(data["daemon_version"].is_null() && data["schema_version"].is_null());
    let checks = data["checks"].as_array().expect("checks");
    for name in [
        "storage",
        "sqlite",
        "daemon",
        "keyring",
        "git",
        "catalog",
        "plugins",
        "cli_engines",
    ] {
        let check = checks
            .iter()
            .find(|item| item["name"] == name)
            .expect("named check");
        assert!(matches!(
            check["status"].as_str(),
            Some("ok" | "warn" | "error")
        ));
        assert!(check["detail"].is_string());
        if check["status"] != "ok" {
            assert!(check["suggestion"].is_string());
        }
        if name == "daemon" {
            assert_eq!(check["status"], "error");
            assert_eq!(check["repair_command"], "flint-daemon desktop-serve");
        } else if name == "cli_engines" {
            assert_eq!(check["status"], "warn");
            assert_eq!(data["cli_engines"], Value::Null);
        }
    }
    for private in [
        "uninitialized",
        "history.sqlite3",
        "SystemRoot",
        "LOCALAPPDATA",
        "HOME=",
        "PATH=",
    ] {
        assert!(!data.to_string().contains(private));
    }
    assert_eq!(fs::read_dir(&dir)?.count(), 0);
    Ok(())
}

#[test]
fn doctor_counts_bad_manifests_and_missing_engines_without_exposing_inputs() -> Result {
    use flint_protocol::{CliEngineKind, CliEngineProfile};

    let tmp = tempfile::tempdir()?;
    let store = tmp.path().join("private-store");
    let server = LocalHistoryServer::desktop(&store)?;
    let endpoint = server.endpoint();
    let good = store.join("plugins/private-bundle");
    fs::create_dir_all(&good)?;
    fs::write(
        good.join("plugin.json"),
        r#"{"name":"private-label","disabled":true}"#,
    )?;
    let healthy = report(endpoint, &["doctor", "--json"], 0);
    assert_eq!(healthy["plugins"]["count"], 1);
    assert_eq!(healthy["plugins"]["invalid_manifests"], 0);
    assert_eq!(
        healthy["cli_engines"],
        json!({"count":0, "available":0, "unavailable":0})
    );
    for name in ["plugins", "cli_engines"] {
        assert!(
            healthy["checks"]
                .as_array()
                .expect("checks")
                .iter()
                .any(|c| c["name"] == name && c["status"] == "ok")
        );
    }
    let broken = store.join("plugins/private-broken");
    fs::create_dir_all(&broken)?;
    fs::write(broken.join("plugin.json"), "{private-malformed")?;
    fs::create_dir_all(store.join("plugins/private-missing"))?;

    // Pin a disposable local binary via the real desktop API, then remove it
    // without changing its profile. No engine detection or model is needed.
    let bin = tmp.path().join("bin");
    fs::create_dir(&bin)?;
    let program = bin.join(format!("private-program{}", std::env::consts::EXE_SUFFIX));
    fs::copy(env!("CARGO_BIN_EXE_flint"), &program)?;
    LocalHistoryClient::connect(endpoint)?.command(&DesktopCommand::SaveCliEngineProfile {
        profile: CliEngineProfile {
            id: "private-id".into(),
            name: "private-name".into(),
            kind: CliEngineKind::Custom,
            program: program.to_str().expect("local path").into(),
            args: vec!["--private-arg".into()],
            enabled: true,
            detected_version: None,
            verified_digest_short: None,
        },
    })?;
    let found = report(endpoint, &["doctor", "--json"], 0);
    assert_eq!(
        found["cli_engines"],
        json!({"count":1, "available":1, "unavailable":0})
    );
    fs::remove_file(&program)?;
    let text = invoke(endpoint, &["doctor"], 0);
    let strict = report(endpoint, &["doctor", "--strict", "--json"], 1);
    assert_eq!(
        strict["cli_engines"],
        json!({"count":1, "available":0, "unavailable":1})
    );
    assert_eq!(strict["plugins"]["invalid_manifests"], 2);
    assert_eq!(
        strict["plugins"]["paths"],
        json!([{"path":"<store>/plugins/<redacted>/plugin.json","count":2}])
    );
    for name in ["plugins", "cli_engines"] {
        assert!(text.contains(&format!("[warn] {name}")));
        assert!(
            strict["checks"]
                .as_array()
                .expect("checks")
                .iter()
                .any(|c| c["name"] == name && c["status"] == "warn")
        );
    }
    for output in [
        text,
        healthy.to_string(),
        found.to_string(),
        strict.to_string(),
    ] {
        assert!(!output.contains("private-"));
    }
    assert_eq!(
        fs::read_to_string(broken.join("plugin.json"))?,
        "{private-malformed"
    );
    assert!(!store.join("config.json").exists());
    server.shutdown()?;
    Ok(())
}

#[test]
fn connected_daemon_without_a_store_path_reports_errors_in_both_modes() -> Result {
    let tmp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&tmp.path().join("store"))?;
    // An address-only endpoint connects but cannot infer a history directory.
    let address = LocalHistoryEndpoint::new(server.endpoint().path())?;
    for args in [&["doctor", "--json"][..], &["doctor", "--strict", "--json"]] {
        let data = report(&address, args, 1);
        assert_eq!(data["daemon_connected"], true);
        // A desktop Sessions command could still return profiles here, but
        // would also run maintenance. Only the read-only store may supply them.
        assert_eq!(data["cli_engines"], Value::Null);
        assert_eq!(data["strict"], args.contains(&"--strict"));
        let checks = data["checks"].as_array().expect("checks");
        for name in ["storage", "sqlite"] {
            assert!(
                checks
                    .iter()
                    .any(|c| c["name"] == name && c["status"] == "error")
            );
        }
        assert!(
            checks
                .iter()
                .any(|c| c["name"] == "daemon" && c["status"] == "ok")
        );
    }
    server.shutdown()?;
    Ok(())
}

#[test]
fn reachable_daemon_reports_versions_and_closed_store_still_supports_usage() -> Result {
    let tmp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&tmp.path().join("private-history"))?;
    let endpoint = server.endpoint().clone();
    invoke(&endpoint, &["new"], 0);
    // The empty provider catalog is a warning, distinct from an unreachable daemon.
    let default = report(&endpoint, &["doctor", "--json"], 0);
    let doctor = report(&endpoint, &["doctor", "--json", "--strict"], 1);
    assert_eq!(default["strict"], false);
    assert_eq!(doctor["strict"], true);
    for data in [&default, &doctor] {
        let checks = data["checks"].as_array().expect("checks");
        assert!(checks.iter().all(|c| c["status"] != "error"));
        assert!(
            checks
                .iter()
                .any(|c| c["name"] == "catalog" && c["status"] == "warn")
        );
        for core in ["storage", "sqlite", "daemon"] {
            assert!(
                checks
                    .iter()
                    .any(|c| c["name"] == core && c["status"] == "ok")
            );
        }
    }
    assert!(invoke(&endpoint, &["doctor"], 0).contains("体检结果：通过（有警告）"));
    assert_eq!(doctor["cli_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(doctor["daemon_connected"], true);
    assert_eq!(doctor["daemon_version"], env!("CARGO_PKG_VERSION"));
    assert!(doctor["schema_version"].is_number());
    assert_eq!(doctor["catalog"]["models"]["count"], 0);
    assert!(!doctor.to_string().contains("private-history"));
    server.shutdown()?;
    let stats = report(&endpoint, &["stats", "--json"], 0);
    assert_eq!(report(&endpoint, &["usage", "--json"], 0), stats);
    assert_eq!(stats["sessions"], 1);
    assert_eq!(stats["messages"], 0);
    assert!(stats["tokens"].is_object() && stats["costs"].is_object());
    Ok(())
}
