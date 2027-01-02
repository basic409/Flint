use super::{Result, Scope, failure};
use crate::display;
#[cfg(unix)]
use flint_daemon::unix_fs;
use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};

const STYLE: &str =
    "# Style\n\nFollow the surrounding code's indentation and naming conventions.\n";
const SKILL: &str = "# Sample review\n\nWhen asked to review a change, summarize its purpose and suggest a focused test.\n";
const HOOKS: &str = r#"{
  "_comment": "Disabled example. Review the executable and arguments before enabling. In Flint's private hooks.json, pin the executable in trustedFiles and this file in trustedWorkspaces[].configs using lowercase BLAKE3 hashes. Review changes before renewing trust.",
  "hooks": {
    "PreToolUse": [
      {
        "name": "sample",
        "enabled": false,
        "type": "command",
        "command": "<absolute-path-to-reviewed-executable>",
        "args": []
      }
    ]
  }
}
"#;

// Refuse device aliases even when creating a bundle on another platform.
pub(super) fn reserved(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || matches!(
            upper.as_bytes(),
            [b'C', b'O', b'M', b'0'..=b'9'] | [b'L', b'P', b'T', b'0'..=b'9']
        )
}

pub(super) fn create(
    base: &Path,
    name: &str,
    scope: Scope,
    force: bool,
    out: &mut dyn Write,
) -> Result<()> {
    let path = install(base, name, scope, force).map_err(|e| {
        if e.kind() == io::ErrorKind::AlreadyExists && !force {
            failure(1, "插件目录已存在，请换用其他名称或用 --force 覆盖模板文件")
        } else {
            failure(
                1,
                format!("无法创建插件，请检查权限并移除路径中的符号链接或重解析点：{e}"),
            )
        }
    })?;
    let prefix = if scope == Scope::Workspace {
        ".flint/"
    } else {
        ""
    };
    writeln!(
        out,
        "已创建插件 {name}  {}",
        display::plain(&path.to_string_lossy())
    )?;
    writeln!(
        out,
        "Hook 默认关闭。审阅命令和参数后再启用。在 Flint 私有 hooks.json 中，将程序的 BLAKE3 小写摘要写入 trustedFiles，将最终配置的摘要写入对应工作区 trustedWorkspaces[].configs 的 {prefix}plugins/{name}/hooks.json。改动后请重新审阅。"
    )?;
    Ok(())
}

fn install(base: &Path, name: &str, scope: Scope, force: bool) -> io::Result<PathBuf> {
    let root = Directory::open(base.to_owned())?;
    let home = match scope {
        Scope::Workspace => root.child(".flint", true)?,
        Scope::Global => root,
    };
    let plugins = home.child("plugins", true)?;
    // Core rejects the entire collection above 128 entries, including dotfiles.
    if matches!(fs::symlink_metadata(plugins.path.join(name)), Err(e) if e.kind() == io::ErrorKind::NotFound)
        && fs::read_dir(&plugins.path)?.nth(127).is_some()
    {
        return Err(io::Error::other("插件目录已达到 128 个条目的上限"));
    }
    let bundle = plugins.child(name, force)?;
    let rules = bundle.child("rules", true)?;
    let sample = bundle.child("skills", true)?.child("sample", true)?;
    let manifest = format!("{{\n  \"name\": \"{name}\",\n  \"version\": \"0.1.0\"\n}}\n");
    let files = [
        (&rules, "style.md", STYLE),
        (&sample, "SKILL.md", SKILL),
        (&bundle, "hooks.json", HOOKS),
        (&bundle, "plugin.json", &manifest),
    ];
    // Check every destination before replacing even one file on --force.
    for (dir, leaf, _) in files {
        match fs::symlink_metadata(dir.path.join(leaf)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Ok(meta) if force && meta.is_file() && !meta.is_symlink() => {}
            Ok(_) => return Err(io::ErrorKind::PermissionDenied.into()),
            Err(e) => return Err(e),
        }
    }
    for (dir, leaf, contents) in files {
        dir.write(leaf, contents, force)?;
    }
    Ok(bundle.path)
}

// Pin each parent before creating a child. Windows guards exclude directory
// replacement. Unix writes and renames are relative to the open descriptor.
struct Directory {
    path: PathBuf,
    #[cfg(windows)]
    _locks: Vec<File>,
    #[cfg(unix)]
    handle: File,
}

impl Directory {
    fn open(path: PathBuf) -> io::Result<Self> {
        Ok(Self {
            #[cfg(windows)]
            _locks: flint_daemon::lock_directories(&path)?,
            #[cfg(unix)]
            handle: unix_fs::pin(&path)?,
            path,
        })
    }

    fn child(&self, name: &str, allow_existing: bool) -> io::Result<Self> {
        let path = self.path.join(name);
        #[cfg(unix)]
        let created = unix_fs::create_directory(&self.handle, name.as_ref());
        #[cfg(windows)]
        let created = fs::create_dir(&path);
        match created {
            #[cfg(unix)]
            Ok(handle) => return Ok(Self { path, handle }),
            #[cfg(windows)]
            Ok(()) => {}
            Err(e) if allow_existing && e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let child = Self::open(path)?;
        if fs::canonicalize(&child.path)?.file_name() != child.path.file_name() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(child)
    }

    #[cfg(windows)]
    fn write(&self, name: &str, contents: &str, force: bool) -> io::Result<()> {
        let target = self.path.join(name);
        let mut file = tempfile::NamedTempFile::new_in(&self.path)?;
        file.write_all(contents.as_bytes())?;
        if force {
            file.persist(target)?;
        } else {
            file.persist_noclobber(target)?;
        }
        Ok(())
    }

    #[cfg(unix)]
    fn write(&self, name: &str, contents: &str, force: bool) -> io::Result<()> {
        let stage = format!(".{name}.{}.tmp", std::process::id());
        let mut file = unix_fs::create_stage(&self.handle, stage.as_ref())?;
        let result = file
            .write_all(contents.as_bytes())
            .and_then(|()| unix_fs::publish(&self.handle, stage.as_ref(), name.as_ref(), force));
        if !force || result.is_err() {
            unix_fs::remove(&self.handle, stage.as_ref())?;
        }
        result
    }
}
