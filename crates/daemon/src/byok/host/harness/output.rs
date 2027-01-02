/// Preserve ordinary range reads. Large artifacts stay intact in history.
pub(super) const FULL_RESULT_LIMIT: usize = 32 * 1024;

/// Ranges refer to the returned text, even for a byte slice starting mid-file.
/// Prefer complete lines, but bound both halves even for minified files.
pub(super) fn excerpt(text: &str, bytes: usize) -> String {
    if text.len() <= bytes {
        return text.to_owned();
    }
    // Reserve the marker and at least one complete scalar on either side.
    if bytes < 160 + 8 {
        return text[..text.floor_char_boundary(bytes)].to_owned();
    }
    let half = (bytes - 160) / 2;
    let mut left = text.floor_char_boundary(half);
    let mut right = text.ceil_char_boundary(text.len() - half);
    if let Some(end) = text[..left].rfind('\n')
        && end >= half / 2
    {
        left = end + 1;
    }
    if !text[..right].ends_with('\n')
        && let Some(start) = text[right..].find('\n')
        && start < half / 2
    {
        right += start + 1;
    }
    let head = &text[..left];
    let tail = &text[right..];
    let newlines = |s: &str| s.bytes().filter(|&b| b == b'\n').count();
    let head_breaks = newlines(head);
    let head_end = head_breaks + usize::from(!head.ends_with('\n'));
    let tail_start = head_breaks + newlines(&text[left..right]) + 1;
    let last = tail_start + newlines(tail) - usize::from(tail.ends_with('\n'));
    let omitted = right - left;
    format!(
        "{head}\n[Truncated {omitted} bytes. Retained output lines 1-{head_end} and {tail_start}-{last}. Boundary lines may be partial.]\n{tail}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_utf8_even_with_one_line_and_keeps_both_ends() {
        let text = format!("start{}end", "𠮷文".repeat(12_000));
        for limit in [768, 1024, 8192] {
            let result = excerpt(&text, limit);
            assert!(result.len() <= limit);
            assert!(result.starts_with("start𠮷文") && result.ends_with("𠮷文end"));
            assert!(result.contains("lines 1-1 and 1-1"));
        }
    }

    #[test]
    fn counts_crlf_and_preserves_a_tail_already_on_a_line_boundary() {
        let line = "中🚀\r\n";
        let text = format!("{}末🚀", line.repeat(1000));
        // Each half gets 304 bytes. The last 33 complete lines and the
        // unterminated final line fit exactly.
        let result = excerpt(&text, 768);
        assert!(result.len() <= 768);
        assert!(result.starts_with(&line.repeat(33)));
        assert!(result.ends_with(&format!("{}末🚀", line.repeat(33))));
        assert!(result.contains("Truncated 8406 bytes. Retained output lines 1-33 and 968-1001."));

        let terminated = excerpt(&line.repeat(1000), 768);
        assert!(terminated.contains("lines 1-33 and 968-1000."));
        assert!(terminated.ends_with(&line.repeat(33)));
    }

    #[test]
    fn small_inputs_and_tight_limits_are_safe() {
        assert_eq!(excerpt("中文🚀", 768), "中文🚀");
        let text = "🚀中文".repeat(100);
        for limit in 0..=180 {
            assert!(excerpt(&text, limit).len() <= limit);
        }
    }
}
