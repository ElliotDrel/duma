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
  insert into auth.users(id) values (a),(b);
  perform set_config('request.jwt.claim.sub',a::text,true);
  begin
    perform public.sync_writing(a,'dev',jsonb_build_array(change||jsonb_build_object(
      'kind','choice','data','{"run":"invalid","edits":0}'::jsonb)),0);
    raise exception 'invalid choice accepted';
  exception when invalid_text_representation or check_violation then null;
  end;
  begin
    perform public.sync_writing(a,'dev',jsonb_build_array(change||jsonb_build_object(
      'kind','choice','data',jsonb_build_object('run',target,'edits',16))),0);
    raise exception 'unsupported fifth version bit accepted';
  exception when check_violation then null;
  end;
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
  -- A timed-out model may finish. A subsequent protected delivery and
  -- cancelled selections must never make their provider output recoverable.
  for i in 3..5 loop
    later:=('00000000-0000-7000-8000-'||lpad(i::text,12,'0'))::uuid;
    insert into public.runs(id,user_id,mode,input,output) values(later,a,'dictate','original','late');
    perform public.sync_writing(a,'dev',jsonb_build_array(jsonb_build_object(
        'kind','run','id',later,'revision',later,
        'data',jsonb_build_object('run',jsonb_build_object('action','dictate',
            'outcome',jsonb_build_object('status','failed','stage',case when i=5 then 'delivery' else 'polish' end)),
            'evidence',jsonb_build_object('target',jsonb_build_object('secure',i=4),'transcript',jsonb_build_object('text','original'))))),0);
    assert public.latest_writing('dev',false)#>>'{0,id}'=target::text;
    assert public.latest_writing('dev',false,'00000000-0000-7000-8000-000000000003')#>>'{0,id}'='00000000-0000-7000-8000-000000000003';
    assert public.latest_writing('dev',false,'00000000-0000-7000-8000-000000000003')#>>'{0,output}'='late';
  end loop;
  -- Omit transcripts on the newest dictations. Neither shortcut may select them.
  insert into public.writing_state(owner,channel,kind,id,revision,data)
    select a,'dev','run',('00000000-0000-7000-8000-'||lpad(i::text,12,'0'))::uuid,target,
      '{"run":{"action":"dictate","outcome":{"status":"completed","output_text":"missing input"}}}'::jsonb
      from generate_series(10,111) i;
  assert public.latest_writing('dev',false)#>>'{0,id}'=target::text;
  assert public.latest_writing('dev',true)#>>'{0,id}'=target::text;
  -- The original run is now outside the 101-row History window.
  reply:=public.sync_writing(a,'dev','[]',0,101);
  assert jsonb_array_length(reply->'rows')=64 and (reply->>'more')::boolean;
  pos:=(reply#>>'{rows,63,seq}')::bigint;
  reply:=public.sync_writing(a,'dev','[]',pos,101);
  assert jsonb_array_length(reply->'rows')=38 and not (reply->>'more')::boolean;
  pos:=(reply#>>'{rows,37,seq}')::bigint;
  reply:=public.sync_writing(a,'dev',jsonb_build_array(
    change||jsonb_build_object('kind','feedback','data','{"feedback":{"helpful":true,"note":"older"}}'::jsonb),
    change||jsonb_build_object('kind','choice','data',jsonb_build_object('run',target,'edits',15))
  ),pos,101);
  assert jsonb_array_length(reply->'rows')=2;
  assert reply->'rows' @> '[{"kind":"feedback"},{"kind":"choice"}]'::jsonb;
  perform set_config('request.jwt.claim.sub',b::text,true);
  assert public.sync_writing(b,'dev','[]',0)->'rows'='[]'::jsonb;
  assert public.latest_writing('dev',false)='[]'::jsonb;
  begin
    perform public.sync_writing(a,'dev',jsonb_build_array(change),0);
    raise exception 'cross-owner write permitted';
  exception when insufficient_privilege then null;
  end;
  delete from auth.users where id=a;
  assert not exists(select 1 from public.writing_state where owner=a);
end;
$$;
rollback;
