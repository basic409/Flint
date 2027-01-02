//! Drive a real isolated edit through the desktop before inspecting its merge.
use super::fixture::{Harness, TURN, Test};
use flint_protocol::{
    DesktopCommand as Command, DesktopReply as Reply, MergeCheck, MergeFile, Payload, TaskState,
};
use serde_json::json;
use std::{fs, path::Path, process::Command as Git};

fn git(root: &Path, args: &[&str]) -> Test<String> {
    let output = Git::new("git")
        .current_dir(root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "user.name=Flint Eval",
            "-c",
            "user.email=eval@local.invalid",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err(format!("git {args:?} exited with {}", output.status).into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().into())
}

pub fn preflight(h: &mut Harness, conflict: bool) -> Test {
    let repo = &h.root;
    git(repo, &["init", "-q", "-b", "trunk"])?;
    git(repo, &["config", "core.autocrlf", "false"])?;
    let source = repo.join("source.txt");
    fs::write(&source, "base\n")?;
    git(repo, &["add", "-f", "--", "source.txt"])?;
    git(repo, &["commit", "-qm", "base"])?;
    let base = git(repo, &["rev-parse", "HEAD"])?;
    fs::write(&source, "local edit\n")?;

    h.send("Replace base with task in source.txt")?;
    h.request()?.calls(&[(
        "apply_patch",
        json!({"path":"source.txt","patch":"@@ -1 +1 @@\n-base\n+task\n"}),
    )])?;
    h.request()?.answer()?;
    h.finish(TaskState::Completed)?;
    assert_eq!(h.tools(), [true]);
    let (tree, branch) = h
        .events
        .iter()
        .rev()
        .find_map(|event| match event {
            Payload::WorktreeUpdated {
                path,
                branch,
                dirty,
            } => {
                assert!(*dirty);
                Some((Path::new(path), branch))
            }
            _ => None,
        })
        .ok_or("missing task checkout")?;
    let repo = &h.root;
    assert_eq!(fs::read(&source)?, b"local edit\n");
    assert_eq!(fs::read(tree.join("source.txt"))?, b"task\n");
    assert_ne!(branch, "trunk");
    assert_eq!(git(tree, &["branch", "--show-current"])?, *branch);
    assert_eq!(git(repo, &["branch", "--show-current"])?, "trunk");

    // Advance the committed target. Make its index and working copy suggest
    // the opposite verdict if either leaks into the projection.
    let changed = if conflict { "source.txt" } else { "other.txt" };
    fs::write(repo.join(changed), "upstream\n")?;
    git(repo, &["add", "-f", "--", changed])?;
    git(repo, &["commit", "-qm", "advance"])?;
    let head = git(repo, &["rev-parse", "HEAD"])?;
    let (staged, local, expected) = if conflict {
        ("task\n", "base\n", MergeCheck::Conflicts)
    } else {
        ("staged\n", "local\n", MergeCheck::Clean)
    };
    fs::write(&source, staged)?;
    git(repo, &["add", "--", "source.txt"])?;
    fs::write(&source, local)?;
    let admin = git(tree, &["rev-parse", "--absolute-git-dir"])?;
    let state = || -> Test<_> {
        Ok((
            fs::read(repo.join(".git/HEAD"))?,
            fs::read(Path::new(&admin).join("HEAD"))?,
            fs::read(repo.join(".git/index"))?,
            fs::read(Path::new(&admin).join("index"))?,
            git(repo, &["show-ref"])?,
            git(repo, &["count-objects", "-v"])?,
            fs::read(&source)?,
            fs::read(tree.join("source.txt"))?,
        ))
    };
    let before = state()?;
    let Reply::WorkspaceWorktrees {
        worktrees,
        target_branch,
        target_head,
        next_after,
        ..
    } = h.client.command(&Command::ListWorkspaceWorktrees {
        workspace_id: h.workspace,
        after: None,
    })?
    else {
        return Err("missing worktree inventory".into());
    };
    assert_eq!(target_branch, "trunk");
    assert_eq!(target_head, head);
    assert!(next_after.is_none());
    let [item] = worktrees.as_slice() else {
        return Err("expected a single task checkout".into());
    };
    assert_eq!(item.branch, *branch);
    assert_eq!(item.base_commit, base);
    assert_eq!(item.session_id.as_deref(), Some(h.session.as_str()));
    assert_eq!(item.turn_id.as_deref(), Some(TURN));
    assert_eq!(item.merge_check, expected);
    let listed = item.stats.as_ref().ok_or("missing checkout stats")?;
    assert_eq!(state()?, before, "inventory mutated the repository");

    let Reply::WorktreeMergePreflight {
        workspace_id,
        session_id,
        turn_id,
        branch: checked,
        target_branch,
        target_head,
        merge_base,
        stats,
        merge_check,
        conflicts,
        files,
    } = h.client.command(&Command::PreflightMergeWorktree {
        workspace_id: h.workspace,
        session_id: h.session.clone(),
        turn_id: TURN.into(),
        target_branch: Some("trunk".into()),
    })?
    else {
        return Err("missing merge preflight".into());
    };
    assert_eq!(workspace_id, h.workspace);
    assert_eq!(session_id, h.session);
    assert_eq!(turn_id, TURN);
    assert_eq!(checked, *branch);
    assert_eq!(target_branch, "trunk");
    assert_eq!(target_head, head);
    assert_eq!(merge_base, base);
    assert_eq!(stats.head, base);
    assert_eq!((stats.ahead, stats.behind, stats.dirty_files), (0, 1, 1));
    assert_eq!((stats.insertions, stats.deletions), (1, 1));
    assert_eq!(serde_json::to_value(listed)?, serde_json::to_value(&stats)?);
    assert_eq!(merge_check, expected);
    if conflict {
        assert_eq!(conflicts, ["source.txt"]);
    } else {
        assert!(conflicts.is_empty());
    }
    assert_eq!(
        files,
        [MergeFile {
            path: "source.txt".into(),
            insertions: Some(1),
            deletions: Some(1),
        }]
    );
    assert_eq!(state()?, before, "preflight mutated the repository");
    Ok(())
}
