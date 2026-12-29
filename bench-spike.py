import json, os, pathlib, re, resource, statistics, subprocess, sys, time
from pathlib import Path
moq = "rs/moq-net/benches/"
rind = "rind-bench/benches/"
cases = {
    "varint3": moq+"varint.rs::lite_varint::encode[Audio/moq-lite-06]",
    "aes3": rind+"aes_gcm.rs::aes128_gcm::rind[32B]",
    "session4": moq+"session.rs::session_delivery_broadcasts[moq-lite-07/relays=1/publishers=1/broadcasts=4096/viewers=16/watch=1/frame=64]",
    "rustls4": rind+"rustls.rs::rustls_resumed_handshake[x25519/rind]",
    "late4": "crates/swole/benches/fixture.rs::spike_late",
}
cases["varint4"] = cases["varint3"]
cases["aes_gcm4"] = cases["aes3"]
root=Path(".tmp")
data=root/"data"
data.mkdir(exist_ok=True)
def prepare(exe):
    for side in ("base","head"):
        path=root/side/exe
        path.parent.mkdir(exist_ok=True)
        subprocess.run(["cp", "--", root/"bin"/exe, path], check=True)
        begin=time.monotonic_ns()
        subprocess.run(["strip","--strip-debug","-o",path.with_suffix(".stripped"),path],check=True)
        print("prepare",path,path.stat().st_size,path.with_suffix(".stripped").stat().st_size,(time.monotonic_ns()-begin)/1e6,flush=True)
def run(exe,image,mode,trial):
    ident=f"{exe}-{image}-{mode}-{trial}"
    log=data/(ident+".log")
    report=data/(ident+".json")
    env=os.environ|dict(CASE=cases[exe], VERSION=exe[-1],IMAGE=image,MODE=mode,BASE=str(root/"base"/exe),HEAD_EXE=str(root/"head"/exe))
    if mode=="fd" and trial%2:
        env["BASE"],env["HEAD_EXE"]=env["HEAD_EXE"],env["BASE"]
    before=resource.getrusage(resource.RUSAGE_CHILDREN).ru_oublock
    with log.open("w") as err, report.open("w") as out:
        result=subprocess.run([root/"bin/spike","bench","--json"],env=env,stdout=out,stderr=err)
    blocks=resource.getrusage(resource.RUSAGE_CHILDREN).ru_oublock-before
    if result.returncode: print(log.read_text()[-1400:]);result.check_returncode()
    with log.open("a") as f: print("outblocks",blocks,file=f)
    obj=json.loads(report.read_text())["benchmarks"][cases[exe]]
    assert obj["executable_blake3"]["base"]==obj["executable_blake3"]["head"]
    assert obj["head"]["instructions:u"]["value"]>0
    print(ident, obj["change"], re.findall(r"^pairs .*|^spike total .*|^widen|^late thread rejected",log.read_text(),re.M),blocks,flush=True)
if __name__=="__main__":
    tests=sys.argv[1:]
    for exe in tests: prepare(exe)
    for i in range(6):
        for exe in tests:
            if exe in ("late4","session4"): 
                if i==0:
                    for mode in (["fold"] if exe=="late4" else ["plain","fold"]): run(exe,"copy",mode,i)
                continue
            if exe=="rustls4":
                if i<3:
                    for mode in (["plain","fold"] if i%2==0 else ["fold","plain"]): run(exe,"copy",mode,i)
                continue
            images=["copy","direct","strip"]
            for variant in images[i%3:]+images[:i%3]:
                run(exe,variant,"plain",i)
            if exe[-1]=="4":
                run(exe,"copy","fd",i)
                run(exe,"copy","fold",i)
