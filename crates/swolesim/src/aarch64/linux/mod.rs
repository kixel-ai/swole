//! Linux AArch64 register and signal ABI. The loader, heap and address space are shared.
mod signal;
mod sysreg;
#[cfg(test)]
mod test;

pub(crate) use signal::{SIGFRAME_SIZE, recover_signal_frame, write_signal_frame};
pub(crate) use sysreg::read_system_register;
