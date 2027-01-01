"""Run under quest gate from spikes/apple. Raw observations go to stdout."""
import collections, glob, hashlib, os, re, statistics, subprocess
from pathlib import Path

binary = 'target/release/apple-spike'

def launch(path=binary, **kw):
    return subprocess.run([path], env=dict(os.environ, **kw), check=True,
                          text=True, capture_output=True).stdout

def repeat(label,path,**kw):
    rows,slides,cache=collections.Counter(),set(),set()
    for i in range(10):
        out=launch(path,**kw)
        print(label,i,out,sep='\n')
        slides.add(re.search('slide=(.*)',out)[1])
        cache.add(re.search('cache=(.*) malloc=',out)[1])
        cases=[s for s in out.splitlines() if s.startswith('case ')]
        assert len(cases)==3 and 'refusal 2' in out
        rows[hashlib.sha256(('\n'.join(cases)+'\n').encode()).hexdigest()]+=1
    print('repeat',label,len(slides),len(cache),rows)

def sample(name,n):
    env=dict(os.environ,SWOLE_TIME='1',SWOLE_PROTOCOL='3',SWOLE_BENCH='src/main.rs::'+name)
    out=subprocess.run([binary],env=env,input=f'{n}\n{n}\n',text=True,capture_output=True,check=True).stdout
    a,b=re.findall(r'^swole sample (\d+)$',out,re.M)
    return int(b)/n

def timing(names,n):
    times={name:[] for name in names}
    for j in range(7):
        for name in (names if j%2==0 else names[::-1]):
            times[name].append(sample(name,n))
    for key,x in times.items():
        print('time',key,n,statistics.median(x),min(x),max(x),x)

for mode in '01':
    code=subprocess.run([binary],env=dict(os.environ,NEGATIVE=mode)).returncode
    print('negative',mode,code)
    assert code==110
for i in range(4):
    print('hooks',i,launch(NATIVE=str(i),DYLD_INSERT_LIBRARIES=os.path.abspath('target/hooks.dylib'),ZONE='1'))
for i in range(7):
    print('pmu',i,launch(RETIRE='1'))
for label,path in [('original',binary),('short','../../.tmp/s/spikes/apple/'+binary),
                   ('long',glob.glob('../../.tmp/long-*/spikes/apple/'+binary)[0])]:
    repeat(label,path)
for offset in [16,32,48]:
    print('stack',offset,launch(OFFSET=str(offset)))
print('wire',launch(SHIFT='1'))
timing(['toggle'],100000)
for i in [0,1,2,3]:
    names=[f'native[{i}]']
    if i!=2: names.append(f'translated[{i}]')
    timing(names,10000 if i==0 else 100000)
