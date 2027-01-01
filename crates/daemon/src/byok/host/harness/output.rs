/// Preserve ordinary range reads. Large artifacts stay intact in history.
pub(super) const FULL_RESULT_LIMIT: usize = 32 * 1024;

/// Ranges refer to the returned text, even for a byte slice starting mid-file.
/// Prefer complete lines, but bound both halves even for minified files.
pub(super) fn excerpt(text: &str, bytes: usize) -> String {
    let half = (bytes - 160) / 2;
    let mut left = text.floor_char_boundary(half);
    let mut right = text.ceil_char_boundary(text.len() - half);
    if let Some(end) = text[..left].rfind('\n')
        && end >= half / 2
    {
        left = end + 1;
    }
    if let Some(start) = text[right..].find('\n')
        && start < half / 2
    {
        right += start + 1;
    }
    let head = &text[..left];
    let tail = &text[right..];
    let newlines = |s: &str| s.bytes().filter(|&b| b == b'\n').count();
    let head_end = newlines(head) + usize::from(!head.ends_with('\n'));
    let tail_start = newlines(head) + newlines(&text[left..right]) + 1;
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
}
