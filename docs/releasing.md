# Releasing Duma

Merging is not releasing. A merge to `main` gets tested and produces a signed Mac test build in [CI](../.github/workflows/ci.yml), but users and the live backend keep running the last release. A release happens only when a version bump lands on `main`.

## Cut a release

```sh
scripts/release patch     # or minor, major, or an exact X.Y.Z
```

The script branches from `origin/main`, bumps the version in `Cargo.toml`, `Cargo.lock` and `app/package.json`, and opens a **Release vX.Y.Z** PR with a changelog preview. **Merging that PR is the approval.** [release.yml](../.github/workflows/release.yml) then:

1. Runs the full CI suite on the merged commit.
2. Creates a draft release with GitHub-generated notes from the PR titles since the last release.
3. Builds and signs the universal Mac app and the Windows installer, and uploads them to the draft. The Mac app is checked for the Duma signing certificate and microphone entitlement.
4. Deploys the backend if `supabase/migrations` or `supabase/functions` changed since the last release: migrations first, then the `token` and `polish` functions.
5. Builds `latest.json` from the uploaded packages after verifying every signature and version, adds stable-named installers (`Duma-mac.dmg`, `Duma-windows-setup.exe`) and publishes.

Installed copies check the feed at launch and every four hours and update once Duma has been idle for ten seconds. See the README's [Release](../README.md#release) section.

PR titles become the changelog, so write them for users: "Paste into Google Docs without losing formatting", not "fix insert.rs".

## Dry run

Actions → Release → Run workflow, with **dry run** checked (default), on `main`. It runs the tests, builds both installers (kept as run artifacts for seven days), and runs `supabase db push --dry-run` when the backend changed. It creates and publishes nothing.

## Secrets

| Secret | Used for |
| --- | --- |
| `TAURI_SIGNING_PRIVATE_KEY` | Signing update packages. The app embeds the public key. Back it up privately: losing it means installed copies can never update again. |
| `DUMA_MAC_P12`, `DUMA_MAC_P12_PASSWORD` | The self-signed "Duma Mac Signing" identity. Keeping it constant preserves Keychain, microphone and Accessibility grants across versions. |
| `SUPABASE_ACCESS_TOKEN`, `SUPABASE_DB_PASSWORD` | Backend deploys. Needed only for releases that change `supabase/`. |

Only `main` and release runs see these. PR runs never do.

## Backend rules

- Migrations are forward-only and must keep working with the previous app version, since installed copies update over hours, not instantly. Add columns and tables; drop or rename only after a release that stops using them.
- Functions deploy after migrations. A function may rely on a migration from the same release, never the reverse.
- `supabase config push` (auth settings) and `supabase secrets set` stay manual, since they can overwrite live settings. See [supabase/README.md](../supabase/README.md).

## When something goes wrong

- **A build or upload failed:** rerun the failed jobs. The draft is reused and nothing was published.
- **The backend deploy failed, or a fix is needed before publishing:** nothing was published. Merge the fix in a normal PR (a new migration, never an edited one), then run Release on `main` with **dry run** unchecked. The same version builds again from the new commit and the draft moves to it.
- **A published release is bad:** never move or delete its tag. Fix on `main` and release a higher version. Installed copies pick it up within four hours. To restore the previous functions sooner, check out the previous tag and run `supabase functions deploy token polish --use-api`.

## Not yet in place

- **Apple Developer ID and notarization.** Without them a downloaded Mac app is blocked on first open until the user allows it in System Settings → Privacy & Security.
- **Windows code signing.** SmartScreen warns on first run.
- **A separate development backend.** Dev builds talk to the production backend, so a backend change can only be tried end to end after it's deployed.
