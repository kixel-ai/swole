# run577.sh <moq|rind> <sim|bench> <out> : the selected benches on this host
set -e
r=$1; out=$3; mkdir -p $out; cd $HOME/work/$r/.worktrees/swole-577
if [ $r = moq ]; then sel="-p moq-net -p moq-json -p kio --features moq-net/_fuzz,moq-json/bench --bench varint --bench codec --bench channel --bench waiter --bench tasks"
else sel="-p rind-bench --bench sha2 --bench aes_gcm --bench rustls --bench rsa_priv --bench rsa_pub"; fi
start=$(date +%s)
nix develop --command ${SW:-$HOME/work/swole/.worktrees/pr-577-spike/target/release/swole} $2 --report $out/$2.json --benchmarks /tmp/r577/sel-$r.txt $sel > $out/$2.md 2> $out/$2.err || { tail -20 $out/$2.err; exit 1; }
echo "$r $2 $(($(date +%s)-start))s"
