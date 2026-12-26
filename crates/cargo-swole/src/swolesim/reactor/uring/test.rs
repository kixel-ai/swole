use super::*;
use crate::swolesim::{Cpuid, process::Launch, state};

#[test]
fn invalid_sqe_is_dropped_once_and_the_next_slot_runs() {
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut d = Dbt::new(
		Cpuid::default(),
		Launch::new(None, None, String::new(), false),
		code.as_mut_ptr() as u64,
	);
	let (ring, _fd) = Ring::new(2, 4, true);
	let array = ring.array.unwrap();
	ring.word(array).store(2, Ordering::Relaxed);
	ring.word(at::SQ_TAIL).store(2, Ordering::Release);
	assert_eq!(ring.submit(&mut d, 2), INVALID);
	assert_eq!(ring.word(at::SQ_HEAD).load(Ordering::Acquire), 1);
	assert_eq!(ring.ready(), 0);
	assert_eq!(ring.submit(&mut d, 2), 1);
	assert_eq!(ring.word(at::SQ_DROPPED).load(Ordering::Relaxed), 1);
	assert_eq!(ring.ready(), 1);
}
