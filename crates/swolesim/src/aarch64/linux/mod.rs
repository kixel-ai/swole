//! Linux AArch64 guest ABI and fixed launch layout.

mod elf;
mod heap;
mod mem;
mod signal;
mod sysreg;
#[cfg(test)]
mod test;

pub use elf::{Auxv, Loaded, fits, load};
pub use heap::{Allocator, Heap};
pub use mem::{GuestMemory, Map};
pub use signal::{Aarch64SigContext, SIGFRAME_SIZE, recover_signal_frame, write_signal_frame};
pub use sysreg::read_system_register;

pub const PAGE: u64 = 4096;
pub const FILES: u64 = 0x1000_2000_0000;
pub const FILES_END: u64 = 0x1000_6000_0000;
pub const ANON: u64 = 0x2000_0000_0000;
pub const ANON_END: u64 = 0x2800_0000_0000;
pub const BRK: u64 = 0x3000_0000_0000;
pub const ENV: u64 = 0x3800_0000_0000;
pub const TLS: u64 = 0x3900_0000_0000;
pub const STACK_TOP: u64 = 0x4000_0000_0000;
pub const STACK_SIZE: u64 = 0x0400_0000;
pub const STACK_BUDGET: usize = 1 << 20;
pub const ENV_STRIDE: u64 = 32 * 4096;

/// Linux AArch64 syscall numbers.  These are the stable asm-generic numbers used by
/// `aarch64-unknown-linux-gnu`; they are kept here instead of using the host libc constants so a
/// cross-built simulator can never accidentally dispatch through the host ABI.
pub mod syscall {
	pub const GETRANDOM: u64 = 278;
	pub const CLOCK_GETTIME: u64 = 113;
	pub const MMAP: u64 = 222;
	pub const MUNMAP: u64 = 215;
	pub const MPROTECT: u64 = 226;
	pub const BRK: u64 = 214;
	pub const RT_SIGRETURN: u64 = 139;
	pub const EXIT: u64 = 93;
	pub const EXIT_GROUP: u64 = 94;
	pub const FUTEX: u64 = 98;
	pub const IO_URING_SETUP: u64 = 425;
	pub const IO_URING_ENTER: u64 = 426;
	pub const IO_URING_REGISTER: u64 = 427;
	pub const OPENAT: u64 = 56;
	pub const CLOSE: u64 = 57;
	pub const LSEEK: u64 = 62;
	pub const READ: u64 = 63;
	pub const WRITE: u64 = 64;
	pub const PREAD64: u64 = 67;
	pub const READLINKAT: u64 = 78;
	pub const NEWFSTATAT: u64 = 79;
	pub const FSTAT: u64 = 80;
	pub const EPOLL_CREATE1: u64 = 20;
	pub const EPOLL_CTL: u64 = 21;
	pub const EPOLL_PWAIT: u64 = 22;
	pub const PPOLL: u64 = 73;
	pub const EVENTFD2: u64 = 19;
	pub const SOCKET: u64 = 198;
	pub const SOCKETPAIR: u64 = 199;
	pub const BIND: u64 = 200;
	pub const LISTEN: u64 = 201;
	pub const ACCEPT: u64 = 202;
	pub const CONNECT: u64 = 203;
	pub const GETSOCKNAME: u64 = 204;
	pub const GETPEERNAME: u64 = 205;
	pub const SENDTO: u64 = 206;
	pub const RECVFROM: u64 = 207;
	pub const SETSOCKOPT: u64 = 208;
	pub const GETSOCKOPT: u64 = 209;
	pub const SHUTDOWN: u64 = 210;
	pub const UNAME: u64 = 160;
	pub const PRCTL: u64 = 167;
	pub const GETPID: u64 = 172;
	pub const GETUID: u64 = 174;
	pub const GETEUID: u64 = 175;
	pub const GETGID: u64 = 176;
	pub const GETEGID: u64 = 177;
	pub const GETTID: u64 = 178;
	pub const KILL: u64 = 129;
	pub const SET_TID_ADDRESS: u64 = 96;
	pub const SET_ROBUST_LIST: u64 = 99;
	pub const RSEQ: u64 = 293;
	pub const FACCESSAT2: u64 = 439;
}
