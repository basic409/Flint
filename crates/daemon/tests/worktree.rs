use flint_core::{NativeToolCancellationToken, StopHookRunIdentity};
use flint_daemon::{Worktree, run_headless};
use std::{error::Error, fs, path::Path};

#[path = "fixtures/git.rs"]
mod fixture_git;
use fixture_git::git;

#[path = "worktree/restart.rs"]
mod restart;

type Test = Result<(), Box<dyn Error>>;

fn fixture(repo: &Path) -> Test {
    fs::create_dir(repo)?;
    git(repo, &["init", "--quiet", "-b", "main"])?;
    fs::write(repo.join("AGENTS.md"), "old rules")?;
    fs::write(repo.join("source.txt"), "base")?;
    git(repo, &["add", "--", "AGENTS.md", "source.txt"])?;
    git(repo, &["commit", "--no-gpg-sign", "-qm", "base"])?;
    fs::write(repo.join("AGENTS.md"), "当前规则")?;
    fs::write(repo.join(".gitignore"), "generated/")?;
    fs::write(repo.join("source.txt"), "未提交内容")?;
    Ok(())
}

fn id() -> StopHookRunIdentity {
    StopHookRunIdentity {
        session_id: "session".into(),
        task_id: "build".into(),
        turn_id: "turn".into(),
        run_id: "run".into(),
    }
}

#[test]
fn local_worktree_preserves_main_and_refuses_reuse_or_branch_drift() -> Test {
    let dir = tempfile::tempdir()?;
    let repo = dir.path().join("主 仓库");
    let pool = dir.path().join("任务");
    let store = dir.path().join("私有");
    fixture(&repo)?;
    fs::create_dir(&pool)?;
    let status = git(&repo, &["status", "--porcelain"])?;
    let stop = NativeToolCancellationToken::default();
    let tree = run_headless(&store, |owner| {
        assert!(owner.create_worktree(&pool, &repo, &id(), &stop).is_err());
        assert!(owner.create_worktree(&repo, &repo, &id(), &stop).is_err());
        let tree = owner.create_worktree(&repo, &pool, &id(), &stop)?;
        assert!(owner.create_worktree(&repo, &pool, &id(), &stop).is_err());
        Ok(tree)
    })?;
    assert_eq!(
        git(tree.root(), &["branch", "--show-current"])?,
        tree.branch()
    );
    assert_eq!(
        fs::read_to_string(tree.root().join("AGENTS.md"))?,
        "当前规则"
    );
    assert_eq!(
        fs::read_to_string(tree.root().join(".gitignore"))?,
        "generated/"
    );
    assert_eq!(fs::read_to_string(tree.root().join("source.txt"))?, "base");
    assert_eq!(fs::read_to_string(repo.join("source.txt"))?, "未提交内容");
    assert_eq!(git(&repo, &["status", "--porcelain"])?, status);
    git(tree.root(), &["switch", "-qc", "other"])?;
    assert!(Worktree::inspect(&repo, tree.root(), tree.branch(), tree.base(), &stop).is_err());
    assert_eq!(git(tree.root(), &["branch", "--show-current"])?, "other");
    Ok(())
}
