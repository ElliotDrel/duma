# Training data from your own history

Scripts that turn your own dictation and spell-check history into labelled examples: what the model produced, and what you actually kept or sent. They are the groundwork for an eval set from captured runs (#11) and per-user tuning (#10).

Every input holds private text, and so does every output. Keep both in a data folder outside this repository and never commit or upload them. The scripts only read their inputs (SQLite is opened read-only or immutable).

## The signals

- **Sent prompt:** the dictated or spell-checked text is found inside a prompt you sent in T3 Code, Codex or Claude Code within a few minutes. Unchanged means confirmed; a hand edit before sending is a correction.
- **Re-check chain:** you ran spell check again on the same text (undo and retry, tweak and retry, or add more and retry). The last run shows what you settled on.
- **Post-paste edit:** Wispr Flow's snapshot of the text box shortly after a paste.

## Scripts

| Script | Input | Output |
|---|---|---|
| `build_events.py` | `--root DIR` with a `raw/` folder (below) | `DIR/work/events/events.jsonl`, one labelled event per line (`confirmed`, `corrected`, `rejected`, `unknown`), and `summary.json` |
| `review_sample.py` | the same `DIR` | a seeded sample of one label, for checking precision by hand |
| `trace_match.py` | Wispr Flow, T3 Code, Codex and Claude Code stores (macOS paths by default; `--extra-t3` adds another machine's T3 store) | link rates, edit classes and chains in `--out DIR` |
| `chains.py` | a Universal Spell Check log folder | re-check chain counts and examples |
| `wedits.py` | a JSON export of Wispr Flow's `History` table | how dictations were edited after pasting |
| `zst_scan.js` | `~/.codex` session rollouts | prompt counts per source |

`build_events.py` reads, per machine folder `raw/<machine>/`: `wispr_flow.sqlite` (or `wispr_history_export.json` and `wispr_polish_export.json`), `t3_*.sqlite` (a T3 Code `statev2` store), `codex_state_5.sqlite`, `codex_thread_history_1.sqlite` and `claude-projects/`. It reads Universal Spell Check logs from `raw/laptop/usc-logs/` and older ones from `raw/laptop/ahk-logs/`.

Copy a live database with SQLite's `.backup` from a read-only connection rather than copying the file, and do not open Wispr Flow just to collect data: it deletes audio older than 14 days when it runs.
