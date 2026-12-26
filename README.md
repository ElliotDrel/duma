# Duma

Open-source voice typing for Mac and Windows. Hold a key, speak, release: polished text is pasted where your cursor is. *Duma* is Russian for "thought".

**Unreleased.** The desktop client uses Google sign-in through Supabase. The hosted database and functions are deployed. See [backend setup](supabase/README.md).

Duma streams microphone audio to OpenAI for live transcription using a client secret valid for up to two hours. Duma’s backend receives the transcript or spell-check selection and context, calls OpenAI and saves the result. **Paste last** recovers the latest result. After a restart or on another computer this can include text saved before you cancelled or before a paste failed. Offline it uses the last result in memory. See the [v1 architecture](docs/architecture.md) for data handling and failure cases.

## Install

There are no published installers yet. For the Apple Silicon test build, sign in to GitHub and download the Mac artifact from a successful [CI run on main](https://github.com/ElliotDrel/duma/actions/workflows/ci.yml?query=branch%3Amain) within seven days. Unzip the download, open `Duma.dmg`, drag Duma to Applications, then open Duma from Applications. This test build uses production data and shortcuts. Main builds reuse the same self-signed identity and include microphone access. If Accessibility still shows an older Duma as enabled but shortcuts are disconnected, remove Duma there and add `/Applications/Duma.app` again.

## First run

On Mac, open Duma from Spotlight, the Dock or Applications. **History** opens with 100 recent dictations and spell checks on this Mac. Choose **Load older** for earlier entries. Compare the original transcript or selection with the final text. Deletions are struck through and additions are underlined. Choose **Side by side**, **Original** or **Final text** on a changed entry. Click text to copy it, use **Show more** for long entries or open the clock for timing details. The copy button copies the full final result unless you’re viewing the original. Saved dictations also have a play button.

**Not checked** shows the selected text and the error if spell check failed after receiving a valid selection. **Dictation failed** keeps unsuccessful recordings visible. **Retry from audio** runs transcription and cleanup again. **Retry polish** uses the saved raw transcript without sending audio. Both use the usual paid AI services. Each attempt gets a separate History entry and shares the original audio. Copy the new result when ready. Duma never pastes a retry into the current window.

On a changed dictation, **Remove AI Polish** switches to the raw transcript. **Add AI Polish** restores the saved result instantly. The choice stays on this Mac and affects copying and future pastes. Text already pasted elsewhere stays where it is.

Small edits appear inline. When most of a sentence changes, History shows the old and new sentences on separate lines. Click either thumb in the paste pill or History to save a rating immediately. Add an optional note, paste a screenshot or attach files. **Done** saves the note. Duma also saves a local backup every 15 seconds and on leaving the editor. While you write a note, new recording and paste status appears beside the rating buttons. Your note stays attached to the result you rated. You can edit feedback in History. Duma does not track what you type after it pastes.

History stays on the computer when you sign out. For older spell checks missing their original selection, Duma looks up matching inputs in your signed-in account. **Pasted** means Duma observed the exact replacement. **Paste sent** means Duma sent the shortcut but couldn’t verify the text. Check the field before trying again.

If Duma blocks a paste, the prepared result stays in History as **Not pasted**. Click the text to copy it, or focus the right field and press **⌃⌘V** to retry the latest result. Duma never retries a paste on its own.

Choose **Settings** at bottom left. To add a menu bar icon, turn on **Show Duma in the menu bar** under Preferences. Closing the window keeps shortcuts active. On Windows, open Duma from the system tray. First launch opens setup automatically.

1. Choose **Sign in with Google**. Finish in your browser. Duma returns to the foreground and shows your account or an error. **Sign out** signs out only this computer. If you start offline, your email appears after the next successful refresh.
2. On Mac, keep **Automatic (built-in first)** or choose a preferred microphone. If it disconnects, Duma tries the built-in mic and other available inputs on your next recording. Choose **Allow microphone** if prompted. **Check sound** is optional. Speak while it listens for up to two seconds. The check stays on this computer and is discarded.
3. On macOS, grant Accessibility access. Duma reconnects shortcuts automatically. Wait for **Ready to dictate** and check the shortcut shown there.
4. On a fresh Mac install, hold **Fn** to dictate and release to paste. For spell check, select text and press **⌘⌥U**. Press **⌃⌘V** to paste the last result with its saved choice. Press **⌃⌘⇧V** to paste the last raw dictation once, even after a spell check. Existing installs keep their saved shortcuts. Check for conflicts with other dictation apps before using the same keys.
5. With **Fn** assigned, press **Fn + Space**, double-tap **Fn** within half a second, or hold **Right Option** and press **Space** and **period** together for hands-free dictation. Tap **Fn** or repeat the chord to finish. **Esc** cancels. A single short tap or a rapid third tap cancels without pasting. Hands-free dictation finishes automatically at 20 minutes.
6. To change a shortcut, click it and press the new combination. Escape stops recording a shortcut unless you’re setting Cancel. If Wispr Flow is running, Duma checks its locally saved shortcut map for conflicts with the Mac defaults and displays a warning. Duma never changes Flow’s settings.

Start another dictation as soon as you release. Dictations paste in order. You can also press **⌘⌥U** while holding **Fn** or speaking hands-free. Spell check can paste before you stop speaking. Each result goes to the current cursor or selection, even if you switch apps. Keep the selection highlighted to replace it. Both paste shortcuts leave the text on your clipboard. Normal dictation and spell check restore your previous clipboard.

The smaller pill shows the other action. **Esc** cancels the main action. While a check is running, pressing the spell-check shortcut again won’t start a duplicate. Rate a result from the smaller pill in History.

The clock in History shows when Duma sent Paste and, where the app exposes the exact change, when Duma first observed it. For dictation, use **Release → observed** to exclude speaking time. For spell check, use **Press → observed**.

During dictation, Duma follows Mac output changes and mutes supported devices. It restores sound when recording stops, before waiting for the transcript. An already-muted device stays muted.

While Duma owns **Fn**, it temporarily changes the Mac’s Globe tap from **Show Emoji & Symbols** to **Do Nothing** across all apps. **⌃⌘Space** still opens emoji. Duma restores the original preference on quit or rebind, unless you changed it yourself. After a forced quit, restoration runs at the next launch.

Settings save automatically. Installed builds start at login by default. Turn off **Start Duma when I log in** to opt out. Development builds and `--startup-smoke` never register a login item.

## Math mode

On Mac, select text and press **⌘⌥M** by default to solve unfinished equations locally, even when signed out. **Solve math selection** leaves spelling and surrounding text alone. It spaces multiplication signs in equations it solves. For example, `teh total is 3*4=` becomes `teh total is 3 * 4=12`. If nothing can be solved, Duma skips the paste. Upgrades keep custom bindings. Rebind it in **Settings → Shortcuts** if you use that shortcut in Wispr Flow or for Minimize All Windows.

Under **Settings → Preferences**, enable **Math mode for voice typing** or **Math mode for spell check** independently. Both start off. The usual AI cleanup runs first. Voice typing asks for spoken equations as symbols. Duma calculates locally as the last step, leaving raw transcripts intact. History highlights Math Mode answers in purple and keeps the solved result locally. The cloud saves the AI output before calculation, so **Paste last** on another device may return the unfinished equation.

Use digits, parentheses, `+`, `-`, `*`, `/` and postfix `%` (divide by 100). End arithmetic with `=` in prose, voice typing and spell check. Only **Solve math selection** can infer it when the whole selection is a calculation, for example `52,000 + 46,000` becomes `52,000 + 46,000 = 98,000`. Separate equations with prose, a semicolon or a new line. A single linear unknown can be a letter or a short uppercase name, as in `3250=1400+(CS+1140) -> CS=710`. Use explicit multiplication. Duma mirrors thousands separators, includes simplified fractions for non-integer division, rounds to five decimal places and marks repeating decimals with `...`.

## Develop

Requirements: Rust [pinned by the project](rust-toolchain.toml), Node 26, pnpm.

```sh
cd app && pnpm install && pnpm tauri dev   # run the app beside the installed build
cargo test --workspace                     # tests
cargo clippy --workspace --all-targets -- -D warnings
```

Before merging writing changes, require component tests and the [writing replay](crates/duma-core/src/engine/tests/replay.rs) included in `cargo test --workspace`. With dependencies cached, run `cargo test --locked --offline -p duma-core --lib engine::tests::replay` twice. Each case uses disposable storage, synthetic input, controlled replies and a simulated editor. The negative control corrupts only the destination. Remove its `#[should_panic]` line locally to see the expected and observed text fail the check, then restore it.

Replay checks plain-text layout and clipboard policy. For native changes, verify shortcuts, microphone permissions, focus, selection changes, rich formatting and clipboard restoration in real editors on affected platforms (macOS Accessibility and Pasteboard, Windows UI Automation and Clipboard). For quality changes, run [reviewed writing cases](https://github.com/ElliotDrel/duma/issues/11). Before release, rehearse [clean install and upgrade](https://github.com/ElliotDrel/duma/issues/40) in isolation. Keep personal data, paid evaluations and production installs out of routine CI.

For desktop tests, agree on a hands-off window first. Open test pages in a dedicated tab group or isolated browser and keep their IDs. Before returning control, close only the tabs, windows and processes you opened, eject test images, remove disposable fixtures and verify nothing was left open.

Dev uses `Duma.Dev` and separate shortcuts. Dev and production use separate OS credential entries for their rotating refresh tokens. Access tokens and realtime secrets stay in memory. The public Supabase project URL and publishable key are in [config.rs](crates/duma-core/src/config.rs).

The workspace tests run offline. The ignored `hosted_backend` test needs `DUMA_TEST_SUPABASE_URL`, `DUMA_TEST_SUPABASE_KEY` and `DUMA_TEST_REFRESH_TOKEN`. Use a disposable test session. It rotates that token, requests a realtime secret, submits a sample dictation and checks the newest run.

## Release

Installed builds check [GitHub Releases](https://github.com/ElliotDrel/duma/releases) in the background at launch and every four hours. Duma verifies the package and signed version, then waits for ten quiet seconds after activity or leaving Settings. Active sign-in, microphone tests and Settings changes also delay installation. Once installation starts, Duma ignores new shortcuts until it restarts or the installation fails. A failed check or download leaves the running app usable until the next check. Dev builds never auto-update.

To update existing test installs, choose a higher version than the installed build. Bump the workspace version and lockfile together, then push a matching stable tag such as `v0.2.0` from the tested commit. [Release CI](.github/workflows/release.yml) runs tests and startup checks, then stages both platforms in one draft. Publication requires a disk image and signed update entries for Apple Silicon, Intel Mac and x64 Windows. If packaging fails, rerun the failed jobs. CI verifies the final packages and signed versions against the app’s embedded public key and rebuilds the feed. Never move a published tag. For a faulty published build, ship the corrected code with a higher version.

Keep the Tauri signing key backed up privately. GitHub Actions uses `TAURI_SIGNING_PRIVATE_KEY` and the app embeds its public key. This authenticates updates. Initial installer trust and macOS permission continuity require separate OS signing setup. Verify microphone and Accessibility access after an actual Mac upgrade.

## License

[MIT](LICENSE)
