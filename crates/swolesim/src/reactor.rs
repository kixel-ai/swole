//! Process-local readiness for mio. The kernel reserves descriptor numbers only. The
//! counter, socket buffers, ready list, inotify watches and deadlines all belong to the guest.

mod inet;
mod uring;

pub use uring::{futex_wake, futex_watched, syscall as uring};

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::os::fd::IntoRawFd;
use std::rc::{Rc, Weak};

use super::dispatch::{Blocked, Dbt, Outcome};
use super::signal;
use super::state::State;

const INPUT: u32 = libc::EPOLLIN as u32;
const OUTPUT: u32 = libc::EPOLLOUT as u32;
const HUP: u32 = libc::EPOLLHUP as u32;
const ERR: u32 = libc::EPOLLERR as u32;
const RDHUP: u32 = libc::EPOLLRDHUP as u32;
const EDGE: u32 = libc::EPOLLET as u32;
const ONCE: u32 = libc::EPOLLONESHOT as u32;
const INVALID: i64 = -(libc::EINVAL as i64);
const AGAIN: i64 = -(libc::EAGAIN as i64);
// A fixed capacity keeps backpressure independent of net.core.wmem_default.
const CAPACITY: usize = 1 << 16;

/// The guest owns each raw placeholder. Its close or dup2/dup3 releases the
/// number in the kernel before the dispatcher forgets the old description.
#[derive(Default)]
pub struct Reactor {
	files: BTreeMap<i32, Descriptor>,
	/// The descriptors a fork left this child process, whose files stayed with its parent.
	forked: BTreeMap<i32, Forked>,
	driving: Drive,
}

/// A reactor descriptor a forked child holds, closed to it: its file's state stays in its
/// parent, which the child could neither see nor change through it. The child may only close
/// or replace it, or set whether an exec closes it, as a spawn does before its exec.
struct Forked {
	cloexec: bool,
	kind: &'static str,
}

/// Whether io_uring requests are being retried, so a change they cause retries again
/// instead of recursing into requests already taken out of their ring.
#[derive(Default, Clone, Copy, PartialEq)]
enum Drive {
	#[default]
	Idle,
	Running,
	Again,
}

struct Descriptor {
	cloexec: bool,
	file: Rc<File>,
}

struct File {
	nonblock: Cell<bool>,
	kind: Kind,
}

#[derive(Default)]
struct Buffer {
	bytes: RefCell<VecDeque<u8>>,
	// Local read shutdown makes a read return immediately. Only the
	// sender's write shutdown (FIN) prevents further sends.
	read_closed: Cell<bool>,
	eof: Cell<bool>,
}

#[derive(Clone)]
struct Stream {
	rx: Rc<Buffer>,
	tx: Weak<Buffer>,
}

impl Stream {
	fn pair() -> [Self; 2] {
		let [left, right] = [(); 2].map(|_| Rc::new(Buffer::default()));
		[(&left, &right), (&right, &left)].map(|(rx, tx)| Self {
			rx: rx.clone(),
			tx: Rc::downgrade(tx),
		})
	}

	fn ready(&self) -> u32 {
		let Some(tx) = self.tx.upgrade() else {
			return INPUT | OUTPUT | HUP | RDHUP;
		};
		(INPUT * u32::from(!self.rx.bytes.borrow().is_empty()))
			| (OUTPUT * u32::from(tx.bytes.borrow().len() < CAPACITY || tx.eof.get()))
			| ((INPUT | RDHUP) * u32::from(self.rx.eof.get() || self.rx.read_closed.get()))
	}
}

/// Nothing outside the guest changes its files while it runs, so no watch ever fires: the only
/// events are the `IN_IGNORED` each removal queues, as the kernel's.
#[derive(Default)]
struct Inotify {
	/// Each watch's file, by device and inode, at its watch descriptor less one: none once removed.
	watches: RefCell<Vec<Option<(u64, u64)>>>,
	/// The watch descriptor of each removal the guest has yet to read.
	ignored: RefCell<VecDeque<i32>>,
}

enum Kind {
	Poll(RefCell<VecDeque<Watch>>),
	Event { count: Cell<u64>, semaphore: bool },
	Stream(Stream),
	Inet(inet::Socket),
	Uring(uring::Ring),
	Inotify(Inotify),
}

struct Watch {
	fd: i32,
	file: Weak<File>,
	event: libc::epoll_event,
	armed: bool,
}

impl Kind {
	fn name(&self) -> &'static str {
		match self {
			Kind::Poll(_) => "epoll",
			Kind::Event { .. } => "eventfd",
			Kind::Stream(_) => "socketpair",
			Kind::Inet(_) => "socket",
			Kind::Uring(_) => "io_uring",
			Kind::Inotify(_) => "inotify",
		}
	}
}

impl File {
	fn stream(&self) -> Option<Stream> {
		match &self.kind {
			Kind::Stream(stream) => Some(stream.clone()),
			Kind::Inet(socket) => socket.stream(),
			_ => None,
		}
	}

	fn ready(&self, d: &Dbt) -> u32 {
		match &self.kind {
			Kind::Event { count, .. } => {
				(INPUT * u32::from(count.get() != 0)) | (OUTPUT * u32::from(count.get() < u64::MAX - 1))
			}
			Kind::Stream(stream) => stream.ready(),
			Kind::Inet(socket) => socket.ready(),
			Kind::Inotify(inotify) => INPUT * u32::from(!inotify.ignored.borrow().is_empty()),
			Kind::Poll(_) => d.unsupported(format_args!("unsupported nested epoll")),
			Kind::Uring(_) => d.unsupported(format_args!("unsupported readiness of an io_uring descriptor")),
		}
	}
}

impl Reactor {
	pub(crate) fn is_empty(&self) -> bool { self.files.is_empty() && self.forked.is_empty() }
	pub fn owns(&self, fd: i32) -> bool {
		self.files.contains_key(&fd) || self.forked.contains_key(&fd)
	}

	/// The descriptor `fd`, which fails the run if a fork left it closed to this process.
	fn get(d: &Dbt, fd: i32) -> Option<&Descriptor> {
		if let Some(forked) = d.reactor.forked.get(&fd) {
			d.unsupported(format_args!(
				"unsupported use of {} descriptor {fd} in a forked child, which shares it with its parent",
				forked.kind
			));
		}
		d.reactor.files.get(&fd)
	}

	/// In a forked child: closes every reactor descriptor to it, leaving each only to close or
	/// to pass to an exec that closes it.
	pub fn forked(&mut self) {
		let files = std::mem::take(&mut self.files);
		self.forked.extend(files.into_iter().map(|(fd, desc)| {
			let forked = Forked {
				cloexec: desc.cloexec,
				kind: desc.file.kind.name(),
			};
			(fd, forked)
		}));
	}

	/// Every reactor descriptor this process holds.
	pub fn fds(&self) -> impl Iterator<Item = i32> + '_ {
		self.files.keys().chain(self.forked.keys()).copied()
	}

	/// Marks each reactor descriptor `which` selects close-on-exec, as `close_range` does.
	pub fn close_on_exec(&mut self, which: impl Fn(i32) -> bool) {
		let files = self.files.iter_mut().map(|(&fd, desc)| (fd, &mut desc.cloexec));
		let forked = self.forked.iter_mut().map(|(&fd, forked)| (fd, &mut forked.cloexec));
		for (_, cloexec) in files.chain(forked).filter(|&(fd, _)| which(fd)) {
			*cloexec = true;
		}
	}

	pub fn check_exec(&self, d: &Dbt) {
		let kept = self
			.files
			.iter()
			.map(|(&fd, desc)| (fd, desc.cloexec, desc.file.kind.name()));
		let forked = self
			.forked
			.iter()
			.map(|(&fd, forked)| (fd, forked.cloexec, forked.kind));
		if let Some((fd, _, kind)) = kept.chain(forked).find(|&(_, cloexec, _)| !cloexec) {
			d.unsupported(format_args!(
				"unsupported exec inheriting guest reactor {kind} descriptor {fd}"
			));
		}
	}

	fn insert(&mut self, number: i32, flags: i32, file: Rc<File>) -> i32 {
		let descriptor = Descriptor {
			cloexec: flags & libc::O_CLOEXEC != 0,
			file,
		};
		assert!(self.files.insert(number, descriptor).is_none());
		number
	}

	fn open(&mut self, kind: Kind, flags: i32) -> i32 {
		let file = Rc::new(File {
			kind,
			nonblock: Cell::new(flags & libc::O_NONBLOCK != 0),
		});
		self.insert(
			std::fs::File::open("/dev/null")
				.expect("reserve guest descriptor")
				.into_raw_fd(),
			flags,
			file,
		)
	}

	pub fn duplicate(d: &mut Dbt, old: i32, new: i32, flags: i32) {
		if let Some(desc) = Self::get(d, old) {
			d.reactor.insert(new, flags, desc.file.clone());
		}
	}

	fn control(&self, [ep, op, fd, ptr, ..]: [u64; 6], d: &Dbt) -> Result<i64, i64> {
		let fd = fd as i32;
		let Kind::Poll(watches) = &self.files[&(ep as i32)].file.kind else {
			return Ok(INVALID);
		};
		let Some(target) = Self::get(d, fd) else {
			d.unsupported(format_args!("epoll_ctl on host descriptor {fd}"))
		};
		require!(
			d,
			!matches!(target.file.kind, Kind::Poll(_)),
			"unsupported nested epoll"
		);
		let mut watches = watches.borrow_mut();
		let file = Rc::downgrade(&target.file);
		let index = watches.iter().position(|w| w.fd == fd && w.file.ptr_eq(&file));
		match (op as i32, index) {
			(libc::EPOLL_CTL_ADD, Some(_)) => return Ok(-(libc::EEXIST as i64)),
			(libc::EPOLL_CTL_DEL | libc::EPOLL_CTL_MOD, None) => return Ok(-(libc::ENOENT as i64)),
			(libc::EPOLL_CTL_DEL, Some(i)) => {
				watches.remove(i);
			}
			(libc::EPOLL_CTL_ADD | libc::EPOLL_CTL_MOD, _) => {
				check(d, ptr, size_of::<libc::epoll_event>())?;
				// SAFETY: a packed epoll_event in the guest mapping.
				let event = unsafe { (ptr as *const libc::epoll_event).read_unaligned() };
				let supported = INPUT | OUTPUT | HUP | ERR | RDHUP | EDGE | ONCE | libc::EPOLLPRI as u32;
				require!(d, event.events & !supported == 0, "unsupported epoll interests");
				let watch = Watch {
					fd,
					file,
					event,
					armed: true,
				};
				if let Some(i) = index {
					watches[i] = watch;
				} else {
					watches.push_back(watch);
				}
			}
			_ => return Ok(INVALID),
		}
		Ok(0)
	}
}

fn check(d: &Dbt, addr: u64, len: usize) -> Result<(), i64> {
	d.mem.access(addr, len as u64, libc::PROT_READ)
}

fn read_word(d: &Dbt, addr: u64) -> Result<u64, i64> {
	check(d, addr, 8)?;
	// SAFETY: one possibly unaligned word in guest memory.
	Ok(unsafe { (addr as *const u64).read_unaligned() })
}

pub fn create(d: &mut Dbt, nr: i64, a: [u64; 6]) -> i64 {
	let flags = a[1] as i32;
	match nr {
		libc::SYS_inotify_init1 => {
			let flags = a[0] as i32;
			if flags & !(libc::IN_CLOEXEC | libc::IN_NONBLOCK) != 0 {
				return INVALID;
			}
			d.reactor.open(Kind::Inotify(Inotify::default()), flags) as i64
		}
		libc::SYS_epoll_create1 => {
			if a[0] as i32 & !libc::EPOLL_CLOEXEC != 0 {
				return INVALID;
			}
			d.reactor.open(Kind::Poll(RefCell::default()), a[0] as i32) as i64
		}
		libc::SYS_eventfd2 => {
			if flags & !(libc::EFD_CLOEXEC | libc::EFD_NONBLOCK | libc::EFD_SEMAPHORE) != 0 {
				return INVALID;
			}
			d.reactor.open(
				Kind::Event {
					count: Cell::new(a[0] as u32 as u64),
					semaphore: flags & libc::EFD_SEMAPHORE != 0,
				},
				flags,
			) as i64
		}
		libc::SYS_socket => inet::socket(d, a),
		libc::SYS_socketpair => {
			require!(
				d,
				a[0] as i32 == libc::AF_UNIX
					&& flags & !(libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC) == libc::SOCK_STREAM
					&& a[2] == 0,
				"unsupported socketpair"
			);
			if let Err(e) = d.prepare_output(a[3], 8) {
				return e;
			}
			let pair = Stream::pair().map(|stream| d.reactor.open(Kind::Stream(stream), flags));
			// SAFETY: two guest ints in the checked output buffer.
			unsafe { (a[3] as *mut [i32; 2]).write_unaligned(pair) };
			0
		}
		_ => unreachable!(),
	}
}

fn inotify(d: &Dbt, fd: i32) -> Option<Rc<File>> {
	let file = &Reactor::get(d, fd)?.file;
	matches!(file.kind, Kind::Inotify(_)).then(|| file.clone())
}

/// `inotify_add_watch` on the guest's inotify descriptor `fd` of the file `found` names by its
/// device and inode, or the error finding it. A file watched again keeps its watch descriptor,
/// numbered from one in the order the guest first watched it.
pub fn add_watch(d: &Dbt, fd: i32, found: Result<(u64, u64), i64>) -> i64 {
	let Some(file) = inotify(d, fd) else {
		return INVALID;
	};
	let Kind::Inotify(inotify) = &file.kind else {
		unreachable!()
	};
	let file = match found {
		Ok(file) => Some(file),
		Err(err) => return err,
	};
	let mut watches = inotify.watches.borrow_mut();
	let index = watches.iter().position(|&watched| watched == file).unwrap_or_else(|| {
		watches.push(file);
		watches.len() - 1
	});
	index as i64 + 1
}

/// `inotify_rm_watch` of watch `wd`, which queues its `IN_IGNORED` event and keeps its number,
/// so a later watch never reuses it, as in the kernel.
pub fn rm_watch(d: &mut Dbt, fd: i32, wd: i32) -> i64 {
	let Some(file) = inotify(d, fd) else {
		return INVALID;
	};
	let Kind::Inotify(inotify) = &file.kind else {
		unreachable!()
	};
	let removed = usize::try_from(wd)
		.ok()
		.and_then(|wd| wd.checked_sub(1))
		.and_then(|i| inotify.watches.borrow_mut().get_mut(i)?.take());
	if removed.is_none() {
		return INVALID;
	}
	inotify.ignored.borrow_mut().push_back(wd);
	changed(d, INPUT, |target| std::ptr::eq(target, &*file));
	0
}

fn fcntl(d: &mut Dbt, fd: i32, op: i32, arg: i32) -> i64 {
	let desc = &d.reactor.files[&fd];
	match op {
		libc::F_GETFD => i64::from(desc.cloexec),
		libc::F_SETFD => {
			d.reactor.files.get_mut(&fd).unwrap().cloexec = arg & libc::FD_CLOEXEC != 0;
			0
		}
		libc::F_GETFL => {
			let access = match &desc.file.kind {
				Kind::Inotify(_) => libc::O_RDONLY,
				_ => libc::O_RDWR,
			};
			(access | (libc::O_NONBLOCK * i32::from(desc.file.nonblock.get()))) as i64
		}
		libc::F_SETFL => {
			require!(
				d,
				arg & !(libc::O_ACCMODE | libc::O_NONBLOCK) == 0,
				"unsupported reactor status flags"
			);
			desc.file.nonblock.set(arg & libc::O_NONBLOCK != 0);
			0
		}
		libc::F_DUPFD | libc::F_DUPFD_CLOEXEC => {
			if arg < 0 {
				return INVALID;
			}
			if u64::try_from(arg).is_ok_and(|arg| arg >= d.launch.nofile_soft) {
				return -(libc::EINVAL as i64);
			}
			let file = desc.file.clone();
			// SAFETY: fd is a live placeholder and the argument is a lower bound.
			let copy = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, arg) };
			if copy < 0 {
				d.unsupported(format_args!("host could not reserve duplicate reactor descriptor: {}", std::io::Error::last_os_error()));
			}
			if u64::try_from(copy).is_ok_and(|copy| copy >= d.launch.nofile_soft) {
				// SAFETY: `copy` is the fresh descriptor returned by fcntl above.
				unsafe { libc::close(copy) };
				return -(libc::EMFILE as i64);
			}
			d.reactor
				.insert(copy, if op == libc::F_DUPFD { 0 } else { libc::O_CLOEXEC }, file) as i64
		}
		_ => d.unsupported(format_args!("unsupported reactor fcntl {op}")),
	}
}

pub fn forget(d: &mut Dbt, fd: i32) {
	d.reactor.forked.remove(&fd);
	if let Some(desc) = d.reactor.files.remove(&fd) {
		release(d, desc.file);
	}
}

/// A blocked syscall or ring request can outlive the last descriptor for its socket.
fn release(d: &mut Dbt, file: Rc<File>) {
	let Some(file) = Rc::into_inner(file) else { return };
	let peers = match file.kind {
		Kind::Inet(socket) => socket.peers(),
		Kind::Stream(stream) => vec![stream.tx],
		Kind::Uring(ring) => return ring.release(d),
		_ => return,
	};
	// A listener can still own the far ends of unaccepted connections.
	changed(d, HUP, |target| {
		target
			.stream()
			.is_some_and(|stream| peers.iter().any(|peer| peer.ptr_eq(&Rc::downgrade(&stream.rx))))
	});
}

// Each eventfd write can wake an edge-triggered reader, even if the previous
// count was never drained. mio relies on this when waking its selector.
fn changed(d: &mut Dbt, interest: u32, affected: impl Fn(&File) -> bool) {
	for descriptor in d.reactor.files.values() {
		let Kind::Poll(watches) = &descriptor.file.kind else {
			continue;
		};
		watches.borrow_mut().retain_mut(|watch| {
			let Some(file) = watch.file.upgrade() else { return false };
			if watch.event.events & ONCE == 0 && (watch.event.events | HUP) & interest != 0 && affected(&file) {
				watch.armed = true;
			}
			true
		});
	}
	uring::drive(d);
	wake(d);
}

fn wake(d: &mut Dbt) {
	for t in d.threads.values_mut() {
		if matches!(t.sleep, Some(Sleep::Io { .. })) {
			t.sleep = None;
			signal::interrupt(t.host);
		}
	}
}

fn poll(d: &mut Dbt, file: &File, addr: u64, max: i32) -> i64 {
	let Kind::Poll(watches) = &file.kind else {
		return INVALID;
	};
	if max <= 0 || max > i32::MAX / size_of::<libc::epoll_event>() as i32 {
		return INVALID;
	}
	let Some(bytes) = (max as u64).checked_mul(size_of::<libc::epoll_event>() as u64) else {
		return -(libc::EFAULT as i64);
	};
	if d.mem.access(addr, bytes, libc::PROT_WRITE).is_err() {
		return -(libc::EFAULT as i64);
	}
	let mut watches = watches.borrow_mut();
	let mut count = 0;
	// Rotate after delivery so a level-triggered source can't starve another.
	for _ in 0..watches.len() {
		let mut w = watches.pop_front().unwrap();
		let Some(source) = w.file.upgrade() else { continue };
		let events = source.ready(d) & (w.event.events | HUP | ERR);
		if w.armed && events != 0 {
			let ptr = addr
				.checked_add(count as u64 * size_of::<libc::epoll_event>() as u64)
				.unwrap();
			if d.prepare_output(ptr, size_of::<libc::epoll_event>() as u64).is_err() {
				return -(libc::EFAULT as i64);
			}
			// SAFETY: one packed event in the guest output checked above.
			unsafe {
				(ptr as *mut libc::epoll_event).write_unaligned(libc::epoll_event {
					events,
					u64: w.event.u64,
				})
			};
			count += 1;
			w.armed = w.event.events & (EDGE | ONCE) == 0;
		}
		watches.push_back(w);
		if count == max {
			break;
		}
	}
	count as i64
}

struct Transfer {
	write: bool,
	flags: i32,
	vectors: Vec<(u64, usize)>,
	message: Option<Report>,
	// For sends the second argument is the address length, for receives its pointer.
	name: Option<(u64, u64)>,
	control: (u64, usize),
}

impl Transfer {
	fn new(d: &Dbt, nr: i64, a: [u64; 6], inet: bool) -> Result<Self, i64> {
		let write = matches!(
			nr,
			libc::SYS_write | libc::SYS_writev | libc::SYS_sendto | libc::SYS_sendmsg
		);
		let message = matches!(nr, libc::SYS_sendmsg | libc::SYS_recvmsg).then_some(Report::Msghdr(a[1]));
		let mut name = None;
		let mut control = (0, 0);
		let (iov, flags) = match nr {
			libc::SYS_read | libc::SYS_write => (None, 0),
			libc::SYS_readv | libc::SYS_writev => (Some((a[1], a[2])), 0),
			libc::SYS_recvfrom | libc::SYS_sendto => {
				name = (a[4] != 0).then_some((a[4], a[5]));
				(None, a[3] as i32)
			}
			libc::SYS_recvmsg | libc::SYS_sendmsg => {
				let hdr = a[1];
				check(d, hdr, size_of::<libc::msghdr>())?;
				// SAFETY: guest msghdr checked above, with native x86-64 layout.
				let msg = unsafe { (hdr as *const libc::msghdr).read_unaligned() };
				if !msg.msg_name.is_null() {
					name = Some((
						msg.msg_name as u64,
						if write {
							msg.msg_namelen as u64
						} else {
							hdr + std::mem::offset_of!(libc::msghdr, msg_namelen) as u64
						},
					));
				}
				control = (msg.msg_control as u64, msg.msg_controllen);
				(Some((msg.msg_iov as u64, msg.msg_iovlen as u64)), a[2] as i32)
			}
			_ => d.unsupported(format_args!("unsupported reactor syscall {nr}")),
		};
		require!(
			d,
			inet || (name.is_none() && control.1 == 0),
			"unsupported socketpair address or control data"
		);
		let allowed = if inet && !write {
			libc::MSG_PEEK | libc::MSG_TRUNC
		} else {
			0
		};
		require!(
			d,
			flags & !(libc::MSG_NOSIGNAL | libc::MSG_DONTWAIT | allowed) == 0,
			"unsupported socket flags"
		);
		let vectors = if let Some((ptr, len)) = iov {
			require!(d, len <= libc::UIO_MAXIOV as u64, "too many guest iovecs");
			check(d, ptr, len as usize * 16)?;
			(0..len)
				.map(|i| Ok((read_word(d, ptr + i * 16)?, read_word(d, ptr + i * 16 + 8)? as usize)))
				.collect::<Result<Vec<_>, i64>>()?
		} else {
			vec![(a[1], a[2] as usize)]
		};
		Ok(Self {
			write,
			flags,
			vectors,
			message,
			name,
			control,
		})
	}

	/// `pending` takes the SIGPIPE a broken stream raises without MSG_NOSIGNAL.
	fn run(&self, d: &mut Dbt, pending: &mut u64, file: &File) -> i64 {
		let len = self.vectors.iter().fold(0usize, |n, &(_, size)| n.saturating_add(size));
		let direction = if self.write { INPUT } else { OUTPUT };
		match &file.kind {
			Kind::Poll(_) | Kind::Uring(_) => INVALID,
			Kind::Inotify(_) if self.write => INVALID,
			Kind::Inotify(inotify) => {
				const EVENT: usize = size_of::<libc::inotify_event>();
				let mut ignored = inotify.ignored.borrow_mut();
				if ignored.is_empty() {
					return AGAIN;
				}
				let n = ignored.len().min(len / EVENT);
				if n == 0 {
					return INVALID;
				}
				let mut bytes = Vec::with_capacity(n * EVENT);
				for wd in ignored.drain(..n) {
					for field in [wd as u32, libc::IN_IGNORED, 0, 0] {
						bytes.extend_from_slice(&field.to_ne_bytes());
					}
				}
				if let Err(e) = self.copy(d, &mut bytes) { return e; }
				bytes.len() as i64
			}
			Kind::Event { count, semaphore } => {
				if len < 8 || self.write && len != 8 {
					return INVALID;
				}
				let mut bytes = [0; 8];
				if self.write {
					if let Err(e) = self.copy(d, &mut bytes) { return e; }
					let n = u64::from_ne_bytes(bytes);
					if n == u64::MAX {
						return INVALID;
					}
					if n >= u64::MAX - count.get() {
						return AGAIN;
					}
					count.set(count.get() + n);
				} else {
					if count.get() == 0 {
						return AGAIN;
					}
					let n = if *semaphore { 1 } else { count.get() };
					let mut bytes = n.to_ne_bytes();
					if let Err(e) = self.copy(d, &mut bytes) { return e; }
					count.set(count.get() - n);
				}
				changed(d, direction, |target| std::ptr::eq(target, file));
				8
			}
			Kind::Inet(socket) if socket.datagram() => socket.transfer(d, self, len),
			Kind::Stream(_) | Kind::Inet(_) => {
				if let Some((addr, size)) = self.name
					&& self.write
				{
					if let Err(e) = inet::address(d, addr, size) {
						return e;
					}
					d.unsupported(format_args!("unsupported stream destination"));
				}
				require!(d, self.control.1 == 0 || !self.write, "unsupported stream control data");
				require!(d, self.flags & libc::MSG_TRUNC == 0, "unsupported stream MSG_TRUNC");
				let Some(Stream { rx, tx }) = file.stream() else {
					return -(libc::ENOTCONN as i64);
				};
				let peer = tx.upgrade();
				let queue = if self.write {
					let Some(peer) = peer.as_ref().filter(|p| !p.eof.get()) else {
						if self.flags & libc::MSG_NOSIGNAL == 0 {
							*pending |= signal::bit(libc::SIGPIPE);
						}
						return -(libc::EPIPE as i64);
					};
					peer
				} else {
					&rx
				};
				let mut bytes = queue.bytes.borrow_mut();
				let available = if self.write {
					CAPACITY - bytes.len()
				} else {
					bytes.len()
				};
				if available == 0
					&& len > 0 && peer.is_some()
					&& (self.write || !(rx.read_closed.get() || rx.eof.get()))
				{
					return AGAIN;
				}
				let n = available.min(len);
				if self.write {
					let offset = bytes.len();
					bytes.resize(offset + n, 0);
					if let Err(e) = self.copy(d, &mut bytes.make_contiguous()[offset..]) {
						bytes.truncate(offset);
						return e;
					}
				} else {
					if let Err(e) = self.copy(d, &mut bytes.make_contiguous()[..n]) { return e; }
					if self.flags & libc::MSG_PEEK == 0 {
						bytes.drain(..n);
					}
					if let Some((_, len)) = self.name {
						let ret = inet::store(d, len, &0u32.to_ne_bytes());
						if ret < 0 {
							return ret;
						}
					}
					if let Err(e) = self.received(d, 0, 0) {
						return e;
					}
				}
				drop(bytes);
				// A receive completed by this write can release the peer's last file.
				// Let its buffer disappear then, so the next request can observe EOF.
				drop(peer);
				if n > 0 && self.flags & libc::MSG_PEEK == 0 {
					changed(d, direction, |target| {
						target.stream().is_some_and(|stream| {
							if self.write {
								tx.ptr_eq(&Rc::downgrade(&stream.rx))
							} else {
								stream.tx.ptr_eq(&Rc::downgrade(&rx))
							}
						})
					});
				}
				n as i64
			}
		}
	}

	fn received(&self, d: &mut Dbt, flags: i32, control: usize) -> Result<(), i64> {
		match self.message {
			Some(Report::Msghdr(msg)) => {
				if inet::store(
					d,
					msg + std::mem::offset_of!(libc::msghdr, msg_flags) as u64,
					&flags.to_ne_bytes(),
				) < 0 {
					return Err(-(libc::EFAULT as i64));
				}
				if inet::store(
					d,
					msg + std::mem::offset_of!(libc::msghdr, msg_controllen) as u64,
					&control.to_ne_bytes(),
				) < 0 {
					return Err(-(libc::EFAULT as i64));
				}
			}
			Some(Report::Uring(out)) => uring::received(d, out, flags, control)?,
			None => {}
		}
		Ok(())
	}

	fn copy(&self, d: &mut Dbt, mut bytes: &mut [u8]) -> Result<(), i64> {
		for &(addr, len) in &self.vectors {
			let n = len.min(bytes.len());
			if n == 0 {
				continue;
			}
			if self.write {
				d.copy_from_guest(addr, &mut bytes[..n])?;
			} else {
				d.copy_to_guest(addr, &bytes[..n])?;
			}
			bytes = &mut bytes[n..];
		}
		Ok(())
	}
}

/// Where a receive reports its message flags and control length.
#[derive(Clone, Copy)]
enum Report {
	/// The guest's `msghdr`, as recvmsg updates it.
	Msghdr(u64),
	/// An `io_uring_recvmsg_out` at the head of a provided buffer.
	Uring(u64),
}

#[derive(Clone, Copy)]
pub enum Sleep {
	Io {
		timed: bool,
	},
	/// An untimed futex wait, whose word matched when it slept.
	Futex,
}

// A futex wake may already have completed in the kernel while its thread queues
// for the dispatcher lock. Interrupt those calls once to establish that none
// can return before diagnosing the cycle. Running guest code invalidates the proof.
pub fn check_deadlock(d: &mut Dbt, current: u64) {
	if !d
		.threads
		.values()
		.any(|t| matches!(t.sleep, Some(Sleep::Io { timed: false })))
		|| d.threads
			.values()
			.any(|t| matches!(t.sleep, None | Some(Sleep::Io { timed: true })))
	{
		return;
	}
	let mut verifying = false;
	if !d.checking_waits {
		for (&tid, thread) in &mut d.threads {
			if tid != current && matches!(thread.sleep, Some(Sleep::Futex)) {
				thread.sleep = None;
				signal::interrupt(thread.host);
				verifying = true;
			}
		}
	}
	if !verifying {
		d.deadlock();
	}
	d.checking_waits = true;
}

fn poll_args(
	d: &Dbt,
	s: &mut State,
	timespec: bool,
	timeout: u64,
	mask: u64,
	size: u64,
) -> Result<(Option<u64>, u64), i64> {
	let span = if timespec {
		if timeout == 0 {
			None
		} else {
			if d.mem.access(timeout, 16, libc::PROT_READ).is_err() {
				return Err(-(libc::EFAULT as i64));
			}
			// SAFETY: the complete timespec was checked readable above.
			let sec = unsafe { (timeout as *const u64).read_unaligned() };
			// SAFETY: the complete timespec was checked readable above.
			let ns = unsafe { (timeout as *const u64).add(1).read_unaligned() };
			if sec > i64::MAX as u64 || ns >= 1_000_000_000 {
				return Err(INVALID);
			}
			Some(sec.saturating_mul(1_000_000_000).saturating_add(ns))
		}
	} else {
		u64::try_from(timeout as i32).ok().map(|ms| ms * 1_000_000)
	};
	let original = s.sigmask;
	if mask != 0 {
		if size != 8 {
			return Err(INVALID);
		}
		if d.mem.access(mask, 8, libc::PROT_READ).is_err() {
			return Err(-(libc::EFAULT as i64));
		}
		// SAFETY: the mask was checked readable above.
		s.sigmask = unsafe { (mask as *const u64).read_unaligned() } & !signal::UNBLOCKABLE;
	}
	Ok((span, original))
}

mod poll;
pub use poll::{Poll, poll_fds};

pub struct Wait {
	file: Rc<File>,
	pub next: u64,
	op: Operation,
}

enum Operation {
	Poll {
		addr: u64,
		max: i32,
		original: u64,
		deadline: Option<(libc::timespec, u64)>,
	},
	Transfer(Transfer),
	Batch(inet::Batch),
	Socket {
		nr: i64,
		args: [u64; 6],
	},
	/// An io_uring_enter waiting for `min` completions, after submitting `submitted`.
	Enter {
		submitted: i64,
		min: u32,
		original: u64,
		deadline: Option<(libc::timespec, u64)>,
	},
}

impl Wait {
	fn deadline(&self) -> Option<&(libc::timespec, u64)> {
		match &self.op {
			Operation::Poll { deadline, .. } | Operation::Enter { deadline, .. } => deadline.as_ref(),
			_ => None,
		}
	}

	pub fn timed(&self) -> bool {
		self.deadline().is_some()
	}

	pub fn signal_wake(&self, s: &State) -> bool {
		match &self.op {
			Operation::Poll { original, .. } | Operation::Enter { original, .. } => *original != s.sigmask,
			_ => false,
		}
	}

	pub fn run(&self, before: u64) -> i64 {
		// Only the dispatcher's WAKE or an absolute timeout ends this sleep.
		// signal::wait closes the gap between releasing the lock and sleeping.
		static IDLE: u32 = 0;
		let timeout = self.deadline().map_or(0, |(at, _)| std::ptr::from_ref(at) as u64);
		signal::wait(
			libc::SYS_futex,
			&[
				&raw const IDLE as u64,
				(libc::FUTEX_WAIT_BITSET | libc::FUTEX_PRIVATE_FLAG) as u64,
				0,
				timeout,
				0,
				libc::FUTEX_BITSET_MATCH_ANY as u32 as u64,
			],
			before,
		)
	}

	fn finish(self, d: &mut Dbt, result: i64) -> Outcome {
		release(d, self.file);
		Outcome::Return(result)
	}

	pub fn resume(mut self, d: &mut Dbt, s: &mut State, expired: bool) -> Outcome {
		match self.op {
			Operation::Poll {
				addr, max, original, ..
			} => {
				let ready = poll(d, &self.file, addr, max);
				if ready < 0 {
					s.sigmask = original;
					return self.finish(d, ready);
				}
				if ready != 0 {
					s.sigmask = original;
					return self.finish(d, ready);
				}
				return self.idle(d, s, expired, 0);
			}
			Operation::Enter {
				submitted,
				min,
				original,
				..
			} => {
				if uring::completions(&self.file) >= min {
					s.sigmask = original;
					return self.finish(d, submitted);
				}
				// Linux reports what it submitted over the wait's own failure.
				let timeout = if submitted > 0 {
					submitted
				} else {
					-(libc::ETIME as i64)
				};
				return self.idle(d, s, expired, timeout);
			}
			_ => {}
		}
		let (ret, flags) = match &mut self.op {
			Operation::Poll { .. } | Operation::Enter { .. } => unreachable!(),
			Operation::Socket { nr, args } => {
				let ret = match &self.file.kind {
					Kind::Inet(_) => inet::syscall(d, &self.file, *nr, *args),
					Kind::Stream(_) => stream_socket(d, &self.file, *nr, *args),
					_ => d.unsupported(format_args!("unsupported socket operation on {}", self.file.kind.name())),
				};
				(ret, 0)
			},
			Operation::Batch(batch) => (batch.run(d, s, &self.file), batch.flags),
			Operation::Transfer(io) => (io.run(d, &mut s.pending, &self.file), io.flags),
		};
		if ret == AGAIN && !self.file.nonblock.get() && flags & libc::MSG_DONTWAIT == 0 {
			Outcome::Block(Blocked::Io(self))
		} else {
			self.finish(d, ret)
		}
	}

	/// A wait nothing ended yet: it times out at its deadline, and at once on the only guest
	/// thread, whose clock nothing else would advance. Otherwise it waits again.
	fn idle(self, d: &mut Dbt, s: &mut State, expired: bool, timeout: i64) -> Outcome {
		let (Operation::Poll { original, deadline, .. } | Operation::Enter { original, deadline, .. }) = &self.op
		else {
			unreachable!()
		};
		if let Some((_, limit)) = deadline
			&& (expired || (d.threads.len() == 1 && signal::restarts(d, s).is_none()))
		{
			d.clock = d.clock.max(*limit);
			s.sigmask = *original;
			return self.finish(d, timeout);
		}
		Outcome::Block(Blocked::Io(self))
	}

	pub fn interrupted(self, d: &mut Dbt, s: &mut State, restart: bool) -> super::dispatch::Step {
		let next = self.next;
		release(d, self.file);
		match self.op {
			Operation::Enter {
				submitted, original, ..
			} if submitted > 0 => {
				s.sigmask = original;
				return super::dispatch::returned(d, s, submitted, next);
			}
			Operation::Poll { original, .. } | Operation::Enter { original, .. } => {
				// Neither restarts. Select the signal under the temporary mask,
				// saving the original one in the signal frame for sigreturn.
				super::dispatch::set_result(s, -(libc::EINTR as i64), next);
				let handler = signal::deliver_masked(d, s, next, original);
				return d.go(s, handler);
			}
			_ => {}
		}
		if let Operation::Batch(batch) = &self.op
			&& batch.done > 0
		{
			return super::dispatch::returned(d, s, batch.done as i64, next);
		}
		if restart {
			s.gpr[super::state::reg::RCX] = next;
			s.gpr[super::state::reg::R11] = s.rflags;
			d.go(s, next - 2)
		} else {
			super::dispatch::returned(d, s, -(libc::EINTR as i64), next)
		}
	}
}

fn stream_socket(d: &mut Dbt, file: &File, nr: i64, a: [u64; 6]) -> i64 {
	let Kind::Stream(stream) = &file.kind else { return INVALID };
	match nr {
		libc::SYS_getsockopt => {
			if a[1] as i32 != libc::SOL_SOCKET {
				d.unsupported(format_args!("unsupported AF_UNIX getsockopt level {}", a[1]));
			}
			let value = match a[2] as i32 {
				libc::SO_ERROR => 0i32,
				libc::SO_TYPE => libc::SOCK_STREAM,
				_ => d.unsupported(format_args!("unsupported AF_UNIX getsockopt option {}", a[2])),
			};
			if a[4] == 0 {
				return -(libc::EFAULT as i64);
			}
			let len = match d.read_guest::<u32>(a[4]) {
				Ok(len) => len,
				Err(e) => return e,
			};
			if len > i32::MAX as u32 {
				return INVALID;
			}
			if let Err(e) = d.copy_to_guest(a[3], &value.to_ne_bytes()[..(len as usize).min(4)]) {
				return e;
			}
			if let Err(e) = d.write_guest(a[4], 4u32) {
				return e;
			}
			0
		}
		libc::SYS_shutdown => {
			let how = a[1] as i32;
			if !(libc::SHUT_RD..=libc::SHUT_RDWR).contains(&how) {
				return INVALID;
			}
			if how != libc::SHUT_WR {
				stream.rx.read_closed.set(true);
				stream.rx.eof.set(true);
				changed(d, INPUT | RDHUP, |f| std::ptr::eq(f, file));
				changed(d, OUTPUT, |f| f.stream().is_some_and(|s| stream.tx.ptr_eq(&Rc::downgrade(&s.rx))));
			}
			if how != libc::SHUT_RD && let Some(peer) = stream.tx.upgrade() {
				peer.eof.set(true);
				changed(d, INPUT | RDHUP, |f| f.stream().is_some_and(|s| stream.tx.ptr_eq(&Rc::downgrade(&s.rx))));
			}
			0
		}
		_ => d.unsupported(format_args!("unsupported AF_UNIX socket operation {nr}")),
	}
}

pub fn syscall(d: &mut Dbt, s: &mut State, nr: i64, a: [u64; 6], next: u64) -> Outcome {
	let fd = a[0] as i32;
	if nr == libc::SYS_fcntl
		&& let Some(forked) = d.reactor.forked.get_mut(&fd)
	{
		match a[1] as i32 {
			libc::F_GETFD => return Outcome::Return(i64::from(forked.cloexec)),
			libc::F_SETFD => {
				forked.cloexec = a[2] as i32 & libc::FD_CLOEXEC != 0;
				return Outcome::Return(0);
			}
			_ => {}
		}
	}
	let file = Reactor::get(d, fd).expect("a reactor descriptor").file.clone();
		let op = match nr {
		libc::SYS_fcntl => return Outcome::Return(fcntl(d, fd, a[1] as i32, a[2] as i32)),
		libc::SYS_ioctl if a[1] == libc::FIONBIO => {
			let value = match d.read_guest::<i32>(a[2]) {
				Ok(value) => value,
				Err(e) => return Outcome::Return(e),
			};
			file.nonblock.set(value != 0);
			return Outcome::Return(0);
		}
		libc::SYS_epoll_ctl => {
			if matches!(a[1] as i32, libc::EPOLL_CTL_ADD | libc::EPOLL_CTL_MOD)
				&& d.mem.access(a[3], size_of::<libc::epoll_event>() as u64, libc::PROT_READ).is_err()
			{
				return Outcome::Return(-(libc::EFAULT as i64));
			}
			let ret = match d.reactor.control(a, d) {
				Ok(ret) => ret,
				Err(e) => e,
			};
			if ret == 0 {
				wake(d);
			}
			return Outcome::Return(ret);
		}
		libc::SYS_epoll_wait | libc::SYS_epoll_pwait | libc::SYS_epoll_pwait2 => {
			let mask = if nr == libc::SYS_epoll_wait { 0 } else { a[4] };
			let (span, original) = match poll_args(d, s, nr == libc::SYS_epoll_pwait2, a[3], mask, a[5]) {
				Ok(args) => args,
				Err(e) => return Outcome::Return(e),
			};
			if span == Some(0) {
				s.sigmask = original;
				return Outcome::Return(poll(d, &file, a[1], a[2] as i32));
			}
			let deadline = span.map(|ns| super::dispatch::deadline(d.clock, d.clock.saturating_add(ns)));
			Operation::Poll {
				addr: a[1],
				max: a[2] as i32,
				original,
				deadline,
			}
		}
		libc::SYS_bind
		| libc::SYS_listen
		| libc::SYS_connect
		| libc::SYS_accept
		| libc::SYS_accept4
		| libc::SYS_getsockname
		| libc::SYS_getpeername
		| libc::SYS_setsockopt
		| libc::SYS_getsockopt
		| libc::SYS_shutdown => Operation::Socket { nr, args: a },
		libc::SYS_sendmmsg | libc::SYS_recvmmsg => Operation::Batch(inet::Batch::new(d, nr, a)),
		_ => {
			if let Err(e) = validate_transfer(d, nr, a) {
				return Outcome::Return(e);
			}
			match Transfer::new(d, nr, a, matches!(file.kind, Kind::Inet(_))) {
				Ok(io) => Operation::Transfer(io),
				Err(e) => return Outcome::Return(e),
			}
		},
	};
	Wait { file, next, op }.resume(d, s, false)
}

fn validate_transfer(d: &Dbt, nr: i64, a: [u64; 6]) -> Result<(), i64> {
	let write = matches!(nr, libc::SYS_write | libc::SYS_writev | libc::SYS_sendto | libc::SYS_sendmsg);
	let access = |addr: u64, len: u64| d.mem.access(addr, len, if write { libc::PROT_READ } else { libc::PROT_WRITE });
	let iovecs = |ptr: u64, count: u64| -> Result<(), i64> {
		let bytes = count.checked_mul(size_of::<libc::iovec>() as u64).ok_or(-(libc::EINVAL as i64))?;
		d.mem.access(ptr, bytes, libc::PROT_READ)?;
		for i in 0..count as usize {
			// SAFETY: the complete iovec array was checked readable above.
			let v = unsafe { (ptr as *const libc::iovec).add(i).read_unaligned() };
			access(v.iov_base as u64, v.iov_len as u64)?;
		}
		Ok(())
	};
	match nr {
		libc::SYS_read | libc::SYS_write | libc::SYS_recvfrom | libc::SYS_sendto => access(a[1], a[2]),
		libc::SYS_readv | libc::SYS_writev => iovecs(a[1], a[2]),
		libc::SYS_recvmsg | libc::SYS_sendmsg => {
			d.mem.access(a[1], size_of::<libc::msghdr>() as u64, if write { libc::PROT_READ } else { libc::PROT_READ | libc::PROT_WRITE })?;
			// SAFETY: the complete msghdr was checked readable above.
			let msg = unsafe { (a[1] as *const libc::msghdr).read_unaligned() };
			iovecs(msg.msg_iov as u64, msg.msg_iovlen as u64)?;
			if !msg.msg_name.is_null() {
				d.mem.access(msg.msg_name as u64, msg.msg_namelen as u64, if write { libc::PROT_READ } else { libc::PROT_WRITE })?;
			}
			if !msg.msg_control.is_null() {
				d.mem.access(msg.msg_control as u64, msg.msg_controllen as u64, if write { libc::PROT_READ } else { libc::PROT_WRITE })?;
			}
			Ok(())
		}
		_ => Ok(()),
	}
}
