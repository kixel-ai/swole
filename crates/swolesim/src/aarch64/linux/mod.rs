//! Linux AArch64 register and signal ABI. The loader, heap and address space are shared.
pub(crate) mod baseline;
mod exclusive;
pub(super) use exclusive::store as exclusive_store;
mod signal;
mod sysreg;
#[cfg(test)]
mod test;

pub(crate) use signal::{SIGFRAME_SIZE, recover_signal_frame, write_signal_frame};
pub(crate) use sysreg::read_system_register;

/// What the guest CPU has wherever the host's does: every feature [`baseline`] knows.
pub(crate) const SUPPORTED_HWCAP: u64 = libc::HWCAP_FP
	| libc::HWCAP_ASIMD
	| libc::HWCAP_AES
	| libc::HWCAP_PMULL
	| libc::HWCAP_SHA1
	| libc::HWCAP_SHA2
	| libc::HWCAP_ATOMICS
	| libc::HWCAP_CRC32
	| libc::HWCAP_ASIMDDP
	| libc::HWCAP_ASIMDRDM
	| libc::HWCAP_SHA3
	| libc::HWCAP_SHA512;

/// The auxiliary vector of a guest on this host.
pub(crate) fn auxv() -> crate::loader::Auxv {
	// SAFETY: getauxval only reads the vector the kernel gave this process.
	guest_auxv(unsafe { libc::getauxval(libc::AT_HWCAP) })
}

/// A guest runs the host's copy of an instruction, so it has no feature the host lacks. Every
/// other feature is hidden, so one fingerprint never covers two paths through a guest.
fn guest_auxv(host_hwcap: u64) -> crate::loader::Auxv {
	crate::loader::Auxv {
		hwcap: host_hwcap & SUPPORTED_HWCAP,
		hwcap2: 0,
		minsigstksz: SIGFRAME_SIZE as u64,
	}
}
