//! Reuse the solver's expression boundaries and the writing guard's number vocabulary.
use super::SPAN;

pub(super) fn supplied_answer(after: &str) -> bool {
    let tail = after.trim_start();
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
        return !SPAN.find(number).is_some_and(|span| {
            let expr = span.as_str().trim_end();
            // Preserve a fraction as a supplied answer. A separate sum,
            // difference or product may have no equals sign of its own.
            span.start() == 0
                && (expr.contains('=')
                    || (expr.len() < 256
                        && expr.contains(['+', '-', '*'])
                        && super::equation(&format!("{expr}=")).is_some()))
        });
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

fn written_equations(text: &str) -> impl Iterator<Item = &str> {
    SPAN.find_iter(text)
        .map(|m| super::expression(m.as_str()))
        .filter(|s| {
            s.contains('=')
                || (s.contains(char::is_numeric)
                    && s.contains(['+', '-', '*', '/', '%', '^', '×', '÷', '−']))
        })
}

// The solver accepts only short variable names. Preserve longer identifiers
// next to operators without making those expressions eligible for solving.
fn identifiers(text: &str) -> impl Iterator<Item = &str> {
    static NAME: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\b[\p{L}_]\w+\b").expect("identifier"));
    NAME.find_iter(text).filter_map(|name| {
        let op = |c: char| "+-*/%^×÷−=".contains(c);
        (text[..name.start()]
            .trim_end_matches([' ', '\t'])
            .ends_with(op)
            || text[name.end()..]
                .trim_start_matches([' ', '\t'])
                .starts_with(op))
        .then_some(name.as_str())
    })
}

// Match whole spans in order, including spacing and any existing answer.
pub(crate) fn same_written_equations(source: &str, output: &str) -> bool {
    written_equations(source).eq(written_equations(output))
        && identifiers(source).eq(identifiers(output))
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
    fn only_voice_can_reformat() {
        assert!(spell_guard("a 2+2=", "A 2+2=").is_ok());
        assert!(spell_guard("a) 2+2=", "A) 2+2=").is_ok());
        assert!(spell_guard("a*2=10", "A*2=10").is_err());
        assert!(dictation_guard("two plus two equals five", "2+2=5").is_ok());
        assert!(spell_guard("teh total 2+2=", "The total 2+2=.").is_ok());
        assert!(spell_guard("teh total 2+2=", "The total 2 + 2 =.").is_err());
    }
}
