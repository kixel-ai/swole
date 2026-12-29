"""Check measurement digests and compute the tables from the archived samples."""
import json
import sys
from pathlib import Path
from statistics import median, mean
root = Path(sys.argv[1]) if len(sys.argv)>1 else Path(__file__).parent/'results'
def load(file):
    return [json.loads(s) for s in (root/(file+'.jsonl')).read_text().splitlines()]
def stamps(ph):
    return {k:list(map(int,values)) for k,*values in (v.split() for v in ph.split('\t')[2:])}
def stats(v):
    return f'{median(v):.3f} ({min(v):.3f}–{max(v):.3f})'
ref={}
for r in load('dataset0'):
    if r['variant']=='ref':ref.setdefault(r['target'],r)
assert sum(r['n'] for r in ref.values())==118
for r in load('dataset0')+load('trace2')+load('walk')+load('phases'):
    b=ref[r['target']]
    assert b['fingerprint']==r['fingerprint']
    if not r['subset']:assert b['api']==r['api']
    for field in ['raw','per_case']:
        if field in r:
            assert len(r[field])==r['n'] and r[field].items()<=b[field].items()
for r in load('trace0'):
    assert r['raw']==ref['fixture']['raw']
    assert r['fingerprint']==ref['fixture']['fingerprint']
    assert r['api']==load('trace0')[0]['api']
for r in load('edge-controls'):
    assert not any(r['changed'].values())
print('Verified 118 single-threaded cases, v4 fixture dumps and edge controls')
for target in ['fixture','codec','sha2','rustls']:
    runs=[r for r in load('phases') if r['target']==target]
    assert len(runs)==5
    ss=[stamps(p) for r in runs for p in r['phases']]
    print(target,'median cumulative ms / blocks',*[f'{median(s[k][0] for s in ss)/1e6:.1f}/{median(s[k][1] for s in ss):.0f}' for k in ['barrier','setup','start','stop','done']])
    print('mean summed ms per run',*[round(sum(s[b][0]-(s[a][0] if a else 0) for s in ss)/5e6) for a,b in [(None,'barrier'),('barrier','start'),('start','stop'),('stop','done')]])
    print('baseline peak KiB',max(s['rss'][0] for s in ss))
    for j in [1,4]:
        data=load('parallel' if target=='rustls' and j==4 and (root/'parallel.jsonl').exists() else 'dataset2')
        rows=[r for r in data if r['target']==target and r['jobs']==j]
        assert len(rows)==12
        assert all(r['api']==ref[target]['api'] for r in rows)
        walls=[[r['wall']/1e9 for r in rows if r['variant']==v] for v in ['ref','fork']]
        print('jobs',j,*map(stats,walls),f'{median(walls[0])/median(walls[1]):.2f}x','peak KiB',*[max(int(r['rss'][0][i]) for r in rows if r['rss']) for i in [0,1]])
for variant in ['v4','barrier']:
    print(variant, stats([r['wall']/1e9 for r in load('trace1') if r['variant']==variant]))
for variant in ['ref','enter','pack','mru']:
    rows=[r for r in load('walk') if r['variant']==variant]
    ss=[stamps(r['phases'][0]) for r in rows]
    assert len(ss)==6
    print(variant,stats([r['wall']/1e9 for r in rows]),stats([(s['stop'][2]-s['start'][2])/1e9 for s in ss]),max(s['rss'][0] for s in ss))
