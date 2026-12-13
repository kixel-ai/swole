# [L] SwoleSim runs loopback TCP and UDP sockets

## Goal

SwoleSim counts a benchmark that talks to itself over `AF_INET` or `AF_INET6` loopback, instead of failing with `unsupported socket domain 2`. Found by cutover parity on `moq` ([kixel-ai/swole#343](https://github.com/kixel-ai/swole/pull/343)): `moq-relay` `auth` and `http_auth`, `moq-tokio` `fanout`, and `moq-uring` `udp_tokio` and `udp_uring`.

## Plan

Emulate loopback stream and datagram sockets inside SwoleSim's reactor, as it emulates `socketpair` since [PR #350](https://github.com/kixel-ai/swole/pull/350): `bind` to `127.0.0.1` or `::1` (an ephemeral port picked deterministically), `listen`, `accept4`, `connect`, `sendto`/`sendmsg`/`sendmmsg`, `recvfrom`/`recvmsg`/`recvmmsg`, `getsockname`, `getpeername`, `setsockopt`/`getsockopt` for the options these benchmarks set (GRO and GSO among them), and readiness through `epoll`. No host socket is made, so nothing outside the guest reaches a count; a non-loopback address fails loudly.

## Hosts

- linux - x86_64 Linux syscalls
