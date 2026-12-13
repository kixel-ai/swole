# [L] SwoleSim runs io_uring

## Goal

SwoleSim counts a benchmark that drives `io_uring`, instead of failing with `unsupported syscall 425` (`io_uring_setup`). Found by cutover parity on `moq` ([kixel-ai/swole#343](https://github.com/kixel-ai/swole/pull/343)): `moq-uring` `echo_quic`, `session_lite`, `timers`, `unreachable_dials`, `web_headers`, and `udp_uring` (behind its loopback sockets). [The descriptor work](https://github.com/kixel-ai/swole/pull/357) also brings `worker_turns` to `io_uring_setup` after `inotify_init1`.

## Plan

Emulate `io_uring_setup`, `io_uring_enter` and `io_uring_register` for the opcodes `moq-uring` submits, with the submission and completion rings in guest memory and completions delivered through SwoleSim's reactor, so the guest's I/O stays inside the simulation as its `epoll` does. An opcode or setup flag it does not emulate fails loudly, naming it.

## Hosts

- linux - x86_64 Linux syscalls
