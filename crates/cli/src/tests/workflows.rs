//! Exercise read/write boundaries and the binding between forecast and ticket.
use super::*;
use flint_protocol::{BackendError, MergeStrategy};

const ID: &str = "1:chat-2:edit";
const BRANCH: &str = "flint/task-0123456789abcdef01234567";

fn forecast() -> Reply {
    serde_json::from_value(json!({
        "type":"WorktreeMergePreflight", "workspace_id":1, "session_id":"chat-2", "turn_id":"edit",
        "branch":BRANCH, "target_branch":"main", "target_head":"b".repeat(40),
        "merge_base":"c".repeat(40), "merge_check":"Clean", "conflicts":[],
        "stats":{"head":"a".repeat(40), "dirty_files":0, "insertions":4, "deletions":2, "ahead":2, "behind":3},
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

fn ticket() -> Result<Value> {
    Ok(json!({
        "type":"GitApproval", "request_id":"merge-1", "operation":"git_merge",
        "target":env::current_dir()?, "impact":"合并", "risk":"目标分支更新",
        "expires_at_ms":u64::MAX.to_string(),
        "arguments":["chat-2","edit",BRANCH,"a".repeat(40),"main","b".repeat(40),
            "Squash","2","1","4","2","one.txt"],
        "commits":[{"hash":"a".repeat(40),"subject":"change"},{"hash":"d".repeat(40),"subject":"first"}]
    }))
}

fn workspace(root: &Path) -> Reply {
    Reply::Sessions {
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
    }
}

#[test]
fn mixed_object_formats_and_shortened_paths_stop_before_a_ticket() -> Result<()> {
    let root = env::current_dir()?;
    for mixed in [true, false] {
        let mut frame = forecast();
        let Reply::WorktreeMergePreflight {
            merge_base, files, ..
        } = &mut frame
        else {
            unreachable!()
        };
        if mixed {
            *merge_base = "c".repeat(64);
        } else {
            files[0].path = format!("data/{}.txt", "a".repeat(64));
        }
        let mut frame = Some(frame);
        let mut out = Vec::new();
        let error = project::run(
            |cmd| match cmd {
                Command::PreflightMergeWorktree { .. } => Ok(frame.take().expect("one forecast")),
                Command::Sessions { .. } if !mixed => Ok(workspace(&root)),
                _ => panic!("unexpected ticket or retry"),
            },
            project::parse(&["worktrees", "merge", ID, "--apply"]).expect("apply"),
            &mut out,
            &mut io::sink(),
        )
        .expect_err("unsafe forecast");
        let (code, message) = diagnostic(error.as_ref(), project::message);
        assert_eq!(code, 1);
        assert!(message.contains(if mixed { "无法核验" } else { "未批准" }));
        assert!(out.is_empty());
    }
    Ok(())
}

fn failed_apply(
    ticket: Value,
    expect_approval: bool,
    response: std::result::Result<Reply, LocalIpcError>,
) -> Result<(u8, String)> {
    let root = env::current_dir()?;
    let mut response = Some(response);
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
                (2, Command::Sessions { .. }) => Ok(workspace(&root)),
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
                        approved,
                        request_id,
                    },
                ) if request_id == "merge-1" => {
                    assert_eq!(*approved, expect_approval);
                    response.take().expect("one decision")
                }
                _ => panic!("unexpected request or retry"),
            }
        },
        options,
        &mut out,
        &mut io::sink(),
    );
    assert_eq!(step, 4);
    assert!(out.is_empty());
    let error = result.expect_err("no confirmed merge");
    Ok(diagnostic(error.as_ref(), project::message))
}

#[test]
fn changed_approval_fields_receive_exactly_one_denial() -> Result<()> {
    let cases = (0..12)
        .map(|i| (format!("/arguments/{i}"), json!("different")))
        .chain([
            (
                "/target".into(),
                json!(env::current_dir()?.join("different")),
            ),
            ("/expires_at_ms".into(), json!("0")),
            ("/commits/1/hash".into(), json!("a".repeat(40))),
            ("/commits/1/hash".into(), json!("B".repeat(40))),
            ("/commits/1/hash".into(), json!("d".repeat(64))),
        ]);
    for (field, value) in cases {
        let mut ticket = ticket()?;
        *ticket.pointer_mut(&field).expect("ticket field") = value;
        let (code, message) = failed_apply(ticket, false, Ok(Reply::Accepted {}))?;
        assert_eq!(code, 1);
        assert!(message.contains("未批准"), "{field}: {message}");
    }
    Ok(())
}

#[test]
fn approved_merge_never_retries_or_reports_an_unconfirmed_result_as_success() -> Result<()> {
    let stale = "Git 审批已失效，请刷新并重新审阅";
    let rejected = LocalIpcError::Backend(BackendError::Rejected {
        reason: stale.into(),
    });
    let unavailable = LocalIpcError::Backend(BackendError::Unavailable {
        reason: "internal".into(),
    });
    let old_head = Reply::GitResult {
        operation: "git_merge".into(),
        head: "A".repeat(40),
        compare_url: None,
    };
    for (response, expected, hint) in [
        (Err(rejected), 1, stale),
        (Err(unavailable), 1, "勿重复提交"),
        (Err(LocalIpcError::Closed), OFFLINE, "勿重复提交"),
        (Ok(Reply::Accepted {}), 1, "合入结果未确认"),
        (Ok(old_head), 1, "合入结果未确认"),
    ] {
        let (code, message) = failed_apply(ticket()?, true, response)?;
        assert_eq!(code, expected);
        assert!(message.contains(hint), "{message}");
    }
    Ok(())
}

#[test]
fn merge_preflight_errors_only_repeat_known_diagnostics() {
    let known = "无法安全完成合入预检，请检查 Git 版本、分支、索引与变更规模";
    for reason in [known, "未知原因 /some/private/path"] {
        let error = LocalIpcError::Backend(BackendError::Rejected {
            reason: reason.into(),
        });
        let (code, message) = diagnostic(&error, project::message);
        assert_eq!(code, 1);
        if reason == known {
            assert_eq!(message, known);
        } else {
            assert!(message.contains("拒绝") && !message.contains(reason));
        }
    }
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
