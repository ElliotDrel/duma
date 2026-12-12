# Duma

Open-source voice typing for Mac and Windows. Hold a key, speak, release: polished text is pasted where your cursor is. *Duma* is Russian for "thought".

**Prototype, not released.** Duma supports dictation, spell check for a selection, paste last and cancel, as described in [the v1 architecture](docs/architecture.md). It runs on one computer with your own OpenAI key (kept in the system keychain) and sends your audio and text to OpenAI for processing. Paste last uses this computer's last result, kept in memory. The cloud half of the v1 design (sign-in, Supabase, paste last from any of your computers) is not built. There is no record of a dictation completing on a real microphone yet. [docs/findings-2026-12-10.md](docs/findings-2026-12-10.md) has the full review and the plan. [Future issues](https://github.com/ElliotDrel/duma/issues?q=label%3Afuture) list what comes after v1.

## Install

There are no installers yet. Run it from source (below).

## First run

Open Settings from the menu bar on macOS or the system tray on Windows. Duma opens it automatically on first run.

1. Paste your OpenAI key and choose **Save key**. Duma checks it with a single `GET /v1/models` request that uses no model tokens. A rejected key leaves the previous key in place. If OpenAI is unreachable, Duma saves the key and tells you it could not verify it.
2. Select an input or keep **System default**, then choose **Test microphone**. Allow microphone access if prompted. The one-second test stays on your computer and is discarded.
3. On macOS, grant Accessibility access. Choose **Restart Duma** if shortcuts are still off.
4. Hold the **Dictate** shortcut, speak, then release. To change a shortcut, click it and press the new combination. Escape stops recording a shortcut unless you’re setting Cancel.

Settings save automatically. Installed builds start at login by default. Turn off **Start Duma when I log in** to opt out. Development builds and `--startup-smoke` never register a login item.

## Develop

Requirements: Rust (stable), Node 26, pnpm.

```sh
cd app && pnpm install && pnpm tauri dev   # run the app beside the installed build
cargo test --workspace                     # tests
cargo clippy --workspace --all-targets -- -D warnings
```

Dev uses `Duma.Dev` and adds `Shift` to each default shortcut, including cancel. Existing custom shortcut sets are preserved. Put `OPENAI_API_KEY=...` in a `.env` at the repo root for local runs (gitignored; debug builds only). Both builds still use the same OS keychain entry.

Latency bench (needs the key): `cargo run -p duma-core --example bench -- <24kHz-mono-16bit.wav> [runs]`

## Release

Not usable yet: the repo has no `TAURI_SIGNING_PRIVATE_KEY` secret, so a release cannot sign its updates. Once it does: bump `version` in the root `Cargo.toml`, commit, then tag and push: `git tag v0.2.0 && git push origin v0.2.0`. CI builds the installers and publishes the release. Installed apps check at launch and every four hours, then install and restart once no dictation is running. The check and the restart are not atomic, so a dictation started in that instant is cut off.

## License

[MIT](LICENSE)
