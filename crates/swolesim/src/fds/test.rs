use std::collections::BTreeSet;

use super::*;

const LIMIT: u64 = 24;

fn open() -> Target {
	let file = std::fs::File::open("/dev/null").unwrap();
	Target::Host(Rc::new(file.into()), Object::File { read: true, write: false })
}

/// Every open takes the lowest free number under the guest's limit, or `EMFILE`, whatever was
/// closed before it.
#[test]
fn numbers_follow_a_plain_set() {
	let mut table = Table::launch();
	let mut model = BTreeSet::from([0, 1, 2]);
	let mut state = 0x9e37_79b9_7f4a_7c15u64;
	let mut full = 0;
	for _ in 0..20_000 {
		state ^= state << 13;
		state ^= state >> 7;
		state ^= state << 17;
		let pick = (state >> 8) as i32 & 31;
		if state % 5 < 3 {
			let min = if state & 64 == 0 { 0 } else { pick };
			let expected = (min..LIMIT as i32).find(|fd| !model.contains(fd));
			match table.vacant(min, LIMIT) {
				Ok(fd) => {
					assert_eq!(Some(fd), expected);
					table.insert(fd, false, open());
					model.insert(fd);
				}
				Err(e) => {
					assert_eq!((e, expected), (-i64::from(libc::EMFILE), None));
					full += 1;
				}
			}
		} else {
			assert_eq!(table.remove(pick).is_some(), model.remove(&pick));
		}
	}
	assert!(full > 0, "never filled the table");
	assert!(table.iter().map(|(fd, _)| fd).eq(model));
}

#[test]
fn only_an_output_stream_or_a_pipe_takes_a_measured_write() {
	let mut table = Table::launch();
	let writes = |table: &Table| [0, 1, 2].map(|fd| table.get(fd).unwrap().measured_write());
	assert_eq!(writes(&table), [false, true, true]);
	for fd in [1, 2] {
		table.remove(fd);
		table.insert(fd, false, open());
	}
	assert_eq!(writes(&table), [false; 3]);
}

/// An exec carries each descriptor without its close-on-exec flag, and copies stay copies.
#[test]
fn an_exec_keeps_shared_files_shared() {
	let mut table = Table::launch();
	let shared = open();
	table.insert(5, false, shared.clone());
	table.insert(9, false, shared);
	table.insert(7, true, open());
	let kept = table.keep();
	assert_eq!(kept.keys().copied().collect::<Vec<_>>(), [0, 1, 2, 5, 9]);
	// The exec ends the first image without running its destructors.
	std::mem::forget(table);
	let table = Table::inherit(kept);
	let host = |fd| table.host(fd).unwrap().0;
	assert!(Rc::ptr_eq(host(5), host(9)));
	assert!(!Rc::ptr_eq(host(1), host(5)));
	// SAFETY: F_GETFD only reads a flag.
	assert_eq!(unsafe { libc::fcntl(host(5).as_raw_fd(), libc::F_GETFD) }, libc::FD_CLOEXEC);
}
