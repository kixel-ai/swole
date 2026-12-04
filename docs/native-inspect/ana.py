#!/usr/bin/env python3
"""Throwaway spike analysis: map perf samples to DWARF lines and objdump instructions."""
import collections, json, os, re, subprocess, sys

PERF = os.environ.get("PERF", "perf")


def segments(binary):
    out = subprocess.run(["readelf", "-lW", binary], capture_output=True, text=True, check=True).stdout
    segs = []
    for line in out.splitlines():
        f = line.split()
        if f and f[0] == "LOAD":
            off, va, filesz = int(f[1], 16), int(f[2], 16), int(f[4], 16)
            segs.append((off, va, filesz))
    return segs


def to_vaddr(segs, off):
    for o, va, size in segs:
        if o <= off < o + size:
            return off - o + va
    return None


def samples(data):
    """[(vaddr or None)] for each sample, None when outside the benchmark binary."""
    binary = open(data + ".bin").read().strip()
    cache = data + ".ips.json"
    if os.path.exists(cache):
        return binary, json.load(open(cache))
    segs = segments(binary)
    out = subprocess.run([PERF, "script", "-i", data, "-F", "ip,dsoff"], capture_output=True, text=True).stdout
    ips = []
    for line in out.splitlines():
        m = re.search(r"\((.*)\+0x([0-9a-f]+)\)\s*$", line)
        if m and os.path.basename(m.group(1)) == os.path.basename(binary):
            ips.append(to_vaddr(segs, int(m.group(2), 16)))
        else:
            ips.append(None)
    json.dump(ips, open(cache, "w"))
    return binary, ips


_resolved = {}


def resolve(binary, addrs):
    """addr -> inline chain [(function, file:line)], innermost first."""
    cache_path = os.path.basename(binary) + ".lines.json"
    if binary not in _resolved:
        _resolved[binary] = {int(k): v for k, v in json.load(open(cache_path)).items()} if os.path.exists(cache_path) else {}
    known = _resolved[binary]
    todo = sorted({a for a in addrs if a is not None and a not in known})
    if todo:
        out = subprocess.run(["addr2line", "-a", "-f", "-i", "-C", "-e", binary], input="".join(f"{a:x}\n" for a in todo),
                             capture_output=True, text=True, check=True).stdout.splitlines()
        cur = None
        i = 0
        while i < len(out):
            if out[i].startswith("0x"):
                cur = int(out[i], 16)
                known[cur] = []
                i += 1
            else:
                fn, loc = out[i], out[i + 1]
                loc = re.sub(r" \(discriminator \d+\)", "", loc)
                known[cur].append((fn, shorten(loc)))
                i += 2
        json.dump({str(k): v for k, v in known.items()}, open(cache_path, "w"))
    return known


def shorten(loc):
    for marker in ("/.cargo/registry/src/", "/rustlib/src/rust/", "/native-inspect-spike/"):
        if marker in loc:
            loc = loc.split(marker, 1)[1]
            if marker == "/.cargo/registry/src/":
                loc = loc.split("/", 1)[1]
    return loc


def keyed(binary, ips, level):
    chains = resolve(binary, ips)
    keys = []
    for ip in ips:
        if ip is None:
            keys.append("<other>")
        elif level == "insn":
            keys.append(ip)
        elif level == "line":
            keys.append(chains[ip][0][1] if chains[ip] else "??")
        elif level == "uline":
            own = [loc for _, loc in chains[ip] if not loc.startswith("library/")]
            keys.append(own[0] if own else (chains[ip][-1][1] if chains[ip] else "??"))
        elif level == "func":
            keys.append(chains[ip][-1][0] if chains[ip] else "??")
    return keys


def dist(keys):
    c = collections.Counter(keys)
    n = sum(c.values())
    return {k: v / n for k, v in c.items()}


def tvd(a, b):
    return 0.5 * sum(abs(a.get(k, 0) - b.get(k, 0)) for k in set(a) | set(b))


def top(d, n):
    return [k for k, _ in sorted(d.items(), key=lambda kv: -kv[1]) if k != "<other>"][:n]


def cmd_top(data, n="15"):
    binary, ips = samples(data)
    chains = resolve(binary, ips)
    inside = [ip for ip in ips if ip is not None]
    inlined = sum(1 for ip in inside if len(chains[ip]) > 1)
    print(f"{len(ips)} samples, {len(inside)} in binary, {inlined/len(inside):.1%} at inlined code")
    d = dist(keyed(binary, ips, "uline"))
    for k in top(d, int(n)):
        print(f"{d[k]:7.2%}  {k}")


def cmd_stab(ref, *tests):
    """Prefix-size sweep: TVD vs a long reference at line and instruction level, and top-5 line agreement."""
    binary, rips = samples(ref)
    refs = {lvl: dist(keyed(binary, rips, lvl)) for lvl in ("func", "uline", "line", "insn")}
    print(f"reference {len(rips)} samples")
    print("N       func-TVD uline-TVD line-TVD insn-TVD top5-lines-same top1-same  max|err| top10 lines (pp)")
    for n in (250, 500, 1000, 2000, 5000, 10000, 20000, 50000, 100000):
        rows = []
        for t in tests:
            _, ips = samples(t)
            if len(ips) < n:
                continue
            ips = ips[:n]
            d = {lvl: dist(keyed(binary, ips, lvl)) for lvl in refs}
            t5 = set(top(d["uline"], 5)) == set(top(refs["uline"], 5))
            t1 = top(d["uline"], 1) == top(refs["uline"], 1)
            err = max(abs(d["uline"].get(k, 0) - refs["uline"][k]) for k in top(refs["uline"], 10))
            rows.append((tvd(d["func"], refs["func"]), tvd(d["uline"], refs["uline"]), tvd(d["line"], refs["line"]), tvd(d["insn"], refs["insn"]), t5, t1, err))
        if rows:
            m = lambda i: sum(r[i] for r in rows) / len(rows)
            print(f"{n:<7} {m(0):8.3f} {m(1):9.3f} {m(2):8.3f} {m(3):8.3f} {sum(r[4] for r in rows)}/{len(rows):<14} {sum(r[5] for r in rows)}/{len(rows):<8} {max(r[6] for r in rows)*100:6.2f}")


def disasm(binary, lo, hi):
    out = subprocess.run(["objdump", "-d", "--no-show-raw-insn", "-M", "intel", f"--start-address={lo:#x}", f"--stop-address={hi:#x}", binary],
                         capture_output=True, text=True).stdout
    insns = {}
    for line in out.splitlines():
        m = re.match(r"\s*([0-9a-f]+):\s+(.*)", line)
        if m:
            insns[int(m.group(1), 16)] = m.group(2).strip()
    return insns


def cmd_skid(a, b, func_pat, n="40"):
    """Side-by-side instruction shares of two recordings inside the function matching func_pat."""
    binary, aips = samples(a)
    _, bips = samples(b)
    chains = resolve(binary, aips + bips)
    pat = re.compile(func_pat)
    def sel(ips):
        return [ip for ip in ips if ip is not None and chains[ip] and pat.search(chains[ip][-1][0])]
    sa, sb = sel(aips), sel(bips)
    da, db = dist(sa), dist(sb)
    lo, hi = min(set(da) | set(db)), max(set(da) | set(db)) + 16
    insns = disasm(binary, lo, hi)
    print(f"{a}: {len(sa)} samples in fn; {b}: {len(sb)}; insn TVD {tvd(da, db):.3f}; line TVD {tvd(dist([chains[i][0][1] for i in sa]), dist([chains[i][0][1] for i in sb])):.3f}")
    # Mass on instructions that the other run never hits.
    for name, x, y in ((a, da, db), (b, db, da)):
        print(f"  {name}: {sum(v for k, v in x.items() if y.get(k, 0) == 0):.1%} of samples at instructions the other never sampled")
    hot = sorted(set(da) | set(db), key=lambda k: -(da.get(k, 0) + db.get(k, 0)))[: int(n)]
    for k in sorted(hot):
        print(f"{k:8x} {da.get(k,0):6.2%} {db.get(k,0):6.2%}  {insns.get(k,'?'):45.45} {chains[k][0][1] if chains[k] else ''}")


def cmd_misses(data):
    """Decode raw IBS op samples: shares of branch mispredicts and data-cache/L3 misses by line."""
    binary = open(data + ".bin").read().strip()
    segs = segments(binary)
    out = subprocess.run([PERF, "report", "-D", "-i", data], capture_output=True, text=True).stdout
    recs, cur = [], None
    for line in out.splitlines():
        m = re.search(r"PERF_RECORD_SAMPLE\(IP, 0x\d+\): \d+/\d+: (0x[0-9a-f]+)", line)
        if m:
            cur = {"ip": int(m.group(1), 16), "text": ""}
            recs.append(cur)
        elif cur is not None and line.startswith("ibs_op"):
            cur["text"] += line + "\n"
    print(f"{len(recs)} raw samples")
    print(out[:0])
    sample = next((r["text"] for r in recs if r["text"]), "")
    print(sample[:2000])


def cmd_halves(*runs):
    """Within-run (first vs second half) vs across-run TVD at equal sample counts, by level."""
    binary, _ = samples(runs[0])
    for lvl in ("uline", "insn"):
        within, across = [], []
        halves = []
        for r in runs:
            _, ips = samples(r)
            h = len(ips) // 2
            a, b = dist(keyed(binary, ips[:h], lvl)), dist(keyed(binary, ips[h:2 * h], lvl))
            within.append(tvd(a, b))
            halves.append(a)
        for i in range(len(halves)):
            for j in range(i + 1, len(halves)):
                across.append(tvd(halves[i], halves[j]))
        print(f"{lvl}: within-run {['%.3f' % x for x in within]} across-run {['%.3f' % x for x in across]}")



def cmd_shift(a, b, func_pat):
    """TVD between b and a's instruction distribution shifted k instructions later, k = 0..3."""
    binary, aips = samples(a)
    _, bips = samples(b)
    chains = resolve(binary, aips + bips)
    pat = re.compile(func_pat)
    sel = lambda ips: [ip for ip in ips if ip is not None and chains[ip] and pat.search(chains[ip][-1][0])]
    da, db = dist(sel(aips)), dist(sel(bips))
    insns = sorted(disasm(binary, min(set(da) | set(db)), max(set(da) | set(db)) + 16))
    index = {x: i for i, x in enumerate(insns)}
    out = []
    for k in range(4):
        s = collections.Counter()
        for x, v in da.items():
            i = index.get(x)
            s[insns[min(i + k, len(insns) - 1)] if i is not None else x] += v
        out.append(f"k={k}: {tvd(s, db):.3f}")
    print(f"{func_pat}: " + "  ".join(out))


if __name__ == "__main__":
    globals()["cmd_" + sys.argv[1]](*sys.argv[2:])
