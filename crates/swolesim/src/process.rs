//! Guest processes: a fork copies the translator with the guest, and an `execve` starts a fresh
//! translator on the new image in the same process, so every process a guest starts is
//! translated and counted, each image writing a report of its own.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt as _;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::dispatch::Dbt;
use super::state::{State, reg};
use super::{signal, thread};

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
	pub clock: u64,
	pub tsc: u64,
	pub sigmask: u64,
	/// The signals the guest ignores, which an `execve` keeps.
	pub ignored: u64,
	/// The guest's descriptors of host pipes it made, which an `execve` keeps unless close-on-exec.
	pub pipes: BTreeMap<i32, Pipe>,
	/// Inherited standard streams, including duplicates that survive an exec.
	pub outputs: BTreeSet<i32>,
	/// The guest's virtual soft `RLIMIT_NOFILE`, whose hard limit is pinned at 4096.
	pub nofile_soft: u64,
	/// The runner's launch's own path and the one the guest sees, when it staged one.
	pub pin: Option<Pin>,
}

/// What carries bytes between guest processes, on the host: only what they wrote, which is pinned
/// already.
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Pipe {
	Bytes,
	/// A `SOCK_SEQPACKET` socketpair, over which std's `Command` learns of a child's failed exec.
	Packets,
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
			clock: 1_700_000_000_000_000_000,
			tsc: 1 << 32,
			sigmask: 0,
			ignored: 0,
			pipes: BTreeMap::new(),
			outputs: BTreeSet::from([0, 1, 2]),
			nofile_soft: 1024,
		}
	}
}

fn errno() -> i64 {
	-(std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EINVAL) as i64)
}

/// Forks the guest with its translator. The child continues on `stack` if the guest gave one,
/// with its own process id, report, and code cache, and stores its id at `child_tid`.
pub fn fork(d: &mut Dbt, s: &mut State, stack: u64, child_tid: Option<u64>) -> i64 {
	d.forked = true;
	d.observe.started("fork");
	d.drain(s);
	// SAFETY: forks in the dispatcher; the child continues on this thread alone.
	let pid = unsafe { libc::fork() };
	if pid != 0 {
		return if pid < 0 { errno() } else { pid as i64 };
	}
	thread::forked();
	let parent = d.vpid();
	// SAFETY: getppid has no preconditions.
	d.launch.parent_host = Some(unsafe { libc::getppid() });
	// SAFETY: getpid has no preconditions.
	let pid = unsafe { libc::getpid() } as u64;
	let mut me = d.threads.remove(&s.tid).expect("a registered guest thread");
	me.clear_tid = 0;
	d.threads.clear();
	d.threads.insert(pid, me);
	s.tid = pid;
	d.next_tid = pid + 1;
	d.launch.pid = pid;
	d.launch.parent = parent;
	d.launch.image = 0;
	d.pending = 0;
	s.pending = 0;
	d.reactor.forked();
	// MADV_DONTFORK mappings are copied by the host fork, so remove them from the child before
	// any guest code can observe the address space. Shared mappings remain in both ledgers.
	for range in d.mem.dontfork_ranges() {
		// SAFETY: each range was mapped by the host fork and is being removed from this child.
		let _ = unsafe { libc::munmap(range.start as *mut _, (range.end - range.start) as usize) };
		d.mem.remove(range.start, range.end);
	}
	signal::forked();
	d.forked();
	if let Some(at) = child_tid {
		// The dispatcher checked the TID outputs before cloning.
		// SAFETY: the guest's four-byte id, in the child's copy of its memory.
		unsafe { (at as *mut u32).write_unaligned(pid as u32) };
	}
	if stack != 0 {
		s.gpr[reg::RSP] = stack;
	}
	0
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
	d.reactor.check_exec(d);
	let name = match super::dispatch::path_bytes(&d.mem, a[0]) {
		Ok(name) => name,
		Err(err) => return err,
	};
	let real = d.launched(name);
	let name = real.as_ref().map_or(name, |real| real.to_bytes());
	let path = d.observe.path(d, libc::AT_FDCWD, name);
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
	// SAFETY: F_GETFD reads a descriptor's flags.
	let kept = |fd: i32| unsafe { libc::fcntl(fd, libc::F_GETFD) } & libc::FD_CLOEXEC == 0;
	let launch = Launch {
		image: d.launch.image + 1,
		clock: d.clock,
		tsc: d.tsc,
		sigmask: s.sigmask,
		ignored: signal::ignored(d),
		pipes: d
			.launch
			.pipes
			.iter()
			.map(|(&fd, &pipe)| (fd, pipe))
			.filter(|&(fd, _)| kept(fd))
			.collect(),
		outputs: d.launch.outputs.iter().copied().filter(|&fd| kept(fd)).collect(),
		..d.launch.clone()
	};
	let request = super::Request {
		program: program.as_os_str().as_bytes().to_vec(),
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
