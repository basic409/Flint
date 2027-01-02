use blake3::{Hash, Hasher};
use flint_protocol::{INLINE_LIMIT, InlineText};
use fs2::FileExt;
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{self, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};
use tempfile::NamedTempFile;

const PENDING_PREFIX: &str = ".pending-";
pub const MAX_RANGE_BYTES: u64 = 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum StoredText {
    Inline(InlineText),
    External {
        hash: Hash,
        bytes: u64,
        preview: InlineText,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum StoredBytes {
    Inline(Vec<u8>),
    External { hash: Hash, bytes: u64 },
}

/// Content-verified read-only Blob handle for repeated O(1) bounded range reads
/// without re-hashing the whole file on every page.
pub struct VerifiedBlob {
    file: File,
    hash: Hash,
    len: u64,
}

impl VerifiedBlob {
    pub fn hash(&self) -> Hash {
        self.hash
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn read_range(&mut self, offset: u64, max_bytes: u64) -> io::Result<Vec<u8>> {
        if !(1..=MAX_RANGE_BYTES).contains(&max_bytes) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Blob range must be between 1 and 1 MiB",
            ));
        }
        if offset >= self.len {
            return Ok(Vec::new());
        }
        let end = offset.saturating_add(max_bytes).min(self.len);
        let count = usize::try_from(end - offset)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Blob range is too large"))?;
        self.file.seek(SeekFrom::Start(offset))?;
        let mut result = vec![0_u8; count];
        self.file.read_exact(&mut result)?;
        Ok(result)
    }

    pub fn into_file(self) -> File {
        self.file
    }
}

struct PendingMarker {
    path: PathBuf,
    file: File,
}

pub(crate) struct PublicationLock {
    _file: File,
    #[cfg(windows)]
    _directory: File,
}

#[cfg(windows)]
fn pin_directory(dir: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ_WRITE: u32 = 0x3;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    // Don't share DELETE access. A junction cannot replace the directory
    // between collecting names and unlinking after the SQLite scan.
    let file = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(dir)?;
    let meta = file.metadata()?;
    if !meta.is_dir() || is_reparse_point(&meta) {
        return Err(invalid("expected a real Blob directory"));
    }
    Ok(file)
}

pub struct BlobStore {
    dir: PathBuf,
    pub(crate) writable: bool,
    pending: Mutex<HashMap<Hash, Vec<PendingMarker>>>,
}

impl BlobStore {
    /// `dir` must be a private data directory, never a workspace path supplied by a model.
    pub fn open(dir: impl AsRef<Path>) -> io::Result<Self> {
        let dir = dir.as_ref();
        fs::create_dir_all(dir)?;
        Self::existing(dir.to_owned(), true)
    }

    pub(crate) fn existing(dir: PathBuf, writable: bool) -> io::Result<Self> {
        check_directory(&dir)?;
        Ok(Self {
            dir: dir.canonicalize()?,
            writable,
            pending: Mutex::new(HashMap::new()),
        })
    }

    pub(crate) fn directory(&self) -> io::Result<&Path> {
        check_directory(&self.dir)?;
        if self.dir.canonicalize()? != self.dir {
            return Err(invalid("Blob directory changed"));
        }
        Ok(&self.dir)
    }

    // SQLite serializes catalog changes, but publication happens *before* the
    // writer transaction. Keep its marker creation + publish atomic with respect
    // to a sweep, even when reusing an old file whose mtime doesn't change.
    // Never wait for a SQLite writer while holding this file lock.
    pub(crate) fn lock_publications(&self) -> io::Result<PublicationLock> {
        self.publication_lock(true)
    }

    pub(crate) fn try_lock_publications(&self) -> io::Result<PublicationLock> {
        self.publication_lock(false)
    }

    fn publication_lock(&self, wait: bool) -> io::Result<PublicationLock> {
        let dir = self.directory()?;
        if !regular_file(&dir.with_file_name("history.sqlite3").symlink_metadata()?) {
            return Err(invalid("expected a regular history database"));
        }
        let path = dir.with_file_name("history.sqlite3-blobs.lock");
        let file = match File::create_new(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if !regular_file(&path.symlink_metadata()?) {
                    return Err(invalid("invalid Blob publication lock"));
                }
                OpenOptions::new().read(true).write(true).open(path)?
            }
            Err(e) => return Err(e),
        };
        if wait {
            file.lock_exclusive()?;
        } else if let Err(e) = file.try_lock_exclusive() {
            return Err(if lock_is_held(&e) {
                io::ErrorKind::WouldBlock.into()
            } else {
                e
            });
        }
        let lock = PublicationLock {
            _file: file,
            #[cfg(windows)]
            _directory: pin_directory(dir)?,
        };
        self.directory()?;
        Ok(lock)
    }

    /// UTF-8 tool output / diff chunks. Small results never touch disk. For large results
    /// only a bounded prefix is retained, independent of chunk placement and line length.
    pub fn put_text<S: AsRef<str>>(
        &self,
        chunks: impl IntoIterator<Item = io::Result<S>>,
    ) -> io::Result<StoredText> {
        if !self.writable {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "read-only Blob store",
            ));
        }
        let mut prefix = String::new();
        let mut bytes = 0_u64;
        let mut external: Option<(BufWriter<NamedTempFile>, Hasher)> = None;
        for chunk in chunks {
            let chunk = chunk?;
            let text = chunk.as_ref();
            bytes = bytes
                .checked_add(text.len() as u64)
                .ok_or_else(|| invalid("Blob length overflow"))?;
            if bytes <= INLINE_LIMIT as u64 {
                prefix.push_str(text);
                continue;
            }
            if external.is_none() {
                let mut writer = BufWriter::new(NamedTempFile::new_in(&self.dir)?);
                let mut hash = Hasher::new();
                writer.write_all(prefix.as_bytes())?;
                hash.update(prefix.as_bytes());
                let cut = text.floor_char_boundary(INLINE_LIMIT - prefix.len());
                prefix.push_str(&text[..cut]);
                external = Some((writer, hash));
            }
            if let Some((writer, hash)) = &mut external {
                writer.write_all(text.as_bytes())?;
                hash.update(text.as_bytes());
            }
        }
        let Some((writer, hash)) = external else {
            return Ok(StoredText::Inline(prefix.try_into().map_err(invalid)?));
        };
        let hash = hash.finalize();
        let temp = writer.into_inner().map_err(|e| e.into_error())?;
        temp.as_file().sync_all()?;

        // The marker is durable and locked before publication. A restart can therefore
        // distinguish an in-flight publication from an arbitrary file in this directory.
        self.publish(temp, hash)?;

        if let Some((offset, _)) = prefix.match_indices('\n').nth(19) {
            prefix.truncate(offset + 1);
        }
        Ok(StoredText::External {
            hash,
            bytes,
            preview: prefix.try_into().map_err(invalid)?,
        })
    }

    /// Store arbitrary file bytes without decoding them as UTF-8. Small values stay inline.
    /// Larger values stream to a temporary file and are published only after hashing and fsync.
    pub fn put_reader(&self, source: impl Read) -> io::Result<StoredBytes> {
        self.store_bytes(source, INLINE_LIMIT)
    }

    pub(crate) fn put_image(&self, bytes: &[u8]) -> io::Result<Hash> {
        match self.store_bytes(bytes, 0)? {
            StoredBytes::External { hash, .. } => Ok(hash),
            StoredBytes::Inline(_) => Err(invalid("empty image")),
        }
    }

    fn store_bytes(&self, mut source: impl Read, inline_limit: usize) -> io::Result<StoredBytes> {
        if !self.writable {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "read-only Blob store",
            ));
        }

        let mut inline = Vec::with_capacity(INLINE_LIMIT);
        let mut bytes = 0_u64;
        let mut external: Option<(BufWriter<NamedTempFile>, Hasher)> = None;
        let mut buffer = [0_u8; 64 * 1024];
        loop {
            let count = source.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            bytes = bytes
                .checked_add(count as u64)
                .ok_or_else(|| invalid("Blob length overflow"))?;
            let chunk = &buffer[..count];
            if external.is_none() && bytes <= inline_limit as u64 {
                inline.extend_from_slice(chunk);
                continue;
            }
            if external.is_none() {
                let mut writer = BufWriter::new(NamedTempFile::new_in(&self.dir)?);
                let mut hash = Hasher::new();
                writer.write_all(&inline)?;
                hash.update(&inline);
                external = Some((writer, hash));
            }
            if let Some((writer, hash)) = &mut external {
                writer.write_all(chunk)?;
                hash.update(chunk);
            }
        }

        let Some((writer, hash)) = external else {
            return Ok(StoredBytes::Inline(inline));
        };
        let hash = hash.finalize();
        let temp = writer.into_inner().map_err(|error| error.into_error())?;
        temp.as_file().sync_all()?;
        self.publish(temp, hash)?;
        Ok(StoredBytes::External { hash, bytes })
    }

    /// Verify once, then reuse the same seekable handle for paged reads. History queries
    /// never open the content. A typed hash cannot escape the data directory.
    pub fn open_verified(&self, hash: Hash) -> io::Result<File> {
        Ok(self.open_verified_blob(hash)?.into_file())
    }

    /// Open a content-verified Blob handle suitable for repeated paged `read_range`
    /// calls without repeating full-file BLAKE3 verification on each page.
    pub fn open_verified_blob(&self, hash: Hash) -> io::Result<VerifiedBlob> {
        let path = self.path(hash);
        let meta = fs::symlink_metadata(&path)?;
        if !regular_file(&meta) {
            return Err(invalid("expected a regular Blob file"));
        }
        let mut file = File::open(&path)?;
        let len = file.metadata()?.len();
        let mut digest = Hasher::new();
        digest.update_reader(&mut file)?;
        if digest.finalize() != hash {
            return Err(invalid("Blob hash mismatch"));
        }
        file.rewind()?;
        Ok(VerifiedBlob { file, hash, len })
    }

    /// Read a bounded range without exposing the on-disk path to callers.
    pub fn read_range(&self, hash: Hash, offset: u64, max_bytes: u64) -> io::Result<Vec<u8>> {
        if !(1..=MAX_RANGE_BYTES).contains(&max_bytes) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Blob range must be between 1 and 1 MiB",
            ));
        }
        self.open_verified_blob(hash)?.read_range(offset, max_bytes)
    }

    pub(crate) fn file_len(&self, hash: Hash) -> io::Result<u64> {
        let meta = fs::symlink_metadata(self.path(hash))?;
        if !regular_file(&meta) {
            return Err(invalid("expected a regular Blob file"));
        }
        Ok(meta.len())
    }

    /// Remove only markers which are no longer referenced by the ownership catalog.
    /// Unknown files are deliberately not scanned or deleted.
    pub(crate) fn recover<F>(&self, mut may_remove: F) -> io::Result<()>
    where
        F: FnMut(Hash) -> io::Result<bool>,
    {
        if !self.writable {
            return Ok(());
        }
        let _lock = self.lock_publications()?;
        // Each publisher has a separate marker. An abandoned one never gives
        // us permission to unlink a file still leased by another publisher.
        let mut markers = Vec::new();
        let mut leases = HashMap::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let Some(hash) = entry.file_name().to_str().and_then(marker_hash_from_name) else {
                continue;
            };
            *leases.entry(hash).or_insert(0_usize) += 1;
            markers.push((entry.path(), hash));
        }
        for (path, expected_hash) in markers {
            if self.is_owned(expected_hash, &path)? {
                continue;
            }
            let meta = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            if !regular_file(&meta) {
                continue;
            }
            let mut marker = match OpenOptions::new().read(true).write(true).open(&path) {
                Ok(marker) => marker,
                Err(error) if lock_is_held(&error) || error.kind() == io::ErrorKind::NotFound => {
                    continue;
                }
                Err(error) => return Err(error),
            };
            match marker.try_lock_exclusive() {
                Ok(()) => (),
                Err(error) if lock_is_held(&error) => continue,
                Err(error) => return Err(error),
            }
            let mut contents = String::new();
            marker.read_to_string(&mut contents)?;
            let Ok(hash) = Hash::from_hex(contents.trim()) else {
                // A damaged marker is not proof of ownership or abandonment.
                drop(marker);
                continue;
            };
            if hash != expected_hash {
                drop(marker);
                continue;
            }
            let count = leases
                .get_mut(&hash)
                .ok_or_else(|| invalid("missing Blob marker"))?;
            *count -= 1;
            if *count > 0 || !may_remove(hash)? {
                drop(marker);
                remove_if_present(&path)?;
                continue;
            }

            // The marker was created before this exact content-addressed publication.
            // Never unlink links or descend into directories.
            let blob = self.directory()?.join(hash.to_hex().as_str());
            match fs::symlink_metadata(&blob) {
                Ok(meta) if regular_file(&meta) => {
                    fs::remove_file(&blob)?;
                }
                Ok(_) => {
                    drop(marker);
                    continue;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => {
                    drop(marker);
                    return Err(error);
                }
            }
            drop(marker);
            remove_if_present(&path)?;
        }
        Ok(())
    }

    /// Each put owns one lease. Other puts of the same content, even on this
    /// store, may still be waiting for a different transaction.
    pub(crate) fn release_pending(&self, hash: Hash) -> io::Result<()> {
        if let Some(marker) = self.take_marker(hash)? {
            drop(marker.file);
            remove_if_present(&marker.path)?;
        }
        Ok(())
    }

    /// A dropped transaction unlocks its markers but leaves them for the next
    /// recovery pass to decide using the committed ownership catalog.
    pub(crate) fn unlock_pending(&self, hash: Hash) -> io::Result<()> {
        drop(self.take_marker(hash)?);
        Ok(())
    }

    fn create_pending(&self, hash: Hash) -> io::Result<PendingMarker> {
        let prefix = format!("{PENDING_PREFIX}{}-", hash.to_hex());
        let mut marker = tempfile::Builder::new()
            .prefix(&prefix)
            .tempfile_in(&self.dir)?;
        marker.as_file_mut().write_all(hash.to_hex().as_bytes())?;
        marker.as_file_mut().sync_all()?;
        let (file, path) = marker.keep().map_err(|error| error.error)?;
        file.try_lock_exclusive()?;
        Ok(PendingMarker { path, file })
    }

    fn publish(&self, temp: NamedTempFile, hash: Hash) -> io::Result<()> {
        // Direct BlobStore handles can predate the history. Check at publication,
        // leaving standalone stores independent of SQLite.
        let _lock = if self
            .dir
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("blobs"))
            && self.dir.with_file_name("history.sqlite3").try_exists()?
        {
            Some(self.lock_publications()?)
        } else {
            None
        };
        let marker = self.create_pending(hash)?;
        let publish = match temp.persist_noclobber(self.path(hash)) {
            Ok(_) => Ok(()),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                // Concurrent writers can race to publish. Never trust an existing file by name.
                self.open_verified(hash).map(|_| ())
            }
            Err(error) => Err(error.error),
        };
        if let Err(error) = publish {
            self.discard_marker(marker);
            return Err(error);
        }
        self.pending
            .lock()
            .map_err(|_| io::Error::other("Blob marker lock poisoned"))?
            .entry(hash)
            .or_default()
            .push(marker);
        Ok(())
    }

    fn discard_marker(&self, marker: PendingMarker) {
        drop(marker.file);
        let _ = remove_if_present(&marker.path);
    }

    fn is_owned(&self, hash: Hash, path: &Path) -> io::Result<bool> {
        Ok(self
            .pending
            .lock()
            .map_err(|_| io::Error::other("Blob marker lock poisoned"))?
            .get(&hash)
            .is_some_and(|markers| markers.iter().any(|marker| marker.path == path)))
    }

    fn take_marker(&self, hash: Hash) -> io::Result<Option<PendingMarker>> {
        let mut pending = self
            .pending
            .lock()
            .map_err(|_| io::Error::other("Blob marker lock poisoned"))?;
        let Some(markers) = pending.get_mut(&hash) else {
            return Ok(None);
        };
        let marker = markers.pop();
        if markers.is_empty() {
            pending.remove(&hash);
        }
        Ok(marker)
    }

    /// Called under the catalog writer lock after the last reference was
    /// committed away. A staged publication can still belong to another writer.
    pub(crate) fn remove_unreferenced(&self, hash: Hash) -> io::Result<bool> {
        let _lock = self.lock_publications()?;
        for entry in fs::read_dir(&self.dir)? {
            if entry?.file_name().to_str().and_then(marker_hash_from_name) == Some(hash) {
                return Ok(false);
            }
        }
        let path = self.directory()?.join(hash.to_hex().as_str());
        match path.symlink_metadata() {
            Ok(meta) if regular_file(&meta) => remove_if_present(&path)?,
            Ok(_) => return Ok(false),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        Ok(true)
    }

    fn path(&self, hash: Hash) -> PathBuf {
        self.dir.join(hash.to_hex().as_str())
    }
}

fn check_directory(path: &Path) -> io::Result<()> {
    let meta = path.symlink_metadata()?;
    if !meta.is_dir() || is_reparse_point(&meta) {
        return Err(invalid("expected a real Blob directory"));
    }
    Ok(())
}

pub(crate) fn regular_file(meta: &fs::Metadata) -> bool {
    meta.is_file() && !is_reparse_point(meta)
}

#[cfg(windows)]
fn is_reparse_point(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & 0x400 != 0
}

#[cfg(not(windows))]
fn is_reparse_point(_: &fs::Metadata) -> bool {
    false
}

pub(crate) fn marker_hash_from_name(name: &str) -> Option<Hash> {
    let rest = name.strip_prefix(PENDING_PREFIX)?;
    let hex = rest.split_once('-')?.0;
    if hex.len() != 64 {
        return None;
    }
    Hash::from_hex(hex).ok()
}

fn lock_is_held(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::WouldBlock
        // Windows ERROR_LOCK_VIOLATION, returned while opening a file with an
        // exclusive fs2 lock held by another process.
        || error.raw_os_error() == Some(33)
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}
