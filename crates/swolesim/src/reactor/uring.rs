//! io_uring. The rings live in a memfd the guest maps at deterministic addresses, and the reactor
//! posts through a view of its own, so a guest munmap never frees what the reactor still writes.
//! Each request runs as its syscall would on a nonblocking descriptor. One that would block runs
//! again whenever a reactor file changes, so a guest can reap its completion without entering.
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};

use super::super::dispatch::{self, Outcome};
use super::super::mem;
use super::{
	AGAIN, Dbt, Drive, File, INPUT, INVALID, Kind, Operation, Reactor, Report, State, Transfer, Wait, inet,
	read_word, release, wake,
};

const OFF_SQ_RING: u64 = 0;
const OFF_CQ_RING: u64 = 0x800_0000;
const OFF_SQES: u64 = 0x1000_0000;

const SETUP_CQSIZE: u32 = 1 << 3;
const SETUP_CLAMP: u32 = 1 << 4;
const SETUP_SUBMIT_ALL: u32 = 1 << 7;
const SETUP_COOP_TASKRUN: u32 = 1 << 8;
const SETUP_TASKRUN_FLAG: u32 = 1 << 9;
const SETUP_SINGLE_ISSUER: u32 = 1 << 12;
const SETUP_DEFER_TASKRUN: u32 = 1 << 13;
const SETUP_NO_SQARRAY: u32 = 1 << 16;
// Completion is eager even with DEFER_TASKRUN. A guest polling the CQ can see a result
// before Linux would run the task work, so it may make fewer enter calls.
const SETUP: u32 = SETUP_CQSIZE
	| SETUP_CLAMP
	| SETUP_SUBMIT_ALL
	| SETUP_COOP_TASKRUN
	| SETUP_TASKRUN_FLAG
	| SETUP_SINGLE_ISSUER
	| SETUP_DEFER_TASKRUN
	| SETUP_NO_SQARRAY;
const MAX_ENTRIES: u32 = 32768;
const MAX_CQ_ENTRIES: u32 = 2 * MAX_ENTRIES;

// SINGLE_MMAP, NODROP, SUBMIT_STABLE and EXT_ARG: only what the reactor honors, so a guest
// probing for anything else takes its fallback.
const FEATURES: u32 = 1 | 2 | 4 | (1 << 8);

const ENTER_GETEVENTS: u32 = 1;
const ENTER_EXT_ARG: u32 = 1 << 3;
const ENTER_ABS_TIMER: u32 = 1 << 5;
const ENTER_NO_IOWAIT: u32 = 1 << 7;

const SQE_ASYNC: u8 = 1 << 4;
const SQE_BUFFER_SELECT: u8 = 1 << 5;

const OP_NOP: u8 = 0;
const OP_SENDMSG: u8 = 9;
const OP_RECVMSG: u8 = 10;
const OP_ASYNC_CANCEL: u8 = 14;
const OP_FUTEX_WAIT: u8 = 51;

const RECV_MULTISHOT: u16 = 1 << 1;
const CANCEL_ALL: u32 = 1;
const CANCEL_USERDATA: u32 = 1 << 4;
const FUTEX2_SIZE_U32: i32 = 2;
const FUTEX2_PRIVATE: i32 = 128;

const CQE_F_BUFFER: u32 = 1;
const CQE_F_MORE: u32 = 1 << 1;
const SQ_CQ_OVERFLOW: u32 = 1 << 1;

const REGISTER_PBUF_RING: u32 = 22;
const UNREGISTER_PBUF_RING: u32 = 23;
const REGISTER_USE_REGISTERED_RING: u32 = 1 << 31;

/// The reactor's own layout of the rings region, which the guest learns from the setup offsets.
mod at {
	pub const SQ_HEAD: u32 = 0;
	pub const SQ_TAIL: u32 = 4;
	pub const CQ_HEAD: u32 = 8;
	pub const CQ_TAIL: u32 = 12;
	pub const SQ_MASK: u32 = 16;
	pub const CQ_MASK: u32 = 20;
	pub const SQ_ENTRIES: u32 = 24;
	pub const CQ_ENTRIES: u32 = 28;
	pub const SQ_DROPPED: u32 = 32;
	pub const SQ_FLAGS: u32 = 36;
	pub const CQ_FLAGS: u32 = 40;
	pub const CQ_OVERFLOW: u32 = 44;
	pub const CQES: u32 = 64;
}
const CQE: u32 = 16;
const SQE: u64 = 64;
const RECVMSG_OUT: u64 = 16;

pub(super) struct Ring {
	memory: Memory,
	sq_entries: u32,
	cq_entries: u32,
	/// The SQ index array's offset, absent under NO_SQARRAY.
	array: Option<u32>,
	requests: RefCell<Vec<Request>>,
	/// Completions a full CQ holds back, as IORING_FEAT_NODROP does.
	backlog: RefCell<VecDeque<Cqe>>,
	groups: RefCell<BTreeMap<u16, Group>>,
}

/// The rings, then the SQEs, in one memfd, and the reactor's view of it.
struct Memory {
	view: *mut u8,
	len: usize,
	/// The bytes of the rings region, where the SQEs start.
	rings: u64,
}

impl Drop for Memory {
	fn drop(&mut self) {
		// SAFETY: the reactor's own view, mapped in `Memory::new`, which nothing borrows past `&self`.
		unsafe { libc::munmap(self.view.cast(), self.len) };
	}
}

impl Memory {
	fn new(rings: u64, sqes: u64) -> (Self, OwnedFd) {
		let len = rings + sqes;
		// SAFETY: a fresh descriptor this process owns, sized and mapped once.
		unsafe {
			let fd = libc::memfd_create(c"swolesim-io-uring".as_ptr(), libc::MFD_CLOEXEC);
			assert!(fd >= 0, "cannot create io_uring rings");
			let fd = OwnedFd::from_raw_fd(fd);
			assert_eq!(
				libc::ftruncate(fd.as_raw_fd(), len as i64),
				0,
				"cannot size io_uring rings"
			);
			let view = libc::mmap(
				std::ptr::null_mut(),
				len as usize,
				libc::PROT_READ | libc::PROT_WRITE,
				libc::MAP_SHARED,
				fd.as_raw_fd(),
				0,
			);
			assert_ne!(view, libc::MAP_FAILED, "cannot map io_uring rings");
			(
				Self {
					view: view.cast(),
					len: len as usize,
					rings,
				},
				fd,
			)
		}
	}

	fn word(&self, offset: u32) -> &AtomicU32 {
		assert!(offset as usize + 4 <= self.len && offset.is_multiple_of(4));
		// SAFETY: an aligned word inside the live view, which the guest may write concurrently
		// only through atomics of its own.
		unsafe { AtomicU32::from_ptr(self.view.add(offset as usize).cast()) }
	}

	fn bytes<const N: usize>(&self, offset: u64) -> [u8; N] {
		assert!(offset as usize + N <= self.len);
		// SAFETY: in bounds of the live view, checked above.
		unsafe { self.view.add(offset as usize).cast::<[u8; N]>().read() }
	}
}

#[derive(Clone, Copy)]
struct Cqe {
	user_data: u64,
	res: i32,
	flags: u32,
}

/// A registered provided-buffer ring, which the guest fills and the reactor consumes.
struct Group {
	addr: u64,
	mask: u16,
	head: Cell<u16>,
}

struct Buffer {
	addr: u64,
	len: u32,
	bid: u16,
}

struct Request {
	user_data: u64,
	op: Op,
}

enum Op {
	Transfer {
		file: Rc<File>,
		io: Transfer,
	},
	/// A multishot recvmsg, which writes an `io_uring_recvmsg_out`, then the name and control
	/// data in the room its template message reserves, then the payload, into each buffer.
	Multishot {
		file: Rc<File>,
		group: u16,
		namelen: u32,
		controllen: u32,
		flags: i32,
	},
	Futex {
		addr: u64,
		mask: u32,
	},
}

impl Request {
	fn release(self, d: &mut Dbt) {
		if let Op::Transfer { file, .. } | Op::Multishot { file, .. } = self.op {
			release(d, file);
		}
	}

	/// Posts what can complete now, returning whether it still waits.
	fn run(&self, d: &mut Dbt, ring: &Ring) -> bool {
		// io_uring sends with MSG_NOSIGNAL, so no transfer raises SIGPIPE.
		let mut unraised = 0;
		match &self.op {
			Op::Futex { .. } => true,
			Op::Transfer { file, io } => {
				let ret = io.run(d, &mut unraised, file);
				if ret == AGAIN && io.flags & libc::MSG_DONTWAIT == 0 {
					return true;
				}
				ring.post(self.user_data, ret, 0);
				false
			}
			&Op::Multishot {
				ref file,
				group,
				namelen,
				controllen,
				flags,
			} => loop {
				if file.ready(d) & INPUT == 0 {
					return true;
				}
				let buffer = match ring.select(d, group) {
					Ok(Some(buffer)) => buffer,
					Ok(None) => {
						ring.post(self.user_data, -(libc::ENOBUFS as i64), 0);
						return false;
					}
					Err(e) => {
						ring.post(self.user_data, e, 0);
						return false;
					}
				};
				let head = RECVMSG_OUT + u64::from(namelen) + u64::from(controllen);
				let Some(room) = u64::from(buffer.len).checked_sub(head) else {
					ring.post(self.user_data, -(libc::EFAULT as i64), 0);
					return false;
				};
				// The name's room, which the receive replaces with the name's length.
				if inet::store(d, buffer.addr, &namelen.to_ne_bytes()) < 0 {
					ring.post(self.user_data, -(libc::EFAULT as i64), 0);
					return false;
				}
				let Some(name_addr) = buffer.addr.checked_add(RECVMSG_OUT) else {
					ring.post(self.user_data, -(libc::EFAULT as i64), 0);
					return false;
				};
				let Some(control_addr) = name_addr.checked_add(u64::from(namelen)) else {
					ring.post(self.user_data, -(libc::EFAULT as i64), 0);
					return false;
				};
				let Some(payload_addr) = control_addr.checked_add(u64::from(controllen)) else {
					ring.post(self.user_data, -(libc::EFAULT as i64), 0);
					return false;
				};
				let io = Transfer {
					write: false,
					flags,
					vectors: vec![(payload_addr, room as usize)],
					message: Some(Report::Uring(buffer.addr)),
					name: (namelen != 0).then_some((name_addr, buffer.addr)),
					control: (control_addr, controllen as usize),
				};
				let ret = io.run(d, &mut unraised, file);
				if ret < 0 {
					ring.post(self.user_data, ret, 0);
					return false;
				}
				let Some(result_addr) = buffer.addr.checked_add(8) else {
					ring.post(self.user_data, -(libc::EFAULT as i64), 0);
					return false;
				};
				if inet::store(d, result_addr, &(ret as u32).to_ne_bytes()) < 0 {
					ring.post(self.user_data, -(libc::EFAULT as i64), 0);
					return false;
				}
				ring.consume(group);
				let res = head + (ret as u64).min(room);
				if !ring.post_more(self.user_data, res as i64, CQE_F_BUFFER | (u32::from(buffer.bid) << 16)) {
					return false;
				}
			},
		}
	}
}

/// A receive's message flags and control length, in the buffer's `io_uring_recvmsg_out`.
pub(super) fn received(d: &mut Dbt, out: u64, flags: i32, control: usize) -> Result<(), i64> {
	let Some(control_addr) = out.checked_add(4) else {
		return Err(-(libc::EFAULT as i64));
	};
	let Some(flags_addr) = out.checked_add(12) else {
		return Err(-(libc::EFAULT as i64));
	};
	if inet::store(d, control_addr, &(control as u32).to_ne_bytes()) < 0 {
		return Err(-(libc::EFAULT as i64));
	}
	if inet::store(d, flags_addr, &flags.to_ne_bytes()) < 0 {
		return Err(-(libc::EFAULT as i64));
	}
	Ok(())
}

impl Ring {
	pub(super) fn release(self, d: &mut Dbt) {
		for request in self.requests.into_inner() {
			request.release(d);
		}
	}

	fn new(sq_entries: u32, cq_entries: u32, sqarray: bool) -> (Self, OwnedFd) {
		let cqes_end = at::CQES + cq_entries * CQE;
		let array = sqarray.then_some(cqes_end);
		let rings = mem::try_up(u64::from(cqes_end) + array.map_or(0, |_| 4 * u64::from(sq_entries)))
			.expect("io_uring ring size overflow");
		let sqe_bytes = mem::try_up(SQE * u64::from(sq_entries)).expect("io_uring SQE size overflow");
		let (memory, fd) = Memory::new(rings, sqe_bytes);
		for (offset, value) in [
			(at::SQ_MASK, sq_entries - 1),
			(at::CQ_MASK, cq_entries - 1),
			(at::SQ_ENTRIES, sq_entries),
			(at::CQ_ENTRIES, cq_entries),
		] {
			memory.word(offset).store(value, Ordering::Relaxed);
		}
		(
			Self {
				memory,
				sq_entries,
				cq_entries,
				array,
				requests: RefCell::default(),
				backlog: RefCell::default(),
				groups: RefCell::default(),
			},
			fd,
		)
	}

	fn word(&self, offset: u32) -> &AtomicU32 {
		self.memory.word(offset)
	}

	/// Completions the guest has yet to reap from the CQ.
	fn ready(&self) -> u32 {
		let tail = self.word(at::CQ_TAIL).load(Ordering::Relaxed);
		tail.wrapping_sub(self.word(at::CQ_HEAD).load(Ordering::Acquire))
	}

	fn room(&self) -> bool {
		self.ready() < self.cq_entries
	}

	fn write(&self, cqe: Cqe) {
		let tail = self.word(at::CQ_TAIL).load(Ordering::Relaxed);
		let slot = at::CQES + (tail & (self.cq_entries - 1)) * CQE;
		let mut bytes = [0; CQE as usize];
		bytes[..8].copy_from_slice(&cqe.user_data.to_ne_bytes());
		bytes[8..12].copy_from_slice(&cqe.res.to_ne_bytes());
		bytes[12..].copy_from_slice(&cqe.flags.to_ne_bytes());
		// SAFETY: a CQE slot inside the reactor's view, which the guest only reads.
		unsafe {
			self.memory
				.view
				.add(slot as usize)
				.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len())
		};
		self.word(at::CQ_TAIL).store(tail.wrapping_add(1), Ordering::Release);
	}

	/// Moves held-back completions into the CQ as the guest frees room.
	fn flush(&self) {
		let mut backlog = self.backlog.borrow_mut();
		while self.room()
			&& let Some(cqe) = backlog.pop_front()
		{
			self.write(cqe);
		}
		if backlog.is_empty() {
			self.word(at::SQ_FLAGS).fetch_and(!SQ_CQ_OVERFLOW, Ordering::Release);
		}
	}

	fn post(&self, user_data: u64, res: i64, flags: u32) {
		self.flush();
		let Ok(res) = i32::try_from(res) else {
			self.post(user_data, -(libc::EOVERFLOW as i64), flags);
			return;
		};
		let cqe = Cqe {
			user_data,
			res,
			flags,
		};
		if self.backlog.borrow().is_empty() && self.room() {
			self.write(cqe);
		} else {
			self.backlog.borrow_mut().push_back(cqe);
			self.word(at::SQ_FLAGS).fetch_or(SQ_CQ_OVERFLOW, Ordering::Release);
		}
	}

	/// Posts a multishot completion, which ends the request, as Linux does, if the CQ is full.
	fn post_more(&self, user_data: u64, res: i64, flags: u32) -> bool {
		self.flush();
		let more = self.backlog.borrow().is_empty() && self.room();
		self.post(user_data, res, flags | (CQE_F_MORE * u32::from(more)));
		more
	}

	fn select(&self, d: &Dbt, group: u16) -> Result<Option<Buffer>, i64> {
		let groups = self.groups.borrow();
		let Some(g) = groups.get(&group) else {
			return Ok(None);
		};
		// The tail overlays the first entry's reserved field.
		let Some(tail_addr) = g.addr.checked_add(14) else {
			return Err(-(libc::EFAULT as i64));
		};
		let tail = u16::from_ne_bytes(inet::load(d, tail_addr)?);
		let head = g.head.get();
		if tail == head {
			return Ok(None);
		}
		let Some(entry) = g.addr.checked_add(u64::from(head & g.mask) * 16) else {
			return Err(-(libc::EFAULT as i64));
		};
		let Some(len_addr) = entry.checked_add(8) else {
			return Err(-(libc::EFAULT as i64));
		};
		let Some(bid_addr) = entry.checked_add(12) else {
			return Err(-(libc::EFAULT as i64));
		};
		Ok(Some(Buffer {
			addr: read_word(d, entry)?,
			len: u32::from_ne_bytes(inet::load(d, len_addr)?),
			bid: u16::from_ne_bytes(inet::load(d, bid_addr)?),
		}))
	}

	fn consume(&self, group: u16) {
		let groups = self.groups.borrow();
		let head = &groups[&group].head;
		head.set(head.get().wrapping_add(1));
	}

	fn submit(&self, d: &mut Dbt, count: u32) -> i64 {
		let head = self.word(at::SQ_HEAD).load(Ordering::Relaxed);
		let queued = self.word(at::SQ_TAIL).load(Ordering::Acquire).wrapping_sub(head);
		let count = count.min(queued).min(self.sq_entries);
		for n in 0..count {
			let slot = head.wrapping_add(n) & (self.sq_entries - 1);
			let index = match self.array {
				Some(array) => self.word(array + 4 * slot).load(Ordering::Relaxed),
				None => slot,
			};
			if index >= self.sq_entries {
				// Consume the bad slot exactly once. A valid prefix is already in flight.
				self.word(at::SQ_DROPPED).fetch_add(1, Ordering::Relaxed);
				self.word(at::SQ_HEAD)
					.store(head.wrapping_add(n + 1), Ordering::Release);
				return if n == 0 { INVALID } else { i64::from(n) };
			}
			let sqe = self.memory.bytes(self.memory.rings + SQE * u64::from(index));
			self.issue(d, &sqe);
		}
		self.word(at::SQ_HEAD)
			.store(head.wrapping_add(count), Ordering::Release);
		i64::from(count)
	}

	fn issue(&self, d: &mut Dbt, sqe: &[u8; SQE as usize]) {
		let field = |range: std::ops::Range<usize>| {
			let mut bytes = [0; 8];
			bytes[..range.len()].copy_from_slice(&sqe[range]);
			u64::from_le_bytes(bytes)
		};
		let (opcode, flags) = (sqe[0], sqe[1]);
		let ioprio = field(2..4) as u16;
		let fd = field(4..8) as u32 as i32;
		let (off, addr, len) = (field(8..16), field(16..24), field(24..28) as u32);
		let op_flags = field(28..32) as u32;
		let user_data = field(32..40);
		let group = field(40..42) as u16;
		let personality = field(42..44) as u16;
		let addr3 = field(48..56);
		require!(
			d,
			flags & !(SQE_ASYNC | SQE_BUFFER_SELECT) == 0,
			"unsupported io_uring SQE flags {flags:#x}"
		);
		require!(d, personality == 0, "unsupported io_uring personality {personality}");
		let multishot = opcode == OP_RECVMSG && ioprio & RECV_MULTISHOT != 0;
		require!(
			d,
			flags & SQE_BUFFER_SELECT == 0 || multishot,
			"unsupported io_uring buffer selection for opcode {opcode}"
		);
		let op = match opcode {
			OP_NOP => {
				require!(d, op_flags == 0, "unsupported io_uring NOP flags {op_flags:#x}");
				return self.post(user_data, 0, 0);
			}
			OP_SENDMSG | OP_RECVMSG => {
				let allowed = if opcode == OP_RECVMSG { RECV_MULTISHOT } else { 0 };
				require!(
					d,
					ioprio & !allowed == 0,
					"unsupported io_uring send or receive flags {ioprio:#x}"
				);
				let Some(desc) = Reactor::get(d, fd) else {
					d.unsupported(format_args!("io_uring request on host descriptor {fd}"))
				};
				let file = desc.file.clone();
				let inet = match &file.kind {
					Kind::Inet(socket) => Some(socket.datagram()),
					Kind::Stream(_) => None,
					_ => d.unsupported(format_args!("unsupported io_uring transfer on reactor descriptor {fd}")),
				};
				if multishot {
					if flags & SQE_BUFFER_SELECT == 0 {
						return self.post(user_data, INVALID, 0);
					}
					require!(
						d,
						inet == Some(true),
						"unsupported io_uring multishot receive on a stream"
					);
					let msg_flags = op_flags as i32;
					require!(
						d,
						msg_flags & !libc::MSG_TRUNC == 0,
						"unsupported io_uring receive flags {msg_flags:#x}"
					);
					if d.mem.access(addr, size_of::<libc::msghdr>() as u64, libc::PROT_READ).is_err() {
						return self.post(user_data, -(libc::EFAULT as i64), 0);
					}
					// SAFETY: the guest's template message, checked above. Only its lengths matter.
					let msg = unsafe { (addr as *const libc::msghdr).read_unaligned() };
					Op::Multishot {
						file,
						group,
						namelen: msg.msg_namelen,
						controllen: match u32::try_from(msg.msg_controllen) {
							Ok(controllen) => controllen,
							Err(_) => return self.post(user_data, INVALID, 0),
						},
						flags: msg_flags,
					}
				} else {
					let nr = if opcode == OP_SENDMSG {
						libc::SYS_sendmsg
					} else {
						libc::SYS_recvmsg
					};
					let msg_flags = op_flags as i32 | libc::MSG_NOSIGNAL;
					if let Err(e) = super::validate_transfer(d, nr, [fd as u64, addr, msg_flags as u64, 0, 0, 0]) {
						return self.post(user_data, e, 0);
					}
					let io = match Transfer::new(d, nr, [fd as u64, addr, msg_flags as u64, 0, 0, 0], inet.is_some()) {
						Ok(io) => io,
						Err(e) => return self.post(user_data, e, 0),
					};
					Op::Transfer { file, io }
				}
			}
			OP_FUTEX_WAIT => {
				require!(
					d,
					len == 0 && op_flags == 0 && fd & !FUTEX2_PRIVATE == FUTEX2_SIZE_U32,
					"unsupported io_uring futex wait flags {fd:#x}"
				);
				if !addr.is_multiple_of(4) || off > u64::from(u32::MAX) || addr3 > u64::from(u32::MAX) || addr3 == 0 {
					return self.post(user_data, INVALID, 0);
				}
				if d.mem.access(addr, 4, libc::PROT_READ).is_err() {
					return self.post(user_data, -(libc::EFAULT as i64), 0);
				}
				let word = match inet::load(d, addr) {
					Ok(word) => u32::from_ne_bytes(word),
					Err(e) => return self.post(user_data, e, 0),
				};
				if word != off as u32 {
					return self.post(user_data, AGAIN, 0);
				}
				Op::Futex {
					addr,
					mask: addr3 as u32,
				}
			}
			OP_ASYNC_CANCEL => {
				require!(
					d,
					op_flags & !(CANCEL_ALL | CANCEL_USERDATA) == 0,
					"unsupported io_uring cancel flags {op_flags:#x}"
				);
				let all = op_flags & CANCEL_ALL != 0;
				// Releasing a socket can drive this ring again. Remove every match first.
				let cancelled: Vec<_> = self
					.requests
					.borrow_mut()
					.extract_if(.., |request| request.user_data == addr)
					.take(if all { usize::MAX } else { 1 })
					.collect();
				let found = cancelled.len() as i64;
				for request in cancelled {
					self.post(addr, -(libc::ECANCELED as i64), 0);
					request.release(d);
				}
				let res = match found {
					0 => -(libc::ENOENT as i64),
					n if all => n,
					_ => 0,
				};
				return self.post(user_data, res, 0);
			}
			_ => d.unsupported(format_args!("unsupported io_uring opcode {opcode}")),
		};
		let request = Request { user_data, op };
		if request.run(d, self) {
			self.requests.borrow_mut().push(request);
		}
	}
}

impl Reactor {
	/// The backing offset of a guest ring mapping, or None for any other descriptor.
	pub fn region(d: &Dbt, fd: i32, offset: u64, len: u64) -> Option<Result<u64, i64>> {
		let Kind::Uring(ring) = &Self::get(d, fd)?.file.kind else {
			return None;
		};
		let memory = &ring.memory;
		Some(match offset {
			OFF_SQ_RING | OFF_CQ_RING if len <= memory.rings => Ok(0),
			OFF_SQES if len <= memory.len as u64 - memory.rings => Ok(memory.rings),
			_ => Err(INVALID),
		})
	}
}

/// Every ring the guest holds a descriptor to, once each.
fn rings(d: &Dbt) -> Vec<Rc<File>> {
	let mut rings: Vec<Rc<File>> = Vec::new();
	for desc in d.reactor.files.values() {
		if matches!(desc.file.kind, Kind::Uring(_)) && !rings.iter().any(|ring| Rc::ptr_eq(ring, &desc.file)) {
			rings.push(desc.file.clone());
		}
	}
	rings
}

/// Runs every waiting request after a reactor file changed. A change those requests make runs
/// them all again afterwards, rather than recursing into requests already taken out of a ring.
pub(super) fn drive(d: &mut Dbt) {
	if d.reactor.driving != Drive::Idle {
		d.reactor.driving = Drive::Again;
		return;
	}
	loop {
		d.reactor.driving = Drive::Running;
		for file in rings(d) {
			let Kind::Uring(ring) = &file.kind else { unreachable!() };
			let requests = ring.requests.take();
			let waiting = requests.into_iter().filter_map(|request| {
				if request.run(d, ring) {
					Some(request)
				} else {
					request.release(d);
					None
				}
			});
			ring.requests.replace(waiting.collect());
		}
		if d.reactor.driving == Drive::Running {
			break;
		}
	}
	d.reactor.driving = Drive::Idle;
}

/// Completes up to `limit` io_uring futex waits on `addr` that `bitset` selects, as a guest
/// FUTEX_WAKE would, returning how many.
pub fn futex_wake(d: &mut Dbt, addr: u64, limit: i32, bitset: u32) -> i32 {
	let mut woken = 0;
	for file in rings(d) {
		let Kind::Uring(ring) = &file.kind else { unreachable!() };
		ring.requests.borrow_mut().retain(|request| {
			let hit =
				woken < limit && matches!(request.op, Op::Futex { addr: a, mask } if a == addr && mask & bitset != 0);
			if hit {
				woken += 1;
				ring.post(request.user_data, 0, 0);
			}
			!hit
		});
	}
	if woken > 0 {
		wake(d);
	}
	woken
}

/// Whether an io_uring futex wait watches `addr`.
pub fn futex_watched(d: &Dbt, addr: u64) -> bool {
	rings(d).iter().any(|file| {
		let Kind::Uring(ring) = &file.kind else { unreachable!() };
		ring.requests
			.borrow()
			.iter()
			.any(|request| matches!(request.op, Op::Futex { addr: a, .. } if a == addr))
	})
}

/// Completions the guest can reap from the ring `file`.
pub(super) fn completions(file: &File) -> u32 {
	let Kind::Uring(ring) = &file.kind else { unreachable!() };
	ring.flush();
	ring.ready()
}

/// io_uring_setup, io_uring_enter and io_uring_register.
pub fn syscall(d: &mut Dbt, s: &mut State, nr: i64, a: [u64; 6], next: u64) -> Outcome {
	Outcome::Return(match nr {
		libc::SYS_io_uring_setup => setup(d, a[0] as u32, a[1]),
		libc::SYS_io_uring_enter => return enter(d, s, a, next),
		libc::SYS_io_uring_register => register(d, a),
		_ => unreachable!(),
	})
}

fn setup(d: &mut Dbt, entries: u32, params: u64) -> i64 {
	const PARAMS: usize = 120;
	if let Err(e) = d.mem.access(params, PARAMS as u64, libc::PROT_READ | libc::PROT_WRITE) {
		return e;
	}
	let mut p: [u8; PARAMS] = match inet::load(d, params) {
		Ok(p) => p,
		Err(e) => return e,
	};
	let word = |p: &[u8; PARAMS], at: usize| u32::from_ne_bytes(p[at..at + 4].try_into().unwrap());
	let flags = word(&p, 8);
	require!(
		d,
		flags & !SETUP == 0,
		"unsupported io_uring setup flags {:#x}",
		flags & !SETUP
	);
	if p[28..40].iter().any(|&b| b != 0)
		|| (flags & SETUP_DEFER_TASKRUN != 0 && flags & SETUP_SINGLE_ISSUER == 0)
		|| (flags & SETUP_TASKRUN_FLAG != 0 && flags & (SETUP_COOP_TASKRUN | SETUP_DEFER_TASKRUN) == 0)
	{
		return INVALID;
	}
	let clamp = |n: u32, max: u32| match n {
		0 => None,
		n if n > max && flags & SETUP_CLAMP == 0 => None,
		n => Some(n.min(max).next_power_of_two()),
	};
	let Some(sq) = clamp(entries, MAX_ENTRIES) else {
		return INVALID;
	};
	let cq = if flags & SETUP_CQSIZE != 0 {
		match clamp(word(&p, 4), MAX_CQ_ENTRIES) {
			Some(cq) if cq >= sq => cq,
			_ => return INVALID,
		}
	} else {
		2 * sq
	};
	let (ring, fd) = Ring::new(sq, cq, flags & SETUP_NO_SQARRAY == 0);
	let mut put = |offset: usize, value: u32| p[offset..offset + 4].copy_from_slice(&value.to_ne_bytes());
	put(0, sq);
	put(4, cq);
	put(20, FEATURES);
	for (i, offset) in [
		at::SQ_HEAD,
		at::SQ_TAIL,
		at::SQ_MASK,
		at::SQ_ENTRIES,
		at::SQ_FLAGS,
		at::SQ_DROPPED,
		ring.array.unwrap_or(0),
		0,
		0,
		0,
		at::CQ_HEAD,
		at::CQ_TAIL,
		at::CQ_MASK,
		at::CQ_ENTRIES,
		at::CQ_OVERFLOW,
		at::CQES,
		at::CQ_FLAGS,
		0,
		0,
		0,
	]
	.into_iter()
	.enumerate()
	{
		put(40 + 4 * i, offset);
	}
	if inet::store(d, params, &p) < 0 {
		return -(libc::EFAULT as i64);
	}
	// The guest owns the memfd itself, so a ring takes one descriptor even across dup and close.
	let file = Rc::new(File {
		kind: Kind::Uring(ring),
		nonblock: Cell::new(false),
	});
	d.reactor.insert(fd.into_raw_fd(), libc::O_CLOEXEC, file) as i64
}

/// The ring `fd` names, or Linux's error for another reactor descriptor.
fn ring(d: &Dbt, fd: i32, call: &str) -> Result<Rc<File>, i64> {
	let Some(desc) = Reactor::get(d, fd) else {
		d.unsupported(format_args!("{call} on host descriptor {fd}"))
	};
	match desc.file.kind {
		Kind::Uring(_) => Ok(desc.file.clone()),
		_ => Err(-(libc::EOPNOTSUPP as i64)),
	}
}

fn enter(d: &mut Dbt, s: &mut State, [fd, count, min, flags, arg, size]: [u64; 6], next: u64) -> Outcome {
	let flags = flags as u32;
	let supported = ENTER_GETEVENTS | ENTER_EXT_ARG | ENTER_ABS_TIMER | ENTER_NO_IOWAIT;
	require!(
		d,
		flags & !supported == 0,
		"unsupported io_uring_enter flags {:#x}",
		flags & !supported
	);
	let file = match ring(d, fd as i32, "io_uring_enter") {
		Ok(file) => file,
		Err(e) => return Outcome::Return(e),
	};
	let mut mask = None;
	let mut deadline = None;
	if flags & ENTER_EXT_ARG != 0 {
		if size != 24 {
			return Outcome::Return(INVALID);
		}
		let Some(sizes_addr) = arg.checked_add(8) else {
			return Outcome::Return(-(libc::EFAULT as i64));
		};
		let Some(ts_addr) = arg.checked_add(16) else {
			return Outcome::Return(-(libc::EFAULT as i64));
		};
		let sigmask = match read_word(d, arg) {
			Ok(value) => value,
			Err(e) => return Outcome::Return(e),
		};
		let sizes = match read_word(d, sizes_addr) {
			Ok(value) => value,
			Err(e) => return Outcome::Return(e),
		};
		let ts = match read_word(d, ts_addr) {
			Ok(value) => value,
			Err(e) => return Outcome::Return(e),
		};
		require!(d, sizes >> 32 == 0, "unsupported io_uring_enter minimum wait");
		if sigmask != 0 {
			if sizes != 8 {
				return Outcome::Return(INVALID);
			}
			mask = Some(match read_word(d, sigmask) {
				Ok(value) => value,
				Err(e) => return Outcome::Return(e),
			});
		}
		if ts != 0 {
			let Some(ns_addr) = ts.checked_add(8) else {
				return Outcome::Return(-(libc::EFAULT as i64));
			};
			let sec = match read_word(d, ts) {
				Ok(value) => value,
				Err(e) => return Outcome::Return(e),
			};
			let ns = match read_word(d, ns_addr) {
				Ok(value) => value,
				Err(e) => return Outcome::Return(e),
			};
			if sec > i64::MAX as u64 || ns >= 1_000_000_000 {
				return Outcome::Return(INVALID);
			}
			let span = sec.saturating_mul(1_000_000_000).saturating_add(ns);
			// Every guest clock is the one guest clock, which a relative timeout starts from.
			deadline = Some(if flags & ENTER_ABS_TIMER != 0 {
				span
			} else {
				d.clock.saturating_add(span)
			});
		}
	} else if flags & ENTER_ABS_TIMER != 0 || (arg != 0 && size != 8) {
		return Outcome::Return(INVALID);
	} else if arg != 0 {
		mask = Some(match read_word(d, arg) {
			Ok(value) => value,
			Err(e) => return Outcome::Return(e),
		});
	}
	let Kind::Uring(ring) = &file.kind else { unreachable!() };
	let tail = ring.word(at::CQ_TAIL).load(Ordering::Relaxed);
	let submitted = ring.submit(d, count as u32);
	// A NOP or cancel can complete without changing any socket a waiter would wake on.
	if ring.word(at::CQ_TAIL).load(Ordering::Relaxed) != tail {
		wake(d);
	}
	if submitted < 0 || flags & ENTER_GETEVENTS == 0 {
		return Outcome::Return(submitted);
	}
	let original = s.sigmask;
	if let Some(mask) = mask {
		s.sigmask = mask & !super::signal::UNBLOCKABLE;
	}
	let min = (min as u32).min(ring.cq_entries);
	Wait {
		file,
		next,
		op: Operation::Enter {
			submitted,
			min,
			original,
			deadline: deadline.map(|guest| dispatch::deadline(d.clock, guest)),
		},
	}
	.resume(d, s, false)
}

fn register(d: &mut Dbt, [fd, op, arg, count, ..]: [u64; 6]) -> i64 {
	let op = op as u32;
	require!(
		d,
		op & REGISTER_USE_REGISTERED_RING == 0,
		"unsupported io_uring_register on a registered ring"
	);
	let file = match ring(d, fd as i32, "io_uring_register") {
		Ok(file) => file,
		Err(e) => return e,
	};
	let Kind::Uring(ring) = &file.kind else { unreachable!() };
	match op {
		REGISTER_PBUF_RING | UNREGISTER_PBUF_RING => {
			if count != 1 {
				return INVALID;
			}
			if let Err(e) = d.mem.access(arg, 40, libc::PROT_READ) {
				return e;
			}
			let reg: [u8; 40] = match inet::load(d, arg) {
				Ok(reg) => reg,
				Err(e) => return e,
			};
			let addr = u64::from_ne_bytes(reg[..8].try_into().unwrap());
			let entries = u32::from_ne_bytes(reg[8..12].try_into().unwrap());
			let bgid = u16::from_ne_bytes(reg[12..14].try_into().unwrap());
			let flags = u16::from_ne_bytes(reg[14..16].try_into().unwrap());
			if reg[16..].iter().any(|&b| b != 0) {
				return INVALID;
			}
			let mut groups = ring.groups.borrow_mut();
			if op == UNREGISTER_PBUF_RING {
				return if groups.remove(&bgid).is_some() {
					0
				} else {
					-(libc::ENOENT as i64)
				};
			}
			require!(d, flags == 0, "unsupported io_uring buffer ring flags {flags:#x}");
			if addr == 0 {
				return -(libc::EFAULT as i64);
			}
			if !addr.is_multiple_of(mem::PAGE) || !entries.is_power_of_two() || entries > MAX_ENTRIES {
				return INVALID;
			}
			let Some(bytes) = 16u64.checked_mul(u64::from(entries)) else {
				return -(libc::EFAULT as i64);
			};
			if let Err(e) = d.mem.access(addr, bytes, libc::PROT_READ | libc::PROT_WRITE) {
				return e;
			}
			if groups.contains_key(&bgid) {
				return -(libc::EEXIST as i64);
			}
			groups.insert(
				bgid,
				Group {
					addr,
					mask: (entries - 1) as u16,
					head: Cell::new(0),
				},
			);
			0
		}
		_ => d.unsupported(format_args!("unsupported io_uring_register opcode {op}")),
	}
}

#[cfg(test)]
mod test;
