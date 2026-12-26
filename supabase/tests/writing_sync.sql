-- Isolated migrated scratch database only.
begin;
-- Exercise every producer through the authenticated writer.
do $$
declare
  a uuid:=gen_random_uuid();
  id uuid:=gen_random_uuid();
  shot uuid:=gen_random_uuid();
  note uuid:=gen_random_uuid();
  png text:='iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=';
  data jsonb:=jsonb_build_object('event','run_completed','run_id',id,'started_at','2026-12-25T12:00:00Z') ||
      '{"timings":{"press_to_paste_ms":300},"writing_preferences":{"dictation":true,"spelling":null},
        "run":{"action":"dictate","outcome":{"status":"completed","stage":null,"output_text":"A",
          "delivery":{"method":"paste","restored_clipboard":true,"total_ms":4}}},
        "evidence":{"recording":{"duration_ms":321},"server_timings":{"total_ms":20},
          "transcript":{"text":"a","complete":true},"app":{"app_name":"Test"},
          "steps":[["Polish","A"]],"math_ranges":[[0,1]],"dictionary_rules":[]}}'::jsonb;
  feedback jsonb:=jsonb_build_object('version',1,'feedback',jsonb_build_object('helpful',false,'note','test',
      'attachments',jsonb_build_array(jsonb_build_object('id',note,'name','notes.md'),
                                     jsonb_build_object('id',shot,'name','screen.PNG'))),
      'files',jsonb_build_object(note,'YQ==',shot,png));
  base jsonb:=jsonb_build_object('id',id,'revision',id);
  bad record;
  reply jsonb;
begin
  insert into auth.users(id) values (a);
  perform set_config('request.jwt.claim.sub',a::text,true);
  assert not has_function_privilege('authenticated','public.writing_allowed(text,uuid,jsonb)','EXECUTE');
  reply:=public.sync_writing(a,'dev',jsonb_build_array(
      base||jsonb_build_object('kind','run','data',data),
      base||jsonb_build_object('kind','feedback','data',feedback),
      base||jsonb_build_object('kind','dictionary','data','{"entry":{"term":"Duma","alias":null,"learned_from":"Dooma"}}'::jsonb),
      base||jsonb_build_object('kind','event','data',jsonb_build_object('event','history_version','source_run_id',id,'side',null,'success',null))
  ),0);
  assert jsonb_array_length(reply->'rows')=3;
  assert reply->'rows' @> jsonb_build_array(jsonb_build_object('kind','feedback','data',feedback));
  perform public.sync_writing(a,'prod',jsonb_build_array(
      base||jsonb_build_object('kind','run','data',jsonb_set(data,'{evidence,transcript}','{"text":"a","error":true}')),
      base||jsonb_build_object('kind','dictionary','data','{"entry":null}'::jsonb),
      base||jsonb_build_object('kind','event','data',jsonb_set(data #- '{run,outcome,output_text}','{evidence}',
          '{"recording":{"duration_ms":null},"server_timings":{}}'))
  ),0);
  for bad in select * from (values
    ('run',data||'{"audio":"private"}'),
    ('run',jsonb_set(data,'{run,audio}','{"saved":"local"}')),
    ('run',jsonb_set(data,'{run,outcome,delivery,audio}','1')),
    ('run',jsonb_set(data,'{evidence,recording,path}','"local"')),
    ('run',jsonb_set(data,'{evidence,recording,duration_ms}','"audio"')),
    ('run',jsonb_set(data,'{evidence,transcript,error}','"raw error"')),
    ('run',jsonb_set(data,'{evidence,steps}','[["label",{"draft":true}]]')),
    ('run',jsonb_set(data,'{evidence,target}','{"secure":true}')),
    ('run',jsonb_set(data,'{timings,log}','"private"')),
    ('run',data #- '{run,outcome,output_text}'),
    ('run',jsonb_set(data,'{run,outcome,output_text}','"  \t"')),
    ('run',jsonb_set(data,'{run,outcome,output_text}','"\u00a0\u2007\u202f"')),
    ('event',data),
    ('event',jsonb_build_object('event','history_copy','source_run_id',id,'draft','private')),
    ('choice',jsonb_build_object('run',id,'edits',1,'files',jsonb_build_object())),
    ('setting','{"enabled":true,"draft":"private"}'),
    ('dictionary','{"entry":{"term":"Duma","audio":"private"}}'),
    ('feedback',feedback||'{"draft":true}'),
    ('feedback',jsonb_set(feedback,'{feedback,draft}','true')),
    ('feedback',jsonb_set(feedback,'{version}','16')),
    ('feedback',jsonb_set(feedback,'{feedback,attachments,0,name}','"a.wav"')),
    ('feedback',jsonb_set(feedback,'{feedback,attachments,0,name}','"../a.txt"')),
    ('feedback',jsonb_set(feedback,'{feedback,attachments,0,name}','"COM1.txt"')),
    ('feedback',jsonb_set(feedback,'{feedback,attachments,0,id}',to_jsonb(shot))),
    ('feedback',feedback #- array['files',shot::text]),
    ('feedback',jsonb_set(feedback,'{files,orphan}','"YQ=="')),
    ('feedback',jsonb_set(feedback,array['files',note::text],'"invalid!"')),
    ('feedback',jsonb_set(feedback,array['files',note::text],'"/w=="')),
    ('feedback',jsonb_set(feedback,array['files',note::text],'"UklGRg=="')),
    ('feedback',jsonb_set(feedback,array['files',shot::text],'"iVBORw0KGgo="')),
    ('feedback',jsonb_set(feedback,array['files',shot::text],
        to_jsonb(replace(encode(decode(png,'base64')||'extra'::bytea,'base64'),E'\n',''))))
  ) t(kind,payload) loop
    begin
      perform public.sync_writing(a,'dev',jsonb_build_array(base||jsonb_build_object(
        'kind',bad.kind,'data',bad.payload,'id',case when bad.kind='setting'
          then '00000000-0000-0000-0000-000000000001'::uuid else id end)),0);
      raise exception 'unexpectedly accepted % %',bad.kind,bad.payload;
    exception when check_violation then null;
    end;
  end loop;
  -- The text alone fits the cap. Adding the valid screenshot takes it over.
  begin
    perform public.sync_writing(a,'dev',jsonb_build_array(base||jsonb_build_object('kind','feedback',
      'data',jsonb_set(feedback,array['files',note::text],to_jsonb(repeat('YWFh',2796202))))),0);
    raise exception 'combined attachment limit ignored';
  exception when check_violation then null;
  end;
end;
$$;

do $$
declare
  a uuid:=gen_random_uuid();
  b uuid:=gen_random_uuid();
  target uuid:='00000000-0000-7000-8000-000000000001';
  later uuid:='00000000-0000-7000-8000-000000000002';
  change jsonb:=jsonb_build_object('id',target,'revision',target,'kind','run','data',
      jsonb_build_object('event','run_completed','run_id',target)||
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
      jsonb_build_object('event','run_completed','run_id',later)||
      '{"run":{"action":"dictate","outcome":{"status":"cancelled"}},"evidence":{}}'::jsonb)),pos);
  assert public.latest_writing('dev',false)#>>'{0,id}'=target::text;
  change:=change||jsonb_build_object('kind','setting','id','00000000-0000-0000-0000-000000000001',
      'revision',later,'data','{"enabled":true}'::jsonb);
  perform public.sync_writing(a,'dev',jsonb_build_array(change),pos);
  perform public.sync_writing(a,'dev',jsonb_build_array(change||jsonb_build_object('revision',target,'data','{"enabled":false}'::jsonb)),0);
  assert (select data->>'enabled'='true' from public.writing_state where kind='setting');
  -- A timed-out model may finish. A subsequent protected delivery and
  -- cancelled selections must never make their provider output recoverable.
  for i in 3..9 loop
    later:=('00000000-0000-7000-8000-'||lpad(i::text,12,'0'))::uuid;
    insert into public.runs(id,user_id,mode,input,output) values(later,a,'dictate','original',
      case when i=8 then E' \t\n' when i<>9 then 'late' end);
    -- Direct fixtures also cover malformed rows predating write validation.
    insert into public.writing_state(owner,channel,kind,id,revision,data)
      values(a,'dev','run',later,later,jsonb_build_object('event','run_completed','run_id',later,
        'run',jsonb_build_object('action','dictate','outcome',case
            when i=5 then '{"status":"failed","stage":"delivery"}'::jsonb
            when i=6 then '{"status":"completed"}'
            when i=7 then '{"status":"completed","output_text":" \t\n"}'
            else '{"status":"failed","stage":"polish"}' end),
        'evidence',jsonb_build_object('target',jsonb_build_object('secure',i=4),'transcript',jsonb_build_object('text','original'))));
    if i>3 then
      assert public.latest_writing('dev',false,later)#>>'{0,id}'=target::text;
      assert public.latest_writing('dev',true,later)#>>'{0,id}'=target::text;
    end if;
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
  change:=change||jsonb_build_object('id',target);
  reply:=public.sync_writing(a,'dev',jsonb_build_array(
    change||jsonb_build_object('kind','feedback','data','{"feedback":{"helpful":true,"note":"older"},"version":null,"files":{}}'::jsonb),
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
