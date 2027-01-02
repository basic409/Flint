//! A single bounded turn per response. No routing metadata, raw events,
//! workspace paths, snapshots or approval arguments enter the export.
use super::{ApiKey, Desktop, DesktopReply, History, Result, mcp, rejected, unavailable};
use flint_protocol::ExportFormat;
use flint_storage::StoredText;
use serde_json::json;

pub(crate) fn redact(text: &str, keys: &[ApiKey]) -> String {
    redact_chunk(text, keys, &mut false)
}

/// Each independent stream retains redaction state across complete lines.
pub(crate) fn redact_chunk(text: &str, keys: &[ApiKey], pem: &mut bool) -> String {
    let mut out = String::new();
    for line in text.split_inclusive('\n') {
        let lower = line.to_ascii_lowercase();
        *pem |= lower.contains(concat!("-----be", "gin "))
            && lower.contains(concat!("priv", "ate key"));
        let sensitive = *pem
            || keys.iter().any(|key| key.occurs_in(line))
            || [
                concat!("api ", "key"),
                concat!("api ", "token"),
                concat!("tok", "en="),
                concat!("tok", "en:"),
                concat!("tok", "en\""),
                concat!("tok", "en'"),
                concat!("access_", "token"),
                concat!("refresh_", "token"),
                concat!("priv", "ate key"),
                concat!("pass", "wd"),
                concat!("s", "k-"),
                concat!("gh", "p_"),
                concat!("github_", "pat_"),
                concat!("ai", "za"),
                concat!("xo", "xb-"),
                concat!("session", "id="),
                concat!("sign", "ature="),
                concat!("x-amz-", "credential"),
                concat!("ssh-", "rsa "),
            ]
            .iter()
            .any(|s| lower.contains(s))
            || (lower.contains("://") && lower.contains('@'));
        let redacted = if sensitive {
            "[redacted sensitive output]".to_owned()
        } else {
            flint_core::redact_line(line)
        };
        out.push_str(&redacted);
        if line.ends_with('\n') && !redacted.ends_with('\n') {
            out.push('\n');
        }
        if lower.contains(concat!("-----en", "d ")) && lower.contains(concat!("priv", "ate key")) {
            *pem = false;
        }
    }
    out
}

// Check before the CLI removes formatting or flattens a field to one line.
fn contains_key(text: &str, keys: &[ApiKey]) -> bool {
    let control = |c: char| {
        c.is_control()
            || matches!(c,
            '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
    };
    let found = |value: &str| keys.iter().any(|key| key.occurs_in(value));
    !keys.is_empty()
        && (found(text) || (text.contains(control) && found(&text.replace(control, ""))))
}

// Load once per nonempty page, on the owner thread. Do not return
// unchecked text when a provider's key store is locked.
pub(crate) fn session_mask(db: &flint_storage::History) -> impl Fn(String) -> String {
    let keys = std::cell::OnceCell::new();
    move |text| match keys.get_or_init(|| mcp::keys(db).ok()) {
        Some(keys) if !contains_key(&text, keys) => text,
        _ => "[redacted]".into(),
    }
}

fn block(content: &mut String, text: &str) {
    // Indent untrusted text so Markdown viewers cannot load remote images.
    for line in text.split('\n') {
        content.push_str("    ");
        content.push_str(line);
        content.push('\n');
    }
    content.push('\n');
}

// Search and export must apply the same configured-value check to full text.
pub(super) fn redactor(db: &History) -> Result<impl Fn(&str) -> String + use<>> {
    let keys = mcp::keys(db)?;
    Ok(move |text: &str| {
        if contains_key(text, &keys) {
            return "[redacted sensitive output]".to_owned();
        }
        redact(text, &keys)
    })
}

impl Desktop {
    pub(crate) fn export_session(
        &self,
        session: String,
        format: ExportFormat,
        cursor: Option<(u32, u32)>,
        include_thinking: bool,
        cancelled: impl Fn() -> bool,
    ) -> Result<DesktopReply> {
        // Check the selected task without reaping unrelated workers.
        let id = self.chat_id(&session)?;
        if let Some(backend) = self.active.get(&session)
            && backend.busy().map_err(unavailable)?
        {
            return Err(rejected("请先结束此会话的当前任务或审批"));
        }
        let db = &self.owner.history;
        let through = db.last_turn(&session).map_err(unavailable)?;
        let after = match cursor {
            None => 0,
            Some((n, end)) if n > 0 && n < through && end == through => n,
            _ => return Err(rejected("导出游标无效或会话已更新，请重新导出")),
        };
        let clean = redactor(db)?;
        let mut content = String::new();
        if after == 0 {
            let title = clean(&db.chat_title(id).map_err(unavailable)?);
            let DesktopReply::UsageTotals { totals, .. } =
                self.usage_totals(session.clone(), &cancelled)?
            else {
                return Err(unavailable(()));
            };
            match format {
                ExportFormat::Json => {
                    content = format!(
                        r#"{{"session_id":{},"title":{},"usage":{}"#,
                        json!(session),
                        json!(title),
                        json!(totals)
                    );
                    // Capture the saved goal once, alongside the title. Never
                    // export internal criterion IDs or unredacted editor data.
                    if let Some(goal) = db.session_goal(id).map_err(super::workbench::goal_error)? {
                        let criteria: Vec<_> = goal
                            .criteria
                            .iter()
                            .map(|item| json!({"text": clean(&item.text), "done": item.done}))
                            .collect();
                        let public = json!({
                            "objective": clean(&goal.objective),
                            "status": serde_json::Value::from(&goal.status),
                            "criteria": criteria,
                        });
                        content.push_str(r#","goal":"#);
                        content.push_str(&public.to_string());
                    }
                    content.push_str(r#","turns":["#);
                }
                ExportFormat::Markdown => {
                    content.push_str("# Flint\n\n");
                    block(&mut content, &title);
                    content.push_str("## 用量\n\n");
                    block(&mut content, &json!(totals).to_string());
                }
            }
        } else if matches!(format, ExportFormat::Json) {
            content.push(',');
        }
        let mut next_after = None;
        if after < through {
            let turn = db
                .next_export_turn(&session, after, through)
                .map_err(unavailable)?;
            let user = clean(&turn.user_text);
            let assistant = clean(&turn.assistant_text);
            let mut tools = Vec::new();
            let mut remaining = 256 * 1024;
            for artifact in turn.artifacts {
                if cancelled() {
                    return Err(unavailable(()));
                }
                let summary = match artifact.body {
                    StoredText::Inline(text) => clean(text.as_str()),
                    StoredText::External { hash, bytes, .. }
                        if bytes <= 64 * 1024 && bytes <= remaining =>
                    {
                        remaining -= bytes;
                        let data = db.blobs().read_range(hash, 0, bytes).map_err(unavailable)?;
                        clean(std::str::from_utf8(&data).map_err(unavailable)?)
                    }
                    StoredText::External { bytes, preview, .. } => {
                        format!("{} … ({bytes} bytes)", clean(preview.as_str()))
                    }
                };
                tools.push(json!({"kind":artifact.kind,"summary":summary}));
            }
            match format {
                ExportFormat::Json => {
                    let mut item = json!({"turn_no":turn.number,"user":user,"assistant":assistant,"tools":tools});
                    if include_thinking {
                        let text = db
                            .turn_thinking(&session, turn.number)
                            .map_err(unavailable)?;
                        if !text.is_empty() {
                            item["thinking"] = json!(clean(&text));
                        }
                    }
                    content.push_str(&item.to_string());
                }
                ExportFormat::Markdown => {
                    content.push_str(&format!("## 第 {} 轮\n\n### 用户\n\n", turn.number));
                    block(&mut content, &user);
                    for tool in tools {
                        content.push_str("### 工具\n\n");
                        block(
                            &mut content,
                            tool["summary"].as_str().ok_or_else(|| unavailable(()))?,
                        );
                    }
                    content.push_str("### 助手\n\n");
                    block(&mut content, &assistant);
                }
            }
            next_after = (turn.number < through).then_some(turn.number);
        }
        if next_after.is_none() && matches!(format, ExportFormat::Json) {
            content.push_str("]}\n");
        }
        Ok(DesktopReply::Exported {
            content,
            next_after,
            through,
        })
    }
}
