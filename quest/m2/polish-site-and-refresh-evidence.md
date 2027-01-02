# [S] Refresh swole.kixel.me evidence to v0.6.1 and fix landing-page bugs

## Goal

Bring [swole.kixel.me](https://swole.kixel.me) (`site/`) up to the shipped `v0.6.1` release before public launch—fixing the degenerate zero-width sampled range rendered on the live homepage, stale `v0.5.0` evidence, heap-allocation qualification, and HTML/JS edge bugs—and update `Cargo.toml`'s homepage metadata for the next crates.io release without blocking launch on CI or Nix plumbing.

Non-goals: redesigning the site layout or copy; cutting a new crates.io release just for `Cargo.toml` `homepage`; changing `flake.nix`, `justfile`, or GitHub workflows (tracked separately in [ci-native-scope-and-site-lint-fast-path](/quest/m3/ci-native-scope-and-site-lint-fast-path.md)); deploying to Cloudflare before maintainer spot-check.

## Plan

Decided 2027-01-01 (orchestrator, `/quest-plan` after post-`#623` PR audit):

- ✅ Gate [announce-swole](/quest/m2/announce-swole.md) on a focused visitor-facing site polish quest refreshing `site/evidence/` from `v0.5.0` to `v0.6.1`, fixing the degenerate `~163732 (163732 to 163732)` range and HTML/JS bugs, and updating `Cargo.toml` `homepage = "https://swole.kixel.me"` for future releases, while moving `flake.nix`/`justfile`/`check.yml` site CI scoping into `m3` so CI plumbing cannot delay launch (rejected: announcing with `v0.5.0` evidence and a zero-width sampled range on the homepage; bundling CI/Nix plumbing into the launch gate).

Implementation steps:

1. **Refresh `site/evidence/` on released `v0.6.1` (`site/evidence/`):**
   - Re-run the evidence capture harness against `v0.6.1` (replacing `v0.5.0`, which carried the reverted zygote fork-server, translator bugs, and `inspect` schema v2) on the same kind of loaded host and Criterion version described in `site/public/index.html:70-73` and `site/evidence/README.md`, OR update those hard-coded host/Criterion lines in both files to accurately match the capture machine and Criterion version (never leaving stale machine claims next to fresh numbers).
   - Build the rendered output `.tmp/site/index.html` from the `site/public/index.html` template via `just site` (never overwriting the template with rendered output, and retake `site/public/og.png` if the barbell changes).
   - Resolve the degenerate `~163732 (163732 to 163732)` output in `site/evidence/refusals.txt:4` (produced intentionally by `metrics.rs:736` whenever sampled bounds coincide): either update `site/evidence/`'s threaded fixture (`benches/threads.rs::fan_out`) to a real threaded workload whose sampled range varies across runs, or have `site/build.py` collapse equal bounds cleanly in the rendered card when bounds coincide—never hand-editing raw evidence files.

2. **Fix visitor-facing copy, metadata, and HTML/JS edge bugs (`site/`, `Cargo.toml`):**
   - Qualify `site/public/index.html:160` (`Counts heap allocations`) to match `README.md:155`: call sites in `sim`, totals in `bench`.
   - Update `Cargo.toml:8` from `homepage = "https://github.com/kixel-ai/swole"` to `homepage = "https://swole.kixel.me"` (taking effect on crates.io in the next release; published `v0.6.1` crate metadata is fixed).
   - Escape all interpolated text with `html.escape` in `site/build.py:218-237` (currently `assembly` only escapes `&`, breaking on Rust `<T>` generics, and `functions`, `sites`, `refuse-*`, and `values` are unescaped), and assert `len(rows) <= len(colors)` in `site/build.py:139-155` so extra barbell rows fail loudly instead of silently truncating.
   - Make the no-JS install copy button (`site/public/index.html:40`) degrade cleanly without JS (e.g., matching `#toggle` / copy-prompt progressive enhancement or keeping selectable plain `<code>` when JS is off), and clear `button.style.minWidth` on timeout in `site/public/site.js:57` so resizing to `<600px` after clicking cannot cause horizontal overflow.

3. **Verify:**
   - Run `just site`, inspect the generated `.tmp/site/index.html` (confirming `v0.6.1`, accurate host/Criterion copy, non-degenerate refusal display, valid escaping, and clean desktop/mobile rendering), and pass `nix develop --command quest gate just ci`.

## Hosts

- linux
- x86_64

## Related

- [ci-native-scope-and-site-lint-fast-path](/quest/m3/ci-native-scope-and-site-lint-fast-path.md) - moves `pkgs.python3` into `flake.nix` and adds a `site/**` CI fast path running `_lint-site`
