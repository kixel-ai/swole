set shell := ["bash", "-euo", "pipefail", "-c"]

# List the available development commands.
default:
    @just --list

# Lint the crates, the workflows, the flake, and the quest tree.
check: _lint-env clippy _lint

_lint: _lint-env _lint-parallel

[parallel]
_lint-parallel: _lint-cargo _lint-preloads _lint-format _lint-actionlint _lint-copies _lint-action-pins _lint-tombi _lint-nixfmt _lint-quest _lint-site

_lint-env:
    #!/usr/bin/env bash
    set -euo pipefail
    fail() {
        echo "just: $1" >&2
        echo "run: nix develop --command quest gate just ci" >&2
        exit 1
    }
    [[ -n "${IN_NIX_SHELL:-}" ]] || fail "just ci must run inside the Nix development shell"
    if [[ $(uname -s) == Linux && -z ${SWOLE_TEST_STATIC_LIBC:-} ]]; then
        fail "SWOLE_TEST_STATIC_LIBC is missing from the Linux development shell"
    fi
    channel=$(yq -er '.toolchain.channel' rust-toolchain.toml) || fail "cannot read the Rust toolchain pin"
    version=$(rustc --version) || fail "cannot run rustc"
    [[ $version == "rustc $channel "* ]] || fail "$version does not match the pinned Rust $channel"

# Only the queue has the squash subjects release-plz will see on main.
_lint-commits:
    #!/usr/bin/env bash
    set -euo pipefail
    git log --format=%s origin/main..HEAD | awk '
        !/^(feat|fix|chore|docs|refactor|test|ci|perf|build|style)(\([^)]+\))?!?: / {
            print "Invalid commit subject: " $0
            bad = 1
        }
        END {
            if (bad) print "Rename the PR with a conventional title like fix(scope): summary. Use ! for breaking changes, e.g. feat!: summary."
            exit bad
        }
    ' >&2

# Validate the lock before shear can update it and fetch all targets for offline deny.
_lint-cargo: _lint-fetch _lint-dependencies _lint-swole-dependencies

_lint-fetch:
    cargo fetch --locked

[parallel]
_lint-dependencies: _lint-windows (_lint-arm "aarch64-unknown-linux-gnu") (_lint-arm "aarch64-apple-darwin") _lint-shear _lint-deny

# Check direct edges and the graph a consumer builds, including every platform and feature.
_lint-swole-dependencies:
    cargo metadata --locked --no-deps --format-version 1 | yq -p=json -r '.packages[] | select(.name == "swole") | .dependencies[] | select(.kind == null) | .name' | sort | diff -u <(printf '%s\n' inventory swole-macros) -
    cargo tree --locked -p swole --all-features --target all -e normal,build --prefix none | awk '/^(serde|libc|swolesim|cargo-swole) / { print "forbidden harness dependency:", $0; bad = 1 } END { exit bad }'

# build.rs invokes rustc directly for these libraries, bypassing Cargo's workspace lints.
_lint-preloads:
    out=$(mktemp -d); \
    trap 'rm -rf "$out"' EXIT; \
    .github/lint-preloads.sh "$out"

# The runner builds native cdylibs. Setting blake3's `no_neon` feature for its build script alone
# leaves out the C code an ARM compiler would build, while shipped builds keep it.
_lint-arm target:
    CARGO_FEATURE_NO_NEON=1 cargo clippy --locked -p swole -p swole-macros -p swolesim --all-targets --target {{quote(target)}} --target-dir target/lint-arm -- -D warnings

_lint-windows:
    cargo clippy --locked --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings

_lint-format:
    cargo fmt --all --check

_lint-shear:
    cargo shear

_lint-deny:
    cargo deny --locked --offline check licenses bans sources

_lint-actionlint:
    actionlint

_lint-copies:
    # crabx builds Windows archives from a checkout, where Git writes a symlink as a file holding its path.
    cmp LICENSE-MIT crates/cargo-swole/LICENSE-MIT && cmp LICENSE-APACHE crates/cargo-swole/LICENSE-APACHE
    cmp skills/swole/SKILL.md crates/cargo-swole/SKILL.md
    ! git ls-files -s crates/cargo-swole/LICENSE-MIT crates/cargo-swole/LICENSE-APACHE crates/cargo-swole/SKILL.md | grep -v '^100644 '

_lint-action-pins:
    # Every action pins a release's commit and names its tag, which Dependabot moves; it cannot move a branch's.
    # The public runners admit our reusable queue build only from main.
    # yq parses every form of a job's, step's, or composite step's `uses`, such as a quoted key or an inline mapping.
    find .github \( -name '*.yml' -o -name '*.yaml' \) -exec yq e --no-doc '((.jobs[]? | (.uses, .steps[]?.uses)), .runs.steps[]?.uses) | select(. != null) | filename + ":" + (line | tostring) + ": " + . + " #" + line_comment' {} + | { ! grep -vE -e '^\.github/workflows/queue\.yml:[0-9]+: kixel-ai/swole/\.github/workflows/queue-build\.yml@main #$' -e '^[^:]+:[0-9]+: (\./\S+ #.*|[^ #]+@[0-9a-f]{40} #([a-z-]+-)?v[0-9]\S*)$'; }

_lint-tombi:
    tombi format --offline --check

_lint-nixfmt:
    nixfmt --check flake.nix

_lint-quest:
    quest check

# The build fails if the page quotes something its evidence no longer holds.
_lint-site: site

# Cargo prints preload warnings from build.rs even when build.warnings cannot deny them.
warnings := """awk '{ print > "/dev/stderr" } /^warning: cargo-swole@/ { found = 1 } END { exit found }'"""

# Keep the wrapper local to Cargo so child workspaces choose their own lint policy.
lint_flags := "--config 'build.rustc-workspace-wrapper=\"clippy-driver\"' --config 'build.warnings=\"deny\"'"

# Lint the host Rust targets without building test binaries.
clippy:
    cargo clippy --color=never --locked --workspace --all-targets -- -D warnings 2>&1 | {{warnings}}

# Run the tests, which count under SwoleSim, and the harness's fixture once natively.
# Named target kinds, unlike `--all-targets`, honor a target's `test = false`.
# Any argument beyond `--no-run`, such as a test filter, narrows the run to the test harnesses:
# Cargo hands a filter to every target, and the harness-free benchmarks reject it.
# `-p` picks the packages instead of the workspace, still linting through clippy-driver, which
# gives the crates other artifacts than a plain `cargo test` would, so `just ci` reuses them.
[positional-arguments]
test *args:
    if [[ $# -eq 0 || "$*" == --no-run ]]; then select=(--tests --benches --examples); else select=(--tests); fi; \
    workspace=(--workspace); \
    for arg; do case "$arg" in --) break ;; -p* | --package | --package=*) workspace=() ;; esac; done; \
    cargo test --color=never --locked {{lint_flags}} "${select[@]}" "${workspace[@]}" "$@" 2>&1 | {{warnings}}

# On azure-arm, compare this pushed commit with the native ubuntu-24.04-arm runner.
arm-compare:
    #!/usr/bin/env bash
    set -euo pipefail
    test -z "$(git status --porcelain)" || { echo "Commit your changes first" >&2; exit 1; }
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    just _arm-oracle "$work/report"
    gh workflow run check.yml --ref "$(git symbolic-ref --short HEAD)" -f arm_oracle="$(cat "$work/report")"

# Bind the two reports to the same commit even if the branch moves before dispatch.
_arm-oracle report:
    #!/usr/bin/env bash
    set -euo pipefail
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    sha=$(git rev-parse HEAD)
    SWOLESIM_ARM_ORACLE="$work/result" cargo test --locked -p swolesim --lib {{lint_flags}} aarch64::linux::test::oracle -- --nocapture
    test -s "$work/result"
    printf '%s ' "$sha" > {{quote(report)}}
    cat "$work/result" >> {{quote(report)}}

# Run the doc tests, whose `compile_fail` proves a counter's name is checked as it compiles.
doc:
    cargo test --color=never --locked --workspace {{lint_flags}} --doc 2>&1 | {{warnings}}

# Run both test suites.
test-doc: test doc

# Run what CI runs: `ci-full`, or only the relevant linters when only docs or `site/` changed since main.
ci:
    #!/usr/bin/env bash
    set -euo pipefail
    # Only Markdown that no recipe in ci-full reads. READMEs and SKILL.md compile into the crates.
    docs='^((quest|docs)/.+|AGENTS|CLAUDE|CONTRIBUTING|VISION|crates/[^/]+/CHANGELOG)\.md$'
    site='^site/'
    # A Git failure, an empty diff, or any other path, including either end of a rename, runs it all.
    scope() {
        local base tracked untracked path has_site=0
        base=$(git merge-base origin/main HEAD) || return
        tracked=$(git diff --no-renames --name-only "$base") || return
        untracked=$(git ls-files --others --exclude-standard) || return
        [[ -n $tracked$untracked ]] || return
        while IFS= read -r path; do
            [[ -z $path ]] && continue
            if [[ $path =~ $docs ]]; then
                continue
            elif [[ $path =~ $site ]]; then
                has_site=1
            else
                return 1
            fi
        done <<< "$tracked"$'\n'"$untracked"
        if (( has_site )); then
            echo site
        else
            echo docs
        fi
    }
    case $(scope || true) in
        docs)
            echo "just ci: only docs changed since origin/main, so checking only the quest tree (just ci-full checks everything)" >&2
            exec just _lint-quest
            ;;
        site)
            echo "just ci: only site/docs changed since origin/main, so checking quest, site, and TOML (just ci-full checks everything)" >&2
            exec just _lint-env _lint-quest _lint-site _lint-tombi
            ;;
    esac
    exec just ci-full

# Lint, check a release's semver, then test, whatever changed.
ci-full: _lint semver test-doc

# Ensure a release version permits every public API change since its last published tag. Ordinary
# commits keep the published version and skip this check. The baseline source is a local tag, while
# cargo-semver-checks may still resolve its dependencies from the registry.
semver:
    #!/usr/bin/env bash
    set -euo pipefail

    version=$(yq -oy -e '.workspace.package.version' Cargo.toml)
    current_tag="swole-v$version"
    if ! git rev-parse --verify --quiet "refs/tags/$current_tag" >/dev/null; then
        echo "semver: $current_tag is not local; fetching release tags from kixel-ai/swole" >&2
        git fetch --quiet --no-tags https://github.com/kixel-ai/swole.git 'refs/tags/swole-v*:refs/tags/swole-v*'
    fi
    if git rev-parse --verify --quiet "refs/tags/$current_tag" >/dev/null; then
        echo "semver: $current_tag exists; skipping release check"
        exit 0
    fi

    tags=$(git tag --list 'swole-v*' --sort=-v:refname)

    baseline_tag=
    while IFS= read -r tag; do
        [[ "$tag" =~ ^swole-v[0-9]+\.[0-9]+\.[0-9]+$ ]] || continue
        candidate=${tag#swole-v}
        [[ "$candidate" != "$version" ]] || continue
        if [[ "$(printf '%s\n%s\n' "$candidate" "$version" | sort -V | tail -n1)" == "$version" ]]; then
            baseline_tag=$tag
            break
        fi
    done <<<"$tags"

    if [[ -z "$baseline_tag" ]]; then
        echo "semver: no published swole tag below workspace version $version" >&2
        echo "semver: this can mean a missing local tag checkout or an unreleased first version; refusing to skip" >&2
        exit 1
    fi

    echo "semver: checking swole $baseline_tag -> $current_tag"
    if cargo semver-checks --color never --package swole --baseline-rev "$baseline_tag"; then
        exit 0
    fi
    cat >&2 <<'EOF'
    semver: cargo-semver-checks failed. If its output above reports a breaking swole API change,
    semver: regenerate a too-small release PR by landing a `!` PR. Never push to the release PR branch.
    semver: Another PR queued after a release PR landed but before release-plz pushed its tag must wait
    semver: for that tag (or repair the failed release run), then retry the queue.
    EOF
    exit 1

# Run swole from the development checkout: `just run sim --out metrics.json`.
run *args:
    cargo run --locked --quiet --release --bin swole -- {{ args }}

# Publish a release PR that landed: release.yml runs it with a GitHub App token.
release:
    #!/usr/bin/env bash
    set -euo pipefail
    : "${GITHUB_TOKEN:?release needs a GitHub token}"
    # release-plz publishes only a release PR's commit (release_always = false), so try each commit that
    # changed the workspace's version since the last release, oldest first: a later push can replace the
    # run a release PR's own push started, and the merge queue can land more PRs behind it. An unpublished
    # release PR publishes at its commit alone, keeping later changes out of it; every other commit does nothing.
    last=$(git describe --tags --abbrev=0 --match 'swole-v*' 2>/dev/null || true)
    start=$(git symbolic-ref --quiet --short HEAD || git rev-parse HEAD)
    trap 'git checkout --quiet "$start"' EXIT
    range=(HEAD)
    [[ -z "$last" ]] || range=("$last..HEAD")
    for commit in $(git rev-list --first-parent --reverse "${range[@]}" -- Cargo.toml); do
        git checkout --quiet --detach "$commit"
        release-plz release --git-token "$GITHUB_TOKEN"
    done

# Build swole.kixel.me into .tmp/site from site/public and the runs in site/evidence.
site:
    python3 site/build.py

# Publish it. Needs CLOUDFLARE_ACCOUNT_ID and CLOUDFLARE_API_TOKEN.
deploy-site *args: site
    WRANGLER_SEND_METRICS=false nix shell --inputs-from . nixpkgs#wrangler -c wrangler deploy --config site/wrangler.jsonc {{ args }}

# Apply formatters without changing program behavior.
fix:
    cargo clippy --locked --fix --allow-staged --allow-dirty --workspace --all-targets
    cargo fmt --all
    cargo shear --fix
    tombi format --offline
    nixfmt flake.nix
