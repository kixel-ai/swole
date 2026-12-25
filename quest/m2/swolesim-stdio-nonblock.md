# [S] Emulate nonblocking flags on inherited stdio in SwoleSim

## Goal

A Node program that prints to stdout/stderr or fails with an error message runs under `swole sim` with its output and exit status intact instead of panicking on `unsupported ioctl request 0x5421` (`FIONBIO`) and hiding errors.

Non-goal: simulating nonblocking I/O on arbitrary host file descriptors.

## Plan

Decided 2026-12-25 (triage, `/quest-import`): ✅ finish the Node support shipped in [#415](https://github.com/kixel-ai/swole/pull/415) by emulating `FIONBIO`, `F_SETFL`, and `F_GETFL` on inherited stdout/stderr while leaving the host pipe blocking and refusing changes in a measured call (rejected: closing alongside [#416](https://github.com/kixel-ai/swole/issues/416)/[#417](https://github.com/kixel-ai/swole/issues/417) since `rust2`'s counted programs print nothing; inline fix, which spans `dup`/`fork`/`execve` state propagation).

Implementation guidance:

- In `crates/cargo-swole/src/swolesim/dispatch.rs` (matching the flag handling in `crates/cargo-swole/src/swolesim/reactor.rs`):
  - Track the guest's `O_NONBLOCK` flag for inherited standard streams (`stdout`/`stderr`, and `stdin` if needed) across `ioctl(..., FIONBIO, ...)`, `fcntl(..., F_SETFL, ...)`, and `fcntl(..., F_GETFL)`.
  - Propagate that emulated flag across `dup`/`dup2`/`dup3`/`F_DUPFD`/`F_DUPFD_CLOEXEC`, `fork`/`clone`, and `execve`, keeping duplicated descriptors sharing the same open-file-description state and cleaning up on `close`.
  - Leave the underlying host pipe blocking so host timing never causes short writes and every write completes deterministically.
  - Keep refusing `FIONBIO`/`F_SETFL` changes inside a measured call (`d.mode != 0`), and keep failing loud on nonblocking requests against other host descriptors.
- Update `docs/reference.md` beside the existing pipe/descriptor contract to note the emulated `O_NONBLOCK` flag on inherited standard streams.
- Add tests covering a deterministic guest binary issuing `FIONBIO`, `F_SETFL`, and `F_GETFL` on stdout/stderr across `dup`/`dup2`/`F_DUPFD`, `fork`, and `execve` (verifying output, exit status, measured-call refusal, and non-stdio host-fd failure), plus verify `swole sim --program "node -e 'console.log(1)'"` on a host with Node.

## Closes

- [#419](https://github.com/kixel-ai/swole/issues/419)
