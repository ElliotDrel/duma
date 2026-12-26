# Releasing Duma

Elliot must explicitly approve the exact release commit before tagging, production deployment or publication. A different commit requires fresh approval. Ordinary changes without a version bump can produce a signed Mac test build in [CI](../.github/workflows/ci.yml).

**Hold version changes.** The proposed [workflow](../.github/workflows/release.yml) can publish a changed, unpublished version on `main` without checking approval. Keep this pipeline out of production until [#53](https://github.com/ElliotDrel/duma/issues/53) enforces approval before any release side effect.

## Cut a release

```sh
scripts/release patch     # or minor, major, or an exact X.Y.Z
```

The script branches from `origin/main`, bumps the version in `Cargo.toml`, `Cargo.lock` and `app/package.json`, and opens a **Release vX.Y.Z** PR with a changelog preview. Opening or merging the PR does not grant approval. The proposed workflow runs these steps on a qualifying version change.

1. Runs the full CI suite on the merged commit.
2. Creates a draft release with GitHub-generated notes from the PR titles since the last release.
3. Builds both installers and uploads them to the draft. It signs the Mac app and the updater packages. The Windows installer lacks Windows code signing. The Mac app is checked for the Duma signing certificate and microphone entitlement.
4. Deploys the backend: migrations first, then the `token` and `polish` functions. Unchanged ones are no-ops.
5. Builds `latest.json` from the uploaded packages after verifying every signature and version, adds stable-named installers (`Duma-mac.dmg`, `Duma-windows-setup.exe`) and publishes.

Installed copies check the feed at launch and every four hours and update once Duma has been idle for ten seconds. See the README's [Release](../README.md#release) section.

PR titles become the changelog, so write them for users: "Paste into Google Docs without losing formatting", not "fix insert.rs".

## Dry run

Use a disposable backend for rehearsals. The current manual run connects to production Supabase and requires separate permission. Actions → Release → Run workflow on `main` never publishes. It runs the tests, builds both installers (kept as run artifacts for seven days), and runs `supabase db push --dry-run`. It creates no release.

## Secrets

| Secret | Used for |
| --- | --- |
| `TAURI_SIGNING_PRIVATE_KEY` | Signing update packages. The app embeds the public key. Back it up privately: losing it means installed copies can never update again. |
| `DUMA_MAC_P12`, `DUMA_MAC_P12_PASSWORD` | The self-signed "Duma Mac Signing" identity. Keeping it constant preserves Keychain, microphone and Accessibility grants across versions. |
| `SUPABASE_ACCESS_TOKEN`, `SUPABASE_DB_PASSWORD` | Backend deploys, on every release. |

Only `main` and release runs see these. PR runs never do.

## Backend rules

- Migrations are forward-only and must keep working with the previous app version, since installed copies update over hours, not instantly. Add columns and tables; drop or rename only after a release that stops using them.
- Functions deploy after migrations. A function may rely on a migration from the same release, never the reverse.
- `supabase config push` (auth settings) and `supabase secrets set` stay manual, since they can overwrite live settings. See [supabase/README.md](../supabase/README.md).

## When something goes wrong

Check the affected commit and live state before recovery. Obtain explicit approval for destructive actions and any new production deployment.

- **A build or upload failed:** rerun the failed jobs. The draft is reused and nothing was published.
- **The backend deploy failed, or the build needs a fix:** nothing was published. Delete the draft, merge the fix (a new migration, never an edited one) and run `scripts/release patch`.
- **A published release is bad:** never move or delete its tag. Fix on `main` and release a higher version. Installed copies pick it up within four hours. To restore the previous functions sooner, check out the previous tag and run `supabase functions deploy token polish --use-api`.

## Not yet in place

- **Apple Developer ID and notarization.** Without them a downloaded Mac app is blocked on first open until the user allows it in System Settings → Privacy & Security.
- **Windows code signing.** SmartScreen warns on first run.
- **A separate development backend.** Dev builds talk to the production backend, so a backend change can only be tried end to end after it's deployed.
