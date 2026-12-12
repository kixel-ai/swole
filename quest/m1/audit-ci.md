# [M] Audit scheduled CI and cold builds

## Goal

Scheduled, release, and dispatched CI runs only essential signal, and every job runs warm. Table each such workflow and job by 30-day pass rate, p50 duration, cache hit rate per layer (Nix binary cache, mbx, `quest test`), and job-hours, read from forge history; fix cold builds and always-red jobs at their root cause, delete jobs whose platform, feature, and target another job covers (noting their job-hours), and leave dropping a platform or target to the maintainer. Record baselines and kept exclusions in this quest's Plan for the next run.

## Plan

- Decided 2026-12-02 (maintainer, /quest-run): keep the CI audit quest

## Role

- advice

## Required

- [m0](/quest/m0/README.md) - the audit runs after it
