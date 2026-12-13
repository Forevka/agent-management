//! Secret redaction, shared by both sides: the node scrubs agent output before it leaves the
//! machine, and the orchestrator scrubs agent-written text before passing it on.

/// Shorter values are not redacted: they would match ordinary text everywhere.
pub const MIN_REDACT_LEN: usize = 6;

/// Replaces every secret value in `text` with `[secret]`, both raw and as it appears inside a
/// JSON string (escaped quotes, backslashes, newlines). Values shorter than [`MIN_REDACT_LEN`]
/// are left alone, and longer values go first, so one that contains another is not left half
/// visible.
pub fn redact_secrets(text: &mut String, values: &[String]) {
    let mut values: Vec<&String> = values
        .iter()
        .filter(|v| v.len() >= MIN_REDACT_LEN)
        .collect();
    values.sort_by_key(|v| std::cmp::Reverse(v.len()));
    for v in values {
        if text.contains(v.as_str()) {
            *text = text.replace(v.as_str(), "[secret]");
        }
        let escaped = serde_json::to_string(v).unwrap_or_default();
        let escaped = escaped.trim_matches('"');
        if escaped != v && text.contains(escaped) {
            *text = text.replace(escaped, "[secret]");
        }
    }
}

/// The longest line of a session's output kept as it is (a huge tool result is cut).
pub const MAX_LINE: usize = 512 * 1024;

/// Cuts a line longer than [`MAX_LINE`] at a character boundary and says so. After redaction,
/// never before: a cut could leave half a secret that redaction would no longer see whole.
pub fn truncate_line(line: &mut String) {
    if line.len() > MAX_LINE {
        let mut cut = MAX_LINE;
        while !line.is_char_boundary(cut) {
            cut -= 1;
        }
        line.truncate(cut);
        line.push_str("…[truncated]");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_line_is_cut_at_a_character() {
        let mut l = "ж".repeat(MAX_LINE);
        truncate_line(&mut l);
        assert!(l.ends_with("…[truncated]") && l.len() <= MAX_LINE + "…[truncated]".len());
        let mut short = "ok".to_owned();
        truncate_line(&mut short);
        assert_eq!(short, "ok");
    }

    #[test]
    fn secrets_are_redacted_raw_and_json_escaped() {
        let values = vec!["hunter22".to_owned(), "line1\nline2\"q".to_owned()];
        let mut a = "token is hunter22!".to_owned();
        redact_secrets(&mut a, &values);
        assert_eq!(a, "token is [secret]!");
        let mut b = serde_json::json!({"out": "key: line1\nline2\"q"}).to_string();
        redact_secrets(&mut b, &values);
        assert!(!b.contains("line1"), "{b}");
        // Short values are ignored; a value containing another is redacted whole.
        let mut c = "pin 1234, key abcdef-long, also abcdef".to_owned();
        redact_secrets(
            &mut c,
            &["1234".into(), "abcdef".into(), "abcdef-long".into()],
        );
        assert_eq!(c, "pin 1234, key [secret], also [secret]");
    }
}
