//! Adversarial IPC frames that a healthy desktop owner would never send.
use super::*;
use flint_protocol::{
    BackendError, MergeCheck, PruneCandidate, PruneStatus, Workspace, WorkspaceMemory,
    WorkspaceWorktree, WorktreeStats,
};

fn options<'a>(args: &[&'a str]) -> project::Options<'a> {
    project::parse(args).expect("project command")
}

#[test]
fn redacts_a_complete_memory_title_before_clipping_in_either_format() -> Result<()> {
    for title in [
        format!("{}{}", "界".repeat(47), concat!("api", "_key")),
        format!("{}{}", "界".repeat(47), concat!("api", "\u{200b}", "_key")),
        format!("界{}", "a".repeat(32)),
        format!("界{}", "b".repeat(64)),
        "界".repeat(97),
    ] {
        for json in [false, true] {
            let mut args = vec!["memory", "list", "--workspace", "1"];
            if json {
                args.push("--json");
            }
            let mut out = Vec::new();
            project::run(
                |command| {
                    assert!(matches!(
                        command,
                        Command::ListWorkspaceMemories { workspace_id: 1 }
                    ));
                    Ok(Reply::WorkspaceMemories {
                        workspace_id: 1,
                        memories: vec![WorkspaceMemory {
                            id: 3,
                            title: title.clone(),
                            content: "never print this".repeat(4096),
                            pinned: false,
                            enabled: true,
                            updated_at: WireU64(0),
                        }],
                    })
                },
                options(&args),
                &mut out,
                &mut io::sink(),
            )?;
            let rendered = String::from_utf8(out)?;
            assert!(rendered.contains("[redacted]"));
            assert!(!rendered.contains("never") && !rendered.contains('界'));
        }
    }
    Ok(())
}

#[test]
fn memory_updates_never_write_back_masked_or_ambiguous_rows() {
    for (workspace_id, copies, body) in [
        (1, 1, "[redacted]"),
        (1, 2, "body"),
        (2, 1, "body"),
        (1, 1, &"界".repeat(2049)),
    ] {
        let mut out = Vec::new();
        let error = project::run(
            |command| {
                assert!(matches!(
                    command,
                    Command::ListWorkspaceMemories { workspace_id: 1 }
                ));
                Ok(Reply::WorkspaceMemories {
                    workspace_id,
                    memories: (0..copies)
                        .map(|_| WorkspaceMemory {
                            id: 1,
                            title: "title".into(),
                            content: body.into(),
                            pinned: false,
                            enabled: true,
                            updated_at: WireU64(0),
                        })
                        .collect(),
                })
            },
            options(&["memory", "pin", "1", "--workspace", "1", "--json"]),
            &mut out,
            &mut io::sink(),
        )
        .expect_err("must refuse the edit");
        assert!(out.is_empty());
        if body == "[redacted]" {
            assert!(error.to_string().contains("脱敏"));
        } else {
            assert!(error.is::<LocalIpcError>());
        }
    }
}

#[test]
fn memory_distinguishes_a_concurrent_deletion_from_an_insert_at_capacity() {
    for (args, code) in [
        (&["pin", "7"][..], MISSING),
        (&["add", "title", "--content", "private body"], 1),
    ] {
        let mut out = Vec::new();
        let args = [&["memory"][..], args, &["--workspace", "1", "--json"]].concat();
        let error = project::run(
            |command| match command {
                Command::ListWorkspaceMemories { workspace_id: 1 } => {
                    Ok(Reply::WorkspaceMemories {
                        workspace_id: 1,
                        memories: vec![WorkspaceMemory {
                            id: 7,
                            title: "title".into(),
                            content: "private body".into(),
                            pinned: false,
                            enabled: true,
                            updated_at: WireU64(0),
                        }],
                    })
                }
                Command::UpsertWorkspaceMemory { id, .. } => {
                    assert_eq!(*id, (code == MISSING).then_some(7));
                    Err(LocalIpcError::Backend(BackendError::Rejected {
                        reason: "项目记忆不存在或已达到条目上限".into(),
                    }))
                }
                _ => panic!("unexpected memory operation"),
            },
            options(&args),
            &mut out,
            &mut io::sink(),
        )
        .expect_err("owner rejected the save");
        let (actual, message) = diagnostic(error.as_ref(), project::message);
        assert_eq!(actual, code);
        assert!(out.is_empty() && !message.contains("private body"));
    }
}

#[test]
fn memory_add_rejects_unrelated_replies_and_hides_backend_details() {
    for rejected in [false, true] {
        let mut out = Vec::new();
        let error = project::run(
            |command| {
                assert!(matches!(
                    command,
                    Command::UpsertWorkspaceMemory {
                        workspace_id: 1,
                        id: None,
                        ..
                    }
                ));
                if rejected {
                    return Err(LocalIpcError::Backend(BackendError::Rejected {
                        reason: "private body".into(),
                    }));
                }
                Ok(Reply::WorkspaceMemorySaved {
                    workspace_id: 2,
                    memory: WorkspaceMemory {
                        id: 1,
                        title: "title".into(),
                        content: "private body".into(),
                        pinned: false,
                        enabled: true,
                        updated_at: WireU64(0),
                    },
                })
            },
            options(&[
                "memory",
                "add",
                "title",
                "--content",
                "private body",
                "--workspace",
                "1",
                "--json",
            ]),
            &mut out,
            &mut io::sink(),
        )
        .expect_err("failed or mismatched save");
        let (code, message) = diagnostic(error.as_ref(), project::message);
        assert_eq!(code, 1);
        assert!(out.is_empty() && !message.contains("private body"));
    }
}

#[test]
fn implicit_memory_uses_nearest_root_but_relative_selectors_are_exact() -> Result<()> {
    let here = env::current_dir()?.canonicalize()?;
    let parent = here.parent().ok_or("parent directory")?;
    let root = |workspace_id, path: &Path| Workspace {
        workspace_id,
        root_path: path.display().to_string(),
        name: "project".into(),
        alias: None,
        cli: None,
    };
    for (selector, expected) in [(None, 2), (Some("."), 2), (Some(".."), 1)] {
        let mut args = vec!["memory", "list", "--json"];
        if let Some(path) = selector {
            args.extend(["--workspace", path]);
        }
        let mut out = Vec::new();
        project::run(
            |command| match command {
                Command::Sessions { .. } => Ok(Reply::Sessions {
                    sessions: vec![],
                    settings: Default::default(),
                    next_before: None,
                    workspaces: Some(vec![root(2, &here), root(1, parent)]),
                }),
                Command::ListWorkspaceMemories { workspace_id } if *workspace_id == expected => {
                    Ok(Reply::WorkspaceMemories {
                        workspace_id: expected,
                        memories: vec![],
                    })
                }
                _ => panic!("wrong workspace"),
            },
            options(&args),
            &mut out,
            &mut io::sink(),
        )?;
        assert_eq!(
            serde_json::from_slice::<Value>(&out)?,
            json!({"workspace_id":expected,"memories":[]})
        );
    }
    Ok(())
}

#[test]
fn inventory_keeps_git_ids_exact_and_never_suggests_a_shortened_turn() -> Result<()> {
    let mut out = Vec::new();
    let tree = |turn: &str, n| WorkspaceWorktree {
        branch: format!("flint/task-{n:024x}"),
        base_commit: "a".repeat(64),
        session_id: Some("chat-1".into()),
        turn_id: Some(turn.into()),
        title: None,
        active: true,
        stats: Some(WorktreeStats {
            head: "b".repeat(64),
            dirty_files: 0,
            insertions: 0,
            deletions: 0,
            ahead: 0,
            behind: 0,
        }),
        merge_check: MergeCheck::Clean,
    };
    project::run(
        |_| {
            Ok(Reply::WorkspaceWorktrees {
                workspace_id: 1,
                target_branch: "main".into(),
                target_head: "c".repeat(64),
                worktrees: vec![tree("-edit", 1), tree(&"d".repeat(64), 2)],
                next_after: None,
            })
        },
        options(&["worktrees", "list", "--workspace", "1", "--json"]),
        &mut out,
        &mut io::sink(),
    )?;
    let data: Value = serde_json::from_slice(&out)?;
    assert_eq!(data["target_head"], "c".repeat(64));
    let rows = &data["worktrees"];
    assert_eq!(rows[0]["stats"]["head"], "b".repeat(64));
    assert_eq!(rows[0]["active"], true);
    let id = rows[0]["worktree_id"].as_str().ok_or("id")?;
    assert_eq!(id, "1:chat-1:-edit");
    assert!(project::parse(&["worktrees", "preflight", id]).is_some());
    assert!(rows[1]["worktree_id"].is_null());
    Ok(())
}

fn candidate(n: u32, status: PruneStatus) -> PruneCandidate {
    PruneCandidate {
        branch: format!("flint/task-{n:024x}"),
        session_id: Some("chat-1".into()),
        turn_id: Some("edit".into()),
        status,
    }
}

fn approval(root: &Path, request_id: String, session: &str, turn: &str, branch: &str) -> Reply {
    Reply::GitApproval {
        request_id,
        operation: "git_discard".into(),
        target: root.join(branch.replace('/', "-")).display().to_string(),
        arguments: vec![session.into(), turn.into(), branch.into(), "a".repeat(40)],
        impact: "remove checkout".into(),
        risk: "irreversible".into(),
        expires_at_ms: WireU64(u64::MAX),
        commits: vec![],
    }
}

const APPLY: &[&str] = &[
    "worktrees",
    "prune",
    "--apply",
    "--workspace",
    "1",
    "--json",
];

#[test]
fn stalled_cross_workspace_or_malformed_prune_pages_never_reach_approval() {
    for case in ["stalled", "workspace", "owner"] {
        let mut calls = 0;
        let mut out = Vec::new();
        let result = project::run(
            |request| {
                calls += 1;
                let Command::PruneStaleWorktrees {
                    workspace_id: 1,
                    dry_run: Some(true),
                    branch: None,
                    after,
                } = request
                else {
                    panic!("preview only")
                };
                let row = candidate(1, PruneStatus::Eligible);
                assert!(calls <= 2);
                if calls == 1 {
                    assert!(after.is_none());
                    Ok(Reply::WorktreePrunePreview {
                        workspace_id: 1,
                        dry_run: true,
                        next_after: Some(row.branch.clone()),
                        candidates: vec![row],
                    })
                } else {
                    assert_eq!(after.as_ref(), Some(&row.branch));
                    let mut invalid = candidate(2, PruneStatus::Eligible);
                    invalid.turn_id = None;
                    Ok(Reply::WorktreePrunePreview {
                        workspace_id: if case == "workspace" { 2 } else { 1 },
                        dry_run: true,
                        candidates: if case == "owner" {
                            vec![invalid]
                        } else {
                            vec![]
                        },
                        next_after: (case == "stalled").then_some(row.branch),
                    })
                }
            },
            options(APPLY),
            &mut out,
            &mut io::sink(),
        );
        assert!(result.is_err() && out.is_empty());
        assert_eq!(calls, 2);
    }
}

#[test]
fn prune_skips_protected_entries_and_denies_a_changed_approval_once() -> Result<()> {
    let eligible = candidate(2, PruneStatus::Eligible);
    let branch = &eligible.branch;
    let root = env::current_dir()?;
    let mut calls = 0;
    let mut out = Vec::new();
    let mut err = Vec::new();
    let result = project::run(
        |command| {
            calls += 1;
            match (calls, command) {
                (
                    1,
                    Command::PruneStaleWorktrees {
                        dry_run: Some(true),
                        after: None,
                        ..
                    },
                ) => Ok(Reply::WorktreePrunePreview {
                    workspace_id: 1,
                    dry_run: true,
                    candidates: vec![candidate(1, PruneStatus::Locked)],
                    next_after: Some(candidate(1, PruneStatus::Locked).branch),
                }),
                (
                    2,
                    Command::PruneStaleWorktrees {
                        dry_run: Some(true),
                        after: Some(_),
                        ..
                    },
                ) => Ok(Reply::WorktreePrunePreview {
                    workspace_id: 1,
                    dry_run: true,
                    candidates: vec![
                        candidate(2, PruneStatus::Eligible),
                        candidate(3, PruneStatus::Eligible),
                    ],
                    next_after: None,
                }),
                (
                    3,
                    Command::PruneStaleWorktrees {
                        workspace_id: 1,
                        dry_run: Some(false),
                        branch: Some(b),
                        after: None,
                    },
                ) if b == branch => Ok(approval(
                    &root,
                    "ticket".into(),
                    "chat-1",
                    "different-turn",
                    b,
                )),
                (
                    4,
                    Command::ResolveGit {
                        request_id,
                        approved: false,
                    },
                ) if request_id == "ticket" => Ok(Reply::Accepted {}),
                _ => panic!("unexpected approval or retry"),
            }
        },
        options(APPLY),
        &mut out,
        &mut err,
    );
    assert_eq!(calls, 4);
    assert!(result.is_err() && out.is_empty());
    assert!(String::from_utf8(err)?.contains("已停止"));
    Ok(())
}

#[test]
fn partial_prune_reports_confirmed_count_and_stops_on_rejection_or_disconnect() -> Result<()> {
    let root = env::current_dir()?;
    let dirty = "工作树含未提交、未跟踪或忽略文件，不能回收";
    for (code, expected) in [(1, dirty), (3, "勿重复提交")] {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let mut calls = 0;
        let status = crate::dispatch(APPLY, &mut out, &mut err, |action, out, err| {
            let Action::Project(options) = action else {
                panic!("project")
            };
            project::run(
                |command| {
                    calls += 1;
                    let eligible = |n| candidate(n, PruneStatus::Eligible);
                    match command {
                        Command::PruneStaleWorktrees {
                            dry_run: Some(true),
                            ..
                        } if calls == 1 => {
                            let mut retained = eligible(3);
                            retained.session_id = None;
                            retained.turn_id = None;
                            Ok(Reply::WorktreePrunePreview {
                                workspace_id: 1,
                                dry_run: true,
                                candidates: vec![
                                    candidate(1, PruneStatus::Active),
                                    candidate(2, PruneStatus::Dirty),
                                    retained,
                                    eligible(4),
                                    eligible(5),
                                ],
                                next_after: None,
                            })
                        }
                        Command::PruneStaleWorktrees {
                            dry_run: Some(false),
                            branch: Some(b),
                            after: None,
                            ..
                        } if matches!(calls, 2 | 4) => {
                            let (session, turn) = if calls == 2 {
                                assert_eq!(b, &eligible(3).branch);
                                ("workspace-1", b.as_str())
                            } else {
                                assert_eq!(b, &eligible(4).branch);
                                ("chat-1", "edit")
                            };
                            Ok(approval(&root, format!("ticket-{calls}"), session, turn, b))
                        }
                        Command::ResolveGit {
                            request_id,
                            approved: true,
                        } if matches!(calls, 3 | 5) => {
                            assert_eq!(request_id, &format!("ticket-{}", calls - 1));
                            if calls == 3 {
                                Ok(Reply::GitResult {
                                    operation: "git_discard".into(),
                                    head: "a".repeat(40),
                                    compare_url: None,
                                })
                            } else if code == 1 {
                                Err(LocalIpcError::Backend(BackendError::Rejected {
                                    reason: dirty.into(),
                                }))
                            } else {
                                Err(LocalIpcError::Closed)
                            }
                        }
                        _ => panic!("protected checkout, retry or extra approval"),
                    }
                },
                options,
                out,
                err,
            )?;
            Ok(ExitCode::SUCCESS)
        });
        assert_eq!(status, ExitCode::from(code));
        assert_eq!(calls, 5);
        assert!(out.is_empty());
        let err = String::from_utf8(err)?;
        assert!(err.contains("已确认回收 1 棵") && err.contains(expected));
        assert!(!err.contains("导出"));
    }
    Ok(())
}
