-- Only a terminal client record may make a server result eligible.
create function public.latest_writing(scope text, dictation boolean, local_timeout uuid default null)
returns jsonb language sql stable security definer set search_path = '' as $$
with candidate as (
    select w.id,w.data,w.revision,w.kind,w.data#>>'{run,action}' as mode,
        w.data#>>'{evidence,transcript,text}' as input,
        case when w.data#>>'{run,outcome,status}'='completed'
             then w.data#>>'{run,outcome,output_text}' end as exact,
        r.output as model
    from public.writing_state w
    left join public.runs r on r.id=w.id and r.user_id=auth.uid()
    where w.owner=auth.uid() and w.channel=scope and w.kind='run'
      and w.data#>>'{evidence,target,secure}' is distinct from 'true'
      and w.data#>>'{evidence,source_run_id}' is null
      and (not dictation or w.data#>>'{run,action}'='dictate')
      and (w.data#>>'{run,action}' <> 'dictate'
          or (jsonb_typeof(w.data#>'{evidence,transcript,text}')='string'
              and public.writing_has_text(w.data#>>'{evidence,transcript,text}')))
      and w.data#>>'{evidence,target_at_paste,secure}' is distinct from 'true'
      -- Filter before LIMIT. Only a timeout can use model text, and a bad
      -- newer result must not hide the last usable result on either shortcut.
      and ((w.data#>>'{run,outcome,status}'='completed'
            and jsonb_typeof(w.data#>'{run,outcome,output_text}')='string'
            and public.writing_has_text(w.data#>>'{run,outcome,output_text}'))
         or (w.id=local_timeout and w.data#>>'{run,outcome,status}'='failed'
            and w.data#>>'{run,outcome,stage}' in ('polish','spell_check')
            and public.writing_has_text(r.output)))
    order by w.id desc limit 1
)
select coalesce(jsonb_agg(jsonb_build_object('id',c.id,'input',c.input,'mode',c.mode,
   'output',coalesce(c.exact,c.model),'exact',c.exact is not null,
   'records',(select jsonb_agg(jsonb_build_object('kind',w.kind,'id',w.id,'revision',w.revision,'data',w.data))
       from public.writing_state w where owner=auth.uid() and channel=scope and
       ((w.id=c.id and w.kind in ('run','choice')) or
        (w.kind='run' and w.id=(pref.data->>'run')::uuid)))
   )),'[]'::jsonb)
from candidate c left join public.writing_state pref
    on pref.owner=auth.uid() and pref.channel=scope and pref.kind='choice' and pref.id=c.id
$$;
revoke all on function public.latest_writing(text,boolean,uuid) from public,anon;
grant execute on function public.latest_writing(text,boolean,uuid) to authenticated;
