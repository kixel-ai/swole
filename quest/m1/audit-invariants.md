# [L] Audit invariants

## Goal

Rank the invariants that matter most by violation cost (stating what must hold, where code relies on it, and what breaks if false), with `sim`'s bit-exact repeatability and the fail-on-untrusted-measurement rules in `AGENTS.md` first. Verify each through types, property tests, model checks, or controlled event sequences, showing every new check fails on a scratch broken variant first; keep minimal failing inputs as regression tests or fix quests, and record coverage and gaps in this quest's Plan for the next run.

## Role

- advice

## Required

- [m0](/quest/m0/README.md) - the audit runs after it
