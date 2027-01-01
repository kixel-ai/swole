"""Independent distinct instruction line count from the recorded guest PCs."""
import glob, os, subprocess
for p in ['target/release/apple-spike','../../.tmp/s/spikes/apple/target/release/apple-spike',
          glob.glob('../../.tmp/long-*/spikes/apple/target/release/apple-spike')[0]]:
    log=subprocess.check_output([p],env=dict(os.environ,DUMP='1'),text=True)
    for i in [0,1,3]:
        pcs=[int(s.split()[2],16) for s in log.splitlines() if s.startswith(f'pc {i} ')]
        print(i,len(pcs),len(set(pc//64 for pc in pcs)))
