//! Linux AArch64 register and signal ABI. The loader, heap and address space are shared.
mod exclusive;
pub(super) use exclusive::store as exclusive_store;
mod signal;
mod sysreg;
#[cfg(test)]
mod test;

pub(crate) use signal::{SIGFRAME_SIZE, recover_signal_frame, write_signal_frame};
pub(crate) use sysreg::read_system_register;

pub(crate) const AUXV: crate::loader::Auxv = crate::loader::Auxv {
	hwcap: libc::HWCAP_FP | libc::HWCAP_ASIMD,
	minsigstksz: SIGFRAME_SIZE as u64,
};
