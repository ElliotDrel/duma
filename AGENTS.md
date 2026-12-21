# Duma

Voice typing for Mac and Windows: hold a key, speak, release, and polished text lands at the cursor. Rust workspace, Tauri 2 shell, React windows, Supabase backend. [docs/architecture.md](docs/architecture.md) is the design and its non-negotiables. Read it before changing behaviour. The [README](README.md) is the user manual.

## Direction

- **Cloud first, and only cloud.** Speech and polish run on hosted models behind Duma's backend. The app signs in, never holds an OpenAI key and never runs a model locally. No local models, bring-your-own-key, offline mode or local-only storage. A task that seems to need one is a change of direction: raise it with Elliot.
- **Keep it simple, delete first.** Question the requirement, delete the part, then simplify, speed up and automate, in that order. When you delete something Elliot asked for, say what and why.
- **Real users run it.** Elliot uses the installed app daily and the backend is live. Keep functions and migrations compatible with installed clients.

## How work flows

1. **One issue, one branch, one PR.** Work in your own worktree on a branch from current `origin/main`. Nobody pushes to `main`. Feature ideas that come up along the way become new issues, not scope.
2. **Verify locally.** `scripts/check` runs the same steps as CI (`scripts/check --help`). Run it before pushing. Fix the cause of a failure; never skip a check.
3. **Open a ready PR** using the template, with `Closes #N`. CI runs on every push. `ci` is the one required check.
4. **Merge** with a squash once `ci` is green and review comments are answered. The branch is deleted on merge. Remove your worktree.
5. **Releasing is separate from merging.** Merging never changes what users run or the live backend. See the [README](README.md#release).

## Ways to hurt Elliot

- **The installed app is his.** Never write to `~/Library/Application Support/Duma` (Windows `%LOCALAPPDATA%\Duma`), its Keychain entries or `/Applications/Duma.app`. Dev builds use `Duma.Dev` and their own shortcuts. Tests use `DUMA_DATA_DIR` with a temp folder.
- **The desktop is shared.** Anything that opens windows, takes focus, presses keys or uses the microphone needs Elliot's go-ahead through the input tool first. Say what you'll do and how long it takes.
- **Clean up what you start.** Kill only PIDs you launched. Close your tabs, windows and test apps, detach disk images and delete scratch builds, even when the run fails. Don't report cleanup you didn't verify.
- **Production is live.** Never deploy functions, push migrations, change secrets or publish a release from a branch. Paid API calls in tests need Elliot's OK.

## Verifying

- `scripts/check` covers frontend tests, typecheck, rustfmt, clippy, workspace tests (offline, with fakes) and Supabase function tests.
- `scripts/check smoke` launches the app briefly with `--startup-smoke`. CI runs it on Mac and Windows. Locally it needs the desktop.
- `cd app && pnpm tauri dev` runs the dev build beside the installed one.
- Behaviour that only a real Mac shows (Accessibility, paste into other apps, microphone, Keychain, signing) needs a hands-on test. Say in the PR exactly what was and wasn't tested that way.
- A UI change needs before/after screenshots in the PR.

## Where things live

| Path | What |
| --- | --- |
| `crates/duma-core` | Engine: runs, settings, history, logs, backend client, math |
| `crates/duma-platform` | OS layer: hotkeys, audio, paste, Globe key |
| `crates/duma-openai` | Realtime transcription client |
| `app/src-tauri` | Tauri shell: tray, windows, overlay pill, updater |
| `app/src` | React: settings, history, feedback, overlay |
| `supabase/` | Edge functions, migrations, [deploy notes](supabase/README.md) |
| `.github/` | CI, release, Mac signing scripts |

## Docs

Update the README when user-visible behaviour changes and `docs/architecture.md` when a design decision changes. Don't commit plans, research notes or PR summaries: the issue holds the plan and the merged PR is the record.
