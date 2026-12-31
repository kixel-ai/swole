# repeat.py: three cold runs per host against each other, main's events, and the other host
import json
E=["instructions","data reads","data writes","I1 misses","D1 read misses","D1 write misses","LL instruction misses","LL read misses","LL write misses","conditional branches","conditional mispredicts","indirect branches","indirect mispredicts"]
C='microarch cycles'
L=lambda d:json.load(open(f'/tmp/r577/{d}/sim.json'))['benchmarks']
v=lambda x,k,e:x[k]['head'][e]['value']
for r in('syn','moq','rind'):
    for h in('desktop','fedora'):
        a,b,c,o=(L(f'{r}-{h}-{s}') for s in('c2','c2b','c2c','base'))
        print(r,h,len(a),'rows; moved between runs:',sum(any(v(a,k,e)!=v(z,k,e) for z in(b,c) for e in E+[C]) for k in a),'; events unlike main:',sum(any(v(a,k,e)!=v(o,k,e) for e in E) for k in a))
    a,b=L(f'{r}-desktop-c2'),L(f'{r}-fedora-c2')
    s=[k for k in a if k in b]; ev=[k for k in s if all(v(a,k,e)==v(b,k,e) for e in E)]
    print(r,'shared by hosts',len(s),'same events',len(ev),'and same core cycles',sum(v(a,k,C)==v(b,k,C) for k in ev))
