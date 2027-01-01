use super::super::{GuestState, SystemRegister};

/// Pinned answers for AArch64 system-register reads.  CPU identity registers and every unknown
/// encoding refuse instead of executing the host's potentially different microarchitecture.
pub fn read_system_register(
	state: &GuestState,
	register: SystemRegister,
	clock: u64,
	random: &mut u64,
) -> Result<u64, String> {
	Ok(match register {
		SystemRegister::TpidrEl0 => state.tpidr_el0,
		SystemRegister::TpidrroEl0 => 0,
		SystemRegister::CntvctEl0 => clock,
		SystemRegister::CntfrqEl0 => 1_000_000_000,
		SystemRegister::CtrEl0 => (4 << 16) | 4,
		SystemRegister::DczidEl0 => 0x14,
		SystemRegister::Rndr | SystemRegister::Rndrrs => {
			*random = random.wrapping_add(0x9e37_79b9_7f4a_7c15);
			let mut z = *random;
			z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
			z ^ (z >> 31)
		}
		SystemRegister::Fpcr => state.fpcr as u64,
		SystemRegister::Fpsr => state.fpsr as u64,
		SystemRegister::Nzcv => state.nzcv as u64,
		SystemRegister::DcZva => return Err("DC ZVA is no readable system register".to_owned()),
		SystemRegister::Other(value) => return Err(format!("unsupported AArch64 MRS system register {value:#x}")),
	})
}
