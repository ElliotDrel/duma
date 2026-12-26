# Compare reviewed writing offline

Run from `tools/eval` with Python 3.10+ and the standard library.

```sh
python3 -B sample.py | python3 -B compare.py --weeks 2
python3 -B sample.py | python3 -B compare.py --weeks 2 --blind
python3 -B -m unittest -v
```

The first command reads one JSON bundle on stdin and prints a JSON report.
The second shuffles each pair for human review. Record the preferred text by
case ID and repeat before looking at model identities. After review, replace
`--blind` with `--reveal` on the same frozen bundle and repetition count.
Match the chosen text to `pairs[].outputs` in baseline, candidate order.
Identical outputs tie. Blind review requires two saved outputs per pair.
Missing observations count against coverage and cannot establish a regression. Keep the request and ID free of reviewer notes and
model names. Blind and revealed reports contain text. All commands are dry
runs. Even `--force` only plans work. The tools have no provider, history reader,
audio access, credentials, database, schedule or output files.

## Read the synthetic failures first

Scores are ordered baseline, candidate. Of ten unchanged cases, nine pass
for the baseline and seven for the candidate. One has uncertain intent on
both sides. Reject the faster candidate. It turns “Do not ship.” into
“Ship.” and delivers “- Call Sam - Email Jo” on one line despite correct
transcription and polish. The timeout safely delivers the raw word.

The corrected name changes the same saved pair from fail/pass to pass/fail.
The new level-two heading passes for both. Neither belongs in the unchanged
comparison. Check `pairs`, `cohort` and `stage` before performance. No overall
winner is computed. A successful process exit means the report was generated.

## Prepare a comparison

Use [sample.py](sample.py) as the bundle schema. Its mock observations, rates
and audio reference are fictional. Keep any separately authorized private
bundles, reports and blind sheets outside Git and shared logs. Reserve a
separate held-out bundle for evaluation only. Never tune on it. No collection
or training is authorized by [#11](https://github.com/ElliotDrel/duma/issues/11).

1. Preserve each frozen bundle. Copy the old `cases` into `previous` (initially
   `[]`). Keep stable IDs. Add ordinary successes, new workflows and failures.
   Preserve rare terms. Use a distinct case per stage. Put exact input, context,
   settings and any audio content digest in `request`. Use the destination
   result for `delivered`. Never infer insertion from dispatch.
2. Review meaning, tone, wording and layout. A later edit or sent message is
   evidence only. Mark unresolved intent `uncertain`. Describe exact constraints
   in `exact` and enumerate complete acceptable strings in `accepted`. Only
   exact matches pass. Listed `reversals` fail as `meaning`, whitespace-only
   differences as `format`, other mismatches as `fail`. Humans must review
   novel variants. Give each corrected expectation a new `reason`. The report
   hashes both snapshots and rescores revised cases under both keys.
   Reason or estimate edits alone stay in the unchanged cohort.
3. Run `fixed` first with identical prompts and parameters. Use a separate
   `tuned` bundle for model-specific prompts on the same snapshot. Specify
   exact model revisions. Start with empty `saved` to see the plan. Append
   existing observations under their original plan keys only. Never relabel
   an old result after changing a request. Keys cover harness version, ID,
   stage, request, model configuration and zero-based repetition.
4. Keep dated observations in order. Replay uses the newest date, including
   stale results. Use distinct repetitions for same-day samples. Missing text
   is JSON null. Supply total usage including retries, dated USD per token
   and audio second, and per-case estimated units. Only the latest selected
   observations contribute to replay cost per stage pass, including failed attempts.
   Each stage's `metrics` lists baseline then candidate. A sample is one case
   repetition. These stages have no task linkage, so there is no combined
   task count or end-to-end cost per task.
   Change rates to reprice. Report unknown timings and flags as null or omit
   them. Timings must be finite nonnegative milliseconds. Reports show median, nearest-rank p95 and coverage. Keep real
   [end-to-end measurements](https://github.com/ElliotDrel/duma/issues/39)
   separate from replay. Never sum overlapping stages or double-count usage.
5. The refresh estimate covers missing, expired and forced combinations only.
   The example window expires at 14 days from the synthetic observation date
   of 2026-12-24. Agree on `--weeks`, `--repeats` and budget before any paid
   work. Execution requires a separate, approved workflow.
