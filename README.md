# Duma

Open-source voice typing for Mac and Windows. Hold a key, speak, release: polished text is pasted where your cursor is. *Duma* is Russian for "thought".

**Unreleased.** The desktop client uses Google sign-in through Supabase. The hosted project exists, but Google sign-in is not configured and the `runs` table and `token` and `polish` functions are not deployed yet. You can build the app, but you cannot sign in or use the shortcuts for dictation, spell check or paste last yet.

Duma streams microphone audio to OpenAI for live transcription using a short-lived client secret. Duma’s backend receives the transcript or selected text and context, calls OpenAI and saves the result. **Paste last** repeats exactly what Duma last pasted on this computer unless another computer has a newer result. After a restart it uses the newest saved result. Offline it uses the last result in memory. See the [v1 architecture](docs/architecture.md) for data handling and failure cases.

## Install

There are no installers yet. Run it from source (below).

## First run

Open Settings from the menu bar on macOS or the system tray on Windows. Duma opens it automatically on first run.

1. Once the backend is ready, choose **Sign in with Google**. Finish in your browser and return to Settings. **Sign out** signs out only this computer. If you start offline, your email appears after the next successful refresh.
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

Dev uses `Duma.Dev` and adds `Shift` to each default shortcut, including cancel. Dev and production use separate OS credential entries for their rotating refresh tokens. Access tokens and realtime secrets stay in memory. The public Supabase project URL and publishable key are in [config.rs](crates/duma-core/src/config.rs).

The workspace tests run offline. The ignored `hosted_backend` test needs `DUMA_TEST_SUPABASE_URL`, `DUMA_TEST_SUPABASE_KEY` and `DUMA_TEST_REFRESH_TOKEN`. Use a disposable test session. It rotates that token, requests a realtime secret, submits a sample dictation and checks the newest run.

## Release

Not usable yet: the repo has no `TAURI_SIGNING_PRIVATE_KEY` secret, so a release cannot sign its updates. Once it does: bump `version` in the root `Cargo.toml`, commit, then tag and push: `git tag v0.2.0 && git push origin v0.2.0`. CI builds the installers and publishes the release. Installed apps check at launch and every four hours, then install and restart once no dictation is running. The check and the restart are not atomic, so a dictation started in that instant is cut off.

## License

[MIT](LICENSE)
