//! Safe descriptor-relative operations for native edits. Each operation accepts
//! a single component, with no intermediate lookup relative to the process.
use nix::{
    fcntl::{AtFlags, OFlag, openat, renameat},
    sys::stat::{Mode, mkdirat},
    unistd::{UnlinkatFlags, linkat, unlinkat},
};
use std::{
    ffi::OsStr,
    fs::File,
    io,
    path::{Component, Path},
};

fn leaf(name: &OsStr) -> io::Result<&OsStr> {
    if Path::new(name).file_name() != Some(name) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(name)
}

pub fn directory(parent: &File, name: &OsStr) -> io::Result<File> {
    let flags = OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    Ok(openat(parent, leaf(name)?, flags, Mode::empty())?.into())
}

pub fn pin(path: &Path) -> io::Result<File> {
    let mut parts = path.components();
    if parts.next() != Some(Component::RootDir) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut dir = File::open("/")?;
    for part in parts {
        dir = directory(&dir, part.as_os_str())?;
    }
    Ok(dir)
}

pub fn create_directory(parent: &File, name: &OsStr) -> io::Result<File> {
    mkdirat(parent, leaf(name)?, Mode::S_IRWXU)?;
    directory(parent, name)
}

pub fn open_file(parent: &File, name: &OsStr, write: bool) -> io::Result<File> {
    let access = if write {
        OFlag::O_RDWR
    } else {
        OFlag::O_RDONLY
    };
    let flags = access | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC | OFlag::O_NONBLOCK;
    let file = File::from(openat(parent, leaf(name)?, flags, Mode::empty())?);
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(file)
}

pub fn create_stage(parent: &File, name: &OsStr) -> io::Result<File> {
    let flags =
        OFlag::O_RDWR | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    Ok(openat(parent, leaf(name)?, flags, Mode::S_IRUSR | Mode::S_IWUSR)?.into())
}

pub fn publish(parent: &File, stage: &OsStr, target: &OsStr, replace: bool) -> io::Result<()> {
    let (stage, target) = (leaf(stage)?, leaf(target)?);
    if replace {
        renameat(parent, stage, parent, target)?;
    } else {
        linkat(parent, stage, parent, target, AtFlags::empty())?;
    }
    Ok(())
}

pub fn remove(parent: &File, name: &OsStr) -> io::Result<()> {
    unlinkat(parent, leaf(name)?, UnlinkatFlags::NoRemoveDir)?;
    Ok(())
}
