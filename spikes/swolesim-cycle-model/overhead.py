# alternates base and prototype `swole sim`, reporting median wall and the workers' peak RSS (VmHWM)
import subprocess,sys,time,os,threading,statistics as st,re,glob
h=sys.argv[1]; N=int(sys.argv[2]); H=os.path.expanduser('~'); S=H+'/work/swole/.worktrees/pr-577-spike'
def poll(stop,out,tag):
    while not stop.is_set():
        for p in glob.glob('/proc/[0-9]*'):
            try:
                if b'__swolesim' not in open(p+'/cmdline','rb').read() or tag not in os.readlink(p+'/exe'): continue
                m=re.search(r'VmHWM:\s+(\d+)',open(p+'/status').read())
                if m: out[0]=max(out[0],int(m[1]))
            except OSError: pass
        time.sleep(.004)
def once(exe,cwd,sel):
    out=[0]; stop=threading.Event(); t=threading.Thread(target=poll,args=(stop,out,exe)); t.start()
    a=time.monotonic(); r=subprocess.run([exe,'sim',*sel],cwd=cwd,capture_output=True,text=True); b=time.monotonic()-a
    stop.set(); t.join()
    if r.returncode: print(r.stderr[-400:]); sys.exit(1)
    return b,out[0]/1024
W=H+'/work/%s/.worktrees/swole-577'
G={'syn':(S,['-p','swole','--bench','cycles']),
 'moq':(W%'moq',['--benchmarks','/tmp/r577/sel-moq.txt',*'-p moq-net -p moq-json -p kio --features moq-net/_fuzz,moq-json/bench --bench varint --bench codec --bench channel --bench waiter --bench tasks'.split()]),
 'rind':(W%'rind',['--benchmarks','/tmp/r577/sel-rind.txt',*'-p rind-bench --bench sha2 --bench aes_gcm --bench rustls --bench rsa_priv --bench rsa_pub'.split()]),
 'rsa115M':(W%'rind',['--filter','rsa2048_pss_sha256_sign::libcrux',*'-p rind-bench --bench rsa_priv'.split()])}
g=sys.argv[3]; cwd,sel=G[g]; res={'base':[],'v2-cold':[],'v2-warm':[]}
for i in range(N+1):
    for v in res:
        r=once('/tmp/r577/'+v,cwd,sel)
        if i: res[v].append(r)
print(h,g,' '.join(f"{v}: wall {st.median(x[0] for x in r):.2f}s ({min(x[0] for x in r):.2f}-{max(x[0] for x in r):.2f}) rss {st.median(x[1] for x in r):.0f}MiB;" for v,r in res.items()))
