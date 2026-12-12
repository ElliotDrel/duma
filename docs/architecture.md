# Duma v1 architecture

> **Partly built (checked 2026-12-12).** The code has the v1 actions (dictate, spell check, paste last, cancel) and local setup controls. The cuts under "Removed from the prototype" below are done. Supabase, sign-in, the `token` and `polish` functions and the `runs` table are still planned. The app still uses the user's own OpenAI key from the OS keychain, and paste last uses this PC's last result in memory. See [findings-2026-12-10.md](findings-2026-12-10.md).

Decided with Elliot on 2026-11-20. KISS: the fewest moving parts that make the core work well. Anything not listed here is a [future issue](https://github.com/ElliotDrel/duma/issues?q=label%3Afuture), not v1.

## Core features

1. **Dictate:** hold the hotkey, speak, release. Duma records, transcribes, polishes, and pastes the text at the cursor.
2. **Spell check:** select text, press the hotkey. Duma replaces the selection with the corrected text (Universal Spell Check behavior).
3. **Paste last:** press the hotkey to paste your most recent result, from any PC signed into your account.

Nothing else in v1: no dictionary, threads, voice edits, presets, undo, or edit watch.

## Moving parts

| Part | Job |
| --- | --- |
| Desktop app (Rust + Tauri, Mac and Windows) | Hotkeys, mic, overlay pill, selection copy, paste, sign-in. |
| Supabase | Sign-in, one `runs` table, two edge functions (`token`, `polish`). Holds the OpenAI key. Nothing else. |
| OpenAI | `gpt-live-transcribe` for speech, `gpt-6-luna` (reasoning effort `none`, standard tier) for polish and spell check. |

## Flows

**Dictate**

1. Key down: the app asks `token` for a short-lived OpenAI client secret (cached until near expiry) and opens the transcription socket.
2. While the key is held, audio streams to OpenAI. No partial text is shown or sent back to the UI.
3. Key up: the app commits the audio and waits for the full transcript.
4. The app sends the transcript to `polish`. The function saves the transcript, polishes it, saves the result, and returns the text.
5. The app pastes the text into the focused field.

**Spell check:** the app copies the selection, sends it to `polish` with mode `spellcheck`, and pastes the result over the selection. Saved as a run like a dictation.

**Paste last:** the app fetches the user's newest run and pastes it. Offline, it falls back to this PC's last result in memory.

There is no local database and no sync. The app reads the cloud on demand.

## Data

- **One `run_id` ties everything together.** The app creates it (UUID v7) at key-down. It names the local audio file, tags every local log line, and is the primary key of the cloud row. Any run can be reprocessed from its audio by that id.
- **Cloud (`runs` table, per run):** run id, user, mode (`dictate` / `spellcheck`), transcript or input text, polished text, app name, model, stage timings, error, created at. Row-level security: users read only their own runs.
- **Local only:** `audio/{run_id}.wav` and the JSONL event log (`run_id` on every line), in the app data folder. Audio never goes anywhere except OpenAI for transcription.
- **Never:** the OpenAI key on a user's machine.

## Paying for users' AI

The OpenAI key lives only in Supabase secrets, and only signed-in users can call the functions. The OpenAI project's monthly budget limit is the spending guard. No invite list or per-user caps in v1; add them as issues if spend becomes a problem.

## Speed

Measured with `crates/duma-core/examples/bench.rs` on a pre-recorded clip, not live speech. Today: transcript 0.33-0.54 s after release, polish 1.15-2.0 s. Polish is the bottleneck. v1 levers: a stable cacheable prompt prefix, a warm connection to `polish`, and the `polish` function hosted near OpenAI (US East).

## Non-negotiables (to be guarded by CI; none are guarded yet)

- Text lands in the field the user was in, never anywhere else.
- The user's clipboard is restored after a paste.
- No secret in the app, the repo, or the logs.
- Release-to-text latency does not regress beyond the bench budget.

## Removed from the prototype

Done 2026-12-10: threads and versions, voice edit, presets (spell check is now one built-in action with its own hotkey), undo, edit watch, vocabulary, selection modes, hands-free tap-to-toggle recording, the local SQLite store, the Threads and Presets screens, and most of the Settings page. Settings cover the OpenAI key, four hotkeys, microphone selection and testing, launch at login, audio saving and excluded apps. The OS manages launch at login. The models, prompts and timeouts are constants in `crates/duma-core/src/config.rs` and `prompts.rs`.

Still to remove: the user-supplied API key in the keychain, once the backend exists to replace it.
