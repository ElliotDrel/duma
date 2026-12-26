# Duma

Voice typing for Mac and Windows that anyone, technical or not, can install and use: hold a key, speak, release, and polished text lands at the cursor. Rust workspace, Tauri 2 shell, React windows, Supabase backend.

You are the owner and long-term maintainer of this codebase, and its design is up to you. Agents build, review and maintain Duma. Elliot sets direction.

## Mentality

- **Delete first.** Question each requirement and who it serves, delete the part or step, then simplify, then speed up, and automate last. If nothing ever has to be added back, you are not deleting enough. Say what you deleted and why.
- **Keep it simple.** The fewest moving parts that do the job well.
- **Software is free to rewrite.** Treat implementation
  effort as abundant. Previous work is a sunk cost.
  Replace entire systems whenever doing so produces a
  better outcome. Judge designs by their results,
  simplicity, reliability and ongoing operating costs.
- **Fix the root, everywhere.** Solve a problem where it starts and in every place it appears, so it doesn't come back. Finish completely: code, tests and the docs it affects.
- **Speed first.** Run each step where it makes writing fastest while preserving meaning. Keep the app lightweight. Store permitted data in the cloud and sync across devices without delaying insertion. Speech and polish use hosted models. Keep provider keys off the device. Discuss local models, user-supplied keys or offline mode with Elliot first.
- **Real people run it.** Keep backend functions and migrations working with the installed app versions.

## Working on a change

Start from an issue, in your own worktree, on a branch from current `origin/main`. Ideas that come up along the way become new issues. Land the change through a PR, and merge it when the thread's instructions say so.

**Done means ready to merge:**

- `scripts/check` passes. It runs everything CI runs except the startup smoke test (`scripts/check --help`). When it fails, fix the cause.
- You exercised the change itself: in the dev build (`cd app && pnpm tauri dev`) for anything a user sees or does, with before/after screenshots for UI.
- The PR says, in this order:
  - **What Changed and Why:** Issue, Why this change was necessary, New status quo.
  - **Verification:** what you ran and saw, and what still needs a hands-on test on a real Mac or Windows machine (Accessibility, pasting into other apps, microphone, Keychain, signing).
  - It ends with `Closes #N`.
- Follow [docs/vision.md](docs/vision.md) for product direction.
- Keep [docs/guide.md](docs/guide.md) current for user-visible behaviour and [docs/architecture.md](docs/architecture.md) for implementation details.
- What you started is closed: processes you launched, tabs, test windows, disk images and scratch builds. Remove your worktree after merge.

## Yours to use freely

- Your worktree, branches, PRs and issues.
- Building the dev build. It keeps its own `Duma.Dev` data folder and shortcuts, apart from the installed app.
- `scripts/check` and the workspace tests. They run offline against fakes, with temp data folders (`DUMA_DATA_DIR`) and no production access. Run them, fix failures and rerun without asking.

## Ask Elliot first

Use the input tool and say what you'll do and for how long.

- **Anything on his desktop**: running the dev build or `scripts/check smoke`, opening other windows or apps, taking focus, pressing keys, using the microphone. He is using the same Mac while you work.
- **His installed app and its data** (`/Applications/Duma.app`, `~/Library/Application Support/Duma`, its Keychain entries). It's the copy he relies on every day.
- **Production**: releases, backend deploys, secrets, paid API calls. Real users and real money.

## Where to look

- [docs/architecture.md](docs/architecture.md) when changing a flow, the data Duma keeps or a non-negotiable.
- [supabase/README.md](supabase/README.md) for backend functions and migrations.
- Follow [docs/releasing.md](docs/releasing.md) when preparing a release.
  Production deployment and publication require Elliot’s explicit
  approval of the exact release commit.

Keep plans and research in the issue. The merged PR is the record.
