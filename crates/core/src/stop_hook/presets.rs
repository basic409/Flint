use super::StopHookPreset;
use crate::path_guard::lock_directories;
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

struct Template {
    markers: &'static [&'static str],
    id: &'static str,
    program: &'static str,
    args: &'static [&'static str],
    seconds: u64,
    zh: &'static str,
    en: &'static str,
}

const TEMPLATES: &[Template] = &[
    Template {
        markers: &["Cargo.toml"],
        id: "rust-test",
        program: "cargo",
        args: &["test"],
        seconds: 300,
        zh: "运行 Rust 测试，可能执行项目的构建脚本。",
        en: "Run Rust tests. Project build scripts may run.",
    },
    Template {
        markers: &["package.json"],
        id: "node-test",
        program: "npm",
        args: &["test"],
        seconds: 120,
        zh: "运行 Node.js 项目定义的测试及相关生命周期脚本。",
        en: "Run the Node.js project's test and related lifecycle scripts.",
    },
    Template {
        markers: &["pyproject.toml", "pytest.ini"],
        id: "python-test",
        program: "pytest",
        args: &[],
        seconds: 120,
        zh: "使用 pytest 运行 Python 测试，可能加载项目插件。",
        en: "Run Python tests with pytest. Project plugins may load.",
    },
    Template {
        markers: &["pubspec.yaml"],
        id: "flutter-test",
        program: "flutter",
        args: &["test"],
        seconds: 180,
        zh: "运行 Flutter 项目的测试代码。",
        en: "Run the Flutter project's tests.",
    },
    Template {
        markers: &["go.mod"],
        id: "go-test",
        program: "go",
        args: &["test", "./..."],
        seconds: 120,
        zh: "运行当前 Go 模块下各包的测试代码。",
        en: "Run tests for all packages in the Go module.",
    },
];

pub(super) fn is_regular_marker(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(meta.is_file() && !redirected(&meta)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

fn marker_path(project: &Path, template: &Template) -> io::Result<Option<PathBuf>> {
    for name in template.markers {
        let path = project.join(name);
        if is_regular_marker(&path)? {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

// Recheck after approval under the launch directory locks and keep the
// marker in place while the adapter runs. Detection only reads metadata.
pub(super) fn lock_marker(project: &Path, program: &str) -> io::Result<fs::File> {
    let template = TEMPLATES
        .iter()
        .find(|template| template.program == program)
        .ok_or(io::ErrorKind::InvalidInput)?;
    let path = marker_path(project, template)?.ok_or(io::ErrorKind::NotFound)?;
    crate::path_guard::open_regular(fs::File::options().read(true), &path)
}

pub(super) fn detect(root: &Path) -> io::Result<Vec<StopHookPreset>> {
    let root = std::path::absolute(root)?;
    #[cfg(not(windows))]
    if fs::symlink_metadata(&root)?.is_symlink() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    // On Windows reject redirected ancestors before resolving the root. Keep
    // the guards alive while enumerating its canonical (verbatim) path.
    let _guards = lock_directories(&root)?;
    let root = fs::canonicalize(root)?;
    let mut suggestions = Vec::new();
    scan(&root, ".", 0, &mut suggestions)?;
    suggestions.sort_by(|a, b| {
        a.working_directory
            .cmp(&b.working_directory)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(suggestions)
}

fn scan(dir: &Path, relative: &str, depth: u8, out: &mut Vec<StopHookPreset>) -> io::Result<()> {
    for template in TEMPLATES {
        if marker_path(dir, template)?.is_some() {
            let id = if depth == 0 {
                template.id.to_owned()
            } else {
                format!("{}@{relative}", template.id)
            };
            out.push(StopHookPreset {
                id,
                working_directory: relative.into(),
                program: template.program,
                args: template.args,
                timeout: Duration::from_secs(template.seconds),
                description_zh: template.zh,
                description_en: template.en,
                enabled: false,
            });
        }
    }
    if depth == 2 {
        return Ok(());
    }
    for child in fs::read_dir(dir)? {
        let child = child?;
        let name = child.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.starts_with('.')
            // The relative name appears in the approval dialog. Exclude
            // invisible line breaks and directional formatting controls.
            || name.chars().any(|c| {
                c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
            || [
                "node_modules",
                "target",
                "dist",
                "build",
                "vendor",
                "venv",
                "__pycache__",
            ]
            .iter()
            .any(|ignored| name.eq_ignore_ascii_case(ignored))
            || !child.file_type()?.is_dir()
            || redirected(&child.metadata()?)
        {
            continue;
        }
        // Each descent must resolve to a direct child of the guarded directory.
        let child = child.path();
        let _guards = lock_directories(&child)?;
        let child = fs::canonicalize(child)?;
        if child.parent() != Some(dir) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let relative_child = if depth == 0 {
            name.to_owned()
        } else {
            format!("{relative}/{name}")
        };
        scan(&child, &relative_child, depth + 1, out)?;
    }
    Ok(())
}

// A junction or other reparse point need not be reported as a symbolic link.
#[cfg(windows)]
fn redirected(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn redirected(metadata: &fs::Metadata) -> bool {
    metadata.is_symlink()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_non_files_hidden_dependencies_and_deeper_projects() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        fs::create_dir(root.join("Cargo.toml"))?;
        for folder in [
            ".git",
            ".venv",
            "node_modules/lib",
            "vendor",
            "target",
            "apps/a/nested",
        ] {
            let dir = root.join(folder);
            fs::create_dir_all(&dir)?;
            fs::write(dir.join("package.json"), [])?;
        }
        assert!(detect(root)?.is_empty());
        assert!(detect(&root.join("absent")).is_err());
        Ok(())
    }

    #[test]
    fn one_suggestion_per_stack_and_directory_with_stable_ids() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        for folder in ["z", "apps/a", "a"] {
            let dir = temp.path().join(folder);
            fs::create_dir_all(&dir)?;
            fs::write(dir.join("pyproject.toml"), [])?;
            fs::write(dir.join("pytest.ini"), [])?;
        }
        let suggestions = detect(temp.path())?;
        assert_eq!(suggestions, detect(temp.path())?);
        assert_eq!(
            suggestions
                .iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            ["python-test@a", "python-test@apps/a", "python-test@z"]
        );
        Ok(())
    }
}
