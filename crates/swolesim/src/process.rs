//! Guest processes: a fork copies the translator with the guest, and an `execve` starts a fresh
//! translator on the new image in the same process, so every process a guest starts is
//! translated and counted, each image writing a report of its own.

use std::collections::BTreeMap;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt as _;
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::dispatch::{Blocked, Dbt, Held, Outcome};
use super::fds;
use super::state::State;
use super::{reactor, signal, thread};

/// The guest's first process id, the same every run.
const PID: u64 = 4242;

/// What one image of a guest process starts from: the runner's launch, or what an `execve`
/// carries over.
#[derive(Clone, Serialize, Deserialize)]
pub struct Launch {
	/// The directory each image writes its report to, none when only listing.
	pub reports: Option<PathBuf>,
	/// The launch's directory of library path aliases.
	pub aliases: Option<PathBuf>,
	/// The pinned CPU's description, which the fingerprint holds.
	pub cpu: String,
	/// Whether to attribute costs to individual instructions.
	pub detail: bool,
	/// How many images the process ran before this one.
	pub image: u32,
	pub pid: u64,
	pub parent: u64,
	/// The parent's host process id, for a process the guest forked, which a signal to `parent`
	/// goes to.
	pub parent_host: Option<i32>,
	/// The host process id of each child the guest has yet to reap, by the id it knows.
	pub children: BTreeMap<u64, i32>,
	/// The id its next thread or child takes.
	pub next: u64,
	pub clock: u64,
	pub tsc: u64,
	pub sigmask: u64,
	/// The signals the guest ignores, which an `execve` keeps.
	pub ignored: u64,
	/// The descriptors an `execve` kept, or none for the runner's launch's standard streams.
	pub fds: Option<fds::Kept>,
	/// The guest's virtual soft `RLIMIT_NOFILE`, whose hard limit is pinned at 4096.
	pub nofile_soft: u64,
	/// The runner's launch's own path and the one the guest sees, when it staged one.
	pub pin: Option<Pin>,
}

/// The fixed path SwoleSim shows a guest for the runner's staged executable, whose own path
/// differs each run, and that real path, which the guest's own uses of the fixed one reach.
#[derive(Clone, Serialize, Deserialize)]
pub struct Pin {
	pub shown: String,
	/// Canonical, as the loader resolves an image.
	pub real: String,
}

impl Pin {
	/// The path the guest sees for the image the loader resolved at `exe`.
	pub fn show<'a>(pin: Option<&'a Self>, exe: &'a str) -> &'a str {
		match pin {
			Some(pin) if pin.real == exe => &pin.shown,
			_ => exe,
		}
	}
}

impl Launch {
	/// The runner's launch of a guest.
	pub fn new(reports: Option<PathBuf>, aliases: Option<PathBuf>, cpu: String, detail: bool) -> Self {
		Self {
			pin: None,
			reports,
			aliases,
			cpu,
			detail,
			image: 0,
			pid: PID,
			parent: PID - 1,
			parent_host: None,
			children: BTreeMap::new(),
			next: PID + 1,
			clock: 1_700_000_000_000_000_000,
			tsc: 1 << 32,
			sigmask: 0,
			ignored: 0,
			fds: None,
			nofile_soft: 1024,
		}
	}
}

fn errno() -> i64 {
	-(std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EINVAL) as i64)
}

/// The first id the runner's launch does not count through from its own, where the blocks of every
/// other process start, and Linux's default 64-bit `pid_max`, where they end.
const BLOCKS: u64 = 1 << 16;
const PID_MAX: u64 = 1 << 22;
/// How many ids a block holds.
const BLOCK: u64 = 64;

/// The id after `id` in its process's sequence. The runner's launch counts on from its own. Any
/// other process, which shares no counter with its relatives, takes blocks its own id picks, so its
/// children rarely share an id with its parent's.
pub fn following(id: u64) -> u64 {
	let next = id + 1;
	if next < BLOCKS || id >= BLOCKS && !next.is_multiple_of(BLOCK) {
		next
	} else {
		block(id)
	}
}

/// The first id of the block that `id` picks.
fn block(id: u64) -> u64 {
	// SplitMix64's finalizer.
	let mut z = id.wrapping_mul(0x9e37_79b9_7f4a_7c15);
	z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
	z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
	BLOCKS + (z ^ (z >> 31)) % ((PID_MAX - BLOCKS) / BLOCK) * BLOCK
}

/// What a guest asks of a new process.
#[derive(Default)]
pub struct Fork {
	/// The child's stack, or 0 to continue on its copy of the parent's.
	pub stack: u64,
	/// Where the child's memory takes its id, which the dispatcher checked.
	pub set_tid: Option<u64>,
	/// Where the child's first thread clears its id as it ends, or 0.
	pub clear_tid: u64,
	/// Whether the parent waits for the child to run another image.
	pub vfork: bool,
}

/// Forks the guest with its translator, returning the child's id. The child continues with its own
/// report and code cache.
pub fn fork(d: &mut Dbt, s: &mut State, fork: &Fork) -> i64 {
	require!(d, d.vfork.is_none(), "unsupported fork in a vfork child");
	d.observe.started("fork");
	d.drain(s);
	// An ended guest thread's host thread runs on without the dispatcher lock, unmapping its
	// scratch and freeing what it held. A fork then would copy it midway, and any lock it holds
	// for good. Each already let the dispatcher go, so none can wait for this one.
	for host in d.retired.drain(..) {
		host.join().expect("a guest thread's host thread");
	}
	let held = fork.vfork.then(|| {
		let mut ends = [0; 2];
		// SAFETY: room for both descriptors.
		let ret = unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) };
		assert_eq!(ret, 0, "cannot make a vfork pipe: {}", std::io::Error::last_os_error());
		// SAFETY: pipe2 returned these fresh descriptors.
		ends.map(|end| unsafe { OwnedFd::from_raw_fd(end) })
	});
	let vpid = d.next_id();
	// SAFETY: getpid has no preconditions.
	let parent_host = unsafe { libc::getpid() };
	// SAFETY: forks in the dispatcher; the child continues on this thread alone.
	let pid = unsafe { libc::fork() };
	if pid < 0 {
		return errno();
	}
	if pid > 0 {
		d.reaped.remove(&pid);
		d.launch.children.insert(vpid, pid);
		if let Some([waits, closes]) = held {
			drop(closes);
			ended(&waits);
		}
		return vpid as i64;
	}
	thread::forked();
	let parent = d.vpid();
	let mut me = d.threads.remove(&s.tid).expect("a registered guest thread");
	me.clear_tid = fork.clear_tid;
	// The parent's threads do not exist here, so their handles name nothing to detach.
	std::mem::forget(me.join.take());
	let mut waited = std::collections::BTreeSet::new();
	for thread in std::mem::take(&mut d.threads).into_values() {
		std::mem::forget(thread.join);
		waited.extend(thread.files);
	}
	d.threads.insert(vpid, me);
	s.tid = vpid;
	d.launch.pid = vpid;
	d.launch.parent = parent;
	d.launch.parent_host = Some(parent_host);
	d.launch.children.clear();
	d.reaped.clear();
	d.launch.next = block(vpid);
	d.launch.image = 0;
	super::identify(vpid, 0);
	d.vfork = held.map(|[_, closes]| closes);
	d.fds.forked(waited);
	// MADV_DONTFORK mappings are copied by the host fork, so remove them from the child before
	// any guest code can observe the address space. Shared mappings remain in both ledgers.
	for range in d.mem.dontfork_ranges() {
		// SAFETY: each range was mapped by the host fork and is being removed from this child.
		let _ = unsafe { libc::munmap(range.start as *mut _, (range.end - range.start) as usize) };
		d.mem.remove(range.start, range.end);
	}
	signal::forked(d, s);
	d.forked();
	if let Some(at) = fork.set_tid {
		// The dispatcher checked the TID outputs before cloning.
		// SAFETY: the guest's four-byte id, in the child's copy of its memory.
		unsafe { (at as *mut u32).write_unaligned(vpid as u32) };
	}
	if fork.stack != 0 {
		s.set_sp(fork.stack);
	}
	0
}

/// Waits for every copy of a pipe's other end to close, which an exec or the process's end does.
fn ended(waits: &OwnedFd) {
	let mut byte = 0u8;
	loop {
		// SAFETY: one writable byte, which nothing ever sends.
		let ret = unsafe { libc::read(waits.as_raw_fd(), (&raw mut byte).cast(), 1) };
		if ret == 0 {
			return;
		}
		let err = std::io::Error::last_os_error();
		assert_eq!(err.kind(), std::io::ErrorKind::Interrupted, "cannot wait for a vfork child: {err}");
	}
}

/// Where the host reports the child of a `wait4` or `waitid`, and where the guest takes it.
pub struct Reaped {
	call: i64,
	out: u64,
	/// Whether `waitid` leaves the child to be waited for again.
	keep: bool,
	status: i32,
	info: libc::siginfo_t,
}

/// `wait4` and `waitid`, for the children the guest knows by their virtual ids.
pub fn wait(d: &mut Dbt, nr: i64, a: [u64; 6], next: u64) -> Result<Outcome, i64> {
	let wait4 = nr == libc::SYS_wait4;
	require!(
		d,
		a[if wait4 { 3 } else { 4 }] == 0,
		"unsupported host resource usage of a child"
	);
	let (out, len) = if wait4 { (a[1], 4) } else { (a[2], 128) };
	if out != 0 {
		d.prepare_output(out, len)?;
	}
	let child = |d: &Dbt, id: u64| match d.launch.children.get(&id) {
		Some(&host) => Ok(host as u64),
		None => Err(-(libc::ECHILD as i64)),
	};
	let mut args = a;
	if wait4 {
		args[0] = match a[0] as i32 {
			// Every child stays in the guest's process group, which none can leave.
			-1 | 0 => -1i64 as u64,
			id if id > 0 => child(d, id as u64)?,
			group => d.unsupported(format_args!("unsupported wait for process group {}", group.unsigned_abs())),
		};
	} else {
		match a[0] as u32 {
			libc::P_ALL => {}
			libc::P_PID => args[1] = child(d, a[1])?,
			_ => d.unsupported(format_args!("unsupported waitid id type")),
		}
	}
	let mut reaped = Box::new(Reaped {
		call: nr,
		out,
		keep: !wait4 && a[3] as i32 & libc::WNOWAIT != 0,
		status: 0,
		// SAFETY: a siginfo_t holds integers and pointers, all valid at zero.
		info: unsafe { std::mem::zeroed() },
	});
	if wait4 {
		args[1] = &raw mut reaped.status as u64;
	} else {
		args[2] = &raw mut reaped.info as u64;
	}
	Ok(Outcome::Block(Blocked::Syscall {
		nr,
		args,
		next,
		held: Held::Child(reaped),
		deadline: None,
	}))
}

impl Reaped {
	/// Hands the guest the child a wait found, which is gone once it ended and nothing keeps it.
	pub fn reap(self, d: &mut Dbt, ret: i64) -> i64 {
		let wait4 = self.call == libc::SYS_wait4;
		let host = if wait4 {
			ret as i32
		} else {
			// SAFETY: a completed waitid wrote a child's fields, or left them zero.
			unsafe { self.info.si_pid() }
		};
		let vpid = if host == 0 {
			0
		} else {
			d.launch
				.children
				.iter()
				.find_map(|(&vpid, &child)| (child == host).then_some(vpid))
				// Another thread's wait, which the host answered too, may have taken it first.
				.or_else(|| d.reaped.get(&host).copied())
				.expect("a guest's child")
		};
		let ended = if wait4 {
			libc::WIFEXITED(self.status) || libc::WIFSIGNALED(self.status)
		} else {
			matches!(
				self.info.si_code,
				libc::CLD_EXITED | libc::CLD_KILLED | libc::CLD_DUMPED
			)
		};
		if vpid != 0 && ended && !self.keep {
			d.launch.children.remove(&vpid);
			d.reaped.insert(host, vpid);
		}
		if self.out == 0 {
			return if wait4 { vpid as i64 } else { ret };
		}
		let wrote = if !wait4 {
			// Of the host's siginfo, only what names no host state: its user and times are left out.
			let mut info = [0u32; 32];
			if vpid != 0 {
				// SAFETY: as above, a completed waitid wrote the child's status.
				let status = unsafe { self.info.si_status() };
				info[0] = self.info.si_signo as u32;
				info[2] = self.info.si_code as u32;
				info[4] = vpid as u32;
				info[5] = 1000;
				info[6] = status as u32;
			}
			d.write_guest(self.out, info)
		} else if vpid != 0 {
			d.write_guest(self.out, self.status)
		} else {
			Ok(())
		};
		match wrote {
			Ok(()) if wait4 => vpid as i64,
			Ok(()) => ret,
			Err(e) => e,
		}
	}
}

/// `kill` of a process other than the guest's own: its parent or a child, and no other process of
/// the host's, whose ids mean nothing to the guest.
pub fn kill(d: &Dbt, id: u64, signal: u64) -> i64 {
	require!(d, signal != signal::WAKE as u64, "signal {signal} is SwoleSim's own");
	let host = if id == d.launch.parent {
		let parent = d
			.launch
			.parent_host
			.unwrap_or_else(|| d.unsupported(format_args!("unsupported signal to the guest's launcher")));
		// SAFETY: getppid has no preconditions.
		(unsafe { libc::getppid() } == parent).then_some(parent)
	} else {
		d.launch.children.get(&id).copied().filter(|&child| {
			// SAFETY: a siginfo_t is valid at zero, and the call only writes it.
			unsafe {
				let mut info: libc::siginfo_t = std::mem::zeroed();
				// A child the host reaped itself, as it does for an ignored SIGCHLD, may have left
				// its number to another process.
				libc::waitid(
					libc::P_PID,
					child as u32,
					&mut info,
					libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
				) == 0
			}
		})
	};
	let Some(host) = host else {
		return -(libc::ESRCH as i64);
	};
	// SAFETY: signals a live process of the guest's own.
	if unsafe { libc::syscall(libc::SYS_kill, host, signal) } == 0 { 0 } else { errno() }
}

/// The guest strings an `argv` or `envp` array at `at` points to.
fn strings(d: &Dbt, mut at: u64, mut room: usize) -> Result<Vec<CString>, i64> {
	let mut out = Vec::new();
	if at == 0 {
		return Ok(out);
	}
	loop {
		d.mem.access(at, 8, libc::PROT_READ)?;
		// SAFETY: a pointer in the guest's array, checked above.
		let item = unsafe { (at as *const u64).read_unaligned() };
		if item == 0 {
			return Ok(out);
		}
		let value = d.mem.string(item, super::state::ENV_STRIDE, libc::E2BIG)?;
		// A single overlong string is Linux E2BIG. The aggregate bound here is
		// SwoleSim's own limit, so crossing it must fail the measurement.
		room = room
			.checked_sub(8 + value.to_bytes_with_nul().len())
			.unwrap_or_else(|| d.unsupported(format_args!("execve exceeds SwoleSim's argument or environment budget")));
		out.push(value.to_owned());
		at = at.checked_add(8).ok_or(-(libc::EFAULT as i64))?;
	}
}

/// What `execve` runs for `path`: an ELF executable, or a script's interpreter, which Linux
/// runs with the script's path after its own arguments, up to four levels deep.
fn image(mut path: PathBuf, mut argv: Vec<CString>) -> Result<(PathBuf, Vec<CString>, Vec<PathBuf>), i64> {
	let mut scripts = Vec::new();
	for _ in 0..5 {
		let name = CString::new(path.as_os_str().as_bytes()).map_err(|_| -(libc::ENOENT as i64))?;
		// SAFETY: a NUL-terminated path.
		if unsafe { libc::access(name.as_ptr(), libc::X_OK) } != 0 {
			return Err(errno());
		}
		let mut head = [0; 256];
		let read = std::fs::File::open(&path).and_then(|file| {
			use std::os::unix::fs::FileExt as _;
			if !file.metadata()?.is_file() {
				return Err(std::io::Error::from_raw_os_error(libc::EACCES));
			}
			file.read_at(&mut head, 0)
		});
		let len = read.map_err(|e| -(e.raw_os_error().unwrap_or(libc::EIO) as i64))?;
		let head = &head[..len];
		// Let the worker's ELF loader reject unsupported images. A shell can
		// otherwise treat an ENOEXEC from us as a request to run a script.
		if head.starts_with(b"\x7fELF") {
			return Ok((path, argv, scripts));
		}
		let Some(line) = head.strip_prefix(b"#!") else {
			return Err(-(libc::ENOEXEC as i64));
		};
		let line = line.split(|&b| b == b'\n').next().unwrap_or(line);
		let line = line.trim_ascii();
		let (interpreter, arg) = match line.iter().position(|b| b.is_ascii_whitespace()) {
			Some(at) => (&line[..at], line[at..].trim_ascii()),
			None => (line, &b""[..]),
		};
		if interpreter.is_empty() {
			return Err(-(libc::ENOEXEC as i64));
		}
		let cstring = |bytes: &[u8]| CString::new(bytes).map_err(|_| -(libc::ENOEXEC as i64));
		let mut new = vec![cstring(interpreter)?];
		if !arg.is_empty() {
			new.push(cstring(arg)?);
		}
		new.push(cstring(path.as_os_str().as_bytes())?);
		new.extend(argv.into_iter().skip(1));
		argv = new;
		scripts.push(std::mem::replace(
			&mut path,
			PathBuf::from(std::ffi::OsStr::from_bytes(interpreter)),
		));
	}
	Err(-(libc::ELOOP as i64))
}

/// `execve`: on success, ends this image with its report and starts a fresh translator on the
/// new one in this process.
pub fn execve(d: &mut Dbt, s: &mut State, a: [u64; 6]) -> i64 {
	reactor::check_exec(d);
	let path = match super::dispatch::executable(d, s.tid, a[0]) {
		Ok(path) => path,
		Err(err) => return err,
	};
	setup_only!(d, "its measured call called execve on {}", path.display());
	let argv = match strings(d, a[1], super::loader::STACK_BUDGET) {
		Ok(value) => value,
		Err(err) => return err,
	};
	let envp = match strings(d, a[2], super::state::STACK_SIZE as usize / 4) {
		Ok(value) => value,
		Err(err) => return err,
	};
	let (program, argv, scripts) = match image(path.clone(), argv) {
		Ok(found) => found,
		Err(err) => {
			d.observe.file("execve", err, 0, &path, crate::inputs::Detail::None);
			return err;
		}
	};
	let exe = std::fs::canonicalize(&program).unwrap_or_else(|_| program.clone());
	if !super::loader::fits(Pin::show(d.launch.pin.as_ref(), &exe.to_string_lossy()), &argv, &envp) {
		d.unsupported(format_args!("execve arguments exceed SwoleSim's 1 MiB stack limit"));
	}
	d.observe.file("execve", 0, 0, &path, crate::inputs::Detail::None);
	for script in &scripts {
		d.observe.library(script, script);
	}
	d.drain(s);
	d.report();
	let launch = Launch {
		image: d.launch.image + 1,
		clock: d.clock,
		tsc: d.tsc,
		sigmask: s.sigmask,
		ignored: signal::ignored(d),
		fds: Some(d.fds.keep()),
		..d.launch.clone()
	};
	let request = super::Request {
		// A path through a descriptor is gone once the exec closes it.
		program: if program.starts_with("/proc") { &exe } else { &program }.as_os_str().as_bytes().to_vec(),
		args: argv.into_iter().map(CString::into_bytes).collect(),
		env: envp.into_iter().map(CString::into_bytes).collect(),
		launch,
	};
	exec(&request)
}

/// Replaces this process with a fresh translator worker for `request`, passed in a descriptor
/// the exec keeps open.
fn exec(request: &super::Request) -> ! {
	let packet = serde_json::to_vec(request).expect("a launch serializes");
	// SAFETY: a fresh descriptor this process owns, kept across the exec.
	let fd = unsafe { libc::memfd_create(c"swolesim-launch".as_ptr(), 0) };
	assert!(
		fd >= 0,
		"cannot pass the SwoleSim launch: {}",
		std::io::Error::last_os_error()
	);
	let mut file = std::mem::ManuallyDrop::new(
		// SAFETY: memfd_create returned this descriptor.
		unsafe { <std::fs::File as std::os::fd::FromRawFd>::from_raw_fd(fd) },
	);
	use std::io::{Seek as _, Write as _};
	file.write_all(&packet).expect("cannot write the SwoleSim launch");
	file.rewind().expect("cannot rewind the SwoleSim launch");
	let fd = CString::new(fd.to_string()).expect("a number");
	let exe = c"/proc/self/exe";
	let worker = CString::new(super::WORKER).expect("no NUL");
	let argv = [exe.as_ptr(), worker.as_ptr(), fd.as_ptr(), std::ptr::null()];
	let envp = [std::ptr::null()];
	// SAFETY: NUL-terminated arrays of NUL-terminated strings.
	unsafe { libc::execve(exe.as_ptr(), argv.as_ptr(), envp.as_ptr()) };
	panic!(
		"cannot start SwoleSim on the new image: {}",
		std::io::Error::last_os_error()
	)
}

/// Reads the launch an `execve` passed to this worker in the descriptor `fd`.
pub fn passed(fd: &std::ffi::OsStr) -> Result<Vec<u8>, String> {
	use std::io::Read as _;
	let fd: i32 = fd
		.to_str()
		.and_then(|fd| fd.parse().ok())
		.ok_or("SwoleSim's launch descriptor is not a number")?;
	// SAFETY: the exec passed this descriptor, which nothing else owns.
	let mut file = unsafe { <std::fs::File as std::os::fd::FromRawFd>::from_raw_fd(fd) };
	let mut packet = Vec::new();
	file.read_to_end(&mut packet)
		.map_err(|e| format!("cannot read the guest launch: {e}"))?;
	Ok(packet)
}

#[cfg(test)]
mod test;
