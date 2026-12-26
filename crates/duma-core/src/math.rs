//! Solve only complete, bounded math spans. Prose and invalid equations pass through verbatim.
use num_rational::BigRational as Number;
use num_traits::{One, Signed, Zero};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

mod guard;
pub(crate) use guard::same_written_equations;

#[derive(Default)]
struct Solution {
    text: String,
    ranges: Vec<(usize, usize)>,
    undo: Vec<Vec<(usize, usize, String)>>,
}

impl Solution {
    // Each inverse is relative to the saved result, in UTF-16. Only changed
    // whitespace and positions are needed, never a second copy of private text.
    fn append(&mut self, expr: &str, separator: &str, answer: &str, offset: usize) -> usize {
        let spaced = space_products(expr);
        let end = offset + spaced.encode_utf16().count();
        let start = end + separator.len();
        let answer_end = start + answer.encode_utf16().count();
        self.ranges.push((start, answer_end));
        let mut inverse = vec![(end, answer_end, String::new())];
        if spaced != expr {
            for ((i, _), (j, _)) in expr.match_indices('*').zip(spaced.match_indices('*')) {
                let left = expr[..i].trim_end().len();
                let right = expr.len() - expr[i + 1..].trim_start().len();
                let star = offset + spaced[..j].encode_utf16().count();
                inverse.push((star - 1, star + 2, expr[left..right].to_owned()));
            }
        }
        self.undo.push(inverse);
        self.text.push_str(&spaced);
        self.text.push_str(separator);
        self.text.push_str(answer);
        answer_end
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Mode {
    Inline(bool),
    Selection,
}

pub(crate) fn finish(text: String, mode: Mode, evidence: &mut Map<String, Value>) -> String {
    if matches!(mode, Mode::Inline(false)) {
        evidence.insert("math_status".into(), json!("disabled"));
        return text;
    }
    let equals = text.matches('=').count();
    let (result, preprocessing) = match mode {
        Mode::Selection if equals == 0 => (solve_selection(&text), "whole_selection"),
        Mode::Selection => (solve(&text), "selection"),
        Mode::Inline(_) if equals == 0 => (Solution::default(), "after_cleanup"),
        Mode::Inline(_) => (solve(&text), "after_cleanup"),
    };
    let count = result.ranges.len();
    let reason = if count != 0 {
        "solved"
    } else if equals == 0 && matches!(mode, Mode::Inline(_)) {
        "no_equals"
    } else {
        "no_eligible_equation"
    };
    evidence.insert(
        "solver".into(),
        json!({
            "matched_ranges": count, "equals": equals, "preprocessing": preprocessing,
            "reason": if count == 0 { "no_supported_unanswered_equation" } else { "solved" },
        }),
    );
    evidence.insert("math_status".into(), json!(reason));
    if count == 0 {
        return text;
    }
    evidence.insert("math_ranges".into(), json!(result.ranges));
    evidence.insert("math_undo".into(), json!(result.undo));
    result.text
}

// Don't restart inside an unsupported expression or a word. Keep newlines as boundaries.
static SPAN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:[0-9]+(?:,[0-9]+)*(?:\.[0-9]+)?|\.[0-9]+|\b(?:[A-Z]{1,8}|[a-z])\b|[()*/%^·&|~\p{Sm}-]|[ \t])+",
    )
    .expect("math span")
});

/// Only an explicit selection gives us permission to infer a missing equals sign.
/// Parse the entire selection so prose, phone numbers and dates stay untouched.
fn solve_selection(text: &str) -> Solution {
    static DATE_OR_PHONE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[0-9]+(?:[-/][0-9]+){2,}$").expect("date or phone"));
    if text.contains('=') {
        return solve(text);
    }
    let expr = text.trim();
    if expr.len() > 256
        || !expr.trim_start_matches('-').contains(['+', '-', '*', '/'])
        || DATE_OR_PHONE.is_match(expr)
        || expr.starts_with("- ")
        || !expr.bytes().all(|b| b"0123456789.,()+-*/% \t".contains(&b))
    {
        return Solution::default();
    }
    let Some(answer) = equation(&format!("{expr}=")) else {
        return Solution::default();
    };
    let separator = if expr.contains([' ', '\t', '*']) {
        " = "
    } else {
        "="
    };
    let mut result = Solution::default();
    let prefix = &text[..text.len() - text.trim_start().len()];
    result.text.push_str(prefix);
    result.append(expr, separator, &answer, prefix.encode_utf16().count());
    result.text.push_str(&text[text.trim_end().len()..]);
    result
}

fn space_products(expr: &str) -> String {
    expr.split('*')
        .map(str::trim)
        .collect::<Vec<_>>()
        .join(" * ")
}

fn expression(span: &str) -> &str {
    let mut expr = span.trim();
    // List markers and isolated prose words are outside the equation.
    if let Some((prefix, rest)) = expr.split_once(char::is_whitespace)
        && (matches!(prefix, "-" | "*" | "**")
            || prefix
                .strip_suffix(')')
                .is_some_and(|n| !n.is_empty() && n.chars().all(char::is_alphanumeric))
            || (prefix.chars().all(char::is_alphabetic)
                && rest
                    .trim_start()
                    .starts_with(|c: char| c.is_ascii_digit() || c == '(')))
    {
        expr = rest.trim_start();
    }
    expr
}

/// Answer ranges are half-open UTF-16 offsets into the final text for History.
fn solve(text: &str) -> Solution {
    if !text.contains('=') {
        return Solution::default();
    }
    let mut result = Solution::default();
    let mut cursor = 0;
    let mut offset = 0;
    for m in SPAN.find_iter(text) {
        let span = m.as_str();
        let mut expr = expression(span);
        let mut trailing = 0;
        if let Some((head, tail)) = expr.rsplit_once(char::is_whitespace)
            && head.trim_end().ends_with('=')
            && matches!(tail, "a" | "I" | "A")
            && text[m.end()..].starts_with(char::is_alphabetic)
        {
            trailing = expr.len() - head.trim_end().len();
            expr = head.trim_end();
        }
        if !expr.contains('=') || expr.len() > 256 {
            continue;
        }
        let end = m.start() + span.trim_end().len() - trailing;
        let start = end - expr.len();
        let before = &text[..start];
        let after = &text[end..];
        if before.ends_with(|c: char| c.is_alphanumeric() || "_.$".contains(c))
            || before.trim_end_matches([' ', '\t']).ends_with('!')
            || after.starts_with(|c: char| c.is_alphanumeric() || c == '_')
            || after.trim_start().starts_with("->")
            || guard::supplied_answer(after)
        {
            continue;
        }
        let Some(answer) = equation(expr) else {
            continue;
        };
        result.text.push_str(&text[cursor..start]);
        offset += text[cursor..start].encode_utf16().count();
        offset = result.append(expr, "", &answer, offset);
        cursor = end;
    }
    result.text.push_str(&text[cursor..]);
    result
}

// A linear expression is a*x + b. Reject nonlinear operations at the point of use.
#[derive(Default)]
struct Linear {
    a: Number,
    b: Number,
}

struct Parser<'a> {
    rest: &'a str,
    variable: Option<&'a str>,
}

impl<'a> Parser<'a> {
    fn eat(&mut self, ch: char) -> bool {
        self.rest = self.rest.trim_start();
        if let Some(rest) = self.rest.strip_prefix(ch) {
            self.rest = rest;
            true
        } else {
            false
        }
    }

    fn sum(&mut self) -> Option<Linear> {
        let mut x = self.product()?;
        while self.eat('+') || self.rest.starts_with('-') {
            let y = self.product()?;
            x.a += y.a;
            x.b += y.b;
        }
        Some(x)
    }

    fn product(&mut self) -> Option<Linear> {
        let mut x = self.atom()?;
        loop {
            if self.eat('*') {
                let y = self.atom()?;
                if !x.a.is_zero() && !y.a.is_zero() {
                    return None;
                }
                x.a = x.a * &y.b + y.a * &x.b;
                x.b *= y.b;
            } else if self.eat('/') {
                let y = self.atom()?;
                if !y.a.is_zero() || y.b.is_zero() {
                    return None;
                }
                x.a /= &y.b;
                x.b /= y.b;
            } else {
                return Some(x);
            }
        }
    }

    fn atom(&mut self) -> Option<Linear> {
        let negative = self.eat('-');
        let mut x = if self.eat('(') {
            let x = self.sum()?;
            if !self.eat(')') {
                return None;
            }
            x
        } else if self.rest.starts_with(char::is_alphabetic) {
            let name = self.take_while(char::is_alphabetic);
            if self.variable.replace(name).is_some_and(|v| v != name) {
                return None;
            }
            Linear {
                a: Number::one(),
                ..Linear::default()
            }
        } else {
            let raw = self.take_while(|c| c.is_ascii_digit() || c == ',');
            let mut groups = raw.split(',');
            let first = groups.next()?;
            if raw.contains(',') && (first.len() > 3 || groups.any(|g| g.len() != 3)) {
                return None;
            }
            let mut digits = raw.replace(',', "");
            let fraction = if let Some(tail) = self.rest.strip_prefix('.') {
                self.rest = tail;
                self.take_while(|c| c.is_ascii_digit())
            } else {
                ""
            };
            digits.push_str(fraction);
            let b = Number::new(
                digits.parse().ok()?,
                format!("1{}", "0".repeat(fraction.len())).parse().ok()?,
            );
            Linear {
                b,
                ..Linear::default()
            }
        };
        if negative {
            x.a = -x.a;
            x.b = -x.b;
        }
        if self.eat('%') {
            x.a /= Number::from_integer(100.into());
            x.b /= Number::from_integer(100.into());
        }
        Some(x)
    }

    fn take_while(&mut self, f: impl Fn(char) -> bool) -> &'a str {
        let (token, rest) = self
            .rest
            .split_at(self.rest.find(|c| !f(c)).unwrap_or(self.rest.len()));
        self.rest = rest;
        token
    }
}

fn equation(expr: &str) -> Option<String> {
    // An ISO date followed by a label is not a subtraction problem.
    if let Some(date) = expr.strip_suffix('=').map(str::trim_end)
        && date.len() == 10
        && date.bytes().enumerate().all(|(i, c)| {
            if matches!(i, 4 | 7) {
                c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
    {
        return None;
    }
    let mut parser = Parser {
        rest: expr,
        variable: None,
    };
    let left = parser.sum()?;
    if !parser.eat('=') {
        return None;
    }

    if parser.rest.is_empty()
        && parser.variable.is_none()
        && expr.contains(['+', '-', '*', '/', '%'])
    {
        let gap = if expr.strip_suffix('=')?.ends_with(char::is_whitespace) {
            " "
        } else {
            ""
        };
        return Some(format!("{gap}{}", render(&left.b, expr)));
    }
    let right = parser.sum()?;
    let name = parser.variable?;
    let (lhs, rhs) = expr.split_once('=')?;
    if lhs.trim() == name || rhs.trim() == name {
        return None;
    }
    let coefficient = left.a - right.a;
    if !expr.contains(['+', '-', '*', '/']) || !parser.rest.is_empty() || coefficient.is_zero() {
        return None;
    }
    let result = (right.b - left.b) / coefficient;
    Some(format!(" -> {name}={}", render(&result, expr)))
}

fn integer(s: &str, expr: &str) -> String {
    if !expr.contains(',') {
        return s.to_owned();
    }
    let mut out = String::new();
    for (i, c) in s.char_indices() {
        if i > 0 && !s[..i].ends_with('-') && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn render(n: &Number, expr: &str) -> String {
    let whole = |v: &str| integer(v, expr);
    if n.is_integer() {
        return whole(&n.to_integer().to_string());
    }
    let scale = Number::from_integer(100_000.into());
    let rounded = (n * scale).round().to_integer();
    let mut out = String::new();
    if expr.contains('/') || expr.contains(char::is_alphabetic) || rounded.is_zero() {
        let fraction = format!(
            "{}/{}",
            whole(&n.numer().to_string()),
            whole(&n.denom().to_string())
        );
        if expr.trim_end_matches('=').trim() != fraction {
            out.push_str(&fraction);
            out.push('=');
        }
    }
    if rounded.is_negative() {
        out.push('-');
    }
    let digits = format!("{:06}", rounded.abs());
    let (units, decimal) = digits.split_at(digits.len() - 5);
    out.push_str(&whole(units));
    // A reduced denominator with any other prime factor repeats in base ten.
    let mut d = n.denom().clone();
    for factor in [2_u8, 5] {
        while (&d % factor).is_zero() {
            d /= factor;
        }
    }
    let places = if d.is_one() && !rounded.is_zero() {
        decimal.trim_end_matches('0')
    } else {
        decimal
    };
    if !places.is_empty() {
        out.push('.');
        out.push_str(places);
    }
    if !d.is_one() {
        out.push_str("...");
    }
    out
}

#[cfg(test)]
mod tests {
    fn solve(text: &str) -> String {
        super::finish(
            text.into(),
            super::Mode::Inline(true),
            &mut serde_json::Map::new(),
        )
    }

    fn solve_selection(text: &str) -> String {
        super::finish(
            text.into(),
            super::Mode::Selection,
            &mut serde_json::Map::new(),
        )
    }

    #[test]
    fn each_inverse_restores_only_its_source_including_inferred_equals_and_product_spacing() {
        for (source, expected) in [
            (
                "📝 2*3= and 4  *\t5*2= and 2+2=5",
                vec![
                    "📝 2*3= and 4 * 5 * 2=40 and 2+2=5",
                    "📝 2 * 3=6 and 4  *\t5*2= and 2+2=5",
                ],
            ),
            ("  (2*3)/4\r\n", vec!["  (2*3)/4\r\n"]),
            ("x*2=10", vec!["x*2=10"]),
            ("2+2=\n5 and 3+4=", vec!["2+2=\n5 and 3+4="]),
            ("2+2=\r\n  5 and 3*4=", vec!["2+2=\r\n  5 and 3*4="]),
        ] {
            let mut evidence = serde_json::Map::new();
            let result = super::finish(source.into(), super::Mode::Selection, &mut evidence);
            let undo: Vec<Vec<(usize, usize, String)>> =
                serde_json::from_value(evidence["math_undo"].clone()).unwrap();
            assert_eq!(undo.len(), expected.len());
            let restore = |mut edits: Vec<(usize, usize, String)>| {
                let mut units: Vec<_> = result.encode_utf16().collect();
                edits.sort_by_key(|e| std::cmp::Reverse(e.0));
                for (start, end, original) in edits {
                    units.splice(start..end, original.encode_utf16());
                }
                String::from_utf16(&units).unwrap()
            };
            for (edits, exact) in undo.iter().zip(expected) {
                assert_eq!(restore(edits.clone()), exact);
            }
            assert_eq!(restore(undo.into_iter().flatten().collect()), source);
        }
    }

    #[test]
    fn history_offsets_include_emoji_and_spacing_but_highlight_only_answers() {
        let super::Solution { text, ranges, .. } = super::solve("📝 2*3= and 1/2=");
        let units = text.encode_utf16().collect::<Vec<_>>();
        let answers = ranges
            .into_iter()
            .map(|(start, end)| String::from_utf16(&units[start..end]).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(answers, ["6", "0.5"]);
    }

    #[test]
    fn only_a_whole_selected_calculation_can_omit_equals() {
        for (input, expected) in [
            ("52,000 + 46,000", "52,000 + 46,000 = 98,000"),
            ("  2+3\r\n", "  2+3=5\r\n"),
            ("(108-92)/(6*3)", "(108-92)/(6 * 3) = 8/9=0.88889..."),
            ("10 - 3", "10 - 3 = 7"),
        ] {
            assert_eq!(solve_selection(input), expected);
            assert_eq!(solve_selection(expected), expected);
            assert_eq!(solve(input), input);
        }
        for input in [
            "teh cost is 52,000 + 46,000",
            "2026-12-14",
            "12/14/2026",
            "317-555-0100",
            "-123",
            "42",
            "1/0",
            "2+2=4",
            "2+3\n4+5",
        ] {
            assert_eq!(solve_selection(input), input);
        }
    }

    #[test]
    fn examples() {
        for (source, expected) in [
            (
                "the answer is 1440000/120000= and that means...",
                "the answer is 1440000/120000=12 and that means...",
            ),
            ("900,000+180,000=", "900,000+180,000=1,080,000"),
            ("900000+180000=", "900000+180000=1080000"),
            ("3250=1400+(CS+1140)", "3250=1400+(CS+1140) -> CS=710"),
            ("(108-92)/(6*3)=", "(108-92)/(6 * 3)=8/9=0.88889..."),
            (
                "((200 * 8)+(600 * 12))/(600+500)=",
                "((200 * 8)+(600 * 12))/(600+500)=8",
            ),
            (
                "  1/2=, 1/6=\r\n-2 * 3=  ",
                "  1/2=0.5, 1/6=0.16667...\r\n-2 * 3=-6  ",
            ),
            ("0.1+0.2= and 20%*50=", "0.1+0.2=0.3 and 20% * 50=10"),
            ("x*3-1=2+x", "x * 3-1=2+x -> x=3/2=1.5"),
            ("a 2+2= and 3+4= I think", "a 2+2=4 and 3+4=7 I think"),
            ("- 2+2=\nHomework - 12/4=", "- 2+2=4\nHomework - 12/4=3"),
            ("x+5=2", "x+5=2 -> x=-3"),
            ("3 + 4 = and 5 - 3 =", "3 + 4 = 7 and 5 - 3 = 2"),
            ("2/4=", "2/4=1/2=0.5"),
            ("1. 2+2=\n2. 3+3=", "1. 2+2=4\n2. 3+3=6"),
            ("2+2=\n\n3 people coming", "2+2=4\n\n3 people coming"),
            ("2+2=\r\n \r\n5", "2+2=4\r\n \r\n5"),
            ("2+2=\n3 apples", "2+2=4\n3 apples"),
            ("- 2+2=\n- 3 apples", "- 2+2=4\n- 3 apples"),
            ("2+2=\n5+3=", "2+2=4\n5+3=8"),
            ("2+2=\n-5+3=", "2+2=4\n-5+3=-2"),
            ("2+2=\n3+4=", "2+2=4\n3+4=7"),
            ("2+2=\n5 and 3+4=", "2+2=\n5 and 3+4=7"),
            ("2+2=\r\n  5 and 3*4=", "2+2=\r\n  5 and 3 * 4=12"),
            ("0.000001*1=", "0.000001 * 1=1/1000000=0.00000"),
            ("1) 2+2=\na) 4-3=", "1) 2+2=4\na) 4-3=1"),
            ("1/128=", "1/128=0.00781"),
        ] {
            assert_eq!(solve(source), expected, "{source}");
            assert_eq!(solve(expected), expected, "second pass over {expected}");
        }
    }
    #[test]
    fn ambiguous_or_unsupported() {
        for s in [
            "2026-12-14 = Monday",
            "x=2",
            "x=-3",
            "let x = 1/2",
            "1=1",
            "2=",
            "2+2=5",
            "2+2= five",
            "2+2= $5",
            "2+2= a hundred",
            "2+2=\n5",
            "2+2=\n5+1",
            "2+2=\n5+3",
            "2+2=\n-5",
            "2+2=\n- 5",
            "2+2=\n+5",
            "2+2=\n−5",
            "2+2=\n-.5",
            "2+2=\n-1/2",
            "4/0=",
            "x*x=4",
            "1+2==",
            "(3+2=",
            "1,00+2=",
            "x+y=5",
            "2^3+1=",
            "2&3+1=",
            "2 | 3+1=",
            "2! 3+1=",
            "2 ~ 3+1=",
            "2 ⊕ 3+1=",
            "2 × 3+1=",
            "2 ÷ 3+1=",
            "2 − 3+1=",
            "3+1=  × 2",
            "2 + 2 = 4 -> 2+2=4",
            "version2+2=",
            "2+2=foo",
            "no * change",
            "3+2= 5",
        ] {
            assert_eq!(solve(s), s, "{s}");
        }
    }
}
