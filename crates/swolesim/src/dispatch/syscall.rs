use super::*;
use super::path::{Located, locate, resolve};
use super::vfile::{GUEST_MEMORY_BYTES, kernel_file, stream_stat, stream_statfs, virtual_stat};
use std::os::fd::FromRawFd as _;

pub(super) fn errno() -> i64 {
	-(std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EINVAL) as i64)
}

pub(super) fn raw(nr: u64, a: [u64; 6]) -> i64 {
	// SAFETY: a syscall the guest made, with its own arguments, in its own address space.
	let r = unsafe { libc::syscall(nr as i64, a[0], a[1], a[2], a[3], a[4], a[5]) };
	if r == -1 { errno() } else { r }
}

/// Fails the run when the host has no descriptor left for one the guest's own limit allows, whose
/// `EMFILE` would follow the host's.
pub(super) fn admitted(d: &Dbt, ret: i64) {
	require!(
		d,
		ret != -(libc::EMFILE as i64) && ret != -(libc::ENFILE as i64),
		"the host cannot allocate a guest descriptor: errno {}",
		-ret
	);
}

const MAX_RW: u64 = 0x7fff_f000;

fn raw_read_guest(d: &mut Dbt, nr: u64, mut a: [u64; 6], ptr: u64, len: u64, arg: usize) -> Result<(i64, Vec<u8>), i64> {
	let len = len.min(MAX_RW);
	d.prepare_output(ptr, len)?;
	a[arg] = ptr;
	a[arg + 1] = len;
	let ret = raw(nr, a);
	if ret > 0 {
		let n = u64::try_from(ret).ok().filter(|&n| n <= len).ok_or(-(libc::EFAULT as i64))?;
		return Ok((ret, d.mem.read_guest(ptr, n)?.to_vec()));
	}
	Ok((ret, Vec::new()))
}

pub fn path_bytes(mem: &Mem, p: u64) -> Result<&[u8], i64> {
	Ok(mem.string(p, libc::PATH_MAX as u64, libc::ENAMETOOLONG)?.to_bytes())
}

/// The host's path to the executable a guest's `execve` names at `at`.
pub fn executable(d: &Dbt, tid: u64, at: u64) -> Result<std::path::PathBuf, i64> {
	Ok(locate(d, tid, libc::AT_FDCWD, path_bytes(&d.mem, at)?, true)?.host().to_owned())
}

/// `a` with the host's number for the guest descriptor it starts with, and the file to hold while
/// a call waits on it.
fn hosted(d: &Dbt, mut a: [u64; 6]) -> ([u64; 6], Rc<OwnedFd>) {
	let fd = a[0] as i32;
	let Some((host, _)) = d.fds.host(fd) else {
		d.unsupported(format_args!("unsupported call on guest reactor descriptor {fd}"))
	};
	a[0] = host.as_raw_fd() as u64;
	(a, host.clone())
}

/// Makes a call that returns a new host descriptor, and opens the guest's next one on it.
fn descriptor(d: &mut Dbt, nr: u64, a: [u64; 6], object: fds::Object, cloexec: bool) -> Result<i64, i64> {
	let fd = d.fds.vacant(0, d.launch.nofile_soft)?;
	let host = raw(nr, a);
	admitted(d, host);
	if host < 0 {
		return Err(host);
	}
	// SAFETY: the call returned this fresh descriptor.
	d.install(fd, unsafe { OwnedFd::from_raw_fd(host as i32) }, object, cloexec);
	Ok(i64::from(fd))
}

/// Whether a call's first argument is a descriptor it needs open. A registered ring passes a slot
/// index instead.
fn on_descriptor(nr: i64, a: [u64; 6]) -> bool {
	const ENTER_REGISTERED_RING: u64 = 1 << 4;
	const REGISTER_USE_REGISTERED_RING: u64 = 1 << 31;
	match nr {
		#[cfg(target_arch = "x86_64")]
		libc::SYS_epoll_wait | libc::SYS_dup2 => true,
		libc::SYS_io_uring_enter => a[3] & ENTER_REGISTERED_RING == 0,
		libc::SYS_io_uring_register => a[1] & REGISTER_USE_REGISTERED_RING == 0,
		libc::SYS_inotify_add_watch
		| libc::SYS_inotify_rm_watch
		| libc::SYS_epoll_ctl
		| libc::SYS_epoll_pwait
		| libc::SYS_epoll_pwait2
		| libc::SYS_bind
		| libc::SYS_listen
		| libc::SYS_connect
		| libc::SYS_accept
		| libc::SYS_accept4
		| libc::SYS_getsockname
		| libc::SYS_getpeername
		| libc::SYS_setsockopt
		| libc::SYS_getsockopt
		| libc::SYS_shutdown
		| libc::SYS_sendmmsg
		| libc::SYS_recvmmsg
		| libc::SYS_recvfrom
		| libc::SYS_sendto
		| libc::SYS_recvmsg
		| libc::SYS_sendmsg
		| libc::SYS_read
		| libc::SYS_readv
		| libc::SYS_pread64
		| libc::SYS_write
		| libc::SYS_writev
		| libc::SYS_pwrite64
		| libc::SYS_lseek
		| libc::SYS_fstat
		| libc::SYS_fstatfs
		| libc::SYS_fchdir
		| libc::SYS_getdents64
		| libc::SYS_close
		| libc::SYS_dup
		| libc::SYS_fadvise64
		| libc::SYS_fcntl
		| libc::SYS_ftruncate
		| libc::SYS_fsync
		| libc::SYS_fdatasync
		| libc::SYS_ioctl => true,
		_ => false,
	}
}

pub(crate) fn syscall(d: &mut Dbt, s: &mut State, next: u64) -> Outcome {
	if d.mode != 0 {
		d.drain(s);
	}
	d.syscall = Some((s.syscall().0, next.saturating_sub(state::SYSCALL_SIZE)));
	try_syscall(d, s, next).unwrap_or_else(Outcome::Return)
}

fn try_syscall(d: &mut Dbt, s: &mut State, next: u64) -> Result<Outcome, i64> {
	let (nr, a) = s.syscall();
	let vpid = d.vpid();
	let tid = s.tid;
	d.observe.syscall(next);
	if on_descriptor(nr as i64, a) && d.fds.get(a[0] as i32).is_none() {
		return Err(-(libc::EBADF as i64));
	}
	Ok(Outcome::Return(match nr as i64 {
		// A child reports a failed exec to the process that forked it over one of these, so it is the
		// host's, as a pipe is.
		libc::SYS_socketpair if a[1] as i32 & !libc::SOCK_CLOEXEC == libc::SOCK_SEQPACKET => {
			require!(d, a[0] as i32 == libc::AF_UNIX && a[2] == 0, "unsupported socketpair");
			host_pair(d, a[3], Pipe::Packets, a[1] as i32 & libc::SOCK_CLOEXEC != 0)?
		}
		libc::SYS_epoll_create1 | libc::SYS_eventfd2 | libc::SYS_socketpair | libc::SYS_inotify_init1 => {
			reactor::create(d, nr as i64, a)
		}
		#[cfg(target_arch = "x86_64")]
		libc::SYS_inotify_init => reactor::create(d, libc::SYS_inotify_init1, [0; 6]),
		libc::SYS_inotify_add_watch => {
			let mask = a[2] as u32;
			let name = path_bytes(&d.mem, a[1])?;
			let at = (!name.is_empty())
				.then(|| locate(d, tid, libc::AT_FDCWD, name, mask & libc::IN_DONT_FOLLOW == 0))
				.transpose()?;
			let path = match &at {
				Some(at) => at.path.clone(),
				None => d.observe.path(d, libc::AT_FDCWD, name),
			};
			setup_only!(d, "its measured call called inotify_add_watch on {}", path.display());
			require!(
				d,
				mask & libc::IN_MASK_CREATE == 0,
				"unsupported inotify_add_watch IN_MASK_CREATE"
			);
			// Whether the path is there, and which file it names, decide the result: the error, or
			// the watch descriptor a file already watched shares.
			let found = if mask & libc::IN_ALL_EVENTS == 0 {
				Err(-(libc::EINVAL as i64))
			} else {
				let meta = match &at {
					None => Err(std::io::Error::from_raw_os_error(libc::ENOENT)),
					Some(at) if mask & libc::IN_DONT_FOLLOW != 0 => std::fs::symlink_metadata(at.host()),
					Some(at) => std::fs::metadata(at.host()),
				};
				match meta {
					Ok(meta) if mask & libc::IN_ONLYDIR != 0 && !meta.is_dir() => Err(-(libc::ENOTDIR as i64)),
					Ok(meta) => Ok((meta.dev(), meta.ino())),
					Err(err) => Err(-i64::from(err.raw_os_error().expect("an OS error"))),
				}
			};
			let ret = reactor::add_watch(d, a[0] as i32, found);
			// Report the mask bits that decide how the path is found.
			let finding = mask & (libc::IN_ONLYDIR | libc::IN_DONT_FOLLOW);
			d.observe
				.file("inotify_add_watch", ret, finding as i32, &path, Detail::None);
			ret
		}
		libc::SYS_inotify_rm_watch => reactor::rm_watch(d, a[0] as i32, a[1] as i32),
		libc::SYS_socket if matches!(a[0] as i32, libc::AF_INET | libc::AF_INET6) => reactor::create(d, nr as i64, a),
		// A registered ring passes a slot index, not a descriptor, so these route on the call alone.
		libc::SYS_io_uring_setup | libc::SYS_io_uring_enter | libc::SYS_io_uring_register => {
			return Ok(reactor::uring(d, s, nr as i64, a, next));
		}
		with_legacy!(libc::SYS_epoll_ctl, libc::SYS_epoll_wait)
		| libc::SYS_bind
		| libc::SYS_listen
		| libc::SYS_connect
		| libc::SYS_accept
		| libc::SYS_accept4
		| libc::SYS_getsockname
		| libc::SYS_getpeername
		| libc::SYS_setsockopt
		| libc::SYS_getsockopt
		| libc::SYS_shutdown
		| libc::SYS_sendmmsg
		| libc::SYS_recvmmsg
		| libc::SYS_epoll_pwait
		| libc::SYS_epoll_pwait2
		| libc::SYS_fcntl
		| libc::SYS_read
		| libc::SYS_write
		| libc::SYS_readv
		| libc::SYS_writev
		| libc::SYS_recvfrom
		| libc::SYS_sendto
		| libc::SYS_recvmsg
		| libc::SYS_sendmsg
			if d.fds.reactor(a[0] as i32) && !shared_fcntl(nr as i64, a[1]) =>
		{
			return Ok(reactor::syscall(d, s, nr as i64, a, next));
		}
		libc::SYS_ioctl if a[1] == libc::FIONBIO && d.fds.reactor(a[0] as i32) => {
			return Ok(reactor::syscall(d, s, nr as i64, a, next));
		}
		libc::SYS_mmap => mmap(d, a),
		libc::SYS_munmap | libc::SYS_mprotect => {
			let unmap = nr as i64 == libc::SYS_munmap;
			if !a[0].is_multiple_of(guest_mem::PAGE) || unmap && a[1] == 0 {
				return Err(-(libc::EINVAL as i64));
			}
			if a[1] == 0 {
				return Ok(Outcome::Return(0));
			}
			let Some(end) = guest_mem::try_up(a[1]).and_then(|len| a[0].checked_add(len)) else {
				return Err(-i64::from(if unmap { libc::EINVAL } else { libc::ENOMEM }));
			};
			if unmap {
				unmap_guest(&mut d.mem, a[0], end)?;
				return Ok(Outcome::Return(0));
			}
			if !d.mem.covers(a[0], end) {
				return Err(-(libc::ENOMEM as i64));
			}
			// The guest's code runs from translations alone, so its pages never execute.
			let r = raw(nr, [a[0], a[1], a[2] & !(libc::PROT_EXEC as u64), 0, 0, 0]);
			if r == 0 {
				if a[2] & libc::PROT_EXEC as u64 != 0 {
					let files: Vec<_> = d
						.mem
						.ranges(a[0], end)
						.into_iter()
						.filter_map(|range| d.mem.find(range.start).and_then(|(_, map)| map.file.as_ref()).map(|(path, _)| path.clone()))
						.collect();
					for path in files {
						let path = Path::new(&path);
						require!(d, path.is_file(), "cannot identify loaded object {}", path.display());
						d.observe.library(path, path);
					}
				}
				d.mem.protect(a[0], end, a[2] as i32);
			}
			r
		}
		libc::SYS_mremap => mremap(d, a),
		libc::SYS_brk => brk(d, a[0]),
		#[cfg(target_arch = "x86_64")]
		libc::SYS_arch_prctl => match a[0] {
			0x1002 => {
				if a[1] >= state::TASK_SIZE_MAX {
					return Err(-(libc::EINVAL as i64));
				}
				s.fs = a[1];
				0
			}
			0x1003 => {
				d.prepare_output(a[1], 8)?;
				// SAFETY: the guest's out pointer.
				unsafe { (a[1] as *mut u64).write_unaligned(s.fs) };
				0
			}
			_ => -(libc::EINVAL as i64),
		},
		libc::SYS_rt_sigaction => {
			if a[3] != 8 {
				return Err(-(libc::EINVAL as i64));
			}
			if a[1] != 0 {
				d.mem.access(a[1], 32, libc::PROT_READ)?;
			}
			if a[2] != 0 {
				d.mem.access(a[2], 32, libc::PROT_WRITE)?;
			}
			// SAFETY: the guest's kernel sigaction, checked above.
			let new = (a[1] != 0).then(|| unsafe { (a[1] as *const [u64; 4]).read_unaligned() });
			match signal::action(d, a[0], new) {
				Ok(old) => {
					if a[2] != 0 {
						d.output(a[2], 32);
						// SAFETY: the guest's out sigaction, checked above.
						unsafe { (a[2] as *mut [u64; 4]).write_unaligned(old) };
					}
					0
				}
				Err(err) => err,
			}
		}
		libc::SYS_sigaltstack => signal::altstack(d, s, a[0], a[1]),
		libc::SYS_rt_sigreturn => return Ok(Outcome::Jump(signal::sigreturn(d, s))),
		libc::SYS_rseq => -(libc::ENOSYS as i64),
		libc::SYS_getpid => vpid as i64,
		// Tokio falls back to its SIGCHLD reaper when pidfds are unavailable.
		libc::SYS_pidfd_open => -(libc::ENOSYS as i64),
		libc::SYS_sysinfo => {
			let out = a[0];
			let len = std::mem::size_of::<libc::sysinfo>() as u64;
			d.prepare_output(out, len)?;
			// SAFETY: libc::sysinfo contains only integers and byte arrays, all valid at zero.
			let mut info: libc::sysinfo = unsafe { std::mem::zeroed() };
			info.uptime = (d.clock / 1_000_000_000) as libc::c_long;
			info.totalram = GUEST_MEMORY_BYTES;
			info.freeram = info.totalram;
			info.procs = 1;
			info.mem_unit = 1;
			// SAFETY: the guest output range was checked above.
			unsafe { (out as *mut libc::sysinfo).write_unaligned(info) };
			0
		}
		libc::SYS_getppid => d.launch.parent as i64,
		libc::SYS_gettid => s.tid as i64,
		libc::SYS_set_tid_address => {
			d.threads.get_mut(&s.tid).expect("a registered guest thread").clear_tid = a[0];
			s.tid as i64
		}
		libc::SYS_kill if a[0] == vpid => signal::send(d, s, None, a[1]),
		// Every thread's id names its process to `kill`.
		libc::SYS_kill if d.threads.contains_key(&a[0]) => signal::send(d, s, None, a[1]),
		libc::SYS_kill if (a[0] as i32) > 0 => process::kill(d, u64::from(a[0] as u32), a[1]),
		libc::SYS_tgkill if a[0] == vpid => signal::send(d, s, Some(a[1]), a[2]),
		libc::SYS_tkill => signal::send(d, s, Some(a[0]), a[1]),
		libc::SYS_tgkill
		| libc::SYS_kill
		| libc::SYS_rt_sigqueueinfo
		| libc::SYS_rt_tgsigqueueinfo
		| libc::SYS_rt_sigsuspend
		| libc::SYS_rt_sigtimedwait => d.unsupported(format_args!("unsupported signal operation")),
		#[cfg(target_arch = "x86_64")]
		libc::SYS_pause => d.unsupported(format_args!("unsupported signal operation")),
		libc::SYS_getrandom => {
			d.prepare_output(a[0], a[1])?;
			for i in 0..a[1] {
				let v = d.next_random() as u8;
				// SAFETY: the guest's buffer of a[1] bytes.
				unsafe { *((a[0] + i) as *mut u8) = v };
			}
			a[1] as i64
		}
		libc::SYS_clock_gettime => {
			let clock = d.clock.checked_add(1000).ok_or(-(libc::EOVERFLOW as i64))?;
			d.prepare_output(a[1], 16)?;
			d.clock = clock;
			// SAFETY: the guest's timespec.
			unsafe { (a[1] as *mut [u64; 2]).write_unaligned([d.clock / 1_000_000_000, d.clock % 1_000_000_000]) };
			0
		}
		libc::SYS_gettimeofday => {
			let clock = d.clock.checked_add(1000).ok_or(-(libc::EOVERFLOW as i64))?;
			if a[0] != 0 {
				d.prepare_output(a[0], 16)?;
			}
			if a[1] != 0 {
				d.prepare_output(a[1], 8)?;
				// SAFETY: the guest's writable timezone, pinned to UTC.
				unsafe { (a[1] as *mut u64).write_unaligned(0) };
			}
			d.clock = clock;
			if a[0] != 0 {
				// SAFETY: the guest's timeval.
				unsafe {
					(a[0] as *mut [u64; 2]).write_unaligned([d.clock / 1_000_000_000, d.clock % 1_000_000_000 / 1000])
				};
			}
			0
		}
		#[cfg(target_arch = "x86_64")]
		libc::SYS_time => {
			let clock = d.clock.checked_add(1000).ok_or(-(libc::EOVERFLOW as i64))?;
			if a[0] != 0 {
				d.prepare_output(a[0], 8)?;
			}
			d.clock = clock;
			let t = d.clock / 1_000_000_000;
			if a[0] != 0 {
				// SAFETY: the guest's time_t.
				unsafe { (a[0] as *mut u64).write_unaligned(t) };
			}
			t as i64
		}
		libc::SYS_clock_nanosleep | libc::SYS_nanosleep => {
			// The guest clock moves without waiting, but the other guest threads take their turn.
			let (ts, absolute) = if nr as i64 == libc::SYS_nanosleep {
				(a[0], false)
			} else {
				if !matches!(a[1], 0 | 1) {
					return Err(-(libc::EINVAL as i64));
				}
				(a[2], a[1] == libc::TIMER_ABSTIME as u64)
			};
			d.mem.access(ts, 16, libc::PROT_READ)?;
			// SAFETY: the guest's readable timespec.
			let [sec, ns] = unsafe { (ts as *const [u64; 2]).read_unaligned() };
			let Some(nanos) = sec.checked_mul(1_000_000_000).and_then(|sec| sec.checked_add(ns)) else {
				return Err(-(libc::EINVAL as i64));
			};
			if ns >= 1_000_000_000 {
				return Err(-(libc::EINVAL as i64));
			}
			d.clock = if absolute {
				d.clock.max(nanos)
			} else {
				d.clock.checked_add(nanos).ok_or(-(libc::EINVAL as i64))?
			};
			return Ok(yielded(s, next));
		}
		libc::SYS_sched_yield => return Ok(yielded(s, next)),
		libc::SYS_sched_getaffinity => {
			if a[0] != 0 && a[0] != vpid && !d.threads.contains_key(&a[0]) {
				return Err(-(libc::ESRCH as i64));
			}
			if a[1] < 8 || !a[1].is_multiple_of(8) {
				return Err(-(libc::EINVAL as i64));
			}
			d.prepare_output(a[2], a[1])?;
			// SAFETY: the guest's mask of a[1] bytes.
			unsafe {
				std::ptr::write_bytes(a[2] as *mut u8, 0, a[1] as usize);
				*(a[2] as *mut u8) = 1;
			}
			8
		}
		with_legacy!(libc::SYS_ppoll, libc::SYS_poll) => return Ok(reactor::poll_fds(d, s, nr as i64, a, next)),
		with_legacy!(libc::SYS_readlinkat, libc::SYS_readlink) => {
			let (dir, ptr, buf, len, call) = if nr as i64 != libc::SYS_readlinkat {
				(libc::AT_FDCWD, a[0], a[1], a[2], "readlink")
			} else {
				(a[0] as i32, a[1], a[2], a[3], "readlinkat")
			};
			if len as i32 <= 0 {
				return Err(-(libc::EINVAL as i64));
			}
			let len = u64::from(len as u32);
			let name = path_bytes(&d.mem, ptr)?;
			if name.is_empty() {
				// An empty name reads the link a descriptor was opened on with O_NOFOLLOW.
				require!(d, dir == libc::AT_FDCWD, "unsupported {call} of a guest descriptor itself");
				return Err(-(libc::ENOENT as i64));
			}
			let at = locate(d, tid, dir, name, false)?;
			if at.is("/proc/self/exe") {
				setup_only!(d, "its measured call called {call} on /proc/self/exe");
				let n = d.exe.len().min(len as usize);
				let exe = d.exe.as_bytes()[..n].to_vec();
				d.observe
					.metadata(std::path::Path::new("/proc/self/exe"), blake3::hash(&exe));
				d.copy_to_guest(buf, &exe)?;
				n as i64
			} else if let Some(target) = own_link(d, tid, &at) {
				setup_only!(d, "its measured call called {call} on {}", at.path.display());
				let shown = &target.as_bytes()[..target.len().min(len as usize)];
				d.copy_to_guest(buf, shown)?;
				let detail = Detail::Target(String::from_utf8_lossy(shown).into_owned());
				let ret = shown.len() as i64;
				d.observe.file(call, ret, 0, &at.path, detail);
				ret
			} else {
				let path = &at.path;
				setup_only!(d, "its measured call called {call} on {}", path.display());
				let writable = d.mem.writable_prefix(buf, len);
				if writable == 0 {
					return Err(-(libc::EFAULT as i64));
				}
				let [dir, name] = at.args();
				let args = [dir, name, buf, writable, 0, 0];
				let (ret, output) = raw_read_guest(d, libc::SYS_readlinkat as u64, args, buf, writable, 2)?;
				let target = if ret > 0 {
					&output[..ret as usize]
				} else {
					b""
				};
				if ret > 0 && (path.starts_with("/proc") || ret as u64 == len) {
					// Keyed by where the link leads, so a target the checkout owns drops as its other
					// reads do, and one naming no path, such as a pipe's inode, is `?`.
					let target = std::path::Path::new(std::ffi::OsStr::from_bytes(target));
					let target = if target.is_absolute() {
						target
					} else {
						std::path::Path::new("?")
					};
					d.observe.metadata(target, blake3::hash(target.as_os_str().as_bytes()));
				}
				d.observe.file(
					call,
					ret,
					0,
					path,
					Detail::Target(String::from_utf8_lossy(target).into_owned()),
				);
				ret
			}
		}
		with_legacy!(libc::SYS_openat, libc::SYS_open) => {
			let (dir, ptr, flags, call) = if nr as i64 != libc::SYS_openat {
				(libc::AT_FDCWD, a[0], a[1] as i32, "open")
			} else {
				(a[0] as i32, a[1], a[2] as i32, "openat")
			};
			let mode = if nr as i64 != libc::SYS_openat { a[2] } else { a[3] };
			let name = path_bytes(&d.mem, ptr)?;
			let tmpfile = flags & libc::O_TMPFILE == libc::O_TMPFILE;
			let only = flags & libc::O_PATH != 0;
			let writes = !only && flags & (libc::O_ACCMODE | libc::O_CREAT | libc::O_TRUNC) != 0;
			let exclusive = flags & (libc::O_CREAT | libc::O_EXCL) == libc::O_CREAT | libc::O_EXCL;
			let follow = flags & libc::O_NOFOLLOW == 0 && (only || !exclusive);
			let at = if writes {
				resolve(d, tid, dir, name, follow)?
			} else {
				locate(d, tid, dir, name, follow)?
			};
			let file = at.guest.as_ref().and_then(|guest| kernel_file(d, guest));
			// The guest has no controlling terminal, whatever the runner's.
			let terminal = at.is("/dev/tty") && !only;
			if terminal || file.is_some() {
				if at.linked {
					setup_only!(d, "its measured call called {call} on {}", at.path.display());
				}
				let ret = match file {
					None => -(libc::ENXIO as i64),
					Some(file) => {
						if !file.pinned {
							setup_only!(d, "its measured call read {}", file.path);
						}
						file.open(d, flags, at.directory).unwrap_or_else(|err| err)
					}
				};
				// The file is the same everywhere, but not the host's link that chose it.
				if at.linked && let Some(guest) = &at.guest {
					let target = String::from_utf8_lossy(guest.bytes()).into_owned();
					d.observe.file(call, ret, flags, &at.path, Detail::Target(target));
				}
				return Ok(Outcome::Return(ret));
			}
			let path = &at.path;
			setup_only!(d, "its measured call called {call} on {}", path.display());
			// Writes to the null device go nowhere; any other kernel file's change the host.
			require!(
				d,
				!writes || at.is("/dev/null") || !observe::pseudo(at.host()),
				"unsupported writable guest open of {}",
				path.display()
			);
			// The kernel keeps a running program's file from being written, but runs the worker,
			// not the guest. Its file may be the build's own, under another name.
			if !only
				&& !exclusive
				&& flags & (libc::O_ACCMODE | libc::O_TRUNC) != 0
				&& same_file(at.host(), std::path::Path::new(&d.image), follow)
			{
				let ret = -(libc::ETXTBSY as i64);
				d.observe.file(call, ret, flags, path, Detail::None);
				return Err(ret);
			}
			let object = match at.descriptor().and_then(|fd| d.fds.object(fd)) {
				None | Some(fds::Object::File { .. }) => fds::Object::File {
					read: !only && flags & libc::O_ACCMODE != libc::O_WRONLY,
					write: !only && flags & libc::O_ACCMODE != libc::O_RDONLY,
				},
				Some(file @ fds::Object::Virtual { .. }) => file.clone(),
				Some(_) => d.unsupported(format_args!("unsupported open of {}", path.display())),
			};
			let [host_dir, host_name] = at.args();
			let args = [host_dir, host_name, (flags | libc::O_CLOEXEC) as u64, mode, 0, 0];
			let ret = descriptor(d, libc::SYS_openat as u64, args, object, flags & libc::O_CLOEXEC != 0);
			// The guest's own limit decides this one, before the host looks for the file.
			if ret == Err(-(libc::EMFILE as i64)) {
				return Err(-(libc::EMFILE as i64));
			}
			let ret = ret.unwrap_or_else(|err| err);
			// An open setup can read names the file it found, and any other
			// only its path, since what setup writes is no input. Setup reads back its own unnamed file.
			if writes && (flags & libc::O_ACCMODE == libc::O_WRONLY || tmpfile) {
				d.observe.file(call, ret, flags, path, Detail::None);
			} else if let Some((host, _)) = d.fds.host(ret as i32) {
				let (host, resolved) = (host.clone(), d.fd_path(ret as i32));
				d.observe.open(call, &host, flags, path, &resolved);
			} else {
				d.observe.file(call, ret, flags, path, Detail::None);
			}
			ret
		}
		with_legacy!(
			libc::SYS_newfstatat | libc::SYS_statx | libc::SYS_fstat,
			libc::SYS_stat | libc::SYS_lstat
		) => {
			let (dir, ptr, flags, output, call) = match nr as i64 {
				libc::SYS_newfstatat => (a[0] as i32, a[1], a[3] as i32, a[2], "fstatat"),
				libc::SYS_statx => (a[0] as i32, a[1], a[2] as i32, a[4], "statx"),
				libc::SYS_fstat => (a[0] as i32, 0, libc::AT_EMPTY_PATH, a[1], "fstat"),
				#[cfg(target_arch = "x86_64")]
				libc::SYS_stat => (libc::AT_FDCWD, a[0], 0, a[1], "stat"),
				_ => (libc::AT_FDCWD, a[0], libc::AT_SYMLINK_NOFOLLOW, a[1], "lstat"),
			};
			let size = if call == "statx" {
				std::mem::size_of::<libc::statx>()
			} else {
				std::mem::size_of::<libc::stat>()
			};
			d.prepare_output(output, size as u64)?;
			let name = if ptr == 0 && flags & libc::AT_EMPTY_PATH != 0 {
				&b""[..]
			} else {
				path_bytes(&d.mem, ptr)?
			};
			let nofollow = flags & libc::AT_SYMLINK_NOFOLLOW != 0;
			let itself = name.is_empty() && flags & libc::AT_EMPTY_PATH != 0;
			let at = if itself {
				if dir != libc::AT_FDCWD && d.fds.get(dir).is_none() {
					return Err(-(libc::EBADF as i64));
				}
				None
			} else {
				Some(locate(d, tid, dir, name, !nofollow)?)
			};
			// A path to a descriptor's own link stats as the descriptor does.
			let fd = match &at {
				None => Some(dir),
				Some(_) if nofollow => None,
				Some(at) => at.descriptor(),
			};
			let extended = call == "statx";
			if let Some(fd) = fd {
				require!(
					d,
					!d.fds.reactor(fd),
					"unsupported stat on guest reactor descriptor"
				);
				if let Some(&fds::Object::Virtual { len, pinned, ref path }) = d.fds.object(fd) {
					if !pinned {
						setup_only!(d, "its measured call statted {path}");
					}
					return Ok(Outcome::Return(virtual_stat(len, output, extended)));
				}
			}
			let path = match &at {
				Some(at) => at.path.clone(),
				None => d.observe.path(d, dir, b""),
			};
			setup_only!(d, "its measured call called {call} on {}", path.display());
			let ret = if fd.is_some_and(|fd| d.owns_launch_stream(fd)) {
				stream_stat(output, extended)
			} else {
				let [host_dir, host_name] = match &at {
					Some(at) => at.args(),
					None => [
						d.fds.host(dir).map_or(dir, |(host, _)| host.as_raw_fd()) as u64,
						c"".as_ptr() as u64,
					],
				};
				if extended {
					raw(nr, [host_dir, host_name, flags as u64, a[3], output, 0])
				} else {
					raw(
						libc::SYS_newfstatat as u64,
						[host_dir, host_name, output, flags as u64, 0, 0],
					)
				}
			};
			let detail = if extended {
				Detail::Mask(a[3] as i32)
			} else {
				Detail::None
			};
			d.observe.file(call, ret, flags, &path, detail);
			if ret == 0 {
				d.observe.stat_value(next, &path, extended, output);
			}
			ret
		}
		libc::SYS_statfs | libc::SYS_fstatfs => {
			let (path, call, at) = if nr as i64 == libc::SYS_statfs {
				let at = locate(d, tid, libc::AT_FDCWD, path_bytes(&d.mem, a[0])?, true)?;
				(at.path.clone(), "statfs", Some(at))
			} else {
				let fd = a[0] as i32;
				require!(
					d,
					!d.fds.reactor(fd) && !matches!(d.fds.object(fd), Some(fds::Object::Virtual { .. })),
					"unsupported fstatfs on guest descriptor {fd}"
				);
				(d.observe.path(d, fd, b""), "fstatfs", None)
			};
			setup_only!(d, "its measured call called {call} on {}", path.display());
			d.prepare_output(a[1], std::mem::size_of::<libc::statfs>() as u64)?;
			let ret = match &at {
				Some(at) if at.descriptor().is_some_and(|fd| d.owns_launch_stream(fd)) => stream_statfs(a[1]),
				Some(at) => raw(nr, [at.args()[1], a[1], 0, 0, 0, 0]),
				None if d.owns_launch_stream(a[0] as i32) => stream_statfs(a[1]),
				None => raw(nr, hosted(d, a).0),
			};
			d.observe.file(call, ret, 0, &path, Detail::None);
			if ret == 0 {
				d.observe.statfs_value(next, &path, a[1]);
			}
			ret
		}
		with_legacy!(libc::SYS_faccessat | libc::SYS_faccessat2, libc::SYS_access) => {
			let (dir, ptr, mode, flags, call) = if !matches!(nr as i64, libc::SYS_faccessat | libc::SYS_faccessat2) {
				(libc::AT_FDCWD, a[0], a[1], 0, "access")
			} else {
				(
					a[0] as i32,
					a[1],
					a[2],
					if nr as i64 == libc::SYS_faccessat2 {
						a[3] as i32
					} else {
						0
					},
					"faccessat",
				)
			};
			let name = path_bytes(&d.mem, ptr)?;
			require!(
				d,
				!name.is_empty() || flags & libc::AT_EMPTY_PATH == 0,
				"unsupported {call} of a guest descriptor itself"
			);
			let at = locate(d, tid, dir, name, flags & libc::AT_SYMLINK_NOFOLLOW == 0)?;
			let path = &at.path;
			setup_only!(d, "its measured call called {call} on {}", path.display());
			let [host_dir, host_name] = at.args();
			let ret = if flags == 0 {
				raw(libc::SYS_faccessat as u64, [host_dir, host_name, mode, 0, 0, 0])
			} else {
				raw(nr, [host_dir, host_name, mode, flags as u64, 0, 0])
			};
			d.observe.file(call, ret, flags, path, Detail::Mode(mode));
			ret
		}
		libc::SYS_getdents64 => {
			let fd = a[0] as i32;
			let path = d.fd_path(fd);
			setup_only!(d, "its measured call called getdents64 on {}", path.display());
			require!(
				d,
				d.fds.reads(fd),
				"getdents64 on an unobserved guest descriptor {fd}"
			);
			// The kernel's own directories list the host's processes, threads, descriptors, and CPUs.
			require!(
				d,
				!observe::pseudo(&path),
				"unpinned guest listing of {}",
				path.display()
			);
			let writable = d.mem.writable_prefix(a[1], a[2]);
			if writable == 0 && a[2] != 0 {
				return Err(-(libc::EFAULT as i64));
			}
			let (mut args, _) = hosted(d, a);
			args[2] = writable;
			let (ret, output) = raw_read_guest(d, nr, args, a[1], writable, 1)?;
			d.observe.file("getdents64", ret, 0, &path, Detail::None);
			if ret > 0 {
				// SAFETY: getdents64 succeeded and returned this much of the guest buffer.
				d.observe.metadata(&path, blake3::hash(&output[..ret as usize]));
			}
			ret
		}
		libc::SYS_prlimit64 => {
			require!(d, a[0] == 0 || a[0] == vpid, "prlimit64 of another process");
			// Pinned: the stack the loader mapped, and fixed descriptor and process limits.
			let resource = a[1] as u32;
			let limit = match resource {
				libc::RLIMIT_STACK => [state::STACK_SIZE; 2],
				libc::RLIMIT_NOFILE => [d.launch.nofile_soft, 4096],
				libc::RLIMIT_NPROC => [4096; 2],
				libc::RLIMIT_AS | libc::RLIMIT_DATA => [libc::RLIM_INFINITY; 2],
				resource => d.unsupported(format_args!("unsupported prlimit64 resource {resource}")),
			};
			if a[3] != 0 {
				d.mem.access(a[3], 16, libc::PROT_WRITE)?;
			}
			if a[2] != 0 {
				d.mem.access(a[2], 16, libc::PROT_READ)?;
				// SAFETY: the new limit is a fully covered guest rlimit64.
				let new_limit = unsafe { (a[2] as *const [u64; 2]).read_unaligned() };
				if new_limit[0] > new_limit[1] {
					return Err(-(libc::EINVAL as i64));
				}
				match resource {
					libc::RLIMIT_NOFILE => {
						if new_limit[1] > 4096 {
							return Err(-(libc::EPERM as i64));
						}
						require!(d, new_limit[1] == 4096, "lowering RLIMIT_NOFILE hard limit");
						require!(
							d,
							new_limit[0] >= d.launch.nofile_soft,
							"lowering RLIMIT_NOFILE soft limit"
						);
						d.launch.nofile_soft = new_limit[0];
					}
					_ => require!(d, new_limit == limit, "modifying pinned resource limit"),
				}
			}
			if a[3] != 0 {
				d.output(a[3], 16);
				// SAFETY: prlimit64 is querying a limit into the guest's rlimit64, checked above.
				unsafe { (a[3] as *mut [u64; 2]).write_unaligned(limit) };
			}
			0
		}
		libc::SYS_uname => {
			setup_only!(d, "its measured call called uname");
			d.prepare_output(a[0], std::mem::size_of::<libc::utsname>() as u64)?;
			let ret = raw(nr, a);
			let bytes = if ret == 0 {
				// SAFETY: uname succeeded and wrote a fully initialized utsname.
				unsafe { std::slice::from_raw_parts(a[0] as *const u8, std::mem::size_of::<libc::utsname>()) }
			} else {
				b""
			};
			let hash = crate::inputs::traced_hash(bytes);
			d.observe
				.file("uname", ret, 0, std::path::Path::new(&hash), Detail::None);
			ret
		}
		libc::SYS_chdir | libc::SYS_fchdir => {
			let (path, call, at) = if nr as i64 == libc::SYS_chdir {
				let at = resolve(d, tid, libc::AT_FDCWD, path_bytes(&d.mem, a[0])?, true)?;
				(at.path.clone(), "chdir", Some(at))
			} else {
				let fd = a[0] as i32;
				require!(
					d,
					!d.fds.reactor(fd) && !matches!(d.fds.object(fd), Some(fds::Object::Virtual { .. })),
					"unsupported fchdir on guest descriptor {fd}"
				);
				(d.observe.path(d, fd, b""), "fchdir", None)
			};
			setup_only!(d, "its measured call called {call} on {}", path.display());
			let ret = match &at {
				Some(at) => raw(nr, [at.args()[1], 0, 0, 0, 0, 0]),
				None => raw(nr, hosted(d, a).0),
			};
			// An open of the shown directory reaches the real staging directory. Check
			// where the kernel landed, including through symlinks and /proc/self/fd.
			if ret == 0 {
				let cwd = std::env::current_dir().expect("cannot resolve the guest working directory");
				// Its `getcwd` would name the host's process.
				require!(
					d,
					!cwd.starts_with("/proc"),
					"unsupported {call} to {}",
					path.display()
				);
			}
			if ret == 0
				&& let Some(pin) = &d.launch.pin
			{
				let cwd = std::env::current_dir().expect("cannot resolve the guest working directory");
				for image in [&pin.shown, &pin.real] {
					require!(
						d,
						!cwd.starts_with(Path::new(image).parent().expect("a file's directory")),
						"unsupported {call} under SwoleSim's pinned directory"
					);
				}
			}
			d.observe.file(call, ret, 0, &path, Detail::None);
			ret
		}
		libc::SYS_getcwd => {
			setup_only!(d, "its measured call called getcwd");
			let writable = d.mem.writable_prefix(a[0], a[1]);
			if writable == 0 && a[1] != 0 {
				return Err(-(libc::EFAULT as i64));
			}
			let mut args = a;
			args[1] = writable;
			let (ret, output) = raw_read_guest(d, nr, args, a[0], writable, 0)?;
			let path = if ret > 0 {
				let bytes = &output[..ret as usize];
				bytes.split(|&byte| byte == 0).next().unwrap_or(bytes)
			} else {
				b"?"
			};
			d.observe.file(
				"getcwd",
				ret,
				0,
				std::path::Path::new(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(path)),
				Detail::None,
			);
			ret
		}
		libc::SYS_close => {
			d.close(a[0] as i32);
			0
		}
		// GLib closes, or marks close-on-exec, every descriptor but the ones it passes before a
		// spawn's exec. The guest's table holds only the guest's.
		libc::SYS_close_range => {
			let (first, last, flags) = (a[0] as u32, a[1] as u32, a[2] as u32);
			require!(
				d,
				flags & !libc::CLOSE_RANGE_CLOEXEC == 0,
				"unsupported close_range flags {flags:#x}"
			);
			if first > last {
				return Err(-(libc::EINVAL as i64));
			}
			for fd in d.fds.range(first, last) {
				if flags == 0 {
					d.close(fd);
				} else {
					d.fds.get_mut(fd).expect("an open descriptor").cloexec = true;
				}
			}
			0
		}
		with_legacy!(libc::SYS_pipe2, libc::SYS_pipe) => {
			// Pipes between guest processes carry only what they wrote, which is pinned already.
			// A blocking read waits for the writer, so a read to its end gets the same bytes
			// whatever the host's timing, though how each read splits them can differ.
			let flags = if nr as i64 == libc::SYS_pipe2 { a[1] as i32 } else { 0 };
			require!(d, flags & !libc::O_CLOEXEC == 0, "unsupported pipe flags {flags:#x}");
			host_pair(d, a[0], Pipe::Bytes, flags & libc::O_CLOEXEC != 0)?
		}
		with_legacy!(libc::SYS_dup | libc::SYS_dup3, libc::SYS_dup2) => {
			let (old, new) = (a[0] as i32, a[1] as i32);
			let limit = d.launch.nofile_soft;
			if nr as i64 == libc::SYS_dup {
				let new = d.fds.vacant(0, limit)?;
				d.duplicate(old, new, false);
				return Ok(Outcome::Return(i64::from(new)));
			}
			let flags = if nr as i64 == libc::SYS_dup3 { a[2] as i32 } else { 0 };
			if flags & !libc::O_CLOEXEC != 0 || old == new && nr as i64 == libc::SYS_dup3 {
				return Err(-(libc::EINVAL as i64));
			}
			if old != new {
				if d.fds.get(old).is_none() || new < 0 || new as u64 >= limit {
					return Err(-(libc::EBADF as i64));
				}
				d.duplicate(old, new, flags & libc::O_CLOEXEC != 0);
			}
			i64::from(new)
		}
		libc::SYS_fadvise64 => {
			// A hint, which changes no byte a read returns.
			let fd = a[0] as i32;
			require!(
				d,
				d.fds.reads(fd) || d.fds.pipe(fd).is_some(),
				"fadvise64 on an unobserved guest descriptor {fd}"
			);
			raw(nr, hosted(d, a).0)
		}
		// The guest copies through its own reads and writes instead, which carry the same bytes.
		libc::SYS_splice | libc::SYS_tee | libc::SYS_vmsplice => -(libc::ENOSYS as i64),
		libc::SYS_lseek | libc::SYS_pread64 if d.fds.pipe(a[0] as i32).is_some() => -(libc::ESPIPE as i64),
		libc::SYS_read | libc::SYS_recvfrom if d.fds.pipe(a[0] as i32).is_some() => {
			setup_only!(d, "its measured call read from a pipe");
			require!(
				d,
				nr as i64 == libc::SYS_read || d.fds.pipe(a[0] as i32) == Some(Pipe::Packets) && a[3..] == [0; 3],
				"unsupported recvfrom of guest descriptor {}",
				a[0]
			);
			d.prepare_output(a[1], a[2])?;
			let (args, host) = hosted(d, a);
			return Ok(Outcome::Block(Blocked::Syscall {
				nr: nr as i64,
				args,
				next,
				held: Held::File(host),
				deadline: None,
			}));
		}
		libc::SYS_write | libc::SYS_writev if d.fds.pipe(a[0] as i32).is_some() => {
			// A full pipe waits for its reader, which may be another guest thread of this process.
			validate_write_args(d, nr, a)?;
			let (args, host) = hosted(d, a);
			return Ok(Outcome::Block(Blocked::Syscall {
				nr: nr as i64,
				args,
				next,
				held: Held::File(host),
				deadline: None,
			}));
		}
		libc::SYS_read | libc::SYS_pread64 | libc::SYS_lseek => {
			let fd = a[0] as i32;
			if let Some(&fds::Object::Virtual { pinned, ref path, .. }) = d.fds.object(fd) {
				if !pinned {
					setup_only!(d, "its measured call read {path}");
				}
			} else {
				let path = d.fd_path(fd);
				setup_only!(d, "its measured call read {}", path.display());
				require!(
					d,
					d.fds.reads(fd),
					"read from an unobserved guest descriptor {fd}"
				);
				require!(
					d,
					!observe::pseudo(&path),
					"unpinned guest read from {}",
					path.display()
				);
			}
			let (mut args, _) = hosted(d, a);
			if nr as i64 != libc::SYS_lseek {
				let writable = d.mem.writable_prefix(a[1], a[2]);
				if writable == 0 && a[2] != 0 {
					return Err(-(libc::EFAULT as i64));
				}
				args[2] = writable;
				raw_read_guest(d, nr, args, a[1], writable, 1)?.0
			} else {
				raw(nr, args)
			}
		}
		libc::SYS_clone => clone(
			d,
			s,
			&thread::Clone {
				flags: a[0],
				stack: a[1],
				parent_tid: a[2],
				child_tid: if cfg!(target_arch = "aarch64") { a[4] } else { a[3] },
				#[cfg(target_arch = "x86_64")]
				tls: a[4],
			},
			next,
		),
		libc::SYS_clone3 => {
			// flags, pidfd, child_tid, parent_tid, exit_signal, stack, stack_size, tls,
			// set_tid, set_tid_size, cgroup.
			if a[1] < 64 || !a[1].is_multiple_of(8) {
				return Err(-(libc::EINVAL as i64));
			}
			let size = a[1].min(88);
			d.mem.access(a[0], size, libc::PROT_READ)?;
			let mut args = [0u64; 11];
			// SAFETY: the guest's clone_args, as long as it says, checked above.
			unsafe { std::ptr::copy_nonoverlapping(a[0] as *const u8, args.as_mut_ptr().cast(), size as usize) };
			if args[0] & 0xff != 0 || args[4] > 0xff || (args[5] == 0) != (args[6] == 0) {
				return Err(-(libc::EINVAL as i64));
			}
			// The kernel reads pidfd only for CLONE_PIDFD, which `clone` below rejects.
			require!(
				d,
				args[8..].iter().all(|&arg| arg == 0),
				"unsupported clone3 set_tid or cgroup"
			);
			// glibc probes CLONE_CLEAR_SIGHAND with clone3 and resets dispositions
			// itself on kernels that return EINVAL for the unsupported flag.
			const CLONE_CLEAR_SIGHAND: u64 = 1 << 32;
			if args[0] & CLONE_CLEAR_SIGHAND != 0 {
				return Err(-(libc::EINVAL as i64));
			}
			let stack = if args[5] == 0 {
				0
			} else {
				args[5].checked_add(args[6]).ok_or(-(libc::EINVAL as i64))?
			};
			clone(
				d,
				s,
				&thread::Clone {
					flags: args[0] | args[4],
					stack,
					parent_tid: args[3],
					child_tid: args[2],
					#[cfg(target_arch = "x86_64")]
					tls: args[7],
				},
				next,
			)
		}
		#[cfg(target_arch = "x86_64")]
		libc::SYS_fork | libc::SYS_vfork => process::fork(
			d,
			s,
			&process::Fork {
				vfork: nr as i64 == libc::SYS_vfork,
				..Default::default()
			},
		),
		libc::SYS_execve => process::execve(d, s, a),
		libc::SYS_execveat => d.unsupported(format_args!("unsupported execveat")),
		libc::SYS_wait4 | libc::SYS_waitid => return process::wait(d, nr as i64, a, next),
		libc::SYS_exit_group => d.finish(s, a[0] as i32),
		libc::SYS_exit => return Ok(Outcome::Exit(a[0] as i32)),
		libc::SYS_getuid | libc::SYS_geteuid | libc::SYS_getgid | libc::SYS_getegid => 1000,
		libc::SYS_getresuid | libc::SYS_getresgid => {
			for at in [a[0], a[1], a[2]] {
				d.mem.access(at, 4, libc::PROT_WRITE)?;
			}
			for at in [a[0], a[1], a[2]] {
				d.output(at, 4);
				// SAFETY: the guest's id, checked above.
				unsafe { (at as *mut u32).write_unaligned(1000) };
			}
			0
		}
		// The guest leads its own process group and session.
		#[cfg(target_arch = "x86_64")]
		libc::SYS_getpgrp => vpid as i64,
		libc::SYS_getpgid | libc::SYS_getsid if a[0] == 0 || a[0] == vpid => vpid as i64,
		libc::SYS_write | libc::SYS_writev if d.owns_launch_stream(a[0] as i32) => {
			// The launch's stdin is the read end of an empty pipe.
			if !d.fds.get(a[0] as i32).is_some_and(fds::Entry::measured_write) {
				return Err(-(libc::EBADF as i64));
			}
			match write_whole(d, nr, a)? {
				Written { done: 0, stopped, .. } => stopped,
				Written { done, .. } => done,
			}
		}
		libc::SYS_write | libc::SYS_writev | libc::SYS_pwrite64 => written(d, nr, a)?,
		libc::SYS_ftruncate => {
			let fd = a[0] as i32;
			let path = d.fd_path(fd);
			setup_only!(d, "its measured call truncated {}", path.display());
			require!(
				d,
				d.fds.writes(fd),
				"unsupported ftruncate of guest descriptor {fd}"
			);
			let ret = uninterrupted(nr, hosted(d, a).0);
			require!(d, ret == 0, "setup's ftruncate of {} failed", path.display());
			0
		}
		// GStreamer's plugin loader flushes its pipe with fsync, which Linux refuses, and syncs the
		// registry it wrote. Neither changes a byte the guest reads back.
		libc::SYS_fsync | libc::SYS_fdatasync => {
			let fd = a[0] as i32;
			setup_only!(d, "its measured call synced descriptor {fd}");
			if d.fds.pipe(fd).is_some() {
				-(libc::EINVAL as i64)
			} else {
				require!(
					d,
					d.fds.writes(fd),
					"unsupported sync of guest descriptor {fd}"
				);
				let ret = uninterrupted(nr, hosted(d, a).0);
				require!(d, ret == 0, "setup's sync of {} failed", d.fd_path(fd).display());
				0
			}
		}
		with_legacy!(
			libc::SYS_unlinkat | libc::SYS_mkdirat,
			libc::SYS_unlink | libc::SYS_rmdir | libc::SYS_mkdir
		) => {
			let (dir, ptr, flags, call) = match nr as i64 {
				#[cfg(target_arch = "x86_64")]
				libc::SYS_unlink => (libc::AT_FDCWD, a[0], 0, "unlink"),
				#[cfg(target_arch = "x86_64")]
				libc::SYS_rmdir => (libc::AT_FDCWD, a[0], 0, "rmdir"),
				libc::SYS_unlinkat => (a[0] as i32, a[1], a[2] as i32, "unlinkat"),
				#[cfg(target_arch = "x86_64")]
				libc::SYS_mkdir => (libc::AT_FDCWD, a[0], 0, "mkdir"),
				_ => (a[0] as i32, a[1], 0, "mkdirat"),
			};
			let at = resolve(d, tid, dir, path_bytes(&d.mem, ptr)?, false)?;
			let path = &at.path;
			setup_only!(d, "its measured call called {call} on {}", path.display());
			let [host_dir, host_name] = at.args();
			let ret = match nr as i64 {
				#[cfg(target_arch = "x86_64")]
				libc::SYS_mkdir => raw(libc::SYS_mkdirat as u64, [host_dir, host_name, a[1], 0, 0, 0]),
				libc::SYS_mkdirat => raw(nr, [host_dir, host_name, a[2], 0, 0, 0]),
				#[cfg(target_arch = "x86_64")]
				libc::SYS_rmdir => raw(
					libc::SYS_unlinkat as u64,
					[host_dir, host_name, libc::AT_REMOVEDIR as u64, 0, 0, 0],
				),
				_ => raw(
					libc::SYS_unlinkat as u64,
					[host_dir, host_name, flags as u64, 0, 0, 0],
				),
			};
			d.observe.file(call, ret, flags, path, Detail::None);
			ret
		}
		with_legacy!(libc::SYS_renameat | libc::SYS_renameat2, libc::SYS_rename) => {
			let (from, to, flags) = match nr as i64 {
				#[cfg(target_arch = "x86_64")]
				libc::SYS_rename => ((libc::AT_FDCWD, a[0]), (libc::AT_FDCWD, a[1]), 0),
				libc::SYS_renameat => ((a[0] as i32, a[1]), (a[2] as i32, a[3]), 0),
				_ => ((a[0] as i32, a[1]), (a[2] as i32, a[3]), a[4] as i32),
			};
			let from = resolve(d, tid, from.0, path_bytes(&d.mem, from.1)?, false)?;
			let to = resolve(d, tid, to.0, path_bytes(&d.mem, to.1)?, false)?;
			setup_only!(d, "its measured call renamed {}", from.path.display());
			let ([from_dir, from_name], [to_dir, to_name]) = (from.args(), to.args());
			let ret = raw(
				libc::SYS_renameat2 as u64,
				[from_dir, from_name, to_dir, to_name, flags as u64, 0],
			);
			// Both names are inputs: what each held decides the result.
			d.observe.file("rename", ret, flags, &from.path, Detail::None);
			d.observe.file("rename-to", ret, flags, &to.path, Detail::None);
			ret
		}
		libc::SYS_socket => {
			require!(d, a[0] == libc::AF_UNIX as u64, "unsupported socket domain {}", a[0]);
			let flags = a[1] as i32;
			let args = [a[0], (flags | libc::SOCK_CLOEXEC) as u64, a[2], 0, 0, 0];
			let ret = descriptor(d, nr, args, fds::Object::Socket, flags & libc::SOCK_CLOEXEC != 0)?;
			// Making a socket takes nothing in, so a measured call may.
			d.observe.started("socket");
			ret
		}
		libc::SYS_bind | libc::SYS_connect => {
			let call = if nr as i64 == libc::SYS_bind { "bind" } else { "connect" };
			let fd = a[0] as i32;
			require!(
				d,
				d.fds.object(fd) == Some(&fds::Object::Socket),
				"unsupported {call} on guest descriptor {fd}"
			);
			let path = match unix_address(d, a[1], a[2])? {
				// An abstract name is in no directory.
				(true, name) => std::path::PathBuf::from(
					<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec([b"@", name.as_slice()].concat()),
				),
				(false, name) => {
					let at = resolve(d, tid, libc::AT_FDCWD, &name, true)?;
					require!(
						d,
						!at.proc,
						"unsupported {call} through {}",
						at.path.display()
					);
					at.path
				}
			};
			setup_only!(d, "its measured call called {call} on {}", path.display());
			let ret = raw(nr, hosted(d, a).0);
			d.observe.file(call, ret, 0, &path, Detail::None);
			ret
		}
		libc::SYS_sched_setaffinity => {
			if a[0] != 0 && a[0] != vpid && !d.threads.contains_key(&a[0]) {
				return Err(-(libc::ESRCH as i64));
			}
			if a[1] == 0 {
				return Err(-(libc::EINVAL as i64));
			}
			d.mem.access(a[2], a[1], libc::PROT_READ)?;
			// SAFETY: the guest's mask of a[1] bytes, checked above.
			let mask = unsafe { std::slice::from_raw_parts(a[2] as *const u8, a[1] as usize) };
			// Every guest thread already runs one at a time, as on one CPU, whichever a mask names.
			match mask.iter().map(|byte| byte.count_ones()).sum::<u32>() {
				0 => -(libc::EINVAL as i64),
				1 => 0,
				_ => d.refuse(
					format_args!("the benchmark asks for more than the one CPU sim pins every count to"),
					super::super::AFFINITY,
				),
			}
		}
		// The guest's table answers these for any descriptor, in a measured call too.
		libc::SYS_fcntl if shared_fcntl(nr as i64, a[1]) => {
			let fd = a[0] as i32;
			match a[1] as i32 {
				libc::F_GETFD => i64::from(d.fds.get(fd).expect("an open descriptor").cloexec),
				libc::F_SETFD => {
					d.fds.get_mut(fd).expect("an open descriptor").cloexec = a[2] as i32 & libc::FD_CLOEXEC != 0;
					0
				}
				op => {
					let limit = d.launch.nofile_soft;
					let min = i32::try_from(a[2] as u32)
						.ok()
						.filter(|&min| (min as u64) < limit)
						.ok_or(-(libc::EINVAL as i64))?;
					let new = d.fds.vacant(min, limit)?;
					d.duplicate(fd, new, op == libc::F_DUPFD_CLOEXEC);
					i64::from(new)
				}
			}
		}
		libc::SYS_fcntl
			if a[1] == libc::F_GETPIPE_SZ as u64 && d.fds.pipe(a[0] as i32) == Some(Pipe::Bytes) =>
		{
			setup_only!(d, "its measured call queried pipe {}", a[0]);
			// Linux's default capacity, which a new pipe has unless its user holds too many.
			1 << 16
		}
		libc::SYS_fcntl
			if a[1] == libc::F_SETPIPE_SZ as u64 && d.fds.pipe(a[0] as i32) == Some(Pipe::Bytes) =>
		{
			setup_only!(d, "its measured call resized pipe {}", a[0]);
			// What a resize allows follows the host's `pipe-max-size`, so the guest's never does.
			-(libc::EPERM as i64)
		}
		libc::SYS_fcntl => {
			setup_only!(d, "its measured call queried descriptor {}", a[0]);
			let fd = a[0] as i32;
			match a[1] as i32 {
				// Whether the runner captures it with a pipe or a file, only how it opened shows.
				libc::F_GETFL if d.owns_launch_stream(fd) => raw(nr, hosted(d, a).0) & i64::from(libc::O_ACCMODE),
				libc::F_GETFL => raw(nr, hosted(d, a).0),
				// A non-blocking pipe or socket would return what the host's timing left in it; a
				// file's reads return the same bytes either way.
				libc::F_SETFL => {
					require!(
						d,
						matches!(d.fds.object(fd), Some(fds::Object::File { .. })),
						"unsupported F_SETFL on guest descriptor {fd}, which is not a file"
					);
					raw(nr, hosted(d, a).0)
				}
				op => d.unsupported(format_args!("unsupported fcntl operation {op}")),
			}
		}
		libc::SYS_ioctl => match a[1] {
			// No guest descriptor is a terminal, whatever the runner's are.
			libc::TCGETS
			| libc::TCGETS2
			| libc::TCGETA
			| libc::TIOCGWINSZ
			| libc::TIOCGPGRP
			| libc::TIOCSCTTY
			| libc::TIOCSPGRP => -(libc::ENOTTY as i64),
			_ => d.unsupported(format_args!("unsupported ioctl request {:#x}", a[1])),
		},
		libc::SYS_set_robust_list => 0,
		// A thread's name is for debuggers, which never see the guest's.
		libc::SYS_prctl if a[0] == libc::PR_SET_NAME as u64 => 0,
		// Rewriting the argument area needs CAP_SYS_RESOURCE, which the guest is pinned without, as
		// coreutils' `env` finds when it renames itself.
		libc::SYS_prctl if a[0] == libc::PR_SET_MM as u64 => -(libc::EPERM as i64),
		// mimalloc v2 names its anonymous mappings. Keep Linux's answer for kernels without the
		// optional mapping-name support while retaining a stable guest view.
		libc::SYS_prctl if a[0] == libc::PR_SET_VMA as u64 && a[1] == libc::PR_SET_VMA_ANON_NAME as u64 => {
			-(libc::EINVAL as i64)
		}
		libc::SYS_prctl => d.unsupported(format_args!("unsupported prctl option {}", a[0])),
		libc::SYS_madvise => {
			// Glibc probes MADV_GUARD_INSTALL before falling back to mprotect for guard pages.
			const MADV_GUARD_INSTALL: i32 = 102;
			let advice = a[2] as i32;
			// As a kernel without them would: callers fall back to clearing memory a fork copies
			// themselves, and to mprotect.
			if advice < 0 || matches!(advice, libc::MADV_WIPEONFORK | MADV_GUARD_INSTALL) {
				return Err(-(libc::EINVAL as i64));
			}
			if !a[0].is_multiple_of(guest_mem::PAGE) {
				return Err(-(libc::EINVAL as i64));
			}
			if a[1] == 0 {
				return Ok(Outcome::Return(0));
			}
			let Some(end) = guest_mem::try_up(a[1]).and_then(|len| a[0].checked_add(len)) else {
				return Err(-(libc::EINVAL as i64));
			};
			let complete = d.mem.covers(a[0], end);
			// Linux skips holes and applies the advice on both sides before reporting ENOMEM.
			for range in d.mem.ranges(a[0], end) {
				let (_, map) = d.mem.find(range.start).unwrap();
				match advice {
					// glibc malloc asks for transparent huge pages. The simulated
					// cache and 4 KiB page layout never depend on host THP policy.
					libc::MADV_HUGEPAGE => continue,
					// io_uring's rings ask for this. A forked child loses those pages, as Linux's would.
					libc::MADV_DONTFORK | libc::MADV_DOFORK => {
						require!(
							d,
							map.prot & libc::PROT_EXEC == 0,
							"unsupported madvise fork advice on guest code"
						);
					}
					libc::MADV_DONTNEED => require!(d, map.file.is_none(), "unsupported madvise on a file mapping"),
					_ => d.unsupported(format_args!("unsupported madvise advice {advice}")),
				}
				let r = raw(nr, [range.start, range.end - range.start, a[2], 0, 0, 0]);
				if r != 0 {
					return Err(r);
				}
				if matches!(advice, libc::MADV_DONTFORK | libc::MADV_DOFORK) {
					let (add, remove) = if advice == libc::MADV_DONTFORK {
						(guest_mem::VmaFlags::DONTFORK, guest_mem::VmaFlags::default())
					} else {
						(guest_mem::VmaFlags::default(), guest_mem::VmaFlags::DONTFORK)
					};
					d.mem.update_flags(range.start, range.end, add, remove);
				}
				if advice == libc::MADV_DONTNEED {
					// Discarded code reads back as zeros, so its translations are stale.
					d.mem.discard(range.start, range.end);
				}
			}
			if complete { 0 } else { -(libc::ENOMEM as i64) }
		}
		libc::SYS_futex => return Ok(futex(d, a, next)),
		libc::SYS_rt_sigprocmask => {
			if a[3] != 8 {
				return Err(-(libc::EINVAL as i64));
			}
			let old = s.sigmask;
			if a[2] != 0 {
				d.mem.access(a[2], 8, libc::PROT_WRITE)?;
			}
			if a[1] != 0 {
				d.mem.access(a[1], 8, libc::PROT_READ)?;
				// SAFETY: the guest passes its kernel sigset_t as an eight-byte word.
				let mask = unsafe { (a[1] as *const u64).read_unaligned() };
				s.sigmask = match a[0] as i32 {
					libc::SIG_BLOCK => old | mask,
					libc::SIG_UNBLOCK => old & !mask,
					libc::SIG_SETMASK => mask,
					_ => return Err(-(libc::EINVAL as i64)),
				} & !(signal::bit(libc::SIGSTOP) | signal::bit(libc::SIGKILL));
			}
			if a[2] != 0 {
				d.output(a[2], 8);
				// SAFETY: the guest's output sigset_t is an eight-byte word.
				unsafe { (a[2] as *mut u64).write_unaligned(old) };
			}
			0
		}
		_ => d.refuse_at(
			next.saturating_sub(state::SYSCALL_SIZE),
			&format!("unsupported syscall {}", super::super::syscall::describe(nr)),
			super::super::NATIVE,
		),
	}))
}

fn validate_write_args(d: &Dbt, nr: u64, a: [u64; 6]) -> Result<(), i64> {
		if nr as i64 == libc::SYS_writev {
			let bytes = a[2].checked_mul(size_of::<libc::iovec>() as u64).ok_or(-(libc::EINVAL as i64))?;
			d.mem.access(a[1], bytes, libc::PROT_READ)?;
			for i in 0..a[2] {
				// SAFETY: the complete iovec array was checked readable above.
				let v = unsafe { (a[1] as *const libc::iovec).add(i as usize).read_unaligned() };
				d.mem.access(v.iov_base as u64, v.iov_len as u64, libc::PROT_READ)?;
			}
		} else {
			d.mem.access(a[1], a[2], libc::PROT_READ)?;
		}
		Ok(())
}

/// Makes a host pipe or socketpair, whose two descriptors the guest takes at `out`.
fn host_pair(d: &mut Dbt, out: u64, pipe: Pipe, cloexec: bool) -> Result<i64, i64> {
	d.prepare_output(out, 8)?;
	let pair = d.vacant_pair()?;
	let mut hosts = [0i32; 2];
	let to = hosts.as_mut_ptr() as u64;
	let ret = match pipe {
		Pipe::Bytes => raw(libc::SYS_pipe2 as u64, [to, libc::O_CLOEXEC as u64, 0, 0, 0, 0]),
		Pipe::Packets => {
			let kind = (libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC) as u64;
			raw(libc::SYS_socketpair as u64, [libc::AF_UNIX as u64, kind, 0, to, 0, 0])
		}
	};
	admitted(d, ret);
	if ret < 0 {
		return Err(ret);
	}
	for (fd, host) in pair.into_iter().zip(hosts) {
		// SAFETY: the host call returned these fresh descriptors.
		let host = unsafe { OwnedFd::from_raw_fd(host) };
		d.install(fd, host, fds::Object::Pipe(pipe), cloexec);
	}
	d.write_guest(out, pair)?;
	Ok(0)
}

/// Whether an `fcntl` concerns only the guest's own descriptor table.
fn shared_fcntl(nr: i64, op: u64) -> bool {
	nr == libc::SYS_fcntl
		&& matches!(
			op as i32,
			libc::F_GETFD | libc::F_SETFD | libc::F_DUPFD | libc::F_DUPFD_CLOEXEC
		)
}

/// Whether `path`, following a link there if `follow`, is the file `image` is.
fn same_file(path: &std::path::Path, image: &std::path::Path, follow: bool) -> bool {
	use std::os::unix::fs::MetadataExt as _;
	let found = if follow { path.metadata() } else { path.symlink_metadata() };
	let (Ok(found), Ok(image)) = (found, image.metadata()) else {
		return false;
	};
	(found.dev(), found.ino()) == (image.dev(), image.ino())
}

/// Where a link under `/proc` that names the host's ids or descriptors leads the guest.
fn own_link(d: &Dbt, tid: u64, at: &Located) -> Option<std::ffi::OsString> {
	if at.itself {
		let vpid = d.vpid();
		return Some(if at.is("/proc/self") {
			vpid.to_string().into()
		} else {
			format!("{vpid}/task/{tid}").into()
		});
	}
	let fd = at.descriptor()?;
	match d.fds.object(fd) {
		// Every stream stats as one empty pipe, whose inode reads 0.
		Some(fds::Object::Stream(_)) => Some("pipe:[0]".into()),
		Some(fds::Object::File { .. } | fds::Object::Virtual { .. }) => Some(d.shown(d.fd_path(fd)).into_os_string()),
		_ => d.unsupported(format_args!(
			"unsupported readlink of {}, which names a host inode",
			at.path.display()
		)),
	}
}

/// The guest's sleep or yield already completed. Any signal after the handoff
/// must resume after the syscall, even with SA_RESTART.
fn yielded(s: &mut State, next: u64) -> Outcome {
	set_result(s, 0, next);
	Outcome::Block(Blocked::Yield { key: next })
}

fn uninterrupted(nr: u64, args: [u64; 6]) -> i64 {
	loop {
		let ret = raw(nr, args);
		if ret != -(libc::EINTR as i64) {
			return ret;
		}
	}
}

/// A write, which only setup makes, to a file it opened to write, whole or failing the run: how
/// much a write took is no input the series names.
fn written(d: &mut Dbt, nr: u64, a: [u64; 6]) -> Result<i64, i64> {
	let fd = a[0] as i32;
	let path = d.fd_path(fd);
	setup_only!(d, "its measured call wrote {}", path.display());
	require!(
		d,
		d.fds.writes(fd),
		"unsupported write to guest descriptor {fd}"
	);
	let Written { done, len, stopped } = write_whole(d, nr, a)?;
	require!(
		d,
		done == len,
		"setup's write to {} stopped after {done} of {len} bytes ({stopped})",
		path.display()
	);
	Ok(done)
}

/// How much of a write's `len` bytes the host took, and what its last call returned.
struct Written {
	done: i64,
	len: i64,
	stopped: i64,
}

/// Writes all of the guest's bytes, however the host's signals and timing split them, until the
/// host refuses the rest.
fn write_whole(d: &Dbt, nr: u64, a: [u64; 6]) -> Result<Written, i64> {
	let (a, _) = hosted(d, a);
	let mut vectors = Vec::new();
	if nr as i64 == libc::SYS_writev {
		if a[2] > libc::UIO_MAXIOV as u64 {
			return Err(-(libc::EINVAL as i64));
		}
		let Some(bytes) = a[2].checked_mul(size_of::<libc::iovec>() as u64) else {
			return Err(-(libc::EINVAL as i64));
		};
		d.mem.access(a[1], bytes, libc::PROT_READ)?;
		for i in 0..a[2] as usize {
			// SAFETY: checked the entire guest iovec array. Advance only our private copy.
			vectors.push(unsafe { (a[1] as *const libc::iovec).add(i).read_unaligned() });
		}
	} else {
		vectors.push(libc::iovec {
			iov_base: a[1] as *mut _,
			iov_len: a[2] as usize,
		});
	}
	let mut len = 0i64;
	for v in &vectors {
		let Ok(size) = i64::try_from(v.iov_len) else {
			return Err(-(libc::EINVAL as i64));
		};
		let Some(total) = len.checked_add(size) else {
			return Err(-(libc::EINVAL as i64));
		};
		len = total;
		d.mem.access(v.iov_base as u64, v.iov_len as u64, libc::PROT_READ)?;
	}
	let mut bytes = Vec::new();
	bytes.try_reserve_exact(len as usize).map_err(|_| -(libc::ENOMEM as i64))?;
	for v in &vectors {
		let old = bytes.len();
		bytes.resize(old + v.iov_len, 0);
		d.copy_from_guest(v.iov_base as u64, &mut bytes[old..])?;
	}
	let mut done = 0;
	let mut stopped = 0;
	while done < len {
		let mut args = a;
		args[1] = bytes[done as usize..].as_ptr() as u64;
		args[2] = (len - done) as u64;
		let call = if nr as i64 == libc::SYS_writev { libc::SYS_write as u64 } else { nr };
		if nr as i64 == libc::SYS_pwrite64 {
			let Some(offset) = a[3].checked_add(done as u64) else {
				return Err(-(libc::EOVERFLOW as i64));
			};
			args[3] = offset;
		}
		let ret = uninterrupted(call, args);
		stopped = ret;
		if ret <= 0 {
			break;
		}
		done += ret;
	}
	Ok(Written { done, len, stopped })
}

/// The name an `AF_UNIX` address holds, and whether it is abstract.
fn unix_address(d: &Dbt, addr: u64, len: u64) -> Result<(bool, Vec<u8>), i64> {
	let mem = &d.mem;
	let family = std::mem::size_of::<libc::sa_family_t>() as u64;
	if !(family..=size_of::<libc::sockaddr_un>() as u64).contains(&len) {
		return Err(-(libc::EINVAL as i64));
	}
	mem.access(addr, len, libc::PROT_READ)?;
	// SAFETY: the guest's address of len bytes, checked above.
	let bytes = unsafe { std::slice::from_raw_parts(addr as *const u8, len as usize) };
	require!(
		d,
		u16::from_ne_bytes([bytes[0], bytes[1]]) == libc::AF_UNIX as u16,
		"unsupported socket address family"
	);
	let path = &bytes[family as usize..];
	Ok(match path.split_first() {
		// An unnamed address, as an autobind's, names no path either.
		None => (true, Vec::new()),
		Some((0, name)) => (true, name.to_vec()),
		_ => (false, path.split(|&b| b == 0).next().unwrap_or_default().to_vec()),
	})
}
