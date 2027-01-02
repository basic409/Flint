//! Adversarial IPC frames that a healthy desktop owner would never send.
use super::*;
use flint_protocol::{PruneCandidate, PruneStatus, WorkspaceMemory};

fn options<'a>(args: &[&'a str]) -> project::Options<'a> {
    project::parse(args).expect("project command")
}

#[test]
fn redacts_a_complete_memory_title_before_clipping_in_either_format() -> Result<()> {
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
                        title: format!("{}{}", "界".repeat(47), concat!("api", "\u{200b}", "_key")),
                        content: "never print this".into(),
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

const APPLY: &[&str] = &[
    "worktrees",
    "prune",
    "--apply",
    "--workspace",
    "1",
    "--json",
];

#[test]
fn stalled_or_cross_workspace_prune_pages_never_reach_approval() {
    for second_id in [1, 2] {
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
                    Ok(Reply::WorktreePrunePreview {
                        workspace_id: second_id,
                        dry_run: true,
                        candidates: vec![],
                        next_after: (second_id == 1).then_some(row.branch),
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
    let path = env::current_dir()?.join(branch.replace('/', "-"));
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
                ) if b == branch => Ok(Reply::GitApproval {
                    request_id: "ticket".into(),
                    operation: "git_discard".into(),
                    target: path.display().to_string(),
                    arguments: vec![
                        "chat-1".into(),
                        "different-turn".into(),
                        b.clone(),
                        "a".repeat(40),
                    ],
                    impact: "remove checkout".into(),
                    risk: "irreversible".into(),
                    expires_at_ms: WireU64(u64::MAX),
                    commits: vec![],
                }),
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
