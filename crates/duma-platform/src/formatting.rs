//! A bounded, grapheme-aware edit script for native attributed text.
//! Positions are UTF-16 offsets into the original, never a display diff.
use unicode_segmentation::UnicodeSegmentation;

#[derive(Debug, PartialEq)]
pub(super) struct Edit {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

pub(super) fn edits(source: &str, output: &str) -> Option<Vec<Edit>> {
    if source.len().max(output.len()) > 80_000
        || source.contains('\u{fffc}')
        || output.contains('\u{fffc}')
    {
        return None;
    }
    let before: Vec<_> = source.graphemes(true).collect();
    let after: Vec<_> = output.graphemes(true).collect();
    let prefix = before
        .iter()
        .zip(&after)
        .take_while(|(x, y)| x == y)
        .count();
    let suffix = before[prefix..]
        .iter()
        .rev()
        .zip(after[prefix..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let mut pos: usize = before[..prefix].iter().map(|s| crate::utf16_len(s)).sum();
    let before = &before[prefix..before.len() - suffix];
    let after = &after[prefix..after.len() - suffix];
    let width = after.len() + 1;
    let cells = (before.len() + 1).checked_mul(width)?;
    if cells > 500_000 {
        return None;
    }
    // Levenshtein keeps a transposed pair together instead of guessing
    // that a repeated letter moved to a distant styled span.
    let mut cost = vec![0usize; cells];
    for i in (0..=before.len()).rev() {
        for j in (0..=after.len()).rev() {
            let k = i * width + j;
            cost[k] = if i == before.len() {
                after.len() - j
            } else if j == after.len() {
                before.len() - i
            } else if before[i] == after[j] {
                cost[k + width + 1]
            } else {
                1 + cost[k + width + 1].min(cost[k + 1]).min(cost[k + width])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut result = Vec::new();
    while i < before.len() || j < after.len() {
        if i < before.len() && j < after.len() && before[i] == after[j] {
            pos += crate::utf16_len(before[i]);
            i += 1;
            j += 1;
            continue;
        }
        let (start, from, cut) = (pos, j, i);
        while (i < before.len() || j < after.len()) && before.get(i) != after.get(j) {
            let k = i * width + j;
            let replace = i < before.len() && j < after.len() && cost[k] == 1 + cost[k + width + 1];
            let remove = i < before.len() && cost[k] == 1 + cost[k + width];
            let insert = j < after.len() && cost[k] == 1 + cost[k + 1];
            if !replace && remove && insert {
                return None;
            }
            if replace || remove {
                pos += crate::utf16_len(before[i]);
                i += 1;
            }
            if replace || insert {
                j += 1;
            }
        }
        // If the same deletion can slide across repeated text, the
        // selected occurrence and its link identity cannot be inferred.
        if j == from && cut < i {
            let removed = &before[cut..i];
            let left = &source[..crate::utf16_to_byte(source, start)];
            let right = &source[crate::utf16_to_byte(source, pos)..];
            let chunk = removed.concat();
            // A matching boundary character permits at least one other
            // alignment, including repeated words separated by punctuation.
            if left.chars().next_back() == chunk.chars().next_back()
                || right.chars().next() == chunk.chars().next()
            {
                return None;
            }
            let key = chunk.trim();
            if !key.is_empty()
                && (left.trim_end().ends_with(key) || right.trim_start().starts_with(key))
            {
                return None;
            }
        }
        if result.len() >= 256 {
            return None;
        }
        result.push(Edit {
            start,
            end: pos,
            text: after[from..j].concat(),
        });
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn spans_use_graphemes_and_native_offsets() {
        let source = "😀 e\u{301} teh\n\nlink wrld";
        let output = "😀 e\u{301} the\n\nlink world";
        let changes = edits(source, output).unwrap();
        assert_eq!(
            changes[0],
            Edit {
                start: 7,
                end: 9,
                text: "he".into()
            }
        );
        let mut text: Vec<_> = source.encode_utf16().collect();
        for change in changes.into_iter().rev() {
            text.splice(change.start..change.end, change.text.encode_utf16());
        }
        assert_eq!(String::from_utf16(&text).unwrap(), output);
    }
    #[test]
    fn large_rewrites_and_inline_objects_require_a_choice() {
        assert!(edits(&"a".repeat(1000), &"b".repeat(1000)).is_none());
        assert!(edits("same same", "same").is_none());
        assert!(edits("abc,abc", "abc").is_none());
        assert!(edits("ok", "ok\u{fffc}").is_none());
        assert!(edits("chip \u{fffc}", "chip").is_none());
        assert_eq!(edits("teh", "teh").unwrap().len(), 0);
    }
}
