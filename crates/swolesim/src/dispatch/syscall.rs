use super::vfile::{GUEST_MEMORY_BYTES, stream_stat, stream_statfs, virtual_file, virtual_stat};
use super::*;

pub(super) fn errno() -> i64 {
	-(std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EINVAL) as i64)
}

pub(super) fn raw(nr: u64, a: [u64; 6]) -> i64 {
	// SAFETY: a syscall the guest made, with its own arguments, in its own address space.
	let r = unsafe { libc::syscall(nr as i64, a[0], a[1], a[2], a[3], a[4], a[5]) };
	if r == -1 { errno() } else { r }
}

const MAX_RW: u64 = 0x7fff_f000;

fn raw_read_guest(
	d: &mut Dbt,
	nr: u64,
	mut a: [u64; 6],
	ptr: u64,
	len: u64,
	arg: usize,
) -> Result<(i64, Vec<u8>), i64> {
	let len = len.min(MAX_RW);
	d.prepare_output(ptr, len)?;
	a[arg] = ptr;
	a[arg + 1] = len;
	let ret = raw(nr, a);
	if ret > 0 {
		let n = u64::try_from(ret)
			.ok()
			.filter(|&n| n <= len)
			.ok_or(-(libc::EFAULT as i64))?;
		return Ok((ret, d.mem.read_guest(ptr, n)?.to_vec()));
	}
	Ok((ret, Vec::new()))
}

/// `a` with its path argument `at` pointing to `real`, the staged executable a guest's path to its
/// own image reaches, when it names it.
fn reaching(mut a: [u64; 6], at: usize, real: Option<&CString>) -> [u64; 6] {
	if let Some(real) = real {
		a[at] = real.as_ptr() as u64;
	}
	a
}

pub fn path_bytes(mem: &Mem, p: u64) -> Result<&[u8], i64> {
	Ok(mem.string(p, libc::PATH_MAX as u64, libc::ENAMETOOLONG)?.to_bytes())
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
	d.observe.syscall(next);
	Ok(Outcome::Return(match nr as i64 {
		// A child reports a failed exec to the process that forked it over one of these, so it is the
		// host's, as a pipe is.
		libc::SYS_socketpair if a[1] as i32 & !libc::SOCK_CLOEXEC == libc::SOCK_SEQPACKET => {
			require!(d, a[0] as i32 == libc::AF_UNIX && a[2] == 0, "unsupported socketpair");
			host_pair(d, nr, a, a[3], Pipe::Packets)
		}
		libc::SYS_epoll_create1 | libc::SYS_eventfd2 | libc::SYS_socketpair | libc::SYS_inotify_init1 => {
			reactor::create(d, nr as i64, a)
		}
		#[cfg(target_arch = "x86_64")]
		libc::SYS_inotify_init => reactor::create(d, libc::SYS_inotify_init1, [0; 6]),
		libc::SYS_inotify_add_watch => {
			let mask = a[2] as u32;
			let name = path_bytes(&d.mem, a[1])?;
			let real = d.launched(name);
			let name = real.as_ref().map_or(name, |real| real.to_bytes());
			let path = d.observe.path(d, libc::AT_FDCWD, name);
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
			} else if name.is_empty() {
				Err(-(libc::ENOENT as i64))
			} else {
				let meta = if mask & libc::IN_DONT_FOLLOW != 0 {
					std::fs::symlink_metadata(&path)
				} else {
					std::fs::metadata(&path)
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
			if d.reactor.owns(a[0] as i32) =>
		{
			return Ok(reactor::syscall(d, s, nr as i64, a, next));
		}
		libc::SYS_ioctl if a[1] == libc::FIONBIO && d.reactor.owns(a[0] as i32) => {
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
						.filter_map(|range| {
							d.mem
								.find(range.start)
								.and_then(|(_, map)| map.file.as_ref())
								.map(|(path, _)| path.clone())
						})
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
		// A process the guest forked knows its parent's host id; any other is a child's own.
		libc::SYS_kill if a[0] == d.launch.parent => {
			let parent = d
				.launch
				.parent_host
				.unwrap_or_else(|| d.unsupported(format_args!("unsupported signal to the guest's launcher")));
			raw(nr, [parent as u64, a[1], 0, 0, 0, 0])
		}
		libc::SYS_kill if (a[0] as i32) > 0 => raw(nr, a),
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
			let real = d.launched(name);
			let a = reaching(a, usize::from(nr as i64 == libc::SYS_readlinkat), real.as_ref());
			let name = real.as_ref().map_or(name, |real| real.to_bytes());
			if name == b"/proc/self/exe" {
				setup_only!(d, "its measured call called {call} on /proc/self/exe");
				let n = d.exe.len().min(len as usize);
				let exe = d.exe.as_bytes()[..n].to_vec();
				d.observe
					.metadata(std::path::Path::new("/proc/self/exe"), blake3::hash(&exe));
				d.copy_to_guest(buf, &exe)?;
				n as i64
			} else {
				let path = d.observe.path(d, dir, name);
				setup_only!(d, "its measured call called {call} on {}", path.display());
				let writable = d.mem.writable_prefix(buf, len);
				if writable == 0 {
					return Err(-(libc::EFAULT as i64));
				}
				let mut args = a;
				if nr as i64 != libc::SYS_readlinkat {
					args[2] = writable;
				} else {
					args[3] = writable;
				}
				let (ret, output) = raw_read_guest(
					d,
					nr,
					args,
					buf,
					writable,
					if nr as i64 != libc::SYS_readlinkat { 1 } else { 2 },
				)?;
				let target = if ret > 0 { &output[..ret as usize] } else { b"" };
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
					&path,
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
			let name = path_bytes(&d.mem, ptr)?;
			// The guest has no controlling terminal, whatever the runner's.
			if name == b"/dev/tty" {
				return Err(-(libc::ENXIO as i64));
			}
			let tmpfile = flags & libc::O_TMPFILE == libc::O_TMPFILE;
			let writes = flags & (libc::O_ACCMODE | libc::O_CREAT | libc::O_TRUNC) != 0 || tmpfile;
			if writes {
				let path = d.observe.path(d, dir, name);
				setup_only!(d, "its measured call called {call} on {}", path.display());
				// Writes to the null device go nowhere; any other kernel file's change the host.
				require!(
					d,
					path == std::path::Path::new("/dev/null") || !observe::pseudo(&path),
					"unsupported writable guest open of {}",
					path.display()
				);
				let ret = raw(nr, a);
				// An open setup can read names the file it found, and any other
				// only its path, since what setup writes is no input. Setup reads back its own unnamed file.
				let reads = flags & libc::O_ACCMODE != libc::O_WRONLY;
				if reads && !tmpfile {
					let resolved = if ret >= 0 {
						observe::launch_fd_path(d, ret as i32)
					} else {
						observe::fd_path(ret as i32)
					};
					d.observe.open(call, ret, flags, &path, &resolved);
				} else {
					d.observe.file(call, ret, flags, &path, Detail::None);
				}
				if ret >= 0 {
					if reads {
						d.file_fds.insert(ret as i32);
					}
					if flags & libc::O_ACCMODE != libc::O_RDONLY {
						d.written_fds.insert(ret as i32);
					}
				}
				return Ok(Outcome::Return(ret));
			}
			let real = d.launched(name);
			let a = reaching(a, usize::from(nr as i64 == libc::SYS_openat), real.as_ref());
			let name = real.as_ref().map_or(name, |real| real.to_bytes());
			if name == b"/proc/self/maps" {
				setup_only!(d, "its measured call read /proc/self/maps");
				let maps = d.mem.proc_maps();
				virtual_file(&mut d.virtual_fds, "/proc/self/maps", maps.as_bytes(), false)
			} else if own_maps(name, d.vpid()) {
				d.unsupported(format_args!("unsupported read of /proc/{}/maps", d.vpid()))
			} else if own_cmdline(name, d.vpid()) {
				// The image's own argv, which its stack already holds, so a measured call may read it.
				virtual_file(&mut d.virtual_fds, "/proc/self/cmdline", &d.cmdline, true)
			} else if let Some((path, contents)) = pinned_file(name) {
				virtual_file(&mut d.virtual_fds, path, contents, true)
			} else {
				let path = d.observe.path(d, dir, name);
				setup_only!(d, "its measured call called {call} on {}", path.display());
				let ret = raw(nr, a);
				let resolved = if ret >= 0 {
					observe::launch_fd_path(d, ret as i32)
				} else {
					observe::fd_path(ret as i32)
				};
				d.observe.open(call, ret, flags, &path, &resolved);
				if ret >= 0 {
					d.file_fds.insert(ret as i32);
				}
				ret
			}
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
				_ => (libc::AT_FDCWD, a[0], 0, a[1], "lstat"),
			};
			require!(d, !d.reactor.owns(dir), "unsupported stat on guest reactor descriptor");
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
			if name.is_empty()
				&& flags & libc::AT_EMPTY_PATH != 0
				&& let Some(file) = d.virtual_fds.get(&dir)
			{
				if !file.pinned {
					setup_only!(d, "its measured call statted {}", file.path);
				};
				return Ok(Outcome::Return(virtual_stat(file, output, call == "statx")));
			}
			let real = d.launched(name);
			let at = usize::from(matches!(nr as i64, libc::SYS_newfstatat | libc::SYS_statx));
			let a = reaching(a, at, real.as_ref());
			let name = real.as_ref().map_or(name, |real| real.to_bytes());
			let path = d.observe.path(d, dir, name);
			let launch_stream = name.is_empty() && flags & libc::AT_EMPTY_PATH != 0 && d.owns_launch_stream(dir);
			setup_only!(d, "its measured call called {call} on {}", path.display());
			let ret = if launch_stream {
				stream_stat(output, call == "statx")
			} else {
				raw(nr, a)
			};
			let detail = if call == "statx" {
				Detail::Mask(a[3] as i32)
			} else {
				Detail::None
			};
			d.observe.file(call, ret, flags, &path, detail);
			if ret == 0 {
				d.observe.stat_value(next, &path, call == "statx", output);
			}
			ret
		}
		libc::SYS_statfs | libc::SYS_fstatfs => {
			let (path, call, real) = if nr as i64 == libc::SYS_statfs {
				let name = path_bytes(&d.mem, a[0])?;
				let real = d.launched(name);
				let name = real.as_ref().map_or(name, |real| real.to_bytes());
				(d.observe.path(d, libc::AT_FDCWD, name), "statfs", real)
			} else {
				let fd = a[0] as i32;
				require!(
					d,
					!d.reactor.owns(fd) && !d.virtual_fds.contains_key(&fd),
					"unsupported fstatfs on guest descriptor {fd}"
				);
				(d.observe.path(d, fd, b""), "fstatfs", None)
			};
			setup_only!(d, "its measured call called {call} on {}", path.display());
			d.prepare_output(a[1], std::mem::size_of::<libc::statfs>() as u64)?;
			let ret = if call == "fstatfs" && d.owns_launch_stream(a[0] as i32) {
				stream_statfs(a[1])
			} else {
				raw(nr, reaching(a, 0, real.as_ref()))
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
			let real = d.launched(name);
			let a = reaching(
				a,
				usize::from(matches!(nr as i64, libc::SYS_faccessat | libc::SYS_faccessat2)),
				real.as_ref(),
			);
			let name = real.as_ref().map_or(name, |real| real.to_bytes());
			let path = d.observe.path(d, dir, name);
			setup_only!(d, "its measured call called {call} on {}", path.display());
			let ret = raw(nr, a);
			d.observe.file(call, ret, flags, &path, Detail::Mode(mode));
			ret
		}
		libc::SYS_getdents64 => {
			let fd = a[0] as i32;
			let path = observe::launch_fd_path(d, fd);
			setup_only!(d, "its measured call called getdents64 on {}", path.display());
			require!(
				d,
				d.file_fds.contains(&fd),
				"getdents64 on an unobserved guest descriptor {fd}"
			);
			let writable = d.mem.writable_prefix(a[1], a[2]);
			if writable == 0 && a[2] != 0 {
				return Err(-(libc::EFAULT as i64));
			}
			let mut args = a;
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
			let (path, call) = if nr as i64 == libc::SYS_chdir {
				let name = path_bytes(&d.mem, a[0])?;
				(d.observe.path(d, libc::AT_FDCWD, name), "chdir")
			} else {
				let fd = a[0] as i32;
				require!(
					d,
					!d.reactor.owns(fd) && !d.virtual_fds.contains_key(&fd),
					"unsupported fchdir on guest descriptor {fd}"
				);
				(d.observe.path(d, fd, b""), "fchdir")
			};
			setup_only!(d, "its measured call called {call} on {}", path.display());
			let ret = raw(nr, a);
			// An open of the shown directory reaches the real staging directory. Check
			// where the kernel landed, including through symlinks and /proc/self/fd.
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
			let ret = raw(nr, a);
			d.forget(a[0] as i32);
			ret
		}
		// GLib closes, or marks close-on-exec, every descriptor but the ones it passes before a
		// spawn's exec. SwoleSim holds none of its own past setup, so the guest's are all it hits.
		libc::SYS_close_range => {
			let (first, last, flags) = (a[0] as u32, a[1] as u32, a[2] as u32);
			require!(
				d,
				flags & !libc::CLOSE_RANGE_CLOEXEC == 0,
				"unsupported close_range flags {flags:#x}"
			);
			let ret = raw(nr, a);
			let within = |fd: i32| u32::try_from(fd).is_ok_and(|fd| (first..=last).contains(&fd));
			if ret == 0 && flags == 0 {
				let closed: BTreeSet<i32> = d
					.reactor
					.fds()
					.chain(d.file_fds.iter().copied())
					.chain(d.written_fds.iter().copied())
					.chain(d.socket_fds.iter().copied())
					.chain(d.virtual_fds.keys().copied())
					.chain(d.launch.pipes.keys().copied())
					.chain(d.launch.outputs.iter().copied())
					.filter(|&fd| within(fd))
					.collect();
				for fd in closed {
					d.forget(fd);
				}
			} else if ret == 0 {
				d.reactor.close_on_exec(within);
			}
			ret
		}
		with_legacy!(libc::SYS_pipe2, libc::SYS_pipe) => {
			// Pipes between guest processes carry only what they wrote, which is pinned already.
			// A blocking read waits for the writer, so a read to its end gets the same bytes
			// whatever the host's timing, though how each read splits them can differ.
			let flags = if nr as i64 == libc::SYS_pipe2 { a[1] as i32 } else { 0 };
			require!(d, flags & !libc::O_CLOEXEC == 0, "unsupported pipe flags {flags:#x}");
			host_pair(d, nr, a, a[0], Pipe::Bytes)
		}
		with_legacy!(libc::SYS_dup | libc::SYS_dup3, libc::SYS_dup2) => {
			let (old, new) = (a[0] as i32, a[1] as i32);
			require!(
				d,
				!d.virtual_fds.contains_key(&old),
				"unsupported dup of a virtual guest file"
			);
			let flags = if nr as i64 == libc::SYS_dup3 { a[2] as i32 } else { 0 };
			require!(d, flags & !libc::O_CLOEXEC == 0, "unsupported dup3 flags {flags:#x}");
			// The kernel placeholder must never survive exec, even if the guest
			// sets FD_CLOEXEC later. Leave same-fd semantics to the original syscall.
			let ret = if nr as i64 == libc::SYS_dup && d.reactor.owns(old) {
				raw(libc::SYS_fcntl as u64, [a[0], libc::F_DUPFD_CLOEXEC as u64, 0, 0, 0, 0])
			} else if old != new && d.reactor.owns(old) {
				raw(libc::SYS_dup3 as u64, [a[0], a[1], libc::O_CLOEXEC as u64, 0, 0, 0])
			} else {
				raw(nr, a)
			};
			let new = ret as i32;
			if ret >= 0 && old != new {
				d.duplicated(old, new, flags);
			}
			ret
		}
		libc::SYS_fadvise64 => {
			// A hint, which changes no byte a read returns.
			let fd = a[0] as i32;
			require!(
				d,
				d.file_fds.contains(&fd) || d.launch.pipes.contains_key(&fd),
				"fadvise64 on an unobserved guest descriptor {fd}"
			);
			raw(nr, a)
		}
		// The guest copies through its own reads and writes instead, which carry the same bytes.
		libc::SYS_splice | libc::SYS_tee | libc::SYS_vmsplice => -(libc::ENOSYS as i64),
		libc::SYS_lseek | libc::SYS_pread64 if d.launch.pipes.contains_key(&(a[0] as i32)) => -(libc::ESPIPE as i64),
		libc::SYS_read | libc::SYS_recvfrom if d.launch.pipes.contains_key(&(a[0] as i32)) => {
			setup_only!(d, "its measured call read from a pipe");
			require!(
				d,
				nr as i64 == libc::SYS_read || d.launch.pipes[&(a[0] as i32)] == Pipe::Packets && a[3..] == [0; 3],
				"unsupported recvfrom of guest descriptor {}",
				a[0]
			);
			d.prepare_output(a[1], a[2])?;
			return Ok(Outcome::Block(Blocked::Syscall {
				nr: nr as i64,
				args: a,
				next,
				deadline: None,
			}));
		}
		libc::SYS_write | libc::SYS_writev if d.launch.pipes.contains_key(&(a[0] as i32)) => {
			// A full pipe waits for its reader, which may be another guest thread of this process.
			validate_write_args(d, nr, a)?;
			return Ok(Outcome::Block(Blocked::Syscall {
				nr: nr as i64,
				args: a,
				next,
				deadline: None,
			}));
		}
		libc::SYS_read | libc::SYS_pread64 | libc::SYS_lseek => {
			let fd = a[0] as i32;
			if let Some(file) = d.virtual_fds.get(&fd) {
				if !file.pinned {
					setup_only!(d, "its measured call read {}", file.path);
				};
			} else {
				let path = observe::launch_fd_path(d, fd);
				setup_only!(d, "its measured call read {}", path.display());
				require!(
					d,
					d.file_fds.contains(&fd),
					"read from an unobserved guest descriptor {fd}"
				);
				require!(
					d,
					!observe::pseudo(&path),
					"unpinned guest read from {}",
					path.display()
				);
			}
			if nr as i64 != libc::SYS_lseek {
				let writable = d.mem.writable_prefix(a[1], a[2]);
				if writable == 0 && a[2] != 0 {
					return Err(-(libc::EFAULT as i64));
				}
				let mut args = a;
				args[2] = writable;
				raw_read_guest(d, nr, args, a[1], writable, 1)?.0
			} else {
				raw(nr, a)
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
				tls: if cfg!(target_arch = "aarch64") { a[3] } else { a[4] },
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
		libc::SYS_fork | libc::SYS_vfork => process::fork(d, s, 0, None),
		libc::SYS_execve => process::execve(d, s, a),
		libc::SYS_execveat => d.unsupported(format_args!("unsupported execveat")),
		libc::SYS_wait4 | libc::SYS_waitid => {
			let (rusage, idtype) = if nr as i64 == libc::SYS_wait4 {
				(a[3], None)
			} else {
				(a[4], Some(a[0] as u32))
			};
			require!(d, rusage == 0, "unsupported host resource usage of a child");
			// The status, or the siginfo, which the host writes while the lock is let go.
			let (out, len) = if idtype.is_none() { (a[1], 4) } else { (a[2], 128) };
			if out != 0 {
				d.prepare_output(out, len)?;
			}
			require!(
				d,
				idtype.is_none_or(|idtype| matches!(idtype, libc::P_ALL | libc::P_PID)),
				"unsupported waitid id type"
			);
			return Ok(Outcome::Block(Blocked::Syscall {
				nr: nr as i64,
				args: a,
				next,
				deadline: None,
			}));
		}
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
		libc::SYS_write | libc::SYS_writev if matches!(a[0], 1 | 2) || d.launch.outputs.contains(&(a[0] as i32)) => {
			match write_whole(d, nr, a)? {
				Written { done: 0, stopped, .. } => stopped,
				Written { done, .. } => done,
			}
		}
		libc::SYS_write | libc::SYS_writev | libc::SYS_pwrite64 => written(d, nr, a)?,
		libc::SYS_ftruncate => {
			let fd = a[0] as i32;
			let path = observe::launch_fd_path(d, fd);
			setup_only!(d, "its measured call truncated {}", path.display());
			require!(
				d,
				d.written_fds.contains(&fd),
				"unsupported ftruncate of guest descriptor {fd}"
			);
			let ret = uninterrupted(nr, a);
			require!(d, ret == 0, "setup's ftruncate of {} failed", path.display());
			0
		}
		// GStreamer's plugin loader flushes its pipe with fsync, which Linux refuses, and syncs the
		// registry it wrote. Neither changes a byte the guest reads back.
		libc::SYS_fsync | libc::SYS_fdatasync => {
			let fd = a[0] as i32;
			setup_only!(d, "its measured call synced descriptor {fd}");
			if d.launch.pipes.contains_key(&fd) {
				-(libc::EINVAL as i64)
			} else {
				require!(
					d,
					d.written_fds.contains(&fd),
					"unsupported sync of guest descriptor {fd}"
				);
				let ret = uninterrupted(nr, a);
				require!(
					d,
					ret == 0,
					"setup's sync of {} failed",
					observe::launch_fd_path(d, fd).display()
				);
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
			let path = d.observe.path(d, dir, path_bytes(&d.mem, ptr)?);
			setup_only!(d, "its measured call called {call} on {}", path.display());
			let ret = raw(nr, a);
			d.observe.file(call, ret, flags, &path, Detail::None);
			ret
		}
		with_legacy!(libc::SYS_renameat | libc::SYS_renameat2, libc::SYS_rename) => {
			let (from, to, flags) = match nr as i64 {
				#[cfg(target_arch = "x86_64")]
				libc::SYS_rename => ((libc::AT_FDCWD, a[0]), (libc::AT_FDCWD, a[1]), 0),
				libc::SYS_renameat => ((a[0] as i32, a[1]), (a[2] as i32, a[3]), 0),
				_ => ((a[0] as i32, a[1]), (a[2] as i32, a[3]), a[4] as i32),
			};
			let from = d.observe.path(d, from.0, path_bytes(&d.mem, from.1)?);
			let to = d.observe.path(d, to.0, path_bytes(&d.mem, to.1)?);
			setup_only!(d, "its measured call renamed {}", from.display());
			let ret = raw(nr, a);
			// Both names are inputs: what each held decides the result.
			d.observe.file("rename", ret, flags, &from, Detail::None);
			d.observe.file("rename-to", ret, flags, &to, Detail::None);
			ret
		}
		libc::SYS_socket => {
			require!(d, a[0] == libc::AF_UNIX as u64, "unsupported socket domain {}", a[0]);
			let ret = raw(nr, a);
			if ret < 0 {
				if matches!(-ret, x if x == libc::EMFILE as i64 || x == libc::ENFILE as i64 || x == libc::ENOMEM as i64 || x == libc::ENOBUFS as i64)
				{
					d.unsupported(format_args!("host cannot allocate a guest socket: errno {}", -ret));
				}
				return Ok(Outcome::Return(ret));
			}
			// Making a socket takes nothing in, so a measured call may.
			d.observe.started("socket");
			d.socket_fds.insert(ret as i32);
			ret
		}
		libc::SYS_bind | libc::SYS_connect => {
			let call = if nr as i64 == libc::SYS_bind { "bind" } else { "connect" };
			let fd = a[0] as i32;
			require!(
				d,
				d.socket_fds.contains(&fd),
				"unsupported {call} on guest descriptor {fd}"
			);
			let path = match unix_address(d, a[1], a[2])? {
				// An abstract name is in no directory.
				(true, name) => std::path::PathBuf::from(
					<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec([b"@", name.as_slice()].concat()),
				),
				(false, name) => d.observe.path(d, libc::AT_FDCWD, &name),
			};
			setup_only!(d, "its measured call called {call} on {}", path.display());
			let ret = raw(nr, a);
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
		libc::SYS_fcntl
			if a[1] == libc::F_GETPIPE_SZ as u64 && d.launch.pipes.get(&(a[0] as i32)) == Some(&Pipe::Bytes) =>
		{
			setup_only!(d, "its measured call queried pipe {}", a[0]);
			// Linux's default capacity, which a new pipe has unless its user holds too many.
			1 << 16
		}
		libc::SYS_fcntl
			if a[1] == libc::F_SETPIPE_SZ as u64 && d.launch.pipes.get(&(a[0] as i32)) == Some(&Pipe::Bytes) =>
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
				libc::F_GETFL if d.owns_launch_stream(fd) => raw(nr, a) & i64::from(libc::O_ACCMODE),
				// Close-on-exec decides only what an exec passes on, which the host applies as
				// Linux would.
				libc::F_GETFD | libc::F_SETFD | libc::F_GETFL => raw(nr, a),
				// A non-blocking pipe or socket would return what the host's timing left in it; a
				// file's reads return the same bytes either way.
				libc::F_SETFL => {
					require!(
						d,
						d.file_fds.contains(&fd) || d.written_fds.contains(&fd),
						"unsupported F_SETFL on guest descriptor {fd}, which is not a file"
					);
					raw(nr, a)
				}
				libc::F_DUPFD | libc::F_DUPFD_CLOEXEC => {
					require!(
						d,
						!d.virtual_fds.contains_key(&fd),
						"unsupported dup of a virtual guest file"
					);
					// The guest's limit, not the host's, bounds the lowest number it may ask for.
					if u64::from(a[2] as u32) >= d.launch.nofile_soft {
						return Err(-(libc::EINVAL as i64));
					}
					let ret = raw(nr, a);
					if ret >= 0 {
						d.duplicated(fd, ret as i32, 0);
					}
					ret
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
		let bytes = a[2]
			.checked_mul(size_of::<libc::iovec>() as u64)
			.ok_or(-(libc::EINVAL as i64))?;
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

/// Makes a host pipe or socketpair, whose two descriptors the kernel writes at `out`.
fn host_pair(d: &mut Dbt, nr: u64, a: [u64; 6], out: u64, pipe: Pipe) -> i64 {
	if let Err(e) = d.prepare_output(out, 8) {
		return e;
	}
	let ret = raw(nr, a);
	if ret == 0 {
		// SAFETY: the kernel wrote the two descriptors to the guest's array.
		for fd in unsafe { (out as *const [i32; 2]).read_unaligned() } {
			d.forget(fd);
			d.launch.pipes.insert(fd, pipe);
		}
	}
	ret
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
	let path = observe::launch_fd_path(d, fd);
	setup_only!(d, "its measured call wrote {}", path.display());
	require!(
		d,
		d.written_fds.contains(&fd),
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
	bytes
		.try_reserve_exact(len as usize)
		.map_err(|_| -(libc::ENOMEM as i64))?;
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
		let call = if nr as i64 == libc::SYS_writev {
			libc::SYS_write as u64
		} else {
			nr
		};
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
