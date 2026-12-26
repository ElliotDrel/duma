-- A timed-out initial request can reach Postgres after a retry has finished.
-- Claim new IDs without replacing an existing summary or its recorded attempts.
create or replace function public.save_openai_call(
  owner_id uuid, call_id uuid, api_path text, request_body jsonb, attempts jsonb,
  run jsonb default null
) returns boolean language plpgsql set search_path = '' as $$
declare
  target_id uuid := (run->>'run_id')::uuid;
begin
  if run is not null and attempts = '[]'::jsonb then
    insert into public.runs (id, user_id, mode, input, app, timings)
      values (target_id, owner_id, run->>'run_mode', run->>'source_text',
              run->>'app_name', run->'stages')
      on conflict (id) do nothing;
    if not found and not exists (
      select from public.runs where id = target_id and user_id = owner_id
    ) then
      return false;
    end if;
  elsif run is not null and not public.save_run(
    target_id, owner_id, run->>'run_mode', run->>'source_text',
    run->>'app_name', run->'stages', run->>'result', run->>'model_name', run->>'error_code'
  ) then
    return false;
  end if;

  insert into public.openai_calls (id, user_id, run_id, endpoint, request, attempts)
    values (call_id, owner_id, target_id, api_path, request_body, attempts)
    on conflict (id) do update set attempts = excluded.attempts
      where openai_calls.user_id = excluded.user_id and excluded.attempts <> '[]'::jsonb;
  return found;
end;
$$;
