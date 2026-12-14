# [S] Verify the Linux queue gate on main

## Goal

Two reviewed picks behind main land together at the exact tip that passed
`Queue / Check`. Ordinary merges without bypass are refused.

## Plan

Decided 2026-12-14 (afk, /quest-afk): Run Linux `just ci` on the protected
candidate. Keep the post-merge and manual checks independent.

Verify the candidate push reports success from GitHub Actions on the exact
SHA. After cutover, match the land receipts to both original heads and the
tested tip. Only then remove the pre-push hook and confirm the rules converge.

## Waiting

- kixel-ai/dotfiles: Admit this repository and `queue-build.yml@refs/heads/main`
  on the public runners. Verify [admission](https://github.com/kixel-ai/quest/issues/2100)
  and the candidate proof before requiring `Queue / Check` and starting the watcher.
