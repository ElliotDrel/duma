-- Run against an isolated, migrated test database.
begin;
do $$
declare
  owner uuid := gen_random_uuid();
  stranger uuid := gen_random_uuid();
  target uuid := gen_random_uuid();
  invocation uuid := gen_random_uuid();
  initial jsonb := jsonb_build_object('run_id', target, 'run_mode', 'dictate', 'source_text', 'input');
  final_run jsonb := initial || '{"result":"output"}'::jsonb;
begin
  insert into auth.users (id) values (owner), (stranger);
  assert public.save_openai_call(owner, invocation, 'responses', '{}', '[]', initial);
  assert not public.save_openai_call(stranger, gen_random_uuid(), 'responses', '{}', '[]', initial);
  assert public.save_openai_call(owner, invocation, 'responses', '{}', '[{"status":200}]', final_run);

  -- A replay of the same claim and another invocation with the same run ID.
  perform public.save_openai_call(owner, invocation, 'responses', '{}', '[]', initial);
  assert public.save_openai_call(owner, gen_random_uuid(), 'responses', '{}', '[]', initial);
  assert (select output = 'output' from public.runs where id = target);
  assert (select attempts = '[{"status":200}]'::jsonb from public.openai_calls where id = invocation);
  assert (select count(*) = 2 from public.openai_calls where run_id = target);
end;
$$;
rollback;
