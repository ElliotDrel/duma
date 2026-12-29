"""Find Universal Spell Check re-check chains in its logs.
Usage: python3 -I tools/training-data/chains.py LOG_DIR  (the folder of spellcheck-YYYY-MM-DD.jsonl files)"""
import sys, json, glob, re, collections, difflib, datetime, random
recs=[]
for f in sorted(glob.glob(sys.argv[1]+'/spellcheck-*.jsonl')):
    for line in open(f,encoding='utf-8',errors='replace'):
        i=line.find(' spellcheck_detail ')
        if i<0: continue
        try: d=json.loads(line[i+19:])
        except Exception: continue
        ts=line.split(' ',1)[0]
        try: t=datetime.datetime.fromisoformat(re.sub(r'(\.\d{6})\d+',r'\1',ts))
        except Exception: continue
        recs.append((t,d))
recs.sort(key=lambda x:x[0])
print('records',len(recs), recs[0][0].date(), recs[-1][0].date())
st=collections.Counter(d.get('status') for t,d in recs); print('status',dict(st))
print('models',dict(collections.Counter(d.get('model') for t,d in recs)))
ok=[(t,d) for t,d in recs if d.get('status')=='success' and d.get('input_text') and d.get('output_text')]
print('success w/ text',len(ok),'changed',sum(1 for t,d in ok if d.get('text_changed')))
apps=collections.Counter((d.get('active_exe') or '').split('\\')[-1].lower() for t,d in ok); print('apps',apps.most_common(14))
words=lambda s: re.findall(r"\S+",s)
print('input words total',sum(len(words(d['input_text'])) for t,d in ok))
ln=[len(words(d['input_text'])) for t,d in ok]; ln.sort(); print('words p50/p90/max',ln[len(ln)//2],ln[int(len(ln)*.9)],ln[-1])
norm=lambda s: re.sub(r'\s+',' ',s).strip()
def sim(a,b):
    A,B=words(a.lower()),words(b.lower())
    if not A or not B: return 0
    return difflib.SequenceMatcher(None,A,B,autojunk=False).ratio()
def overlap(a,b):
    """fraction of shorter covered by matching blocks"""
    A,B=words(a.lower()),words(b.lower())
    if not A or not B: return 0
    m=sum(x.size for x in difflib.SequenceMatcher(None,A,B,autojunk=False).get_matching_blocks())
    return m/min(len(A),len(B))
# chain: link run j to latest earlier run i within W minutes, same app, where input_j overlaps output_i or input_i >= 0.6 of shorter (min 4 words)
for W in (10,30,120):
    parent={}
    for j,(t,d) in enumerate(ok):
        if len(words(d['input_text']))<4: continue
        i=j-1
        while i>=0 and (t-ok[i][0]).total_seconds()<=W*60:
            pd=ok[i][1]
            if pd.get('active_exe')==d.get('active_exe') and len(words(pd['input_text']))>=4:
                if max(overlap(d['input_text'],pd['output_text']),overlap(d['input_text'],pd['input_text']))>=0.6:
                    parent[j]=i; break
            i-=1
    children=collections.defaultdict(list)
    for j,i in parent.items(): children[i].append(j)
    roots=[j for j in range(len(ok)) if j not in parent and j in children]
    def chain(r):
        out=[r]; 
        while children.get(out[-1]): out.append(max(children[out[-1]]))
        return out
    chains=[chain(r) for r in roots]
    print(f'\nwindow {W}m: runs in chains {len(parent)+len(roots)} / {len(ok)}; chains {len(chains)}; len dist',sorted(collections.Counter(min(len(c),6) for c in chains).items()))
    if W!=30: continue
    kinds=collections.Counter(); ex=[]
    for j,i in parent.items():
        a,b=ok[i][1],ok[j][1]
        if norm(b['input_text'])==norm(a['input_text']): kinds['A: same input re-run (undo, retry)']+=1
        elif norm(b['input_text'])==norm(a['output_text']): kinds['B: output re-checked unchanged']+=1
        else:
            so,si=sim(b['input_text'],a['output_text']),sim(b['input_text'],a['input_text'])
            lw=len(words(b['input_text']))/max(1,len(words(a['output_text'])))
            if so>=si and lw>1.25: kinds['C: kept output, added text']+=1
            elif so>=si: kinds['D: kept output, hand-tweaked']+=1; ex.append((a,b))
            else: kinds['E: undid, edited input, re-ran']+=1; ex.append((a,b))
    print(dict(kinds))
    # human signal: within chain, final output vs first output on same-size text
    diff=0; same=0
    for c in chains:
        f,l=ok[c[0]][1],ok[c[-1]][1]
        if 0.8<len(words(l['output_text']))/max(1,len(words(f['output_text'])))<1.25:
            if norm(f['output_text'])!=norm(l['output_text']): diff+=1
            else: same+=1
    print('chains w/ comparable length: final output differs from first output:',diff,'same:',same)
    random.seed(1)
    for a,b in random.sample([e for e in ex if 6<len(words(e[0]['input_text']))<28],min(4,len(ex))):
        print('\n  run1 IN :',a['input_text'][:200].replace('\n',' / '),'\n  run1 OUT:',a['output_text'][:200].replace('\n',' / '),'\n  run2 IN :',b['input_text'][:200].replace('\n',' / '),'\n  run2 OUT:',b['output_text'][:200].replace('\n',' / '))
