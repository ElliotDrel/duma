//! Reuse the solver's expression boundaries and the writing guard's number vocabulary.
use super::SPAN;

pub(super) fn supplied_answer(after: &str) -> bool {
    let tail = after.trim_start();
    // An answer may wrap once, but a blank line begins a separate paragraph.
    let gap = &after[..after.len() - tail.len()];
    if gap.matches('\n').count() > 1 {
        return false;
    }
    let first = tail
        .split(|c: char| !c.is_alphabetic())
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    // Only the expression starting at the number can establish a separate
    // equation. A later equals sign in “5 and 3+4=” belongs to another span.
    let number = tail
        .strip_prefix(['-', '+', '−'])
        .unwrap_or(tail)
        .trim_start();
    if number.trim_start_matches('.').starts_with(char::is_numeric) {
        let Some(span) = SPAN.find(number).filter(|m| m.start() == 0) else {
            return true;
        };
        if span.as_str().contains('=') {
            return false;
        }
        // A numbered list marker or a new line of prose starts a separate
        // item. Keep bare values, expressions and answers joined by "and".
        if gap.contains('\n') {
            let rest = number[span.end()..].lines().next().unwrap_or_default();
            if rest
                .strip_prefix('.')
                .is_some_and(|s| s.starts_with(char::is_whitespace) && !s.trim().is_empty())
            {
                return false;
            }
            if let Some(word) = rest.split_whitespace().next()
                && word.starts_with(char::is_alphabetic)
                && !word.eq_ignore_ascii_case("and")
                && !word.eq_ignore_ascii_case("or")
            {
                return false;
            }
        }
        return true;
    }
    tail.starts_with(['$', '€', '£'])
        || (first == "a"
            && tail.split_whitespace().nth(1).is_some_and(|scale| {
                matches!(
                    scale.to_ascii_lowercase().as_str(),
                    "hundred" | "thousand" | "million" | "billion"
                )
            }))
        || crate::text::spoken_number(&first).is_some()
        || matches!(
            first.as_str(),
            "negative" | "minus" | "point" | "half" | "unknown" | "undefined"
        )
}

fn written_equations(text: &str) -> impl Iterator<Item = (&str, &str, &str)> {
    SPAN.find_iter(text).filter_map(|m| {
        let expr = super::expression(m.as_str());
        let op = |c: char| "+-*/%^×÷−=".contains(c);
        if !(expr.contains('=') || expr.contains(char::is_numeric) && expr.contains(op)) {
            return None;
        }
        // An unsupported identifier can sit just outside a numeric span. Include
        // its operand only at the edge of this calculation, not elsewhere in prose.
        let boundary = |c: char| !(c.is_alphanumeric() || c == '_');
        let left = if m.as_str().trim_start().starts_with(op) {
            text[..m.start()]
                .rsplit(boundary)
                .next()
                .unwrap_or_default()
        } else {
            ""
        };
        let right = if expr.ends_with(op)
            && (!expr.ends_with('=') || !m.as_str().ends_with(char::is_whitespace))
        {
            text[m.end()..].split(boundary).next().unwrap_or_default()
        } else {
            ""
        };
        Some((left, expr, right))
    })
}

// Match whole spans in order, including spacing and any existing answer.
pub(crate) fn same_written_equations(source: &str, output: &str) -> bool {
    written_equations(source).eq(written_equations(output))
}

#[cfg(test)]
mod tests {
    use crate::text::{dictation_guard, spell_guard};

    #[test]
    fn reject_even_correct_guesses_and_ambiguous_corrections() {
        for (source, response) in [
            ("two plus two equals", "2+2=4"),
            ("two plus two equals", "2+2=9"),
            ("two plus two equals", "four"),
            ("two plus two equals five", "2+2=4"),
            ("two plus three, no, four equals", "2+4="),
            ("two plus three equals", "23="),
            ("two plus three equals", "2-3="),
            ("two plus three equals", "2+8="),
            ("one two plus three equals", "12+3="),
            ("2^3=", "2*3="),
            ("foo*2=10", "boo*2=10"),
            ("foo * 2=10", "boo * 2=10"),
            ("2 * foo = 10", "2 * boo = 10"),
            ("2+2=", "2+2= four"),
            ("2+2=5", "2+2="),
            ("2+2", "2+2="),
            ("2+2= and 3+4=", "2+2=7"),
            ("2+2= and 3+4=5", "2+2=5 and 3+4="),
        ] {
            assert!(
                dictation_guard(source, response).is_err(),
                "{source} -> {response}"
            );
            assert!(
                spell_guard(source, response).is_err(),
                "{source} -> {response}"
            );
        }
    }

    #[test]
    fn spelling_near_prose_operators_does_not_rename_variables() {
        for (source, corrected) in [
            ("teh - notes 2+2=", "the - notes 2+2="),
            ("helo-world and 2+2=", "hello-world and 2+2="),
            ("teh + notes and foo*2=10", "the + notes and foo*2=10"),
            ("2+2= teh total", "2+2= the total"),
        ] {
            assert_eq!(spell_guard(source, corrected), Ok(()), "{source}");
        }
        for (source, changed) in [
            ("teh - notes foo*2=10", "the - notes boo*2=10"),
            ("teh + notes 2 * foo = 10", "the + notes 2 * boo = 10"),
            ("2+2=foo", "2+2=boo"),
        ] {
            assert!(spell_guard(source, changed).is_err(), "{source}");
        }
    }

    #[test]
    fn only_voice_can_reformat() {
        assert!(spell_guard("a 2+2=", "A 2+2=").is_ok());
        assert!(spell_guard("a) 2+2=", "A) 2+2=").is_ok());
        assert!(spell_guard("a*2=10", "A*2=10").is_err());
        assert!(dictation_guard("two plus two equals five", "2+2=5").is_ok());
        assert!(spell_guard("teh total 2+2=", "The total 2+2=.").is_ok());
        assert!(spell_guard("teh total 2+2=", "The total 2 + 2 =.").is_err());
    }
}
