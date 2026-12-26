# Releasing Duma

**Production remains on hold.** [#53](https://github.com/ElliotDrel/duma/issues/53) authorizes offline work only. No environment setup, credential access, hosted rehearsal, paid calls, production checks, tag, deploy, publication or public launch is authorized. The current live release and backend state are unverified. Supabase login was deferred.

## Prepare a version

Run `scripts/release patch` (or `minor`, `major`, `X.Y.Z`) from a clean checkout. It branches from `origin/main`, updates the workspace version in `Cargo.toml`, `Cargo.lock` and `app/package.json`, and previews GitHub-generated notes before pushing a PR. Write PR titles for users. Merging, pushing tags and ordinary version edits cannot start [Release](../.github/workflows/release.yml). Private Mac packaging stays in [CI](../.github/workflows/ci.yml).

## External setup required before use

After separate authorization, protect reviewed `main`, workflow changes and release tags against unauthorized writes. Disable administrator bypass. Restrict both environments to the branch `main` only, with `ElliotDrel` the sole required reviewer. Allow self-review if Elliot dispatches, or have another authorized maintainer dispatch. If the plan lacks protection, keep releases disabled.

| Environment | Environment-only secrets |
| --- | --- |
| `signing` | `TAURI_SIGNING_PRIVATE_KEY` (unencrypted updater key), `RELEASE_MAC_P12`, `RELEASE_MAC_P12_PASSWORD` for the same pinned Duma Mac Signing identity used by private CI |
| `production` | `SUPABASE_ACCESS_TOKEN`, `SUPABASE_DB_PASSWORD` for the approved project |

Remove repository and organization fallbacks for these names. Keep a secure backup of the updater key. Private CI uses separate Mac secret names. Never expose release credentials to PRs. The preflight checks for fallbacks outside either environment, [reviewer rules](https://docs.github.com/en/rest/deployments/environments#get-an-environment) and custom branch policies. Verify exact branch patterns, bypass settings and credential scope administratively. Protect settings from changes during runs. The jobs check [run approvals](https://docs.github.com/en/rest/actions/workflow-runs#get-the-review-history-for-a-workflow-run) by environment ID and reviewer. An automatically created environment, missing approval or unreadable metadata blocks the release.

## Release after authorization

1. Review the exact full SHA at the tip of `main`. Dispatch **Release** on `main` with that SHA. Only a fresh run qualifies. GitHub [queues up to 100 waiting runs](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-syntax#example-queueing-multiple-pending-runs) and cancels overflow. Check the run before proceeding. A queued SHA that has fallen behind main fails preflight. Windows is advisory for [private Mac builds](guide.md#develop). Release calls reusable CI with its default `release: true`, which requires Windows alongside Mac and the backend and skips private packaging.
2. Review the signing request. Both read-only builders use that SHA. The universal Mac app must pass certificate, entitlement and architecture checks. Both updater packages are signed. Windows has no Authenticode signature and SmartScreen may warn. The self-signed Mac app may need Open Anyway.
3. Review the run, both seven-day artifacts and the commit link. Elliot's **production** approval covers tagging, draft creation, backend deployment and publication together. Signing approval alone grants none of these. Public launch remains a separate decision.
4. The production job verifies both manifests, Minisign signatures and signed versions, then creates a fresh tag and draft. It checks uploaded bytes, draft tag name and the live tag SHA before deploying migrations followed by `token` and `polish`, and checks again before publishing `latest.json`, `Duma-mac.dmg` and `Duma-windows-setup.exe` with the updater assets. Keep main and release refs stable throughout. GitHub and Supabase cannot commit atomically.

## Rehearsal and recovery

Run `python3 -B .github/test_release.py` from the root with Python 3.11+. The fake commands never contact production. There is no production dry run. Before rollout, separately authorize an isolated repository and disposable backend with test keys, synthetic users and stubbed provider calls. Adapt the hard-coded repository, project and updater endpoint there. Rehearse rejected approvals, a changed SHA, interrupted deployment and recovery. Verify two accounts cannot read each other's runs or traces, and confirm trace capture excludes credentials and audio. Test clean install, update during capture, failure recovery and Mac permission continuity under [#40](https://github.com/ElliotDrel/duma/issues/40).

Keep [backend changes](../supabase/README.md) additive and compatible with installed clients. Deploy functions after schema changes. Defer removals until older clients no longer need them. Auth configuration and secrets stay manual.

- Before any tag exists, restart with a fresh dispatch and approvals after checking state.
- After a tag or draft exists, leave it intact. Inspect remote assets, migration history and deployed functions with authorization. Never retarget, overwrite or reuse a draft. Repair partial changes with a forward migration or compatible function fix, bump the patch version and seek fresh approval. Never reset production data.
- After publication, ship a higher version. A production rollback requires its own approval. Verify the live feed and previous client compatibility before declaring recovery.

### Mac update rehearsal

Use an authorized isolated Mac profile and two approved builds from the same signing identity. Require consent in the app before using new permissions, expanding collection or applying an irreversible migration. If a change cannot wait for consent, keep it off the automatic update feed. Publishing a version never grants consent for a writer.

1. Put the two approved bundles in `before/Duma.app` and `after/Duma.app` in a disposable directory. From that directory run the [Mac bundle checks](../.github/verify-mac.sh) below. Compare the identifiers and designated requirements in the output. Stop on any mismatch, entitlement change or verification failure. A matching leaf certificate alone did not prevent a [previous Keychain prompt](https://github.com/ElliotDrel/duma/issues/40).

   ```bash
   (
     set -eu
     checks=$(mktemp -d "$PWD/checks.XXXXXXXX")
     for build in before after; do
       app="$PWD/$build/Duma.app"
       codesign --verify --strict "$app"
       codesign -d -r- --verbose=2 "$app" 2>&1
       codesign -d --extract-certificates="$checks/$build" "$app"
       codesign -d --entitlements - --xml "$app" > "$checks/$build.plist"
       test "$(/usr/libexec/PlistBuddy -c 'Print :com.apple.security.device.audio-input' "$checks/$build.plist")" = true
     done
     cmp "$checks/before0" "$checks/after0"
     diff -u "$checks/before.plist" "$checks/after.plist"
   )
   ```

2. Start with an empty profile. Verify sign-in, microphone and Accessibility access, then dictate and check a selection. Record the version and the `credential_read.elapsed_ms` device event separately from `engine_started`. The timing covers startup credential retrieval, including the local sign-out check. Never copy credentials into evidence.
3. Exercise offline, missing-manifest, bad-signature and interrupted-download cases against a disposable feed. Inspect `update_failed.stage` and `error` under `device-logs/`. Keep writing. Interrupt the installer in the disposable profile, verify the installed path and launch the surviving signed bundle. If automatic restoration failed, preserve `previous_app` and seek approval before restoring it. Never reset the profile.
4. With a valid update waiting, verify no restart during capture, pending insertion, sign-in, a Settings edit or unsaved feedback in either window. Verify a minimized window still defers installation. Save or discard feedback, finish the work and close the main window. Let the floating pill hide. After ten idle seconds, confirm installation starts with both windows still created but hidden. A reopen request during installation must leave them hidden. After restart verify the new version, login, permissions, shortcuts, recordings, preferences, feedback and History. Repeat dictation and spell check. Open **Release notes** from Settings and confirm the GitHub tag matches the displayed `v<version>`.
