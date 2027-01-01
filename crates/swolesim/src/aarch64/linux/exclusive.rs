//! A Linux block owns the dispatcher lock from the load through the store.
//! No other guest can invalidate a reservation on private memory in that
//! interval. A host context switch can, even in single-threaded programs.
use super::super::{DecodeError, DecodedInstruction, InstructionKind as Kind, RegisterClass, mov_reg};

pub(crate) fn store(code: &[DecodedInstruction], name: &str) -> Result<Option<(usize, [u32; 5])>, DecodeError> {
	let mut result = None;
	for (index, store) in code.iter().enumerate() {
		if !matches!(store.kind, Kind::Exclusive { load: false, .. }) {
			continue;
		}
		let load = &code[0];
		let word = store.word;
		let base = ((word >> 5) & 31) as u8;
		let status = ((word >> 16) & 31) as u8;
		// There must be just one path to the store: from the entry load,
		// with the same width, register count and unchanged address. A
		// compare may branch out over the store and its retry.
		let valid = matches!(load.kind, Kind::Exclusive { load: true, .. })
			&& (word ^ load.word) & 0xc020_03e0 == 0
			&& result.is_none()
			&& code[..index].iter().enumerate().all(|(i, op)| {
				let allowed = match op.kind {
					Kind::Exclusive { load: true, .. } => i == 0,
					Kind::Alu | Kind::Nop => true,
					Kind::ConditionalBranch { target, .. }
					| Kind::CompareBranch { target, .. }
					| Kind::TestBranch { target, .. } => target > store.pc,
					_ => false,
				};
				allowed
					&& !op
						.uses
						.iter()
						.any(|r| r.class == RegisterClass::General && r.write && r.number == base)
			}) && !code[index + 1..].iter().any(|op| match op.kind {
			Kind::Branch { target, .. }
			| Kind::ConditionalBranch { target, .. }
			| Kind::CompareBranch { target, .. }
			| Kind::TestBranch { target, .. } => target > load.pc && target <= store.pc,
			_ => false,
		}) && !store
			.uses
			.iter()
			.any(|r| r.number == 30 || (!r.write && r.number == status && status != 31));
		if !valid {
			return Err(DecodeError::new(name, store.pc, "unmatched or unsafe exclusive store"));
		}
		// The guest link lives in ThreadState. Use physical x30 for both
		// the status and discarded reload, so even a fault on retry leaves
		// every guest register intact. Reload only after failure, retaining
		// native alignment, atomicity and ordering (including ST(L)XP).
		let stxr = (word & !(31 << 16)) | (30 << 16);
		let ldxr = (word & 0xc020_03e0) | 0x085f_7c1e; // LDX[R|P] x30[, xzr], [base]
		result = Some((index, [stxr, 0x3400_007e, ldxr, 0x17ff_fffd, mov_reg(status, 31)])); // cbz w30,+12; ...; b -12
	}
	Ok(result)
}
