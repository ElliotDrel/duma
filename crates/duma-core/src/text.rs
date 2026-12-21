//! Pure text helpers: model-output guards, spacing against the text before the cursor, bounded context,
//! UTF-16 conversions.

/// Ctrl+C interrupts a terminal process, so selection capture must avoid it.
pub(crate) fn is_terminal(app: &duma_platform::AppContext) -> bool {
    const TERMINALS: &str = "windowsterminal powershell pwsh cmd wezterm alacritty kitty terminal iterm ghostty warp mintty conemu cmder";
    [app.app_name.as_deref(), app.app_id.as_deref()]
        .into_iter()
        .flatten()
        .any(|name| {
            let name = name.to_lowercase();
            TERMINALS
                .split_whitespace()
                .any(|terminal| name.contains(terminal))
        })
}

/// Removes only the exact framing added by the spell-check prompt.
pub(crate) fn strip_wrapping(output: &str) -> String {
    let framed = output.trim();
    if let Some(inner) = framed
        .strip_prefix("<text>")
        .and_then(|s| s.strip_suffix("</text>"))
        && !inner.contains("</text>")
    {
        return inner
            .strip_prefix("\r\n")
            .and_then(|s| s.strip_suffix("\r\n"))
            .or_else(|| inner.strip_prefix('\n').and_then(|s| s.strip_suffix('\n')))
            .unwrap_or(inner)
            .to_owned();
    }
    output.to_owned()
}

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Rejects cleanup output that added or dropped too much. A rejected output is replaced by the transcript.
#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "word counts in a dictation are well below the exact integer limit of f64"
)]
pub(crate) fn dictation_guard(transcript: &str, output: &str) -> Result<(), String> {
    let source = words(transcript);
    let result = words(output);
    if result.is_empty() && !source.is_empty() {
        return Err("output is empty".into());
    }
    let (s, r) = (source.len() as f64, result.len() as f64);
    if r > s * 1.5 + 8.0 {
        return Err(format!(
            "output has {r} words for {s} spoken: likely added content"
        ));
    }
    if s >= 8.0 && r < s * 0.35 {
        return Err(format!(
            "output has {r} words for {s} spoken: likely dropped content"
        ));
    }
    if result.len() >= 5 {
        let spoken: std::collections::HashSet<&str> = source.iter().map(String::as_str).collect();
        let kept = result
            .iter()
            .filter(|w| spoken.contains(w.as_str()) || w.chars().any(|c| c.is_ascii_digit()))
            .count();
        let ratio = kept as f64 / r;
        if ratio < 0.5 {
            return Err(format!(
                "only {:.0}% of output words were spoken: likely rewritten or answered",
                ratio * 100.0
            ));
        }
    }
    Ok(())
}

/// Minimal rule cleanup, used when the cleanup model fails or its output is rejected: trim and capitalize.
pub(crate) fn rules_cleanup(transcript: &str) -> String {
    let text = transcript.trim();
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Adds a leading space when the cursor sits right after a word.
pub(crate) fn join_with_before(before_cursor: Option<&str>, output: &str) -> String {
    let needs_space = before_cursor
        .and_then(|b| b.chars().last())
        .is_some_and(|c| !c.is_whitespace() && !"([{\"'“‘/-".contains(c))
        && output
            .chars()
            .next()
            .is_some_and(|c| c.is_alphanumeric() || c == '(' || c == '"');
    if needs_space {
        format!(" {output}")
    } else {
        output.to_string()
    }
}

/// Text before the selection, the selection and the text after, each side bounded to `chars` characters.
pub(crate) fn context_around(
    text: &str,
    selection: Option<(usize, usize)>,
    chars: usize,
) -> (String, String, String) {
    use duma_platform::utf16_to_byte;

    let (a, b) = match selection {
        Some((start, len)) => (
            utf16_to_byte(text, start),
            utf16_to_byte(text, start.saturating_add(len)),
        ),
        None => (text.len(), text.len()),
    };
    let start = text[..a]
        .char_indices()
        .rev()
        .nth(chars)
        .map_or(0, |(i, c)| i + c.len_utf8());
    let after = text[b..].chars().take(chars).collect();
    (text[start..a].to_owned(), text[a..b].to_owned(), after)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn g19_preserves_first_lines_quotes_and_spacing() {
        for content in [
            "Okay team, three things:\n- A\n- B\n- C",
            "Here is my plan:\nOne",
            "\"Hi\"",
            "  indented\n",
        ] {
            assert_eq!(strip_wrapping(content), content);
        }
    }

    #[test]
    fn g18_strip_only_one_complete_wrapper() {
        assert_eq!(strip_wrapping("<text>Hi</text>"), "Hi");
        for s in [
            "<text>Hi",
            "Hi</text>",
            "a<text>Hi</text>",
            "<text>a</text><text>b</text>",
        ] {
            assert_eq!(strip_wrapping(s), s);
        }
    }

    #[test]
    #[ignore = "A13: word counts and overlap cannot detect lost negation"]
    fn a13_guard_rejects_lost_negation() {
        assert!(dictation_guard("do not approve", "Approve.").is_err());
    }

    #[test]
    fn guard_catches_answers_and_drops() {
        assert!(
            dictation_guard(
                "um so can we uh move the button left",
                "Can we move the button left?"
            )
            .is_ok()
        );
        assert!(
            dictation_guard(
                "what is the capital of france",
                "The capital of France is Paris, a city known for the Eiffel Tower and its museums and food."
            )
            .is_err()
        );
        assert!(
            dictation_guard("one two three four five six seven eight nine ten", "One.").is_err()
        );
        assert!(dictation_guard("meet at three thirty", "Meet at 3:30.").is_ok());
    }

    #[test]
    fn spacing_after_words_only() {
        assert_eq!(join_with_before(Some("Hello"), "world"), " world");
        assert_eq!(join_with_before(Some("Hello "), "world"), "world");
        assert_eq!(join_with_before(Some("("), "world"), "world");
        assert_eq!(join_with_before(None, "world"), "world");
        assert_eq!(join_with_before(Some("Hi"), ", there"), ", there");
    }

    #[test]
    fn selection_end_clamps_even_when_the_reported_length_overflows() {
        let (before, selected, after) = context_around("a😀b", Some((1, usize::MAX)), 1);
        assert_eq!(
            (before.as_str(), selected.as_str(), after.as_str()),
            ("a", "😀b", "")
        );
    }

    #[test]
    fn context_counts_characters_around_utf16_offsets() {
        assert_eq!(
            context_around("x😀b🌿c", Some((3, 1)), 1),
            ("😀".into(), "b".into(), "🌿".into())
        );
        assert_eq!(
            context_around("x😀", None, 0),
            (String::new(), String::new(), String::new())
        );
    }

    #[test]
    fn context_is_bounded() {
        let (before, selected, after) = context_around("abcdefghij", Some((4, 2)), 3);
        assert_eq!(
            (before.as_str(), selected.as_str(), after.as_str()),
            ("bcd", "ef", "ghi")
        );
        let (before, selected, _) = context_around("abc", None, 10);
        assert_eq!((before.as_str(), selected.as_str()), ("abc", ""));
    }
}

pub fn   badly_formatted ( ) {}
