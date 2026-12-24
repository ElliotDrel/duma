# Duma backend

Google sign-in is configured for PKCE with `http://127.0.0.1:53682/callback`.
A signed-in user can read their own `runs`, which is what paste last needs.

## Text storage

Production uses the [`openai_calls` migration](migrations/20261214020044_openai_calls.sql)
with `polish` version 4 and `token` version 3. The optional `context.math_mode` flag
asks polish to preserve unfinished equations for calculation on the desktop.
Traces start at deployment. Earlier runs
retain their summaries. Signed-in users can read only their own traces.
Pushing desktop changes to `main` does not deploy these functions.

`polish` saves the input and exact Responses request before calling OpenAI
with `store: true`. The final write records the run summary and every attempt
in `openai_calls`, including timing, status, request and response IDs and the complete successful
response with usage. Errors keep structured codes instead of messages that can
echo credentials. The function retries a failed final database write once with
the same call ID. A persistent outage can leave the initial request without
a result. The desktop still gets its text.

`token` records the transcription configuration, timings and safe session fields
after requesting a short-lived secret. It never stores the secret, authorization
headers or audio. Prefetched sessions can span runs. Deploy migrations before
updating either function. Existing clients can ignore the optional `server_timings`
field in successful `polish` responses. The final run write includes auth, parsing,
initial database and provider timings in `runs.timings.server_timings`. The
duration of that write and the total handler time return to the desktop in the
same response. There is no additional analytics request.

Both functions [verify the user JWT with Supabase Auth](https://supabase.com/docs/guides/auth/jwts)
using the default publishable key. This happens in the handler so a failed
check returns Duma's JSON error. Only database writes use the
[default secret key](https://supabase.com/docs/guides/functions/secrets).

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
