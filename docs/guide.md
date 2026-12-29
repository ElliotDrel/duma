# Duma user and developer guide

Open-source voice typing for Mac and Windows. Hold a key, speak, release: polished text is pasted where your cursor is. *Duma* is Russian for "thought".

**Unreleased.** The desktop client uses Google sign-in through Supabase. Cross-device History requires the writing sync migrations on the backend. If sync is unavailable, Duma keeps your work on this computer and retries in the background. See [backend setup](../supabase/README.md).

Duma streams microphone audio to OpenAI for live transcription using a client secret valid for up to two hours. It saves recordings on this computer by default, including cancelled dictations. Turn off **Keep the audio of every dictation** under **Settings → Preferences** to stop. Duma’s backend receives the transcript or spell-check selection and calls OpenAI. Both send the app name. Dictation can also send the window title and text before the cursor when available. Duma omits both for excluded apps and known secure fields. The backend saves each request and result, and OpenAI stores the response. See [text storage](../supabase/README.md#text-storage).

**Paste last** recovers the latest result. Duma checks local History to block cancelled and interrupted dictations. The other computer can recover a result after the originating device uploads its final status. A model response alone cannot authorize recovery. Offline it can recover eligible local results and your saved choices after restart. See the [architecture](architecture.md) for failure cases.

## Install

The test build is for invited testers on Apple silicon Macs. It uses production services and shortcuts. You need GitHub access for the download and a Google account to sign in. No developer tools or AI key are needed.

**Already have Duma?** Stop here. Keep your installed copy and ask whoever sent you the build for upgrade instructions. See [how automatic updates work](#release).

1. Open the [Mac builds](https://github.com/ElliotDrel/duma/actions/workflows/ci.yml?query=branch%3Amain) while signed in to GitHub. Choose the successful run with the build ID you were given. GitHub calls this ID a commit.
2. Under **Artifacts**, choose `Duma-mac-<commit>`. Downloads expire after seven days. If the build is missing or expired, ask for a fresh link to the approved build.
3. Unzip the download and open `Duma.dmg`. Drag Duma to **Applications**, eject the disk image, then open Duma from **Applications**.

If macOS can’t verify the developer or check Duma for malware, confirm the GitHub run and commit match your invitation. Only if you trust the source and the download is unchanged, go to **System Settings → Privacy & Security**. Under **Security**, find Duma, choose [**Open Anyway**](https://support.apple.com/en-us/102445) and confirm.

If macOS reports damage or detects malware, stop. Report that alert, any uncertainty about the build or any remaining error to the person who sent it.

## First run

Open Duma from Spotlight, the Dock or Applications on Mac, or from the system tray on Windows. Setup skips completed steps. Using the Dictate shortcut while signed out opens sign-in. **Settings** at the bottom left is always available. Closing the window keeps shortcuts active.

1. Choose **Sign in with Google** and finish in your browser. If the browser stalls, choose **Try again** in Duma.
2. Allow microphone access if prompted. If access is denied, choose **Open privacy settings**. On Mac, enable Duma. On Windows, allow desktop apps to use your microphone.
3. On Mac, choose **Open Accessibility settings** and enable Duma. Shortcuts reconnect automatically. When you’re ready, **History** shows your Dictate shortcut. Click in a text field, hold the shortcut while speaking and release to paste.

### Try your first edit

1. Open a blank TextEdit document. Hold the dictation shortcut shown in Duma, say “The meeting starts at two” and release. Check that the words appear once at the cursor.
2. On a new line, type `See you tomorow.` If TextEdit fixes the typo first, paste the misspelled sentence from this guide.
3. Select just that sentence and press your Spell Check shortcut (**⌘⌥U** by default). If Duma asks about formatting, choose **Replace as plain text** for this example.
4. Check that the line reads `See you tomorrow.` Open **History** in Duma and find both results.

### If you get stuck

If macOS lists an older Duma as enabled under **Privacy & Security → Accessibility** but shortcuts stay disconnected, remove the old entry and add `/Applications/Duma.app` again. The private builds share a self-signed identity.

- **Nothing appeared.** Check the destination first. If History shows **Not pasted**, copy that result and paste it where you want it.
- **Usage limit.** Keep your original text and try again later.
- **Still stuck.** Share the Duma version from **Settings**, the build link and the error message with the person who provided the build. Leave private text, recordings and account details out.

### Shortcuts

1. On a fresh Mac install, hold **Fn** to dictate and release to paste. For spell check, select text and press **⌘⌥U**. Press **⌃⌘V** to paste the last result with its saved choice. Press **⌃⌘⇧V** to paste the last raw dictation once, even after a spell check. Existing installs keep their saved shortcuts. Check for conflicts with other dictation apps before using the same keys.
2. With **Fn** assigned, press **Fn + Space**, double-tap **Fn** within half a second, or hold **Right Option** and press **Space** and **period** together for hands-free dictation. Tap **Fn** or repeat the chord to finish. **Esc** cancels the visible formatting prompt first. A single short tap or a rapid third tap cancels without pasting. Hands-free dictation finishes automatically at 20 minutes.
3. To change a shortcut, click it and press the new combination. Escape stops recording a shortcut unless you’re setting Cancel. If Wispr Flow is running, Duma checks its locally saved shortcut map for conflicts with the Mac defaults and displays a warning. Duma never changes Flow’s settings.

In **Settings → Shortcuts**, choose **×** beside a shortcut to free its keys immediately. It stays off until you choose **Set shortcut** or **Reset shortcuts to defaults**. Reset restores all shortcuts for your platform and build and keeps your other preferences. If Dictate or Spell Check is missing, use the banner above History or Settings to jump to its control. If Dictate or Spell Check fails to register, choose **Fix** to see the reason and try another combination. Other shortcut errors appear beside the binding. During a run you can choose **Cancel current action** in Duma even if you cleared Cancel.

Start another dictation as soon as you release. Dictations paste in order. You can also press **⌘⌥U** while holding **Fn** or speaking hands-free. Spell check can paste before you stop speaking. Dictation and both paste shortcuts follow the current cursor, even if you switch apps. For spell check and selection math, keep the original selection highlighted and unchanged. If the editor reports a selection but hides its text, Duma may briefly use Copy to prepare the edit. If Duma cannot read the selection, reselect the text and try again. No new result is ready.

If a replacement is blocked, follow the message Duma shows. For signed-out math, reselect the calculation and run **Solve math selection** again. When signed in, check the destination before using **Paste last** or copy the result from **History** if that shortcut is unbound. Duma keeps no prepared result for a password field.

Both paste shortcuts leave the text on your clipboard. Automatic pastes restore your previous clipboard unless you copied something newer. If Duma can’t back up your clipboard, it leaves it untouched.

On Mac, Duma tries to keep the styles of selected text during spell check and math. When it cannot verify the formatting, choose **Replace as plain text** to discard styles or **Cancel** to leave the selection alone. Duma shows one choice at a time. You have 20 seconds to decide once each prompt appears. Keep the same text selected. Duma checks the destination again before pasting. An editor can still ignore rich text, so check links and list numbering before sending. Paste last always inserts plain text.

A changed reference or uncertain paragraph layout stops the edit. Try selecting a shorter passage. Duma protects recognized links, code and paths with temporary markers during spelling. The backend restores the original literals before saving the result for Paste last.

If cleanup appears to change your meaning, Duma uses the transcript with basic capitalization or discards the spelling changes. It checks for changes such as a missing “not,” a different amount or a new commitment. These checks can miss changes or reject a useful edit. Review important messages before sending.

You can check a different selection or solve math while another check runs. Duma checks for a repeat only when the shortcut, app process, selection range and text match a pending request. If the field also matches, Duma shows an already-requested notice. If it cannot tell whether the fields match, try again after the other check finishes. If the first check already replaced your selection, check the selected text before trying again. Moving to the next selection leaves the first one untouched. Find its prepared result in History and copy it from there.

**Esc** cancels the visible formatting prompt first. Otherwise it cancels one action at a time, starting with live speech, then the newest pending dictation or paste, then the newest selection action. If Duma says too many actions are pending, wait for one to finish and try again. That last shortcut did not start a recording or request.

The two most recent dictations and spell checks have their own feedback buttons. Each new result stays visible for four seconds. Point at a result to keep it open without switching apps. After you move away, you have two seconds to return. Click a result label to compare the original with the text prepared for delivery. Choose **Back** to rate either result. **Paste sent** means Duma could not confirm insertion. Older results remain in History.

During dictation, Duma follows Mac output changes and mutes supported devices. It restores sound when recording stops, before waiting for the transcript. An already-muted device stays muted.

While Duma owns **Fn**, it temporarily changes the Mac’s Globe tap from **Show Emoji & Symbols** to **Do Nothing** across all apps. **⌃⌘Space** still opens emoji. Duma restores the original preference on quit or rebind, unless you changed it yourself. After a forced quit, restoration runs at the next launch.

### Settings

Change microphones in **Settings**. On Mac, keep **Automatic (built-in first)** or choose a preferred microphone. If it disconnects, Duma tries the built-in mic and other available inputs on your next recording. **Check sound** listens for up to two seconds on this computer and discards the test. Under **Preferences** on Mac, enable **Show Duma in the menu bar** to add an icon.

Check the signed-in account or **Sign out** on this computer under **Account**. If you start offline, your email appears after the next successful refresh.

Settings save automatically. If Duma cannot read your settings, writing pauses. Check your recording and app exclusions, then save a change in Settings to resume. Installed builds start at login by default. Turn off **Start Duma when I log in** to opt out. Development builds and `--startup-smoke` never register a login item.

**Development builds.** The purple window, icon and recording pill identify Duma (dev). The installed app keeps its usual colors, shortcuts and data. Choose **Quit Duma** from the development tray or menu bar icon before launching another development build or startup test. Closing the window leaves Duma running.

## Personal dictionary

Open **Dictionary** after signing in. Save the spelling and capitalization you want, or choose **Import** and paste one term per line. Search entries to edit or remove them. Changes apply to your next action, including spell check on text you typed yourself. Your dictionary starts empty and syncs with this account. Open Dictionary or switch back to it to check for changes from another device. Incoming entries appear after you finish editing. If two computers create conflicting shortcuts while offline, Duma keeps both spellings as hints and pauses conflicting replacements. Edit or remove the conflict to restore the remaining rule. If Duma cannot read it at sign-in, you can still write without dictionary hints or shortcuts.

- **Spelling hints** help the speech and writing models recognize names and jargon. Duma sends a short list of relevant hints with each request. The backend saves the writing request with those hints. If AI cleanup fails, Duma keeps an exact saved spelling like `iPhone` at the start of a sentence. Recognition can vary.
- **Shortcuts** always replace matching words or phrases locally. Enter `aky flow` as the shortcut and `Akiflow` as the expansion. Shortcuts also work in parentheses, bold text and bullet lists. Matching ignores case and skips links, paths, references, code spans and equation tokens. For overlapping shortcuts, the longest match wins. If cleanup times out or changes your meaning, Duma applies your shortcuts to the original words. Duma keeps expansion rules out of model hints.
- **Record correction** twice with the same pair to teach Duma a spelling hint. For example, enter `Superbase` and `Supabase`. Editing a learned entry keeps the original spelling visible. Choose **Dismiss** to prevent the same suggestion from returning. Duma does not watch your typing.

Open **Details** in History to undo the dictionary step without another model request. Editing your dictionary later leaves earlier versions unchanged. Standalone selection math skips the dictionary.

## History and recovery

**History** opens with up to 100 recent dictations, spell checks and Math Mode results on this computer. Choose **Load older** for earlier entries. Successful entries show the result first. On a changed entry, switch **Final text** to **Inline diff**, **Side by side** or **Original** to compare it with the transcript or selection. Deletions are struck through and additions are underlined.

Use **Show more** to expand a long entry. If a recording is available, click the play button beside its duration. Choose **Details** for available versions, retries and timings.

Click a result to copy it. In **Side by side**, click either version to copy that version. The copy button copies the displayed version, including any preview. In Side by side it copies the result on the right. Failed entries can show captured input without copy controls.

With **Keep the audio of every dictation** enabled, Duma saves original recordings indefinitely on this computer, including failed and cancelled attempts when the microphone captured audio. An attempt that captured no samples has no recording. Turning it off stops future saves. At key-down, Duma checks the focused app and field. It skips saving if the app is excluded, the field is a known password field or macOS Secure Keyboard Entry is active. Switching apps or fields while speaking does not change that decision. Stop dictation before switching to a private app or field. If the check is still pending when recording stops, Duma keeps the audio in memory for up to five more seconds. If the check never returns, Duma discards the audio and reports a save failure. Recordings never sync. Live transcription and **Retry from audio** send audio to the transcription service. At 24 kHz mono, an hour takes about 173 MB. Watch free disk space.

After a crash, open **History** and filter by **Interrupted** to find partial recordings. **Cancelled** shows attempts you stopped. Play a recording, copy available text or explicitly retry. Recovery does not send audio or paste. Playback and audio retry require the original computer.

**Not checked** shows a failed spell check with its saved selection. **Dictation failed** keeps unsuccessful dictations visible. Failed and interrupted attempts show available retries immediately. On other results choose **Details**.

- **Retry polish** uses a complete transcript, including after failed polish. Older interrupted attempts and cancelled attempts synced from another computer may contain only part of what you said. You can still copy that text or retry the recording on the original computer.
- **Retry spell check** checks the saved selection again. Duma leaves the current field alone.
- **Retry from audio** transcribes and polishes the original recording on this device. Only this option sends the recording. If transcription succeeds but polish fails, choose **Retry polish** on the failed entry to reuse the new transcript without sending the recording again.

Each retry uses paid AI, your current dictionary and the matching Math Mode setting. It saves a separate History entry without pasting or changing your preference. After a failed or cancelled original, copy the new text instead. If the original was excluded from History sync, its retries stay out of sync too. Duma never retries automatically when you reconnect. If only insertion failed, copy the prepared result for free.

Duma requests AI polish for every valid, uncancelled live dictation, even “Yes.” If the request fails, takes more than three seconds or returns an edit that may change the meaning, Duma uses local cleanup. History shows the reason. A late answer never triggers a second paste.

Open **Details** on a result to preview changes under **Include changes**. Turn AI polish, local cleanup, spelling, Dictionary, cursor spacing or Math on or off when available. Removing Math restores the equation. If an answer needs a change you removed, Duma shows which other step is affected before saving. Earlier records may only have their original and prepared text. For an older spell check that saved only the correction, you can compare and copy the recovered original. Choose **Final text** to rate the correction.

**Use this version** saves the choice locally for History and Paste last and queues it for the other computers on your account. Copying or closing the preview leaves the choice alone. A retry stays separate until you choose it for its source. The original delivery, feedback and document stay unchanged. This takes no model call. Paste last raw dictation always uses the original transcript and skips spelling corrections.

**Inline diff** shows large rewrites on separate lines. Click either thumb in a result pill or History to save your rating immediately. The pill rates the final result. History rates the version you’re viewing, including an unsaved preview. You can copy an original recovered from an older spell check. If only the correction has a saved version, rate the correction. Finish the note or choose **Keep local** before changing versions. Changing the preferred version leaves feedback on the version you rated. Choose **View rated version** or **View draft version** to see the text you reviewed. If you still have a draft on a different version, finish it in History before rating this one. Each run keeps its latest rating. If a new rating would remove a submitted note or attachments, Duma asks first. Choose **Keep saved** to leave the existing feedback in place.

After **Needs work**, type a correction or explanation, or hold your displayed dictation shortcut while the note is focused. The shortcut hint disappears while you’re recording. In the Mac result pill, keep the same note focused until the text arrives. If you open, leave or switch pill notes while a dictation is pending, look for **Not pasted** in History. Duma never starts recording automatically. Leave the note blank to keep just your vote. Paste a screenshot or attach files if needed. **Done** submits your note and its attachments. Duma backs up a draft locally every 15 seconds and on leaving the editor. The encoded feedback payload (note, rating, attachment metadata and chosen version) has a 1 MiB limit, separate from file contents. If it exceeds that limit, reduce the payload or keep it on this device. Choose **Keep local** to leave without submitting. Resume from History. If submission fails, **Discard** removes your draft and keeps your previous rating. If the first backup failed, **Discard** closes only the unsaved edit. Older notes stay local until you choose **Done**. While a note is open in the result pill, recording and paste status appear beside the rating buttons. Your note stays attached to the result you rated. You can edit feedback in History. Duma does not track what you type after it pastes.

### Sync across computers

Open History to check for new results. Duma queues completed writing, failures, retries, version choices, ratings and both Math mode preferences under the account that created them. Sync runs in the background. Until sync finishes, another device may show an older result. Duma skips individual records it cannot read so other changes still arrive. A prepared result that failed to paste can be recovered on its original computer outside password fields. Repeated sync failures show a warning on all pages. Duma retries on its own, including after restarting. Offline, local results remain available.

Submitted ratings, notes and supported attachments sync across your devices. Duma checks PNG screenshots and UTF-8 text or Markdown files, up to 8 MiB combined per submission. Duma removes embedded text, EXIF and capture metadata from the synced PNG copy. The local file stays intact. Unsupported files and files beyond this limit stay on the computer where you attached them. Drafts, recordings, microphone choices and shortcut overrides stay local. Sync never calls a model or pastes a result.

Signing out stops pending actions and hides your History, recordings, saved feedback and attachments in Duma. Sign back in with the same account on this computer to recover them. Your microphone, shortcuts, recording preference and excluded apps stay with the device. Duma removes the local credential first. It also requests server logout when it has an access token. Closing Duma or losing the connection may leave that server session active. Anyone with access to your computer account can still read local files directly.

Duma keeps older records without a verified owner separate. They stay on disk and do not appear in your account. Math solved while signed out also stays separate.

For older spell checks missing their original selection, Duma looks up matching inputs in your signed-in account. **Pasted** means Duma observed the exact replacement. **Paste sent** means Duma sent the shortcut but couldn’t verify the text. Check the field before trying again.

If automatic insertion fails outside a password field, look for **Not pasted** in History. Duma blocks insertion into known password fields and omits the prepared text from that History entry. For a **Not pasted** result, click the text to copy it, or focus the right field and press **⌃⌘V** to retry the latest result. Duma never retries a paste on its own.

**Details** in History shows when Duma sent Paste and, where the app exposes the exact change, when Duma first observed it. For dictation, use **Release → observed** to exclude speaking time. For spell check, use **Press → observed**.

## Math mode

On Mac, select text and press **⌘⌥M** by default to solve unfinished equations locally, even when signed out. **Solve math selection** leaves spelling and surrounding text alone. It spaces multiplication signs in equations it solves. For example, `teh total is 3*4=` becomes `teh total is 3 * 4=12`. If nothing can be solved, Duma skips the paste. Upgrades keep custom bindings. Rebind it in **Settings → Shortcuts** if you use that shortcut in Wispr Flow or for Minimize All Windows.

Under **Settings → Preferences**, enable **Math mode for voice typing** or **Math mode for spell check** independently. Both start off. The usual AI cleanup runs first. Voice typing asks for spoken equations as symbols. Duma calculates locally as the last step, leaving raw transcripts intact. History keeps the solved result locally and highlights Math Mode answers in purple when comparing versions. After the originating computer syncs, **Paste last** recovers the exact calculated result or your saved choice on another device.

Only Duma’s local solver supplies answers. If you already wrote or said an answer, Duma keeps it even when it is wrong, such as `2+2=5`. If spell check changes a written equation, Duma discards the spelling changes. With math enabled it can still solve unfinished equations in your original selection. Ambiguous spoken corrections may stay as words. A number or expression alone on the next line could be your answer. Duma leaves it alone. A blank line, a numbered list item, new prose or an equation with its own equals sign starts a separate item. If the first line ends in `2+2=` and the next begins `5 and 3+4=`, Duma keeps `5` and only adds `7` after the second equals sign.

Use digits, parentheses, `+`, `-`, `*`, `/` and postfix `%` (divide by 100). End arithmetic with `=` in prose, voice typing and spell check. Only **Solve math selection** can infer it when the whole selection is a calculation, for example `52,000 + 46,000` becomes `52,000 + 46,000 = 98,000`. Separate equations with prose, a semicolon or a new line. A single linear unknown can be a letter or a short uppercase name, as in `3250=1400+(CS+1140) -> CS=710`. Use explicit multiplication. Duma mirrors thousands separators, includes simplified fractions for non-integer division, rounds to five decimal places and marks repeating decimals with `...`.

## Develop

Install the [pinned Rust toolchain](../rust-toolchain.toml), Node 26, pnpm, Python 3.11+ and [Deno 2](https://docs.deno.com/runtime/getting_started/installation/). Use Git Bash on Windows.

```sh
scripts/check                               # frontend, Rust, backend and offline tools
(cd app && pnpm install && pnpm tauri dev)   # run the dev app
```

Follow [the contribution guide](../AGENTS.md) for branches and reviews. Run `scripts/check smoke` for an isolated startup check or `scripts/check all` to include startup in a full run. CI checks Mac and the backend before packaging a private Mac build. Windows results are advisory during Mac development and required for combined releases.

Before merging [writing changes](vision.md#writing-checks), require component tests and the [writing replay](../crates/duma-core/src/engine/tests/replay.rs) included in `cargo test --workspace`. With dependencies cached, run `cargo test --locked --offline -p duma-core --lib engine::tests::replay` twice. Each case uses disposable storage, synthetic input, controlled replies and a simulated editor. The negative control corrupts only the destination. Remove its `#[should_panic]` line locally to see the expected and observed text fail the check, then restore it.

Replay checks plain-text layout and clipboard policy. For native changes, verify shortcuts, microphone permissions, focus, selection changes, rich formatting and clipboard restoration in real editors on affected platforms (macOS Accessibility and Pasteboard, Windows UI Automation and Clipboard). For quality changes, run [reviewed writing cases](https://github.com/ElliotDrel/duma/issues/11). Before release, rehearse [clean install and upgrade](https://github.com/ElliotDrel/duma/issues/40) in isolation. Keep personal data, paid evaluations and production installs out of routine CI.

For desktop tests, agree on a hands-off window first. Open test pages in a dedicated tab group or isolated browser and keep their IDs. Before returning control, close only the tabs, windows and processes you opened, eject test images, remove disposable fixtures and verify nothing was left open.

Dev uses `Duma.Dev` and separate shortcuts. Dev and production use separate OS credential entries for their rotating refresh tokens. Access tokens and realtime secrets stay in memory. The public Supabase project URL and publishable key are in [config.rs](../crates/duma-core/src/config.rs).

The workspace tests run offline. The ignored `hosted_backend` test needs `DUMA_TEST_SUPABASE_URL`, `DUMA_TEST_SUPABASE_KEY` and `DUMA_TEST_REFRESH_TOKEN`. Use a disposable test session. It rotates that token, requests a realtime secret, submits a sample dictation and waits up to 10 seconds for that exact run to store the returned text. Only the database read repeats.

## Release

Installed builds check [GitHub Releases](https://github.com/ElliotDrel/duma/releases) in the background at launch and every four hours. Duma downloads newer stable releases, verifies the package and signed version, then waits for ten quiet seconds after writing or leaving Settings. Close the Duma window to let it update. Minimizing it or switching to another app keeps the window open. Duma also waits for the floating pill to disappear, sign-in, microphone tests and History writes to finish, and feedback to be saved or discarded. Once installation starts, Duma ignores new shortcuts and requests to reopen its windows until it restarts or installation fails. A failed check or download leaves the running app usable until the next check. In **Settings**, choose **Release notes** to see what changed in the installed version. Dev builds never auto-update.

**Production remains on hold.** Complete the [release setup and disposable rehearsal](releasing.md) with separate authorization before rollout. Public launch is a separate decision.

Use `scripts/release patch` to prepare a version PR. Merging, editing the version or pushing a tag cannot trigger [Release](../.github/workflows/release.yml). Dispatch a fresh run for the full reviewed SHA at the tip of `main`. Mac and Windows must both pass CI and produce signed updater packages. The Windows installer itself lacks Windows code signing.

Elliot’s production approval covers the tag, draft, backend deployment and publication together for that exact commit. Signing approval cannot authorize production. A changed commit needs fresh approval. Follow the [recovery steps](releasing.md#rehearsal-and-recovery) after a failure. Never move a tag or reuse a draft.

## License

[MIT](../LICENSE)
