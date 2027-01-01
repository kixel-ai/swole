use super::*;
use std::collections::BTreeSet;
use std::io::{Error, ErrorKind, Write as _};

/// A host whose forks, interruptions, and child statuses a seed decides.
struct Simulated {
	seed: u64,
	next: i32,
	live: BTreeMap<i32, ()>,
	/// Which fork fails, if any.
	fails: Option<usize>,
	forks: usize,
	width: usize,
	threads: bool,
	dies: Option<usize>,
	waits: usize,
	ended: Vec<(usize, i32)>,
}

impl Simulated {
	fn random(&mut self) -> usize {
		self.seed ^= self.seed << 13;
		self.seed ^= self.seed >> 7;
		self.seed ^= self.seed << 17;
		self.seed as usize
	}
}

impl Processes for Simulated {
	fn fork(&mut self) -> std::io::Result<i32> {
		self.forks += 1;
		if self.fails.is_some_and(|at| self.forks >= at) {
			assert_eq!(self.fails, Some(self.forks), "forked again after a failure");
			return Err(Error::from_raw_os_error(libc::EAGAIN));
		}
		self.next += 1;
		self.live.insert(self.next, ());
		assert!(self.live.len() <= self.width, "two children on one CPU");
		Ok(self.next)
	}

	fn wait(&mut self) -> std::io::Result<(i32, i32)> {
		if self.random().is_multiple_of(3) {
			return Err(Error::from(ErrorKind::Interrupted));
		}
		if self.live.is_empty() {
			return Err(Error::from_raw_os_error(libc::ECHILD));
		}
		self.waits += 1;
		let nth = self.random() % self.live.len();
		let pid = *self.live.keys().nth(nth).unwrap();
		self.live.remove(&pid);
		let status = if self.dies == Some(self.waits) { 125 << 8 } else { 0 };
		Ok((pid, status))
	}

	fn ended(&mut self, case: usize, status: i32) -> bool {
		self.ended.push((case, status));
		self.threads
	}
}

#[test]
fn every_case_ends_once_or_returns_to_a_fresh_worker() {
	for seed in 1..=4000u64 {
		let mut host = Simulated {
			seed: seed.wrapping_mul(0x9e37_79b9_7f4a_7c15),
			next: 100,
			live: BTreeMap::new(),
			fails: None,
			forks: 0,
			width: 0,
			threads: false,
			dies: None,
			waits: 0,
			ended: Vec::new(),
		};
		let cases = 1 + host.random() % 9;
		host.width = 1 + host.random() % 4;
		host.fails = host.random().is_multiple_of(2).then(|| 1 + host.random() % cases);
		host.dies = host.random().is_multiple_of(4).then(|| 1 + host.random() % cases);
		host.threads = host.random().is_multiple_of(4);
		let cpus: Vec<usize> = (0..host.width).collect();
		let Scheduled::Parent { failed, remaining } = schedule(&mut host, cases, &cpus) else {
			panic!("the parent became a child");
		};
		assert!(host.live.is_empty(), "seed {seed}: left a child unreaped");
		let died = host.ended.iter().any(|&(_, status)| status != 0);
		assert_eq!(failed, died, "seed {seed}");
		let ended: BTreeSet<usize> = host.ended.iter().map(|&(case, _)| case).collect();
		assert_eq!(ended.len(), host.ended.len(), "seed {seed}: a case ran twice");
		if !failed {
			assert!(remaining.iter().all(|case| !ended.contains(case)), "seed {seed}");
			assert_eq!(ended.len() + remaining.len(), cases, "seed {seed}: lost a case");
			if host.fails.is_none() && !host.threads {
				assert!(remaining.is_empty(), "seed {seed}: gave up on {remaining:?}");
			}
		}
	}
}

#[test]
fn redirecting_onto_the_files_own_descriptor_keeps_it_open() {
	let path = std::env::temp_dir().join(format!("swolesim-redirect-{}", std::process::id()));
	let file = std::fs::File::create(&path).unwrap();
	let fd = file.as_raw_fd();
	redirect(file, fd).unwrap();
	// SAFETY: F_GETFD reads the flags of the descriptor `redirect` left open.
	assert_eq!(unsafe { libc::fcntl(fd, libc::F_GETFD) }, 0);
	// SAFETY: `redirect` released this descriptor to its number, which this test owns.
	let mut kept = unsafe { <std::fs::File as std::os::fd::FromRawFd>::from_raw_fd(fd) };
	kept.write_all(b"first").unwrap();
	// A file opened elsewhere replaces it, and closes its own number.
	redirect(std::fs::File::create(&path).unwrap(), fd).unwrap();
	kept.write_all(b"second").unwrap();
	assert_eq!(std::fs::read(&path).unwrap(), b"second");
	std::fs::remove_file(&path).unwrap();
}

/// Each invariant a child relies on is checked alone, starting from a guest that passes them all.
#[test]
fn each_unsafe_guest_state_falls_back_before_forking() {
	const SLOT: usize = 1000;
	let at = selector_address(SLOT);
	let rw = libc::PROT_READ | libc::PROT_WRITE;
	let private = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
	super::super::mem::map_new(at, state::ENV_STRIDE, rw, private, -1, 0).unwrap();
	let write = |bytes: &[u8]| {
		// SAFETY: the slot mapped above is this test's alone, and longer than every string here.
		unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len()) };
	};
	let mut zygote = Zygote {
		batch: Batch {
			root: PathBuf::new(),
			cutoff: PathBuf::new(),
			ready: PathBuf::new(),
			cases: Vec::new(),
			cpus: Vec::new(),
		},
		selector: c"SWOLE_BENCH=first".to_owned(),
		slot: SLOT,
		selectors: vec![c"SWOLE_BENCH=second".to_owned()],
	};
	type Change = fn(&mut Dbt, &mut State);
	let changes: [(&str, Change); 17] = [
		("image", |d, _| d.launch.image = 1),
		("forked", |d, _| d.forked = true),
		("thread", |d, _| d.next_tid += 1),
		("counted", |d, _| d.sim.events = 1),
		("counted", |d, _| d.mode = 1),
		("allocator", |d, _| {
			let ret = 0u64;
			let mut gpr = [0; 16];
			gpr[state::reg::RSP] = (&raw const ret).addr() as u64;
			d.heap.enter(super::super::heap::Fn::Malloc, &gpr, None);
		}),
		("handler", |d, s| {
			d.threads.get_mut(&s.tid).unwrap().saved.push(Default::default());
		}),
		("signal is pending", |d, _| d.pending = 1),
		("signal is pending", |_, s| s.pending = 1),
		("discards", |d, _| {
			d.sigactions[libc::SIGCHLD as usize - 1][0] = libc::SIG_IGN as u64;
		}),
		("discards", |d, _| {
			d.sigactions[libc::SIGCHLD as usize - 1][1] = libc::SA_NOCLDWAIT as u64;
		}),
		("descriptors", |d, _| {
			d.launch.outputs.remove(&0);
		}),
		("descriptors", |d, _| {
			d.launch.pipes.insert(7, super::super::process::Pipe::Bytes);
		}),
		("fork shares", |d, _| {
			let flags = super::super::mem::VmaFlags::SHARED;
			d.mem.insert_flags(0x1000, 0x2000, libc::PROT_READ, flags, None);
		}),
		("fork shares", |d, _| {
			let flags = super::super::mem::VmaFlags::DONTFORK;
			d.mem.insert_flags(0x1000, 0x2000, libc::PROT_READ, flags, None);
		}),
		("environment", |d, _| d.observe.enumerated = true),
		("SWOLE_BENCH", |d, _| {
			d.mem
				.protect(selector_address(SLOT), selector_address(SLOT + 1), libc::PROT_READ);
		}),
	];
	let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
	let mut check = |zygote: &Zygote, change: Change| {
		let launch = crate::Launch::new(None, None, String::new(), false);
		let mut d = Dbt::new(crate::Cpuid::default(), launch, code.as_mut_ptr() as u64);
		let mut memory = memmap2::MmapMut::map_anon(state::REGION_SIZE as usize).unwrap();
		// SAFETY: page-aligned zeroed scratch this closure owns for as long as the state is used.
		let s = unsafe { &mut *memory.as_mut_ptr().cast::<State>() };
		s.tid = d.vpid();
		d.next_tid = s.tid + 1;
		d.threads.insert(s.tid, thread::Thread::new(s, 0));
		d.mem.insert(at, at + state::ENV_STRIDE, rw, None);
		// A shared file mapping the guest cannot write is the same in every process.
		let file = Some(("data".to_owned(), 0));
		let shared = super::super::mem::VmaFlags::SHARED;
		d.mem.insert_flags(0x5000, 0x6000, libc::PROT_READ, shared, file);
		change(&mut d, s);
		obstacle(&d, s, zygote)
	};
	write(b"SWOLE_BENCH=first\0");
	assert_eq!(check(&zygote, |_, _| {}), None);
	for (reason, change) in changes {
		let found = check(&zygote, change);
		assert!(found.is_some_and(|found| found.contains(reason)), "{reason}: {found:?}");
	}
	for changed in [&b"SWOLE_BENCH=other\0"[..], &[b'x'; state::ENV_STRIDE as usize]] {
		write(changed);
		assert_eq!(
			check(&zygote, |_, _| {}),
			Some("the guest changed its SWOLE_BENCH string")
		);
	}
	write(b"SWOLE_BENCH=first\0");
	zygote
		.selectors
		.push(CString::new(vec![b'x'; state::ENV_STRIDE as usize]).unwrap());
	assert!(check(&zygote, |_, _| {}).is_some());
	// SAFETY: unmaps the slot this test mapped.
	unsafe { libc::munmap(at as *mut _, state::ENV_STRIDE as usize) };
}
