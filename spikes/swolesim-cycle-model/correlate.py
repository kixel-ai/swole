import json,sys,math,statistics as st
def load(d):
    s=json.load(open(d+'/sim.json'))['benchmarks']; b=json.load(open(d+'/bench.json'))['benchmarks']
    rows={}
    for k in s:
        if k not in b or 'head' not in s[k] or 'head' not in b[k]: continue
        h=s[k]['head'];n=b[k]['head']
        if 'cycles:u' not in n: continue
        g=lambda m,x:m[x]['value']
        rows[k]=dict(ir=g(h,'instructions'),kc=g(h,'estimated cycles'),cy=g(h,'microarch cycles'),ni=g(n,'instructions:u'),nc=g(n,'cycles:u'),
          miss=g(h,'LL read misses')+g(h,'LL write misses')+g(h,'LL instruction misses'),mp=g(h,'conditional mispredicts')+g(h,'indirect mispredicts'))
    return rows
def rank(x):
    o=sorted(range(len(x)),key=lambda i:x[i]); r=[0]*len(x); i=0
    while i<len(o):
        j=i
        while j+1<len(o) and x[o[j+1]]==x[o[i]]: j+=1
        for k in range(i,j+1): r[o[k]]=(i+j)/2
        i=j+1
    return r
def sp(a,b): return st.correlation(rank(a),rank(b))
def gate(r): return abs(r['ir']-r['ni'])<=max(50,0.02*r['ni'])
def stats(rows,label):
    ok=[r for r in rows if gate(r)]
    if len(ok)<3: print(label,'n',len(ok));return
    for e in('kc','cy'):
        lr=[math.log(r[e]/r['nc']) for r in ok]
        m=st.median(lr)
        print(f"{label:28} {e} n={len(ok)}/{len(rows)} median|err|={math.exp(st.median(map(abs,lr)))-1:7.1%} bias={math.exp(m):5.2f}x  scaled|err|={math.exp(st.median(abs(x-m) for x in lr))-1:6.1%} p90={math.exp(sorted(map(abs,lr))[int(.9*(len(lr)-1)+.5)])-1:6.0%} rho={sp([r[e] for r in ok],[r['nc'] for r in ok]):.3f} rhoCPI={sp([r[e]/r['ir'] for r in ok],[r['nc']/r['ni'] for r in ok]):.3f}")
if __name__=='__main__':
    al=[]
    for d in sys.argv[1:]:
        if d=='-q': continue
        rows=load(d); al+=rows.values()
        if '-q' not in sys.argv:
            print(d); print(f"{'bench':44} {'Ir':>10} {'nIr':>10} {'nCyc':>10} {'kc/n':>6} {'cy/n':>6} LLm mp")
            for k,r in rows.items(): print(f"{k.split('::',1)[1][-44:]:44} {r['ir']:10.0f} {r['ni']:10.0f} {r['nc']:10.0f} {r['kc']/r['nc']:6.2f} {r['cy']/r['nc']:6.2f} {r['miss']:.0f} {r['mp']:.0f} {'' if gate(r) else 'GATE'}")
        stats(list(rows.values()),d.split('/')[-1])
    if len(sys.argv)>2: stats(al,'all')
