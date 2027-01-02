//! Read-only inventory of local extensions for the CLI health check.
use std::path::Path;

/// Count configured and accessible programs without a desktop command.
/// Even listing sessions can expire approvals and clean up staged uploads.
pub fn cli_engine_counts(
    store: &Path,
    accessible: impl Fn(&Path) -> bool,
) -> Option<(usize, usize)> {
    let db = flint_storage::History::report_reader(store).ok()?;
    let profiles = db.desktop_settings().ok()?.cli_engines;
    let available = profiles
        .iter()
        .filter(|profile| accessible(Path::new(&profile.program)))
        .count();
    Some((profiles.len(), available))
}

/// Reject mapped network drives before any filesystem operation. A drive
/// letter alone does not imply a local volume. Query only the DOS namespace.
#[cfg(windows)]
pub fn local_volume(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    use windows_sys::Win32::Storage::FileSystem::QueryDosDeviceW;

    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else {
        return false;
    };
    if !path.is_absolute() || path.components().any(|p| p == Component::ParentDir) {
        return false;
    }
    let name = [u16::from(drive), u16::from(b':'), 0];
    let mut targets = [0u16; 512];
    // SAFETY: name is NUL-terminated and the buffer length is in UTF-16 units.
    #[allow(unsafe_code)]
    let len = unsafe { QueryDosDeviceW(name.as_ptr(), targets.as_mut_ptr(), targets.len() as u32) }
        as usize;
    // Only the first mapping is current. Match the private store's volume policy.
    let Some(end) = targets[..len].iter().position(|&ch| ch == 0) else {
        return false;
    };
    String::from_utf16_lossy(&targets[..end])
        .strip_prefix(r"\Device\HarddiskVolume")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}
