#!/usr/bin/env python3
"""Throwaway: decode raw IBS op samples from `perf report -D` (cycles:pp recorded with -R) and weigh by latency."""
import collections, re, subprocess, sys
PERF = __import__("os").environ.get("PERF", "perf")


def records(data):
    out = subprocess.run([PERF, "report", "-D", "-i", data], capture_output=True, text=True).stdout
    buf = bytearray()
    for line in out.splitlines():
        m = re.match(r"\.\s+[0-9a-f]{4}:\s+((?:[0-9a-f]{2} ){1,16})", line)
        if m:
            buf += bytes.fromhex(m.group(1).replace(" ", ""))
            continue
        if "PERF_RECORD_SAMPLE" in line:
            b, buf = bytes(buf), bytearray()
            if len(b) < 0x68:
                continue
            q = lambda o: int.from_bytes(b[o:o + 8], "little")
            ip, rip, data, data2, data3, lin = q(0x08), q(0x38), q(0x40), q(0x48), q(0x50), q(0x58)
            if ip != rip:
                continue
            yield dict(ip=ip, comp_ret=data & 0xFFFF, tag_ret=(data >> 16) & 0xFFFF, misp=bool(data >> 36 & 1),
                       brret=bool(data >> 37 & 1), ld=bool(data3 & 1), dcmiss=bool(data3 >> 7 & 1),
                       misslat=(data3 >> 32) & 0xFFFF, src=data2 & 7, srchi=(data2 >> 6) & 3)
        elif "event:" in line and "@" in line:
            buf = bytearray()


def main(data, lo, hi):
    lo, hi = int(lo, 16), int(hi, 16)
    agg = collections.defaultdict(lambda: collections.Counter())
    n = 0
    offs = []
    for line in subprocess.run([PERF, "script", "-i", data, "-F", "ip,dsoff"], capture_output=True, text=True).stdout.splitlines():
        m = re.search(r"([0-9a-f]+) \(.*\+0x([0-9a-f]+)\)\s*$", line)
        if m and "[kernel" not in line:
            offs.append((int(m.group(1), 16), int(m.group(2), 16)))
    offs = dict(offs)
    for r in records(data):
        n += 1
        a = offs.get(r["ip"])
        if a is None:
            continue
        if not lo <= a < hi:
            continue
        c = agg[a]
        c["n"] += 1
        c["tag_ret"] += r["tag_ret"]
        c["tag_comp"] += r["tag_ret"] - r["comp_ret"]
        c["misp"] += r["misp"]
        c["brret"] += r["brret"]
        c["ld"] += r["ld"]
        c["dcmiss"] += r["dcmiss"]
        c["misslat"] += r["misslat"]
        c["dram"] += r["ld"] and r["src"] == 3
    tn = sum(c["n"] for c in agg.values()); tw = sum(c["tag_comp"] for c in agg.values())
    print(f"{n} samples, {tn} in range; columns: share by count, share by tag-to-complete cycles, mean tag-to-ret, mean tag-to-complete, mispredict/branch, dcmiss/load, mean miss latency, dram/load")
    for a in sorted(agg):
        c = agg[a]
        k = c["n"]
        print(f"{a:x} {k/tn:6.1%} {c['tag_comp']/max(tw,1):6.1%} {c['tag_ret']/k:7.1f} {c['tag_comp']/k:7.1f}"
              f"  {c['misp']}/{c['brret']}  {c['dcmiss']}/{c['ld']}  {c['misslat']/max(c['dcmiss'],1):6.1f}  {c['dram']}/{c['ld']}")





def bench(data, binary):
    """Real benchmark: top instructions by count vs by tag-to-complete, and miss totals."""
    sys.path.insert(0, __file__.rsplit("/", 1)[0])
    import ana
    segs = ana.segments(binary)
    offs = {}
    for line in subprocess.run([PERF, "script", "-i", data, "-F", "ip,dsoff"], capture_output=True, text=True).stdout.splitlines():
        m = re.search(r"([0-9a-f]+) \((.*)\+0x([0-9a-f]+)\)\s*$", line)
        if m and m.group(2).rsplit("/", 1)[-1] == binary.rsplit("/", 1)[-1]:
            offs[int(m.group(1), 16)] = ana.to_vaddr(segs, int(m.group(3), 16))
    agg = collections.defaultdict(collections.Counter)
    tot = collections.Counter()
    for r in records(data):
        a = offs.get(r["ip"])
        if a is None:
            continue
        c = agg[a]
        c["n"] += 1; c["w"] += max(r["tag_ret"] - r["comp_ret"], 0)
        for k in ("misp", "brret", "ld", "dcmiss"):
            c[k] += r[k]; tot[k] += r[k]
        tot["n"] += 1; tot["w"] += max(r["tag_ret"] - r["comp_ret"], 0)
        tot["dram"] += r["ld"] and r["dcmiss"] and r["src"] == 3
    print(f"{tot['n']} samples in binary: {tot['brret']} branches, {tot['misp']} mispredicted; {tot['ld']} loads, {tot['dcmiss']} L1D misses, {tot['dram']} from DRAM")
    chains = ana.resolve(binary, list(agg))
    insns = {}
    for key, label in (("n", "by sample count"), ("w", "by tag-to-complete cycles")):
        print(label)
        for a in sorted(agg, key=lambda a: -agg[a][key])[:8]:
            if a not in insns:
                insns.update(ana.disasm(binary, a, a + 16))
            loc = next((l for _, l in chains[a] if not l.startswith("library/")), chains[a][0][1] if chains[a] else "?")
            print(f"  {agg[a][key] / tot[key]:6.2%}  {insns.get(a, '?')[:40]:40} {loc}")
    for key in ("misp", "dcmiss"):
        if tot[key]:
            print(f"top {key}:")
            for a in sorted(agg, key=lambda a: -agg[a][key])[:4]:
                if a not in insns:
                    insns.update(ana.disasm(binary, a, a + 16))
                loc = next((l for _, l in chains[a] if not l.startswith("library/")), "?")
                print(f"  {agg[a][key]:5}  {insns.get(a, '?')[:40]:40} {loc}")

if __name__ == "__main__":
    (bench if sys.argv[1] == "bench" else main)(*sys.argv[2 if sys.argv[1] == "bench" else 1:])
