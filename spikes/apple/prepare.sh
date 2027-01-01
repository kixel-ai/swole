#!/bin/bash
set -euo pipefail
for pair in moq:9dd3241656edb30e1981e8c5eaa56519959e6092 rind:f37a0932aac930139b384e17aa0d0acb18f86d1b; do
  repo=${pair%:*}
  dest=../../.tmp/$repo
  mkdir -p "$dest"
  git -C "$HOME/work/$repo" archive "${pair#*:}" | tar -x -C "$dest"
done
# Darwin symbol and relocation syntax. Leave the platform register alone.
sed -e '/\.type /d' -e '/\.size /d' -e '/[ls][dt]r x18,/d' \
    -e '/adrp x2,/s/$/@PAGE/' -e 's/:lo12:swolesim_aarch64_exit/swolesim_aarch64_exit@PAGEOFF/' \
    -e '/^"#/q' ../../crates/swolesim/src/aarch64/trampoline.rs | sed '/^"#/d;s/swolesim_aarch64_/_swolesim_aarch64_/g' > ../../.tmp/trampoline.rs
echo '"#); unsafe extern "C" {pub fn swolesim_aarch64_run(s:*mut ThreadState, entry:*const u8);}' >> ../../.tmp/trampoline.rs
