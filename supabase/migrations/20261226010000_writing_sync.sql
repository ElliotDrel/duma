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

