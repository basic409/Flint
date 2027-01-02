//! Serialize the full read/modify/replace across CLI and desktop processes.
//! The lock is stable across replacements. Never remove it on unlock.
use super::{CONFIG_LIMIT, identifier, invalid, local_path, lock_directories, object};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

const CONFIG: &str = "config.json";
const LOCK: &str = ".plugins.lock";

// Unix readers can lose the opened inode to an atomic rename before fstat.
// Windows can report a sharing violation on open or access denied on replace.
// Always reopen through the original path checks. Never retry parse errors.
fn with_config_access<T>(mut operation: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    for delay in [1, 2, 4, 8, 16, 32] {
        match operation() {
            Err(e)
                if e.kind() == io::ErrorKind::Interrupted
                    || (cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32))) =>
            {
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            result => return result,
        }
    }
    operation()
}

pub(super) fn preferences(store: &Path) -> io::Result<Value> {
    let config = with_config_access(|| object(&store.join(CONFIG)))
        .map_err(|e| io::Error::new(e.kind(), format!("private config.json: {e}")))?
        .unwrap_or_else(|| json!({}));
    if let Some(plugins) = config.get("plugins") {
        let map = plugins
            .as_object()
            .ok_or_else(|| invalid("config.json plugins must be an object"))?;
        for options in map.values() {
            if !options.is_object() || options.get("enabled").is_some_and(|v| !v.is_boolean()) {
                return Err(invalid(
                    "config.json plugin options must be objects with an optional boolean enabled",
                ));
            }
        }
    }
    Ok(config)
}

#[cfg(windows)]
fn writer(store: &Path) -> io::Result<fs::File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        FILE_SHARE_WRITE,
    };
    let file = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(store.join(LOCK))?;
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || winapi_util::file::information(&file)?.number_of_links() != 1
    {
        return Err(invalid("unsafe plugin settings lock"));
    }
    file.lock()?;
    Ok(file)
}

#[cfg(unix)]
fn writer(store: &Path) -> io::Result<fs::File> {
    use flint_cli_host::unix_fs;
    use std::os::unix::fs::MetadataExt;
    let parent = unix_fs::pin(store)?;
    let file = match unix_fs::create_stage(&parent, LOCK.as_ref()) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            unix_fs::open_file(&parent, LOCK.as_ref(), true)?
        }
        other => other?,
    };
    if file.metadata()?.nlink() != 1 {
        return Err(invalid("unsafe plugin settings lock"));
    }
    file.lock()?;
    Ok(file)
}

/// Serializes plugin changes made through the same private store.
pub struct WriteLock {
    _writer: fs::File,
    _directories: Vec<fs::File>,
}

/// Hold the store's existing lock across a scaffold's capacity check and writes.
/// Release it before calling `set_enabled`, which acquires the same lock.
pub fn lock_writes(store: &Path) -> io::Result<WriteLock> {
    local_path(store)?;
    let directories = lock_directories(store)?;
    Ok(WriteLock {
        _writer: writer(store)?,
        _directories: directories,
    })
}

/// Save a choice by directory ID across workspaces, even while uninstalled.
/// Pass `None` to restore the manifest default. Only the private store is written.
pub fn set_enabled(
    store: &Path,
    dir_name: &str,
    enabled: impl Into<Option<bool>>,
) -> io::Result<()> {
    if !identifier(dir_name) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let enabled = enabled.into();
    let _lock = lock_writes(store)?;
    let mut config = preferences(store)?;
    if config["plugins"][dir_name]["enabled"].as_bool() == enabled {
        return Ok(());
    }
    if let Some(enabled) = enabled {
        config["plugins"][dir_name]["enabled"] = Value::Bool(enabled);
    } else if let Some(options) = config["plugins"][dir_name].as_object_mut() {
        options.remove("enabled");
        if options.is_empty()
            && let Some(plugins) = config["plugins"].as_object_mut()
        {
            plugins.remove(dir_name);
        }
    }
    let bytes = serde_json::to_vec(&config)?;
    if bytes.len() as u64 > CONFIG_LIMIT {
        return Err(invalid("updated config.json would exceed 64 KiB"));
    }
    publish(store, &bytes)
}

fn publish(store: &Path, bytes: &[u8]) -> io::Result<()> {
    let nonce =
        getrandom::u64().map_err(|_| io::Error::other("plugin config nonce unavailable"))?;
    let stage = format!(".plugins-{nonce:016x}.tmp");
    #[cfg(unix)]
    use flint_cli_host::unix_fs;
    #[cfg(unix)]
    let parent = unix_fs::pin(store)?;
    #[cfg(unix)]
    let mut file = unix_fs::create_stage(&parent, stage.as_ref())?;
    #[cfg(windows)]
    let mut file = fs::File::create_new(store.join(&stage))?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        #[cfg(unix)]
        {
            unix_fs::publish(&parent, stage.as_ref(), CONFIG.as_ref(), true)?;
            parent.sync_all()
        }
        #[cfg(windows)]
        {
            with_config_access(|| fs::rename(store.join(&stage), store.join(CONFIG)))
        }
    })();
    if result.is_err() {
        #[cfg(unix)]
        let _ = unix_fs::remove(&parent, stage.as_ref());
        #[cfg(windows)]
        let _ = fs::remove_file(store.join(stage));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_config_reads_reopen_but_invalid_data_fails_immediately() {
        let mut attempts = 0;
        let result = with_config_access(|| {
            attempts += 1;
            match attempts {
                1 => Err(io::ErrorKind::Interrupted.into()),
                2 => Err(io::ErrorKind::InvalidData.into()),
                _ => Ok(()),
            }
        });
        assert!(result.is_err_and(|e| e.kind() == io::ErrorKind::InvalidData));
        assert_eq!(attempts, 2);
    }
}
