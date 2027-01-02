//! Only the private configuration supplies file grants. Recheck the frozen
//! configuration and the actual bytes of each entry point before each launch.
use super::invalid;
use crate::path_guard::lock_parent;
use serde_json::Value;
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

pub(crate) const CONFIG_LIMIT: u64 = 64 * 1024;
const FILE_LIMIT: u64 = 4 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Trust {
    pub private: Config,
    pub files: Value,
}

#[derive(Clone, Default)]
pub(super) struct Config {
    path: PathBuf,
    digest: [u8; 32],
}

pub(crate) fn local_path(path: &Path) -> io::Result<()> {
    if !path.is_absolute() || path.components().any(|p| p == Component::ParentDir) {
        return Err(invalid());
    }
    #[cfg(windows)]
    if !matches!(path.components().next(), Some(Component::Prefix(p))
        if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
    {
        return Err(invalid());
    }
    Ok(())
}

pub(crate) fn overlaps(a: &Path, b: &Path) -> bool {
    if a.starts_with(b) || b.starts_with(a) {
        return true;
    }
    // Canonical spelling alone is insufficient on case-insensitive volumes.
    let (short, long) = if a.components().count() <= b.components().count() {
        (a, b)
    } else {
        (b, a)
    };
    let prefix: PathBuf = long.components().take(short.components().count()).collect();
    same_file::is_same_file(short, prefix).unwrap_or(true)
}

pub(crate) fn open(path: &Path) -> io::Result<(Vec<File>, File)> {
    let locks = lock_parent(path)?;
    #[cfg(unix)]
    let file = {
        use flint_cli_host::unix_fs;
        let dir = unix_fs::pin(path.parent().ok_or_else(invalid)?)?;
        let name = path.file_name().ok_or_else(invalid)?;
        let mut opened = None;
        for attempt in 0..8 {
            let file = unix_fs::open_file(&dir, name, false)?;
            match std::os::unix::fs::MetadataExt::nlink(&file.metadata()?) {
                1 => {
                    opened = Some(file);
                    break;
                }
                // Atomic rename between open() and fstat() unlinks the old inode (nlink == 0);
                // retry to open the newly published file, while rejecting hard links (nlink > 1)
                // immediately.
                0 if attempt < 7 => std::thread::yield_now(),
                _ => return Err(invalid()),
            }
        }
        opened.ok_or_else(invalid)?
    };
    #[cfg(windows)]
    let file = {
        let file = crate::path_guard::open_regular(File::options().read(true), path)?;
        if winapi_util::file::information(&file)?.number_of_links() != 1 {
            return Err(invalid());
        }
        file
    };
    Ok((locks, file))
}

pub(crate) fn read(path: &Path) -> io::Result<Vec<u8>> {
    let (_locks, file) = open(path)?;
    let mut bytes = Vec::new();
    file.take(CONFIG_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > CONFIG_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file exceeds 64 KiB",
        ));
    }
    Ok(bytes)
}

impl Config {
    pub fn load(dir: &Path, expected: Option<&str>) -> io::Result<(Self, Value)> {
        let path = dir.join("hooks.json");
        let bytes = read(&path)?;
        let digest = blake3::hash(&bytes);
        if expected.is_some_and(|hash| digest.to_hex().as_str() != hash) {
            return Err(invalid());
        }
        let config = Self {
            path,
            digest: digest.into(),
        };
        Ok((
            config,
            serde_json::from_slice(&bytes).map_err(|_| invalid())?,
        ))
    }

    pub fn recheck(&self) -> io::Result<()> {
        if blake3::hash(&read(&self.path)?).as_bytes() != &self.digest {
            return Err(invalid());
        }
        Ok(())
    }
}

impl Trust {
    pub fn expected(&self, path: &Path) -> io::Result<blake3::Hash> {
        let hex = self.files[path.to_str().ok_or_else(invalid)?]
            .as_str()
            .ok_or_else(invalid)?;
        if hex.bytes().any(|b| b.is_ascii_uppercase()) {
            return Err(invalid());
        }
        blake3::Hash::from_hex(hex).map_err(|_| invalid())
    }

    pub fn pin_args(
        &self,
        args: &[String],
        image: &Path,
        root: &Path,
        cwd: &Path,
        stopped: &dyn Fn() -> bool,
    ) -> io::Result<Vec<File>> {
        let dir = image.parent().ok_or_else(invalid)?;
        let mut guards = Vec::new();
        for arg in args {
            let path = Path::new(arg);
            if !path.is_absolute() {
                // File arguments must be separate absolute paths. Reject
                // relative scripts, including bare names beside the image.
                if arg.contains(['/', '\\'])
                    || matches!(path.components().next(), Some(Component::Prefix(_)))
                    || dir.join(path).is_file()
                {
                    return Err(invalid());
                }
                continue;
            }
            local_path(path)?;
            let expected = self.expected(path)?;
            let (locks, mut file) = open(path)?;
            let resolved = fs::canonicalize(path)?;
            if overlaps(root, &resolved) || overlaps(cwd, &resolved) {
                return Err(invalid());
            }
            let mut hash = blake3::Hasher::new();
            let mut buf = [0; 32 * 1024];
            loop {
                if stopped() {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                let n = file.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hash.update(&buf[..n]);
                if hash.count() > FILE_LIMIT {
                    return Err(invalid());
                }
            }
            if hash.finalize() != expected {
                return Err(invalid());
            }
            guards.extend(locks);
            guards.push(file);
        }
        Ok(guards)
    }
}
