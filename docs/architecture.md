# Duma v1 architecture

[Product vision](vision.md) · [Open decisions](discussion.md)

> **Desktop client implemented.** The hosted Supabase project exists and its public URL and publishable key are in [config.rs](../crates/duma-core/src/config.rs). The hosted `runs` table and both functions are deployed. [Google OAuth and the server secret](../supabase/README.md) are configured for the private trial.

This describes the private Mac milestone and shared desktop code as of December 25, 2026. The November design has evolved. Future scope remains open.

## Core features

1. **Dictate** by holding the shortcut or using [hands-free mode on Mac](guide.md#first-run). Duma records, transcribes, polishes and pastes at the current cursor.
2. **Spell check:** select text, press the hotkey. Duma replaces the selection with the corrected text (Universal Spell Check behavior).
3. **Solve math selection** fills equations locally without spell check or a network request.
4. **Paste last** recovers the latest result. A saved result may never have been pasted, including when cancellation happens after the server receives the request.

The current build has no personal dictionary, threads, voice edits, presets, undo or post-paste edit tracking.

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

**Concurrent actions.** The engine admits up to 24 shortcut actions, including one live microphone, with four concurrent polish calls shared by speech, spelling and retries. A full queue warns before starting another action. A bounded number of preparations can wait for polish without consuming its deadline. Dictation and subsequent paste shortcuts wait for earlier ordered deliveries. Selection edits and explicit recovery during live recording can finish independently. Delivery and the last-result cache share a lock. Native Copy and Paste also share the clipboard lock and preserve newer copies.

Each action has its own cancellation signal. Overlapping completions carry the result ID for feedback. Selection capture compares the requested action, process, native field, UTF-16 range and source with pending edits. If those other details match but Duma cannot compare the fields, it declines the new action, records `selection_unverified` and asks the writer to reselect the text. Native field comparisons run outside the claims lock. The claim expires when the job finishes or is cancelled. There is no persistent selection cache.

The offline timing report separates `press_to_mic_idle` and `press_to_mic_overlap` and reports `polish_wait`. Use `evidence.pending_at_start` for the number already accepted and the `polish_queued` and `polish_admitted` offsets for time waiting on available model calls. `queue_full` records a refused shortcut. `selection_duplicate` links an extra key press to the existing run without creating another History item. The offline replay `twenty_rapid_dictations_keep_order_across_distinct_and_repeated_checks` reports simulated microphone p95 with and without earlier work.

**Spell check.** Duma first reads selected text or the exact UTF-16 range from Accessibility. If neither provides usable text, a nonempty range outside terminals can trigger Copy. Duma rechecks focus and restores the backup only while the copy is current. On Windows, Copy must come from the focused process. When an editor delegates Copy to a helper or hides the owner, Duma leaves the unverified clipboard alone and stops before sending text. Blank text stays local. Duma sends up to 20,000 selected characters to `polish` with mode `spellcheck` and the app name plus the optional math flag for context. Longer selections stay local. For changed results, the job keeps the original field handle and checks the process, role, UTF-16 range and exact contents again before writing. A Copy alone cannot authorize a replacement. Duma checks the handle after clipboard setup and directs Mac selection shortcuts to the original process. This reduces the focus race but the editor handles the event asynchronously. If blocked, recover the result explicitly with Paste last. A failed request leaves the field untouched.

**Meaning checks.** Before local math, compare the model output with the transcript or selection. Normalize English contractions, spoken amounts and equation symbols, then check negation, certainty, likely names, numeric details and substitutions. Spell check requires a matching word sequence after normalization, allowing character insertions, deletions and adjacent swaps. A single substituted letter may change a name or reverse a verb. Dictation compares normalized words in order. It allows interruptions in verb phrases, repeated subject pronouns and exact adjacent phrases of two to eight words, explicit corrections, spoken formatting and narrow equivalent phrasing. Spoken bullet markers must line up with actual list items. Extra matching words cannot justify a changed instruction. Arithmetic keeps its operators even without an equals sign. These heuristics cannot detect transcription errors. Rejection keeps the transcript on dictation and audio retry and fails polish-only retry. Spell check discards the response. If the model changed a written equation and spelling math is enabled, the local solver can still finish the original equation. Other rejected spelling edits leave the selection untouched.

**Silent input.** If every sample quantizes to zero, Duma reports a microphone problem. A connection may open, but Duma sends no silent recording for transcription. The local audio preference still applies.

**Rich text handoff ([#45](https://github.com/ElliotDrel/duma/issues/45)).** Keep attributed runs local to the job alongside its original field and UTF-16 range. Map the final correction before calling the guarded replacement path. Recheck the same target after any formatting prompt. The current paste publishes plain text. Clipboard backup protects the previous clipboard and cannot restore document styling.

**Math mode.** The standalone shortcut shares selection capture and delivery with spell check and skips sign-in and polish. Two independent opt-in preferences add `context.math_mode` to the corresponding polish request. Every valid dictation requests polish. The client compares written equations with the original before accepting spell-check output. It preserves variable names and excludes list markers. A number or unfinished expression on the next line may be the supplied answer. A blank line, numbered list marker, independent prose or another equation establishes a separate item. A value followed by “and” or “or” remains an answer even if another calculation follows. Voice can convert speech to equivalent notation. Only the desktop solves, after cleanup and, for dictation, cursor spacing. Standalone selection math bypasses the model and alone may infer an equals sign. Local History keeps the final text. The cloud stores the model output before solving. On another device Paste last can therefore return an unfilled equation. Standalone solves have no cloud run.

The local run records `evidence.math_status` as `disabled`, `rejected`, `no_equals`, `no_eligible_equation` or `solved`. Each generated answer has a half-open UTF-16 highlight in `math_ranges` and a corresponding group of inverse edits in `math_undo`. Apply the chosen groups to that exact saved result in descending offset order. Each edit stores `[start, end, replacement]`, with only empty text or the original multiplication sign and spacing. This restores the pre-solve equation, removing any inferred equals sign, without duplicating the expression. The [History controls for individual changes](https://github.com/ElliotDrel/duma/issues/63) are separate.

**Paste last.** After a blocked or unverified paste, Duma prioritizes the local result for recovery without waiting for the network. Otherwise Duma requests the newest non-null output and its UUID v7. That run wins if there is no local result in memory or its ID exceeds the last ID tracked locally. Duma advances that ID when it accepts a cloud result or reaches the finish step for dictation, spell check or math, even on failure. An action still being prepared has no effect on this comparison. Duma uses the matching nonempty result from the 100 most recent local History entries to preserve solved math and cursor spacing. If there is no match in that window, it strips wrapper tags from the cloud output and rechecks the result against the saved transcript or spell-check selection. A rejected result falls back to that source. Otherwise, including when the lookup fails or returns nothing, Duma uses the exact local result in memory. Changing accounts clears both the result and the run ID.

**Paste last raw dictation** uses the last transcript in memory, skipping spell checks. After restart it looks up the latest completed dictation for the signed-in account. A matching result in the same 100-entry window can preserve the original transcript’s exact whitespace. Changing accounts clears both caches. Both shortcuts leave the pasted text on the clipboard.

**Remove AI Polish** stores only the run ID in the local `history.sqlite3` database. **Add AI Polish** removes that preference. History and Paste last use the saved choice. Neither action edits run logs, syncs preferences or calls the model.

## Data

- **Run ID.** At key-down Duma creates a UUID v7. It identifies the local run log entry, the optional audio file and the request to `polish`.
- **Cloud (`runs` table, per run):** run id, user, mode (`dictate` / `spellcheck`), transcript or input text, polished text, app name, model, stage timings, error, created at. Row-level security: users read only their own runs.
- **Ownership.** Each login has a fresh session ID. Protected commands require that session and resolve files under `accounts/{user_id}/`. Sign-out or rejected refresh invalidates jobs, clears both webviews and drops Paste last caches. Local files stay in place for the returning owner. Signed-out math uses `unowned/`. Legacy records stay at the channel root pending an explicit migration decision. The microphone, tray icon, shortcut overrides and capture safeguards are device settings. Revocation waits for clipboard delivery and synchronous History operations holding the account read lock. Workers can finish logging to the old profile and updating its detached cache after sign-out. The next session receives a new queue and cache. Remote logout is best effort with an existing access token and never holds up local sign-out. This isolates access through Duma. Local files remain readable to the OS user.
- **Local files.** Settings, optional `audio/{run_id}.wav` files and the JSONL event log live in the app data folder. Logs can contain transcripts, spell-check and math selections, and output. Older logs may contain surrounding field text. New runs omit surrounding field contents and window titles. Excluded apps contribute no field text or window title. Duma streams audio to OpenAI for live transcription and when you choose **Retry from audio**.
- **History.** Compare the saved transcript or exact spell-check selection with the prepared result. Except in password fields, keep blocked results available for copying and mark the original attempt as **Not pasted**. For older checks missing their selection, read the signed-in user’s input by matching run ID. Never infer a selection from nearby field text. Unchanged checks have no paste. Failed dictations and failed spell checks with valid captured input remain visible. A retry uses either the original WAV or the raw transcript for polish alone. It stores a new run with the previous run ID in `evidence.source_run_id` and the WAV ID in `run.audio.reused` when available. It reads no current field and never inserts text.
- **Feedback.** Save a rating immediately on click. Sync the temporary file, rename it and sync its directory before reporting success on Mac. Store the latest rating and optional note in `feedback/{run_id}.json` beside the local logs. The pill and History share a feedback editor. Save notes on Done, on leaving and every 15 seconds while dirty. Attachments live in `feedback/{run_id}/{attachment_id}/`. Duma does not upload feedback or use it to update the model automatically.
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
