# summary.py <hyperfine.json> <label>: each tool's least wall-clock time, and swole-sim's speedup
# over Callgrind alone and over Callgrind plus the Nulgrind heap pass.
import json, sys

runs = json.load(open(sys.argv[1]))["results"]
t = {r["name"]: min(m["time_wall_clock"]["value"] for m in r["measurements"]) * 1e3 for r in runs}
cg, ng, ss = t["callgrind"], t["nulgrind"], t["swole-sim"]
print(
    f"{sys.argv[2]:<44} native {t['native']:7.1f} ms  nulgrind {ng:7.1f}  callgrind {cg:7.1f}  "
    f"cg+ng {cg + ng:7.1f}  swole-sim {ss:7.1f}  speedup {cg / ss:4.1f}x / {(cg + ng) / ss:4.1f}x"
)
