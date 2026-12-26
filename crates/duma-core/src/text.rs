//! Pure text helpers: model-output guards, spacing against the text before the cursor, bounded context,
//! UTF-16 conversions.

use regex::Regex;
use std::sync::LazyLock;

// One definition for model masking, dictionary rules and local math.
pub(crate) static LITERAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?x)
    ```(?s:.*?)```|`[^`\n]+`
    |\[[^\]\r\n]*\]\((?:\\.|[^\s()\\]|\([^()\s]*\))+\)
    |[a-zA-Z][a-zA-Z0-9+.-]*://[^\s"<>]+
    |["'](?:[A-Za-z]:\\|\\\\|~?/|\.\.?/)[^"'\r\n]+["']
    |(?:[A-Za-z]:\\|\\\\|~/|\.\.?/|\B/[A-Za-z_.]|[A-Za-z_][\w.-]*/(?:[\w.-]+/|[\w-]+\.[\w-]+))[^\s"<>]*
    |\b[\w.+-]+@[\w.-]+\.\w+\b
    |\b[\w-]*[_][\w-]+\b
    |\b[0-9a-fA-F]{8}-(?:[0-9a-fA-F]{4}-){3}[0-9a-fA-F]{12}\b
    |\b[A-Za-z0-9_]{20,}\b
"#,
    )
    .expect("literal patterns")
});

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

pub(crate) fn spoken_number(word: &str) -> Option<usize> {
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
    let mut group = match words[0].as_str() {
        "a" if matches!(
            words.get(1)?.as_str(),
            "hundred" | "thousand" | "million" | "billion"
        ) =>
        {
            1
        }
        word => spoken_number(word)?,
    };
    if group == 0 {
        return Some((0, 1));
    }
    let mut total = 0usize;
    let mut count = 1;
    for word in &words[1..] {
        match word.as_str() {
            "hundred" if (1..100).contains(&group) => group *= 100,
            "and"
                if group.is_multiple_of(100)
                    && words
                        .get(count + 1)
                        .and_then(|w| spoken_number(w))
                        .is_some_and(|n| n > 0) => {}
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

fn arithmetic(text: &str) -> bool {
    static BARE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"[0-9)]\s*(?:[-+*/×÷−]\s*[-+0-9(]|%)").expect("bare arithmetic")
    });
    text.contains('=') || BARE.is_match(text)
}

fn expand_symbols(text: &str) -> String {
    static GROUPED: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"\b[0-9]{1,3}(?:,[0-9]{3})+\b").expect("grouped number")
    });
    static DECIMAL: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"([0-9]+)\.([0-9]+)").expect("decimal"));
    static DOLLARS: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\$([0-9]+(?:\.[0-9]+)?)").expect("dollar amount"));
    let grouped = GROUPED.replace_all(text, |m: &regex::Captures<'_>| m[0].replace(',', ""));
    let currency = DOLLARS.replace_all(&grouped, " $1 dollars ");
    let mut text = DECIMAL.replace_all(&currency, "$1 point $2").into_owned();
    if arithmetic(&text) {
        for (symbol, spoken) in [
            ('+', " plus "),
            ('-', " minus "),
            ('−', " minus "),
            ('×', " times "),
            ('÷', " divided by "),
            ('*', " times "),
            ('/', " divided by "),
            ('=', " equals "),
            ('(', " open paren "),
            (')', " close paren "),
            ('%', " percent "),
        ] {
            text = text.replace(symbol, spoken);
        }
    }
    text
}

// Expand only unambiguous negatives. "cant", "wont" and "well" are words too.
fn normalize(text: &str) -> Vec<String> {
    let mut normalized = Vec::new();
    let words = words(&expand_symbols(text));
    let mut rest = words.as_slice();
    while let Some((word, tail)) = rest.split_first() {
        if let Some((value, used)) = amount(rest) {
            normalized.push(value.to_string());
            rest = &rest[used..];
            continue;
        }
        rest = tail;
        let w = word.as_str();
        let pair = match w {
            "can't" | "cannot" => Some(("can", "not")),
            "won't" => Some(("will", "not")),
            "multiplied" if tail.first().is_some_and(|next| next == "by") => {
                normalized.push("times".into());
                rest = &tail[1..];
                continue;
            }
            "negative" | "minus" => {
                let point = tail.first().is_some_and(|w| w == "point");
                if tail
                    .get(usize::from(point))
                    .is_some_and(|n| n.starts_with(char::is_numeric) || spoken_number(n).is_some())
                {
                    normalized.push("minus".into());
                    if point {
                        normalized.push("0".into());
                    }
                    continue;
                }
                None
            }
            "dollar"
                if normalized
                    .last()
                    .is_some_and(|w: &String| w.starts_with(char::is_numeric)) =>
            {
                normalized.push("dollars".into());
                continue;
            }
            "equal" => {
                normalized.push("equals".into());
                continue;
            }
            _ if w.ends_with("n't") => Some((&w[..w.len() - 3], "not")),
            _ if w.strip_suffix("nt").is_some_and(|base| {
                "do does did is are was were has have had could should would must"
                    .split_whitespace()
                    .any(|verb| verb == base)
            }) =>
            {
                Some((&w[..w.len() - 2], "not"))
            }
            _ => w.rsplit_once('\'').and_then(|(base, suffix)| match suffix {
                "ll" => Some((base, "will")),
                "ve" => Some((base, "have")),
                "re" => Some((base, "are")),
                "m" => Some((base, "am")),
                _ => None,
            }),
        };
        if let Some((base, aux)) = pair {
            normalized.extend([base.to_owned(), aux.to_owned()]);
        } else {
            normalized.push(word.clone());
        }
    }
    normalized
}

// A single substituted letter can reverse an action or rename a person.
// Accept insertions, deletions and adjacent transpositions only.
fn typo(a: &str, b: &str) -> bool {
    let skip = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
    let a: Vec<_> = a.chars().skip(skip).collect();
    let b: Vec<_> = b.chars().skip(skip).collect();
    a.get(1..) == Some(&b)
        || b.get(1..) == Some(&a)
        || (a.len() >= 2 && b.len() >= 2 && a[0] == b[1] && a[1] == b[0] && a[2..] == b[2..])
}

fn protected(word: &str) -> bool {
    const DETAILS: &str = "can could should would will must may might probably maybe perhaps \
        possibly definitely certainly likely unlikely not never no without neither nor nothing \
        nobody none hundred thousand million billion trillion";
    word.contains(char::is_numeric) || DETAILS.split_ascii_whitespace().any(|term| term == word)
}

// Only trust a correction if the rest of the sentence matches exactly. A correction
// to a name or amount must never excuse dropping a negation elsewhere in the input.
fn corrected(input: &[String], result: &[String], source: &str) -> bool {
    if input.len() != result.len() + 2 {
        return false;
    }
    let Some(i) = input.iter().zip(result).position(|(a, b)| a != b) else {
        return false;
    };
    let marker = &input[i + 1];
    let old = &input[i];
    let new = &input[i + 2];
    input[i + 2..] == result[i..]
        && (marker == "sorry" || (marker == "no" && source.to_lowercase().contains(", no,")))
        && ((old.contains(char::is_numeric) && new.contains(char::is_numeric))
            || (!protected(old) && !protected(new)))
}

// Each spoken marker needs a real bullet at that position, with its content intact.
fn bulleted(input: &[String], result: &[String], output: &str) -> bool {
    let mut lines = output.lines();
    let mut remaining = input;
    // A spoken heading must survive as a separate line above the list.
    if let Some(heading) = output
        .lines()
        .next()
        .and_then(|line| line.trim().strip_suffix(':'))
    {
        let Some(items) = input.strip_prefix(normalize(heading).as_slice()) else {
            return false;
        };
        remaining = items;
        lines.next();
    }
    let [first, second, content @ ..] = remaining else {
        return false;
    };
    let count = lines.clone().count();
    for line in lines {
        let Some(item) = line.trim().strip_prefix(['-', '*', '•']) else {
            return false;
        };
        if !item.starts_with(' ') || item.trim().is_empty() {
            return false;
        }
        if first == "bullet" && second == "point" {
            let [marker, point, rest @ ..] = remaining else {
                return false;
            };
            if marker != first || point != second {
                return false;
            }
            let Some(next) = rest.strip_prefix(normalize(item).as_slice()) else {
                return false;
            };
            remaining = next;
        }
    }
    remaining.is_empty()
        || (matches!(second.as_str(), "bullet" | "bullets")
            && content == result
            && first.parse::<usize>() == Ok(count))
}

#[derive(Clone, Copy)]
enum Input {
    Dictation,
    Selection,
}

fn meaning_guard(source: &str, output: &str, mode: Input) -> Result<(), String> {
    let dictation = matches!(mode, Input::Dictation);
    let equation = arithmetic(source) || arithmetic(output);
    // Speech may turn into notation, but never rewrite a supplied equation.
    if equation
        && (!dictation || source.contains('='))
        && !crate::math::same_written_equations(source, output)
    {
        return Err("output changed a written equation".into());
    }
    // Algebraic expressions may contain only names, with no digits or equals sign.
    if !dictation {
        let operator = |c: &char| "+-*/%=()×÷−^&|~<>≤≥≠±√".contains(*c);
        if source
            .chars()
            .filter(operator)
            .ne(output.chars().filter(operator))
        {
            return Err("output changed a typed operator".into());
        }
    }
    let mut input = normalize(source);
    let result = normalize(output);
    if dictation {
        input.retain(|word| !matches!(word.as_str(), "um" | "uh"));
    }
    if input == result {
        return Ok(());
    }
    if !equation
        && dictation
        && (corrected(&input, &result, source) || bulleted(&input, &result, output))
    {
        return Ok(());
    }

    // A sentence starts with a capital even when the first word is misspelled.
    // Use interior capitals as name evidence, also protecting those names if moved.
    let names: std::collections::HashSet<_> = source
        .split(['.', '!', '?', '\n'])
        .flat_map(|sentence| tokens(sentence).skip(1))
        .filter(|raw| raw.starts_with(char::is_uppercase))
        .map(|raw| raw.to_lowercase().replace('’', "'"))
        .filter(|w| !matches!(w.as_str(), "i" | "um" | "uh"))
        .collect();
    let keep = |word: &&String| protected(word) || names.contains(*word);
    if input.iter().filter(keep).ne(result.iter().filter(keep)) {
        return Err("output changed a protected detail".into());
    }

    // Spell check can fix multiple typos, but every word must still be accounted for.
    // Contractions, amount formatting and punctuation already match after normalization.
    if !dictation {
        if input.len() == result.len()
            && input.iter().zip(&result).all(|(a, b)| a == b || typo(a, b))
        {
            return Ok(());
        }
        return Err("spell check changed the selection content".into());
    }

    // The number of words is not evidence that a rewrite is safe. Account
    // for each change in order, even when a model also adds or drops words.
    if !equation && natural_cleanup(&input, &result, output) {
        return Ok(());
    }
    Err("output changed the dictated content".into())
}

// Preserve the event, date and surrounding text when a calendar move is
// phrased as rescheduling. Do not infer a calendar meaning for other moves.
fn schedule(words: &[String]) -> Option<(&[String], &[String])> {
    let (verb, rest) = words.split_first()?;
    if !matches!(verb.as_str(), "move" | "reschedule") {
        return None;
    }
    let prep = rest
        .iter()
        .position(|w| matches!(w.as_str(), "to" | "for"))?;
    let event = &rest[..prep];
    let when = &rest[prep + 1..];
    let day = when.first()?;
    if !day.ends_with("day") && day != "tomorrow" {
        return None;
    }
    Some((if event == ["it"] { &[] } else { event }, when))
}

// Only drop an interruption of an ongoing verb phrase. "I like going",
// "looks like" and "you know the password" all have substantive meanings.
fn interruption(before: &[String], source: &[String]) -> Option<usize> {
    let previous = before.last()?.as_str();
    let ongoing = matches!(previous, "am" | "is" | "are" | "was" | "were");
    match source {
        // A suffix cannot distinguish an interruption from a comparison
        // ("like nothing"). Keep only first-person plans and movement.
        [like, going, to, _, ..]
            if like == "like"
                && going == "going"
                && to == "to"
                && matches!(before,[..,subject,verb] if
                (subject=="i" && matches!(verb.as_str(),"am"|"was"))
                || (subject=="we" && matches!(verb.as_str(),"are"|"were"))) =>
        {
            Some(1)
        }
        [you, know, verb, ..]
            if you == "you"
                && know == "know"
                && ((ongoing && verb.ends_with("ing"))
                    || matches!(previous, "i" | "we" | "they" | "he" | "she" | "it")) =>
        {
            Some(2)
        }
        _ => None,
    }
}

fn natural_cleanup(input: &[String], mut target: &[String], output: &str) -> bool {
    let mut source = input;
    let rendered = output.trim_end();
    // A terminal spoken punctuation command must be visible at the same end.
    if let [words @ .., mark] = input
        && mark == "period"
        && rendered.ends_with('.')
    {
        source = words;
    } else if let [words @ .., kind, mark] = input
        && mark == "mark"
        && (kind == "question" && rendered.ends_with('?')
            || kind == "exclamation" && rendered.ends_with('!'))
    {
        source = words;
    }
    let input = source;
    while let Some((word, rest)) = source.split_first() {
        let before = &input[..input.len() - source.len()];
        if target.first() == Some(word) {
            target = &target[1..];
        } else if let Some(n) = (1..=8.min(before.len()).min(source.len()))
            .rev()
            .find(|&n| {
                before.ends_with(&source[..n])
                    && (n > 1
                        || matches!(
                            word.as_str(),
                            "i" | "we" | "you" | "they" | "he" | "she" | "it"
                        ))
            })
        {
            // Bound the lookback and only remove an exact adjacent repetition.
            source = &source[n..];
            continue;
        } else if let Some(n) = interruption(before, source) {
            source = &source[n..];
            continue;
        } else if word == "new"
            && rest.first().is_some_and(|kind| {
                (kind == "line" && output.contains('\n'))
                    || (kind == "paragraph" && output.contains("\n\n"))
            })
        {
            source = &rest[1..];
            continue;
        } else if !((before.is_empty() || before == ["ok"] || before == ["okay"]) && word == "so"
            || word == "comma" && output.contains(','))
        {
            return schedule(source).is_some_and(|event| schedule(target) == Some(event));
        }
        source = rest;
    }
    target.is_empty()
}

pub(crate) fn dictation_guard(transcript: &str, output: &str) -> Result<(), String> {
    // Bare links and paths absorb trailing punctuation. Permit a new sentence
    // mark without stripping any characters that belonged to the original.
    let mut written = LITERAL.find_iter(output);
    let matches = LITERAL.find_iter(transcript).all(|source| {
        written.next().is_some_and(|literal| {
            let original = source.as_str();
            literal.as_str() == original
                || (original.contains(['/', '\\'])
                    && matches!(
                        literal.as_str().strip_prefix(original),
                        Some("." | "," | "!" | "?" | ";" | ":")
                    ))
        })
    });
    if !matches || written.next().is_some() {
        return Err("output changed a link, reference or code fragment".into());
    }
    meaning_guard(transcript, output, Input::Dictation)
}

pub(crate) fn spell_guard(selection: &str, output: &str) -> Result<(), String> {
    meaning_guard(selection, output, Input::Selection)
}

/// Minimal rule cleanup, used when the cleanup model fails or its output is rejected: trim and capitalize.
pub(crate) fn rules_cleanup(transcript: &str) -> String {
    // Capitalization can rename a variable, path or address.
    let text = transcript.trim();
    if transcript.contains('=') || LITERAL.find(text).is_some_and(|m| m.start() == 0) {
        return transcript.to_owned();
    }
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

/// Both dictation context and cursor spacing need only the preceding characters.
/// Skip the selection and following text entirely, regardless of their size.
pub(crate) fn before_cursor(text: &str, selection: Option<(usize, usize)>, chars: usize) -> &str {
    let end = selection.map_or(text.len(), |(offset, _)| {
        duma_platform::utf16_to_byte(text, offset)
    });
    let before = &text[..end];
    let start = before
        .char_indices()
        .rev()
        .nth(chars)
        .map_or(0, |(i, c)| i + c.len_utf8());
    &before[start..]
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
            ("five minus three", "5-3"),
            ("uh we we should go", "We should go."),
            (
                "move my meeting to Tuesday",
                "Reschedule my meeting for Tuesday.",
            ),
            (
                "move it to tomorrow after lunch",
                "Reschedule for tomorrow after lunch.",
            ),
            (
                "hello comma team new line we should go",
                "Hello, team.\nWe should go.",
            ),
        ] {
            assert_eq!(
                dictation_guard(source, output),
                Ok(()),
                "{source} → {output}"
            );
        }
    }

    #[test]
    fn spelling_allows_typos_and_contractions_but_keeps_interior_names() {
        for (source, output) in [
            ("Teh cat", "The cat."),
            ("Helo world", "Hello, world!"),
            ("Thsi works! Helo again.", "This works! Hello again."),
            ("I've sent it", "I have sent it."),
            ("I think I've finishd", "I think I have finished."),
            ("She doesnt know", "She doesn't know."),
            ("We’re ready", "We are ready."),
        ] {
            assert_eq!(spell_guard(source, output), Ok(()), "{source}");
        }
        for (source, output) in [
            ("Ask Xio", "Ask Xiao."),
            ("Sam called.", "Pam called."),
            ("we hired Pat", "we fired Pat"),
            ("Email the team", "Email the team now."),
            ("Email the team now", "Email the team."),
            ("approve hiring", "Reject layoffs."),
            ("2+2", "2-2"),
            ("2*2", "2/2"),
            ("n-1", "n+1"),
            ("x+y", "x-y"),
            ("a/b", "a*b"),
            ("2-x", "2+x"),
            ("x^y", "x y"),
            ("She doesnt know", "She does know."),
            ("I approve the plan.", "I reject the plan."),
            ("teh result is 2+2=5", "The result is 2+2=4"),
            ("1.5+3=", "1+5.3="),
        ] {
            assert!(spell_guard(source, output).is_err(), "{source}");
        }
    }

    #[test]
    fn amounts_can_change_format_but_not_value() {
        for (spoken, digits) in [
            ("one hundred and five", "105"),
            ("a hundred", "100"),
            ("a thousand", "1,000"),
            ("fifteen hundred", "1,500"),
            ("two hundred and fifty", "250"),
            ("one thousand and three", "1,003"),
            ("one hundred and twenty plus three equals", "120+3="),
        ] {
            assert_eq!(dictation_guard(spoken, digits), Ok(()), "{spoken}");
            assert!(
                dictation_guard(spoken, &format!("{digits}0")).is_err(),
                "{spoken}"
            );
        }
        assert!(dictation_guard("send 1, 000 copies", "Send 1,000 copies.").is_err());
        assert!(dictation_guard("send 12,34 copies", "Send 1234 copies.").is_err());
    }

    #[test]
    fn cleanup_distinguishes_interruptions_repetitions_and_list_layout_from_content() {
        for (spoken, result) in [
            (
                "so I was like going to the store",
                "So I was going to the store.",
            ),
            (
                "we were you know waiting for Sam",
                "We were waiting for Sam.",
            ),
            ("I, you know, want to help", "I want to help."),
            ("I want to I want to go", "I want to go."),
            ("we met at the at the store", "We met at the store."),
            ("bullet point milk bullet point eggs", "- milk\n- eggs"),
            (
                "bullet point call Pat bullet point do not send",
                "• Call Pat\n• Do not send",
            ),
        ] {
            assert_eq!(dictation_guard(spoken, result), Ok(()), "{spoken}");
        }
        for (spoken, result) in [
            (
                "this is like nothing I have seen",
                "This is nothing I have seen.",
            ),
            ("it is like spring", "It is spring."),
            ("this is like going to school", "This is going to school."),
            ("I was like swimming", "I was swimming."),
            ("I like going", "I am going."),
            ("I like going", "I going."),
            ("it looks like rain", "It looks rain."),
            ("you know the password", "The password."),
            ("do you know the password", "Do the password."),
            ("I was like going to call Pat", "I was going to call Pam."),
            ("I was like going to send", "I am going to send."),
            ("I want to I need to go", "I want to go."),
            ("I want to I want to go", "I will go."),
            ("we were you know not going", "We were going."),
            ("bullet point milk bullet point eggs", "Milk, eggs."),
            ("bullet point milk bullet point eggs", "- milk eggs"),
            (
                "bullet point milk and tea bullet point eggs",
                "- milk\n- and tea eggs",
            ),
            ("bullet point milk bullet point eggs", "- eggs\n- milk"),
        ] {
            assert!(
                dictation_guard(spoken, result).is_err(),
                "{spoken} -> {result}"
            );
        }
    }

    #[test]
    fn rendered_commands_and_amounts_preserve_payload_and_emphasis() {
        for (source, output) in [
            ("thanks period", "Thanks."),
            ("is it ready question mark", "Is it ready?"),
            ("it costs twenty dollars", "It costs $20."),
            ("it costs one dollar", "It costs $1."),
            ("send a thousand dollars", "Send $1,000."),
            (
                "ok so the meeting is at three pm",
                "OK, the meeting is at 3 PM.",
            ),
            (
                "shopping list bullet point milk bullet point eggs",
                "Shopping list:\n- milk\n- eggs",
            ),
        ] {
            assert_eq!(dictation_guard(source, output), Ok(()), "{source}");
        }
        for (source, output) in [
            ("thanks period", "Thanks?"),
            ("is it ready question mark", "Is it ready."),
            ("it costs twenty dollars", "It costs $21."),
            ("it costs twenty dollars", "It costs 20."),
            (
                "ok so the meeting is at three pm",
                "OK, the meeting is at 3 AM.",
            ),
            (
                "ok so the meeting is at three pm",
                "OK, the meeting is at 4 PM.",
            ),
            (
                "shopping list bullet point milk bullet point eggs",
                "Shopping list:\n- eggs\n- milk",
            ),
            (
                "shopping list bullet point milk bullet point eggs",
                "Shopping list:\n- milk",
            ),
            ("he had had enough", "He had enough."),
            ("very very good", "Very good."),
            ("bye bye now", "Bye now."),
        ] {
            assert!(dictation_guard(source, output).is_err(), "{source}");
        }
    }

    #[test]
    fn spoken_list_counts_are_preserved_by_layout() {
        let source = "three bullets feed the cat buy milk call home";
        assert!(dictation_guard(source, "- Feed the cat\n- Buy milk\n- Call home").is_ok());
        assert!(dictation_guard(source, "- Feed the cat\n- Buy milk and call home").is_err());
        assert!(dictation_guard(source, "- Feed the cat\n- Buy milk\n- Call work").is_err());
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
            ("we are likely to win", "We are unlikely to win."),
            ("I approve the plan", "I reject the plan."),
            ("please approve the plan", "Please reject the plan now."),
            ("we should move it to Friday", "We should cancel Friday."),
            (
                "move my call to Tuesday",
                "Reschedule my meeting for Tuesday.",
            ),
            (
                "move it to tomorrow after lunch",
                "Reschedule for tomorrow before lunch.",
            ),
            ("please accept this new offer", "Please decline this offer."),
            (
                "we should increase sales next week",
                "We should decrease sales by next week.",
            ),
            (
                "keep the item and discard the box",
                "Discard the item and keep the box today.",
            ),
            (
                "please approve the plan",
                "Please approve the plan and cancel it.",
            ),
            ("um please increase the price", "Please decrease the price."),
            ("approve hiring", "Reject layoffs."),
            ("approve hiring", "Reject the layoffs."),
            ("cost is 2+2", "Cost is 2-2."),
            ("3 × 4", "3 ÷ 4"),
            ("two plus two equals", "2+2=4"),
            ("two plus two equals", "2-2="),
            ("two plus two equals five", "2+2=4"),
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
    fn dictation_allows_new_punctuation_after_paths_without_changing_the_literal() {
        for literal in [
            "https://example.org/A?x=1",
            "/tmp/Notes.txt",
            r"C:\MyFile.txt",
        ] {
            let spoken = format!("read {literal}");
            assert!(
                dictation_guard(&spoken, &format!("Read {literal}.")).is_ok(),
                "{literal}"
            );
            assert!(
                dictation_guard(&spoken, &format!("Read {}.", literal.to_lowercase())).is_err()
            );
        }
        assert!(
            dictation_guard("read https://example.org/a?", "Read https://example.org/a.").is_err()
        );
        assert!(
            dictation_guard("read https://example.org/a", "Read https://example.org/a/.").is_err()
        );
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
    fn cursor_context_is_bounded_and_never_needs_the_selection_end() {
        assert_eq!(before_cursor("a\u{1f600}b", Some((1, usize::MAX)), 1), "a");
        assert_eq!(before_cursor("x\u{1f600}b", Some((3, 1)), 1), "\u{1f600}");
        assert_eq!(before_cursor("x\u{1f600}", None, 0), "");
        assert_eq!(before_cursor("abcdefghij", Some((4, 2)), 3), "bcd");
        assert_eq!(before_cursor("abc", None, 10), "abc");
    }
}
