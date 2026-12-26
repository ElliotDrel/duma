//! Immutable steps belong to the run. Only the writer's choice changes.
use super::{HashMap, HistoryItem, Paths, Uuid, Value, io, require_run};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Version {
    Raw,
    Polished,
    Edits(usize),
}

// Keep unreadable choices distinct from no preference. A damaged row must
// neither hide the rest of History nor silently change what gets pasted.
type Choices = HashMap<String, (String, Option<usize>)>;

pub(super) fn preferences(paths: &Paths) -> rusqlite::Result<rusqlite::Connection> {
    let db = rusqlite::Connection::open(paths.root.join("history.sqlite3"))?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS raw_dictations (id TEXT PRIMARY KEY);
        CREATE TABLE IF NOT EXISTS choices (root TEXT PRIMARY KEY, run TEXT NOT NULL, edits INTEGER NOT NULL, revision TEXT NOT NULL);")?;
    Ok(db)
}

pub(super) fn choices(paths: &Paths) -> io::Result<Choices> {
    if !paths.root.join("history.sqlite3").try_exists()? {
        return Ok(HashMap::new());
    }
    let db = preferences(paths).map_err(io::Error::other)?;
    // Preserve legacy raw preferences without rewriting or deleting them.
    db.prepare(
        "SELECT root, run, edits FROM choices UNION ALL
        SELECT id, id, 0 FROM raw_dictations WHERE id NOT IN (SELECT root FROM choices)",
    )
    .and_then(|mut q| {
        q.query_map([], |row| {
            Ok((
                row.get(0)?,
                (row.get(1)?, row.get::<_, u8>(2).ok().map(usize::from)),
            ))
        })?
        .collect()
    })
    .map_err(io::Error::other)
}

impl HistoryItem {
    pub(crate) fn eligible(&self) -> bool {
        matches!(
            self.outcome.as_str(),
            "confirmed" | "unverified" | "not_pasted"
        ) && !(self.paste_source == super::PasteSource::Synced && self.outcome == "not_pasted")
            && !self.text.is_empty()
    }

    pub(super) fn select(&mut self, choices: &Choices) {
        self.selected = match choices.get(&self.root.to_string()) {
            Some((run, mask)) if run == &self.id.to_string() => {
                mask.filter(|&i| self.variant(i).is_some_and(|text| !text.trim().is_empty()))
            }
            Some(_) => None,
            None => self
                .eligible()
                .then(|| self.variants.len().saturating_sub(1)),
        };
        self.raw = self.action == "dictate" && self.selected == Some(0) && self.variants.len() > 1;
    }

    /// Match the History version picker. A copy-only retry may expose its
    /// original or final text but cannot supply arbitrary intermediate edits.
    pub fn can_copy_version(&self, text: &str) -> bool {
        (self.eligible() || self.outcome == "retried" && self.can_choose_retry)
            && self.variants.iter().flatten().any(|value| value == text)
    }

    pub fn variant(&self, edits: usize) -> Option<&str> {
        self.variants.get(edits)?.as_deref()
    }
}

pub fn set_version(paths: &Paths, id: Uuid, version: Version) -> io::Result<()> {
    apply(paths, id, version, Uuid::now_v7())
}

fn apply(paths: &Paths, id: Uuid, version: Version, revision: Uuid) -> io::Result<()> {
    let item = require_run(paths, id)?;
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "Version unavailable");
    if !(item.eligible()
        || item.outcome == "retried"
            && item.root != id
            && require_run(paths, item.root)?.eligible())
    {
        return Err(invalid());
    }
    let edits = match version {
        Version::Raw if item.action == "dictate" && item.variants.len() > 1 => 0,
        Version::Raw => return Err(invalid()),
        Version::Polished => item.variants.len().saturating_sub(1),
        Version::Edits(mask) => mask,
    };
    item.variant(edits)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(invalid)?;
    let edits = u8::try_from(edits).map_err(io::Error::other)?;
    preferences(paths).and_then(|db| db.execute(
        "INSERT INTO choices(root, run, edits, revision) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(root) DO UPDATE SET run=excluded.run, edits=excluded.edits, revision=excluded.revision
         WHERE excluded.revision > choices.revision",
        rusqlite::params![item.root.to_string(), id.to_string(), edits, revision.to_string()]))
        .map_err(io::Error::other)?;
    Ok(())
}

/// Resolve a chosen alternative even when its source has left the History page.
pub(crate) fn preferred(paths: &Paths, item: &HistoryItem) -> io::Result<(Uuid, String)> {
    let chosen;
    let target = if item.selected.is_some() {
        item
    } else {
        let choices = choices(paths)?;
        let (run, _) = choices
            .get(&item.id.to_string())
            .ok_or_else(|| io::Error::other("Choice missing"))?;
        let id = Uuid::parse_str(run).map_err(io::Error::other)?;
        if id == item.id {
            return Err(io::Error::other(
                "Choose a version in History before pasting.",
            ));
        }
        chosen = require_run(paths, id)?;
        if chosen.root != item.id || chosen.outcome != "retried" {
            return Err(io::Error::other("Invalid retry"));
        }
        &chosen
    };
    let text = target
        .selected
        .and_then(|mask| target.variant(mask))
        .ok_or_else(|| io::Error::other("Version missing"))?;
    Ok((target.id, text.to_owned()))
}

// Each bit enables a step in recorded order. The exact stored output always
// wins when its input is unchanged. Unsupported combinations stay unavailable.
pub(super) fn variants(
    original: Option<&str>,
    text: &str,
    evidence: &Value,
) -> (Vec<String>, Vec<Option<String>>) {
    if text.is_empty() {
        return (vec![], vec![]);
    }
    let Some(original) = original.filter(|s| !s.is_empty()) else {
        return (vec![], vec![Some(text.into())]);
    };
    let raw_math = evidence["raw_math"].as_str();
    let steps = serde_json::from_value::<Vec<(String, String)>>(evidence["steps"].clone())
        .unwrap_or_default();
    // Older clients recorded only the two endpoints. Do not guess the stages.
    if steps.is_empty() || steps.len() > 4 || steps.last().is_none_or(|s| s.1 != text) {
        return if original == text {
            (vec![], vec![Some(text.into())])
        } else {
            (
                vec!["Prepared text".into()],
                vec![Some(original.into()), Some(text.into())],
            )
        };
    }
    let mut labels = Vec::new();
    let mut options = vec![Some(original.to_owned())];
    let mut before = original;
    for (name, after) in &steps {
        let next = options
            .iter()
            .map(|option| {
                let current = option.as_deref()?;
                if current == before {
                    return Some(after.clone());
                }
                match name.as_str() {
                    "Dictionary" if current == original => {
                        evidence["dictionary_raw"].as_str().map(str::to_owned)
                    }
                    "Cursor spacing" if !current.starts_with(char::is_whitespace) => {
                        Some(format!(" {current}"))
                    }
                    "Math" if before.strip_prefix(' ') == Some(current) => {
                        after.strip_prefix(' ').map(str::to_owned)
                    }
                    "Math" => {
                        let alternatives = [
                            (Some(original), raw_math),
                            (
                                evidence["dictionary_raw"].as_str(),
                                evidence["dictionary_math"].as_str(),
                            ),
                            (
                                steps.first().map(|(_, text)| text.as_str()),
                                evidence["clean_math"].as_str(),
                            ),
                        ];
                        alternatives.into_iter().find_map(|(source, solved)| {
                            let (source, solved) = (source?, solved?);
                            if current == source {
                                return Some(solved.to_owned());
                            }
                            (current.strip_prefix(' ') == Some(source))
                                .then(|| format!(" {solved}"))
                        })
                    }
                    _ => None,
                }
            })
            .collect::<Vec<_>>();
        options.extend(next);
        labels.push(name.clone());
        before = after;
    }
    (labels, options)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dependent_answers_require_the_transformed_equation() {
        let (steps, options) = variants(
            Some("two plus two equals"),
            " 2+2=4",
            &json!({"steps":[
                ["AI polish", "2+2="],
                ["Cursor spacing", " 2+2="],
                ["Math", " 2+2=4"]
            ]}),
        );
        assert_eq!(steps.len(), 3);
        assert_eq!(options[4], None);
        assert_eq!(options[6], None);
        assert_eq!(options[5].as_deref(), Some("2+2=4"));
        assert_eq!(options[2].as_deref(), Some(" two plus two equals"));
        let (steps, _) = variants(Some("older"), "Older!", &Value::Null);
        assert_eq!(steps, ["Prepared text"]);
    }

    #[test]
    fn math_versions_preserve_indentation_and_depend_only_on_unchanged_equations() {
        let raw = " teh myemail total 2+2=";
        let clean = " The myemail total 2+2=";
        let expanded = " teh writer42@example.org total 2+2=";
        let before = " The writer42@example.org total 2+2=";
        let solved = " The writer42@example.org total 2+2=4";
        let (_, variants) = variants(
            Some(raw),
            solved,
            &json!({
                "steps":[["Spelling", clean], ["Dictionary", before], ["Math", solved]],
                "dictionary_raw":expanded,
                "raw_math":format!("{raw}4"),
                "dictionary_math":format!("{expanded}4"),
                "clean_math":format!("{clean}4")
            }),
        );
        assert_eq!(variants[4].as_deref(), Some(" teh myemail total 2+2=4"));
        assert_eq!(variants[5].as_deref(), Some(" The myemail total 2+2=4"));
        assert_eq!(
            variants[6].as_deref(),
            Some(" teh writer42@example.org total 2+2=4")
        );
    }

    #[test]
    fn unavailable_choices_stay_repairable_without_pasting_another_version() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths {
            root: temp.path().into(),
        };
        paths.ensure().unwrap();
        let id = Uuid::now_v7();
        let row = json!({"event":"run_completed","run_id":id,"started_at":"2026-12-25T00:00:00Z",
            "run":{"action":"spell_check","outcome":{"status":"completed","output_text":"Hello"}},
            "evidence":{"spell_input":"helo"}});
        std::fs::write(paths.logs().join("duma-2026-12-25.jsonl"), row.to_string()).unwrap();
        set_version(&paths, id, Version::Polished).unwrap();
        let db = preferences(&paths).unwrap();
        for mask in [2, -1, 256] {
            db.execute("UPDATE choices SET edits=?1", [mask]).unwrap();
            let item = require_run(&paths, id).unwrap();
            assert_eq!(item.selected, None);
            assert!(preferred(&paths, &item).is_err());
        }
        set_version(&paths, id, Version::Polished).unwrap();
        let item = require_run(&paths, id).unwrap();
        assert_eq!(preferred(&paths, &item).unwrap(), (id, "Hello".into()));
    }

    #[test]
    fn two_profiles_resolve_saved_ids_despite_out_of_order_choices() {
        let temp = tempfile::tempdir().unwrap();
        let id = Uuid::now_v7();
        let row = json!({"event":"run_completed","run_id":id,"started_at":"2026-12-25T00:00:00Z",
            "run":{"action":"spell_check", "outcome":{"status":"completed","output_text":"The total 2+2=4"}},
            "evidence":{"spell_input":"teh total 2+2=", "raw_math":"teh total 2+2=4", "steps":[["Spelling","The total 2+2="],["Math","The total 2+2=4"]]}});
        let first = Uuid::from_u128(1);
        let second = Uuid::from_u128(2);
        for (device, revisions) in [("a", [first, second]), ("b", [second, first])] {
            let paths = Paths {
                root: temp.path().join(device),
            };
            paths.ensure().unwrap();
            std::fs::write(paths.logs().join("duma-2026-12-25.jsonl"), row.to_string()).unwrap();
            for revision in revisions {
                let mask = if revision == first { 1 } else { 2 };
                apply(&paths, id, Version::Edits(mask), revision).unwrap();
            }
            let item = require_run(&paths, id).unwrap();
            assert_eq!(
                preferred(&paths, &item).unwrap(),
                (id, "teh total 2+2=4".into())
            );
            assert_eq!(item.text, "The total 2+2=4");
        }
    }
}
