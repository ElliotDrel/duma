# Duma v1 architecture

[Product vision](vision.md) · [Open decisions](discussion.md)

> **Desktop client implemented.** The hosted Supabase project exists and its public URL and publishable key are in [config.rs](../crates/duma-core/src/config.rs). The hosted `runs` table and both functions are deployed. [Google OAuth and the server secret](../supabase/README.md) are configured for the private trial.

This describes the private Mac milestone and shared desktop code as of December 25, 2026. The November design has evolved. Future scope remains open.

## Core features

1. **Dictate** by holding the shortcut or using [hands-free mode on Mac](guide.md#first-run). Duma records, transcribes, polishes and pastes at the current cursor.
2. **Spell check:** select text, press the hotkey. Duma replaces the selection with the corrected text (Universal Spell Check behavior).
3. **Solve math selection** fills equations locally without spell check or a network request.
4. **Paste last** recovers the latest result. Both paste shortcuts reject cancelled and interrupted dictations in local History. A terminal result on the originating client gates remote recovery.

The current build has no threads, voice edits, presets or post-paste edit tracking.

## Moving parts

| Part | Job |
| --- | --- |
| Desktop app (Rust + Tauri, Mac and Windows) | Hotkeys, mic, overlay pill, selection copy, paste, sign-in. |
| Supabase | Sign-in, run summaries, [OpenAI traces](../supabase/README.md#text-storage) and two edge functions (`token`, `polish`). Holds the OpenAI key. |
| OpenAI | `gpt-live-transcribe` for speech, `gpt-6-luna` (reasoning effort `none`, standard tier) for polish and spell check. |

## Flows

**Sign in with Google.** The app creates a PKCE verifier and opens Supabase Auth in the system browser with its S256 challenge. Allow `http://127.0.0.1:53682/callback` as a Supabase redirect. The local listener waits up to five minutes for the callback and skips empty browser connections. The app exchanges the returned code and verifier for a session, sends the result to the browser and brings Settings forward. A missing code returns a failure immediately. Abandoned attempts time out without taking focus. The rotating refresh token and authenticated Supabase user UUID go into the OS credential store, in separate entries for dev and production. Access tokens stay in memory and refresh within 60 seconds of expiry before a backend call. A rejected refresh clears the session. The next shortcut opens Settings.

**Dictate**

1. A stored token paired with its verified user ID restores offline access. A legacy token alone requires a successful refresh first. After binding shortcuts at startup, Duma refreshes in the background to learn the email and prefetch a two-hour client secret from `token`. Duma also prefetches after sign-in. It reuses the secret until 60 seconds before expiry or until a connection fails before the session is ready.
2. Key down starts recording immediately. Audio queues while the app obtains a fresh secret if needed and opens the realtime transcription WebSocket with that secret as its bearer token.
3. Audio streams to OpenAI while recording. Switching to hands-free keeps the same microphone session. Releasing a normal hold or finishing hands-free commits the audio for transcription. Escape cancels without pasting. If transcription fails, the run ends. There is no file upload.
4. Duma sends the transcript, available context and timings to `polish` with mode `dictate`. The backend owns the prompt and model and saves the run.
5. The next recording can start while earlier jobs transcribe or polish. Delivery waits for earlier pastes and clipboard restoration. Duma reads the current destination for spacing and confirmation. Failed or rejected cleanup falls back to the transcript. For punctuated speech up to 20 words, cleanup has 1.2 seconds before that fallback. With voice math on, spoken equations containing “equal”, “equals” or `=` keep the full cleanup window.

**Spell check.** One check can run alongside recording or cleanup. It skips the dictation ordering queue. Both workflows serialize delivery and share the clipboard with the Copy fallback. Only the primary result offers feedback on the pill. All results stay available in History. Duma first reads selected text or the exact UTF-16 range from Accessibility. If neither provides usable text, a nonempty range outside terminals can trigger Copy. Duma rechecks focus and restores the backup only while the copy is current. On Windows, Copy must come from the focused process. When an editor delegates Copy to a helper or hides the owner, Duma leaves the unverified clipboard alone and stops before sending text. Blank text stays local. Duma sends up to 20,000 selected characters to `polish` with mode `spellcheck` and the app name plus optional spelling hints and math flag for context. Longer selections stay local. For changed results, the job keeps the original field handle and checks the process, role, UTF-16 range and exact contents again before writing. A Copy alone cannot authorize a replacement. Duma checks the handle after clipboard setup and directs Mac selection shortcuts to the original process. This reduces the focus race but the editor handles the event asynchronously. If blocked, recover the result explicitly with Paste last. A failed request leaves the field untouched unless an explicit local shortcut matches.

**Personal dictionary.** The signed-in profile loads `dictionary.json` when it opens. After each successful save, the writer publishes an immutable snapshot of entries and speech keywords. Capture, spell check and retries take the latest snapshot without disk access. A failed initial load leaves writing available without hints. Usage updates run after delivery on a background worker. The account lease, revision check and atomic file replacement protect concurrent edits. The account worker sends only saved entries and tombstones using stable IDs. The receiver buffers entries in SQLite across pages and restarts. After the last page, one atomic dictionary write publishes the reconciled snapshot. Duplicate or chaining aliases pause deterministically while the terms remain hints. Usage statistics and unconfirmed corrections stay local. Two identical writer-supplied corrections create a visible, dismissible hint. The model cannot create unconditional rules.

Duma sends up to 32 preferred spellings, ranked by text relevance, frequency and most recent use or edit. The [live transcription session](https://developers.openai.com/api/docs/guides/realtime-transcription#add-transcription-context) receives `keywords` on every socket, even when the token was cached before an edit. The token endpoint remains vocabulary-free. Polish and spell check receive hints as bounded input data, separate from instructions. Aliases and expansions stay out of the hint list.

The complete rule set runs locally after cleanup and before spacing and math. Match whole phrases from left to right, longest first, without rescanning expansions. Reject duplicate and chaining shortcuts when saving. A changed sequence of model-generated shortcut matches falls back to the original input. `dictionary_rules` records fired IDs in order. A separate Dictionary version and saved alternatives preserve independent undo without reapplying current rules.

**Silent input.** If every sample quantizes to zero, Duma reports a microphone problem. A connection may open, but Duma sends no silent recording for transcription. The local audio preference still applies.

**Rich text handoff ([#45](https://github.com/ElliotDrel/duma/issues/45)).** Keep attributed runs local to the job alongside its original field and UTF-16 range. Map the final correction before calling the guarded replacement path. Recheck the same target after any formatting prompt. The current paste publishes plain text. Clipboard backup protects the previous clipboard and cannot restore document styling.

**Math mode.** The standalone shortcut shares selection capture and delivery with spell check and skips sign-in and polish. Two independent opt-in preferences add `context.math_mode` to the corresponding polish request. The model preserves unfinished equations and formats spoken math. The desktop solves after cleanup and, for dictation, cursor spacing. Local History keeps the final text. The model trace preserves the response before solving. Signed-in desktop sync preserves exact prepared text after solving. Signed-out math remains unowned.

**Paste last.** Both shortcuts use the account profile and retain a local result for offline recovery. On restart they scan past cancelled, interrupted, failed, unchanged and unselected retry rows without a page limit. A blocked paste outside a password field or an unverified paste has priority for explicit recovery. No automatic paste is scheduled. An authenticated latest lookup returns an eligible terminal row and its selected version and retry together. It may use a late model response only for an original model timeout recorded locally on this device. Replicated failures never authorize recovery. Known cancellation and protected delivery failures cannot recover a model result. With a cached candidate, the lookup budget is 125 ms. If local logs are unreadable or the logger failed to save that run's final outcome, the latest response cannot enter the cache or replace the previous text. Paste last stops if a saved choice cannot be restored. The raw shortcut can still use its cached transcript. Local timeout checks read only local log entries and skip the replicated History and feedback tables.

**Paste last raw dictation** reads the original transcript of the last eligible dictation. It ignores spell checks, retries and saved choices. Both shortcuts leave the pasted text on the clipboard.

**Versions.** Each run records its original and the outputs of actual changes in order under `evidence.steps`. The immutable prepared result and delivery evidence remain distinct. An optional independent Math result is captured once when the original supports it. History builds valid combinations from the snapshots. It never runs the solver or model during restoration. Older runs with missing steps expose only known endpoints.

The profile's `history.sqlite3` stores a preferred run and enabled step mask per source run. Higher revision IDs win when choices arrive out of order. Existing raw preferences remain readable. A selected retry references its source by ID and inherits that source's place in recovery order. Copy and playback never update these preferences. The sync worker reconciles revisions without changing the source.

### Account sync

Each verified session owns one worker. With a verified owner and increasing server sequence, unsupported or malformed records are skipped individually without logging their contents. Unknown additive dictionary fields are ignored. Existing buffered entries are checked again before publication. Feedback files are validated together before any write. Account, cursor, filesystem or database errors stop the page so its acknowledgements and cursor can retry together. Paste last requires a valid recovery bundle and rejects replicated delivery failures. Local prepared text outside a secure field remains recoverable.

The worker flushes the log after insertion. It reads complete lines after durable file offsets and transactionally stages an allowlist of terminal fields and recovery events in the account's existing SQLite database. Local offsets, immutable run IDs and per-edit UUID v7 revisions survive restart. Only acknowledgements matching the sent revision retire work. The greater revision wins concurrent edits, so skewed clocks may affect which change wins. Microphone settings, capture exclusions, shortcut overrides, credentials, raw field context, log errors, recordings and draft backups never enter batches. Backend request and attempt evidence stays linked by run ID without replaying provider requests.

The authenticated database RPC separates development and production and serializes each owner's sequence allocation with commit. It returns changes in pages for the most recent 101 records or the requested History depth. No periodic remote polling while healthy. Startup, local commits and opening History wake the worker. Failures retry with bounded backoff. Session revocation cancels requests. Only acknowledged local run payloads already available in the event log are reduced to receipt metadata. No retention cleanup runs.

Saved feedback carries its run ID, version mask and validated attachments in a single atomic revision. Drafts are stored in a separate local table. The receiver checks file structure again and publishes complete files by rename before advancing the cursor. An interrupted response retries the same revision and file IDs. Historical feedback without an explicit submission record remains local. Audio is never part of the wire schema.

## Data

- **Run ID.** At key-down Duma creates a UUID v7. It identifies the local run log entry, the optional audio file and the request to `polish`.
- **Cloud (`runs` table, per run):** run id, user, mode (`dictate` / `spellcheck`), transcript or input text, polished text, app name, model, stage timings, error, created at. Row-level security: users read only their own runs.
- **Ownership.** Each login has a fresh session ID. Protected commands require that session and resolve files under `accounts/{user_id}/`. Sign-out or rejected refresh invalidates jobs, clears both webviews and drops Paste last caches. Local files stay in place for the returning owner. Signed-out math uses `unowned/`. Legacy records stay at the channel root pending an explicit migration decision. The microphone, tray icon, shortcut overrides and capture safeguards are device settings. Revocation waits for clipboard delivery and synchronous History operations holding the account read lock. Workers can finish logging to the old profile and updating its detached cache after sign-out. The next session receives a new queue and cache. Remote logout is best effort with an existing access token and never holds up local sign-out. This isolates access through Duma. Local files remain readable to the OS user.
- **Recording recovery.** A worker buffers 50 ms mono PCM chunks in memory until key-down focus clears the exclusion and secure-field checks. Closing a recording allows a pending check 150 ms to finish. Unknown permission fails the save. A crash before clearance loses those buffered samples. With saving enabled it creates a new 24 kHz WAV in the owner profile, flushes each chunk and stores start time and available transcript in `pending-recordings/{run_id}`. Normal completion and recovery both separate a torn log tail from the next record. The logger retires the marker only after flushing the terminal event to disk. Opening that owner profile checks remaining markers against History and repairs unfinished WAV lengths before logging one interrupted attempt. Recovery runs locally and never submits or pastes a result. This protects against process exits. Power failure can still lose buffered writes.
- **Local files.** Settings, optional `audio/{run_id}.wav` files and the JSONL event log live in the app data folder. Logs can contain transcripts, spell-check and math selections, and output. Older logs may contain surrounding field text. New runs omit surrounding field contents and window titles. Excluded apps contribute no field text or window title. Duma streams audio to OpenAI for live transcription and when you choose **Retry from audio**.
- **History.** Compare a saved transcript or exact spell-check selection with the prepared result. Outside password fields, blocked results remain available to copy as **Not pasted**. Unchanged checks have no paste. Failed dictations and spell checks with valid input remain visible. For older checks missing the selection, retrieve the signed-in user's input by run ID. Never infer it from surrounding text.
- **Explicit retry.** Rust and the History buttons share one input policy. Retry uses the original local WAV, a complete transcript or the exact selection, with current preferences and dictionary. Only one retry may run at a time. It never reads the active field, pastes or blocks live writing. Store the root and previous run IDs in `evidence.root_run_id` and `evidence.source_run_id`, and the WAV ID in `run.audio.reused` when available. The `latest_writing` RPC excludes alternatives from its source lookup. Only an explicit choice can make a retry the preferred output.
- **Feedback.** History and the pill use the same editor. A thumb commits the vote alone and Done submits the note. SQLite stores submitted feedback and local drafts separately. Existing feedback JSON files remain readable. Only files referenced by a submitted revision can be sent.
- **Credentials.** The OpenAI API key stays on the backend. Duma keeps session credentials out of Settings and logs.

## Diagnosing a recent miss

Start with `accounts/{user_id}/logs/duma-YYYY-MM-DD.jsonl` for a signed-in run or `unowned/logs/duma-YYYY-MM-DD.jsonl` for signed-out math. Check the file near the reported time. Match `shortcut_pressed` and `run_completed` by `run_id`, and use the process ID to find `engine_started` for the macOS version and signed build revision. A start without completion can indicate an interruption. Check the channel-level `device-logs/` folder for a nearby `panic` record.

- Run `node docs/trace-run.mjs 2026-12-15T19:00:42 <path-to-daily-jsonl>` locally to see completed runs that overlap the five seconds before or after the reported time. Interrupted and still-running attempts have no completion record. Include adjacent files across midnight. The summary omits writing and free-form errors. Check `os_build` and `backup_types` and `copied_types` in the Copy trace for platform and format differences. Only fixed categories are logged because custom format names can contain private data. Compare `settings`, `evidence.input_equals` and `evidence.solver` to distinguish a disabled switch, a change during cleanup and zero supported matches. Older runs lack these facts.
- In schema 4, check the failed stage, error, `evidence.cause`, `target`, `target_at_paste` and `focus_at_paste`. Check `evidence.target_check` for replacement decisions. A matched preflight alone does not confirm insertion.
- For a sent paste inspect `run.outcome.delivery` for the observation, timings and clipboard restoration. Only an exact replacement of the UTF-16 range counts as confirmed. An unreadable field or a different edit stays unverified. Allow about 400 ms to see an exact match in those cases. A readable field that has not changed can take up to 1.5 seconds.
- `history_copy` and `history_version` record Duma actions by source run ID. Repeat paste runs record the action, source ID, original or final side, and outcome without duplicating the text. These local events do not monitor other apps’ clipboard use, typing or sends.

## Paying for users' AI

Elliot reports a shared provider hard limit and accepts that one user could exhaust the allowance. Keep that limit in place. Verify enforcement in the release review before expanding access. This audit did not check live provider settings. See [shared AI costs](vision.md#shared-ai-costs) for the product decision. The OpenAI key lives only in Supabase secrets, and only signed-in users can call the functions. Google OAuth testing limits sign-in to listed testers. Duma has no separate invite list or per-user cap.

## Speed

Recording starts before the socket connects. Prefetching the client secret removes a network round trip from most first dictations. The local clock starts at the hotkey callback. For dictation, `release_to_paste_ms` ends when Duma sends Paste and `release_to_observed_ms` ends at the first exact Accessibility match. The `press_to_*` equivalents include the whole action. An unverified paste has no observed duration. Report confirmation coverage alongside latency. Neither keyboard hardware time nor pixel rendering is observable here.

Use `timings` for monotonic offsets, `evidence.transcript` for socket events relative to `socket_started`, `evidence.server_timings` for optional handler durations and `run.outcome.delivery` for clipboard steps. Stages overlap. Subtract handler time from the HTTP round trip to estimate overhead outside the handler, including transport and gateway time. The existing log thread writes the local record. No timing request runs after paste.

### Offline timing report

Run `node scripts/timing.mjs LOG.jsonl [MORE.jsonl ...]` with Node 24.2 or newer on explicit, non-overlapping local logs. Compare separate reports for the same actions, text lengths, editor and cold/warm or overlapping conditions. Keep raw logs private. The report only emits allowlisted stage statistics and counts. Run `node --test app/tests/timing.test.mjs` for matched synthetic examples.

Each stage has its own sample count, median and nearest-rank p95 in milliseconds. Dispatch, verified insertion, clipboard completion and run logging start at release for dictation and press otherwise. Clipboard completion measures availability for another clipboard operation, not when the user starts speaking again. Coverage is exact confirmations divided by dispatched pastes, null when none were sent. Failures before dispatch, cancellation and unchanged selections stay outside that denominator. History retries have their own group.

Like [Universal Spell Check](https://github.com/ElliotDrel/Universal-Spell-Check/blob/4f744a8a76eada8bf3e3cbd8cc530386d9861877/rust/src/timing.rs), keep reached steps on failure and omit missing samples. Inspect `evidence.copy_timings` and `evidence.failed_paste_timings` for clipboard waits and partial work. Duma also measures observation and restoration after dispatch. Native format decoding is part of the clipboard operation. Provider attempts are nested within provider time. Never add nested or parallel stages. Outside-handler overhead uses paired responses only. Missing server data stays unknown. Timed-out waits are separate from completed HTTP calls.

## Non-negotiables

- Never target a known password field. Dictation and explicit paste shortcuts follow the current cursor. The [approved insertion rules](vision.md#insertion-rules) restrict replacements to the original target.
- Restore the clipboard after automatic pastes unless the user has copied something newer.
- No OpenAI API key on the computer or in the repo. The only credential the app stores is the refresh token in the OS credential store. No secret in any log.
- Confirm the actual inserted text in the target app. A field change alone cannot prove correct delivery.

## Removed from the prototype

The prototype’s threads, versions, voice edits, presets, undo, edit watch, vocabulary, selection modes and local SQLite store were removed on 2026-12-10. Hands-free dictation returned on Mac on 2026-12-13. Settings cover Google sign-in, hotkeys, microphone selection and testing, launch at login, audio saving and excluded apps. The OS manages launch at login.
