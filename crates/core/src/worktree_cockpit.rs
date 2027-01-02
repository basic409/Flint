//! Strict decoding for local Git plumbing. Never turn a partial response,
//! missing object, invalid pathname or command failure into a clean result.
use flint_protocol::{MergeCheck, MergeFile};
use std::{collections::BTreeSet, path::Path};

/// Git for Windows can traverse directory junctions even though they are
/// not ordinary symlinks. Inspect each entry before letting Git recurse.
pub fn plain_checkout(root: &Path, cancelled: impl Fn() -> bool) -> bool {
    let mut walker = walkdir::WalkDir::new(root)
        .follow_root_links(false)
        .into_iter();
    walker.all(|item| {
        let Ok(entry) = item else { return false };
        let kind = entry.file_type();
        if cancelled() || !(kind.is_dir() || kind.is_file()) {
            return false;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            if !entry
                .metadata()
                .is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
            {
                return false;
            }
        }
        !entry.file_name().eq_ignore_ascii_case(".git") || (entry.depth() == 1 && kind.is_file())
    })
}

fn records(output: &str) -> Option<impl Iterator<Item = &str>> {
    (output.is_empty() || output.ends_with('\0')).then(|| output.split_terminator('\0'))
}

// These are display paths only. No decoded name is ever passed back to Git.
fn relative(path: &str) -> bool {
    !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !part.eq_ignore_ascii_case(".git"))
}

/// rev-list --left-right --count target...source
pub fn divergence(output: &str) -> Option<(u32, u32)> {
    let (behind, ahead) = output.split_once('\t')?;
    Some((ahead.parse().ok()?, behind.parse().ok()?))
}

/// Porcelain v1, -z, --no-renames. Count a staged and unstaged change
/// to the same path once. An unresolved index cannot be projected.
pub fn dirty_files(status: &str) -> Option<u32> {
    let mut names = BTreeSet::new();
    for row in records(status)? {
        let name = row.get(3..)?;
        if !matches!(
            row.get(..3)?,
            "?? "
                | " M "
                | " A "
                | " D "
                | " T "
                | "A  "
                | "AM "
                | "AD "
                | "AT "
                | "M  "
                | "MM "
                | "MD "
                | "MT "
                | "D  "
                | "T  "
                | "TM "
                | "TD "
                | "TT "
        ) || !relative(name)
        {
            return None;
        }
        names.insert(name);
    }
    names.len().try_into().ok()
}

pub struct Changes {
    pub files: Vec<MergeFile>,
    pub insertions: u32,
    pub deletions: u32,
}

/// diff --numstat -z --no-renames. Binary changes have no line counts.
pub fn changes(output: &str) -> Option<Changes> {
    let mut result = Changes {
        files: Vec::new(),
        insertions: 0,
        deletions: 0,
    };
    for row in records(output)? {
        let mut fields = row.splitn(3, '\t');
        let (added, removed, path) = (fields.next()?, fields.next()?, fields.next()?);
        if !relative(path) {
            return None;
        }
        let (insertions, deletions) = match (added, removed) {
            ("-", "-") => (None, None),
            (a, d) => {
                let a = a.parse().ok()?;
                let d = d.parse().ok()?;
                result.insertions = result.insertions.checked_add(a)?;
                result.deletions = result.deletions.checked_add(d)?;
                (Some(a), Some(d))
            }
        };
        result.files.push(MergeFile {
            path: path.into(),
            insertions,
            deletions,
        });
    }
    Some(result)
}

/// merge-tree --write-tree --name-only --no-messages -z. Only this
/// command treats exit 1 as data, and only with a well-formed result.
pub fn merge_result(code: i32, output: &str) -> Option<(MergeCheck, Vec<String>)> {
    let mut rows = records(output)?;
    let oid = rows.next()?;
    if !matches!(oid.len(), 40 | 64) || !oid.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut paths = BTreeSet::new();
    for path in rows {
        if !relative(path) {
            return None;
        }
        paths.insert(path.to_owned());
    }
    match (code, paths.is_empty()) {
        (0, true) => Some((MergeCheck::Clean, Vec::new())),
        (1, false) => Some((MergeCheck::Conflicts, paths.into_iter().collect())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_top_level_git_file_is_allowed() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let nested = root.join("src");
        std::fs::create_dir(&nested)?;
        std::fs::write(root.join(".git"), "gitdir: admin")?;
        assert!(plain_checkout(root, || false));
        assert!(!plain_checkout(root, || true));
        let marker = nested.join(".GiT");
        std::fs::write(&marker, "gitdir: other")?;
        assert!(!plain_checkout(root, || false));
        std::fs::remove_file(marker)?;
        std::fs::remove_file(root.join(".git"))?;
        std::fs::create_dir(root.join(".git"))?;
        assert!(!plain_checkout(root, || false));
        Ok(())
    }

    #[test]
    fn paths_binary_and_checked_totals() {
        assert_eq!(divergence("2\t7"), Some((7, 2)));
        assert_eq!(dirty_files("MM 目录/source file\0?? -x\0"), Some(2));
        assert_eq!(dirty_files("UU unresolved\0"), None);
        let diff = changes("2\t1\t目录/source file\0-\t-\t-x\0").expect("numstat");
        assert_eq!((diff.insertions, diff.deletions), (2, 1));
        assert_eq!(diff.files[1].insertions, None);
        assert!(changes("4294967295\t0\ta\x001\t0\tb\0").is_none());
        for path in [
            "../x",
            ".git/HEAD",
            "a//b",
            "/abs",
            "a/./b",
            "file:ads",
            "a\\b",
        ] {
            assert!(changes(&format!("1\t0\t{path}\0")).is_none());
        }
    }

    #[test]
    fn exit_and_payload_must_agree() {
        let clean = format!("{}\0", "b".repeat(64));
        let conflict = format!("{clean}a b\0目录/x\0");
        assert_eq!(merge_result(0, &clean), Some((MergeCheck::Clean, vec![])));
        assert_eq!(
            merge_result(1, &conflict),
            Some((MergeCheck::Conflicts, vec!["a b".into(), "目录/x".into()]))
        );
        assert!(merge_result(1, &clean).is_none());
        assert!(merge_result(0, &conflict).is_none());
        assert!(merge_result(128, &conflict).is_none());
        assert!(merge_result(1, &format!("{clean}partial")).is_none());
    }
}
