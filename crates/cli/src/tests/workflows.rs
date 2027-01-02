//! Exercise read/write boundaries and the binding between forecast and ticket.
use super::*;
use flint_protocol::MergeStrategy;

const ID: &str = "1:chat-2:edit";
const BRANCH: &str = "flint/task-0123456789abcdef01234567";

fn forecast() -> Reply {
    serde_json::from_value(json!({
        "type":"WorktreeMergePreflight", "workspace_id":1, "session_id":"chat-2", "turn_id":"edit",
        "branch":BRANCH, "target_branch":"main", "target_head":"b".repeat(40),
        "merge_base":"c".repeat(40), "merge_check":"Clean", "conflicts":[],
        "stats":{"head":"a".repeat(40), "dirty_files":0, "insertions":4, "deletions":2, "ahead":1, "behind":3},
        "files":[{"path":"one.txt","insertions":4,"deletions":2}]
    })).expect("forecast")
}

#[test]
fn merge_only_reads_the_forecast_unless_apply_is_explicit() -> Result<()> {
    for format in [None, Some("--json")] {
        let mut args = vec!["worktrees", "merge", ID, "--strategy", "squash"];
        args.extend(format);
        let mut out = Vec::new();
        let mut err = Vec::new();
        let mut frame = Some(forecast());
        project::run(
            |cmd| {
                assert!(matches!(cmd, Command::PreflightMergeWorktree {
                    workspace_id: 1, session_id, turn_id, target_branch: None
                } if session_id == "chat-2" && turn_id == "edit"));
                Ok(frame.take().expect("one read only"))
            },
            project::parse(&args).expect("preview"),
            &mut out,
            &mut err,
        )?;
        assert!(err.is_empty());
        if format.is_some() {
            let result: Value = serde_json::from_slice(&out)?;
            assert_eq!(result["dry_run"], true);
            assert_eq!(result["stats"]["behind"], 3);
            assert!(result["head"].is_null());
        } else {
            let text = String::from_utf8(out)?;
            for word in ["dry-run", "squash", "main", "Clean", "+4 -2"] {
                assert!(text.contains(word));
            }
        }
    }
    let options = project::parse(&["worktrees", "merge", ID, "--apply", "--workspace", "2"])
        .expect("workspace");
    let error = project::run(
        |_| panic!("workspace mismatch"),
        options,
        &mut io::sink(),
        &mut io::sink(),
    )
    .expect_err("mismatched workspace");
    assert!(error.to_string().contains("--workspace"));
    Ok(())
}

#[test]
fn changed_approval_fields_receive_exactly_one_denial() -> Result<()> {
    let root = env::current_dir()?;
    for index in 0..=12 {
        let mut ticket = json!({
            "type":"GitApproval", "request_id":"merge-1", "operation":"git_merge",
            "target":root, "impact":"合并", "risk":"目标分支更新",
            "expires_at_ms":u64::MAX.to_string(),
            "arguments":["chat-2","edit",BRANCH,"a".repeat(40),"main","b".repeat(40),
                "Squash","1","1","4","2","one.txt"],
            "commits":[{"hash":"a".repeat(40),"subject":"change"}]
        });
        if index == 12 {
            ticket["target"] = json!(root.join("different"));
        } else {
            ticket["arguments"][index] = json!("different");
        }
        let mut approval = Some(serde_json::from_value(ticket)?);
        let mut step = 0;
        let mut out = Vec::new();
        let options = project::parse(&[
            "worktrees",
            "merge",
            ID,
            "--strategy",
            "squash",
            "--apply",
            "--json",
        ])
        .expect("apply");
        let result = project::run(
            |command| {
                step += 1;
                match (step, command) {
                    (1, Command::PreflightMergeWorktree { .. }) => Ok(forecast()),
                    (2, Command::Sessions { .. }) => Ok(Reply::Sessions {
                        sessions: vec![],
                        settings: Default::default(),
                        next_before: None,
                        workspaces: Some(vec![flint_protocol::Workspace {
                            workspace_id: 1,
                            name: "project".into(),
                            root_path: root.display().to_string(),
                            cli: None,
                            alias: None,
                        }]),
                    }),
                    (
                        3,
                        Command::MergeWorktreeBack {
                            workspace_id: 1,
                            session_id,
                            turn_id,
                            target_branch,
                            source_head,
                            target_head,
                            strategy: MergeStrategy::Squash,
                        },
                    ) if session_id == "chat-2"
                        && turn_id == "edit"
                        && target_branch == "main"
                        && *source_head == "a".repeat(40)
                        && *target_head == "b".repeat(40) =>
                    {
                        Ok(approval.take().expect("ticket"))
                    }
                    (
                        4,
                        Command::ResolveGit {
                            approved: false,
                            request_id,
                        },
                    ) if request_id == "merge-1" => Ok(Reply::Accepted {}),
                    _ => panic!("unexpected approval or retry for field {index}"),
                }
            },
            options,
            &mut out,
            &mut io::sink(),
        );
        assert!(result.is_err() && step == 4 && out.is_empty());
    }
    Ok(())
}

#[test]
fn creation_never_retries_a_committed_checkout_when_rename_fails() {
    let mut calls = 0;
    let mut out = Vec::new();
    let options = project::parse(&["worktrees", "create", "--workspace", "1", "--title", "next"])
        .expect("create");
    let result = project::run(
        |command| {
            calls += 1;
            match (calls, command) {
                (
                    1,
                    Command::CreateWorktreeSession {
                        workspace_id: 1,
                        base_branch: None,
                    },
                ) => Ok(serde_json::from_value(json!({"type":"Created", "session":{
                    "session_id":"chat-3","label":"new","after":"0","workspace_id":1
                }}))
                .expect("created")),
                (2, Command::RenameSession { session_id, title })
                    if session_id == "chat-3" && title == "next" =>
                {
                    Err(LocalIpcError::Closed)
                }
                _ => panic!("unexpected retry or cleanup"),
            }
        },
        options,
        &mut out,
        &mut io::sink(),
    );
    assert!(
        result
            .expect_err("rename failure")
            .to_string()
            .contains("chat-3")
    );
    assert!(out.is_empty() && calls == 2);
}
