# [S] Adopt quest.lib.mkFlake and kixel-ai/quest setup-nix action

## Goal

`flake.nix` delegates shared flake scaffolding (`flake-utils`, `rust-overlay`, `mbx` shell hook, and Quest tree check) to `quest.lib.mkFlake` so `flake.lock` holds a single `rust-overlay` input and `nix flake check` passes cleanly, and CI workflows install Nix through `kixel-ai/quest/.github/actions/setup-nix` instead of duplicating `.github/actions/nix/action.yml`.

Non-goals: changing `cargo-swole`'s Nix package build, runtime closure constraints (`disallowedReferences = [ toolchain ]`), or `just ci` recipe behavior; dropping `packages.quest` (which `.github/workflows/nix-cache.yml` executes via `nix run .#quest`).

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan`, delegated): ✅ track [#451](https://github.com/kixel-ai/swole/issues/451) and [#446](https://github.com/kixel-ai/swole/issues/446) in one `m2` quest adopting `quest.lib.mkFlake` and `kixel-ai/quest/.github/actions/setup-nix` (which removes swole's standalone `rust-overlay` input and closes both issues together), while preserving `packages.{default,cargo-swole,quest}` and existing dev-shell tools (rejected: fixing `#446` alone with `rust-overlay.follows` only to rewrite `flake.nix` again for `#451`; leaving `#451` and `#446` untracked outside `quest/`).

Implementation guidance:

- **Adopt `quest.lib.mkFlake` (`flake.nix`, `flake.lock`):**
  - Bump `flake.lock`'s `quest` input if needed to a tagged release carrying `quest.lib.mkFlake` and `.github/actions/setup-nix` (verified present at `kixel-ai/quest` `v0.39.33`).
  - Keep `inputs` minimal (`quest.url = "github:kixel-ai/quest"` and `nixpkgs.follows = "quest/nixpkgs"`), dropping direct `flake-utils` and `rust-overlay` inputs and the inline `mbx setup --status` `shellHook` (which `quest.lib.mkFlake` already provides via `quest.lib.mbxShellHook`).
  - In `perSystem`:
    - Build `cargo-swole` identically (`pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml`, `RUSTFLAGS = "--remap-path-prefix=${toolchain}=/rustc"`, `disallowedReferences = [ toolchain ]`, and Linux `binutils-unwrapped` wrapper unless [inspect-iced-x86-disasm](/quest/m2/inspect-iced-x86-disasm.md) has already removed it).
    - Keep `packages = { default = cargo-swole; inherit cargo-swole; quest = quest.packages.${system}.default; }` so `.github/workflows/nix-cache.yml`'s `nix run .#quest` and external consumers keep working.
    - Keep `checks.quest-tree` alongside `mkFlake`'s `checks.quest` if external tooling reads it (per [audit-code](/quest/m3/audit-code.md)), or verify no consumer references `checks.quest-tree` before retiring the alias.
    - Pass `rust = { extensions = [ ]; tools = false; }` (so `rust-toolchain.toml` stays authoritative without adding unused `llvm-tools`, `cargo-nextest`, `cargo-deny`, or `cargo-sort` to CI dev shells) and provide swole-specific dev-shell packages not already in `mkFlake`'s base/lint presets (`cargo-shear`, `release-plz`, `yq-go`, `tombi`, and Linux `binutils` until `inspect-iced-x86-disasm` lands) via `shell.packages`.
  - Run `nix flake lock` and verify `flake.lock` contains only one `rust-overlay` node (no `rust-overlay_2`).
- **Replace `.github/actions/nix` with `kixel-ai/quest/.github/actions/setup-nix`:**
  - Replace `./.github/actions/nix` in `.github/workflows/check.yml` (both `macos` and `kodecs`'s `./swole/.github/actions/nix`), `.github/workflows/nix-cache.yml`, and `.github/workflows/release.yml` with `kixel-ai/quest/.github/actions/setup-nix@<40-char-sha> # v0.39.x` (matching `justfile`'s pinned-action tag rule).
  - Delete `.github/actions/nix/action.yml`, drop `.github/actions/nix/**` from `.github/workflows/nix-cache.yml`'s `paths`, and remove the obsolete `.github/actions/nix` exclusion from [audit-code](/quest/m3/audit-code.md).
- **Verification:** Run `nix flake check`, `nix build .#cargo-swole`, verify `flake.lock` holds a single `rust-overlay` node, and run `just ci` (including `actionlint`, `nixfmt --check`, and the pinned-action check).

## Closes

- [#451](https://github.com/kixel-ai/swole/issues/451)
- [#446](https://github.com/kixel-ai/swole/issues/446)

## Related

- [inspect-iced-x86-disasm](/quest/m2/inspect-iced-x86-disasm.md) - also updates `flake.nix` to remove `binutils-unwrapped`
- [audit-code](/quest/m3/audit-code.md) - tracks kept `flake.nix` outputs and `.github/actions/nix` exclusion
