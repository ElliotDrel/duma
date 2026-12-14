-- One row per invocation, even if the same run is submitted again.
create table public.openai_calls (
  id uuid primary key,
  user_id uuid not null references auth.users on delete cascade,
  run_id uuid references public.runs on delete cascade,
  endpoint text not null check (endpoint in ('responses', 'realtime/client_secrets')),
  request jsonb not null,
  attempts jsonb not null,
  created_at timestamptz not null default now()
);
create index openai_calls_run_idx on public.openai_calls (run_id);
alter table public.openai_calls enable row level security;
revoke all on public.openai_calls from public, anon, authenticated;
grant select on public.openai_calls to authenticated;
grant select, insert, update on public.openai_calls to service_role;
create policy "Read own calls" on public.openai_calls for select to authenticated
  using ((select auth.uid()) = user_id);

-- Write the summary and its trace atomically. Only the authenticated edge functions
-- supply owner_id. Replaying a database write cannot create another AI call.
create function public.save_openai_call(
  owner_id uuid, call_id uuid, api_path text, request_body jsonb, attempts jsonb,
  run jsonb default null
) returns boolean language plpgsql set search_path = '' as $$
begin
  if run is not null and not public.save_run(
    (run->>'run_id')::uuid, owner_id, run->>'run_mode', run->>'source_text',
    run->>'app_name', run->'stages', run->>'result', run->>'model_name', run->>'error_code'
  ) then
    return false;
  end if;
  insert into public.openai_calls (id, user_id, run_id, endpoint, request, attempts)
    values (call_id, owner_id, (run->>'run_id')::uuid, api_path, request_body, attempts)
    on conflict (id) do update set attempts = excluded.attempts
      where openai_calls.user_id = excluded.user_id;
  return found;
end;
$$;
revoke execute on function public.save_openai_call from public, anon, authenticated;
grant execute on function public.save_openai_call to service_role;
