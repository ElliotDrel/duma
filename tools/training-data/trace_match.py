#!/usr/bin/env python3
"""Link Wispr Flow spell-check (Polish) and dictation (History) events to the prompt text
Elliot actually sent afterwards, and detect spell-check re-run chains. Read-only on all stores.

Usage: python3 tools/training-data/trace_match.py --out DIR [--windows 2,5,10,30,60,180]
Stores are located by default macOS paths; override with --wispr/--t3/--codex-history/--codex-state/--claude.
On Windows point the flags at %APPDATA%\\Wispr Flow\\flow.sqlite, %USERPROFILE%\\.t3\\userdata\\statev2.sqlite etc.
Outputs (to --out): summary.json, links.jsonl (per-event link records, contains private text), chains.jsonl.
"""
import argparse, bisect, collections, difflib, glob, json, os, re, sqlite3, sys
from datetime import datetime, timezone

H = os.path.expanduser('~')
ap = argparse.ArgumentParser()
ap.add_argument('--wispr', default=f'{H}/Library/Application Support/Wispr Flow/flow.sqlite')
ap.add_argument('--t3', default=f'{H}/.t3/userdata/statev2.sqlite')
ap.add_argument('--codex-history', default=f'{H}/.codex/thread_history_1.sqlite')
ap.add_argument('--codex-state', default=f'{H}/.codex/state_5.sqlite')
ap.add_argument('--claude', default=f'{H}/.claude/projects')
ap.add_argument('--extra-t3', action='append', default=[], help='statev2.sqlite copied from another T3 host (repeatable); T3 shows remote-environment threads on this Mac but stores their messages on the host')
ap.add_argument('--out', required=True, help='private output folder, outside the repo')
ap.add_argument('--windows', default='2,5,10,30,60,180')
ap.add_argument('--main-window', type=float, default=30)
ap.add_argument('--chain-window', type=float, default=20, help='minutes between runs in a chain')
args = ap.parse_args()
os.makedirs(args.out, exist_ok=True)
AGENT_APPS = ('com.t3tools.t3code', 'com.openai.codex')


def ro(path):
    # immutable=1 never touches -wal/-shm; mode=ro can fail on a live WAL db. Fall back to mode=ro.
    for q in ('immutable=1', 'mode=ro'):
        try:
            c = sqlite3.connect(f'file:{path}?{q}', uri=True)
            c.execute('select 1 from sqlite_master limit 1')
            return c
        except sqlite3.Error:
            pass
    raise SystemExit(f'cannot open {path}')


def ro_live(path):
    try:
        c = sqlite3.connect(f'file:{path}?mode=ro', uri=True); c.execute('select 1 from sqlite_master'); return c
    except sqlite3.Error:
        return ro(path)


def ts(s):
    if s is None: return None
    if isinstance(s, (int, float)): return s / 1000 if s > 1e11 else s
    s = s.strip().replace(' +00:00', '+00:00').replace('Z', '+00:00')
    return datetime.fromisoformat(s.replace(' ', 'T', 1) if 'T' not in s else s).timestamp()


# ---------------- prompts ----------------
prompts = []  # dict(src, t, text, thread)
stats = {'stores': {}}


def add_store(name, rows):
    rows = [r for r in rows if r['text'] and r['text'].strip()]
    prompts.extend(rows)
    tt = [r['t'] for r in rows]
    stats['stores'][name] = {'user_prompts': len(rows),
                             'from': datetime.fromtimestamp(min(tt), timezone.utc).isoformat() if tt else None,
                             'to': datetime.fromtimestamp(max(tt), timezone.utc).isoformat() if tt else None}


if os.path.exists(args.t3):
    c = ro_live(args.t3)
    rows = [dict(src='t3', t=ts(r[0]), text=r[1], thread=r[2], via=r[3]) for r in c.execute(
        "select created_at, json_extract(payload_json,'$.text'), thread_id, json_extract(payload_json,'$.creationSource') "
        "from orchestration_v2_projection_messages where role='user' and "
        "coalesce(json_extract(payload_json,'$.createdBy'),'user')='user'")]
    add_store('t3_code(statev2.orchestration_v2_projection_messages)', rows)

for extra in args.extra_t3:
    c = ro(extra)
    rows = [dict(src='t3:' + os.path.basename(os.path.dirname(extra)), t=ts(r[0]), text=r[1], thread=r[2]) for r in c.execute(
        "select created_at, json_extract(payload_json,'$.text'), thread_id from orchestration_v2_projection_messages where role='user' and "
        "coalesce(json_extract(payload_json,'$.createdBy'),'user')='user'")]
    add_store(f't3_code extra host {extra}', rows)

if os.path.exists(args.codex_history) and os.path.exists(args.codex_state):
    st = ro(args.codex_state)
    orig = {r[0]: (r[1] or '?', r[2]) for r in st.execute('select id, originator, source from threads')}
    ch = ro_live(args.codex_history)
    rows_t3, rows_native = [], []
    for tid, ms, js in ch.execute("select thread_id, created_at_ms, item_json from thread_items where item_type='userMessage'"):
        o, src = orig.get(tid, ('unknown', ''))
        if src.startswith('{'):  # guardian / spawned subagents: not human-authored
            continue
        d = json.loads(js)
        text = '\n'.join(p.get('text', '') for p in d.get('content', []) if p.get('type') == 'text')
        r = dict(src='codex:' + o, t=ms / 1000, text=text, thread=tid)
        (rows_t3 if o == 'T3 Code' else rows_native).append(r)
    stats['stores']['codex(thread_history_1) originator=T3 Code [duplicates T3 store, excluded]'] = {'user_prompts': len(rows_t3)}
    add_store('codex(thread_history_1) native originators (desktop/tui/exec)', rows_native)

if os.path.isdir(args.claude):
    rows_t3, rows_cli = [], []
    for f in glob.glob(args.claude + '/**/*.jsonl', recursive=True):
        for line in open(f, errors='ignore'):
            try: d = json.loads(line)
            except ValueError: continue
            if d.get('type') != 'user' or d.get('isMeta') or d.get('isSidechain'): continue
            ct = d.get('message', {}).get('content')
            if isinstance(ct, list):
                if any(isinstance(x, dict) and x.get('type') == 'tool_result' for x in ct): continue
                ct = '\n'.join(x.get('text', '') for x in ct if isinstance(x, dict) and x.get('type') == 'text')
            if not ct or ct.lstrip().startswith('<'): continue
            r = dict(src='claude:' + str(d.get('entrypoint')), t=ts(d['timestamp']), text=ct, thread=d.get('sessionId'))
            (rows_t3 if d.get('entrypoint') == 't3-code' else rows_cli).append(r)
    stats['stores']['claude_code entrypoint=t3-code [duplicates T3 store, excluded]'] = {'user_prompts': len(rows_t3)}
    add_store('claude_code entrypoint!=t3-code', rows_cli)

prompts.sort(key=lambda r: r['t'])
PT = [p['t'] for p in prompts]

# ---------------- tokenization / alignment ----------------
TOK = re.compile(r"[A-Za-z0-9]+(?:['’][A-Za-z]+)?|[^\sA-Za-z0-9]")
QUOTES = str.maketrans({'’': "'", '‘': "'", '“': '"', '”': '"', '—': '-', '–': '-'})


def toks(s):
    return TOK.findall((s or '').translate(QUOTES))


def words(tk):
    return [t.lower() for t in tk if t[0].isalnum()]


_pcache = {}


CITE = re.compile(r'\[[^\]]*\]\(t3-citation://[^)]*\)')


def clean_prompt(s):
    s = CITE.sub(' ', s or '')
    return re.sub(r'^\s*ultrathink:\s*', '', s, flags=re.I)


def ptoks(i):
    if i not in _pcache:
        tk = toks(clean_prompt(prompts[i]['text']))
        _pcache[i] = (tk, [t.lower() for t in tk])
    return _pcache[i]


def align(ev_low, p_low):
    """Best sub-span of p_low matching ev_low. Returns (coverage, b0, b1)."""
    if not ev_low: return 0, 0, 0
    sm = difflib.SequenceMatcher(None, ev_low, p_low, autojunk=False)
    blocks = [b for b in sm.get_matching_blocks() if b.size]
    if not blocks: return 0, 0, 0
    # densest run of blocks: drop leading/trailing blocks that are far away from the main body
    best = (0, 0, 0)
    n = len(ev_low)
    for i in range(len(blocks)):
        m = 0
        for j in range(i, len(blocks)):
            m += blocks[j].size
            b0, b1 = blocks[i].b, blocks[j].b + blocks[j].size
            if b1 - b0 > 1.6 * n + 8: break
            if m > best[0]: best = (m, b0, b1)
    return best[0] / n, best[1], best[2]


def classify(ev_tk, sp_tk):
    if ev_tk == sp_tk: return 'identical'
    if [t.lower() for t in ev_tk] == [t.lower() for t in sp_tk]: return 'case_only'
    ew, sw = words(ev_tk), words(sp_tk)
    if ew == sw: return 'case_punct_only'
    sm = difflib.SequenceMatcher(None, ew, sw, autojunk=False)
    changed = sum(max(i2 - i1, j2 - j1) for op, i1, i2, j1, j2 in sm.get_opcodes() if op != 'equal')
    if changed <= 2: return 'words_1_2'
    if changed <= max(3, 0.2 * len(ew)): return 'moderate_<=20pct'
    return 'large_rewrite'


def diff_snip(ev_tk, sp_tk, k=3):
    ew, sw = [t for t in ev_tk], [t for t in sp_tk]
    sm = difflib.SequenceMatcher(None, [t.lower() for t in ew], [t.lower() for t in sw], autojunk=False)
    out = []
    for op, i1, i2, j1, j2 in sm.get_opcodes():
        if op != 'equal' or ew[i1:i2] != sw[j1:j2]:
            if op == 'equal':
                # case-only differences inside an equal block
                for a, b in zip(ew[i1:i2], sw[j1:j2]):
                    if a != b: out.append(f'{a}->{b}')
            else:
                out.append(f"{' '.join(ew[i1:i2])[:40]!r}->{' '.join(sw[j1:j2])[:40]!r}")
        if len(out) >= k: break
    return '; '.join(out)


# ---------------- events ----------------
w = ro_live(args.wispr)
events = []
for rid, a, ini, pol, undone, t, status in w.execute(
        "select id, app, polishInitialText, polishedText, polishUndone, createdAt, status from Polish"):
    events.append(dict(kind='spell', id=rid, app=a, t=ts(t), inp=ini or '', out=(pol or ''), undone=undone, status=status))
for rid, a, asr, fmt, pasted, t, url in w.execute(
        "select transcriptEntityId, app, asrText, formattedText, pastedText, timestamp, url from History"):
    events.append(dict(kind='dict', id=rid, app=a, t=ts(t), inp=asr or '', out=(pasted or fmt or ''), fmt=fmt, url=url))
events.sort(key=lambda e: e['t'])


def best_link(e, lo_min, hi_min, text):
    ev_tk = toks(text); ev_low = [t.lower() for t in ev_tk]
    if len(words(ev_tk)) < 3: return None
    i0 = bisect.bisect_left(PT, e['t'] + lo_min * 60); i1 = bisect.bisect_right(PT, e['t'] + hi_min * 60)
    best = None
    for i in range(i0, i1):
        p_tk, p_low = ptoks(i)
        cov, b0, b1 = align(ev_low, p_low)
        if best is None or cov > best[0] + 1e-9:
            best = (cov, i, b0, b1)
        if cov >= 0.999: break
    if not best or best[0] < 0.6: return None
    cov, i, b0, b1 = best
    return dict(cov=cov, pi=i, b0=b0, b1=b1, ev_tk=ev_tk, sp_tk=ptoks(i)[0][b0:b1])


SH = collections.defaultdict(set)


def shingles(tk):
    w_ = words(tk)
    return {tuple(w_[i:i + 4]) for i in range(len(w_) - 3)}


def global_find(text, t):
    ev_tk = toks(text); sh = shingles(ev_tk)
    if not SH:
        for i in range(len(prompts)):
            for g in shingles(ptoks(i)[0]): SH[g].add(i)
    cnt = collections.Counter(i for g in sh for i in SH.get(g, ()))
    ev_low = [x.lower() for x in ev_tk]
    for i, n in cnt.most_common(5):
        if n >= max(2, 0.3 * len(sh)) and align(ev_low, ptoks(i)[1])[0] >= 0.6: return True
    return False


def run_link_stats(sel, window, shift_min=0.0):
    n = linked = 0
    for e in sel:
        if len(words(toks(e['out']))) < 3: continue
        n += 1
        if best_link(e, shift_min, shift_min + window, e['out']): linked += 1
    return n, linked


summary = {'stores': stats['stores']}
groups = {}
for e in events:
    if e['app'] in AGENT_APPS and (e['kind'] == 'dict' or e['status'] == 'succeeded'):
        groups.setdefault((e['kind'], e['app']), []).append(e)

# window sensitivity + null control (events shifted 1 day forward, same window)
sens = {}
for (k, a), sel in groups.items():
    row = {}
    for wmin in [float(x) for x in args.windows.split(',')]:
        n, l = run_link_stats(sel, wmin)
        row[f'{wmin:g}min'] = f'{l}/{n} ({100*l/max(n,1):.1f}%)'
    n, l = run_link_stats(sel, args.main_window, shift_min=24 * 60)
    row['null_control_+1day'] = f'{l}/{n} ({100*l/max(n,1):.1f}%)'
    sens[f'{k}:{a}'] = row
summary['link_rate_by_window'] = sens

# main pass with details
links = []
prompt_events = collections.defaultdict(list)
detail = collections.defaultdict(collections.Counter)
examples = collections.defaultdict(list)
for (k, a), sel in groups.items():
    key = f'{k}:{a}'
    for e in sel:
        if len(words(toks(e['out']))) < 3:
            detail[key]['too_short(<3 words)'] += 1; continue
        detail[key]['eligible'] += 1
        L = best_link(e, 0, args.main_window, e['out'])
        if not L:
            detail[key]['unlinked'] += 1
            near = bisect.bisect_right(PT, e['t'] + 1800) - bisect.bisect_left(PT, e['t'] - 1800)
            if not near: detail[key]['unlinked:no_local_prompt_within_+-30min'] += 1
            elif global_find(e['out'], e['t']): detail[key]['unlinked:found_in_prompt_outside_window'] += 1
            else: detail[key]['unlinked:local_activity_but_text_absent'] += 1
            if k == 'spell':
                # maybe the polish was rejected and the original went out
                L2 = best_link(e, 0, args.main_window, e['inp'])
                if L2 and L2['cov'] > 0.9: detail[key]['unlinked_but_input_text_sent'] += 1
            continue
        detail[key]['linked'] += 1
        detail[key]['linked_full_cov>=0.9' if L['cov'] >= 0.9 else 'linked_partial_cov0.6-0.9'] += 1
        cls = classify(L['ev_tk'], L['sp_tk'])
        detail[key]['diff:' + cls] += 1
        if k == 'spell':
            # was the sent span closer to the pre-polish text? (rejected polish)
            in_low = [t.lower() for t in toks(e['inp'])]; sp_low = [t.lower() for t in L['sp_tk']]
            r_in = difflib.SequenceMatcher(None, in_low, sp_low, autojunk=False).ratio()
            r_out = difflib.SequenceMatcher(None, [t.lower() for t in L['ev_tk']], sp_low, autojunk=False).ratio()
            if r_in > r_out + 0.02: detail[key]['sent_closer_to_INPUT_than_polished'] += 1
            detail[key][f'undone={e["undone"]}'] += 1
            if e['undone']: detail[key][f'undone_and_{cls}'] += 1
        p = prompts[L['pi']]
        lag = p['t'] - e['t']
        detail[key]['lag_le_1min' if lag <= 60 else 'lag_1_5min' if lag <= 300 else 'lag_gt_5min'] += 1
        prompt_events[L['pi']].append((k, e['id'], L['b0'], L['b1']))
        if cls not in ('identical',) and len(examples[key]) < 4 and len(L['ev_tk']) < 40:
            examples[key].append(f'[{cls}] ' + diff_snip(L['ev_tk'], L['sp_tk']))
        links.append(dict(kind=k, app=a, event_id=e['id'], event_t=e['t'], prompt_src=p['src'], prompt_t=p['t'],
                          thread=p['thread'], cov=round(L['cov'], 3), diff=cls, event_text=e['out'],
                          event_input=e['inp'], sent_span=' '.join(L['sp_tk'])))
summary['link_detail_at_main_window'] = {k: dict(v) for k, v in detail.items()}
summary['diff_examples'] = dict(examples)

# prompt assembly
hist = collections.Counter(); covfrac = []
for pi, evs in prompt_events.items():
    hist[min(len(evs), 6)] += 1
    p_tk, _ = ptoks(pi)
    covered = set()
    for _, _, b0, b1 in evs: covered.update(range(b0, b1))
    covfrac.append(len(covered) / max(len(p_tk), 1))
covfrac.sort()
src_counts = collections.Counter(prompts[i]['src'] for i in prompt_events)
summary['prompt_assembly'] = {
    'prompts_with_>=1_linked_event': len(prompt_events),
    'events_per_prompt_hist(6=6+)': dict(sorted(hist.items())),
    'kinds_mixed(spell+dict in same prompt)': sum(1 for evs in prompt_events.values() if len({x[0] for x in evs}) > 1),
    'median_fraction_of_prompt_tokens_covered_by_events': covfrac[len(covfrac) // 2] if covfrac else None,
    'fraction_prompts_>=90pct_covered': sum(c >= 0.9 for c in covfrac) / max(len(covfrac), 1),
    'linked_prompt_sources': dict(src_counts),
    'total_human_prompts_all_stores': len(prompts),
}

# Wispr's own post-paste capture (editedText) vs pasted text, agent apps
ed = collections.defaultdict(collections.Counter)
for rid, a, pasted, edt in w.execute("select transcriptEntityId, app, coalesce(nullif(pastedText,''), formattedText), editedText from History "
                                     "where app in ('com.t3tools.t3code','com.openai.codex','com.google.Chrome','com.microsoft.Outlook')"):
    if not edt: ed[a]['no_editedText'] += 1; continue
    pt = toks(pasted); cov, b0, b1 = align([x.lower() for x in pt], [x.lower() for x in toks(edt)])
    ed[a]['pasted_not_found_in_editedText' if cov < 0.6 else 'editedText_span:' + classify(pt, toks(edt)[b0:b1])] += 1
summary['wispr_editedText_vs_pasted'] = {k: dict(v) for k, v in ed.items()}

# ---------------- spell-check chains ----------------
spells = [e for e in events if e['kind'] == 'spell' and e['status'] == 'succeeded']
by_app = collections.defaultdict(list)
for e in spells: by_app[e['app']].append(e)
parent = {}
for a, lst in by_app.items():
    for j, e in enumerate(lst):
        cur = [t.lower() for t in toks(e['inp'])]
        if len(words(toks(e['inp']))) < 3: continue
        best = None
        for i in range(j - 1, -1, -1):
            pr = lst[i]
            if e['t'] - pr['t'] > args.chain_window * 60: break
            for fld in ('out', 'inp'):
                prev = [t.lower() for t in toks(pr[fld])]
                if len(prev) < 3: continue
                cov, _, _ = align(prev, cur)          # how much of the previous text survives in the new input
                if cov >= 0.6 and (best is None or cov > best[0]): best = (cov, pr['id'], fld)
            if best and best[0] >= 0.95: break
        if best: parent[e['id']] = best
ids = {e['id']: e for e in spells}
children = collections.defaultdict(list)
for c, (cov, p, fld) in parent.items(): children[p].append(c)
roots = [e['id'] for e in spells if e['id'] not in parent]
chains = []
for r in roots:
    # follow the latest child at each step (linear chain); branches are rare
    chain = [r]
    while children.get(chain[-1]):
        chain.append(max(children[chain[-1]], key=lambda c: ids[c]['t']))
    chains.append(chain)
multi = [c for c in chains if len(c) > 1]
lenh = collections.Counter(min(len(c), 6) for c in chains)
pos_undo = collections.Counter()
for c in chains:
    for k_, cid in enumerate(c):
        pos = 'single' if len(c) == 1 else ('final' if k_ == len(c) - 1 else 'intermediate')
        pos_undo[(pos, ids[cid]['undone'])] += 1
step_edit = collections.Counter(); first_vs_final = collections.Counter(); chain_ex = []
link_fields = collections.Counter()
for c in multi:
    for x, y in zip(c, c[1:]):
        link_fields[parent[y][2]] += 1
        # human edit between a run's output (or input, if undone) and the next run's input, on the overlap
        base = ids[x]['inp'] if ids[x]['undone'] else ids[x]['out']
        bt = toks(base); cov, b0, b1 = align([t.lower() for t in bt], [t.lower() for t in toks(ids[y]['inp'])])
        cls = classify(bt, toks(ids[y]['inp'])[b0:b1]); step_edit[cls] += 1
        if [t.lower() for t in toks(ids[y]['inp'])][b1:]: step_edit['_added_text_after'] += 1
    f, l = ids[c[0]], ids[c[-1]]
    ft = toks(f['out']); cov, b0, b1 = align([t.lower() for t in ft], [t.lower() for t in toks(l['out'])])
    cls = classify(ft, toks(l['out'])[b0:b1]); first_vs_final[cls] += 1
    if cls != 'identical' and len(chain_ex) < 4 and len(ft) < 40:
        chain_ex.append(f'[{cls}] ' + diff_snip(ft, toks(l['out'])[b0:b1]))
summary['spell_chains'] = {
    'chain_window_min': args.chain_window,
    'succeeded_runs': len(spells), 'chains_total(incl singletons)': len(chains), 'multi_run_chains': len(multi),
    'runs_in_multi_chains': sum(map(len, multi)),
    'chain_length_hist(6=6+)': dict(sorted(lenh.items())),
    'by_app_multi_chains': dict(collections.Counter(ids[c[0]]['app'] for c in multi)),
    'undone_by_position': {f'{p}|undone={u}': n for (p, u), n in sorted(pos_undo.items())},
    'link_matched_prev_field': dict(link_fields),
    'step_human_edit(prev output -> next input, overlap)': dict(step_edit),
    'first_output_vs_final_output(overlap)': dict(first_vs_final),
    'examples': chain_ex,
}
with open(args.out + '/chains.jsonl', 'w') as fh:
    for c in multi:
        fh.write(json.dumps([dict(id=i, t=ids[i]['t'], undone=ids[i]['undone'], inp=ids[i]['inp'], out=ids[i]['out']) for i in c]) + '\n')

# chain-final linkage to sent prompts (agent apps)
fin_linked = collections.Counter()
linked_ids = {l['event_id'] for l in links}
for c in multi:
    a = ids[c[0]]['app']
    if a not in AGENT_APPS: continue
    fin_linked['chains_agent_apps'] += 1
    if c[-1] in linked_ids: fin_linked['final_linked_to_sent_prompt'] += 1
    if any(i in linked_ids for i in c[:-1]): fin_linked['an_intermediate_linked(should be rare)'] += 1
summary['spell_chains']['agent_app_chain_final_linkage'] = dict(fin_linked)

# ---------------- mail / browser destinations ----------------
dest = collections.defaultdict(collections.Counter)
hist_by_app = collections.defaultdict(list)
for e in events:
    if e['kind'] == 'dict': hist_by_app[e['app']].append(e)
for e in events:
    if e['app'] not in ('com.google.Chrome', 'com.microsoft.Outlook'): continue
    if e['kind'] == 'dict':
        host = e.get('url') or '(none)'
    else:  # Polish has no url: borrow the host of the nearest dictation in the same app within 10 min
        near = [x for x in hist_by_app.get(e['app'], []) if abs(x['t'] - e['t']) <= 600]
        host = 'polish~' + (min(near, key=lambda x: abs(x['t'] - e['t']))['url'] if near else '(no nearby dictation)')
    dest[f"{e['kind']}:{e['app']}"][host] += 1
summary['browser_mail_destinations'] = {k: dict(v.most_common(15)) for k, v in dest.items()}

with open(args.out + '/links.jsonl', 'w') as fh:
    for l in links: fh.write(json.dumps(l) + '\n')
with open(args.out + '/summary.json', 'w') as fh: json.dump(summary, fh, indent=1)
print(json.dumps(summary, indent=1))
