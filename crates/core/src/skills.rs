//! Local SKILL.md discovery. Callers opt into user skills by passing the
//! user's skills directory explicitly. Never consult the process home directory.
use crate::workspace_index::{guarded_root, is_link, open_local_file, protected_name};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, BufRead, BufReader, Read},
    path::Path,
};

const MAX_BYTES: u64 = 64 * 1024;
const MAX_CANDIDATES: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillSource {
    Workspace,
    User,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillMeta {
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
    pub triggers: Vec<String>,
    pub source: SkillSource,
    /// Exactly "<folder>/SKILL.md" relative to this source's skills directory.
    pub relative_path: String,
    /// Entire file, including the frontmatter.
    pub size_bytes: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum SkillError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("invalid skill path or unavailable source")]
    InvalidPath,
    #[error("skill exceeds 64 KiB")]
    TooLarge,
    #[error("skill is not UTF-8")]
    InvalidUtf8,
    #[error("invalid skill frontmatter: {0}")]
    InvalidFrontmatter(&'static str),
    #[error("skill discovery stopped at 128 entries")]
    ScanLimit,
    #[error("a higher priority skill has the same name")]
    Shadowed,
}

#[derive(Debug)]
pub struct SkillDiagnostic {
    pub source: SkillSource,
    /// None for errors concerning the whole source or an unrepresentable name.
    pub relative_path: Option<String>,
    pub error: SkillError,
}

#[derive(Debug, Default)]
pub struct SkillDiscovery {
    pub skills: Vec<SkillMeta>,
    pub diagnostics: Vec<SkillDiagnostic>,
}

use SkillError::InvalidFrontmatter as Invalid;

fn folder_name(relative: &str) -> Result<&str, SkillError> {
    let name = relative
        .strip_suffix("/SKILL.md")
        .ok_or(SkillError::InvalidPath)?;
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name.contains(['/', '\\', ':'])
        || name.chars().any(char::is_control)
        || protected_name(name)
    {
        return Err(SkillError::InvalidPath);
    }
    Ok(name)
}

/// Scan workspace first, then the optional user directory. The budget includes
/// malformed entries. Within a source the first folder in lexical order wins.
/// Only the header is decoded here; invalid body UTF-8 is reported at load time.
pub fn discover_skills(
    workspace_root: &Path,
    user_skills_dir: Option<&Path>,
) -> Result<SkillDiscovery, SkillError> {
    let (workspace, _guards) = guarded_root(workspace_root)?;
    let local = workspace.join(".flint").join("skills");
    discover_sources(Some(&local), user_skills_dir)
}

/// A chat without a project must not scan the process working directory.
pub fn discover_user_skills(user_skills_dir: &Path) -> Result<SkillDiscovery, SkillError> {
    discover_sources(None, Some(user_skills_dir))
}

fn discover_sources(
    local: Option<&Path>,
    user_skills_dir: Option<&Path>,
) -> Result<SkillDiscovery, SkillError> {
    let mut skills = BTreeMap::new();
    let mut diagnostics = Vec::new();
    let mut remaining = MAX_CANDIDATES;
    for (source, dir) in [
        (SkillSource::Workspace, local),
        (SkillSource::User, user_skills_dir),
    ] {
        let Some(dir) = dir else { continue };
        let diagnostic = |relative_path, error| SkillDiagnostic {
            source,
            relative_path,
            error,
        };
        let (root, _locks) = match guarded_root(dir) {
            Ok(root) => root,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => {
                diagnostics.push(diagnostic(None, e.into()));
                continue;
            }
        };
        let entries = match fs::read_dir(&root) {
            Ok(entries) => entries,
            Err(e) => {
                diagnostics.push(diagnostic(None, e.into()));
                continue;
            }
        };
        let mut candidates = Vec::new();
        let mut truncated = false;
        for entry in entries {
            if remaining == 0 {
                diagnostics.push(diagnostic(None, SkillError::ScanLimit));
                truncated = true;
                break;
            }
            remaining -= 1;
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    diagnostics.push(diagnostic(None, e.into()));
                    continue;
                }
            };
            let Ok(name) = entry.file_name().into_string() else {
                diagnostics.push(diagnostic(None, SkillError::InvalidPath));
                continue;
            };
            let relative = format!("{name}/SKILL.md");
            match entry.metadata() {
                Ok(meta) if is_link(&meta) => {
                    diagnostics.push(diagnostic(Some(relative), SkillError::InvalidPath))
                }
                Ok(meta) if meta.is_dir() => candidates.push(relative),
                Ok(_) => {}
                Err(e) => diagnostics.push(diagnostic(Some(relative), e.into())),
            }
        }
        candidates.sort_unstable();
        for relative in candidates {
            match read_skill(&root, source, &relative, false) {
                Ok((meta, _)) if skills.contains_key(&meta.name) => {
                    diagnostics.push(diagnostic(Some(relative), SkillError::Shadowed));
                }
                Ok((meta, _)) => {
                    skills.insert(meta.name.clone(), meta);
                }
                // A directory without a SKILL.md isn't a skill.
                Err(SkillError::Io(e)) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => diagnostics.push(diagnostic(Some(relative), e)),
            }
        }
        if truncated {
            break;
        }
    }
    Ok(SkillDiscovery {
        skills: skills.into_values().collect(),
        diagnostics,
    })
}

/// Reopen and validate the requested source and identifier, returning Markdown
/// after the closing delimiter with its original whitespace and line endings.
pub fn load_skill_body(
    workspace_root: &Path,
    user_skills_dir: Option<&Path>,
    source: SkillSource,
    relative_path: &str,
) -> Result<String, SkillError> {
    Ok(load_skill(workspace_root, user_skills_dir, source, relative_path)?.1)
}

/// Check the header from the same open file as the body. A catalog entry
/// cannot silently turn into another skill between selection and use.
pub fn load_discovered_skill(
    workspace_root: &Path,
    user_skills_dir: Option<&Path>,
    expected: &SkillMeta,
) -> Result<String, SkillError> {
    let (actual, body) = load_skill(
        workspace_root,
        user_skills_dir,
        expected.source,
        &expected.relative_path,
    )?;
    if &actual != expected {
        return Err(SkillError::InvalidPath);
    }
    Ok(body)
}

fn load_skill(
    workspace_root: &Path,
    user_skills_dir: Option<&Path>,
    source: SkillSource,
    relative_path: &str,
) -> Result<(SkillMeta, String), SkillError> {
    let (root, _guards) = match source {
        SkillSource::Workspace => {
            let (workspace, _locks) = guarded_root(workspace_root)?;
            guarded_root(&workspace.join(".flint").join("skills"))?
        }
        SkillSource::User => guarded_root(user_skills_dir.ok_or(SkillError::InvalidPath)?)?,
    };
    read_skill(&root, source, relative_path, true)
}

fn text_error(error: io::Error) -> SkillError {
    if error.kind() == io::ErrorKind::InvalidData {
        SkillError::InvalidUtf8
    } else {
        error.into()
    }
}

fn read_skill(
    root: &Path,
    source: SkillSource,
    relative: &str,
    body_requested: bool,
) -> Result<(SkillMeta, String), SkillError> {
    let (folder, _guards) = guarded_root(&root.join(folder_name(relative)?))?;
    let file = open_local_file(&folder.join("SKILL.md"))?;
    let size_bytes = file.metadata()?.len();
    if size_bytes > MAX_BYTES {
        return Err(SkillError::TooLarge);
    }
    // Bound the stream too, in case the file grows after metadata().
    let mut reader = BufReader::new(file.take(MAX_BYTES + 1));
    let mut line = String::new();
    reader.read_line(&mut line).map_err(text_error)?;
    if line.trim_start_matches('\u{feff}').trim_end() != "---" {
        return Err(Invalid("missing opening delimiter"));
    }
    let mut fields = Fields::default();
    loop {
        line.clear();
        if reader.read_line(&mut line).map_err(text_error)? == 0 {
            return Err(Invalid("missing closing delimiter"));
        }
        if line.trim_end() == "---" {
            break;
        }
        fields.parse_line(line.trim_end())?;
    }
    let meta = SkillMeta {
        name: fields.name.ok_or(Invalid("missing name"))?,
        description: fields.description.ok_or(Invalid("missing description"))?,
        tags: fields.tags.unwrap_or_default(),
        triggers: fields.triggers.unwrap_or_default(),
        source,
        relative_path: relative.to_owned(),
        size_bytes,
    };
    let mut body = String::new();
    if body_requested {
        reader.read_to_string(&mut body).map_err(text_error)?;
    }
    if reader.get_ref().limit() == 0 {
        return Err(SkillError::TooLarge);
    }
    Ok((meta, body))
}

// Deliberately small YAML subset: plain, single-quoted and JSON-quoted
// strings, inline lists and block sequences. No tags, aliases or nested maps.
#[derive(Default)]
struct Fields {
    name: Option<String>,
    description: Option<String>,
    tags: Option<Vec<String>>,
    triggers: Option<Vec<String>>,
    block: Option<List>,
}

#[derive(Clone, Copy)]
enum List {
    Tags,
    Triggers,
}

impl Fields {
    fn parse_line(&mut self, line: &str) -> Result<(), SkillError> {
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            return Ok(());
        }
        if let Some(item) = trimmed.strip_prefix("- ") {
            let items = match self.block {
                Some(List::Tags) => self.tags.as_mut(),
                Some(List::Triggers) => self.triggers.as_mut(),
                None => None,
            };
            items
                .ok_or(Invalid("unexpected list item"))?
                .push(scalar(item)?);
            return Ok(());
        }
        if trimmed != line {
            return Err(Invalid("unexpected indentation"));
        }
        self.block = None;
        let (key, value) = line
            .split_once(':')
            .ok_or(Invalid("expected key and value"))?;
        let value = value.trim_start();
        match key.trim_end() {
            "name" if self.name.is_none() => self.name = Some(scalar(value)?),
            "description" if self.description.is_none() => self.description = Some(scalar(value)?),
            "tags" | "triggers" => {
                let (field, list) = if key.trim_end() == "tags" {
                    (&mut self.tags, List::Tags)
                } else {
                    (&mut self.triggers, List::Triggers)
                };
                if field.is_some() {
                    return Err(Invalid("duplicate list"));
                }
                *field = Some(if value.is_empty() || value.starts_with('#') {
                    self.block = Some(list);
                    Vec::new()
                } else {
                    sequence(value)?
                });
            }
            _ => return Err(Invalid("unknown or duplicate field")),
        }
        Ok(())
    }
}

fn sequence(value: &str) -> Result<Vec<String>, SkillError> {
    let Some(mut rest) = value.strip_prefix('[') else {
        return Ok(vec![scalar(value)?]);
    };
    let mut items = Vec::new();
    loop {
        rest = rest.trim_start();
        if let Some(tail) = rest.strip_prefix(']') {
            check_tail(tail)?;
            return Ok(items);
        }
        let (item, tail) = take_string(rest, true)?;
        items.push(item);
        rest = tail.trim_start();
        if let Some(tail) = rest.strip_prefix(',') {
            rest = tail;
        } else if !rest.starts_with(']') {
            return Err(Invalid("expected comma or closing bracket"));
        }
    }
}

fn check_tail(tail: &str) -> Result<(), SkillError> {
    if tail.is_empty()
        || (tail.starts_with(char::is_whitespace) && tail.trim_start().starts_with('#'))
    {
        Ok(())
    } else {
        Err(Invalid("unexpected text after value"))
    }
}

fn scalar(value: &str) -> Result<String, SkillError> {
    let (text, tail) = take_string(value.trim_start(), false)?;
    check_tail(tail)?;
    Ok(text)
}

fn take_string(value: &str, inline: bool) -> Result<(String, &str), SkillError> {
    let (text, tail) = if value.starts_with('"') {
        let mut strings = serde_json::Deserializer::from_str(value).into_iter::<String>();
        let text = strings
            .next()
            .and_then(Result::ok)
            .ok_or(Invalid("invalid double quotes"))?;
        (text, &value[strings.byte_offset()..])
    } else if let Some(mut rest) = value.strip_prefix('\'') {
        let mut text = String::new();
        loop {
            let (part, tail) = rest
                .split_once('\'')
                .ok_or(Invalid("unclosed single quote"))?;
            text.push_str(part);
            if let Some(next) = tail.strip_prefix('\'') {
                text.push('\'');
                rest = next;
            } else {
                break (text, tail);
            }
        }
    } else {
        if value.starts_with(['[', ']', '{', '}', '!', '&', '*', '|', '>', '#']) {
            return Err(Invalid("unsupported scalar"));
        }
        // Search for comments only within this item, keeping long lists linear.
        let item = if inline {
            &value[..value.find([',', ']']).unwrap_or(value.len())]
        } else {
            value
        };
        let end = item.find(" #").unwrap_or(item.len());
        (value[..end].trim_end().to_owned(), &value[end..])
    };
    if text.trim().is_empty() || text.chars().any(char::is_control) {
        return Err(Invalid("expected nonempty single-line text"));
    }
    Ok((text, tail))
}
