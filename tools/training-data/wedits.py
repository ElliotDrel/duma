"""Classify how dictations were edited after pasting, from a JSON export of the Wispr Flow History table.
Usage: python3 -I tools/training-data/wedits.py HISTORY_EXPORT.json"""
import json, re, sys, collections, difflib, random
H=json.load(open(sys.argv[1],encoding='utf-8'))
print('rows',len(H))
W=lambda s: re.findall(r"[a-z0-9']+",(s or '').lower())
strip_html=lambda s: re.sub(r'<[^>]+>',' ',s or '')
apps=collections.Counter(h['app'] for h in H); print('apps',apps.most_common(16))
k=collections.Counter(); ex=collections.defaultdict(list); subs=collections.Counter(); words=0
fmtkind=collections.Counter()
for h in H:
    a,f,e=h.get('asrText'),h.get('formattedText'),h.get('editedText')
    if not a or not f: k['no asr/fmt']+=1; continue
    A,F=W(a),W(strip_html(f)); words+=len(A)
    # formatter behaviour
    if A==F: fmtkind['fmt: words identical to asr']+=1
    else:
        sm=difflib.SequenceMatcher(None,A,F,autojunk=False); ops=[o for o in sm.get_opcodes() if o[0]!='equal']
        if all(o[0]=='delete' for o in ops): fmtkind['fmt: deletions only (fillers/restarts)']+=1
        else: fmtkind['fmt: substitutions/insertions']+=1
    if not e or not e.strip(): k['no editedText']+=1; continue
    E=W(strip_html(e))
    if E==F: k['kept exactly (words)']+=1; continue
    sm=difflib.SequenceMatcher(None,F,E,autojunk=False); r=sm.ratio()
    blocks=sum(b.size for b in sm.get_matching_blocks())
    if blocks==len(F) and len(E)>len(F): k['kept, textbox has extra text around']+=1; continue
    if r<0.7: k['diverged (rewrote / different field)']+=1; continue
    ops=[o for o in sm.get_opcodes() if o[0]!='equal']
    nchg=sum(max(o[2]-o[1],o[4]-o[3]) for o in ops)
    if all(o[0]=='delete' for o in ops): k['EDIT: user deleted words']+=1; ex['del'].append(h)
    elif all(o[0]=='insert' for o in ops): k['EDIT: user inserted words']+=1; ex['ins'].append(h)
    elif nchg<=3: 
        k['EDIT: 1-3 word substitution']+=1; ex['sub'].append(h)
        for o in ops:
            if o[0]=='replace': subs[(' '.join(F[o[1]:o[2]]),' '.join(E[o[3]:o[4]]))]+=1
    else: k['EDIT: larger hand edit']+=1; ex['big'].append(h)
print('asr words',words)
for a,b in sorted(fmtkind.items()): print(' ',a,b)
for a,b in k.most_common(): print(' ',a,b)
print('top recurring substitutions (formatted -> what user typed):')
for (a,b),n in subs.most_common(25): print(f'   {n:3d}  {a!r} -> {b!r}')
print('distinct substitution pairs',len(subs),'recurring(>=2)',sum(1 for v in subs.values() if v>=2))
by=collections.Counter(h['app'] for kk in ('del','ins','sub','big') for h in ex[kk]); print('edit events by app',by.most_common(8))
