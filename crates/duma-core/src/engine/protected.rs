//! Protect document literals from edits, even with a server that ignores masking. Require an ordered,
//! complete set of markers. A malformed response never reaches the clipboard.
use crate::math;
use anyhow::{Result, ensure};
use regex::Regex;
use std::fmt::Write;
use std::sync::LazyLock;

pub(super) const PREFIX: &str = "__DUMA_KEEP_";
const INVALID: &str = "A link, reference or code fragment changed. Nothing was replaced.";
static LITERAL: LazyLock<Regex> = LazyLock::new(|| {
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

pub(super) struct Protected<'a> {
    pub text: String,
    entries: Vec<&'a str>,
}

/// Offsets refer to the original plain selection, which existing servers
/// already accept. Never persist model placeholders as a user's result.
pub(super) fn ranges(source: &str) -> Vec<(usize, usize)> {
    let mut byte = 0;
    let mut offset = 0;
    LITERAL
        .find_iter(source)
        .map(|m| {
            let start = offset + source[byte..m.start()].encode_utf16().count();
            offset = start + m.as_str().encode_utf16().count();
            byte = m.end();
            (start, offset)
        })
        .collect()
}

impl<'a> Protected<'a> {
    pub(super) fn new(source: &'a str) -> Result<Self> {
        ensure!(!source.contains(PREFIX), INVALID);
        let mut entries = Vec::new();
        let mut text = String::new();
        let mut offset = 0;
        for m in LITERAL.find_iter(source) {
            text.push_str(&source[offset..m.start()]);
            write!(text, "{PREFIX}{}__", entries.len())?;
            entries.push(m.as_str());
            offset = m.end();
        }
        text.push_str(&source[offset..]);
        Ok(Self { text, entries })
    }

    pub(super) fn corrected(&self, output: &str) -> Result<String> {
        let candidate = Protected::new(output)?;
        ensure!(candidate.entries == self.entries, INVALID);
        layout(&self.text, &candidate.text)
    }

    /// Expand model markers before math. A private-use mask of the same
    /// UTF-16 length keeps History highlights aligned with restored links.
    pub(super) fn finish(
        &self,
        output: &str,
        mode: math::Mode,
        evidence: &mut serde_json::Map<String, serde_json::Value>,
    ) -> Result<String> {
        const MASK: char = '\u{e000}';
        let restored = self.restore(output)?;
        if self.entries.is_empty() || matches!(mode, math::Mode::Inline(false)) {
            return Ok(math::finish(restored, mode, evidence));
        }
        ensure!(!restored.contains(MASK), INVALID);
        let mut masked = String::new();
        let mut offset = 0;
        for m in LITERAL.find_iter(&restored) {
            masked.push_str(&restored[offset..m.start()]);
            masked.extend(std::iter::repeat_n(MASK, m.as_str().encode_utf16().count()));
            offset = m.end();
        }
        masked.push_str(&restored[offset..]);
        let solved = math::finish(masked, mode, evidence);
        let mut result = String::new();
        let mut rest = solved.as_str();
        for entry in &self.entries {
            let (head, tail) = rest
                .split_once(MASK)
                .ok_or_else(|| anyhow::anyhow!(INVALID))?;
            result.push_str(head);
            result.push_str(entry);
            let skip = (entry.encode_utf16().count() - 1) * MASK.len_utf8();
            rest = tail.get(skip..).ok_or_else(|| anyhow::anyhow!(INVALID))?;
        }
        result.push_str(rest);
        Ok(result)
    }

    pub(super) fn restore(&self, output: &str) -> Result<String> {
        let mut rest = output;
        let mut text = String::new();
        for (index, entry) in self.entries.iter().enumerate() {
            let Some((head, next)) = rest.split_once(PREFIX) else {
                anyhow::bail!(INVALID)
            };
            let Some(tail) = next.strip_prefix(&format!("{index}__")) else {
                anyhow::bail!(INVALID)
            };
            text.push_str(head);
            text.push_str(entry);
            rest = tail;
        }
        ensure!(!rest.contains(PREFIX), INVALID);
        text.push_str(rest);
        // A model can copy both the token and a made-up destination.
        ensure!(
            LITERAL
                .find_iter(&text)
                .map(|m| m.as_str())
                .eq(self.entries.iter().copied()),
            INVALID
        );
        Ok(text)
    }
}

const LAYOUT: &str = "The paragraph layout changed. Nothing was replaced.";

fn marker(line: &str) -> Option<&str> {
    static STRUCTURE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:(?:#{1,6}|[*>+-]|[0-9]+[.)])(?:[ \t]+|$))+").expect("paragraph markers")
    });
    STRUCTURE.find(line).map(|m| m.as_str())
}

/// Reapply the exact leading, trailing, blank-line and hard-break bytes.
/// Inside a paragraph preserve tabs, repeated spaces and nonbreaking spaces
/// by word boundary. Refuse to guess their positions after a word-count change.
pub(super) fn layout(source: &str, output: &str) -> Result<String> {
    let mut lines = output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let mut result = String::new();
    for line in source.split_inclusive('\n') {
        let body = line.trim();
        if body.is_empty() {
            result.push_str(line);
            continue;
        }
        let corrected = lines.next().ok_or_else(|| anyhow::anyhow!(LAYOUT))?;
        // Never turn a heading, quote or list item into a different block.
        ensure!(marker(body) == marker(corrected), LAYOUT);
        result.push_str(&line[..line.len() - line.trim_start().len()]);
        if body.contains("  ") || body.chars().any(|c| c != ' ' && c.is_whitespace()) {
            let mut words = corrected.split_whitespace();
            let mut tail = body;
            for word in body.split_whitespace() {
                let (gap, next) = tail.split_once(word).expect("word from the same line");
                result.push_str(gap);
                result.push_str(words.next().ok_or_else(|| anyhow::anyhow!(LAYOUT))?);
                tail = next;
            }
            ensure!(words.next().is_none(), LAYOUT);
        } else {
            result.push_str(corrected);
        }
        result.push_str(&line[line.trim_end().len()..]);
    }
    ensure!(lines.next().is_none(), LAYOUT);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn answer_offsets_follow_the_restored_reference() {
        let source = "[same](https://a.test/3+4=) 3+4=";
        let p = Protected::new(source).unwrap();
        let mut evidence = serde_json::Map::new();
        let out = p
            .finish(&p.text, math::Mode::Selection, &mut evidence)
            .unwrap();
        assert_eq!(out, format!("{source}7"));
        let n = source.encode_utf16().count();
        assert_eq!(evidence["math_ranges"], serde_json::json!([[n, n + 1]]));
        assert_eq!(evidence["math_undo"], serde_json::json!([[[n, n + 1, ""]]]));
    }
    #[test]
    fn references_must_survive_once_in_order() {
        let source =
            "[Assistant quote](t3-citation://v1/a) teh [Assistant quote](t3-citation://v1/b)";
        let p = Protected::new(source).unwrap();
        assert_eq!(p.text, "__DUMA_KEEP_0__ teh __DUMA_KEEP_1__");
        assert_eq!(
            p.restore(&p.text.replace("teh", "the")).unwrap(),
            source.replace("teh", "the")
        );
        for bad in [
            "",
            "__DUMA_KEEP_1__ __DUMA_KEEP_0__",
            "__DUMA_KEEP_0__ __DUMA_KEEP_0__ __DUMA_KEEP_1__",
        ] {
            assert!(p.restore(bad).is_err());
        }
    }
    #[test]
    fn ordinary_alternatives_are_words_but_paths_are_literal() {
        let words = "and/or km/h tomorow/today a-long-hyphenated-phrase";
        assert_eq!(ranges(words), Vec::<(usize, usize)>::new());
        let expected = words.replace("tomorow", "tomorrow");
        assert_eq!(
            Protected::new(words).unwrap().corrected(&expected).unwrap(),
            expected
        );
        let paths = "src/main.rs folder/sub/file ./name /tmp/report";
        assert_eq!(
            Protected::new(paths).unwrap().entries,
            paths.split_whitespace().collect::<Vec<_>>()
        );
    }

    #[test]
    fn duplicate_labels_and_paths_remain_literal() {
        let s = r#"[same](https://a.test/a\(b\)?x=1) [same](https://b.test) "C:\some path\doc" `teh_code` /tmp/report"#;
        let p = Protected::new(s).unwrap();
        assert_eq!(p.entries.len(), 5);
        assert_eq!(
            Protected::new("alice+tag@example.com").unwrap().entries,
            ["alice+tag@example.com"]
        );
        assert_eq!(p.restore(&p.text).unwrap(), s);
    }
    #[test]
    fn reconstructs_exact_spacing_or_declines() {
        assert_eq!(
            layout(
                "\tTeh\u{a0}cat  \r\n \r\n\tRna\tfast\n",
                "The cat\nRan fast"
            )
            .unwrap(),
            "\tThe\u{a0}cat  \r\n \r\n\tRan\tfast\n"
        );
        assert!(layout("Teh\tcat", "The blue cat").is_err());
        assert!(layout("one\ntwo", "one two").is_err());
        assert!(layout("## Title\n  - child", "Title\nchild").is_err());
        assert_eq!(
            layout("## Title\n  - teh", "## Title\n- the").unwrap(),
            "## Title\n  - the"
        );
    }
}
