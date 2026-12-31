h=$1; S=$HOME/work/swole/.worktrees/pr-577-spike; R=/tmp/r577
suite() { # suffix binary warm
  export SW=$R/$2 SWOLE_SPIKE_WARM=$3
  for r in moq rind; do bash $HOME/work/swole/.worktrees/pr-577-spike/spikes/swolesim-cycle-model/run.sh $r sim $R/$r-$h-$1; cp $R/$r-$h/bench.json $R/$r-$h-$1/; done
  mkdir -p $R/syn-$h-$1; (cd $S; nix develop --command $SW sim --report $R/syn-$h-$1/sim.json -p swole --bench cycles >/dev/null 2>$R/synf.err) || tail -3 $R/synf.err; cp $R/syn-$h/bench.json $R/syn-$h-$1/; }
suite c2 v2-cold 1; suite c2b v2-cold 1; suite c2c v2-cold 1; suite v2w1 v2-warm 1; suite v2w8 v2-warm 8; suite v2n v2-narrow 1; suite base base 1
unset SW SWOLE_SPIKE_WARM
echo SUITES DONE
bash $HOME/work/swole/.worktrees/pr-577-spike/spikes/swolesim-cycle-model/commits.sh rind $h; bash $HOME/work/swole/.worktrees/pr-577-spike/spikes/swolesim-cycle-model/commits.sh moq $h; echo DIFFS DONE
