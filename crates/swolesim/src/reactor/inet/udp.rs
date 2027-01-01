//! Datagram boundaries and Linux control messages. A GSO send stays together
//! only if the receiving socket enabled GRO before the packets arrived.
use super::{
	AGAIN, Dbt, INPUT, INVALID, IpAddr, Ipv4Addr, Ipv6Addr, Kind, LOOPBACK, Socket, State, Transfer, VecDeque, address,
	changed, load, name, store,
};

#[derive(Default)]
pub(super) struct Datagrams {
	pub(super) peer: Option<u16>,
	pub(super) queue: VecDeque<Packet>,
	used: usize,
}

pub(super) struct Packet {
	from: u16,
	bytes: Vec<u8>,
	stride: Option<u16>,
	tos: u8,
	time: u64,
}

impl Packet {
	fn cost(&self) -> usize {
		// Charge the UDP header even on empty sends. Simulator object layout
		// must never determine which datagrams fit.
		8 + self.bytes.len()
	}
}

impl Socket {
	pub(in super::super) fn transfer(&self, d: &mut Dbt, io: &Transfer, len: usize) -> i64 {
		if io.write {
			return self.send(d, io, len);
		}
		let mut state = self.state.borrow_mut();
		let State::Udp(udp) = &mut *state else { unreachable!() };
		let Some(packet) = udp.queue.front_mut() else {
			return AGAIN;
		};
		let size = packet.bytes.len();
		let copied = len.min(size);
		if let Err(e) = io.copy(d, &mut packet.bytes[..copied]) {
			return e;
		}
		if let Some((addr, len)) = io.name {
			let ret = name(d, addr, len, self.ip, packet.from);
			if ret < 0 {
				return ret;
			}
		}
		if io.message.is_some()
			&& let Err(e) = self.metadata(d, io, packet, copied < size)
		{
			return e;
		}
		if io.flags & libc::MSG_PEEK == 0 {
			udp.used -= packet.cost();
			udp.queue.pop_front();
		}
		if io.flags & libc::MSG_TRUNC != 0 {
			size as i64
		} else {
			copied as i64
		}
	}

	fn send(&self, d: &mut Dbt, io: &Transfer, len: usize) -> i64 {
		let port = if let Some((ptr, size)) = io.name {
			if d.mem.access(ptr, size, libc::PROT_READ).is_err() {
				return -(libc::EFAULT as i64);
			}
			let address = match address(d, ptr, size) {
				Ok(address) => address,
				Err(e) => return e,
			};
			match self.destination(d, address, -(libc::ENETUNREACH as i64)) {
				Ok(port) => port,
				Err(e) => return e,
			}
		} else if let Some(port) = self.peer() {
			port
		} else {
			return -(libc::EDESTADDRREQ as i64);
		};
		if port == 0 {
			return INVALID;
		}
		let (segment, tos) = match self.control(d, io.control) {
			Ok(values) => values,
			Err(e) => return e,
		};
		if len > if self.ip.is_ipv4() { 65507 } else { 65527 } {
			return -(libc::EMSGSIZE as i64);
		}
		if segment != 0 && len.div_ceil(segment as usize) > 64 {
			return INVALID;
		}
		let from = match self.local(d) {
			Ok(port) => port,
			Err(e) => return e,
		};
		// UDP can send without a listener. A connected receiver filters by source.
		let Some(target) = self.lookup(d, port) else {
			return len as i64;
		};
		let Kind::Inet(receiver) = &target.kind else {
			unreachable!()
		};
		if receiver.peer().is_some_and(|p| p != from) {
			return len as i64;
		}
		let mut bytes = vec![0; len];
		if let Err(e) = io.copy(d, &mut bytes) {
			return e;
		}
		let limit = receiver.option(libc::SOL_SOCKET, libc::SO_RCVBUF) as usize;
		let gro = receiver.option(libc::SOL_UDP, libc::UDP_GRO) != 0;
		let mut state = receiver.state.borrow_mut();
		let State::Udp(udp) = &mut *state else { unreachable!() };
		let mut enqueue = |bytes, stride| {
			let packet = Packet {
				from,
				bytes,
				stride,
				tos,
				time: d.clock,
			};
			if udp.used + packet.cost() <= limit || udp.queue.is_empty() {
				udp.used += packet.cost();
				udp.queue.push_back(packet);
			}
		};
		if segment == 0 || len <= segment as usize {
			enqueue(bytes, None);
		} else if gro {
			enqueue(bytes, Some(segment));
		} else {
			for chunk in bytes.chunks(segment as usize) {
				enqueue(chunk.to_vec(), None);
			}
		}
		drop(state);
		changed(d, INPUT, |file| std::ptr::eq(file, target.as_ref()));
		len as i64
	}

	fn control(&self, d: &Dbt, (mut ptr, mut len): (u64, usize)) -> Result<(u16, u8), i64> {
		let mut segment = self.option(libc::SOL_UDP, libc::UDP_SEGMENT) as u16;
		let mut tos = if self.ip.is_ipv4() {
			self.option(libc::IPPROTO_IP, libc::IP_TOS)
		} else {
			self.option(libc::IPPROTO_IPV6, libc::IPV6_TCLASS)
		} as u8;
		d.mem.access(ptr, len as u64, libc::PROT_READ)?;
		while len >= size_of::<libc::cmsghdr>() {
			// SAFETY: the full control range is in guest memory and at least one
			// header remains. Linux's cmsghdr contains only integers.
			let hdr = unsafe { (ptr as *const libc::cmsghdr).read_unaligned() };
			if !(size_of::<libc::cmsghdr>()..=len).contains(&hdr.cmsg_len) {
				return Err(INVALID);
			}
			let data = ptr + size_of::<libc::cmsghdr>() as u64;
			let size = hdr.cmsg_len - size_of::<libc::cmsghdr>();
			match (hdr.cmsg_level, hdr.cmsg_type, size) {
				(libc::SOL_UDP, libc::UDP_SEGMENT, 2) => segment = u16::from_ne_bytes(load(d, data)?),
				(libc::IPPROTO_IP, libc::IP_TOS, 1 | 4) | (libc::IPPROTO_IPV6, libc::IPV6_TCLASS, 4) => {
					tos = load::<1>(d, data)?[0]
				}
				(libc::IPPROTO_IP, libc::IP_PKTINFO, 12) => {
					let source = Ipv4Addr::from(load::<4>(d, data + 4)?);
					if !(source.is_unspecified() || source == Ipv4Addr::LOCALHOST) {
						d.refuse(format_args!("non-loopback socket address {source}"), LOOPBACK);
					}
				}
				(libc::IPPROTO_IPV6, libc::IPV6_PKTINFO, 20) => {
					let source = Ipv6Addr::from(load::<16>(d, data)?);
					if !(source.is_unspecified() || source == Ipv6Addr::LOCALHOST) {
						d.refuse(format_args!("non-loopback socket address {source}"), LOOPBACK);
					}
				}
				(libc::SOL_UDP, libc::UDP_SEGMENT, _)
				| (libc::IPPROTO_IP, libc::IP_TOS | libc::IP_PKTINFO, _)
				| (libc::IPPROTO_IPV6, libc::IPV6_TCLASS | libc::IPV6_PKTINFO, _) => return Err(INVALID),
				other => d.unsupported(format_args!("unsupported socket control {other:?}")),
			}
			let Some(step) = hdr.cmsg_len.checked_add(7).map(|n| n / 8 * 8) else {
				return Err(INVALID);
			};
			let step = step.min(len);
			ptr += step as u64;
			len -= step;
		}
		Ok((segment, tos))
	}

	fn metadata(&self, d: &mut Dbt, io: &Transfer, packet: &Packet, truncated: bool) -> Result<(), i64> {
		let (addr, room) = io.control;
		let mut flags = libc::MSG_TRUNC * i32::from(truncated);
		let mut used = 0;
		let mut push = |level: i32, kind: i32, data: &[u8]| -> Result<(), i64> {
			let space = room - used;
			let len = size_of::<libc::cmsghdr>() + data.len();
			if space < len {
				flags |= libc::MSG_CTRUNC;
				if space < size_of::<libc::cmsghdr>() {
					return Ok(());
				}
			}
			let Some(ptr) = addr.checked_add(used as u64) else {
				return Err(-(libc::EFAULT as i64));
			};
			let size = len.min(space);
			d.mem.access(ptr, size as u64, libc::PROT_WRITE)?;
			for (at, bytes) in [
				(ptr, size.to_ne_bytes().as_slice()),
				(ptr + 8, level.to_ne_bytes().as_slice()),
				(ptr + 12, kind.to_ne_bytes().as_slice()),
				(ptr + 16, &data[..size - 16]),
			] {
				if store(d, at, bytes) < 0 {
					return Err(-(libc::EFAULT as i64));
				}
			}
			used += len.next_multiple_of(8).min(space);
			Ok(())
		};
		if self.option(libc::SOL_SOCKET, libc::SO_TIMESTAMPNS) != 0 {
			let mut time = [0; 16];
			time[..8].copy_from_slice(&(packet.time / 1_000_000_000).to_ne_bytes());
			time[8..].copy_from_slice(&(packet.time % 1_000_000_000).to_ne_bytes());
			push(libc::SOL_SOCKET, libc::SCM_TIMESTAMPNS, &time)?;
		}
		if let Some(segment) = packet.stride {
			push(libc::SOL_UDP, libc::UDP_GRO, &i32::from(segment).to_ne_bytes())?;
		}
		match self.ip {
			IpAddr::V4(ip) => {
				if self.option(libc::IPPROTO_IP, libc::IP_PKTINFO) != 0 {
					let mut info = [0; 12];
					info[..4].copy_from_slice(&1i32.to_ne_bytes());
					info[4..8].copy_from_slice(&ip.octets());
					info[8..].copy_from_slice(&ip.octets());
					push(libc::IPPROTO_IP, libc::IP_PKTINFO, &info)?;
				}
				if self.option(libc::IPPROTO_IP, libc::IP_RECVTOS) != 0 {
					push(libc::IPPROTO_IP, libc::IP_TOS, &[packet.tos])?;
				}
			}
			IpAddr::V6(ip) => {
				if self.option(libc::IPPROTO_IPV6, libc::IPV6_RECVPKTINFO) != 0 {
					let mut info = [0; 20];
					info[..16].copy_from_slice(&ip.octets());
					info[16..].copy_from_slice(&1i32.to_ne_bytes());
					push(libc::IPPROTO_IPV6, libc::IPV6_PKTINFO, &info)?;
				}
				if self.option(libc::IPPROTO_IPV6, libc::IPV6_RECVTCLASS) != 0 {
					push(
						libc::IPPROTO_IPV6,
						libc::IPV6_TCLASS,
						&i32::from(packet.tos).to_ne_bytes(),
					)?;
				}
			}
		}
		io.received(d, flags, used)
	}
}
