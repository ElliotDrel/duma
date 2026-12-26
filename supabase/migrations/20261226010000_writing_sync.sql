-- PostgREST has no direct table access. One authenticated RPC is the only writer.
create table public.writing_state (
    owner uuid not null references auth.users(id) on delete cascade,
    channel text not null check (channel in ('dev','prod')),
    kind text not null check (kind in ('run','choice','setting','dictionary','feedback','event')),
    id uuid not null,
    revision uuid not null,
    seq bigint generated always as identity,
    data jsonb not null check (jsonb_typeof(data) = 'object'),
    -- Four independent History steps map to four bits.
    check (kind <> 'choice' or ((data->>'run')::uuid is not null and coalesce((data->>'edits')::integer between 0 and 15,false))),
    primary key (owner,channel,kind,id)
);
alter table public.writing_state enable row level security;
revoke all on public.writing_state from public, anon, authenticated;
create index writing_delta on public.writing_state(owner, channel, seq);

-- Mirror the desktop projection. Only named fields of the listed JSON types
-- may cross the boundary. Required values are checked by their producer kind.
create function public.writing_fields(obj jsonb, fields jsonb)
returns boolean language sql immutable set search_path = '' as $$
    select jsonb_typeof(obj)='object' and not exists (
        select from jsonb_each(obj)
        where (jsonb_typeof(value) = any(string_to_array(fields->>key,'|'))) is not true
    )
$$;

-- Include Unicode whitespace independently of the database locale, like Rust trim().
create function public.writing_has_text(s text)
returns boolean language sql immutable strict set search_path = '' as $$
    select s ~ U&'[^[:space:]\0085\00A0\1680\2000-\200A\2028\2029\202F\205F\3000]'
$$;

-- Check the PNG container before storage. The desktop also decodes the image
-- with the PNG library before uploading or materializing any file.
create function public.writing_png(image bytea)
returns boolean language plpgsql immutable set search_path = '' as $$
declare
    pos integer:=9;
    size bigint;
    tag bytea;
    width bigint;
    height bigint;
    depth integer;
    channels integer;
    compressed integer:=0;
    header bytea:=''::bytea;
begin
    if substring(image from 1 for 8) <> '\x89504e470d0a1a0a'::bytea then return false; end if;
    while pos+11 <= octet_length(image) loop
        size:=('x'||encode(substring(image from pos for 4),'hex'))::bit(32)::bigint;
        tag:=substring(image from pos+4 for 4);
        if pos+11+size > octet_length(image) then return false; end if;
        if pos=9 then
            if tag <> 'IHDR'::bytea or size<>13 then return false; end if;
            width:=('x'||encode(substring(image from 17 for 4),'hex'))::bit(32)::bigint;
            height:=('x'||encode(substring(image from 21 for 4),'hex'))::bit(32)::bigint;
            depth:=get_byte(image,24);
            channels:=case get_byte(image,25) when 0 then 1 when 2 then 3 when 3 then 1
                when 4 then 2 when 6 then 4 else 0 end;
            if width=0 or height=0 or channels=0 or depth not in (1,2,4,8,16)
                or (channels>1 and depth<8) or (get_byte(image,25)=3 and depth=16)
                or ((width*depth*channels+7)/8)*height > 134217728
                or get_byte(image,26)<>0 or get_byte(image,27)<>0 or get_byte(image,28)>1
                then return false; end if;
        elsif tag='IEND'::bytea then
            -- All IDAT chunks form one zlib stream, even across a split header.
            if compressed<8 then return false; end if;
            return (get_byte(header,0) & 15)=8 and get_byte(header,0)<128
                and (get_byte(header,1) & 32)=0 and (256*get_byte(header,0)+get_byte(header,1))%31=0
                and size=0 and pos+11=octet_length(image)
                and substring(image from pos+8 for 4)='\xae426082'::bytea;
        elsif tag='IDAT'::bytea then
            if compressed<2 then
                header:=header||substring(image from pos+8 for least(2-compressed,size::integer));
            end if;
            compressed:=compressed+size;
        elsif tag not in ('PLTE','tRNS','gAMA','pHYs','sRGB','cHRM','iCCP','sBIT','bKGD') then
            return false;
        end if;
        pos:=pos+12+size;
    end loop;
    return false;
end $$;

create function public.writing_feedback(d jsonb)
returns boolean language plpgsql immutable set search_path = '' as $$
declare
    vote jsonb:=d->'feedback';
    files jsonb:=d->'files';
    attachments jsonb:=coalesce(vote->'attachments','[]');
    item jsonb;
    name text;
    encoded text;
    content bytea;
    remaining integer:=8388608;
begin
    if (public.writing_fields(d,'{"feedback":"object","version":"number|null","files":"object"}')
        and d ?& array['feedback','version','files']
        and (d->>'version' is null or d->>'version' ~ '^([0-9]|1[0-5])$')
        and public.writing_fields(vote,'{"helpful":"boolean","note":"string","attachments":"array"}')
        and vote ?& array['helpful','note'] and octet_length(vote->>'note')<=1048576) is not true
        then return false; end if;
    -- Every byte must belong to one listed attachment, exactly once.
    if jsonb_array_length(attachments) <> (select count(*) from jsonb_object_keys(files))
        or jsonb_array_length(attachments) <> (select count(distinct f->>'id') from jsonb_array_elements(attachments) f)
        then return false; end if;
    for item in select value from jsonb_array_elements(attachments) loop
        name:=item->>'name';
        if not public.writing_fields(item,'{"id":"string","name":"string"}')
            or name is null or octet_length(name)>255 or name !~* '^.+\.(txt|md|png)$'
            or name ~ '[[:cntrl:]<>|"?:*/\\]'
            or rtrim(split_part(name,'.',1)) ~* '^(con|aux|nul|prn|com[0-9]|lpt[0-9])$'
            or item->>'id' <> (item->>'id')::uuid::text
            or jsonb_typeof(files->(item->>'id')) is distinct from 'string'
            then return false; end if;
        encoded:=files->>(item->>'id');
        content:=decode(encoded,'base64');
        remaining:=remaining-octet_length(content);
        if remaining<0 or replace(encode(content,'base64'),E'\n','')<>encoded then return false; end if;
        if name ~* '\.png$' then
            if not public.writing_png(content) then return false; end if;
        elsif substring(content from 1 for 4) in ('RIFF','OggS','fLaC') or substring(content from 1 for 3)='ID3'
            or convert_from(content,'UTF8') ~ U&'[\0001-\0008\000E-\001F\007F-\0084\0086-\009F]'
            then return false;
        end if;
    end loop;
    return true;
end $$;

create function public.writing_allowed(kind text, id uuid, d jsonb)
returns boolean language plpgsql immutable set search_path = '' as $$
declare
    run jsonb:=d->'run';
    action text:=run->>'action';
    outcome jsonb:=run->'outcome';
    evidence jsonb:=d->'evidence';
    entry jsonb:=d->'entry';
begin
    if kind='setting' then
        return id in ('00000000-0000-0000-0000-000000000001','00000000-0000-0000-0000-000000000002')
            and d in ('{"enabled":true}','{"enabled":false}');
    elsif kind='choice' then
        return public.writing_fields(d,'{"run":"string","edits":"number"}')
            and d->>'run'=(d->>'run')::uuid::text and d->>'edits' ~ '^([0-9]|1[0-5])$';
    elsif kind='dictionary' then
        return public.writing_fields(d,'{"entry":"object|null"}') and (entry='null' or (
            public.writing_fields(entry,'{"term":"string","alias":"string|null","learned_from":"string|null"}')
            and entry ? 'term' and (entry->>'alias' is null or entry->>'learned_from' is null)
            and not exists (select from jsonb_each_text(entry)
                where length(value) not between 1 and 128 or not public.writing_has_text(value)
                   or value ~ U&'[[:cntrl:]<>\2028\2029]')));
    elsif kind='feedback' then
        return public.writing_feedback(d);
    elsif kind='event' and d->>'event' in ('history_copy','history_version') then
        return public.writing_fields(d,'{"event":"string","source_run_id":"string","ts":"string|null",
            "side":"string|null","success":"boolean|null"}')
            and d->>'source_run_id'=(d->>'source_run_id')::uuid::text;
    end if;

    if (kind in ('run','event') and d->>'event'='run_completed' and d->>'run_id'=id::text
        and public.writing_fields(d,'{"event":"string","run_id":"string","started_at":"string|null",
            "app_version":"string|null","writing_preferences":"object","total_ms":"number|null",
            "timings":"object","run":"object","evidence":"object"}')
        and run ? 'outcome' and public.writing_fields(run,'{"action":"string","outcome":"object|string"}')
        and public.writing_fields(coalesce(d->'writing_preferences','{}'),
            '{"dictation":"boolean|null","spelling":"boolean|null"}')
        and public.writing_fields(evidence,'{"server_timings":"object","recording":"object",
            "source_run_id":"string","root_run_id":"string","can_choose_retry":"boolean","side":"string",
            "retry_mode":"string","model":"string","spell_input":"string","selection":"string",
            "prepared_text":"string","raw_math":"string","dictionary_raw":"string","dictionary_math":"string",
            "clean_math":"string","selection_source":"string","transcript":"object","app":"object",
            "dictionary_rules":"array","steps":"array","math_ranges":"array"}')
        and public.writing_fields(coalesce(evidence->'recording','{}'),'{"duration_ms":"number|null"}')
        and public.writing_fields(coalesce(evidence->'app','{}'),'{"app_name":"string"}')
        and public.writing_fields(coalesce(evidence->'transcript','{}'),'{"text":"string","error":"boolean","complete":"boolean"}')
        ) is not true then return false; end if;

    if evidence->>'source_run_id' <> (evidence->>'source_run_id')::uuid::text
        or evidence->>'root_run_id' <> (evidence->>'root_run_id')::uuid::text
        or exists (select from (select * from jsonb_each(d->'timings') union all
                                select * from jsonb_each(evidence->'server_timings')) metrics
                   where jsonb_typeof(value)<>'number' or key !~ '^[a-z][a-z0-9_]{0,63}$')
        or exists (select from jsonb_array_elements(evidence->'dictionary_rules')
                   where (value#>>'{}')::uuid::text is distinct from value#>>'{}' or jsonb_typeof(value)<>'string')
        or exists (select from jsonb_array_elements(evidence->'steps')
                   where jsonb_array_length(value)<>2 or jsonb_typeof(value->0)<>'string' or jsonb_typeof(value->1)<>'string')
        or exists (select from jsonb_array_elements(evidence->'math_ranges')
                   where jsonb_array_length(value)<>2 or (value->0)::text !~ '^[0-9]+$' or (value->1)::text !~ '^[0-9]+$')
        then return false; end if;

    if outcome <> '"unchanged"' then
        if (public.writing_fields(outcome,'{"status":"string","stage":"string|null","output_text":"string","delivery":"object"}')
            and outcome->>'status' in ('completed','retried','cancelled','failed','interrupted','unchanged')
            and public.writing_fields(coalesce(outcome->'delivery','{}'),
                '{"method":"string","observation":"string","paste_outcome":"string",
                  "clipboard_wait_ms":"number","modifier_wait_ms":"number","backup_ms":"number",
                  "clipboard_write_ms":"number","settle_ms":"number","send_shortcut_ms":"number",
                  "restore_ms":"number","clipboard_formats_backed_up":"number","restored_clipboard":"boolean",
                  "clipboard_changed_by_other":"boolean","paste_sent_ms":"number","paste_observed_ms":"number","total_ms":"number"}'))
            is not true then return false; end if;
    end if;
    if kind='event' then
        -- Only paste shortcuts can carry source details. Protected sources
        -- and cancelled selections may send timing and duration alone.
        return action in ('paste_last','paste_raw') or (
            action in ('dictate','spell_check','solve_math')
            and evidence-array['recording','server_timings']='{}' and not outcome ? 'output_text');
    end if;
    return action in ('dictate','spell_check','solve_math')
        and (action='dictate' or outcome->>'status' is distinct from 'cancelled')
        and (outcome='"unchanged"' or case when outcome->>'status' in ('completed','retried')
            then public.writing_has_text(outcome->>'output_text') else not outcome ? 'output_text' end);
exception when data_exception then
    -- Invalid UUIDs, Base64, UTF-8 and JSON shapes all reject the whole batch.
    return false;
end $$;

revoke all on function public.writing_has_text(text), public.writing_fields(jsonb,jsonb), public.writing_png(bytea),
    public.writing_feedback(jsonb), public.writing_allowed(text,uuid,jsonb)
    from public,anon,authenticated;

create function public.sync_writing(account uuid, scope text, changes jsonb, since_seq bigint, history_limit integer default 101)
returns jsonb language plpgsql security definer set search_path = '' as $$
declare
    batch jsonb;
begin
    if auth.uid() is null or auth.uid() is distinct from account then
        raise insufficient_privilege;
    end if;
    if jsonb_array_length(changes) > 64 or octet_length(changes::text) > 16777216 then
        raise exception 'invalid batch';
    end if;
    if exists (select from jsonb_to_recordset(changes) c(kind text,id uuid,data jsonb)
               where public.writing_allowed(c.kind,c.id,c.data) is not true) then
        raise check_violation using message='invalid writing payload';
    end if;
    -- Serialize revision allocation with commit. A reader must never skip an
    -- earlier sequence still uncommitted on the other device.
    perform pg_advisory_xact_lock(hashtextextended(account::text,0));
    insert into public.writing_state as w(owner,channel,kind,id,revision,data)
        select account,scope,c.kind,c.id,c.revision,c.data
        from jsonb_to_recordset(changes) c(kind text,id uuid,revision uuid,data jsonb)
        on conflict (owner,channel,kind,id) do update
        set revision=excluded.revision, data=excluded.data, seq=default
        where excluded.revision > w.revision and w.kind not in ('event','run');
    -- Do not echo diagnostic events or send an unbounded page of images.
    with recent as (
        select id from public.writing_state where owner=account and channel=scope and kind='run'
        and (data#>>'{run,action}'='dictate' or data#>>'{run,outcome,status}' is distinct from 'cancelled')
        order by id desc limit greatest(history_limit,101)
    ), page as (
        select kind,id,revision,data,seq
        from public.writing_state where owner=account and channel=scope
            and seq>since_seq and kind<>'event' and
            (kind in ('setting','dictionary','choice','feedback') or id in (select id from recent)
             or (kind='run' and id in (
                select (data->>'run')::uuid from public.writing_state
                where owner=account and channel=scope and kind='choice')))
        order by seq limit 64
    ), sized as (
        select *,sum(octet_length(data::text)) over (order by seq) as bytes from page
    )
    select coalesce(jsonb_agg(to_jsonb(sized)-'bytes' order by seq),'[]'::jsonb)
    into batch from sized where bytes - octet_length(data::text) < 524288;
    return jsonb_build_object('owner',account,'rows',batch,'more',jsonb_array_length(batch)=64 or octet_length(batch::text)>=524288);
end $$;
revoke all on function public.sync_writing(uuid,text,jsonb,bigint,integer) from public,anon;
grant execute on function public.sync_writing(uuid,text,jsonb,bigint,integer) to authenticated;
