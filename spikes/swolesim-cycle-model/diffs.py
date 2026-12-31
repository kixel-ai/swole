import json,glob,math,sys,statistics as st
def L(p):
    try: return json.load(open(p))['benchmarks']
    except Exception: return {}
T=math.log(1.02)
def rows(h):
    out={}
    for b in sorted(glob.glob(f'/tmp/r577/diff-{h}/*-base')):
        H=b[:-4]+'head'; N=[[L(f'{s}/{n}.json') for n in('native','native2','native3')] for s in(b,H)]
        for v in('v2cold','v2warm'):
            s0,s1=L(b+f'/{v}.json'),L(H+f'/{v}.json')
            for k in s0:
                if k not in s1 or not all(k in x and 'cycles:u' in x[k]['head'] for s in N for x in s): continue
                g=lambda x,m:x[k]['head'][m]['value']
                ni=[st.median(g(x,'instructions:u') for x in s) for s in N]
                if any(abs(g(s,'instructions')-n)>max(50,.02*n) for s,n in((s0,ni[0]),(s1,ni[1]))): continue
                c=[[g(x,'cycles:u') for x in s] for s in N]; n=math.log(st.median(c[1])/st.median(c[0]))
                sep=min(c[1])>max(c[0]) or max(c[1])<min(c[0])
                kind='moved' if sep and abs(n)>T else 'still' if abs(n)<=T else 'noise'
                d=lambda m:math.log(g(s1,m)/g(s0,m))
                out[(b.split('/')[-1][:-5],v,k)]=(kind,n,d('instructions'),d('estimated cycles'),d('microarch cycles'))
    return out
if __name__=='__main__':
    for h in('fedora','desktop'):
        R=rows(h)
        for v in('v2cold','v2warm'):
          for sub in('all','rind','moq'):
            r=[x for q,x in R.items() if q[1]==v and (sub=='all' or q[0].startswith(sub))]; mv=[x for x in r if x[0]=='moved']; sl=[x for x in r if x[0]=='still']
            print(h,v,sub,'comparable',len(r),'moved',len(mv),'still',len(sl),'noise',len(r)-len(mv)-len(sl))
            for i,n in((2,'Ir'),(3,'flat'),(4,'core')):
                if mv: e=sorted(abs(x[i]-x[1]) for x in mv); print(f"   {n:5} wrong {sum(x[i]*x[1]<0 and abs(x[i])>T for x in mv)} missed {sum(abs(x[i])<=T for x in mv)} right {sum(x[i]*x[1]>0 and abs(x[i])>T for x in mv)} false-move {sum(abs(x[i])>T for x in sl)}/{len(sl)} ratio err {math.exp(st.median(e))-1:.1%}")
        if '-v' in sys.argv:
            import collections
            print(collections.Counter(q[0] for q,x in R.items() if q[1]=='v2warm' and x[0]=='moved'))
