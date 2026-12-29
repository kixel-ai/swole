"""From the Swole checkout, after setup.sh, under quest gate."""
import hashlib,json,os,sys,subprocess,re,time,shutil
from pathlib import Path
tmp=Path('.tmp').resolve()
def cases(target):
    source='rind' if target in ['sha2','rustls'] else target
    names=(tmp/(source+'.names')).read_text().splitlines()
    if target=='sha2': return [n for n in names if 'sha2.rs::sha256::' in n]
    if target=='rustls': return [n for n in names if '::rustls_records[' in n and '/aws-lc-rs/' not in n or '::rustls_full_handshake_group[x25519/' in n and '/aws-lc-rs]' not in n]
    if target=='fixture':return [n for n in names if '::spawned' not in n and '::handed' not in n]
    if target=='table':return [n for n in names if 'deltas/100%/20000' in n]
    if target=='channel':return [n for n in names if 'create_parallel' not in n]
    return names

def digest(data):
    return hashlib.sha256(json.dumps(data,sort_keys=True,separators=(',',':')).encode()).hexdigest()
def run(target,variant,jobs,verify=True,reverse=False,subset=False,phases=False,threaded=False):
    binary='ref' if variant=='fork' else 'v4' if variant=='barrier' else variant
    env=dict(os.environ,SPIKE_FORK={'fork':'1','barrier':'4'}.get(variant,'0'),SPIKE_REVERSE=str(int(reverse)),SPIKE_VERIFY=str(int(verify)),SPIKE_PHASE=str(int(phases)))
    names=cases(target)
    if threaded: names=[n for n in (tmp/(target+'.names')).read_text().splitlines() if n not in names]
    if subset:names=names[1::2] or names
    if target=='fixture':
        cwd=tmp.parent if binary!='v4' else tmp/'experiment'
        args=[]
        env['CARGO_TARGET_DIR']=str(tmp/('fix-build' if binary!='v4' else 'v4-build'))
    elif target in ['sha2','rustls']:
        cwd=tmp/'rind'
        args=['-p','rind-bench']
    else:
        cwd=tmp/'moq'
        args=['-p','kio'] if target=='channel' else ['-p','moq-json','--features','bench']
    cmd=['taskset','-c',('8' if target=='table' or mode in ['fast','v4','barrier'] else '4') if jobs==1 else ('8-11' if mode=='v4' else '4-7'),str(tmp/binary),'sim','--jobs',str(jobs),'--json',*args,'--bench',target,'--benchmarks','-']
    start=time.monotonic_ns()
    r=subprocess.run(cmd,cwd=cwd,env=env,input=('\n'.join(names)+'\n').encode(),capture_output=True)
    wall=time.monotonic_ns()-start
    log=r.stderr.decode()
    if r.returncode:
        raise RuntimeError(f'{cmd}\n{log[-4000:]}')
    result=json.loads(r.stdout)
    rows=result['benchmarks']
    assert sorted(names)==sorted(rows), (names,rows.keys())
    assert all(bool(x['threaded'])==threaded for x in rows.values())
    ir=sum(row['head']['instructions']['value'] for row in rows.values())
    out=dict(target=target,variant=variant,jobs=jobs,reverse=reverse,subset=subset,wall=wall,ir=ir,n=len(names),fingerprint=digest(result['fingerprint']),api=digest(rows),batch=sum(map(int,re.findall(r'^BATCH (\d+)',log,re.M))),rss=re.findall(r'PARENT (\d+) CHILD (\d+)',log),mode='verify' if verify else 'phase' if phases else 'time',threaded=threaded)
    if verify and binary!='v5':
        root=Path(re.search(r'^RAW (.*)',log,re.M).group(1))
        dumps={}
        for f in root.glob('1/*/swolesim/*.json'):
            for d in json.loads(f.read_text())['dumps']:
                assert len(d['costs'])==13 and len(d['heap'])==5 and d['name'] not in dumps
                assert d['costs'][0] and d['functions'] and d['threaded']==threaded
                dumps[d['name']]=digest(d)
        assert sorted(dumps)==sorted(names), (dumps.keys(),names)
        out.update(raw=dumps,per_case={k:digest(v) for k,v in rows.items()})
        assert root.name.startswith('jobs-') and root.parent.name=='swole'
        shutil.rmtree(root)
    if phases:
        out['phases']=[x for x in log.splitlines() if x.startswith('PHASE\t')]
        assert len(out['phases'])==len(names)
    print(json.dumps(out),flush=True)
    return out
if __name__=='__main__':
    mode=sys.argv[1]
    for target in sys.argv[2:]:
        if mode=='phase':
            for _ in range(5):run(target,'ref',1,False,phases=True)
        elif mode=='verify':
            run(target,'v5',1)
            run(target,'ref',1)
            run(target,'ref',1)
            for rev,sub,j in [(False,False,1),(True,False,4),(True,True,4)]:
                run(target,'fork',j,reverse=rev,subset=sub)
        elif mode=='threads':
            for v in ['ref','fork']:
                run(target,v,4,threaded=True)
        elif mode=='fast':
            for v in ['enter','pack','mru']:
                run(target,v,1)
        elif mode=='v4':
            for v in ['v4','barrier']:
                run(target,v,1)
                run(target,v,4,reverse=True)
        elif mode=='time':
            for j in [1,4]:
                for i in range(6):
                    for v in (['ref','fork'] if i%2==0 else ['fork','ref']):
                        run(target,v,j,False)
        elif mode=='walk':
            variants=['ref','enter','pack','mru']
            for i in range(6):
                for v in variants[i%4:]+variants[:i%4]:run(target,v,1,False,phases=True)
        elif mode=='barrier':
            for i in range(6):
                for v in (['v4','barrier'] if i%2==0 else ['barrier','v4']):run(target,v,1,False)
        else:raise ValueError(mode)

