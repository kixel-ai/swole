# alternative implementations of one operation at one size: does the estimate order each pair as hardware does?
import sys,re,itertools,math; sys.path.insert(0,__import__("os").path.dirname(__file__))
from correlate import load,gate
IMPL='aws_lc_rs|aws-lc-rs|graviola|libcrux|rind|ring|rustcrypto|verified_garbage'
def key(k): return re.sub(r'(?<=[:/])('+IMPL+r')(?=[\[:/\]]|$)','*',k)
def run(d):
    g={}
    for k,r in load(d).items():
        if gate(r): g.setdefault(key(k),[]).append((k,r))
    out=[]
    for ks in g.values():
        for (a,x),(b,y) in itertools.combinations(ks,2): out.append((a,b,x,y))
    return out
def score(ps,th=.02):
    res={}
    for e in('ir','kc','cy'):
        wrong=tot=missed=0; err=[]
        for a,b,x,y in ps:
            n=math.log(y['nc']/x['nc']); m=math.log(y[e]/x[e])
            if abs(n)<math.log(1+th): continue
            tot+=1; err.append(abs(m-n))
            if m*n<0 and abs(m)>math.log(1+th): wrong+=1
            elif abs(m)<=math.log(1+th): missed+=1
        err.sort(); res[e]=(tot,wrong,missed,math.exp(err[len(err)//2])-1 if err else 0)
    return res
if __name__=='__main__':
    for d in sys.argv[1:]:
        r=score(run(d)); print(f"{d.split('/')[-1]:18}",' '.join(f"{e}: {w}/{t} wrong ({w/t:.1%}) flat {m} ratioerr {q:.0%};" for e,(t,w,m,q) in r.items()))
