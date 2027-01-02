//! Display copies only. Never modify an IPC request, ID or approval binding.
use super::{Result, line};
use serde_json::Value;
use std::io::Write;

const REDACTED: &str = "[redacted]";

fn highlight(c: char) -> bool {
    matches!(c, '\u{2}' | '\u{3}')
}

// Bidi overrides, directional isolates and Unicode line breaks can make the
// displayed order or number of terminal rows differ from the reviewed data.
fn formatting(c: char) -> bool {
    matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

pub(super) fn sensitive(text: &str) -> bool {
    let lower = text
        .replace(|c| highlight(c) || formatting(c), "")
        .to_ascii_lowercase();
    sensitive_lower(&lower)
}

fn sensitive_lower(lower: &str) -> bool {
    [
        concat!("author", "ization"),
        concat!("bear", "er "),
        concat!("api", "_key"),
        concat!("api", "-key"),
        concat!("api", "key"),
        concat!("api", " key"),
        concat!("api", " token"),
        concat!("acces", "s_key"),
        concat!("access_", "token"),
        concat!("refresh_", "token"),
        concat!("tok", "en="),
        concat!("tok", "en:"),
        concat!("tok", "en\""),
        concat!("tok", "en'"),
        concat!("pass", "word"),
        concat!("pass", "wd"),
        concat!("sec", "ret"),
        concat!("crede", "ntial"),
        concat!("coo", "kie"),
        concat!("session", "id="),
        concat!("sign", "ature="),
        concat!("priv", "ate key"),
        concat!("priv", "ate_key"),
        concat!("-----be", "gin "),
        concat!("-----en", "d "),
        concat!("ssh", "-rsa "),
        concat!("gh", "p_"),
        concat!("github_", "pat_"),
        concat!("gl", "pat-"),
        concat!("ai", "za"),
        concat!("xo", "xb-"),
    ]
    .iter()
    .any(|pattern| lower.contains(pattern))
        || lower
            .match_indices(concat!("s", "k-"))
            .any(|(i, _)| !lower[..i].ends_with(|c: char| c.is_ascii_alphanumeric()))
        || (lower.contains("://") && lower.contains(['@', '?', '#']))
}

fn shorten(value: &mut String) {
    if value.len() < 64 {
        return;
    }
    // Preserve ordinary JSON highlights. A digest split across highlight spans
    // must still be shortened before a consumer strips those spans.
    let separator = |c: char| !c.is_ascii_hexdigit();
    let text = value.replace(highlight, "");
    if !text.split(separator).any(|part| part.len() >= 64) {
        return;
    }
    value.clear();
    for part in text.split_inclusive(separator) {
        let digits = part.trim_end_matches(separator);
        if digits.len() >= 64 {
            value.push_str(&digits[..8]);
            value.push_str(&part[digits.len()..]);
        } else {
            value.push_str(part);
        }
    }
}

// Mask the whole field, including paths with spaces or shell quoting.
// Relative file names and ordinary prose containing a slash remain useful.
fn local_path(text: &str) -> bool {
    [
        "/home/",
        "/users/",
        "/private/",
        "/tmp/",
        "/var/",
        "/root/",
        "/mnt/",
        "/volumes/",
    ]
    .iter()
    .any(|root| text.contains(root))
        || text.contains(r"\\")
        || text.contains("file:/")
        || text.contains("~/")
        || text.contains(r"~\")
        || text
            .as_bytes()
            .windows(3)
            .any(|p| p[0].is_ascii_alphabetic() && p[1] == b':' && matches!(p[2], b'/' | b'\\'))
        || text.match_indices(['/', '\\']).any(|(i, _)| {
            let before = &text[..i];
            (before.is_empty()
                || before.ends_with(|c: char| !c.is_ascii_alphanumeric() && !".-_".contains(c)))
                && text[i + 1..].starts_with(|c: char| !c.is_whitespace())
        })
}

fn export_marker(text: &str) -> bool {
    // Short prefixes can occur inside ordinary words. Require a word boundary.
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|word| {
            word == concat!("bea", "rer")
                || word.starts_with(concat!("ak", "ia"))
                || word.starts_with(concat!("s", "k_"))
                || word.starts_with(concat!("h", "f_"))
                || word.starts_with(concat!("np", "m_"))
                || word.starts_with(concat!("as", "ia", "_"))
                || (word.starts_with(concat!("as", "ia")) && word.len() >= 20)
        })
        || text
            .match_indices(concat!("ba", "sic "))
            .any(|(i, scheme)| {
                text[i + scheme.len()..]
                    .split_ascii_whitespace()
                    .next()
                    .is_some_and(|word| word.len() >= 12 || word.ends_with('='))
            })
        || [
            concat!("ey", "j", "h"),
            concat!("gh", "s_"),
            concat!("gh", "u_"),
            concat!("gh", "o_"),
            concat!("gh", "r_"),
            concat!("api", "_token"),
            concat!("api", "-token"),
            concat!("api", "token"),
            concat!("access", "-token"),
            concat!("refresh", "-token"),
            concat!("ppl", "x-"),
            concat!("xa", "i-"),
            concat!("to", "ken\""),
            concat!("to", "ken'"),
            concat!("priv", "ate ", "key"),
        ]
        .iter()
        .any(|part| text.contains(part))
}

// Currency is user-supplied metadata. Only expose conventional three-letter
// codes, and never treat an unrecognized label as a missing or zero amount.
pub(super) fn redact_charges(charges: &mut flint_protocol::UsageAmounts) {
    for charge in &mut charges.subtotals {
        if charge.currency.len() != 3 || !charge.currency.bytes().all(|b| b.is_ascii_alphabetic()) {
            charge.currency = REDACTED.into();
        }
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        if !digits(&charge.amount)
            && !charge
                .amount
                .split_once('.')
                .is_some_and(|(w, f)| digits(w) && digits(f))
        {
            charge.amount = REDACTED.into();
        }
    }
}

pub(super) fn redact_totals(totals: &mut flint_protocol::SessionUsageTotals) {
    redact_charges(&mut totals.original);
    redact_charges(&mut totals.display);
}

// Apply the same masking to export fields without flattening Markdown or code.
pub(super) fn redact_export(value: &mut Value) {
    match value {
        Value::String(text) => {
            // A masked line can introduce a value on the next line.
            if text.contains("[redacted sensitive output]") {
                *text = REDACTED.into();
                return;
            }
            // Check both sides of normalization: a newline can separate words,
            // while an embedded control can split a marker. Never join turns.
            let lower = text.to_ascii_lowercase();
            let control = |c: char| {
                c.is_control()
                    || formatting(c)
                    || matches!(c, '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}')
            };
            let marked =
                |value: &str| sensitive_lower(value) || export_marker(value) || local_path(value);
            let spacing = |c: char| c.is_whitespace() || control(c);
            if marked(&lower)
                || (lower.contains(control) && marked(&lower.replace(control, "")))
                || (lower.contains(spacing) && sensitive_lower(&lower.replace(spacing, "")))
            {
                *text = REDACTED.into();
            } else {
                text.retain(|c| !control(c) || matches!(c, '\n' | '\t'));
                shorten(text);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(redact_export),
        Value::Object(fields) => fields.values_mut().for_each(redact_export),
        _ => {}
    }
}

// Redact the complete field first. Truncating before checking could split a marker.
pub(super) fn field(text: String) -> String {
    let mut value = Value::String(text);
    redact_export(&mut value);
    let text = value.as_str().unwrap_or_default();
    // The session index also checks labels with mixed separators removed.
    // Check the cleaned copy so highlight and terminal controls cannot split them.
    let compact = text
        .replace(|c: char| c.is_whitespace() || matches!(c, '-' | '_'), "")
        .to_ascii_lowercase();
    if sensitive_lower(&compact)
        || [
            concat!("api", "token"),
            concat!("access", "key"),
            concat!("access", "token"),
            concat!("refresh", "token"),
            concat!("private", "key"),
            concat!("bear", "er"),
            "密钥",
            "密码",
            "令牌",
        ]
        .iter()
        .any(|label| compact.contains(label))
    {
        return REDACTED.into();
    }
    text.replace(['\n', '\t'], " ")
}

pub(super) fn clip(text: &str, width: usize) -> String {
    let Some((end, _)) = text.char_indices().nth(width) else {
        return text.to_owned();
    };
    format!("{}…", &text[..end])
}

fn scrub(value: &mut Value, hidden: &mut bool) {
    match value {
        Value::String(s) if sensitive(s) || s.contains(formatting) => {
            *hidden = true;
            *s = REDACTED.into();
        }
        Value::String(s) => shorten(s),
        Value::Array(items) => items.iter_mut().for_each(|item| scrub(item, hidden)),
        Value::Object(fields) => fields.values_mut().for_each(|item| scrub(item, hidden)),
        _ => {}
    }
}

// Always render the sanitized frame, even when the disclosure is incomplete.
pub(super) fn disclose(out: &mut dyn Write, frame: &impl serde::Serialize) -> Result<bool> {
    let mut value = serde_json::to_value(frame)?;
    let mut hidden = false;
    scrub(&mut value, &mut hidden);
    line(out, &value)?;
    Ok(!hidden)
}

pub(super) fn json(out: &mut dyn Write, frame: &impl serde::Serialize) -> Result<()> {
    disclose(out, frame).map(|_| ())
}

pub(super) fn plain(text: &str) -> String {
    let mut value = text
        .replace(highlight, "")
        .replace(|c: char| c.is_control() || formatting(c), " ");
    if sensitive(text) || sensitive(&value) {
        return REDACTED.into();
    }
    shorten(&mut value);
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlighting_cannot_reassemble_long_digests_or_conceal_markers() -> Result<()> {
        let highlighted = format!("条目 {}\u{2}{}\u{3}。", "a".repeat(25), "b".repeat(39));
        let mut out = Vec::new();
        json(
            &mut out,
            &[
                highlighted.as_str(),
                "正常\u{2}检索\u{3}",
                concat!("pri", "\u{2066}", "vate", "\u{2069}", " key"),
            ],
        )?;
        let entries: Vec<String> = serde_json::from_slice(&out)?;
        assert_eq!(entries, ["条目 aaaaaaaa。", "正常\u{2}检索\u{3}", REDACTED]);
        assert_eq!(plain(&highlighted), "条目 aaaaaaaa。");
        assert_eq!(plain("行\u{202e}一\u{2028}行二\u{009b}"), "行 一 行二 ");
        Ok(())
    }
}
