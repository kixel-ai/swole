#!/usr/bin/env bash
# Reproduce the path-sensitive warm-base probe. Usage: path-probe.sh STOCK WARM
set -euo pipefail
stock=${1:?stock runner path required}
warm=${2:?warm-base runner path required}
tmp=$(mktemp -d "${TMPDIR:-/tmp}/swole-path-probe.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
cp -R "$(dirname "$0")/path-probe/." "$tmp/probe"
cd "$tmp/probe"
export XDG_CACHE_HOME="$tmp/cache-stock"
"$stock" sim HEAD --bench paths --bench derived --json -- --locked >"$tmp/stock.json"
export XDG_CACHE_HOME="$tmp/cache-warm"
"$warm" sim HEAD --bench paths --bench derived --json -- --locked >"$tmp/warm.json"
python3 - "$tmp/stock.json" "$tmp/warm.json" <<'PY'
import json, sys
stock, warm = (json.load(open(path)) for path in sys.argv[1:])
for name in stock["benchmarks"]:
    left = stock["benchmarks"][name]["head"]
    right = warm["benchmarks"][name]["head"]
    print(name, left["instructions"]["value"], right["instructions"]["value"], left["alloc_bytes"]["value"], right["alloc_bytes"]["value"])
PY
