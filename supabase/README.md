# Duma backend

Google sign-in is configured for PKCE with `http://127.0.0.1:53682/callback`.
A signed-in user can read their own `runs`, which is what paste last needs.

## Text storage

Production uses the [`openai_calls` migration](migrations/20261214020044_openai_calls.sql)
with `polish` version 4 and `token` version 3. The optional `context.math_mode` flag
asks polish to preserve unfinished equations for calculation on the desktop.
The optional `context.vocabulary` list carries up to 32 single-line spelling
hints of at most 128 characters each. The Responses input and its stored trace
include these terms. Shortcut rules and pending correction evidence stay local.
The token endpoint carries no dictionary. The desktop configures keywords
when it opens each transcription session.

Spell check and dictation can include optional `literal_ranges`, ordered half-open UTF-16 offsets into the original plain selection or transcript. For valid ranges the function sends temporary markers to the model and restores each literal before writing the run result or answering the client. Invalid or reordered markers fail the request. The raw provider trace can contain markers. The run input and output remain readable by installed versions. Older servers ignore the extra field, so the desktop also checks the returned literals. No attributed editor data is part of this request.

Traces start at deployment. Earlier runs
retain their summaries. Signed-in users can read only their own traces.
Pushing desktop changes to `main` does not deploy these functions.

`polish` saves the input and exact Responses request before calling OpenAI
with `store: true`. Only a confirmed save permits the provider call. A refusal,
timeout or database outage stops the request. The [claim migration](migrations/20261226000000_claim_openai_call.sql)
keeps a late initial write from replacing a completed run or its attempts.
A polish request makes at most one provider call. A timeout, network failure
or error response cannot prove that the request was never processed. Only
an explicit retry can initiate another call.
The final write records the run summary and every attempt
in `openai_calls`, including timing, status, request and response IDs and the complete successful
response with usage. Errors keep structured codes instead of messages that can
echo credentials. Both functions use `EdgeRuntime.waitUntil` for the final write
so the response can return first. The function retries a failed final database write once with
the same call ID. A persistent outage can leave the initial request without
a result. The desktop still gets its text.

`token` records the transcription configuration, timings and safe session fields
after requesting a short-lived secret. It never stores the secret, authorization
headers or audio. Prefetched sessions can span runs. Deploy migrations before
updating either function. Existing clients can ignore the optional `server_timings`
field in successful `polish` responses. The final run write includes auth, parsing,
initial database and provider timings in `runs.timings.server_timings`. The
response includes total handler time but omits the deferred `final_db_ms`.
History may briefly show an unfinished run. There is no additional analytics request.

Both functions [verify the user JWT with Supabase Auth](https://supabase.com/docs/guides/auth/jwts)
using the default publishable key for both legacy HS256 and asymmetric sessions.
A failed check returns Duma's JSON error. Only database writes use the
[default secret key](https://supabase.com/docs/guides/functions/secrets).

## Writing sync

The private `writing_state` table has RLS enabled and no direct client grants. Both RPCs derive the owner from the verified JWT. `sync_writing` checks the account and channel, rejects the whole batch if any row falls outside the desktop projection, then commits changes and returns a paginated delta. Only duration syncs from a recording. Audio, local paths, raw field context and draft fields stay off the wire.

Submitted feedback carries the version and an exact map of attachment IDs to Base64 data. The server checks names, the combined 8 MiB limit, UTF-8 text for `.txt` and `.md` files, and PNG headers, dimensions, chunk types and stream boundaries. The desktop removes screenshot text, EXIF and capture metadata from the outgoing copy. It fully decodes each PNG before upload and again before saving it. No public URLs or object-store credentials are required.

`latest_writing` skips empty or whitespace-only results before selecting the newest eligible record. A completed run requires its exact desktop output. Only a matching local timeout at the polish or spell-check stage can use late model output. The original `runs` and `openai_calls` tables and RPCs remain compatible with older clients.

Apply the two writing migrations before enabling the new client in a release. Without them sync will report delays and recovery uses local records. Test migrations only in a disposable database with synthetic auth users using the assertions in [writing_sync.sql](tests/writing_sync.sql). No live database updates are part of this change.

## Offline checks

Run from the repository root with Deno 2. Tests stub every HTTP request.

```sh
deno fmt --check supabase/functions
deno lint supabase/functions
deno test supabase/functions
```

## Deploy

Register `https://lppvkjxiuixbljckwyfg.supabase.co/auth/v1/callback` on the
[Google OAuth client](https://supabase.com/docs/guides/auth/social-sign-in/auth-google).
Set `GOOGLE_CLIENT_ID` and `GOOGLE_CLIENT_SECRET` in the shell. Use a private
file outside the repository containing only `OPENAI_API_KEY` for the secrets
command. With [Supabase CLI v3](https://supabase.com/docs/reference/cli/supabase-db-push), run

```sh
supabase link lppvkjxiuixbljckwyfg
supabase db push --remote
supabase config push
supabase secrets set --env-file "<path-to-private-file>"
supabase functions deploy token polish --use-api
```
