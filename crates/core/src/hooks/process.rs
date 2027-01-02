//! One request, EOF, one response. The deadline includes both pipe directions.
use super::{Context, Hooks, config::Handler, invalid, trust::overlaps};
use crate::{lock_directories, mcp::Image, path_guard::lock_parent};
use std::{fs, io, path::Path, process::Command, time::Instant};

fn create_data_directory(path: &Path) -> io::Result<Vec<fs::File>> {
    let _parent = lock_parent(path)?;
    #[cfg(unix)]
    let result = flint_cli_host::unix_fs::create_directory(
        &flint_cli_host::unix_fs::pin(path.parent().ok_or_else(invalid)?)?,
        path.file_name().ok_or_else(invalid)?,
    )
    .map(drop);
    #[cfg(windows)]
    let result = fs::create_dir(path);
    if let Err(error) = result
        && error.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(error);
    }
    lock_directories(path)
}

impl Handler {
    pub fn run(&self, hooks: &Hooks, ctx: &Context<'_>, input: Vec<u8>) -> io::Result<Vec<u8>> {
        let deadline = ctx.deadline.min(Instant::now() + self.timeout);
        let stopped = || Instant::now() >= deadline || (ctx.cancelled)();
        if stopped() || input.len() > 4 * 1024 * 1024 {
            return Err(invalid());
        }
        let root = &hooks.root;
        let expected = hooks.trust.expected(&self.program)?;
        let _project = lock_directories(root)?;
        if let Some(alias) = &hooks.root_alias
            && fs::canonicalize(alias)? != *root
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let _cwd = lock_directories(ctx.cwd)?;
        let _locks = lock_parent(&self.program)?;
        #[cfg(windows)]
        let _file = crate::path_guard::open_regular(fs::File::options().read(true), &self.program)?;
        if !fs::symlink_metadata(&self.program)?.is_file() {
            return Err(invalid());
        }
        let path = fs::canonicalize(&self.program)?;
        if overlaps(root, &path) || overlaps(ctx.cwd, &path) {
            return Err(invalid());
        }
        let image = Image::pin(&path, &stopped)?;
        if image.digest != *expected.as_bytes() {
            return Err(invalid());
        }
        let _files = hooks
            .trust
            .pin_args(&self.args, &path, root, ctx.cwd, &stopped)?;
        let mut command = Command::new(&path);
        // Never start an interpreter in the project (implicit module / DLL lookup).
        command
            .current_dir(path.parent().ok_or_else(invalid)?)
            .args(&self.args)
            .env_clear();
        #[cfg(windows)]
        command.env(
            "SystemRoot",
            std::env::var_os("SystemRoot").ok_or_else(invalid)?,
        );
        hooks.trust.private.recheck()?;
        if let Some(config) = &self.local {
            config.recheck()?;
        }
        let _dirs = if let Some(plugin) = &self.plugin {
            let plugin_guard = lock_directories(&plugin.root)?;
            plugin.recheck(root)?;
            let data = &plugin.data;
            let base_guard = create_data_directory(data.parent().ok_or_else(invalid)?)?;
            let data_guard = create_data_directory(data)?;
            command
                .env("PLUGIN_ROOT", &plugin.root)
                .env("PLUGIN_DATA", data);
            Some((plugin_guard, base_guard, data_guard))
        } else {
            None
        };
        flint_cli_host::run_hook(command, input, stopped)
    }
}
