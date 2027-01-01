#!/usr/bin/env bash
# Prints whether every crate's tag for the checked-out workspace version exists, as a step output.
set -euo pipefail
version="$(awk '
	/^\[workspace\.package\]$/ { in_workspace_package = 1; next }
	in_workspace_package && /^\[/ { exit }
	in_workspace_package && /^version = / {
		gsub(/"/, "", $3)
		print $3
		exit
	}
' Cargo.toml)"
if [[ -z "$version" ]]; then
	echo "workspace version is missing from [workspace.package]" >&2
	exit 1
fi

missing=()
for crate in swole swole-macros swolesim cargo-swole; do
	tag="${crate}-v${version}"
	if git rev-parse --verify --quiet "refs/tags/${tag}" >/dev/null; then
		continue
	fi
	# A new companion has no tag for versions published before it joined the workspace.
	# Always require the runner's tag so a version bump still builds every target.
	history="$(git tag --list "${crate}-v*")"
	if [[ "$crate" == cargo-swole || -n "$history" ]]; then
		missing+=("$tag")
	fi
done

if ((${#missing[@]} == 0)); then
	echo "all_tags_exist=true"
	echo "all required release tags exist for workspace version ${version}" >&2
else
	echo "all_tags_exist=false"
	printf 'missing release tags for workspace version %s: %s\n' "$version" "${missing[*]}" >&2
fi
