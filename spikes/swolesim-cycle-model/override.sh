# points a scratch consumer worktree at the spike's harness, uncommitted
set -e
S=$HOME/work/swole/.worktrees/pr-577-spike
sed -i -E "s#^swole = \{ git = .*#swole = { path = \"$S/crates/swole\" }#" $HOME/work/$1/.worktrees/swole-577/Cargo.toml
grep -n '^swole = ' $HOME/work/$1/.worktrees/swole-577/Cargo.toml
