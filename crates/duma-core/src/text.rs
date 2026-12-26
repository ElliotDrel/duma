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

fn tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric() && !matches!(c, '\'' | '’'))
        .map(|w| w.trim_matches(['\'', '’']))
        .filter(|w| !w.is_empty())
}

fn words(text: &str) -> Vec<String> {
    tokens(text)
        .map(|w| w.to_lowercase().replace('’', "'"))
        .collect()
}

fn spoken_number(word: &str) -> Option<usize> {
    const SMALL: &str = "zero one two three four five six seven eight nine ten eleven twelve \
                         thirteen fourteen fifteen sixteen seventeen eighteen nineteen";
    const TENS: [&str; 8] = [
        "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
    ];
    SMALL
        .split_whitespace()
        .position(|n| n == word)
        .or_else(|| TENS.iter().position(|&n| n == word).map(|i| (i + 2) * 10))
}

// Keep independent numbers separate ("three thirty" → 3:30), but allow
// "twenty five" → 25 and magnitude words in spoken amounts.
fn amount(words: &[String]) -> Option<(usize, usize)> {
    let mut group = spoken_number(&words[0])?;
    if group == 0 {
        return Some((0, 1));
    }
    let mut total = 0usize;
    let mut count = 1;
    for word in &words[1..] {
        match word.as_str() {
            "hundred" if group < 10 => group *= 100,
            "thousand" | "million" | "billion" if group > 0 => {
                let scale = match word.as_str() {
                    "thousand" => 1_000,
                    "million" => 1_000_000,
                    _ => 1_000_000_000,
                };
                total = total.checked_add(group.checked_mul(scale)?)?;
                group = 0;
            }
            _ => {
                let Some(n) = spoken_number(word) else { break };
                if n == 0
                    || !(group.is_multiple_of(100)
                        || (group.is_multiple_of(10) && group % 100 >= 20 && n < 10))
                {
                    break;
                }
                group += n;
            }
        }
        count += 1;
    }
    Some((total.checked_add(group)?, count))
}

/// Compare high-risk details in order. Capitalization is evidence for names only
/// in the source, since cleanup routinely capitalizes ordinary words.
pub(crate) fn meaning_guard(source: &str, output: &str, dictation: bool) -> Result<(), String> {
    let mut input = words(source);
    let result = words(output);
    let names: std::collections::HashSet<_> = tokens(source)
        .zip(&input)
        .filter(|(raw, word)| {
            raw.starts_with(char::is_uppercase)
                && !matches!(
                    word.as_str(),
                    "i" | "i'm"
                        | "i'll"
                        | "we"
                        | "you"
                        | "they"
                        | "he"
                        | "she"
                        | "it"
                        | "um"
                        | "uh"
                        | "please"
                        | "do"
                        | "does"
                        | "did"
                        | "is"
                        | "are"
                )
        })
        .map(|(_, word)| word.clone())
        .collect();

    // A correction can supersede one preceding word, never the rest of the sentence.
    if dictation && input.len() == result.len() + 2 && !result.is_empty() {
        let explicit_no = source.to_lowercase().contains(", no,");
        for i in 1..input.len() - 1 {
            let replaced = &input[i - 1];
            let replacement = &input[i + 1];
            let numeric = |s: &str| s.contains(char::is_numeric) || spoken_number(s).is_some();
            if (input[i] == "sorry" || (input[i] == "no" && explicit_no))
                && ((names.contains(replaced) && names.contains(replacement))
                    || (numeric(replaced) && numeric(replacement))
                    || (input[i] == "no" && !names.contains(replaced) && !numeric(replaced)))
                && input[..i - 1] == result[..i - 1]
                && input[i + 1..] == result[i - 1..]
            {
                input.drain(i - 1..=i);
                break;
            }
        }
    }
    if details(&input, &names) != details(&result, &names) {
        return Err("output changed a protected detail".into());
    }
    Ok(())
}

fn details(words: &[String], names: &std::collections::HashSet<String>) -> Vec<String> {
    const PROTECTED: &str = "can could should would will must may might probably maybe perhaps \
                                 possibly definitely never no without neither nor nothing nobody none";
    let mut kept = Vec::new();
    let mut i = 0;
    while i < words.len() {
        if let Some((value, consumed)) = amount(&words[i..]) {
            kept.push(value.to_string());
            i += consumed;
            continue;
        }
        let word = &words[i];
        i += 1;
        let w = word.as_str();
        let base = match w {
            "can't" | "cannot" => "can",
            "won't" => "will",
            _ if w.ends_with("'ll") => "will",
            _ => w.strip_suffix("n't").unwrap_or(w),
        };
        if PROTECTED.split_whitespace().any(|term| term == base) {
            kept.push(base.to_owned());
        } else if w.contains(char::is_numeric)
            || matches!(
                w,
                "hundred" | "thousand" | "million" | "billion" | "trillion"
            )
            || (names.contains(w) && base == w && w != "not")
        {
            kept.push(word.clone());
        }
        if matches!(w, "not" | "cannot") || w.ends_with("n't") {
            kept.push("not".into());
        }
    }
    kept
}

pub(crate) fn dictation_guard(transcript: &str, output: &str) -> Result<(), String> {
    meaning_guard(transcript, output, true)?;
    overlap_guard(transcript, output)
}

/// Rejects cleanup output that added or dropped too much. A rejected output is replaced by the transcript.
#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "word counts in a dictation are well below the exact integer limit of f64"
)]
pub(crate) fn overlap_guard(transcript: &str, output: &str) -> Result<(), String> {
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
    fn a13_guard_rejects_lost_negation() {
        assert!(dictation_guard("do not approve", "Approve.").is_err());
    }

    #[test]
    fn meaning_survives_natural_cleanup() {
        for (source, output) in [
            (
                "Um, we should probably remove it",
                "We should probably remove it.",
            ),
            ("Friday, sorry, Monday", "Monday."),
            ("Tuesday, no, Wednesday", "Wednesday."),
            ("call Sam, sorry, Jo at five", "Call Jo at five."),
            ("send 12 sorry 15 copies", "Send 15 copies."),
            ("do not email Jo", "Don’t email Jo."),
            ("I won’t call Sam", "I will not call Sam."),
            ("I cannot attend", "I can’t attend."),
            (
                "we should move it to Friday",
                "We should reschedule for Friday.",
            ),
            ("meet Jo at three thirty", "Meet Jo at 3:30."),
            ("uh we we should go", "We should go."),
        ] {
            assert_eq!(
                dictation_guard(source, output),
                Ok(()),
                "{source} → {output}"
            );
        }
    }

    #[test]
    fn reject_changed_details_even_with_high_overlap() {
        for (source, output) in [
            ("We should probably remove it", "Let's delete it."),
            ("I might finish Friday", "I’ll finish Friday."),
            ("we should probably remove it", "We should remove it."),
            ("we can’t ship today", "We can ship today."),
            ("please approve", "Please do not approve."),
            ("never send that", "Send that."),
            ("send it to Sam", "Send it to Jo."),
            ("Sam called Jo", "Jo called Sam."),
            ("send 15 copies to Sam", "Send 50 copies to Sam."),
            ("send five copies", "Send 6 copies."),
            ("send zero five", "Send 5."),
            ("do not, sorry, approve", "Do approve."),
            ("Friday, sorry, Monday", "Friday."),
            ("do not call Sam, sorry, Jo", "Call Jo."),
        ] {
            assert!(
                dictation_guard(source, output).is_err(),
                "{source} → {output}"
            );
        }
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
