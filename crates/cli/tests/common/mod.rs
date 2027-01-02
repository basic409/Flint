//! Local Git fixtures shared by the command-line and desktop IPC tests.
use std::{
    path::{Path, PathBuf},
    process::Command,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub fn git(repo: &Path, args: &[&str]) -> Result<String> {
    let root = repo.parent().ok_or("fixture directory")?;
    let output = Command::new("git")
        .current_dir(repo)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join("empty"))
        .arg("-c")
        .arg(format!("core.hooksPath={}", root.join("hooks").display()))
        .args([
            "-c",
            "user.name=Flint Dev",
            "-c",
            concat!("user.email=flint-dev", "@", "local.invalid"),
        ])
        .args(args)
        .output()?;
    assert!(output.status.success(), "local fixture: {args:?}");
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

pub fn init_repo(root: &Path) -> Result<PathBuf> {
    let repo = root.join("repo");
    std::fs::create_dir(&repo)?;
    git(&repo, &["init", "--quiet", "--initial-branch=main"])?;
    git(
        &repo,
        &[
            "commit",
            "--quiet",
            "--allow-empty",
            "--no-gpg-sign",
            "-m",
            "initial",
        ],
    )?;
    Ok(repo)
}
