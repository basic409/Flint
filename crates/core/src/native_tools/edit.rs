//! Guard the existing prefix before permission evaluation. Missing directories
//! become visible only after the snapshot and the durable effect intent.
use super::*;
use std::borrow::Cow;

const MAX_REPLACEMENTS: usize = 4096;
const MAX_HINT_LINE_BYTES: usize = 16 * 1024;
// Leave room for NativeToolError's prefix within a 360-byte diagnostic.
const MAX_MISMATCH_BYTES: usize = 320;

pub(super) struct EditTarget {
    pub(super) path: PathBuf,
    ancestor: PathBuf,
    _locks: Vec<File>,
}

// Retain the leaf and any newly created parent handles through the durable
// journal commit. Existing ancestors remain pinned by EditTarget.
pub(super) struct PublishedEdit {
    pub(super) stamp: [u8; 32],
    _leaf: File,
    _parents: Vec<File>,
}

impl PublishedEdit {
    fn new(file: File, id: [u8; 32], bytes: &[u8], parents: Vec<File>) -> Self {
        Self {
            stamp: undo::stamp(id, false, bytes),
            _leaf: file,
            _parents: parents,
        }
    }
}

#[cfg(windows)]
fn write_image(file: &mut File, bytes: &[u8]) -> io::Result<()> {
    file.rewind()?;
    file.write_all(bytes)?;
    file.set_len(bytes.len() as u64)?;
    file.sync_all()
}

impl NativeTools {
    /// Resolve the exact plan target without creating directories or files.
    /// This is a preview only. Every invocation acquires fresh guards.
    pub fn resolve_edit_scope(&self, path: &Path) -> Result<PathBuf, NativeToolError> {
        let _workspace = self.guard_workspace()?;
        let edit = self
            .edit_target(path)?
            .ok_or(NativeToolError::InvalidInput(
                "edit scope must be inside the workspace",
            ))?;
        if edit.missing_parent().is_none() {
            match open_regular(File::options().read(true), &edit.path) {
                Ok(file) => require_single_link(&file)?,
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(edit.path)
    }

    pub(super) fn edit_target(&self, input: &Path) -> Result<Option<EditTarget>, NativeToolError> {
        self.guarded_target(input, false)
    }

    // Permission evaluation canonicalizes plan entries. An unrelated entry
    // that became a link must never extend the originally approved scope.
    pub(super) fn plan_covers_edit(
        &self,
        context: &NativeToolContext<'_>,
        target: &Path,
    ) -> Result<bool, NativeToolError> {
        if context.mode != AgentMode::Plan || !context.plan_approved {
            return Ok(true);
        }
        let mut covered = false;
        for scope in context.approved_plan_scope {
            context.check_active()?;
            let resolved =
                self.guarded_target(scope, true)?
                    .ok_or(NativeToolError::InvalidInput(
                        "plan scope outside workspace",
                    ))?;
            covered |= target.starts_with(&resolved.path);
        }
        Ok(covered)
    }

    fn guarded_target(
        &self,
        input: &Path,
        allow_directory: bool,
    ) -> Result<Option<EditTarget>, NativeToolError> {
        // Older native callers also pass ordinary absolute paths. Strip the
        // admitted root lexically, before any IO on an untrusted path.
        let relative = if input.is_absolute() {
            let suffix = input.strip_prefix(&self.workspace_root).ok();
            #[cfg(windows)]
            let suffix = suffix.or_else(|| {
                let root = self.workspace_root.to_str()?.strip_prefix(r"\\?\")?;
                input.strip_prefix(root).ok()
            });
            let Some(relative) = suffix else {
                return Ok(None);
            };
            relative
        } else {
            input
        };
        if allow_directory
            && (relative == Path::new(".")
                || (input.is_absolute() && relative.as_os_str().is_empty()))
        {
            return Ok(Some(EditTarget {
                path: self.workspace_root.to_owned(),
                ancestor: self.workspace_root.to_owned(),
                _locks: self.guard_workspace()?,
            }));
        }
        let path = self.checked_workspace_path(relative)?;
        let mut probe = path.as_path();
        let locks = loop {
            match lock_parent(probe) {
                Ok(guards) => break guards,
                // A redirected parent is an out-of-workspace denial for native
                // callers, even when Windows refuses to open it as a directory.
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return Ok(None),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    probe = probe
                        .parent()
                        .filter(|p| *p != self.workspace_root)
                        .ok_or(NativeToolError::TargetChanged)?;
                }
                Err(e) => return Err(e.into()),
            }
        };
        let ancestor = probe.parent().ok_or(NativeToolError::TargetChanged)?;
        if fs::canonicalize(ancestor)? != ancestor {
            return Err(NativeToolError::TargetChanged);
        }
        #[cfg(unix)]
        let locks = {
            let mut pinned = locks;
            pinned.push(unix_fs::pin(ancestor)?);
            pinned
        };
        match fs::symlink_metadata(probe) {
            Ok(meta)
                if probe != path
                    || is_link(&meta)
                    || !(meta.is_file() || allow_directory && meta.is_dir())
                    || fs::canonicalize(probe)? != path =>
            {
                return Err(NativeToolError::TargetChanged);
            }
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        Ok(Some(EditTarget {
            ancestor: ancestor.to_owned(),
            path,
            _locks: locks,
        }))
    }

    // Apply the same component rules to missing leaves and working directories.
    // In particular, a drive-relative name must never replace the admitted root.
    pub(super) fn checked_workspace_path(
        &self,
        relative: &Path,
    ) -> Result<PathBuf, NativeToolError> {
        Self::workspace_path(&self.workspace_root, relative)
    }

    /// Lexical checks only, for projecting stored paths before any filesystem
    /// lookup. Opening a target still requires guarded_target.
    pub(super) fn workspace_path(root: &Path, relative: &Path) -> Result<PathBuf, NativeToolError> {
        let invalid = NativeToolError::InvalidInput("invalid workspace-relative path");
        let text = relative
            .to_str()
            .ok_or(NativeToolError::InvalidInput("path must be UTF-8"))?;
        if text.is_empty()
            || text.len() > 4096
            || text.ends_with(['/', '\\'])
            || text.chars().any(char::is_control)
            || text.contains([':', '*', '?', '"', '<', '>', '|'])
        {
            return Err(invalid);
        }
        let mut path = root.to_owned();
        for part in relative.components() {
            if part == Component::CurDir {
                continue;
            }
            let Component::Normal(name) = part else {
                return Err(invalid);
            };
            let name = name
                .to_str()
                .ok_or(NativeToolError::InvalidInput("invalid path component"))?;
            let stem = name
                .split('.')
                .next()
                .unwrap_or_default()
                .trim_end()
                .to_ascii_uppercase();
            if git_metadata(part.as_os_str())
                || name.ends_with(['.', ' '])
                || name.contains(['/', '\\'])
                || name.encode_utf16().count() > 255
                || matches!(
                    stem.as_str(),
                    "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
                )
                || ["COM", "LPT"].iter().any(|prefix| {
                    stem.strip_prefix(prefix)
                        .is_some_and(|s| s.chars().count() == 1 && "0123456789¹²³".contains(s))
                })
            {
                return Err(invalid);
            }
            path.push(name);
        }
        if path == root || !path.starts_with(root) || path.ancestors().take(257).count() > 256 {
            return Err(invalid);
        }
        Ok(path)
    }

    /// Compatibility entry point for byte-oriented native callers.
    pub fn write_file(
        &mut self,
        context: &NativeToolContext<'_>,
        path: &Path,
        bytes: &[u8],
    ) -> Result<NativeToolResult, NativeToolError> {
        self.write_file_with_overwrite(context, path, bytes, true)
    }

    pub fn create_file(
        &mut self,
        context: &NativeToolContext<'_>,
        path: &Path,
        bytes: &[u8],
    ) -> Result<NativeToolResult, NativeToolError> {
        self.write_file_with_overwrite(context, path, bytes, false)
    }

    pub fn write_file_with_overwrite(
        &mut self,
        context: &NativeToolContext<'_>,
        path: &Path,
        content: impl AsRef<[u8]>,
        overwrite: bool,
    ) -> Result<NativeToolResult, NativeToolError> {
        let _workspace = self.guard_mutation(context)?;
        let bytes = content.as_ref();
        if bytes.len() as u64 > MAX_EDIT_BYTES {
            return Err(NativeToolError::InvalidInput(
                "native writes are limited to 16 MiB",
            ));
        }
        let Some(edit) = self.edit_target(path)? else {
            return Ok(NativeToolResult::Denied {
                reason: PermissionReason::OutsideWorkspace,
            });
        };
        let baseline = edit.capture(self)?;
        if baseline.exists && !overwrite {
            return Err(NativeToolError::InvalidInput(
                "create_file target already exists",
            ));
        }
        let mut identity = Vec::with_capacity(52);
        identity.extend_from_slice(if overwrite {
            b"write_file"
        } else {
            b"create_file"
        });
        identity.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        identity.extend_from_slice(blake3::hash(bytes).as_bytes());
        self.write_captured(
            context,
            &edit,
            baseline,
            bytes,
            NativeToolKind::WriteFile,
            &identity,
        )
    }

    /// Match exact UTF-8 substrings, without newline conversion or partial edits.
    pub fn replace_in_file(
        &mut self,
        context: &NativeToolContext<'_>,
        path: &Path,
        old_text: &str,
        new_text: &str,
        expected_replacements: Option<usize>,
    ) -> Result<NativeToolResult, NativeToolError> {
        let _workspace = self.guard_mutation(context)?;
        let expected = expected_replacements.unwrap_or(1);
        if !(1..=MAX_REPLACEMENTS).contains(&expected)
            || old_text.is_empty()
            || old_text.len().max(new_text.len()) as u64 > MAX_EDIT_BYTES
        {
            return Err(NativeToolError::InvalidInput(
                "expected nonempty old_text, 1..=4096 replacements and at most 16 MiB per input",
            ));
        }
        let Some(edit) = self.edit_target(path)? else {
            return Ok(NativeToolResult::Denied {
                reason: PermissionReason::OutsideWorkspace,
            });
        };
        let baseline = edit.capture(self)?;
        if !baseline.exists {
            return Err(NativeToolError::InvalidInput(
                "replace_in_file requires an existing file",
            ));
        }
        let original = std::str::from_utf8(&baseline.bytes)
            .map_err(|_| NativeToolError::InvalidInput("replace_in_file target is not UTF-8"))?;
        context.check_active()?;
        let mut count = 0_usize;
        for _ in original.matches(old_text) {
            count += 1;
            if count.is_multiple_of(4096) {
                context.check_active()?;
            }
        }
        context.check_active()?;
        if count == 0 {
            return Err(NativeToolError::PatchMismatch(
                self.missing_text(context, &edit.path, original, old_text, expected)?,
            ));
        }
        if count != expected {
            return Err(NativeToolError::PatchMismatch(mismatch(
                context, original, old_text, expected, count,
            )?));
        }
        let retained = original.len() - count * old_text.len();
        if new_text.len() > (MAX_EDIT_BYTES as usize - retained) / count {
            return Err(NativeToolError::InvalidInput(
                "replacement would exceed 16 MiB",
            ));
        }
        let updated = original.replace(old_text, new_text);
        let (added, removed) = hunk_sizes(original, &updated);
        let mut identity = blake3::Hasher::new();
        identity.update(&(expected as u64).to_le_bytes());
        identity.update(blake3::hash(old_text.as_bytes()).as_bytes());
        identity.update(blake3::hash(new_text.as_bytes()).as_bytes());
        let result = self.write_captured(
            context,
            &edit,
            baseline,
            updated.as_bytes(),
            NativeToolKind::ReplaceInFile,
            identity.finalize().as_bytes(),
        )?;
        if let NativeToolResult::Completed { snapshot_id, .. } = result {
            let relative = edit
                .path
                .strip_prefix(&self.workspace_root)
                .map_err(|_| NativeToolError::TargetChanged)?;
            return Ok(NativeToolResult::Completed {
                output: format!(
                    "Replaced {count} occurrence(s) in {} (+{added} -{removed})",
                    relative.to_string_lossy().replace('\\', "/")
                ),
                snapshot_id,
            });
        }
        Ok(result)
    }
}

// Match the journal's single unified hunk, including unterminated last lines.
fn hunk_sizes(before: &str, after: &str) -> (usize, usize) {
    let prefix: usize = before
        .split_inclusive('\n')
        .zip(after.split_inclusive('\n'))
        .take_while(|(a, b)| a == b)
        .map(|(line, _)| line.len())
        .sum();
    let (left, right) = (&before[prefix..], &after[prefix..]);
    let suffix: usize = left
        .split_inclusive('\n')
        .rev()
        .zip(right.split_inclusive('\n').rev())
        .take_while(|(a, b)| a == b)
        .map(|(line, _)| line.len())
        .sum();
    let changed = |text: &str| text[..text.len() - suffix].split_inclusive('\n').count();
    (changed(right), changed(left))
}

impl NativeTools {
    fn missing_text(
        &self,
        context: &NativeToolContext<'_>,
        path: &Path,
        text: &str,
        old: &str,
        expected: usize,
    ) -> Result<String, NativeToolError> {
        let mut lines = 0_usize;
        for _ in text.lines() {
            if lines.is_multiple_of(1024) {
                context.check_active()?;
            }
            lines += 1;
        }
        let mut message =
            format!("old_text not found (0 matches, expected {expected}, file has {lines} lines).");
        context.check_active()?;
        if old.contains('\n')
            && (old.contains("\r\n") || text.contains("\r\n"))
            && normalize_crlf(context, text)?.contains(normalize_crlf(context, old)?.as_ref())
        {
            context.check_active()?;
            message.push_str(" Check CRLF/LF line endings. The text matches after normalization.");
            return Ok(message);
        }
        context.check_active()?;
        // Matching precedes write authorization. Only preview the guarded
        // baseline if an independent workspace read needs no approval.
        let operation = PermissionOperation::new(
            OperationClass::ReadOnly,
            vec![path.to_owned()],
            false,
            context.bind(NativeToolKind::ReadLines, b"replace_in_file preview"),
        );
        if evaluate_permission(&self.permission_context(context), &operation).action
            != PermissionAction::Allow
        {
            return Ok(message);
        }
        if let Some(hit) = locate_text(context, text, old)? {
            let reason = if hit.trimmed {
                "Matches ignoring indentation/whitespace"
            } else {
                "Closest anchor suggests a match"
            };
            message.push_str(&format!(" {reason} starting at line {}.", hit.start));
            append_preview(context, &mut message, text, old, hit)?;
        }
        context.check_active()?;
        Ok(message)
    }
}

// Only used for diagnostics. Borrow unchanged input and check cancellation
// even when there are millions of CRLF pairs to normalize.
fn normalize_crlf<'a>(
    context: &NativeToolContext<'_>,
    text: &'a str,
) -> Result<Cow<'a, str>, NativeToolError> {
    let Some((first, rest)) = text.split_once("\r\n") else {
        return Ok(Cow::Borrowed(text));
    };
    let mut normalized = String::with_capacity(text.len());
    normalized.push_str(first);
    for (index, part) in rest.split("\r\n").enumerate() {
        if index.is_multiple_of(4096) {
            context.check_active()?;
        }
        normalized.push('\n');
        normalized.push_str(part);
    }
    Ok(Cow::Owned(normalized))
}

struct TextHint {
    start: usize,
    center: usize,
    trimmed: bool,
}

fn locate_text(
    context: &NativeToolContext<'_>,
    text: &str,
    old: &str,
) -> Result<Option<TextHint>, NativeToolError> {
    // Bound auxiliary storage even for millions of very short lines. Longer
    // requests can still yield an anchor, never a partial whitespace match.
    const MAX_PATTERN_LINES: usize = 4096;
    let mut pattern = Vec::new();
    for (index, line) in old.lines().take(MAX_PATTERN_LINES + 1).enumerate() {
        if index.is_multiple_of(256) {
            context.check_active()?;
        }
        pattern.push(line.trim());
    }
    if pattern.iter().all(|line| line.is_empty()) {
        return Ok(None);
    }
    // Prefer long, distinct lines over repeated boilerplate or bare braces.
    let mut anchors: Vec<usize> = Vec::with_capacity(4);
    for (i, &line) in pattern.iter().enumerate() {
        if i.is_multiple_of(256) {
            context.check_active()?;
        }
        if !line.contains(char::is_alphanumeric) || anchors.iter().any(|&j| pattern[j] == line) {
            continue;
        }
        let rank = anchors.partition_point(|&j| pattern[j].len() >= line.len());
        anchors.insert(rank, i);
        anchors.truncate(3);
    }

    // KMP over trimmed lines avoids rescanning overlapping blocks, e.g.
    // thousands of identical lines followed by one changed line.
    let mut prefix = vec![0; pattern.len()];
    let advance = |mut matched: usize, line: &str, prefix: &[usize]| {
        while matched > 0 && pattern[matched] != line {
            matched = prefix[matched - 1];
        }
        matched + usize::from(pattern[matched] == line)
    };
    for i in 1..pattern.len() {
        if i % 256 == 0 {
            context.check_active()?;
        }
        prefix[i] = advance(prefix[i - 1], pattern[i], &prefix);
    }

    let mut matched = 0;
    let mut best = None;
    let mut previous = None;
    let mut lines = text.lines().map(str::trim).peekable();
    let mut number = 0_usize;
    while let Some(line) = lines.next() {
        if number.is_multiple_of(256) {
            context.check_active()?;
        }
        number += 1;
        if pattern.len() <= MAX_PATTERN_LINES {
            matched = advance(matched, line, &prefix);
            if matched == pattern.len() {
                let start = number + 1 - matched;
                return Ok(Some(TextHint {
                    start,
                    center: start,
                    trimmed: true,
                }));
            }
        }
        if line.is_empty() {
            previous = Some(line);
            continue;
        }
        for &i in &anchors {
            let Some(similarity) = anchor_similarity(pattern[i], line) else {
                continue;
            };
            let before = i > 0 && previous == Some(pattern[i - 1]);
            let after = lines
                .peek()
                .is_some_and(|next| Some(next) == pattern.get(i + 1));
            let score = (
                similarity,
                pattern[i].len(),
                u8::from(before) + u8::from(after),
            );
            if best.as_ref().is_none_or(|(last, _)| score > *last) {
                best = Some((
                    score,
                    TextHint {
                        start: number.saturating_sub(i).max(1),
                        center: number,
                        trimmed: false,
                    },
                ));
            }
        }
        previous = Some(line);
    }
    Ok(best.map(|(_, hit)| hit))
}

// Common ends also locate single-line edits without an edit-distance matrix.
fn anchor_similarity(anchor: &str, line: &str) -> Option<usize> {
    if anchor == line {
        return Some(100);
    }
    let len = anchor.len().max(line.len());
    if len > MAX_HINT_LINE_BYTES || anchor.len().min(line.len()) * 2 < len {
        return None;
    }
    let prefix = anchor
        .bytes()
        .zip(line.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let suffix = anchor
        .bytes()
        .rev()
        .zip(line.bytes().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let common = (prefix + suffix).min(anchor.len().min(line.len()));
    (common >= 4 && common * 2 >= len).then(|| 100 * common / len)
}

fn append_preview(
    context: &NativeToolContext<'_>,
    message: &mut String,
    text: &str,
    old: &str,
    hit: TextHint,
) -> Result<(), NativeToolError> {
    let budget = MAX_MISMATCH_BYTES.saturating_sub(message.len()) / 3;
    let mut expected = old.lines().peekable();
    let mut lines = text.lines().enumerate();
    let mut previous = None;
    while let Some((index, line)) = lines.next() {
        if index.is_multiple_of(256) {
            context.check_active()?;
        }
        // For a trimmed block, show the first actual whitespace difference,
        // even if it lies well after the start of the block.
        if index + 1 < hit.center
            || (hit.trimmed && expected.next() == Some(line) && expected.peek().is_some())
        {
            previous = Some((index, line));
            continue;
        }
        for (i, raw) in [previous, Some((index, line)), lines.next()]
            .into_iter()
            .flatten()
        {
            context.check_active()?;
            let label = format!("\n{}: ", i + 1);
            let limit = budget.saturating_sub(label.len());
            if limit < '…'.len_utf8() {
                break;
            }
            let mut safe = preview_line(raw);
            if safe.len() > limit {
                safe.truncate(safe.floor_char_boundary(limit - '…'.len_utf8()));
                safe.push('…');
            }
            message.push_str(&label);
            message.push_str(&safe.replace(
                |c: char| (c.is_control() && c != '\t') || matches!(c, '\u{2028}' | '\u{2029}'),
                " ",
            ));
        }
        break;
    }
    Ok(())
}

fn preview_line(line: &str) -> String {
    // Redact before clipping so a sensitive marker beyond the cut still
    // hides the whole line. Never allocate a preview for a huge line.
    let line = if line.len() > MAX_HINT_LINE_BYTES {
        "[oversized line omitted]"
    } else {
        line
    };
    let safe = crate::stop_hook::redact_line(line);
    let lower = safe.to_ascii_lowercase();
    if [
        concat!("to", "ken"),
        concat!("pass", "wd"),
        concat!("private", " key"),
        concat!("api", " key"),
        concat!("access", "key"),
    ]
    .iter()
    .any(|marker| lower.contains(marker))
    {
        "[redacted sensitive output]".to_owned()
    } else {
        safe
    }
}

fn mismatch(
    context: &NativeToolContext<'_>,
    text: &str,
    old: &str,
    expected: usize,
    count: usize,
) -> Result<String, NativeToolError> {
    let mut message = format!("expected {expected} replacements, found {count} matches on lines ");
    if count > MAX_REPLACEMENTS && !text.contains('\n') {
        // The exact count already gives us the only run on a single line.
        context.check_active()?;
        return Ok(format!("{message}1 (x{count})"));
    }
    let (mut previous, mut line) = (0, 1_usize);
    // Compress dense runs, but stop listing sparse positions once the next
    // whole entry won't fit. The match count above is always exact.
    let mut run = None;
    let mut emit = |(first, last, copies): (usize, usize, usize)| {
        let entry = if copies > 1 {
            format!("{first} (x{copies})")
        } else if first != last {
            format!("{first}-{last}")
        } else {
            first.to_string()
        };
        let separator = if message.ends_with(' ') { "" } else { ", " };
        if message.len() + separator.len() + entry.len() + ", …".len() > MAX_MISMATCH_BYTES {
            message.push_str(", …");
            return false;
        }
        message.push_str(separator);
        message.push_str(&entry);
        true
    };
    for (index, (start, _)) in text.match_indices(old).enumerate() {
        if index.is_multiple_of(4096) {
            context.check_active()?;
        }
        for chunk in text.as_bytes()[previous..start].chunks(64 * 1024) {
            if chunk.len() == 64 * 1024 {
                context.check_active()?;
            }
            line += chunk.iter().filter(|&&b| b == b'\n').count();
        }
        previous = start;
        if let Some((first, last, copies)) = run {
            if count > MAX_REPLACEMENTS {
                if line == first {
                    run = Some((first, last, copies + 1));
                    continue;
                }
                if copies == 1 && line == last + 1 {
                    run = Some((first, line, 1));
                    continue;
                }
            }
            if !emit((first, last, copies)) {
                run = None;
                break;
            }
        }
        run = Some((line, line, 1));
    }
    if let Some(last) = run {
        emit(last);
    }
    context.check_active()?;
    Ok(message)
}

impl EditTarget {
    fn missing_parent(&self) -> Option<&Path> {
        self.path
            .parent()?
            .ancestors()
            .find(|path| path.parent() == Some(&self.ancestor))
    }

    pub(super) fn bind_parent(&self, material: &mut Vec<u8>) -> Result<(), NativeToolError> {
        // A grant for a missing leaf must not follow a newly substituted parent.
        #[cfg(any(windows, unix))]
        let file = self._locks.last().ok_or(NativeToolError::TargetChanged)?;
        #[cfg(not(any(windows, unix)))]
        let file = &File::open(&self.ancestor)?;
        material.extend_from_slice(&file_identity(file)?);
        material.extend_from_slice(self.ancestor.as_os_str().as_encoded_bytes());
        Ok(())
    }

    pub(super) fn capture(&self, tools: &NativeTools) -> Result<FileState, NativeToolError> {
        #[cfg(unix)]
        self.pinned_parent(&[], &self.ancestor)?;
        if self.missing_parent().is_some() {
            Ok(FileState::default())
        } else {
            tools.capture_file(&self.path)
        }
    }

    // POSIX directory descriptors survive a rename. Reject a changed binding
    // and use the retained descriptor for the operation itself.
    #[cfg(unix)]
    fn pinned_parent<'a>(
        &'a self,
        parents: &'a [File],
        path: &Path,
    ) -> Result<&'a File, NativeToolError> {
        let parent = parents
            .last()
            .or_else(|| self._locks.last())
            .ok_or(NativeToolError::TargetChanged)?;
        if file_identity(&unix_fs::pin(path)?)? != file_identity(parent)? {
            return Err(NativeToolError::TargetChanged);
        }
        Ok(parent)
    }

    #[cfg(unix)]
    fn name(&self) -> Result<&std::ffi::OsStr, NativeToolError> {
        self.path.file_name().ok_or(NativeToolError::TargetChanged)
    }

    #[cfg(unix)]
    pub(super) fn open_for_delete(&self) -> Result<File, NativeToolError> {
        let parent = self.pinned_parent(&[], &self.ancestor)?;
        Ok(unix_fs::open_file(parent, self.name()?, false)?)
    }

    #[cfg(unix)]
    pub(super) fn discard(&self, file: &File) -> Result<(), NativeToolError> {
        let parent = self.pinned_parent(&[], &self.ancestor)?;
        require_single_link(file)?;
        if file_identity(&unix_fs::open_file(parent, self.name()?, false)?)? != file_identity(file)?
        {
            return Err(NativeToolError::TargetChanged);
        }
        unix_fs::remove(parent, self.name()?)?;
        Ok(())
    }

    pub(super) fn verify(
        &self,
        tools: &NativeTools,
        baseline: &FileState,
    ) -> Result<Option<File>, NativeToolError> {
        #[cfg(windows)]
        if baseline.exists {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
            // Capture used open_regular. Upgrade to exclusive sharing and
            // verify the new handle against that capture before using a grant.
            let mut file = File::options()
                .read(true)
                .write(true)
                .share_mode(0)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&self.path)?;
            let meta = file.metadata()?;
            if !meta.is_file() || is_link(&meta) {
                return Err(NativeToolError::TargetChanged);
            }
            verify_edit_handle(&mut file, baseline)?;
            return Ok(Some(file));
        }
        if let Some(missing) = self.missing_parent() {
            match fs::symlink_metadata(missing) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                _ => return Err(NativeToolError::TargetChanged),
            }
        } else {
            tools.verify_current_file(&self.path, baseline)?;
        }
        Ok(None)
    }

    fn create_parents(
        &self,
        check_active: &dyn Fn() -> Result<(), NativeToolError>,
    ) -> Result<Vec<File>, NativeToolError> {
        let parent = self.path.parent().ok_or(NativeToolError::TargetChanged)?;
        #[cfg(not(windows))]
        let mut current = self.ancestor.to_owned();
        let mut guards = Vec::new();
        for part in parent
            .strip_prefix(&self.ancestor)
            .map_err(|_| NativeToolError::TargetChanged)?
            .components()
        {
            check_active()?;
            #[cfg(windows)]
            {
                // Create exactly one component relative to the pinned parent.
                // Keep the creation handle, with no create/reopen interval.
                let parent = guards
                    .last()
                    .or_else(|| self._locks.last())
                    .ok_or(NativeToolError::TargetChanged)?;
                let name = part
                    .as_os_str()
                    .to_str()
                    .ok_or(NativeToolError::TargetChanged)?;
                let directory = arcforge_platform_fs::create_stage_directory(parent, name)?;
                let meta = directory.metadata()?;
                if !meta.is_dir() || is_link(&meta) {
                    return Err(NativeToolError::TargetChanged);
                }
                guards.push(directory);
            }
            #[cfg(unix)]
            {
                let dir = self.pinned_parent(&guards, &current)?;
                let child = unix_fs::create_directory(dir, part.as_os_str())?;
                guards.push(child);
                current.push(part);
            }
            #[cfg(not(any(windows, unix)))]
            {
                current.push(part);
                fs::create_dir(&current)?;
                guards = lock_directories(&current)?;
            }
        }
        Ok(guards)
    }

    #[cfg(windows)]
    pub(super) fn publish(
        &self,
        check_active: &dyn Fn() -> Result<(), NativeToolError>,
        baseline: &FileState,
        bytes: &[u8],
        locked: Option<File>,
    ) -> Result<PublishedEdit, NativeToolError> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            DELETE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
        };

        if baseline.exists {
            let mut file = locked.ok_or(NativeToolError::TargetChanged)?;
            let id = baseline.identity.ok_or(NativeToolError::TargetChanged)?;
            require_single_link(&file)?;
            check_active()?;
            // A rename over this exclusive handle is forbidden on Windows.
            // Never unlock and look up the destination again. Existing files
            // retain their identity and ACL, and no reader sees partial bytes.
            if let Err(error) = write_image(&mut file, bytes) {
                write_image(&mut file, &baseline.bytes).map_err(|restore| {
                    io::Error::other(format!(
                        "edit failed ({error}), rollback failed ({restore})"
                    ))
                })?;
                return Err(error.into());
            }
            require_single_link(&file)?;
            return Ok(PublishedEdit::new(file, id, bytes, Vec::new()));
        }

        let parents = self.create_parents(check_active)?;
        let parent = parents
            .last()
            .or_else(|| self._locks.last())
            .ok_or(NativeToolError::TargetChanged)?;
        let name = self
            .path
            .file_name()
            .ok_or(NativeToolError::TargetChanged)?;
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|_| io::Error::other("edit nonce unavailable"))?;
        let stage = self
            .path
            .with_file_name(format!(".flint-{:032x}.tmp", u128::from_le_bytes(random)));
        // The staged file stays pinned. Both no-clobber publication and
        // failure cleanup use this handle without reopening its temporary name.
        let mut file = open_regular(
            File::options()
                .create_new(true)
                .access_mode(FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE),
            &stage,
        )?;
        let publish = (|| -> Result<_, NativeToolError> {
            for chunk in bytes.chunks(256 * 1024) {
                check_active()?;
                file.write_all(chunk)?;
            }
            file.sync_all()?;
            require_single_link(&file)?;
            let id = file_identity(&file)?;
            check_active()?;
            arcforge_platform_fs::publish_open_file(&file, parent, name)?;
            Ok(id)
        })();
        let id = match publish {
            Ok(id) => id,
            Err(error) => {
                arcforge_platform_fs::discard_open_file(&file)?;
                return Err(error);
            }
        };
        require_single_link(&file)?;
        if !same_file_path(&self.path, &file)? {
            return Err(NativeToolError::TargetChanged);
        }
        Ok(PublishedEdit::new(file, id, bytes, parents))
    }

    #[cfg(not(windows))]
    pub(super) fn publish(
        &self,
        check_active: &dyn Fn() -> Result<(), NativeToolError>,
        baseline: &FileState,
        bytes: &[u8],
        _locked: Option<File>,
    ) -> Result<PublishedEdit, NativeToolError> {
        let parents = self.create_parents(check_active)?;
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|_| io::Error::other("edit nonce unavailable"))?;
        let stage = self
            .path
            .with_file_name(format!(".flint-{:032x}.tmp", u128::from_le_bytes(random)));
        #[cfg(unix)]
        let (parent, stage_name, target_name) = (
            self.pinned_parent(
                &parents,
                self.path.parent().ok_or(NativeToolError::TargetChanged)?,
            )?,
            stage.file_name().ok_or(NativeToolError::TargetChanged)?,
            self.name()?,
        );
        #[cfg(unix)]
        let mut file = unix_fs::create_stage(parent, stage_name)?;
        #[cfg(not(unix))]
        let mut file = open_regular(File::options().create_new(true).write(true), &stage)?;
        let id = file_identity(&file)?;
        let prepared = (|| -> Result<(), NativeToolError> {
            for chunk in bytes.chunks(256 * 1024) {
                check_active()?;
                file.write_all(chunk)?;
            }
            if let Some(metadata) = &baseline.metadata {
                file.set_permissions(metadata.permissions())?;
            }
            file.sync_all()?;
            check_active()?;
            require_single_link(&file)?;
            if !same_file_path(&stage, &file)? {
                return Err(NativeToolError::TargetChanged);
            }
            if baseline.exists {
                // Demand the same access as the original guarded in-place
                // writer. A writable directory alone does not grant edits.
                #[cfg(unix)]
                let mut target = unix_fs::open_file(parent, target_name, true)?;
                #[cfg(not(unix))]
                let mut target = open_regular(File::options().read(true).write(true), &self.path)?;
                verify_edit_handle(&mut target, baseline)?;
                if !same_file_path(&self.path, &target)? {
                    return Err(NativeToolError::TargetChanged);
                }
            }
            #[cfg(unix)]
            {
                self.pinned_parent(
                    &parents,
                    self.path.parent().ok_or(NativeToolError::TargetChanged)?,
                )?;
                if file_identity(&unix_fs::open_file(parent, stage_name, false)?)? != id {
                    return Err(NativeToolError::TargetChanged);
                }
            }
            Ok(())
        })();
        let published = prepared.and_then(|()| {
            #[cfg(unix)]
            unix_fs::publish(parent, stage_name, target_name, baseline.exists)?;
            #[cfg(not(unix))]
            if baseline.exists {
                fs::rename(&stage, &self.path)?;
            } else {
                // Linking publishes the entire synced file and atomically
                // refuses an existing name, including a racing symlink.
                fs::hard_link(&stage, &self.path)?;
            }
            Ok(())
        });
        if !baseline.exists || published.is_err() {
            #[cfg(unix)]
            {
                if file_identity(&unix_fs::open_file(parent, stage_name, false)?)? != id {
                    return Err(NativeToolError::TargetChanged);
                }
                unix_fs::remove(parent, stage_name)?;
            }
            #[cfg(not(unix))]
            remove_stage(&stage, id)?;
        }
        published?;
        #[cfg(unix)]
        let installed = unix_fs::open_file(parent, target_name, false)?;
        #[cfg(not(unix))]
        let installed = open_regular(File::options().read(true), &self.path)?;
        require_single_link(&installed)?;
        if file_identity(&installed)? != id || !same_file_path(&self.path, &installed)? {
            return Err(NativeToolError::TargetChanged);
        }
        Ok(PublishedEdit::new(installed, id, bytes, parents))
    }
}

#[cfg(not(any(unix, windows)))]
fn remove_stage(stage: &Path, id: [u8; 32]) -> Result<(), NativeToolError> {
    let file = open_regular(File::options().read(true), stage)?;
    if file_identity(&file)? != id {
        return Err(NativeToolError::TargetChanged);
    }
    fs::remove_file(stage)?;
    Ok(())
}

#[cfg(all(test, windows))]
#[test]
fn edit_and_shell_publication_preserves_a_competing_create()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("work");
    fs::create_dir(&root)?;
    let tools = NativeTools::open(&root, History::open(&temp.path().join("store"))?)?;
    let context = NativeToolContext {
        session_id: "session",
        task_id: "task",
        turn_id: "turn",
        call_id: "create",
        mode: AgentMode::SandboxAuto,
        plan_approved: false,
        approved_plan_scope: &[],
        can_intercept_effects: true,
        approval_request_id: None,
        now_ms: 100,
        deadline: Instant::now() + Duration::from_secs(5),
        cancellation: NativeToolCancellationToken::default(),
    };
    // Exercise the publication primitive at the exact boundary after
    // preflight. The race does not depend on thread scheduling.
    let edit = tools
        .edit_target(Path::new("new.txt"))?
        .ok_or("missing target")?;
    let state = edit.capture(&tools)?;
    let guard = edit.verify(&tools, &state)?;
    fs::write(&edit.path, b"competing")?;
    assert!(
        edit.publish(&|| context.check_active(), &state, b"requested", guard)
            .is_err()
    );
    assert_eq!(fs::read(&edit.path)?, b"competing");
    assert_eq!(fs::read_dir(&root)?.count(), 1);
    Ok(())
}
