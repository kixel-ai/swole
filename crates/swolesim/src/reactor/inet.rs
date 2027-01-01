//! Only one address per family exists in a guest. The reactor's open descriptions
//! are the port registry, so dup and last-close need no separate bind lifetime.
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::rc::{Rc, Weak};

use super::{AGAIN, Buffer, Dbt, File, INPUT, INVALID, Kind, OUTPUT, RDHUP, Stream, Transfer, changed};

mod udp;
use crate::LOOPBACK;
use udp::Datagrams;

type Options = BTreeMap<(i32, i32), i32>;

pub(super) struct Socket {
	ip: IpAddr,
	port: Cell<Option<u16>>,
	state: RefCell<State>,
	options: RefCell<Options>,
}

enum State {
	Tcp,
	Listening {
		backlog: usize,
		pending: VecDeque<Connection>,
	},
	Connected(Connection),
	Udp(Datagrams),
}

struct Connection {
	peer: u16,
	stream: Stream,
}

pub(super) fn socket(d: &mut Dbt, [domain, flags, protocol, ..]: [u64; 6]) -> i64 {
	let ip = match domain as i32 {
		libc::AF_INET => Ipv4Addr::LOCALHOST.into(),
		libc::AF_INET6 => Ipv6Addr::LOCALHOST.into(),
		_ => unreachable!(),
	};
	let flags = flags as i32;
	let state = match (flags & !(libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC), protocol as i32) {
		(libc::SOCK_STREAM, 0 | libc::IPPROTO_TCP) => State::Tcp,
		(libc::SOCK_DGRAM, 0 | libc::IPPROTO_UDP) => State::Udp(Datagrams::default()),
		_ => d.unsupported(format_args!(
			"unsupported internet socket flags {flags} protocol {protocol}"
		)),
	};
	d.reactor.open(
		Kind::Inet(Socket {
			ip,
			port: Cell::new(None),
			state: RefCell::new(state),
			options: RefCell::default(),
		}),
		flags,
	) as i64
}

pub(super) fn load<const N: usize>(d: &Dbt, addr: u64) -> Result<[u8; N], i64> {
	d.mem.access(addr, N as u64, libc::PROT_READ)?;
	// SAFETY: a checked guest range. Every byte pattern is valid and alignment is one.
	Ok(unsafe { (addr as *const [u8; N]).read() })
}

pub(super) fn store(d: &mut Dbt, addr: u64, bytes: &[u8]) -> i64 {
	if bytes.is_empty() {
		return 0;
	}
	if d.prepare_output(addr, bytes.len() as u64).is_err() {
		return -(libc::EFAULT as i64);
	}
	// SAFETY: checked guest output, disjoint from simulator-owned bytes.
	unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), addr as *mut u8, bytes.len()) };
	0
}

pub(super) fn address(d: &Dbt, addr: u64, size: u64) -> Result<SocketAddr, i64> {
	require!(d, size >= 2, "short socket address");
	d.mem.access(addr, size, libc::PROT_READ)?;
	let family = u16::from_ne_bytes(load(d, addr)?);
	let ip = match family as i32 {
		libc::AF_INET if size >= 16 => IpAddr::V4(Ipv4Addr::from(load::<4>(d, addr + 4)?)),
		libc::AF_INET6 if size >= 24 => IpAddr::V6(Ipv6Addr::from(load::<16>(d, addr + 8)?)),
		_ => d.unsupported(format_args!(
			"unsupported socket address family {family} or size {size}"
		)),
	};
	let ip = match ip {
		IpAddr::V4(Ipv4Addr::UNSPECIFIED) => Ipv4Addr::LOCALHOST.into(),
		IpAddr::V6(Ipv6Addr::UNSPECIFIED) => Ipv6Addr::LOCALHOST.into(),
		ip => ip,
	};
	if !(ip == Ipv4Addr::LOCALHOST || ip == Ipv6Addr::LOCALHOST || mapped(ip)) {
		d.refuse(format_args!("non-loopback socket address {ip}"), LOOPBACK);
	}
	Ok(SocketAddr::new(ip, u16::from_be_bytes(load(d, addr + 2)?)))
}

/// Whether `ip` is IPv4's loopback address as an IPv6 socket names it.
fn mapped(ip: IpAddr) -> bool {
	matches!(ip, IpAddr::V6(v6) if v6.to_ipv4_mapped() == Some(Ipv4Addr::LOCALHOST))
}

fn sized(d: &mut Dbt, addr: u64, len: u64, bytes: &[u8]) -> i64 {
	let max = match validate_socklen(d, len) {
		Ok(max) => max,
		Err(e) => return e,
	};
	let max = max as usize;
	let ret = store(d, addr, &bytes[..max.min(bytes.len())]);
	if ret < 0 { return ret; }
	let ret = store(d, len, &(bytes.len() as u32).to_ne_bytes());
	if ret < 0 { return ret; }
	0
}

fn validate_socklen(d: &Dbt, len: u64) -> Result<u32, i64> {
	d.mem.access(len, 4, libc::PROT_READ)?;
	// SAFETY: the length word was checked readable above.
	let max = unsafe { (len as *const u32).read_unaligned() };
	(max <= i32::MAX as u32).then_some(max).ok_or(-(libc::EINVAL as i64))
}

fn name(d: &mut Dbt, addr: u64, len: u64, ip: IpAddr, port: u16) -> i64 {
	let mut bytes = [0; 28];
	bytes[2..4].copy_from_slice(&port.to_be_bytes());
	let (family, size) = match ip {
		IpAddr::V4(ip) => {
			bytes[4..8].copy_from_slice(&ip.octets());
			(libc::AF_INET, 16)
		}
		IpAddr::V6(ip) => {
			bytes[8..24].copy_from_slice(&ip.octets());
			(libc::AF_INET6, 28)
		}
	};
	bytes[..2].copy_from_slice(&(family as u16).to_ne_bytes());
	sized(d, addr, len, &bytes[..size])
}

impl Socket {
	pub(super) fn stream(&self) -> Option<Stream> {
		match &*self.state.borrow() {
			State::Connected(c) => Some(c.stream.clone()),
			_ => None,
		}
	}

	pub(super) fn peers(&self) -> Vec<Weak<Buffer>> {
		match &*self.state.borrow() {
			State::Connected(c) => vec![c.stream.tx.clone()],
			State::Listening { pending, .. } => pending.iter().map(|c| c.stream.tx.clone()).collect(),
			_ => Vec::new(),
		}
	}

	/// The port of `dest`, on this socket's one address. An IPv6-only socket takes no IPv4 peer,
	/// failing with `unreachable`, and a dual-stack one's IPv4 peers are not emulated.
	pub(super) fn destination(&self, d: &Dbt, dest: SocketAddr, unreachable: i64) -> Result<u16, i64> {
		if mapped(dest.ip()) && self.ip.is_ipv6() {
			require!(
				d,
				self.option(libc::IPPROTO_IPV6, libc::IPV6_V6ONLY) != 0,
				"unsupported v4-mapped socket address on a dual-stack socket"
			);
			return Err(unreachable);
		}
		if dest.ip() != self.ip {
			return Err(-(libc::EAFNOSUPPORT as i64));
		}
		Ok(dest.port())
	}

	pub(super) fn ready(&self) -> u32 {
		match &*self.state.borrow() {
			State::Tcp => OUTPUT | super::HUP,
			State::Listening { pending, .. } => INPUT * u32::from(!pending.is_empty()),
			State::Connected(c) => c.stream.ready(),
			State::Udp(udp) => OUTPUT | (INPUT * u32::from(!udp.queue.is_empty())),
		}
	}

	pub(super) fn datagram(&self) -> bool {
		matches!(&*self.state.borrow(), State::Udp(_))
	}

	fn peer(&self) -> Option<u16> {
		match &*self.state.borrow() {
			State::Connected(c) => Some(c.peer),
			State::Udp(udp) => udp.peer,
			_ => None,
		}
	}

	fn lookup(&self, d: &Dbt, port: u16) -> Option<Rc<File>> {
		let udp = self.datagram();
		d.reactor.files.values().find_map(|desc| {
			let Kind::Inet(other) = &desc.file.kind else {
				return None;
			};
			(other.ip == self.ip
				&& other.port.get() == Some(port)
				&& other.datagram() == udp
				&& !matches!(&*other.state.borrow(), State::Connected(_)))
			.then(|| desc.file.clone())
		})
	}

	fn bind(&self, d: &Dbt, port: u16) -> Result<u16, i64> {
		if self.port.get().is_some() {
			return Err(INVALID);
		}
		let udp = self.datagram();
		let reuse = self.option(libc::SOL_SOCKET, libc::SO_REUSEADDR) != 0
			|| self.option(libc::SOL_SOCKET, libc::SO_REUSEPORT) != 0;
	let occupied: BTreeSet<_> = d
			.reactor
			.files
			.values()
			.filter_map(|desc| {
				let Kind::Inet(other) = &desc.file.kind else {
					return None;
				};
				(other.ip == self.ip
					&& other.datagram() == udp
					&& !(port != 0 && reuse && matches!(&*other.state.borrow(), State::Connected(_))))
					.then(|| other.port.get())
					.flatten()
			})
			.collect();
		let port = if port == 0 {
			(32768..=60999)
				.find(|p| !occupied.contains(p))
				.ok_or(-(libc::EADDRINUSE as i64))?
		} else if occupied.contains(&port) {
			return Err(-(libc::EADDRINUSE as i64));
		} else {
			port
		};
		self.port.set(Some(port));
		Ok(port)
	}

	fn local(&self, d: &Dbt) -> Result<u16, i64> {
		self.port.get().map_or_else(|| self.bind(d, 0), Ok)
	}

	fn connect(&self, d: &mut Dbt, file: &File, port: u16) -> i64 {
		let local = match self.local(d) {
			Ok(port) => port,
			Err(e) => return e,
		};
		match &mut *self.state.borrow_mut() {
			State::Udp(udp) => {
				udp.peer = Some(port);
				return 0;
			}
			State::Tcp => {}
			_ => return -(libc::EISCONN as i64),
		}
		let Some(listener) = self.lookup(d, port) else {
			return -(libc::ECONNREFUSED as i64);
		};
		let Kind::Inet(server) = &listener.kind else {
			unreachable!()
		};
		{
			let mut state = server.state.borrow_mut();
			let State::Listening { pending, backlog } = &mut *state else {
				return -(libc::ECONNREFUSED as i64);
			};
			// Linux admits one past the requested backlog. Keep nonblocking
			// handshakes in the same bounded queue instead of simulating SYN retries.
			if pending.len() > *backlog && !file.nonblock.get() {
				return AGAIN;
			}
			require!(
				d,
				pending.len() <= libc::SOMAXCONN as usize,
				"unsupported TCP listen queue overflow"
			);
			let [client, accepted] = Stream::pair();
			pending.push_back(Connection {
				peer: local,
				stream: accepted,
			});
			self.state.replace(State::Connected(Connection {
				peer: port,
				stream: client,
			}));
		}
		changed(d, INPUT, |f| std::ptr::eq(f, listener.as_ref()));
		changed(d, OUTPUT, |f| std::ptr::eq(f, file));
		if file.nonblock.get() {
			-(libc::EINPROGRESS as i64)
		} else {
			0
		}
	}

	fn accept(&self, d: &mut Dbt, addr: u64, len: u64, flags: i32) -> i64 {
		if flags & !(libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC) != 0 {
			return INVALID;
		}
		let mut state = self.state.borrow_mut();
		let State::Listening { pending, .. } = &mut *state else {
			return INVALID;
		};
		let Some(c) = pending.front() else { return AGAIN };
		if addr != 0 {
			let e = name(d, addr, len, self.ip, c.peer);
			if e < 0 {
				return e;
			}
		}
		let c = pending.pop_front().expect("pending connection checked above");
		super::wake(d);
		d.reactor.open(
			Kind::Inet(Socket {
				ip: self.ip,
				port: self.port.clone(),
				state: RefCell::new(State::Connected(c)),
				options: self.options.clone(),
			}),
			flags,
		) as i64
	}

	fn option(&self, level: i32, option: i32) -> i32 {
		self.options
			.borrow()
			.get(&(level, option))
			.copied()
			.unwrap_or(match (level, option) {
				(libc::SOL_SOCKET, libc::SO_RCVBUF | libc::SO_SNDBUF) => 212992,
				_ => 0,
			})
	}

	fn sockopt(&self, d: &mut Dbt, set: bool, [_, level, option, addr, len, ..]: [u64; 6]) -> i64 {
		let key = (level as i32, option as i32);
		let value = match key {
			(libc::IPPROTO_TCP, libc::TCP_INFO) if !set && !self.datagram() => {
				// Return Linux's original tcp_info prefix. Delivery is immediate, so
				// RTT and unacked bytes are zero. The send window is the pipe capacity.
				use std::mem::offset_of;
				let mut info = [0; offset_of!(libc::tcp_info, tcpi_total_retrans) + 4];
				info[0] = match &*self.state.borrow() {
					State::Tcp => 7,                                                                      // TCP_CLOSE
					State::Listening { .. } => 10,                                                        // TCP_LISTEN
					State::Connected(c) if c.stream.rx.eof.get() || c.stream.tx.upgrade().is_none() => 8, // TCP_CLOSE_WAIT
					State::Connected(_) => 1,                                                             // TCP_ESTABLISHED
					State::Udp(_) => unreachable!(),
				};
				let mss = offset_of!(libc::tcp_info, tcpi_snd_mss);
				let window = offset_of!(libc::tcp_info, tcpi_snd_cwnd);
				info[mss..mss + 4].copy_from_slice(&(super::CAPACITY as u32 / 2).to_ne_bytes());
				info[window..window + 4].copy_from_slice(&2u32.to_ne_bytes());
				return sized(d, addr, len, &info);
			}
			(libc::SOL_SOCKET, libc::SO_ERROR) if !set => 0,
			(libc::SOL_SOCKET, libc::SO_TYPE) if !set => {
				if self.datagram() {
					libc::SOCK_DGRAM
				} else {
					libc::SOCK_STREAM
				}
			}
			(
				libc::SOL_SOCKET,
				libc::SO_REUSEADDR
				| libc::SO_REUSEPORT
				| libc::SO_KEEPALIVE
				| libc::SO_RCVBUF
				| libc::SO_SNDBUF
				| libc::SO_TIMESTAMPNS,
			)
			| (libc::IPPROTO_IP, libc::IP_MTU_DISCOVER | libc::IP_PKTINFO | libc::IP_RECVTOS | libc::IP_TOS)
			| (
				libc::IPPROTO_IPV6,
				libc::IPV6_V6ONLY
				| libc::IPV6_MTU_DISCOVER
				| libc::IPV6_DONTFRAG
				| libc::IPV6_RECVPKTINFO
				| libc::IPV6_RECVTCLASS
				| libc::IPV6_TCLASS,
			)
			| (
				libc::IPPROTO_TCP,
				libc::TCP_NODELAY
				| libc::TCP_NOTSENT_LOWAT
				| libc::TCP_KEEPIDLE
				| libc::TCP_KEEPINTVL
				| libc::TCP_KEEPCNT
				| libc::TCP_USER_TIMEOUT,
			)
			| (libc::SOL_UDP, libc::UDP_GRO | libc::UDP_SEGMENT) => self.option(key.0, key.1),
			_ => d.unsupported(format_args!("unsupported socket option {level}/{option}")),
		};
		if set {
			if len < 4 && !(key == (libc::IPPROTO_IP, libc::IP_TOS) && len == 1) {
				return INVALID;
			}
			let value = if key == (libc::IPPROTO_IP, libc::IP_TOS) && len == 1 {
				i32::from(match load::<1>(d, addr) {
					Ok(value) => value[0],
					Err(e) => return e,
				})
			} else {
				match load(d, addr) {
					Ok(value) => i32::from_ne_bytes(value),
					Err(e) => return e,
				}
			};
			let value = match key {
				(libc::SOL_SOCKET, libc::SO_RCVBUF | libc::SO_SNDBUF) => value.saturating_mul(2).max(2304),
				(libc::SOL_UDP, libc::UDP_SEGMENT) if u16::try_from(value).is_err() => return INVALID,
				_ => value,
			};
			self.options.borrow_mut().insert(key, value);
		} else {
			return sized(d, addr, len, &value.to_ne_bytes());
		}
		0
	}
}

pub(super) fn syscall(d: &mut Dbt, file: &File, nr: i64, a: [u64; 6]) -> i64 {
	let Kind::Inet(socket) = &file.kind else {
		d.unsupported(format_args!("unsupported reactor socket syscall {nr}"))
	};
	match nr {
		libc::SYS_bind | libc::SYS_connect => {
			let bind = nr == libc::SYS_bind;
			let unreachable = if bind { INVALID } else { -(libc::ENETUNREACH as i64) };
			if d.mem.access(a[1], a[2], libc::PROT_READ).is_err() {
				return -(libc::EFAULT as i64);
			}
			let address = match address(d, a[1], a[2]) {
				Ok(address) => address,
				Err(e) => return e,
			};
			let port = match socket.destination(d, address, unreachable) {
				Ok(port) => port,
				Err(e) => return e,
			};
			if bind {
				socket.bind(d, port).map_or_else(|e| e, |_| 0)
			} else {
				socket.connect(d, file, port)
			}
		}
		libc::SYS_listen => {
			if socket.port.get().is_none() {
				d.unsupported(format_args!("unsupported listen without a loopback bind"));
			}
			let backlog = (a[1] as u32).min(libc::SOMAXCONN as u32) as usize;
			let mut state = socket.state.borrow_mut();
			match &mut *state {
				State::Tcp => {
					*state = State::Listening {
						backlog,
						pending: VecDeque::new(),
					}
				}
				State::Listening { backlog: old, .. } => *old = backlog,
				_ => return INVALID,
			}
			0
		}
		libc::SYS_accept | libc::SYS_accept4 => {
			socket.accept(d, a[1], a[2], if nr == libc::SYS_accept4 { a[3] as i32 } else { 0 })
		}
		libc::SYS_getsockname | libc::SYS_getpeername => {
			let (ip, port) = if nr == libc::SYS_getpeername {
				let Some(port) = socket.peer() else {
					return -(libc::ENOTCONN as i64);
				};
				(socket.ip, port)
			} else if let Some(port) = socket.port.get() {
				(socket.ip, port)
			} else if socket.ip.is_ipv4() {
				(Ipv4Addr::UNSPECIFIED.into(), 0)
			} else {
				(Ipv6Addr::UNSPECIFIED.into(), 0)
			};
			name(d, a[1], a[2], ip, port)
		}
		libc::SYS_getsockopt | libc::SYS_setsockopt => socket.sockopt(d, nr == libc::SYS_setsockopt, a),
		libc::SYS_shutdown => {
			let Some(stream) = socket.stream() else {
				return -(libc::ENOTCONN as i64);
			};
			let how = a[1] as i32;
			if !(libc::SHUT_RD..=libc::SHUT_RDWR).contains(&how) {
				return INVALID;
			}
			if how != libc::SHUT_WR {
				stream.rx.read_closed.set(true);
				changed(d, INPUT | RDHUP, |f| std::ptr::eq(f, file));
			}
			if how != libc::SHUT_RD
				&& let Some(peer) = stream.tx.upgrade()
			{
				peer.eof.set(true);
				drop(peer);
				changed(d, INPUT | RDHUP, |f| {
					f.stream().is_some_and(|s| stream.tx.ptr_eq(&Rc::downgrade(&s.rx)))
				});
			}
			0
		}
		_ => unreachable!(),
	}
}

// A blocking recvmmsg may sleep again after copying part of the batch.
// Keep the cursor across wakes so no message is replayed or overwritten.
pub(super) struct Batch {
	call: i64,
	ptr: u64,
	count: u32,
	pub(super) flags: i32,
	pub(super) done: u32,
}

impl Batch {
	pub(super) fn new(d: &Dbt, nr: i64, a: [u64; 6]) -> Self {
		let send = nr == libc::SYS_sendmmsg;
		require!(d, send || a[4] == 0, "unsupported recvmmsg timeout");
		Self {
			call: if send { libc::SYS_sendmsg } else { libc::SYS_recvmsg },
			ptr: a[1],
			count: (a[2] as u32).min(libc::UIO_MAXIOV as u32),
			flags: a[3] as i32,
			done: 0,
		}
	}

	pub(super) fn run(&mut self, d: &mut Dbt, s: &mut super::State, file: &File) -> i64 {
		require!(d, matches!(file.kind, Kind::Inet(_)), "unsupported batch descriptor");
		let flags = self.flags & !libc::MSG_WAITFORONE;
		while self.done < self.count {
			let Some(ptr) = self.ptr.checked_add(self.done as u64 * size_of::<libc::mmsghdr>() as u64) else {
				return if self.done == 0 { -(libc::EFAULT as i64) } else { self.done as i64 };
			};
			if let Err(e) = super::validate_transfer(d, self.call, [0, ptr, flags as u64, 0, 0, 0]) {
				return if self.done == 0 { e } else { self.done as i64 };
			}
			let io = match Transfer::new(d, self.call, [0, ptr, flags as u64, 0, 0, 0], true) {
				Ok(io) => io,
				Err(e) => return if self.done == 0 { e } else { self.done as i64 },
			};
			let ret = io.run(d, &mut s.pending, file);
			if ret < 0 {
				let block = !file.nonblock.get() && self.flags & (libc::MSG_DONTWAIT | libc::MSG_WAITFORONE) == 0;
				if self.done == 0 || (ret == AGAIN && block) {
					return ret;
				}
				break;
			}
			if store(
				d,
				ptr + std::mem::offset_of!(libc::mmsghdr, msg_len) as u64,
				&(ret as u32).to_ne_bytes(),
			) < 0 {
				return if self.done == 0 { -(libc::EFAULT as i64) } else { self.done as i64 };
			}
			self.done += 1;
		}
		self.done as i64
	}
}


#[cfg(test)]
mod test {
	use super::*;
	use crate::{Cpuid, process::Launch, reactor::Reactor, state};

	fn dbt(code: &mut [u8]) -> Dbt {
		Dbt::new(
			Cpuid::default(),
			Launch::new(None, None, String::new(), false),
			code.as_mut_ptr() as u64,
		)
	}

	#[test]
	fn tcp_rebind_with_reuseaddr_ignores_a_connected_socket() {
		let mut code = memmap2::MmapMut::map_anon(state::CODE_SIZE as usize).unwrap();
		let mut d = dbt(&mut code);
		let listener_fd = socket(&mut d, [libc::AF_INET as u64, libc::SOCK_STREAM as u64, 0, 0, 0, 0]);
		let listener_file = Reactor::get(&d, listener_fd as i32).unwrap().file.clone();
		let Kind::Inet(listener) = &listener_file.kind else { unreachable!() };
		listener.options.borrow_mut().insert((libc::SOL_SOCKET, libc::SO_REUSEADDR), 1);
		let port = 45_678;
		assert_eq!(listener.bind(&d, port), Ok(port));
		*listener.state.borrow_mut() = State::Listening {
			backlog: 1,
			pending: VecDeque::new(),
		};

		let client_fd = socket(&mut d, [libc::AF_INET as u64, libc::SOCK_STREAM as u64, 0, 0, 0, 0]);
		let client_file = Reactor::get(&d, client_fd as i32).unwrap().file.clone();
		let Kind::Inet(client) = &client_file.kind else { unreachable!() };
		assert_eq!(client.connect(&mut d, &client_file, port), 0);
		let accepted_fd = listener.accept(&mut d, 0, 0, 0);
		assert!(accepted_fd >= 0);

		// The listener is gone, but its accepted connection still owns the port.
		d.reactor.files.remove(&(listener_fd as i32));
		let replacement_fd = socket(&mut d, [libc::AF_INET as u64, libc::SOCK_STREAM as u64, 0, 0, 0, 0]);
		let replacement_file = Reactor::get(&d, replacement_fd as i32).unwrap().file.clone();
		let Kind::Inet(replacement) = &replacement_file.kind else { unreachable!() };
		replacement
			.options
			.borrow_mut()
			.insert((libc::SOL_SOCKET, libc::SO_REUSEADDR), 1);
		assert_eq!(replacement.bind(&d, port), Ok(port));

		let _ = d.reactor.files.remove(&(client_fd as i32));
		let _ = d.reactor.files.remove(&(accepted_fd as i32));
		let _ = d.reactor.files.remove(&(replacement_fd as i32));
	}
}

