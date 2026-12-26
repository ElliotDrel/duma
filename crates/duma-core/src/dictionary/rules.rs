//! Longest full phrase at the earliest position. Replacements are never rescanned.
use super::{Dictionary, Entry, HashMap, LazyLock, Regex, Uuid, key};

pub(super) struct Rules<'a> {
    pub(super) entries: HashMap<String, &'a Entry>,
    longest: usize,
}

impl<'a> Rules<'a> {
    pub(super) fn new(book: &'a Dictionary) -> Self {
        let entries: HashMap<_, _> = book
            .entries
            .iter()
            .filter_map(|e| Some((key(e.alias.as_ref()?), e)))
            .collect();
        let longest = entries
            .keys()
            .map(|s| s.split_whitespace().count())
            .max()
            .unwrap_or_default();
        Self { entries, longest }
    }

    pub(super) fn apply(&self, text: &str) -> (String, Vec<Uuid>) {
        // Skip fenced/inline code, addresses, links, dotted identifiers and
        // arithmetic tokens as a unit. Other punctuation delimits a phrase.
        static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
                r"(?s)\x60{3}.*?(?:\x60{3}|$)|\x60[^\x60\n]*\x60?|",
                r"\S*[=@/_\\+*^%<>(){}]\S*|[\w.-]+\.[\w.-]*\w+|",
                r"([\pL\pN\pM]+)"
            ))
            .expect("dictionary token")
        });
        if self.entries.is_empty() {
            return (text.to_owned(), vec![]);
        }
        // A protected span can include spaces, as in a link label or quoted path.
        let mut literals = crate::text::LITERAL.find_iter(text).peekable();
        let tokens: Vec<_> = TOKEN
            .captures_iter(text)
            .filter_map(|m| m.get(1))
            .filter(|word| {
                while literals
                    .next_if(|literal| literal.end() <= word.start())
                    .is_some()
                {}
                literals
                    .peek()
                    .is_none_or(|literal| literal.start() >= word.end())
            })
            .collect();
        let mut result = String::new();
        let mut fired = vec![];
        let mut end = 0;
        for (i, word) in tokens.iter().enumerate() {
            if word.start() < end {
                continue;
            }
            let mut phrase = String::new();
            let mut last = word.start();
            let mut hit = None;
            for part in tokens[i..].iter().take(self.longest) {
                if !text[last..part.start()]
                    .chars()
                    .all(|c| c == ' ' || c == '\t')
                {
                    break;
                }
                if !phrase.is_empty() {
                    phrase.push(' ');
                }
                phrase.push_str(&part.as_str().to_lowercase());
                last = part.end();
                if let Some(entry) = self.entries.get(&phrase) {
                    hit = Some((*entry, last));
                }
            }
            if let Some((entry, until)) = hit {
                let op = |c: char| "+-=*/^%−×÷".contains(c);
                if text[..word.start()]
                    .trim_end_matches([' ', '\t'])
                    .ends_with(op)
                    || text[until..]
                        .trim_start_matches([' ', '\t'])
                        .starts_with(op)
                {
                    continue;
                }
                result.push_str(&text[end..word.start()]);
                result.push_str(&entry.term);
                fired.push(entry.id);
                end = until;
            }
        }
        result.push_str(&text[end..]);
        (result, fired)
    }
}
