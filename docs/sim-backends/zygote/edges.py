"""Compare each fork setting against stock v5 with identical launch inputs.
The exec shell can enumerate the entire environment including SPIKE_FORK.
"""
from pathlib import Path
import os, subprocess, json, hashlib
t = Path('.tmp').resolve()
def check(label, args, names):
    for fork in [0,1]:
        for binary in ['v5','ref']:
            env=dict(os.environ, SPIKE_FORK=str(fork), SPIKE_REVERSE='1', SPIKE_PHASE='0', SPIKE_VERIFY='0')
            cmd=['taskset','-c','4-7',str(t/binary),'sim','--jobs','4','--json',*args]
            p=subprocess.run(cmd,cwd=t/'edge',env=env,capture_output=True)
            if p.returncode:
                raise RuntimeError(str(cmd)+'\n'+p.stderr.decode()[-1000:])
            r=json.loads(p.stdout)
            rows=r['benchmarks']
            assert len(rows)==names
            if binary=='v5': base=r
            assert ('PARENT ' in p.stderr.decode()) == (binary=='ref' and fork==1 and label!='program')
            changed = {key:[k for k in row if row[k]!=base['benchmarks'][key].get(k)] for key,row in rows.items()}
            print(json.dumps(dict(test=label,binary=binary,fork=fork,changed=changed,rows=len(rows),api=hashlib.sha256(json.dumps(rows,sort_keys=True).encode()).hexdigest())),flush=True)
            assert r['fingerprint']==base['fingerprint'] and rows==base['benchmarks'], (label,changed)
check('jit', ['--bench','edge','--filter','jit_code'],1)
check('fork', ['--bench','edge','--filter','after_fork'],1)
check('exec', ['--bench','edge','--filter','after_exec'],1)
check('together', ['--bench','edge'],3)
exe=next(f for f in (t/'edge/target/release/deps').glob('edge-*') if os.access(f,os.X_OK))
check('program',['--program',str(exe)+' --bench --quiet'],3)
