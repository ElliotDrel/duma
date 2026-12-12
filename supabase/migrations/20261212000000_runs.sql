create table public.runs (
  id uuid primary key,
  user_id uuid not null references auth.users on delete cascade,
  mode text not null check (mode in ('dictate', 'spellcheck')),
  input text not null,
  output text,
  app text,
  model text,
  timings jsonb,
  error text,
  created_at timestamptz not null default now()
);

create index runs_user_created_at_idx on public.runs (user_id, created_at desc);

alter table public.runs enable row level security;
revoke all on public.runs from public, anon, authenticated;
grant select on public.runs to authenticated;
grant select, insert, update on public.runs to service_role;
create policy "Read own runs" on public.runs for select to authenticated
  using ((select auth.uid()) = user_id);

-- Check ownership inside the upsert, including when two users race for the same id.
create function public.save_run(
  run_id uuid, owner_id uuid, run_mode text, source_text text, app_name text, stages jsonb,
  result text default null, model_name text default null, error_code text default null
) returns boolean language sql set search_path = '' as $$
  with saved as (
    insert into public.runs (id, user_id, mode, input, app, timings, output, model, error)
      values (run_id, owner_id, run_mode, source_text, app_name, stages, result, model_name, error_code)
    on conflict (id) do update set
      mode = excluded.mode, input = excluded.input, app = excluded.app,
      timings = excluded.timings, output = excluded.output, model = excluded.model, error = excluded.error
    where runs.user_id = excluded.user_id
    returning id
  )
  select exists (select from saved);
$$;

revoke execute on function public.save_run from public, anon, authenticated;
grant execute on function public.save_run to service_role;
