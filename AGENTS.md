# Duma

Voice typing for Mac and Windows: hold a key, speak, release, and polished text lands at the cursor. Rust workspace, Tauri 2 shell, React settings window, Supabase backend. The design is [docs/architecture.md](docs/architecture.md). Read it before changing behaviour.

## Core mentality

- **Cloud first, and only cloud.** Speech and polish run on hosted models behind Duma's own backend. The app signs in. It never holds an OpenAI key and never runs a model on the computer. Elliot committed to this on 2026-12-12 as the one direction, so there is one path to make good instead of two to maintain.
- **Do not add a second avenue.** No local models, no bring-your-own-key, no offline mode, no local-only storage option. Delete code that only serves one of these. If a task seems to need one, stop and raise it with Elliot: that is a change of direction, not a feature.
- **Keep it simple.** Nothing has shipped, so there is nothing to optimise, migrate or stay compatible with. Build the fewest moving parts that make dictate, spell check and paste last work well. Anything else is a [future issue](https://github.com/ElliotDrel/duma/issues?q=label%3Afuture), not code.
- **Delete first, in this order.** (1) Question every requirement, whoever gave it, Elliot included. (2) Delete the part or the step. If nothing ever has to be added back, not enough was deleted. (3) Only then simplify what is left. (4) Then make it faster. (5) Automate last. Never optimise something that should not exist. When you delete something Elliot asked for, say what and why.
- **Version 1 is Duma on Elliot's MacBook, ready to use.** Do not tag, release or call anything v1 before that.

## Why cloud first

- **The product is the quality of the final text.** That depends on the strongest language models, and those are hosted. In the planning research (November 2026), blind raters preferred cloud-polished text to a faster local competitor's, 87 to 39.
- **Mac and Windows from one code path.** Local models need a different runtime per chip and are slow on PCs without a good graphics card.
- **The account features need a backend anyway:** paste last on any computer, every transcript saved so it can be retried, and other people using Duma without their own key.
- **Learning from real use.** One table of runs across all machines is easier to learn from than log files pulled from each computer.
- **Local first is taken.** Phonon, Handy and VoiceInk are there already. Duma's edge is the loop, not where the model runs.

## What we accepted

- Audio and text go to OpenAI, text goes to Duma's backend, and nothing works offline. Say so plainly in user-facing docs. Do not build around it.
- Elliot pays for usage. The OpenAI project's monthly budget is the only cap in v1.
