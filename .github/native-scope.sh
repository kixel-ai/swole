#!/usr/bin/env bash
# Decides when Check can skip macOS and Windows, and proves on those hosts that it may.
#   skip <base>      succeeds only if nothing changed since <base> outside `unaffected`
#   verify <dep>...  fails if rustc's dep-info names an `unaffected` file, so the host compiles it
#
# The two make the skip sound. A file the host starts to compile is reached through one it already
# compiles, whose change runs the jobs, and `verify` then fails until this list drops the file.
# Every failure, unknown path, and change to this list runs the jobs.
set -euo pipefail
export LC_ALL=C

# Git glob pathspecs.
unaffected=(
	# Docs and site, which a push check.yml's paths-ignore skips leaves in the next one's diff.
	'quest/**'
	'docs/**'
	'site/**'
	AGENTS.md
	CLAUDE.md
	CONTRIBUTING.md
	VISION.md
	'crates/*/CHANGELOG.md'
	# Preloads build.rs builds only for Linux. Apple's use allocs.rs, lock.rs and pinned.rs.
	crates/cargo-swole/preload_bench.rs
	crates/cargo-swole/preload_linux.rs
	crates/cargo-swole/preload_math.rs
	crates/cargo-swole/preload_test.rs
	crates/cargo-swole/test_shim.rs
	# Modules declared under a Linux `cfg`.
	crates/cargo-swole/src/cores.rs
	'crates/cargo-swole/src/cores/**'
	crates/cargo-swole/src/inspect/disasm/{arm,x86,table}.rs
	crates/cargo-swole/src/inspect/disasm/{arm,x86}/'**'
	crates/cargo-swole/src/mapped_libc.rs
	'crates/cargo-swole/src/swolesim/**'
	crates/cargo-swole/tests/integration/common/bench_lock.rs
	crates/cargo-swole/tests/integration/inspect.rs
	crates/cargo-swole/tests/integration/run.rs
	'crates/cargo-swole/tests/integration/run/**'
	# implementation.rs and its modules.
	crates/swolesim/src/implementation.rs
	crates/swolesim/src/{body,cpuid,fds,heap,jit,loader,mem,observe,process,reactor,signal}.rs
	crates/swolesim/src/{state,symbols,syscall,test,test_support,thread,x86_state}.rs
	crates/swolesim/src/{body,dispatch,fds,jit,loader,mem,process,reactor,signal,syscall,test}/'**'
	'crates/swolesim/src/aarch64/linux/**'
)

case ${1-} in
	skip)
		git merge-base --is-ancestor "$2" HEAD || {
			echo "the base is no commit in this checkout's history" >&2
			exit 1
		}
		# Renames off, so a moved file counts at both of its paths.
		changed=$(git diff --no-renames --name-only "$2" HEAD)
		[[ -n $changed ]]
		rest=$(git diff --no-renames --name-only "$2" HEAD -- . "${unaffected[@]/#/:(exclude,glob)}")
		if [[ -n $rest ]]; then
			printf 'can affect macOS or Windows:\n%s\n' "$rest" >&2
			exit 1
		fi
		;;
	verify)
		shift
		[[ $# -gt 0 ]] || {
			echo "usage: $0 skip <base> | verify <dep>..." >&2
			exit 2
		}
		listed=$(git ls-files -- "${unaffected[@]/#/:(glob)}" | sort)
		# Split the Makefile rules into paths with `/` separators and no `..`.
		# shellcheck disable=SC2020 # Each character maps to the one at its position.
		compiled=$(cat "$@" | tr -s '\\ \r' '/\n\n' |
			sed -E -e 's/:$//' -e ':a' -e 's#[^/]+/\.\./##' -e 'ta' | sort -u)
		roots=(
			crates/swole/src/lib.rs
			crates/swolesim/src/lib.rs
			crates/cargo-swole/src/lib.rs
			crates/cargo-swole/tests/integration/main.rs
		)
		if [[ $(uname -s) == Darwin ]]; then
			roots+=(
				crates/cargo-swole/interpose.rs
				crates/cargo-swole/test_interpose.rs
			)
		fi
		for root in "${roots[@]}"; do
			grep -qxF "$root" <<<"$compiled" || {
				echo "no dep-info names $root, so it proves nothing" >&2
				exit 1
			}
		done
		both=$(comm -12 <(echo "$listed") <(echo "$compiled"))
		if [[ -n $both ]]; then
			printf 'this host compiles files that .github/native-scope.sh skips it for:\n%s\n' "$both" >&2
			exit 1
		fi
		;;
	*)
		echo "usage: $0 skip <base> | verify <dep>..." >&2
		exit 2
		;;
esac
