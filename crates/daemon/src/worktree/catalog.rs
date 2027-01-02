//! All queries are local. No network discovery or lazy object downloads.
use super::{
    ExecutionError::Workspace, NativeToolCancellationToken, Path, Result, Worktree, check_config,
    run_git,
};
use flint_protocol::{DesktopReply, GitBranch, GitCommit, GitRemote};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

pub(crate) struct LocalGit {
    pub(crate) deadline: Instant,
    stop: NativeToolCancellationToken,
}

impl LocalGit {
    pub(crate) fn new(root: &Path) -> Result<Self> {
        let runner = Self {
            deadline: Instant::now() + Duration::from_secs(4),
            stop: NativeToolCancellationToken::default(),
        };
        check_config(root, &runner.stop)?;
        if std::fs::canonicalize(runner.read(root, &["rev-parse", "--show-toplevel"])?)? != root {
            return Err(Workspace);
        }
        Ok(runner)
    }

    fn remaining(&self) -> Result<Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|time| !time.is_zero())
            .ok_or(Workspace)
    }

    pub(crate) fn read(&self, root: &Path, args: &[&str]) -> Result<String> {
        let timeout = self.remaining()?.min(Duration::from_secs(1));
        run_git(root, args, &self.stop, timeout)
    }

    // Killing a write at the metadata probe limit can leave an updated
    // index or ref. Share the original plan deadline across all writes.
    pub(crate) fn write(
        &self,
        root: &Path,
        args: &[&str],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        super::git_process(root, args, self.remaining()?, cancelled, None)?;
        Ok(())
    }

    pub(crate) fn head(&self, root: &Path) -> Result<String> {
        let oid = self.read(root, &["rev-parse", "--verify", "HEAD^{commit}"])?;
        if !valid_hash(&oid) {
            return Err(Workspace);
        }
        Ok(oid)
    }

    pub(crate) fn clean(&self, root: &Path) -> Result<bool> {
        Ok(self
            .read(
                root,
                &[
                    "--no-optional-locks",
                    "status",
                    "--porcelain=v1",
                    "-z",
                    "--untracked-files=all",
                    "--ignore-submodules=none",
                ],
            )?
            .is_empty())
    }
}

pub(crate) fn valid_hash(hash: &str) -> bool {
    matches!(hash.len(), 40 | 64) && hash.bytes().all(|c| c.is_ascii_hexdigit())
}

fn counts(track: &str) -> Result<(Option<u32>, Option<u32>)> {
    if track == "gone" {
        return Ok((None, None));
    }
    let mut ahead = 0;
    let mut behind = 0;
    for part in track.split(", ").filter(|s| !s.is_empty()) {
        let (kind, n) = part.split_once(' ').ok_or(Workspace)?;
        let value = n.parse::<u32>().map_err(|_| Workspace)?;
        match kind {
            "ahead" => ahead = value,
            "behind" => behind = value,
            _ => return Err(Workspace),
        }
    }
    Ok((Some(ahead), Some(behind)))
}

pub(crate) fn branches(root: &Path) -> Result<DesktopReply> {
    let git = LocalGit::new(root)?;
    let output=git.read(root,&["for-each-ref","--sort=refname",
        "--format=%(refname)%00%(HEAD)%00%(upstream:short)%00%(upstream:track,nobracket)%00%(symref)",
        "refs/heads/","refs/remotes/"])?;
    let mut branches = Vec::new();
    for line in output.lines() {
        let mut fields = line.split('\0');
        let full = fields.next().ok_or(Workspace)?;
        let current = fields.next().ok_or(Workspace)? == "*";
        let upstream = fields.next().ok_or(Workspace)?;
        let track = fields.next().ok_or(Workspace)?;
        if !fields.next().ok_or(Workspace)?.is_empty() {
            continue;
        }
        let remote = full.starts_with("refs/remotes/");
        let name = full
            .strip_prefix(if remote {
                "refs/remotes/"
            } else {
                "refs/heads/"
            })
            .ok_or(Workspace)?;
        let (ahead, behind) = if upstream.is_empty() {
            (None, None)
        } else {
            counts(track)?
        };
        branches.push(GitBranch {
            name: name.to_owned(),
            remote,
            current,
            upstream: (!upstream.is_empty()).then(|| upstream.to_owned()),
            ahead,
            behind,
        });
    }
    Ok(DesktopReply::GitBranches { branches })
}

const REDACTED: &str = "[redacted]";

pub(crate) fn component(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
        && ![
            concat!("gh", "p_"),
            concat!("github_", "pat_"),
            concat!("gl", "pat-"),
            concat!("s", "k-"),
        ]
        .iter()
        .any(|prefix| name.to_ascii_lowercase().starts_with(prefix))
}

// Never pass through unknown URL forms, local paths, query strings or userinfo.
// Only display a simple network host and repository path.
pub(crate) fn display_url(raw: &str) -> Option<String> {
    let raw = raw.split(['?', '#']).next()?;
    let (scheme, host, path) = if let Some((scheme, rest)) = raw.split_once("://") {
        if !matches!(scheme, "https" | "http" | "ssh" | "git") {
            return None;
        }
        let (host, path) = rest.split_once('/')?;
        (scheme, host.rsplit('@').next()?, path)
    } else {
        let (host, path) = raw.split_once(':')?;
        let host = host.rsplit('@').next()?;
        if host.len() <= 1 {
            return None;
        }
        ("ssh", host, path)
    };
    let domain = if let Some((domain, port)) = host.split_once(':') {
        port.parse::<u16>().ok()?;
        domain
    } else {
        host
    };
    let path = path.trim_end_matches('/');
    if !component(domain) || !path.split('/').all(component) {
        return None;
    }
    Some(format!("{scheme}://{host}/{path}"))
}

pub(crate) fn remotes(root: &Path) -> Result<DesktopReply> {
    let git = LocalGit::new(root)?;
    let config = git.read(
        root,
        &["config", "--local", "--no-includes", "--null", "--list"],
    )?;
    let mut remotes = BTreeMap::new();
    for item in config.split('\0') {
        let Some((key, raw)) = item.split_once('\n') else {
            continue;
        };
        let Some((name, field)) = key
            .strip_prefix("remote.")
            .and_then(|key| key.rsplit_once('.'))
        else {
            continue;
        };
        if !matches!(field, "url" | "pushurl") {
            continue;
        }
        if !component(name) {
            return Err(Workspace);
        }
        let entry = remotes.entry(name).or_insert_with(|| GitRemote {
            name: name.into(),
            url: String::new(),
            push_url: None,
        });
        let url = display_url(raw).unwrap_or_else(|| REDACTED.into());
        match field {
            "url" if entry.url.is_empty() => entry.url = url,
            "pushurl" if entry.push_url.is_none() => entry.push_url = Some(url),
            _ => return Err(Workspace),
        }
    }
    Ok(DesktopReply::GitRemotes {
        remotes: remotes.into_values().collect(),
    })
}

pub(crate) const EXCLUDE: [&str; 3] = [
    ":(top,exclude,icase)AGENTS.md",
    ":(top,exclude,icase).gitignore",
    ":(top,exclude,icase).flint/rules.md",
];

pub(crate) fn commits(
    git: &LocalGit,
    root: &Path,
    base: &str,
    head: &str,
) -> Result<Vec<GitCommit>> {
    if (!base.is_empty() && !valid_hash(base)) || !valid_hash(head) {
        return Err(Workspace);
    }
    let range = if base.is_empty() {
        head.to_owned()
    } else {
        format!("{base}..{head}")
    };
    let log = git.read(
        root,
        &[
            "log",
            "--no-show-signature",
            "--no-decorate",
            "--format=%H%x00%s",
            &range,
            "--",
        ],
    )?;
    log.lines()
        .map(|line| {
            let (hash, subject) = line.split_once('\0').ok_or(Workspace)?;
            if !valid_hash(hash) || subject.chars().any(char::is_control) {
                return Err(Workspace);
            }
            Ok(GitCommit {
                hash: hash.to_owned(),
                subject: crate::desktop::redact_git_subject(subject),
            })
        })
        .collect()
}

pub(crate) fn summary(
    tree: &Worktree,
    session_id: String,
    turn_id: String,
) -> Result<DesktopReply> {
    let git = LocalGit::new(tree.repository())?;
    let root = tree.root();
    let head = git.head(root)?;
    if head != tree.tip() {
        return Err(Workspace);
    }
    let commits = commits(&git, root, tree.base(), &head)?;
    let numstat = git.read(
        root,
        &[
            "diff",
            "--numstat",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            tree.base(),
            "--",
            ".",
            EXCLUDE[0],
            EXCLUDE[1],
            EXCLUDE[2],
        ],
    )?;
    let mut insertions = 0u32;
    let mut deletions = 0u32;
    let mut files_changed = 0u32;
    for line in numstat.lines() {
        let mut columns = line.splitn(3, '\t');
        for sum in [&mut insertions, &mut deletions] {
            let count = columns.next().ok_or(Workspace)?;
            if count != "-" {
                *sum = sum
                    .checked_add(count.parse().map_err(|_| Workspace)?)
                    .ok_or(Workspace)?;
            }
        }
        files_changed += 1;
    }
    let status = git.read(
        root,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--",
            ".",
            EXCLUDE[0],
            EXCLUDE[1],
            EXCLUDE[2],
        ],
    )?;
    let untracked = status
        .split('\0')
        .filter(|line| line.starts_with("?? "))
        .count() as u32;
    let dirty = !status.is_empty();
    let can_fast_forward = !dirty
        && !commits.is_empty()
        && git.head(tree.repository())? == tree.base()
        && git.clean(tree.repository())?
        && git
            .read(tree.repository(), &["symbolic-ref", "--quiet", "HEAD"])
            .is_ok();
    Ok(DesktopReply::WorktreeSummary {
        session_id,
        turn_id,
        branch: tree.branch().into(),
        base_commit: tree.base().into(),
        head,
        commits,
        files_changed: files_changed + untracked,
        insertions,
        deletions,
        untracked,
        dirty,
        can_fast_forward,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_or_expired_writes_leave_the_repository_untouched() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let mut git = LocalGit {
            deadline: Instant::now() + Duration::from_secs(4),
            stop: NativeToolCancellationToken::default(),
        };
        let init = ["init", "--quiet", "--template="];
        assert!(git.write(root, &init, &|| true).is_err());
        assert!(!root.join(".git").exists());
        git.write(root, &init, &|| false)?;
        assert!(root.join(".git").is_dir());

        git.deadline = Instant::now();
        let config = root.join(".git/config");
        let before = std::fs::read(&config)?;
        let edit = ["config", "--local", "test.changed", "true"];
        assert!(git.write(root, &edit, &|| false).is_err());
        assert_eq!(std::fs::read(config)?, before);
        Ok(())
    }

    #[test]
    fn displays_only_the_safe_repository_location() {
        for raw in [
            concat!(
                "https://",
                "fix",
                "ture",
                ":",
                "sam",
                "ple",
                "@",
                "example.invalid/a/b?omit=yes#ignore"
            ),
            concat!(
                "https://",
                "fix",
                "ture",
                ":",
                "sam",
                "ple",
                "@",
                "example.invalid/a/b"
            ),
        ] {
            assert_eq!(
                display_url(raw).as_deref(),
                Some("https://example.invalid/a/b")
            );
        }
        assert_eq!(
            display_url("git@example.invalid:a/b").as_deref(),
            Some("ssh://example.invalid/a/b")
        );
        for raw in [
            r"C:\local\repo",
            "file:///tmp/fixture",
            "https://a/x@y/z",
            "ext::anything",
            "https://a/../b",
        ] {
            assert!(display_url(raw).is_none());
        }
    }
}
