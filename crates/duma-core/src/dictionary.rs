//! Account-local dictionary. Only explicit writer rules can replace text.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, Weak};

use anyhow::{Context, Result, ensure};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

mod rules;
use rules::Rules;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Entry {
    id: Uuid,
    term: String,
    alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    paused_alias: Option<String>,
    learned_from: Option<String>,
    uses: u64,
    last: Uuid,
    revision: Uuid,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Dictionary {
    pub(crate) revision: u64,
    #[serde(skip)]
    pub(crate) keywords: Vec<String>,
    removed: HashMap<Uuid, Uuid>,
    entries: Vec<Entry>,
    // A correction is an explicit pair, never inferred from a rating or a model response.
    corrections: HashMap<String, String>,
    dismissed: HashSet<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Change {
    Save {
        id: Option<Uuid>,
        term: String,
        alias: Option<String>,
    },
    Import {
        text: String,
    },
    Remove {
        id: Uuid,
    },
    Correction {
        from: String,
        term: String,
    },
}

fn key(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn valid_term(s: &str) -> bool {
    !s.is_empty()
        && s.trim() == s
        && s.chars().count() <= 128
        && !s.contains(['<', '>', '\u{2028}', '\u{2029}'])
        && !s.contains(char::is_control)
}

fn checked(s: &str) -> Result<String> {
    let s = s.trim();
    ensure!(
        valid_term(s),
        "Use 1–128 characters on one line without angle brackets."
    );
    Ok(s.to_owned())
}

impl Entry {
    fn new(term: String) -> Self {
        let id = Uuid::now_v7();
        Self {
            id,
            term,
            alias: None,
            paused_alias: None,
            learned_from: None,
            uses: 0,
            last: id,
            revision: id,
        }
    }
}

// The writer serializes disk edits, including usage updates and incoming sync.
// Jobs only clone the last published value, never taking that disk lock.
static WRITER: Mutex<Vec<Weak<ProfileDictionary>>> = Mutex::new(Vec::new());

#[derive(Default)]
pub(crate) struct ProfileDictionary {
    root: PathBuf,
    current: Mutex<Arc<Dictionary>>,
}

impl ProfileDictionary {
    pub(crate) fn open(root: &Path) -> Arc<Self> {
        let mut profiles = WRITER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        profiles.retain(|profile| profile.strong_count() != 0);
        let profile = Arc::new(Self {
            root: root.to_owned(),
            current: Mutex::default(),
        });
        match Dictionary::load(root) {
            Ok(book) => profile.publish(&book),
            Err(_) => log::warn!("Dictionary unavailable. Writing without vocabulary."),
        }
        profiles.push(Arc::downgrade(&profile));
        profile
    }

    pub(crate) fn snapshot(&self) -> Arc<Dictionary> {
        Arc::clone(
            &self
                .current
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    fn publish(&self, book: &Dictionary) {
        // Correction evidence and deletion history stay out of writing jobs.
        // Validate older files once per snapshot. Malformed terms must not
        // control local spelling, shortcuts or the vocabulary sent to a model.
        let mut snapshot = Dictionary {
            entries: book
                .entries
                .iter()
                .filter(|entry| {
                    valid_term(&entry.term)
                        && entry
                            .alias
                            .as_deref()
                            .is_none_or(|alias| valid_term(alias) && valid_alias(alias).is_ok())
                })
                .cloned()
                .collect(),
            ..Dictionary::default()
        };
        snapshot.keywords = snapshot.hints("");
        let next = Arc::new(snapshot);
        let mut current = self
            .current
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let previous = std::mem::replace(&mut *current, next);
        drop(current);
        drop(previous);
    }
}

impl Dictionary {
    pub fn load(root: &Path) -> Result<Self> {
        match std::fs::read(root.join("dictionary.json")) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    fn update(root: &Path, edit: impl FnOnce(&mut Self) -> Result<()>) -> Result<Self> {
        let profiles = WRITER
            .lock()
            .map_err(|_| anyhow::anyhow!("Dictionary unavailable."))?;
        let mut book = Self::load(root)?;
        edit(&mut book)?;
        std::fs::create_dir_all(root)?;
        let temp = root.join("dictionary.json.tmp");
        std::fs::write(&temp, serde_json::to_vec(&book)?)?;
        std::fs::rename(temp, root.join("dictionary.json"))?;
        for profile in profiles.iter().filter_map(Weak::upgrade) {
            if profile.root == root {
                profile.publish(&book);
            }
        }
        Ok(book)
    }

    pub fn change(root: &Path, revision: u64, change: Change) -> Result<Self> {
        Self::update(root, |book| {
            ensure!(
                book.revision == revision,
                "Dictionary changed. Reload before editing."
            );
            book.edit(change)?;
            book.reconcile_aliases();
            book.revision += 1;
            Ok(())
        })
    }

    fn take(&mut self, id: Uuid) -> Result<Entry> {
        let i = self
            .entries
            .iter()
            .position(|e| e.id == id)
            .context("Entry no longer exists.")?;
        Ok(self.entries.remove(i))
    }

    fn edit(&mut self, change: Change) -> Result<()> {
        match change {
            Change::Remove { id } => {
                let entry = self.take(id)?;
                self.removed.insert(id, Uuid::now_v7());
                if let Some(from) = entry.learned_from {
                    self.dismissed.insert(from);
                }
            }
            Change::Import { text } => {
                let mut existing: HashSet<_> = self
                    .entries
                    .iter()
                    .filter(|e| e.alias.is_none())
                    .map(|e| key(&e.term))
                    .collect();
                for line in text.lines().filter(|s| !s.trim().is_empty()) {
                    let term = checked(line)?;
                    if existing.insert(key(&term)) {
                        self.entries.push(Entry::new(term));
                    }
                }
            }
            Change::Save { id, term, alias } => {
                let mut entry = Entry::new(checked(&term)?);
                if let Some(id) = id {
                    entry.learned_from = self.take(id)?.learned_from;
                    if let Some(from) = &entry.learned_from {
                        ensure!(alias.is_none(), "Add a shortcut as a separate entry.");
                        self.corrections.insert(from.clone(), entry.term.clone());
                    }
                    entry.id = id;
                }
                if let Some(alias) = alias {
                    let alias = checked(&alias)?;
                    valid_alias(&alias)?;

                    entry.alias = Some(alias);
                } else {
                    ensure!(
                        !self
                            .entries
                            .iter()
                            .any(|e| e.alias.is_none() && key(&entry.term) == key(&e.term)),
                        "That spelling is already saved. Edit the existing entry."
                    );
                }
                self.entries.push(entry);
                self.validate_rules()?;
            }
            Change::Correction { from, term } => {
                let from = key(&checked(&from)?);
                let term = checked(&term)?;
                ensure!(
                    from != key(&term) && !self.dismissed.contains(&from),
                    "Use Add to set this spelling explicitly."
                );
                let prior = self.corrections.insert(from.clone(), term.clone());
                if let Some(i) = self
                    .entries
                    .iter()
                    .position(|e| e.learned_from.as_ref() == Some(&from) && e.term != term)
                {
                    self.removed
                        .insert(self.entries.remove(i).id, Uuid::now_v7());
                }
                if prior.as_ref() == Some(&term)
                    && !self.entries.iter().any(|e| {
                        key(&e.term) == key(&term)
                            || e.alias.as_ref().is_some_and(|a| key(a) == from)
                    })
                {
                    let mut entry = Entry::new(term);
                    entry.learned_from = Some(from);
                    self.entries.push(entry);
                }
            }
        }
        Ok(())
    }
}

fn valid_alias(alias: &str) -> Result<()> {
    ensure!(
        alias
            .split_whitespace()
            .all(|w| tokens(w).next() == Some(w))
            && alias.contains(char::is_alphabetic),
        "Use words and spaces for the shortcut."
    );
    Ok(())
}

impl Dictionary {
    fn validate_rules(&self) -> Result<()> {
        let rules = Rules::new(self);
        let mut seen = HashSet::new();
        for e in &self.entries {
            if let Some(alias) = &e.alias {
                ensure!(
                    seen.insert(key(alias)),
                    "This shortcut already has a replacement."
                );
                ensure!(
                    rules.apply(&e.term).1.is_empty(),
                    "A replacement cannot trigger another shortcut."
                );
            }
        }
        Ok(())
    }

    pub(crate) fn apply(&self, text: &str) -> (String, Vec<Uuid>) {
        Rules::new(self).apply(text)
    }

    /// Local cleanup may capitalize an ordinary sentence, but never a saved
    /// spelling at its start. A partial word is not a dictionary match.
    pub(crate) fn cleanup(&self, spoken: &str) -> String {
        let text = spoken.trim();
        if self.entries.iter().any(|entry| {
            text.strip_prefix(&entry.term)
                .is_some_and(|tail| !tail.starts_with(char::is_alphanumeric))
        }) {
            return text.to_owned();
        }
        crate::text::rules_cleanup(spoken)
    }

    pub(crate) fn preserves(&self, source: &str, output: &str) -> bool {
        let rules = Rules::new(self);
        if !rules.entries.is_empty() && rules.apply(source).1 != rules.apply(output).1 {
            return false;
        }
        // Preserve exact occurrences, not substrings inside unrelated words.
        self.entries
            .iter()
            .filter(|e| e.alias.is_none())
            .all(|entry| {
                let count = |text: &str| {
                    text.match_indices(&entry.term)
                        .filter(|(i, term)| {
                            !text[..*i].ends_with(char::is_alphanumeric)
                                && !text[*i + term.len()..].starts_with(char::is_alphanumeric)
                        })
                        .count()
                };
                let original = count(source);
                original == 0 || original <= count(output)
            })
    }

    pub(crate) fn hints(&self, text: &str) -> Vec<String> {
        let words = terms(text);
        // A likely typo raises the hint's rank only. It is never a local replacement.
        let relevant_edges: HashSet<_> = words.iter().filter_map(|w| edges(w)).collect();
        let mut choices: Vec<_> = self
            .entries
            .iter()
            .filter(|e| e.alias.is_none())
            .map(|e| {
                let context = if words.is_empty() {
                    0
                } else if contains_terms(&e.term, &words)
                    || e.learned_from
                        .as_ref()
                        .is_some_and(|from| contains_terms(from, &words))
                {
                    2
                } else {
                    u8::from(
                        edges(&e.term.to_lowercase())
                            .is_some_and(|pair| relevant_edges.contains(&pair)),
                    )
                };
                ((context, e.uses, e.last), &e.term)
            })
            .collect();
        choices.sort_unstable_by_key(|item| std::cmp::Reverse(item.0));
        choices
            .into_iter()
            .take(32)
            .map(|(_, term)| term.clone())
            .collect()
    }

    // Merge usage into the current snapshot only after insertion. An edit made
    // during a job must not be rolled back by that job finishing later.
    pub(crate) fn record(&self, root: &Path, text: &str) -> Result<()> {
        if self.entries.is_empty() {
            return Ok(());
        }
        let words = terms(text);
        let used: HashSet<_> = self
            .entries
            .iter()
            .filter(|e| e.alias.is_none() && contains_terms(&e.term, &words))
            .map(|e| e.revision)
            .collect();
        if used.is_empty() {
            return Ok(());
        }
        Self::update(root, |book| {
            for e in &mut book.entries {
                if used.contains(&e.revision) {
                    e.uses = e.uses.saturating_add(1);
                    e.last = Uuid::now_v7();
                }
            }
            Ok(())
        })?;
        Ok(())
    }

    /// Only saved terms, rules, learned labels and deletions leave the device.
    /// Local usage counts, correction evidence and surrounding text stay local.
    pub fn sync_changes(root: &Path) -> Result<Vec<(Uuid, Uuid, Value)>> {
        let book = Self::load(root)?;
        Ok(book
            .entries
            .iter()
            .map(|e| {
                (
                    e.id,
                    e.revision,
                    json!({
                        "term":e.term,"alias":e.alias.as_ref().or(e.paused_alias.as_ref()),"learned_from":e.learned_from
                    }),
                )
            })
            .chain(
                book.removed
                    .into_iter()
                    .map(|(id, revision)| (id, revision, Value::Null)),
            )
            .collect())
    }

    // Conflicting offline edits keep both spellings. Pause ambiguous or chained
    // expansions on every device until the writer resolves the conflicting rule.
    fn reconcile_aliases(&mut self) {
        let mut counts = HashMap::new();
        for e in &mut self.entries {
            if e.alias.is_none() {
                e.alias = e.paused_alias.take();
            }
            if let Some(alias) = &e.alias {
                *counts.entry(key(alias)).or_insert(0) += 1;
            }
        }
        loop {
            let rules = Rules::new(self);
            let blocked: HashSet<_> = self
                .entries
                .iter()
                .filter(|e| {
                    e.alias.as_ref().is_some_and(|alias| {
                        counts[&key(alias)] > 1 || !rules.apply(&e.term).1.is_empty()
                    })
                })
                .map(|e| e.id)
                .collect();
            if blocked.is_empty() {
                break;
            }
            for e in &mut self.entries {
                if blocked.contains(&e.id) {
                    e.paused_alias = e.alias.take();
                }
            }
        }
    }

    pub(crate) fn apply_sync(root: &Path, changes: Vec<(Uuid, Uuid, Value)>) -> Result<()> {
        if changes.is_empty() {
            return Ok(());
        }
        Self::update(root, |book| {
            for (id, revision, data) in changes {
                book.merge_entry(id, revision, data)?;
            }
            book.reconcile_aliases();
            Ok(())
        })?;
        Ok(())
    }

    pub(crate) fn decode_entry(id: Uuid, revision: Uuid, data: Value) -> Result<Option<Entry>> {
        #[derive(Deserialize)]
        struct Saved {
            term: String,
            alias: Option<String>,
            learned_from: Option<String>,
        }
        let saved: Option<Saved> = serde_json::from_value(data)?;

        if let Some(saved) = saved {
            let alias = saved.alias.as_deref().map(checked).transpose()?;
            if let Some(a) = &alias {
                valid_alias(a)?;
            }
            let learned_from = saved.learned_from.as_deref().map(checked).transpose()?;
            ensure!(
                alias.is_none() || learned_from.is_none(),
                "A learned hint cannot force a change."
            );
            Ok(Some(Entry {
                id,
                term: checked(&saved.term)?,
                alias,
                paused_alias: None,
                learned_from,
                uses: 0,
                last: revision,
                revision,
            }))
        } else {
            Ok(None)
        }
    }

    fn merge_entry(&mut self, id: Uuid, revision: Uuid, data: Value) -> Result<()> {
        let entry = Self::decode_entry(id, revision, data)?;
        let current = self
            .entries
            .iter()
            .find(|e| e.id == id)
            .map(|e| e.revision)
            .or_else(|| self.removed.get(&id).copied());
        if current.is_some_and(|v| v >= revision) {
            return Ok(());
        }
        self.entries.retain(|e| e.id != id);
        if let Some(entry) = entry {
            self.entries.push(entry);
            self.removed.remove(&id);
        } else {
            self.removed.insert(id, revision);
        }
        self.revision += 1;

        Ok(())
    }
}

fn tokens(text: &str) -> impl Iterator<Item = &str> {
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\pL\pN\pM]+").expect("word"));
    TOKEN.find_iter(text).map(|word| word.as_str())
}

fn terms(text: &str) -> HashSet<String> {
    tokens(text).map(str::to_lowercase).collect()
}

fn edges(s: &str) -> Option<(&str, &str)> {
    (s.len() >= 6).then_some(())?;
    Some((s.get(..2)?, s.get(s.len() - 2..)?))
}

fn contains_terms(phrase: &str, words: &HashSet<String>) -> bool {
    let mut parts = tokens(phrase).peekable();
    parts.peek().is_some() && parts.all(|word| words.contains(&word.to_lowercase()))
}

#[cfg(test)]
mod tests;
