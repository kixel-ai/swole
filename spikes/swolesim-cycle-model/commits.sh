# diff577.sh <moq|rind> <host> : each perf commit against its parent, both modes
r=$1; h=$2; W=$HOME/work/$r/.worktrees/swole-577; SW=$HOME/work/swole/.worktrees/pr-577-spike/target/release/swole
cd $W; head=$(git rev-parse HEAD)
one() { # commit pattern-args... -- selectors
  c=$1; shift; f=(); while [ "$1" != -- ]; do f+=(--filter "$1"); shift; done; shift
  for side in base head; do
    rev=$c; [ $side = base ] && rev=$c^
    out=/tmp/r577/diff-$h/$r-$c-$side; mkdir -p $out
    git checkout -q -- Cargo.toml Cargo.lock; git checkout -q --detach $rev; bash $HOME/work/swole/.worktrees/pr-577-spike/spikes/swolesim-cycle-model/override.sh $r >/dev/null
    for v in v2cold v2warm native native2 native3; do
      m=sim; SW=/tmp/r577/${v/v2/v2-}; case $v in native*) m=bench; SW=/tmp/r577/v2-cold;; esac
      [ $v = native ] && [ -s $out/native.json ] && continue
      nix develop --command $SW $m --report $out/$v.json "${f[@]}" "$@" > $out/$v.md 2> $out/$v.err && echo "$c $side $v ok" || { echo "$c $side $v FAIL"; grep -v "^warning\|Compiling\|^\[WARN" $out/$v.err | tail -4 | cut -c1-300; }
    done
  done
}
if [ -n "$ONLY" ]; then
  for c in $ONLY; do one $c "::" -- -p moq-net --features _fuzz --bench group; done
elif [ $r = rind ]; then
  one a886979771 'sign::rind' 'decrypt::rind' -- -p rind-bench --bench rsa_priv
  one 8f732d5c36 '::rind' -- -p rind-bench --bench cipher
  one 7bf71d0156 '::rind' -- -p rind-bench --bench mldsa
  one 1fa2cb8ecd '::rind' -- -p rind-bench --bench chacha20poly1305
  one 5ca28a8de5 '::rind' -- -p rind-bench --bench hmac
  one 3e82c168e7 '::rind' -- -p rind-bench --bench chacha20poly1305
else
  one 475f0820df7 '::' -- -p moq-net --features _fuzz --bench group
  one 311400a4904 '::' -- -p moq-net --features _fuzz --bench group --bench backing
  one a0101abf586 '::' -- -p moq-net --features _fuzz --bench group
  one 6d22f96920a '::' -- -p kio --bench waiter
fi
git checkout -q -- Cargo.toml Cargo.lock; git checkout -q --detach $head; bash $HOME/work/swole/.worktrees/pr-577-spike/spikes/swolesim-cycle-model/override.sh $r > /dev/null
