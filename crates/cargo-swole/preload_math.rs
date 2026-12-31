//! Checked arithmetic shared by the Linux allocation preload and its tests.

pub const HEADER: usize = 16;

/// The bootstrap arena bytes needed for a block, or `None` when rounding overflows.
pub fn bootstrap_need(size: usize) -> Option<usize> {
	size.checked_add(HEADER - 1)
		.and_then(|size| (size / HEADER).checked_mul(HEADER))
		.and_then(|size| HEADER.checked_add(size))
}

#[cfg(test)]
mod test {
	use super::bootstrap_need;

	#[test]
	fn bootstrap_need_refuses_integer_overflow() {
		assert_eq!(bootstrap_need(usize::MAX), None);
		assert_eq!(bootstrap_need(0), Some(16));
		assert_eq!(bootstrap_need(usize::MAX - 15), None);
	}
}
