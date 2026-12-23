# [XL] Audit agent instructions

## Goal

Every file agents load from this repository (`AGENTS.md`, `CONTRIBUTING.md`, skills, and hook context) is concise, consistent, aligned with current Claude Code and Codex guidance, and effective in evidence: review findings, ClickHouse telemetry (`quest query`), and cross-host transcripts (`every-host`). Cut contradictions, duplicates, broken commands, and rules ignored in evidence, replacing enforceable prose with structure; report `quest`-shipped files upstream as issues. Record the cutoff, hosts read, and sizes per harness in this quest's Plan for the next run.

## Plan

Baseline from the second run, [kixel-ai/swole#426](https://github.com/kixel-ai/swole/pull/426):

- It read through 2026-12-22 at `0cc50d40` (with [kixel-ai/swole#415](https://github.com/kixel-ai/swole/pull/415) and [kixel-ai/swole#420](https://github.com/kixel-ai/swole/pull/420) landing on `main` right after). Previous baseline was 2026-11-26 at `863128c` ([kixel-ai/swole#7](https://github.com/kixel-ai/swole/pull/7)).
- Telemetry (`quest query`, replacing removed `quest usage`): 2,999 swole sessions (1,891 Claude, 1,019 Codex, 88 AGY, 1 Grok), 1,293 review rounds across 265 merged PRs since 2026-11-26.
- Transcripts (`every-host`, replacing removed `quest messages --since`) read on 7 reachable hosts (`desktop`, `fedora`, `nixos`, `mini`, `windows`, `azure-x64`, `azure-arm`; `kixtop` was unreachable): 1,499 Claude Code and 990 Codex swole transcripts.
- Loaded sizes:
  - `AGENTS.md`: 3,110 bytes after the run (3,620 before).
  - `CONTRIBUTING.md`: 1,544 bytes after the run (2,749 before), read on demand.
  - `.claude/settings.json`: 222 bytes.
  - Skill stubs: 13 per harness, 1,994 description characters in all (max 246); 6,347 bytes under `.claude/skills/` and 4,394 bytes under `.agents/skills/`.
  - Claude Code loads the root `AGENTS.md` natively (no `CLAUDE.md` exists), joined with the host's 5,877-byte `~/.claude/CLAUDE.md` (~9.0 KB) plus `quest hook` SessionStart context (8,150 bytes + 4,918 bytes `# Nix`/`# Rust` packs = 13,068 bytes JSON).
  - Codex joins root `AGENTS.md` with the host's 5,877-byte `~/.codex/AGENTS.md` (~8.8 KiB of its 32 KiB `project_doc_max_bytes`), plus `quest hook --codex` SessionStart context (13,341 bytes JSON).
  - Antigravity loads root `AGENTS.md` plus `quest hook --agy` SessionStart context.
- Guidance was checked 2026-12-22: `quest guide prompting`, current Claude Code (`CLAUDE.md`/`AGENTS.md` fallback, 1,536-char per-skill description cap and ~15,000-char / 1% listing budget, `Bash(cmd *)` wildcard permissions), and OpenAI Codex (`AGENTS.md` precedence, 32 KiB `project_doc_max_bytes`, `.agents/skills`).
- Evidence-backed edits in this run:
  - `AGENTS.md`: tightened opening and `skipped_by_sim` exception; kept `in nix develop` for `just ci` (needed for lint tools outside `quest`/`direnv`); surfaced conventional-commit PR titles for `release-plz` where agents see it (7 of the last 15 merged PRs landed without one, and [kixel-ai/swole#405](https://github.com/kixel-ai/swole/pull/405) carried a stray `docs!:`).
  - `CONTRIBUTING.md`: dropped the ignored 5-section PR template (`## Problem`/`## Approach`/`## Alternatives` appeared in only 21-25% of recent merged PRs and `## Follow-ups` duplicated `quest context`), keeping swole's public surface list; updated `# Landing` for the live `Queue / Check` merge queue; trimmed `# Releasing` to non-obvious constraints not already in `.github/workflows/release.yml`.
- Kept unchanged: `.claude/settings.json`, `docs/agent-workflow.md` (verified against `crates/cargo-swole/src/`), and `quest`-shipped skill stubs (`quest-advice/SKILL.md` is already updated upstream in `quest` past pinned `v0.39.16`). No upstream `quest` issues needed filing.

Out of scope: rust2's history before the move belongs to rust2's own audit. The skill stubs and the `Quests:` line in `AGENTS.md` are `quest`'s, fixed at its source.

Check first:

- whether PR titles adopt conventional-commit prefixes after surfacing the `release-plz` rule in `AGENTS.md` (and no non-breaking PR carries `!`);
- whether the next `chore: bump quest` refreshes `quest-advice/SKILL.md` to match current `quest init`;
- if a `RISK.md` arrives, that no `## Automatic` class covers `AGENTS.md`, `CONTRIBUTING.md`, `.claude/`, or `.agents/`.

## Role

- advice

## Scheduled

- 2026-12-29 - a week after the previous run

## Required

- [After m1](/quest/m2/README.md) - runs once per milestone
