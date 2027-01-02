use super::{Catalog, chat_number, field};
use crate::{
    ARGUMENT, Command, LocalHistoryClient, LocalIpcError, MISSING, Reply, Result, failure, line,
};
use flint_protocol::BackendError;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
};

const MAX_TAGS: usize = 8;

// Match the owner's Unicode whitespace and case rules. The owner still
// checks configured keys before accepting the complete replacement.
pub(super) fn normalize(value: &str) -> Option<String> {
    if value.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                    | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{feff}'
            )
    }) {
        return None;
    }
    let mut tag = String::new();
    for word in value.split_whitespace() {
        if !tag.is_empty() {
            tag.push(' ');
        }
        if tag.len() + word.len() > 24 * 4 {
            return None;
        }
        tag.push_str(word);
    }
    (!tag.is_empty()
        && !tag.starts_with("--")
        && tag != "-h"
        && tag.chars().count() <= 24
        && field(tag.clone()) == tag)
        .then_some(tag)
}

pub(super) fn display(tags: Vec<String>) -> Vec<String> {
    let mut tags: Vec<_> = tags.into_iter().map(field).collect();
    tags.sort_by_cached_key(|tag| tag.to_lowercase());
    tags
}

pub(super) fn label(tags: &[String]) -> String {
    if tags.is_empty() {
        "—".into()
    } else {
        tags.join(", ")
    }
}

pub(crate) struct Tag<'a> {
    id: &'a str,
    add: BTreeMap<String, String>,
    remove: BTreeSet<String>,
    clear: bool,
    json: bool,
}

pub(crate) fn parse_tag<'a>(id: &'a str, args: &[&str]) -> Option<Tag<'a>> {
    chat_number(id)?;
    let mut add = BTreeMap::new();
    let mut remove = BTreeSet::new();
    let (mut clear, mut json) = (false, false);
    let mut args = args.iter().copied().peekable();
    while let Some(flag) = args.next() {
        match flag {
            "--json" if !json => json = true,
            "--clear" if !clear && add.is_empty() && remove.is_empty() => clear = true,
            "--add" | "--remove" if !clear => {
                if args.peek().is_none_or(|s| s.starts_with("--")) {
                    return None;
                }
                while let Some(value) = args.next_if(|s| !s.starts_with("--")) {
                    let tag = normalize(value)?;
                    let key = tag.to_lowercase();
                    if flag == "--add" {
                        add.entry(key).or_insert(tag);
                    } else {
                        remove.insert(key);
                    }
                }
            }
            _ => return None,
        }
    }
    if add.len() > MAX_TAGS || add.keys().any(|key| remove.contains(key)) {
        return None;
    }
    Some(Tag {
        id,
        add,
        remove,
        clear,
        json,
    })
}

fn current(client: &mut LocalHistoryClient, id: &str) -> Result<Vec<String>> {
    for archived in [false, true] {
        let mut catalog = Catalog::new(archived);
        while let Some(page) = catalog.next(client)? {
            if let Some(chat) = page.sessions.into_iter().find(|chat| chat.session_id == id) {
                return chat.tags.ok_or_else(|| LocalIpcError::InvalidFrame.into());
            }
        }
    }
    Err(failure(
        MISSING,
        "会话不存在，请运行 flint sessions list 核对 ID（归档加 --archived）",
    ))
}

impl Tag<'_> {
    fn apply(self, previous: Vec<String>) -> Result<(Vec<String>, bool)> {
        if self.clear {
            // The catalog may hide tags that have since become sensitive.
            // An explicit clear must remove these even if none are visible.
            return Ok((Vec::new(), true));
        }
        let mut changed = false;
        let mut tags = BTreeMap::new();
        for tag in previous {
            let key = tag.to_lowercase();
            if self.remove.contains(&key) {
                changed = true;
            } else {
                tags.insert(key, tag);
            }
        }
        for (key, tag) in self.add {
            if let std::collections::btree_map::Entry::Vacant(entry) = tags.entry(key) {
                entry.insert(tag);
                changed = true;
            }
        }
        if tags.len() > MAX_TAGS {
            return Err(failure(ARGUMENT, "每个会话最多 8 个标签，请先移除多余标签"));
        }
        Ok((tags.into_values().collect(), changed))
    }
}

pub(crate) fn tag(
    client: &mut LocalHistoryClient,
    options: Tag<'_>,
    out: &mut dyn Write,
) -> Result<()> {
    let id = options.id;
    let json = options.json;
    let editing = !options.add.is_empty() || !options.remove.is_empty();
    let clear = options.clear;
    let (tags, changed) = options.apply(current(client, id)?)?;
    if changed {
        match client.command(&Command::SetSessionTags {
            session_id: id.into(),
            tags: tags.clone(),
        }) {
            Ok(Reply::Accepted {}) => {}
            Ok(_) => return Err(LocalIpcError::InvalidFrame.into()),
            Err(LocalIpcError::Backend(BackendError::Rejected { reason }))
                if reason.starts_with("标签") =>
            {
                return Err(failure(ARGUMENT, "标签无效或包含敏感内容，请检查后重试"));
            }
            Err(error) => return Err(error.into()),
        }
    }
    let tags = display(tags);
    if json {
        return line(
            out,
            &serde_json::json!({"ok":true, "session_id":id, "tags":tags}),
        );
    }
    if clear {
        writeln!(out, "{id}  标签已清空")?;
    } else if editing && !changed {
        writeln!(out, "{id}  标签未变 {}", label(&tags))?;
    } else {
        writeln!(out, "{id}  标签 {}", label(&tags))?;
    }
    Ok(out.flush()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_tags_before_validating_lengths_and_duplicates() -> Result<()> {
        let long = "界".repeat(24);
        assert_eq!(normalize(&format!(" {long} ")), Some(long));
        for invalid in [
            "",
            " ",
            "a\tb",
            "a\u{200b}b",
            "a\u{2069}b",
            "密 码",
            "令牌",
            "access-key",
            "-h",
            &"x".repeat(32_768),
            &"界".repeat(25),
        ] {
            assert!(normalize(invalid).is_none());
        }
        let edit = parse_tag(
            "chat-1",
            &["--add", "  A\u{3000}b ", "a b", "--remove", "c"],
        )
        .expect("valid batch edit");
        let (tags, changed) = edit.apply(vec!["C".into(), "a B".into()])?;
        assert!(changed);
        assert_eq!(tags, ["a B"]);
        assert!(parse_tag("chat-1", &["--add", "A b", "--remove", "a  B"]).is_none());
        assert!(
            parse_tag(
                "chat-1",
                &["--add", "1", "2", "3", "4", "5", "6", "7", "8", "9"]
            )
            .is_none()
        );
        Ok(())
    }

    #[test]
    fn batch_no_ops_are_distinct_from_an_explicit_clear() -> Result<()> {
        let edit = parse_tag("chat-1", &["--add", "alpha", "ALPHA", "--remove", "other"])
            .expect("valid idempotent edit");
        let (tags, changed) = edit.apply(vec!["Alpha".into()])?;
        assert!(!changed);
        assert_eq!(tags, ["Alpha"]);
        let clear = parse_tag("chat-1", &["--clear"]).expect("explicit clear");
        assert_eq!(clear.apply(Vec::new())?, (Vec::new(), true));
        Ok(())
    }
}
