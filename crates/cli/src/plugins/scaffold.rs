use super::{Result, Scope, failure};
use crate::display;
use flint_daemon::plugins::{MAX_ENTRIES, lock_writes};
#[cfg(unix)]
use flint_daemon::unix_fs;
use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};

const STYLE: &str = "# Style\n\nUse four spaces per indentation level in Python examples.\n";
const SKILL: &str = "# Sample review\n\nWhen asked for a sample review, summarize the change in one sentence. Then suggest one test with an input and its expected result.\n";
const HOOKS: &str = r#"{
  "_comment": "Replace command with a reviewed absolute executable path outside the project. Review args and set enabled to true. In Flint's private hooks.json, pin the executable and file arguments in trustedFiles and the final $grant in trustedWorkspaces[].configs for this workspace. Use lowercase BLAKE3 digests. Review changes before renewing trust.",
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
    store: &Path,
    base: &Path,
    name: &str,
    scope: Scope,
    force: bool,
    out: &mut dyn Write,
) -> Result<()> {
    let prefix = if scope == Scope::Workspace {
        ".flint/"
    } else {
        ""
    };
    let grant = format!("{prefix}plugins/{name}/hooks.json");
    let lock =
        lock_writes(store).map_err(|_| failure(1, "无法锁定插件目录，请检查私有目录权限"))?;
    let path = install(base, name, scope, force, &grant).map_err(|e| {
        if e.kind() == io::ErrorKind::AlreadyExists && !force {
            failure(1, "插件目录已存在，请换用其他名称或用 --force 覆盖模板文件")
        } else if e.kind() == io::ErrorKind::PermissionDenied {
            failure(1, "无法创建插件，请检查只读文件、权限、符号链接和重解析点")
        } else {
            failure(1, format!("无法创建插件：{e}"))
        }
    })?;
    drop(lock);
    writeln!(
        out,
        "已创建插件 {name}  {}",
        display::plain(&path.to_string_lossy())
    )?;
    writeln!(
        out,
        "编辑 rules/style.md 定制规则，编辑 skills/sample/SKILL.md 定制审查步骤。在项目根目录运行 flint plugins list，确认插件已启用后在下一轮试用。"
    )?;
    writeln!(
        out,
        "Hook 默认关闭。审阅命令和参数后，按 {grant} 中的说明在私有 hooks.json 中用 BLAKE3 摘要授信。"
    )?;
    Ok(())
}

fn install(base: &Path, name: &str, scope: Scope, force: bool, grant: &str) -> io::Result<PathBuf> {
    let root = Directory::open(base.to_owned())?;
    let home = match scope {
        Scope::Workspace => root.child(".flint", true)?,
        Scope::Global => root,
    };
    let plugins = home.child("plugins", true)?;
    plugins.check_capacity(name)?;
    let bundle = plugins.child(name, force)?;
    // Pin existing children and validate every destination before adding even
    // an empty directory to an existing bundle.
    bundle.check_file("plugin.json", force)?;
    bundle.check_file("hooks.json", force)?;
    let rules = bundle.existing("rules")?;
    if let Some(dir) = &rules {
        dir.check_capacity("style.md")?;
        dir.check_file("style.md", force)?;
    }
    let skills = bundle.existing("skills")?;
    let sample = if let Some(dir) = &skills {
        dir.check_capacity("sample")?;
        dir.existing("sample")?
    } else {
        None
    };
    if let Some(dir) = &sample {
        dir.check_file("SKILL.md", force)?;
    }
    let rules = rules.map_or_else(|| bundle.child("rules", false), Ok)?;
    let skills = skills.map_or_else(|| bundle.child("skills", false), Ok)?;
    let sample = sample.map_or_else(|| skills.child("sample", false), Ok)?;
    let manifest = format!("{{\n  \"name\": \"{name}\",\n  \"version\": \"0.1.0\"\n}}\n");
    let hooks = HOOKS.replace("$grant", grant);
    let files = [
        (&rules, "style.md", STYLE),
        (&sample, "SKILL.md", SKILL),
        (&bundle, "hooks.json", &hooks),
        (&bundle, "plugin.json", &manifest),
    ];
    for (dir, leaf, contents) in files {
        dir.write(leaf, contents, force)?;
    }
    Ok(bundle.path)
}

fn regular_file(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    meta.is_file() && !meta.is_symlink()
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
    fn check_file(&self, name: &str, force: bool) -> io::Result<()> {
        match fs::symlink_metadata(self.path.join(name)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Ok(meta) if force && regular_file(&meta) && !meta.permissions().readonly() => Ok(()),
            Ok(_) => Err(io::ErrorKind::PermissionDenied.into()),
            Err(e) => Err(e),
        }
    }

    // Discovery counts every entry, including dotfiles, in each scanned directory.
    fn check_capacity(&self, name: &str) -> io::Result<()> {
        let added = match fs::symlink_metadata(self.path.join(name)) {
            Ok(_) => 0,
            Err(e) if e.kind() == io::ErrorKind::NotFound => 1,
            Err(e) => return Err(e),
        };
        for (index, entry) in fs::read_dir(&self.path)?.enumerate() {
            entry?;
            if index + added >= MAX_ENTRIES {
                return Err(io::Error::other(format!(
                    "{} 已达到 {MAX_ENTRIES} 个条目的上限，请先清理目录",
                    display::plain(&self.path.to_string_lossy())
                )));
            }
        }
        Ok(())
    }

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
        #[cfg(unix)]
        let created = unix_fs::create_directory(&self.handle, name.as_ref());
        #[cfg(windows)]
        let created = fs::create_dir(self.path.join(name));
        match created {
            #[cfg(unix)]
            Ok(handle) => {
                return Ok(Self {
                    path: self.path.join(name),
                    handle,
                });
            }
            #[cfg(windows)]
            Ok(()) => {}
            Err(e) if allow_existing && e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        self.open_child(name)
    }

    fn existing(&self, name: &str) -> io::Result<Option<Self>> {
        match self.open_child(name) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            result => result.map(Some),
        }
    }

    fn open_child(&self, name: &str) -> io::Result<Self> {
        let path = self.path.join(name);
        #[cfg(windows)]
        let child = Self::open(path)?;
        #[cfg(unix)]
        let child = Self {
            path,
            handle: unix_fs::directory(&self.handle, name.as_ref())?,
        };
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
