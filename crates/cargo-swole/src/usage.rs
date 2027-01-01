//! What `swole --help` and each benchmarking subcommand's `--help` print, a page for each that lists
//! only the options it takes. `test`, `check`, and `doctor` keep theirs beside their parsers.

/// How `sim`, `bench`, and `list` choose benchmarks by name.
macro_rules! names {
	() => {
		"  --filter <pattern>      only names containing <pattern>; repeat to match any of several, each
                          of which must match
  --benchmarks <file|->   only these exact names, one per line, from a file or stdin (-), each of
                          which must match; cannot be combined with --filter"
	};
}

/// Cargo's own flags, as every subcommand that builds takes them.
macro_rules! selectors {
	() => {
		"\
Cargo selectors (Cargo's other flags go after --, as in -- --locked):
  -p, --package <name>    only this package's benchmarks; repeat for each
  --bench <name>          only this benchmark target's; repeat for each
  --features <list>       build with these features, separated by commas
  --all-features          build with every feature
  --no-default-features   build without the default features
  --manifest-path <path>  the Cargo.toml to build"
	};
}

pub(crate) const SWOLE: &str = "\
usage: swole <command> [options]

Runs a Cargo workspace's benchmarks, written with swole's harness. swole <command> --help lists
a command's options, with examples.

commands:
  sim [<base>]                     count each benchmark under SwoleSim, the same on any host that
                                   shares its fingerprint (x86_64 or aarch64
                                   Linux with glibc)
  bench [<base>]                   time each benchmark by wall clock, with basic perf counters on
                                   x86_64 or aarch64 Linux with glibc when available
  inspect <benchmark> [<base>]     show one benchmark's hottest functions, source lines, and
                                   instructions (x86_64 or aarch64 Linux with glibc)
  list                             build the benchmarks and print their names, running none
  test [<filter>...]               run the workspace's tests
  check                            build and lint the workspace's tests, running none
  fingerprint sim|bench            print the label this host's results compare under
  doctor                           report what this host lets swole measure and test, and how to
                                   grant what it lacks
  skill                            print the agent skill: how to write, run, and read benchmarks
  help, --version                  print this, or swole's version

With <base>, a git commit, sim, bench, and inspect measure it too and print each change. Such
comparisons share one worktree per Git repository under ~/.cache/swole.";

pub(crate) const SIM: &str = concat!(
	"\
usage: swole sim [<base>] [options] [selectors] [-- cargo bench args...]
       swole sim [<base>] [--build <command>] --program <command>... [options]

Counts each benchmark's instructions and estimates its cycles under SwoleSim, the same on any host
that shares its fingerprint. Needs x86_64 or aarch64 Linux with glibc. With <base>, a git commit,
counts it too and prints each change.

examples:
  swole sim
  swole sim main

options:
",
	names!(),
	"
  --allow-missing         report names or patterns nothing matches and count the rest, failing
                          when nothing matches at all (no <base>)
  --json                  print one JSON object on stdout instead of Markdown: every measure of
                          every benchmark, by name
  --report <file>         write that same JSON to a file, keeping the Markdown on stdout
  --out <file>            write a fingerprinted metrics.json time series of the headline measures:
                          instructions, estimated cycles, heap allocations, and recorded counts
                          (no <base>)
  --all-details           print every measure of every benchmark; otherwise a suite of more than 10
                          prints only what moved, and without <base> only its 50 costliest
                          (not with --json)
  --jobs <n>              how many benchmarks count at once (default: every core)
  --build <command>       a shell command that builds the programs, run first (with --program)
  --program <command>     count a shell command instead of the workspace's benchmarks: a program
                          whose benchmarks run through swole or bracket themselves with
                          Callgrind's client requests; repeat for each

",
	selectors!()
);

pub(crate) const BENCH: &str = concat!(
	"\
usage: swole bench [<base>] [options] [selectors] [-- cargo bench args...]

Times each benchmark by wall clock on this host, one at a time, with basic perf counters on x86_64
or aarch64 Linux with glibc when available. With <base>, a git commit, pairs its samples with the
working tree's and prints each change. A `hint:` line names each limit this host puts on a run (see
swole doctor).

examples:
  swole bench
  swole bench main --report bench.json

options:
",
	names!(),
	"
  --json                  print one JSON object on stdout instead of Markdown: every measure of
                          every benchmark, by name
  --report <file>         write that same JSON to a file, keeping the Markdown on stdout
  --out <file>            write a fingerprinted metrics.json time series of the headline measures:
                          time, heap allocations, and recorded counts
  --all-details           print every measure of every benchmark; otherwise a suite of more than 10
                          prints only what moved (not with --json)

",
	selectors!()
);

pub(crate) const INSPECT: &str = concat!(
	"\
usage: swole inspect <benchmark> [<base> | --base-dir <folder>] [--json] [selectors] [-- cargo bench args...]
       swole inspect --native <benchmark> [--json] [selectors] [-- cargo bench args...]

Runs one benchmark under SwoleSim and prints its hottest source lines and functions, each
function's code size, and annotated disassembly. Needs x86_64 or aarch64 Linux with glibc, and
--native x86_64 Linux. <benchmark> is a name from swole list, or any part of one that names only
one. With <base>, a git commit, prints each change from it.

examples:
  swole inspect checksum
  swole inspect checksum main

options:
  --base-dir <folder>     compare with a prepared folder, built in place, instead of a commit
  --native                sample the benchmark on this host's hardware instead, with precise cycles
                          (Intel PEBS or AMD IBS), aiming for 20,000 samples within 10 s; shares
                          can move with load, and it takes no <base>
  --json                  print one JSON object on stdout, the whole profile, instead of text

",
	selectors!()
);

pub(crate) const LIST: &str = concat!(
	"\
usage: swole list [options] [selectors] [-- cargo bench args...]

Builds the benchmarks and prints each one's name on a line, as --benchmarks reads them, measuring
none.

examples:
  swole list
  swole list --filter decode --json

options:
",
	names!(),
	"
  --json                  print one JSON object on stdout instead: the benchmarks, their targets,
                          and the targets swole skipped

",
	selectors!()
);

pub(crate) const FINGERPRINT: &str = "\
usage: swole fingerprint sim|bench

Prints the label this host's results of that mode carry, and on stderr what it hashes. Results
compare only under one label.

examples:
  swole fingerprint sim
  swole fingerprint bench";

pub(crate) const SKILL: &str = "\
usage: swole skill

Prints the agent skill for this version of swole, a SKILL.md: how to write, run, and read
benchmarks.";

#[cfg(test)]
mod test;
