#!/usr/bin/env python3
"""Print a seeded sample of labelled events for manual precision review (local terminal only).
Usage: python3 -I tools/training-data/review_sample.py ROOT [label] [n_per_group] [seed] [group_field...]"""
import json, sys, random, collections, difflib, re
root = sys.argv[1]
label = sys.argv[2] if len(sys.argv) > 2 else 'corrected'
k = int(sys.argv[3]) if len(sys.argv) > 3 else 5
seed = int(sys.argv[4]) if len(sys.argv) > 4 else 1
keys = sys.argv[5:] or ['source', 'final_source']
g = collections.defaultdict(list)
for line in open(root + '/work/events/events.jsonl', encoding='utf-8'):
    e = json.loads(line)
    if e['label'] == label: g[tuple(e[x] for x in keys)].append(e)
rnd = random.Random(seed)
W = lambda s: re.findall(r"\S+", s or '')
for key in sorted(g, key=str):
    for e in rnd.sample(g[key], min(k, len(g[key]))):
        a, b = W(e['model_output']), W(e['final'])
        ops = [o for o in difflib.SequenceMatcher(None, a, b, autojunk=False).get_opcodes() if o[0] != 'equal']
        d = '; '.join(f"{' '.join(a[i1:i2])[:60]!r}->{' '.join(b[j1:j2])[:60]!r}" for _, i1, i2, j1, j2 in ops[:4])
        print(f"## {key} {e['id'][-8:]} app={e['app']} dc={e['diff_class']} cov={e['signals'].get('sent_prompt',{}).get('coverage')} words={len(a)}")
        print('   OUT:', ' '.join(a)[:260]); print('   FIN:', ' '.join(b)[:260]); print('   DIFF:', d[:400])
