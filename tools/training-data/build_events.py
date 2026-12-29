#!/usr/bin/env python3
"""Build one labelled event table of every spell-check and dictation event, from raw/ only.

Usage: python3 -I tools/training-data/build_events.py --root DIR [--no-null-control]
Writes work/events/events.jsonl (one event per line, private text) and work/events/summary.json.
Read-only on every input; sqlite opened with immutable=1. Deterministic for a fixed raw/ + local stores.
"""
import argparse, bisect, collections, difflib, glob, hashlib, html, json, os, re, sqlite3, sys, tarfile, time
from datetime import datetime, timezone
from zoneinfo import ZoneInfo

T0 = time.time()
ap = argparse.ArgumentParser()
ap.add_argument('--root', required=True, help='private data folder holding raw/; outputs go to its work/events/')
ap.add_argument('--link-window-min', type=float, default=10)
ap.add_argument('--chain-window-min', type=float, default=30)
ap.add_argument('--no-null-control', action='store_true')
ap.add_argument('--no-local-stores', action='store_true', help='skip ~/.codex and ~/.claude on this Mac')
args = ap.parse_args()
ROOT = args.root
RAW = os.path.join(ROOT, 'raw')
OUT = os.path.join(ROOT, 'work', 'events')
os.makedirs(OUT, exist_ok=True)
HOME = os.path.expanduser('~')
LAPTOP_TZ = ZoneInfo('America/Indiana/Indianapolis')  # AHK-era logs carry naive local timestamps
GOLD_LINK_COV = 0.8     # a sent-prompt link below this coverage never yields a 'corrected' label
CONTENT_ADD_WORDS = 2   # an edit region growing by this many words (or the span by 3) is new content, not a correction
SPLIT_TS = datetime(2026, 11, 10, tzinfo=timezone.utc).timestamp()
summary = {'inputs': {}, 'skipped': collections.Counter()}


# ---------------- io helpers ----------------
def ro(path):
    c = sqlite3.connect(f'file:{path}?immutable=1', uri=True)
    c.execute('select 1 from sqlite_master limit 1')
    return c


def cols(c, table):
    return {r[1] for r in c.execute(f'pragma table_info({table})')}


def ts(s, naive_tz=timezone.utc):
    if s is None or s == '': return None
    if isinstance(s, (int, float)): return s / 1000 if s > 1e11 else float(s)
    s = s.strip().replace(' +00:00', '+00:00').replace('Z', '+00:00')
    s = re.sub(r'(\.\d{6})\d+', r'\1', s)
    if 'T' not in s: s = s.replace(' ', 'T', 1)
    d = datetime.fromisoformat(s)
    if d.tzinfo is None: d = d.replace(tzinfo=naive_tz)
    return d.timestamp()


def iso(t):
    return datetime.fromtimestamp(t, timezone.utc).isoformat(timespec='milliseconds').replace('+00:00', 'Z')


def nz(v):
    return None if v is None or v == '' else v


# ---------------- text ----------------
TOK = re.compile(r"[A-Za-z0-9]+(?:['’][A-Za-z]+)?|[^\sA-Za-z0-9]")
QUOTES = str.maketrans({'’': "'", '‘': "'", '“': '"', '”': '"', '—': '-', '–': '-'})
CITE = re.compile(r'\[[^\]]*\]\(t3-citation://[^)]*\)')
HTML_TAG = re.compile(r'</?(?:ul|ol|li|p|br|b|i|s|strong|em|u|div|span)\b[^>]*>', re.I)


class Text:
    """Tokens with character offsets into the source string."""
    __slots__ = ('s', 'tk', 'low', 'off', 'lowset')

    def __init__(self, s):
        self.s = s or ''
        ms = list(TOK.finditer(self.s.translate(QUOTES)))
        self.tk = [m.group() for m in ms]
        self.low = [t.lower() for t in self.tk]
        self.off = [(m.start(), m.end()) for m in ms]
        self.lowset = None

    def words(self):
        return [t for t in self.low if t[0].isalnum()]

    def slice(self, b0, b1):
        return self.s[self.off[b0][0]:self.off[b1 - 1][1]] if b1 > b0 else ''


def html_to_text(s):
    if not s or not HTML_TAG.search(s): return s
    out, stack = [], []
    pos = 0
    for m in HTML_TAG.finditer(s):
        out.append(html.unescape(s[pos:m.start()])); pos = m.end()
        tag = re.match(r'</?(\w+)', m.group()).group(1).lower(); closing = m.group().startswith('</')
        if tag in ('ul', 'ol'):
            if closing:
                if stack: stack.pop()
                out.append('\n')
            else:
                stack.append([tag, 0]); out.append('\n')
        elif tag == 'li' and not closing:
            if stack and stack[-1][0] == 'ol':
                stack[-1][1] += 1; out.append(f'\n{stack[-1][1]}. ')
            else:
                out.append('\n- ')
        elif tag in ('br',) or (tag in ('p', 'div') and closing):
            out.append('\n')
    out.append(html.unescape(s[pos:]))
    t = ''.join(out)
    t = re.sub(r'[ \t]+\n', '\n', t)
    return re.sub(r'\n{3,}', '\n\n', t).strip()


def ws(s):
    return re.sub(r'\s+', ' ', s or '').strip()


def align(ev, tgt):
    """Best sub-span of tgt (lowercased tokens) matching ev. Returns (coverage, a0, a1, b0, b1)."""
    n = len(ev)
    if not n or not tgt: return 0, 0, 0, 0, 0
    sm = difflib.SequenceMatcher(None, ev, tgt, autojunk=False)
    blocks = [b for b in sm.get_matching_blocks() if b.size]
    best = (0, 0, 0, 0, 0)
    for i in range(len(blocks)):
        m = 0
        for j in range(i, len(blocks)):
            m += blocks[j].size
            b0, b1 = blocks[i].b, blocks[j].b + blocks[j].size
            if b1 - b0 > 1.6 * n + 8: break
            if m > best[0]: best = (m, blocks[i].a, blocks[j].a + blocks[j].size, b0, b1)
    return best[0] / n, best[1], best[2], best[3], best[4]


def edge_words(ev, a0, a1):
    """Word tokens of the event left unmatched before/after the aligned run (edited or deleted, unknowable)."""
    return sum(1 for t in ev.tk[:a0] + ev.tk[a1:] if t[0].isalnum())


def word_ops(a_tk, b_tk):
    aw = [t for t in a_tk if t[0].isalnum()]; bw = [t for t in b_tk if t[0].isalnum()]
    sm = difflib.SequenceMatcher(None, [x.lower() for x in aw], [x.lower() for x in bw], autojunk=False)
    return aw, bw, [o for o in sm.get_opcodes() if o[0] != 'equal']


def diff_class(model, final):
    """(diff_class, length_guard, substitution pairs)."""
    if ws(model) == ws(final): return 'identical', False, []
    m, f = Text(model), Text(final)
    aw, bw, ops = word_ops(m.tk, f.tk)
    if not ops: return 'case_punct', False, []
    lr = len(bw) / max(len(aw), 1)
    changed = sum(max(i2 - i1, j2 - j1) for _, i1, i2, j1, j2 in ops)
    pairs = [(' '.join(aw[i1:i2]), ' '.join(bw[j1:j2])) for op, i1, i2, j1, j2 in ops if op == 'replace']
    if lr > 2 or lr < 0.5: return 'large', True, pairs
    if changed <= 2: return 'words_1_2', False, pairs
    if changed <= max(3, 0.2 * len(aw)): return 'moderate', False, pairs
    return 'large', False, pairs


def ratio(a, b):
    return difflib.SequenceMatcher(None, a, b, autojunk=False).ratio()


# ---------------- apps ----------------
AGENT_HOSTS = ('chatgpt.com', 'chat.openai.com', 'claude.ai', 'gemini.google.com', 'aistudio.google.com', 'perplexity.ai',
               'grok.com', 'chat.deepseek.com', 'poe.com', 't3.chat', 'meta.ai', 'copilot.microsoft.com', 'v0.dev',
               'lovable.dev', 'bolt.new', 'notebooklm.google.com', 'chat.mistral.ai')
MSG_HOSTS = ('mail.google.com', 'outlook.', 'discord.com', 'slack.com', 'web.whatsapp.com', 'messenger.com',
             'web.telegram.org', 'messages.google.com', 'linkedin.com/messaging')
DOC_HOSTS = ('docs.google.com', 'notion.so', 'notion.site', 'icloud.com/notes', 'onedrive.live.com', 'word.')
TASK_HOSTS = ('akiflow.com',)
APP_MAP = [  # (regex on raw app id, short name, class)
    (r'^t3 code|com\.t3tools\.t3code', 't3code', 'agent_llm'),
    (r'^chatgpt$|com\.openai\.chat', 'chatgpt', 'agent_llm'),
    (r'^claude$|com\.anthropic\.claudefordesktop', 'claude', 'agent_llm'),
    (r'^codex$|com\.openai\.codex', 'codex', 'agent_llm'),
    (r'^cursor$|com\.todesktop.*cursor', 'cursor', 'agent_llm'),
    (r'^code$|com\.microsoft\.vscode', 'vscode', 'agent_llm'),
    (r'^windowsterminal$|com\.apple\.terminal|com\.googlecode\.iterm2|com\.mitchellh\.ghostty', 'terminal', 'agent_llm'),
    (r'^antigravity$', 'antigravity', 'agent_llm'),
    (r'^akiflow$|com\.akiflow\.akiflow', 'akiflow', 'tasks'),
    (r'^slack$|com\.tinyspeck\.slackmacgap', 'slack', 'message'),
    (r'^discord$|com\.hnc\.discord', 'discord', 'message'),
    (r'^telegram$|telegram', 'telegram', 'message'),
    (r'^whatsapp$|whatsapp', 'whatsapp', 'message'),
    (r'com\.apple\.mobilesms|^messages$', 'imessage', 'message'),
    (r'^olk$|^outlook$|com\.microsoft\.outlook', 'outlook', 'message'),
    (r'inc\.net\.avec', 'avec_mail', 'message'),
    (r'com\.apple\.mail', 'apple_mail', 'message'),
    (r'^notepad$', 'notepad', 'docs'),
    (r'^winword$|com\.microsoft\.word', 'word', 'docs'),
    (r'com\.apple\.notes', 'notes', 'docs'),
    (r'com\.apple\.textedit', 'textedit', 'docs'),
    (r'^marktext$', 'marktext', 'docs'),
    (r'^granola$|granola', 'granola', 'docs'),
    (r'^chrome$|com\.google\.chrome', 'chrome', None),
]


def norm_app(raw):
    a = (raw or '').strip()
    a = re.split(r'[\\/]', a)[-1]
    a = re.sub(r'\.exe$', '', a, flags=re.I)
    if not a: return 'unknown', 'unknown'
    for rx, name, cls in APP_MAP:
        if re.search(rx, a, re.I): return name, cls
    return a.lower(), 'other'


def host_class(url):
    u = (url or '').lower()
    if not u or u == 'unknown': return None
    for hs, cls in ((AGENT_HOSTS, 'agent_llm'), (TASK_HOSTS, 'tasks'), (MSG_HOSTS, 'message'), (DOC_HOSTS, 'docs')):
        if any(h in u for h in hs): return cls
    return 'other'


TITLE_RULES = [(r'chatgpt|claude|gemini|perplexity|grok|ai studio', 'agent_llm'), (r'akiflow', 'tasks'),
               (r'outlook|gmail|discord|slack|whatsapp|messenger|messaging \| linkedin', 'message'),
               (r'google docs|notion|icloud notes', 'docs')]


def title_class(title):
    t = (title or '').lower()
    if not t: return None
    for rx, cls in TITLE_RULES:
        if re.search(rx, t): return cls
    return 'other'


# ---------------- load events ----------------
events = []


def add_event(**e):
    e.setdefault('signals', {})
    events.append(e)


def is_spell_prompt(name):
    return bool(re.search(r'universal\s*spell\s*-?\s*check', name or '', re.I))


def load_wispr_sqlite(path, machine):
    c = ro(path)
    hc = cols(c, 'History')
    want = ['transcriptEntityId', 'asrText', 'formattedText', 'pastedText', 'editedText', 'timestamp', 'app', 'url',
            'status', 'hasRevertedAI', 'numWordsCorrected', 'editDistanceToDictated', 'beforeText']
    sel = ', '.join(x if x in hc else 'NULL' for x in want)
    n = 0
    for r in c.execute(f'select {sel}, audio is not null from History'):
        d = dict(zip(want + ['has_audio'], r))
        n += 1
        add_wispr_dictation(d, machine, bool(d['has_audio']))
    pc = cols(c, 'Polish')
    pw = ['id', 'createdAt', 'app', 'promptName', 'instruction', 'polishInitialText', 'polishedText', 'polishUndone', 'usedProvider', 'status']
    m = 0
    for r in c.execute(f"select {', '.join(x if x in pc else 'NULL' for x in pw)} from Polish"):
        add_wispr_polish(dict(zip(pw, r)), machine); m += 1
    summary['inputs'][f'{machine}:wispr_sqlite'] = {'path': os.path.relpath(path, ROOT), 'history_rows': n, 'polish_rows': m}


SKIP_DICT_STATUS = {'dismissed', 'empty', 'no_audio', 'error', 'processing'}


def add_wispr_dictation(d, machine, has_audio):
    st = d.get('status')
    asr = nz(d.get('asrText')); fmt = nz(d.get('formattedText')); pasted = nz(d.get('pastedText'))
    if st in SKIP_DICT_STATUS or not asr or not (pasted or fmt):
        summary['skipped'][f'{machine}:wispr_dictation:status={st}' + ('' if asr else ':no_asr')] += 1; return
    app, cls = norm_app(d.get('app'))
    url = nz(d.get('url'))
    basis = 'app'
    if app == 'chrome':
        cls = host_class(url) or 'unknown'; basis = 'url' if host_class(url) else 'no_url'
    sig = {}
    for k in ('hasRevertedAI', 'numWordsCorrected', 'editDistanceToDictated'):
        v = d.get(k)
        if v not in (None, 'None', ''): sig[k] = v
    add_event(id=f'{machine}:wd:{d.get("transcriptEntityId") or d.get("id")}', source='wispr_dictation', machine=machine, t=ts(d['timestamp']),
              app=app, app_class=cls, app_class_basis=basis, url=url, task='dictation', input=asr,
              model_output=pasted or html_to_text(fmt), model='wispr', has_audio=has_audio,
              context=(nz(d.get('beforeText')) or None), edited_text=nz(d.get('editedText')), signals=sig,
              raw_app=d.get('app'))


def add_wispr_polish(d, machine):
    st = d.get('status')
    if st not in ('succeeded', 'no_changes') or not nz(d.get('polishInitialText')):
        summary['skipped'][f'{machine}:wispr_polish:status={st}'] += 1; return
    name = d.get('promptName')
    task = 'spellcheck' if is_spell_prompt(name) else 'other_polish'
    app, cls = norm_app(d.get('app'))
    try: prov = json.loads(d.get('usedProvider') or 'null') or {}
    except ValueError: prov = {}
    model = f"{prov.get('kind')}:{prov.get('model')}" if prov else None
    out = html_to_text(nz(d.get('polishedText'))) or (d['polishInitialText'] if st == 'no_changes' else None)
    if out is None:
        summary['skipped'][f'{machine}:wispr_polish:no_output'] += 1; return
    undone = str(d.get('polishUndone')) in ('1', 'True', 'true')
    add_event(id=f'{machine}:wp:{d["id"]}', source='wispr_polish', machine=machine, t=ts(d['createdAt']), app=app,
              app_class=cls, app_class_basis='app', url=None, task=task, input=html_to_text(d['polishInitialText']), model_output=out,
              model=model, has_audio=False, context=None, signals={'undone': undone, 'prompt_name': name},
              raw_app=d.get('app'))


def load_wispr_json(hpath, ppath, machine):
    H = json.load(open(hpath, encoding='utf-8'))
    for d in H:
        add_wispr_dictation(d, machine, str(d.get('hasAudio')) == '1')
    P = json.load(open(ppath, encoding='utf-8')) if os.path.exists(ppath) else []
    for d in P: add_wispr_polish(d, machine)
    summary['inputs'][f'{machine}:wispr_json'] = {'history_rows': len(H), 'polish_rows': len(P)}


def wispr_db_ok(path):
    try:
        return ro(path).execute('pragma quick_check').fetchone()[0] == 'ok'
    except sqlite3.Error:
        return False


# mac + laptop Wispr
for machine in sorted(os.listdir(RAW)):
    db = os.path.join(RAW, machine, 'wispr_flow.sqlite')
    hj = os.path.join(RAW, machine, 'wispr_history_export.json')
    if os.path.exists(db) and wispr_db_ok(db):
        load_wispr_sqlite(db, machine)
    elif os.path.exists(hj):
        if os.path.exists(db): summary['inputs'][f'{machine}:wispr_sqlite_failed_quick_check'] = True
        load_wispr_json(hj, os.path.join(RAW, machine, 'wispr_polish_export.json'), machine)

# Universal Spell Check logs (+ older AHK-era logs, directory or tar; deduped by timestamp+input)
usc_seen = set()
usc_stats = collections.Counter()
LINE_PREFIX = re.compile(r'^(\S+)\s')


def usc_record(line, origin):
    i = line.find(' spellcheck_detail ')
    if i >= 0:
        js, tstr = line[i + 19:], line.split(' ', 1)[0]
    elif line.lstrip().startswith('{'):
        js, tstr = line, None
    else:
        return
    try: d = json.loads(js)
    except ValueError: return
    if not isinstance(d, dict) or 'input_text' not in d: return
    usc_stats[f'{origin}:records'] += 1
    if str(d.get('status', '')).lower() != 'success' or not d.get('input_text') or d.get('output_text') is None:
        usc_stats[f'{origin}:status={d.get("status")}'] += 1; return
    d = {k: (None if v == 'None' else v) for k, v in d.items()}  # AHK-era converted logs stringify nulls
    naive = tstr is None
    tstr = tstr or d.get('timestamp') or d.get('ts') or d.get('time')
    try: t = ts(tstr, LAPTOP_TZ if naive else timezone.utc)
    except (ValueError, TypeError): t = None
    if t is None: usc_stats[f'{origin}:no_timestamp'] += 1; return
    key = (round(t, 3), d['input_text'])
    if key in usc_seen: usc_stats[f'{origin}:duplicate'] += 1; return
    usc_seen.add(key)
    app, cls = norm_app(d.get('active_exe') or d.get('app') or d.get('process'))
    basis = 'app'
    if app == 'chrome':
        tc = title_class(d.get('active_app'))
        cls = tc or 'unknown'; basis = 'window_title' if tc else 'no_title'
    rid = d.get('run_id') or hashlib.sha1(f'{tstr}|{d["input_text"]}'.encode()).hexdigest()[:16]
    pl = d.get('prompt_leak')
    add_event(id=f'laptop:usc:{rid}', source='usc', machine='laptop', t=t, app=app, app_class=cls, app_class_basis=basis,
              url=None, task='spellcheck', input=d['input_text'], model_output=d['output_text'], model=d.get('model'),
              has_audio=False, context=None,
              signals={'text_changed': d.get('text_changed'), 'log_origin': origin,
                       **({'ts_assumed_tz': 'America/Indiana/Indianapolis'} if naive else {}),
                       **({'prompt_leak': True} if isinstance(pl, dict) and pl.get('triggered') or pl is True else {})},
              raw_app=d.get('active_exe'))
    usc_stats[f'{origin}:kept'] += 1


for f in sorted(glob.glob(os.path.join(RAW, 'laptop', 'usc-logs', '*.jsonl'))):
    for line in open(f, encoding='utf-8', errors='replace'): usc_record(line, 'usc-logs')
for f in sorted(glob.glob(os.path.join(RAW, 'laptop', 'ahk-logs', '**', '*.json*'), recursive=True)):
    if 'bench' in f: continue
    for line in open(f, encoding='utf-8', errors='replace'): usc_record(line, 'ahk-logs')
for tf in sorted(glob.glob(os.path.join(RAW, 'laptop', 'ahk*logs*.tar'))):
    try:
        with tarfile.open(tf, 'r|*') as t:
            for m in t:
                if not m.isfile() or 'bench' in m.name or not re.search(r'\.jsonl?$|\.log$', m.name): continue
                fh = t.extractfile(m)
                for raw in fh: usc_record(raw.decode('utf-8', 'replace'), 'ahk-tar')
    except (tarfile.TarError, EOFError, OSError) as ex:
        usc_stats['ahk-tar:read_error(truncated?)'] += 1
summary['inputs']['laptop:usc'] = dict(sorted(usc_stats.items()))

# Polish rows on chrome have no url: borrow the nearest same-machine chrome dictation's url class within 10 min
chrome_dict = collections.defaultdict(list)
for e in events:
    if e['source'] == 'wispr_dictation' and e['app'] == 'chrome' and e['app_class_basis'] == 'url':
        chrome_dict[e['machine']].append((e['t'], e['app_class']))
for v in chrome_dict.values(): v.sort()
for e in events:
    if e['source'] == 'wispr_polish' and e['app'] == 'chrome':
        lst = chrome_dict.get(e['machine'], []); i = bisect.bisect_left(lst, (e['t'],))
        near = [x for x in lst[max(0, i - 1):i + 1] if abs(x[0] - e['t']) <= 600]
        if near:
            e['app_class'] = min(near, key=lambda x: abs(x[0] - e['t']))[1]; e['app_class_basis'] = 'nearby_dictation_url'
        else:
            e['app_class'] = 'unknown'; e['app_class_basis'] = 'no_url'

events.sort(key=lambda e: (e['t'], e['id']))
summary['skipped'] = dict(sorted(summary['skipped'].items()))

# ---------------- prompts actually sent ----------------
prompts = []
store_stats = {}


def add_store(name, machine, rows):
    rows = [r for r in rows if r['text'] and r['text'].strip() and r['t']]
    for r in rows: r['machine'] = machine; r['store'] = name
    prompts.extend(rows)
    tt = [r['t'] for r in rows]
    store_stats[name] = {'user_prompts': len(rows), 'from': iso(min(tt)) if tt else None, 'to': iso(max(tt)) if tt else None}


T3_SQL = ("select created_at, json_extract(payload_json,'$.text') from orchestration_v2_projection_messages "
          "where role='user' and coalesce(json_extract(payload_json,'$.createdBy'),'user')='user'")
for machine in sorted(os.listdir(RAW)):
    for p in sorted(glob.glob(os.path.join(RAW, machine, 't3_*.sqlite'))):
        add_store(f'{machine}:{os.path.basename(p)}', machine, [dict(t=ts(r[0]), text=r[1]) for r in ro(p).execute(T3_SQL)])


def load_codex(hist, state, name, machine):
    st = ro(state)
    orig = {r[0]: (r[1] or '?', r[2] or '') for r in st.execute('select id, originator, source from threads')}
    rows = []
    for tid, ms, js in ro(hist).execute("select thread_id, created_at_ms, item_json from thread_items where item_type='userMessage'"):
        o, src = orig.get(tid, ('unknown', ''))
        if src.startswith('{') or o == 'T3 Code': continue  # subagents / duplicates of the T3 store
        d = json.loads(js)
        rows.append(dict(t=ms / 1000, text='\n'.join(p.get('text', '') for p in d.get('content', []) if p.get('type') == 'text')))
    add_store(name, machine, rows)


def load_claude(root, name, machine):
    rows = []
    for f in sorted(glob.glob(root + '/**/*.jsonl', recursive=True)):
        for line in open(f, errors='ignore'):
            try: d = json.loads(line)
            except ValueError: continue
            if d.get('type') != 'user' or d.get('isMeta') or d.get('isSidechain') or d.get('entrypoint') in ('t3-code', 'sdk-cli', 'sdk-py', 'sdk-ts'): continue
            if d.get('userType') not in (None, 'external'): continue
            ct = d.get('message', {}).get('content')
            if isinstance(ct, list):
                if any(isinstance(x, dict) and x.get('type') == 'tool_result' for x in ct): continue
                ct = '\n'.join(x.get('text', '') for x in ct if isinstance(x, dict) and x.get('type') == 'text')
            if not ct or ct.lstrip().startswith('<'): continue
            rows.append(dict(t=ts(d.get('timestamp')), text=ct))
    add_store(name, machine, rows)


for machine in sorted(os.listdir(RAW)):  # copies of other hosts' Codex / Claude Code stores, when they arrive
    h, s = os.path.join(RAW, machine, 'codex_thread_history_1.sqlite'), os.path.join(RAW, machine, 'codex_state_5.sqlite')
    if os.path.exists(h) and os.path.exists(s): load_codex(h, s, f'{machine}:codex', machine)
    cp = os.path.join(RAW, machine, 'claude-projects')
    if os.path.isdir(cp): load_claude(cp, f'{machine}:claude_code', machine)
if not args.no_local_stores:
    h, s = f'{HOME}/.codex/thread_history_1.sqlite', f'{HOME}/.codex/state_5.sqlite'
    if os.path.exists(h) and os.path.exists(s): load_codex(h, s, 'mac:~/.codex', 'mac')
    if os.path.isdir(f'{HOME}/.claude/projects'): load_claude(f'{HOME}/.claude/projects', 'mac:~/.claude/projects', 'mac')

# dedupe identical prompts stored by more than one host
seen = set(); dd = []
for p in sorted(prompts, key=lambda r: (r['t'], r['store'])):
    k = (round(p['t']), p['text'])
    if k in seen: continue
    seen.add(k); dd.append(p)
prompts = dd
PT = [p['t'] for p in prompts]
summary['prompt_stores'] = store_stats
summary['prompt_stores_total_deduped'] = len(prompts)
_pc = {}


def ptext(i):
    if i not in _pc:
        x = Text(re.sub(r'^\s*ultrathink:\s*', '', CITE.sub(' ', prompts[i]['text']), flags=re.I))
        x.lowset = set(x.low)
        _pc[i] = x
    return _pc[i]


WIN = args.link_window_min * 60


def best_link(t, ev, shift=0.0):
    """Best prompt sub-span sent 0..WIN after t (+shift). Returns dict or None."""
    if len(ev.words()) < 3: return None
    i0 = bisect.bisect_left(PT, t + shift); i1 = bisect.bisect_right(PT, t + shift + WIN)
    best = None
    need = 0.6 * len(ev.low)
    for i in range(i0, i1):
        p = ptext(i)
        if sum(1 for x in ev.low if x in p.lowset) < need: continue
        cov, a0, a1, b0, b1 = align(ev.low, p.low)
        if cov >= 0.6 and (best is None or cov > best[0] + 1e-9): best = (cov, i, a0, a1, b0, b1)
        if best and best[0] >= 0.999: break
    if not best: return None
    cov, i, a0, a1, b0, b1 = best
    return dict(cov=cov, pi=i, span=ptext(i).slice(b0, b1), edge_words=edge_words(ev, a0, a1), lag=prompts[i]['t'] - t - shift)


# ---------------- spell-check chains (chains.py logic, across USC + Polish, per machine/app) ----------------
def overlap_short(a, b):
    if not a or not b: return 0
    return sum(x.size for x in difflib.SequenceMatcher(None, a, b, autojunk=False).get_matching_blocks()) / min(len(a), len(b))


spells = [e for e in events if e['task'] == 'spellcheck']
for e in events: e['_in'] = Text(e['input']); e['_out'] = Text(e['model_output'])
by_app = collections.defaultdict(list)
for e in spells: by_app[(e['machine'], e['app'])].append(e)
parent = {}
for lst in by_app.values():
    for j, e in enumerate(lst):
        wi = e['_in'].words()
        if len(wi) < 4: continue
        for i in range(j - 1, -1, -1):
            pr = lst[i]
            if e['t'] - pr['t'] > args.chain_window_min * 60: break
            pi_w = pr['_in'].words()
            if len(pi_w) < 4: continue
            if max(overlap_short(wi, pr['_out'].words()), overlap_short(wi, pi_w)) >= 0.6:
                parent[e['id']] = pr['id']; break
ev_by_id = {e['id']: e for e in events}
children = collections.defaultdict(list)
for c, p in parent.items(): children[p].append(c)
chains = []
for e in spells:
    if e['id'] in parent or e['id'] not in children: continue
    ch = [e['id']]
    while children.get(ch[-1]): ch.append(max(children[ch[-1]], key=lambda c: (ev_by_id[c]['t'], c)))
    chains.append(ch)


def step_class(a, b):
    ai, ao, bi = ws(a['input']), ws(a['model_output']), ws(b['input'])
    if bi == ai: return 'A_same_input_rerun'
    if bi == ao: return 'B_output_rechecked_unchanged'
    bw = b['_in'].words()
    so, si = ratio(bw, a['_out'].words()), ratio(bw, a['_in'].words())
    if so >= si: return 'C_kept_output_added_text' if len(bw) / max(1, len(a['_out'].words())) > 1.25 else 'D_kept_output_hand_tweaked'
    return 'E_undid_edited_input_reran'


for ci, ch in enumerate(chains):
    for k, eid in enumerate(ch):
        s = ev_by_id[eid]['signals']
        s['chain'] = {'id': f'chain{ci}', 'pos': k, 'len': len(ch)}
        if k + 1 < len(ch): s['chain']['next_step'] = step_class(ev_by_id[eid], ev_by_id[ch[k + 1]])

# ---------------- link every event to the prompt actually sent ----------------
spell_ts = collections.defaultdict(list)
for e in spells: spell_ts[(e['machine'], e['app'])].append(e['t'])
for v in spell_ts.values(): v.sort()
for e in events:
    if e['task'] == 'other_polish': continue
    L = best_link(e['t'], e['_out'])
    via = 'model_output'
    if not L and e['task'] == 'spellcheck' and ws(e['input']) != ws(e['model_output']):
        L2 = best_link(e['t'], e['_in'])
        if L2 and L2['cov'] >= 0.9: L, via = L2, 'input'
    if L:
        p = prompts[L['pi']]
        sig = {'coverage': round(L['cov'], 3), 'lag_s': round(L['lag'], 1), 'store': p['store'], 'matched_via': via}
        if e['task'] == 'dictation':
            lst = spell_ts.get((e['machine'], e['app']), [])
            sig['spellcheck_between'] = bisect.bisect_right(lst, p['t']) > bisect.bisect_left(lst, e['t'])
        e['signals']['sent_prompt'] = sig
        e['_sent'] = L


# ---------------- finals and labels ----------------
def aligned(out, tgt, min_cov=0.6):
    """Span of tgt matching the event's text, without guessing past unmatched edges."""
    cov, a0, a1, b0, b1 = align(out.low, tgt.low)
    if cov < min_cov: return None
    return dict(span=tgt.slice(b0, b1), cov=cov, edge_words=edge_words(out, a0, a1))


def edited_final(e):
    """Span of Wispr's post-paste textbox snapshot that corresponds to the pasted text."""
    edt = e.get('edited_text')
    if not edt: return None, 'none'
    r = aligned(e['_out'], Text(html_to_text(edt)))
    if not r: return None, 'not_found'
    if ratio(e['_out'].words(), Text(r['span']).words()) < 0.7: return None, 'diverged'
    return r, 'ok'


def chain_final(e):
    """(final dict, how) from the next run of a re-check chain: that run's own best final, else its output."""
    c = e['signals'].get('chain')
    if not c or 'next_step' not in c: return None, None
    nxt = ev_by_id[children_sel[e['id']]]
    if c['next_step'] == 'A_same_input_rerun':
        return None, 'rerun_same_output' if ws(nxt['model_output']) == ws(e['model_output']) else 'rerun_rejected'
    nf = best_final(nxt)
    r = aligned(e['_out'], Text(nf['final']) if nf else nxt['_out'])
    if not r: return None, 'low_overlap'
    return r, 'next_run_final' if nf else 'next_run_output'


children_sel = {}
for ch in chains:
    for a, b in zip(ch, ch[1:]): children_sel[a] = b
_final_cache = {}


def best_final(e):
    """Highest-priority final for e: sent_prompt > chain_final > edited_text. Returns dict(final, src, cov, edge_words) or None."""
    if e['id'] in _final_cache: return _final_cache[e['id']]
    r = None
    if '_sent' in e:
        L = e['_sent']; r = dict(final=L['span'], src='sent_prompt', cov=L['cov'], edge_words=L['edge_words'])
    f, how = chain_final(e)
    if how: e['signals']['chain']['final_how'] = how
    if r is None and f: r = dict(final=f['span'], src='chain_final', cov=f['cov'], edge_words=f['edge_words'])
    if e['task'] == 'dictation':
        f2, st = edited_final(e)
        e['signals']['edited_text'] = st
        if r is None and f2: r = dict(final=f2['span'], src='edited_text', cov=f2['cov'], edge_words=f2['edge_words'])
    _final_cache[e['id']] = r
    return r


# process later events first so chain steps can read their successor's final
for e in sorted(events, key=lambda x: (-x['t'], x['id'])):
    if e['task'] != 'other_polish': best_final(e)


def label_event(e, bf):
    """(label, diff_class, reason)."""
    s = e['signals']
    if bf is None:
        if s.get('undone'): return 'rejected', None, 'undone_no_final'
        if s.get('chain', {}).get('final_how') == 'rerun_rejected': return 'rejected', None, 'identical_input_rerun'
        if str(s.get('hasRevertedAI')) == '1': return 'rejected', None, 'reverted_ai'
        return 'unknown', None, 'no_signal'
    final = bf['final']
    dc, guard, _ = diff_class(e['model_output'], final)
    if guard: s['length_guard'] = True
    if e['task'] == 'spellcheck' and ws(e['input']) != ws(e['model_output']) and dc not in ('identical', 'case_punct'):
        fw = Text(final).low
        if ratio(e['_in'].low, fw) > ratio(e['_out'].low, fw) + 0.02: return 'rejected', dc, 'final_closer_to_input'
    if bf['edge_words']: return 'unknown', dc, 'unmatched_edge_words'
    if dc == 'identical': return 'confirmed', dc, None
    if dc == 'case_punct': return 'confirmed_case_punct', dc, None
    if bf['src'] == 'sent_prompt' and bf['cov'] < GOLD_LINK_COV: return 'unknown', dc, 'low_link_coverage'
    if dc == 'large': return 'unknown', dc, 'length_guard' if guard else 'rewrite'
    _, _, ops = word_ops(e['_out'].tk, Text(final).tk)
    growth = [(j2 - j1) - (i2 - i1) for _, i1, i2, j1, j2 in ops]
    if max(growth) >= CONTENT_ADD_WORDS or sum(g for g in growth if g > 0) >= 3: return 'unknown', dc, 'added_content'
    return 'corrected', dc, None


for e in events:
    if e['task'] == 'other_polish':
        e.update(final=None, final_source=None, label='unknown', diff_class=None, label_reason='other_polish'); continue
    bf = _final_cache.get(e['id'])
    e['final'], e['final_source'] = (bf['final'], bf['src']) if bf else (None, None)
    if bf: e['signals']['final_coverage'] = round(bf['cov'], 3)
    if bf and bf['edge_words']: e['signals']['edge_unmatched_words'] = bf['edge_words']
    e['label'], e['diff_class'], e['label_reason'] = label_event(e, bf)
    if e['label'] == 'corrected' and e['task'] == 'dictation':
        aw, bw, ops = word_ops(e['_out'].tk, Text(e['final']).tk)
        if sum(max(i2 - i1, j2 - j1) for _, i1, i2, j1, j2 in ops) <= 3 and all(o[0] == 'replace' for o in ops):
            e['substitutions'] = [[' '.join(aw[i1:i2]), ' '.join(bw[j1:j2])] for _, i1, i2, j1, j2 in ops]

# ---------------- write ----------------
FIELDS = ['id', 'source', 'machine', 'ts', 'app', 'app_class', 'app_class_basis', 'url', 'task', 'input', 'model_output',
          'model', 'final', 'final_source', 'label', 'label_reason', 'diff_class', 'substitutions', 'signals', 'has_audio', 'context',
          'split', 'publishable_candidate']
with open(os.path.join(OUT, 'events.jsonl.tmp'), 'w', encoding='utf-8') as fh:
    for e in events:
        e['ts'] = iso(e['t'])
        e['split'] = 'train' if e['t'] < SPLIT_TS else 'test'
        e['publishable_candidate'] = e['app_class'] in ('agent_llm', 'tasks')
        e['context'] = e['context'][-500:] if e.get('context') else None
        fh.write(json.dumps({k: e.get(k) for k in FIELDS}, ensure_ascii=False) + '\n')
os.replace(os.path.join(OUT, 'events.jsonl.tmp'), os.path.join(OUT, 'events.jsonl'))

# ---------------- summary / checks ----------------
main = [e for e in events if e['task'] != 'other_polish']
cnt = collections.Counter((e['source'], e['machine'], e['task'], e['label'], e['app_class'], e['split']) for e in main)
summary['totals'] = {'events': len(events), 'main(excl other_polish)': len(main),
                     'other_polish': len(events) - len(main)}
summary['by_source_machine_task'] = dict(collections.Counter(f"{e['source']}|{e['machine']}|{e['task']}" for e in events))
summary['by_label'] = dict(collections.Counter(f"{e['source']}|{e['machine']}|{e['label']}" for e in main))
summary['label_reason'] = dict(collections.Counter(f"{e['source']}|{e['final_source']}|{e['label']}|{e['label_reason']}" for e in main))
summary['by_final_source'] = dict(collections.Counter(f"{e['source']}|{e['final_source']}|{e['label']}" for e in main))
summary['by_app_class'] = dict(collections.Counter(f"{e['app_class']}|{e['label']}" for e in main))
summary['by_split'] = dict(collections.Counter(f"{e['split']}|{e['task']}|{e['label']}" for e in main))
summary['crosstab'] = [dict(zip(('source', 'machine', 'task', 'label', 'app_class', 'split'), k), n=n) for k, n in sorted(cnt.items())]
summary['publishable'] = dict(collections.Counter(f"{e['task']}|{e['label']}|publishable={e['publishable_candidate']}"
                                                  for e in main if e['label'] in ('corrected', 'confirmed', 'confirmed_case_punct')))
summary['corrected_diff_class'] = dict(collections.Counter(f"{e['task']}|{e['final_source']}|{e['diff_class']}" for e in main if e['label'] == 'corrected'))
summary['dictation_corrected_with_spellcheck_between'] = sum(1 for e in main if e['label'] == 'corrected' and e['task'] == 'dictation'
                                                             and e['signals'].get('sent_prompt', {}).get('spellcheck_between'))
lr = collections.defaultdict(lambda: [0, 0])
for e in main:
    if len(e['_out'].words()) < 3: continue
    k = f"{e['machine']}|{e['source']}|{e['app']}"
    lr[k][0] += 1; lr[k][1] += 'sent_prompt' in e['signals']
summary['link_rate_by_app'] = {k: f'{l}/{n} ({100 * l / n:.1f}%)' for k, (n, l) in sorted(lr.items(), key=lambda x: -x[1][0]) if n >= 20}
if not args.no_null_control:
    nc = collections.defaultdict(lambda: [0, 0])
    for e in main:
        if len(e['_out'].words()) < 3: continue
        k = f"{e['machine']}|{e['source']}|{'agent_llm' if e['app_class'] == 'agent_llm' else 'non_agent'}"
        nc[k][0] += 1; nc[k][1] += best_link(e['t'], e['_out'], shift=86400) is not None
        nc[k + '|real'][0] += 1; nc[k + '|real'][1] += 'sent_prompt' in e['signals']
    summary['null_control_+1day'] = {k: f'{l}/{n} ({100 * l / n:.2f}%)' for k, (n, l) in sorted(nc.items())}
chain_steps = collections.Counter(ev_by_id[i]['signals']['chain'].get('next_step') for ch in chains for i in ch[:-1])
summary['spell_chains'] = {'chain_window_min': args.chain_window_min, 'chains': len(chains), 'runs_in_chains': sum(map(len, chains)),
                           'length_hist(6=6+)': dict(sorted(collections.Counter(min(len(c), 6) for c in chains).items())),
                           'step_classes': dict(chain_steps),
                           'final_how': dict(collections.Counter(e['signals']['chain'].get('final_how') for e in spells if 'chain' in e['signals']))}
subs = collections.Counter()
for e in main:
    for a, b in e.get('substitutions') or []: subs[(a, b)] += 1
summary['top_dictation_substitutions'] = [[a, b, n] for (a, b), n in subs.most_common(40)]
summary['edited_text_status'] = dict(collections.Counter(f"{e['machine']}|{e['signals'].get('edited_text')}" for e in main if e['task'] == 'dictation'))
gap = collections.defaultdict(lambda: collections.Counter())
for e in main:
    g = gap[f"{e['machine']}|{e['task']}|{e['app']}"]
    g['events'] += 1; g['final_known'] += e['final'] is not None; g['sent_prompt'] += 'sent_prompt' in e['signals']
    g['chrome_no_url_class'] += e['app'] == 'chrome' and e['app_class'] == 'unknown'
summary['coverage_by_app'] = {k: dict(v) for k, v in sorted(gap.items(), key=lambda x: -x[1]['events']) if v['events'] >= 30}
summary['runtime_s'] = round(time.time() - T0, 1)
with open(os.path.join(OUT, 'summary.json'), 'w') as fh: json.dump(summary, fh, indent=1, ensure_ascii=False, default=dict)
print(json.dumps({k: summary[k] for k in ('totals', 'by_label', 'publishable', 'runtime_s')}, indent=1))
