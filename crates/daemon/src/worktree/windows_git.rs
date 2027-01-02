//! Git for Windows' cmd\git.exe launches a second process for every query.
//! Avoid that startup cost on the short, local metadata probes only.
use std::{
    env,
    ffi::OsStr,
    path::{Component, Path, PathBuf, Prefix},
    process::Command,
    sync::OnceLock,
};

pub(super) fn command(args: &[&str], local: bool) -> Command {
    static NATIVE: OnceLock<Option<PathBuf>> = OnceLock::new();
    if local
        && matches!(
            args,
            ["config", .., "--list"]
                | ["rev-parse" | "for-each-ref", ..]
                | ["symbolic-ref", "HEAD"]
                | ["--no-optional-locks", "status", ..]
        )
        && let Some(program) = NATIVE.get_or_init(|| {
            let install = PathBuf::from(env::var_os("ProgramFiles")?).join("Git");
            native_git(&install, &env::var_os("PATH")?)
        })
    {
        return Command::new(program);
    }
    Command::new("git")
}

fn local_drive(path: &Path) -> bool {
    path.is_absolute()
        && matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
}

fn regular_file(path: &Path) -> bool {
    path.is_file() && dunce::canonicalize(path).is_ok_and(|actual| actual == path)
}

fn native_git(install: &Path, path: &OsStr) -> Option<PathBuf> {
    // Never derive an executable from the project or an arbitrary PATH sibling.
    // Respect custom launchers and fall back for ambiguous or redirected installs.
    if !local_drive(install) {
        return None;
    }
    let launcher = install.join(r"cmd\git.exe");
    for dir in env::split_paths(path) {
        if !local_drive(&dir) {
            return None;
        }
        let candidate = dir.join("git.exe");
        if !candidate.try_exists().ok()? {
            continue;
        }
        if !candidate.as_os_str().eq_ignore_ascii_case(&launcher) || !regular_file(&launcher) {
            return None;
        }
        let mut programs = ["ucrt64", "mingw64", "clangarm64"]
            .map(|arch| install.join(arch).join(r"bin\git.exe"))
            .into_iter()
            .filter(|file| regular_file(file));
        let program = programs.next()?;
        return programs.next().is_none().then_some(program);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io};

    #[test]
    fn only_the_first_launcher_and_a_single_native_image_qualify() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = dunce::canonicalize(temp.path())?;
        let install = root.join(r"Program Files\Git");
        let launcher = install.join("cmd");
        let other = root.join("custom");
        let native = install.join(r"ucrt64\bin");
        let legacy = install.join(r"mingw64\bin");
        for dir in [&launcher, &other, &native, &legacy] {
            fs::create_dir_all(dir)?;
        }
        for dir in [&launcher, &other] {
            fs::write(dir.join("git.exe"), [])?;
        }
        let path = env::join_paths([&launcher, &other]).expect("fixture PATH");
        assert_eq!(native_git(&install, &path), None);
        let image = native.join("git.exe");
        fs::write(&image, [])?;
        assert_eq!(native_git(&install, &path), Some(image));

        for first in [&other, Path::new("."), Path::new(r"\\server\share")] {
            let custom = env::join_paths([first, &launcher]).expect("fixture PATH");
            assert_eq!(native_git(&install, &custom), None);
        }
        fs::write(legacy.join("git.exe"), [])?;
        assert_eq!(native_git(&install, &path), None);
        Ok(())
    }

    #[test]
    fn writes_and_isolated_object_stores_keep_the_normal_launcher() {
        for args in [
            &["switch", "topic"][..],
            &["config", "--local", "test.value", "true"],
            &["symbolic-ref", "HEAD", "refs/heads/topic"],
            &["push", "origin", "topic"],
        ] {
            assert_eq!(command(args, true).get_program(), "git");
        }
        assert_eq!(command(&["rev-parse", "HEAD"], false).get_program(), "git");
    }
}
