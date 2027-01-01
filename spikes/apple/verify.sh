#!/bin/bash
set -euo pipefail
bin=target/release/apple-spike
cargo build --release --locked
cc -dynamiclib -O2 interpose.c -o target/hooks.dylib
DUMP=1 "$bin" >target/trace
echo '.text
.incbin "target/emitted.bin"' >target/disassemble.s
cc -c target/disassemble.s -o target/emitted.o
otool -tvV target/emitted.o >target/emitted.txt
otool -tvV "$bin" >target/native.txt
otool -v -s __TEXT __stubs "$bin" >>target/native.txt
sed -n '/^_swolesim_aarch64_run:/,/^_swolesim_aarch64_exit:/p' target/native.txt >target/entry
sed -n '/^_swolesim_aarch64_exit:/,/[[:space:]]ret$/p' target/native.txt >>target/entry
env -u DEVELOPER_DIR -u SDKROOT /usr/bin/python3 - <<'PY'
import collections, re
from pathlib import Path
asm=Path('target/emitted.txt').read_text()
words=len(Path('target/emitted.bin').read_bytes())//4
assert len(re.findall('^[0-9a-f]{16}\\s',asm,re.M))==words
assert not re.search(r'\b[wx]18\b|\.long|<unknown>',asm+Path('target/entry').read_text())
print('audited',words)
insns={int(a,16)-2**32:b for a,b in re.findall(r'^([0-9a-f]{16})\s+(\S+)', Path('target/native.txt').read_text(), re.M)}
for i in [0,1,3]:
    seq=[insns[int(a,16)] for a in re.findall(f'^pc {i} (.*)',Path('target/trace').read_text(),re.M)]
    print('path',i,len(seq),collections.Counter(op for op in seq if op.startswith(('b.','cb','tb')) or op in ('br','blr')))
PY
env -u DEVELOPER_DIR -u SDKROOT /usr/bin/python3 measure.py
