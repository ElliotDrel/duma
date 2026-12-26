-- Isolated migrated scratch database only.
begin;
do $$
declare
  a uuid:=gen_random_uuid();
  b uuid:=gen_random_uuid();
  target uuid:='00000000-0000-7000-8000-000000000001';
  later uuid:='00000000-0000-7000-8000-000000000002';
  change jsonb:=jsonb_build_object('id',target,'revision',target,'kind','run','data',
      '{"run":{"action":"dictate","outcome":{"status":"completed","output_text":"  2+2=4 "}},"evidence":{"transcript":{"text":"two plus two"}}}'::jsonb);
  reply jsonb;
  pos bigint;
begin
  insert into auth.users values (a),(b);
  perform set_config('request.jwt.claim.sub',a::text,true);
  assert not has_table_privilege('authenticated','public.writing_state','SELECT');
  assert not has_function_privilege('anon','public.sync_writing(uuid,text,jsonb,bigint,integer)','EXECUTE');
  assert has_function_privilege('authenticated','public.sync_writing(uuid,text,jsonb,bigint,integer)','EXECUTE');
  reply:=public.sync_writing(a,'dev',jsonb_build_array(change),0);
  pos:=(reply#>>'{rows,0,seq}')::bigint;
  assert public.sync_writing(a,'dev',jsonb_build_array(change),pos)->'rows'='[]'::jsonb;
  assert public.latest_writing('dev',false)#>>'{0,output}'='  2+2=4 ';
  assert public.latest_writing('dev',true)#>>'{0,input}'='two plus two';
  assert public.latest_writing('prod',false)='[]'::jsonb;
  insert into public.runs(id,user_id,mode,input,output) values(later,a,'dictate','cancelled','unsafe');
  assert public.latest_writing('dev',false)#>>'{0,id}'=target::text;
  perform public.sync_writing(a,'dev',jsonb_build_array(change||jsonb_build_object('id',later,'revision',later,'data',
      '{"run":{"action":"dictate","outcome":{"status":"cancelled"}}}'::jsonb)),pos);
  assert public.latest_writing('dev',false)#>>'{0,id}'=target::text;
  change:=change||jsonb_build_object('kind','setting','revision',later,'data','{"enabled":true}'::jsonb);
  perform public.sync_writing(a,'dev',jsonb_build_array(change),pos);
  perform public.sync_writing(a,'dev',jsonb_build_array(change||jsonb_build_object('revision',target,'data','{"enabled":false}'::jsonb)),0);
  assert (select data->>'enabled'='true' from public.writing_state where kind='setting');
  perform set_config('request.jwt.claim.sub',b::text,true);
  assert public.sync_writing(b,'dev','[]',0)->'rows'='[]'::jsonb;
  assert public.latest_writing('dev',false)='[]'::jsonb;
  begin
    perform public.sync_writing(a,'dev',jsonb_build_array(change),0);
    raise exception 'cross-owner write permitted';
  exception when insufficient_privilege then null;
  end;
end;
$$;
rollback;
