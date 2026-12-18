//! Exercised both on Linux directly and as measured calls in a scratch harness.
use std::io::{IoSlice, IoSliceMut, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::time::Duration;
use tokio::runtime::{Builder, Runtime};

pub(super) fn current_runtime() -> Runtime {
	Builder::new_current_thread().enable_all().build().unwrap()
}

pub(super) fn current(rt: &Runtime) {
	rt.block_on(async {
		let (tx, rx) = tokio::sync::oneshot::channel();
		tokio::spawn(async move {
			tokio::time::sleep(Duration::from_millis(2)).await;
			tx.send(42).unwrap();
		});
		assert_eq!(rx.await.unwrap(), 42);
	});
}

pub(super) fn workers_runtime() -> Runtime {
	Builder::new_multi_thread()
		.worker_threads(2)
		.enable_all()
		.build()
		.unwrap()
}

pub(super) fn workers(rt: &Runtime) {
	rt.block_on(async {
		let (tx, rx) = tokio::sync::oneshot::channel();
		let (started, waiting) = tokio::sync::oneshot::channel();
		let peer = tokio::spawn(async move {
			tokio::time::timeout(Duration::from_secs(60), async {
				started.send(()).unwrap();
				rx.await
			})
			.await
			.unwrap()
			.unwrap()
		});
		waiting.await.unwrap();
		tokio::time::sleep(Duration::from_millis(2)).await;
		tx.send(42).unwrap();
		assert_eq!(peer.await.unwrap(), 42);
	});
}

pub(super) fn readiness() {
	let (mut a, b) = UnixStream::pair().unwrap();
	let mut reader = b.try_clone().unwrap();
	b.set_nonblocking(true).unwrap();
	let mut bytes = [0; 4];
	assert_eq!(
		reader.read(&mut bytes).unwrap_err().kind(),
		std::io::ErrorKind::WouldBlock
	);
	// SAFETY: all descriptors stay open until closed below and event holds one entry.
	unsafe {
		let ep = libc::epoll_create1(libc::EPOLL_CLOEXEC);
		assert!(ep >= 0);
		let mut event = libc::epoll_event {
			events: (libc::EPOLLIN | libc::EPOLLET) as u32,
			u64: 17,
		};
		assert_eq!(libc::epoll_ctl(ep, libc::EPOLL_CTL_ADD, b.as_raw_fd(), &mut event), 0);
		drop(b);
		assert_eq!(
			a.write_vectored(&[IoSlice::new(b"ab"), IoSlice::new(b"cd")]).unwrap(),
			4
		);
		assert_eq!(libc::epoll_wait(ep, &mut event, 1, 0), 1);
		assert_eq!({ event.u64 }, 17);
		assert_eq!(libc::epoll_wait(ep, &mut event, 1, 0), 0);
		let (left, right) = bytes.split_at_mut(2);
		assert_eq!(
			reader
				.read_vectored(&mut [IoSliceMut::new(left), IoSliceMut::new(right)])
				.unwrap(),
			4
		);
		assert_eq!(&bytes, b"abcd");
		a.write_all(b"ok").unwrap();
		assert_eq!(libc::epoll_wait(ep, &mut event, 1, 0), 1);
		reader.read_exact(&mut bytes[..2]).unwrap();
		assert_eq!(&bytes[..2], b"ok");
		drop(a);
		// Natively, a test spawning a process beside this one holds a copy of `a` until its
		// child execs, so the hang-up is an event to wait for, not one already raised.
		assert_eq!(libc::epoll_wait(ep, &mut event, 1, 60_000), 1);
		assert_ne!(event.events & libc::EPOLLHUP as u32, 0);
		assert_eq!(reader.read(&mut bytes).unwrap(), 0);
		assert_eq!(libc::close(ep), 0);
	}
}

pub(super) fn counter() {
	// SAFETY: all descriptors are live, the counter and event are full-size outputs.
	unsafe {
		let ep = libc::epoll_create1(0);
		let fd = libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC);
		let dup = libc::fcntl(fd, libc::F_DUPFD, 0);
		assert_eq!(libc::fcntl(dup, libc::F_GETFD), 0);
		assert_eq!(libc::fcntl(dup, libc::F_SETFD, libc::FD_CLOEXEC), 0);
		assert_eq!(libc::fcntl(dup, libc::F_GETFD), libc::FD_CLOEXEC);
		assert_eq!(libc::fcntl(dup, libc::F_SETFL, 0), 0);
		assert_eq!(libc::fcntl(fd, libc::F_GETFL), libc::O_RDWR);
		let mut event = libc::epoll_event {
			events: (libc::EPOLLIN | libc::EPOLLET) as u32,
			u64: 17,
		};
		assert_eq!(libc::epoll_ctl(ep, libc::EPOLL_CTL_ADD, fd, &mut event), 0);
		for _ in 0..2 {
			assert_eq!(libc::eventfd_write(dup, 3), 0);
			assert_eq!(libc::epoll_wait(ep, &mut event, 1, 0), 1);
			assert_eq!(libc::epoll_wait(ep, &mut event, 1, 0), 0);
		}
		event.events = libc::EPOLLIN as u32;
		assert_eq!(libc::epoll_ctl(ep, libc::EPOLL_CTL_MOD, fd, &mut event), 0);
		assert_eq!(libc::epoll_wait(ep, &mut event, 1, 0), 1);
		let mut count = 0;
		assert_eq!(libc::eventfd_read(fd, &mut count), 0);
		assert_eq!(count, 6);
		assert_eq!(libc::epoll_wait(ep, &mut event, 1, 0), 0);
		assert_eq!(libc::epoll_ctl(ep, libc::EPOLL_CTL_DEL, fd, std::ptr::null_mut()), 0);
		for fd in [dup, fd, ep] {
			assert_eq!(libc::close(fd), 0);
		}
	}
}

pub(super) fn replacement() {
	// SAFETY: each replacement targets a descriptor owned here. The pair and event
	// buffers hold the full syscall outputs and we close each number once.
	unsafe {
		let ep = libc::epoll_create1(libc::EPOLL_CLOEXEC);
		let host = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0);
		let counter = libc::eventfd(5, libc::EFD_CLOEXEC);
		let mut pair = [-1; 2];
		assert_eq!(
			libc::socketpair(
				libc::AF_UNIX,
				libc::SOCK_STREAM | libc::SOCK_CLOEXEC,
				0,
				pair.as_mut_ptr()
			),
			0
		);
		let [a, b] = pair;
		let mut event = libc::epoll_event {
			events: libc::EPOLLIN as u32,
			u64: 17,
		};
		assert_eq!(libc::epoll_ctl(ep, libc::EPOLL_CTL_ADD, b, &mut event), 0);
		assert_eq!(libc::dup2(ep, ep), ep);
		assert_eq!(libc::fcntl(ep, libc::F_GETFD), libc::FD_CLOEXEC);
		assert_eq!(libc::dup3(host, a, libc::O_CLOEXEC), a);
		assert_eq!(libc::dup2(ep, host), host);
		assert_eq!(libc::close(ep), 0);
		assert_eq!(libc::fcntl(host, libc::F_GETFD), 0);
		// As in readiness(), a concurrent fork can hold the replaced endpoint until exec.
		assert_eq!(libc::epoll_wait(host, &mut event, 1, 60_000), 1);
		assert_ne!(event.events & libc::EPOLLHUP as u32, 0);

		assert_eq!(libc::dup3(counter, a, libc::O_CLOEXEC), a);
		assert_eq!(libc::fcntl(a, libc::F_GETFD), libc::FD_CLOEXEC);
		assert_eq!(libc::dup2(b, counter), counter);
		assert_eq!(libc::close(b), 0);
		assert_eq!(libc::dup2(-1, a), -1);
		let mut count = 0;
		assert_eq!(libc::eventfd_read(a, &mut count), 0);
		assert_eq!(count, 5);
		assert_eq!(libc::read(counter, (&raw mut count).cast(), 8), 0);
		for fd in [host, counter, a] {
			assert_eq!(libc::close(fd), 0);
		}
	}
}

/// Setup's host descriptor flags and filesystem, and an inotify watch on the running binary,
/// returning an epoll instance waiting on the inotify descriptor, and that descriptor.
pub(super) fn descriptors() -> [i32; 2] {
	use std::os::unix::ffi::OsStrExt as _;
	let exe = std::env::current_exe().unwrap();
	let path = std::ffi::CString::new(exe.as_os_str().as_bytes()).unwrap();
	let file = std::fs::File::open(&exe).unwrap();
	let fd = file.as_raw_fd();
	// SAFETY: every descriptor is live, and each statfs output is a full structure.
	unsafe {
		assert_eq!(libc::fcntl(fd, libc::F_GETFL) & libc::O_ACCMODE, libc::O_RDONLY);
		assert_eq!(libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK), 0);
		assert_ne!(libc::fcntl(fd, libc::F_GETFL) & libc::O_NONBLOCK, 0);
		for flags in [0, libc::FD_CLOEXEC] {
			assert_eq!(libc::fcntl(fd, libc::F_SETFD, flags), 0);
			assert_eq!(libc::fcntl(fd, libc::F_GETFD), flags);
		}
		let mut named: libc::statfs = std::mem::zeroed();
		let mut held: libc::statfs = std::mem::zeroed();
		assert_eq!(libc::statfs(path.as_ptr(), &mut named), 0);
		assert_eq!(libc::fstatfs(fd, &mut held), 0);
		assert_ne!(named.f_type, 0);
		assert_eq!(named.f_type, held.f_type);
		let filesystems = std::fs::read_to_string("/proc/filesystems").unwrap();
		assert!(filesystems.lines().any(|line| line == "nodev\tproc"), "{filesystems}");

		let inotify = libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC);
		assert!(inotify >= 0);
		assert_eq!(libc::fcntl(inotify, libc::F_GETFD), libc::FD_CLOEXEC);
		assert_eq!(libc::fcntl(inotify, libc::F_GETFL), libc::O_RDONLY | libc::O_NONBLOCK);
		let first = libc::inotify_add_watch(inotify, path.as_ptr(), libc::IN_MODIFY);
		assert!(first > 0);
		// One file shares one watch, however it is named.
		assert_eq!(libc::inotify_add_watch(inotify, path.as_ptr(), libc::IN_ATTRIB), first);
		for missing in [c"/nonexistent/swolesim-inotify", c""] {
			assert_eq!(libc::inotify_add_watch(inotify, missing.as_ptr(), libc::IN_MODIFY), -1);
			assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(libc::ENOENT));
		}
		assert_eq!(
			libc::inotify_add_watch(inotify, path.as_ptr(), libc::IN_MODIFY | libc::IN_ONLYDIR),
			-1
		);
		assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(libc::ENOTDIR));
		assert_eq!(libc::inotify_rm_watch(inotify, first), 0);
		assert_eq!(libc::inotify_rm_watch(inotify, first), -1);
		assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(libc::EINVAL));
		// A removed watch's number is never reused.
		let second = libc::inotify_add_watch(inotify, path.as_ptr(), libc::IN_MODIFY);
		assert!(second > first);

		let ep = libc::epoll_create1(libc::EPOLL_CLOEXEC);
		let mut event = libc::epoll_event {
			events: libc::EPOLLIN as u32,
			u64: 5,
		};
		assert_eq!(libc::epoll_ctl(ep, libc::EPOLL_CTL_ADD, inotify, &mut event), 0);
		// The removal's own event, which a buffer too short for it cannot take.
		assert_eq!(libc::epoll_wait(ep, &mut event, 1, 0), 1);
		assert_eq!({ event.u64 }, 5);
		let mut removal: libc::inotify_event = std::mem::zeroed();
		assert_eq!(libc::read(inotify, (&raw mut removal).cast(), 8), -1);
		assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(libc::EINVAL));
		let size = size_of::<libc::inotify_event>();
		assert_eq!(libc::read(inotify, (&raw mut removal).cast(), size), size as isize);
		assert_eq!((removal.wd, removal.mask, removal.len), (first, libc::IN_IGNORED, 0));
		[ep, inotify]
	}
}

/// No watch fires: the inotify descriptor never polls ready and has no event to read.
pub(super) fn quiet([ep, inotify]: [i32; 2]) {
	let mut buffer = [0u8; 4096];
	// SAFETY: both descriptors are live, with room for one event and the read's buffer.
	unsafe {
		let mut event: libc::epoll_event = std::mem::zeroed();
		assert_eq!(libc::epoll_wait(ep, &mut event, 1, 0), 0);
		assert_eq!(libc::read(inotify, buffer.as_mut_ptr().cast(), buffer.len()), -1);
		assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(libc::EAGAIN));
	}
}

pub(super) fn loopback(rt: &Runtime) {
	v6_only();
	use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, UdpSocket};
	use tokio::io::{AsyncReadExt, AsyncWriteExt};
	use tokio::net::{TcpListener, TcpStream};
	for ip in [IpAddr::V4(Ipv4Addr::LOCALHOST), IpAddr::V6(Ipv6Addr::LOCALHOST)] {
		rt.block_on(async {
			let listener = TcpListener::bind((ip, 0)).await.unwrap();
			let addr = listener.local_addr().unwrap();
			assert_ne!(addr.port(), 0);
			// SAFETY: the live TCP listener accepts a new backlog.
			assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), -1) }, 0);
			let (first, second) = tokio::join!(TcpStream::connect(addr), TcpStream::connect(addr));
			let (first, second) = (first.unwrap(), second.unwrap());
			let (mut peer, _) = listener.accept().await.unwrap();
			let (other, _) = listener.accept().await.unwrap();
			let client = if first.local_addr().unwrap() == peer.peer_addr().unwrap() {
				first
			} else {
				second
			};
			drop(other);
			// SAFETY: client is a live TCP stream.
			assert_eq!(unsafe { libc::shutdown(client.as_raw_fd(), libc::SHUT_RD) }, 0);
			peer.write_all(b"after shutdown").await.unwrap();
			// SAFETY: peer is a live TCP stream and the iovec borrows a live input.
			unsafe {
				assert_eq!(libc::shutdown(peer.as_raw_fd(), libc::SHUT_WR), 0);
				let v = libc::iovec {
					iov_base: b"x".as_ptr().cast_mut().cast(),
					iov_len: 1,
				};
				assert_eq!(libc::writev(peer.as_raw_fd(), &v, 1), -1);
				assert_eq!(std::io::Error::last_os_error().kind(), std::io::ErrorKind::BrokenPipe);
			}
			let (accepted, client) = tokio::join!(listener.accept(), TcpStream::connect(addr));
			let (mut server, remote) = accepted.unwrap();
			let mut client = client.unwrap();
			assert_eq!(remote, client.local_addr().unwrap());
			assert_eq!(server.peer_addr().unwrap(), remote);
			assert_eq!(client.peer_addr().unwrap(), addr);
			assert_eq!(server.local_addr().unwrap(), addr);
			client.set_nodelay(true).unwrap();
			assert!(client.nodelay().unwrap());
			// QMux sizes its unsent queue from the TCP window on a duplicate.
			let copy = std::os::fd::AsFd::as_fd(&client).try_clone_to_owned().unwrap();
			// SAFETY: both options use live descriptors and full-sized, aligned buffers.
			unsafe {
				let mut info: libc::tcp_info = std::mem::zeroed();
				let mut len = size_of_val(&info) as u32;
				assert_eq!(
					libc::getsockopt(
						copy.as_raw_fd(),
						libc::IPPROTO_TCP,
						libc::TCP_INFO,
						(&raw mut info).cast(),
						&mut len
					),
					0
				);
				assert!(len as usize >= std::mem::offset_of!(libc::tcp_info, tcpi_snd_cwnd) + 4);
				let window = info.tcpi_snd_cwnd * info.tcpi_snd_mss;
				assert_ne!(window, 0);
				assert_eq!(
					libc::setsockopt(
						copy.as_raw_fd(),
						libc::IPPROTO_TCP,
						libc::TCP_NOTSENT_LOWAT,
						(&raw const window).cast(),
						4
					),
					0
				);
			}
			drop(copy);
			let mut data = [0; 2];
			assert_eq!(
				server.try_read(&mut data).unwrap_err().kind(),
				std::io::ErrorKind::WouldBlock
			);
			client.write_all(b"ok").await.unwrap();
			client.shutdown().await.unwrap();
			server.read_exact(&mut data).await.unwrap();
			assert_eq!(&data, b"ok");
			assert_eq!(server.read(&mut data).await.unwrap(), 0);
			server.write_all(b"hi").await.unwrap();
			client.read_exact(&mut data).await.unwrap();
			assert_eq!(&data, b"hi");
			drop(server);
			assert_eq!(client.read(&mut data).await.unwrap(), 0);
		});
		let a = UdpSocket::bind((ip, 0)).unwrap();
		let b = UdpSocket::bind((ip, 0)).unwrap();
		let addr = a.local_addr().unwrap();
		let peer = b.local_addr().unwrap();
		assert_ne!(addr, peer);
		assert_eq!(a.send_to(b"hello", peer).unwrap(), 5);
		let mut bytes = [0; 4];
		assert_eq!(b.peek_from(&mut bytes).unwrap(), (4, addr));
		assert_eq!(b.recv_from(&mut bytes).unwrap(), (4, addr));
		assert_eq!(&bytes, b"hell");
		a.connect(peer).unwrap();
		b.connect(addr).unwrap();
		assert_eq!(b.peer_addr().unwrap(), addr);
		b.set_nonblocking(true).unwrap();
		a.send(&[]).unwrap();
		assert_eq!(b.recv(&mut bytes).unwrap(), 0);
		assert_eq!(b.recv(&mut bytes).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
		batch(a.as_raw_fd(), b.as_raw_fd());
		rt.block_on(async {
			let receiver = tokio::net::UdpSocket::from_std(b).unwrap();
			let other = UdpSocket::bind((ip, 0)).unwrap();
			for byte in [1, 2] {
				other.send_to(b"ignored", peer).unwrap();
				let (received, sent) = tokio::join!(receiver.recv_from(&mut bytes), async { a.send(&[byte]) });
				assert_eq!(sent.unwrap(), 1);
				assert_eq!(received.unwrap(), (1, addr));
				assert_eq!(bytes[0], byte);
				assert_eq!(
					receiver.try_recv(&mut bytes).unwrap_err().kind(),
					std::io::ErrorKind::WouldBlock
				);
			}
		});
	}
}

/// Wildcard addresses are emulated as loopback addresses in SwoleSim.
#[expect(dead_code, reason = "called by the generated SwoleSim fixture")]
pub(super) fn wildcard(rt: &Runtime) {
	use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, UdpSocket};
	use tokio::io::AsyncWriteExt;
	use tokio::net::{TcpListener, TcpStream};
	for (wildcard, loopback) in [
		(IpAddr::V4(Ipv4Addr::UNSPECIFIED), IpAddr::V4(Ipv4Addr::LOCALHOST)),
		(IpAddr::V6(Ipv6Addr::UNSPECIFIED), IpAddr::V6(Ipv6Addr::LOCALHOST)),
	] {
		rt.block_on(async {
			let listener = TcpListener::bind((wildcard, 0)).await.unwrap();
			let addr = listener.local_addr().unwrap();
			assert_eq!(addr.ip(), loopback);
			let (client, accepted) = tokio::join!(TcpStream::connect(addr), listener.accept());
			client.unwrap().write_all(b"ok").await.unwrap();
			accepted.unwrap();
		});
		let socket = UdpSocket::bind((wildcard, 0)).unwrap();
		assert_eq!(socket.local_addr().unwrap().ip(), loopback);
	}
}

/// An IPv6-only socket takes no IPv4 peer: it neither binds to nor sends to a v4-mapped address.
fn v6_only() {
	let v4 = std::net::UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
	// SAFETY: a fresh socket, closed below, given full-size option and address inputs.
	unsafe {
		let fd = libc::socket(libc::AF_INET6, libc::SOCK_DGRAM, 0);
		assert!(fd >= 0);
		let on = 1i32;
		assert_eq!(
			libc::setsockopt(fd, libc::IPPROTO_IPV6, libc::IPV6_V6ONLY, (&raw const on).cast(), 4),
			0
		);
		let mut addr: libc::sockaddr_in6 = std::mem::zeroed();
		addr.sin6_family = libc::AF_INET6 as u16;
		addr.sin6_port = v4.local_addr().unwrap().port().to_be();
		addr.sin6_addr.s6_addr = std::net::Ipv4Addr::LOCALHOST.to_ipv6_mapped().octets();
		let (name, len) = ((&raw const addr).cast(), size_of_val(&addr) as u32);
		assert_eq!(libc::bind(fd, name, len), -1);
		assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(libc::EINVAL));
		assert_eq!(libc::sendto(fd, b"x".as_ptr().cast(), 1, 0, name, len), -1);
		assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(libc::ENETUNREACH));
		assert_eq!(libc::close(fd), 0);
	}
}

fn batch(sender: i32, receiver: i32) {
	// SAFETY: each header points into its own live buffer, both arrays outlive the syscalls.
	// The aligned control buffers have room for one CMSG_SPACE(int) each.
	unsafe {
		let mut input = *b"abcd";
		let mut output = [0u8; 4];
		let mut iov = [input.as_mut_ptr(), output.as_mut_ptr()].map(|ptr| {
			[0, 2].map(|offset| libc::iovec {
				iov_base: ptr.add(offset).cast(),
				iov_len: 2,
			})
		});
		let [mut send, mut recv] = iov.each_mut().map(|iov| {
			let ptr = iov.as_mut_ptr();
			[0, 1].map(|index| {
				let mut msg: libc::mmsghdr = std::mem::zeroed();
				msg.msg_hdr.msg_iov = ptr.add(index);
				msg.msg_hdr.msg_iovlen = 1;
				msg
			})
		});
		assert_eq!(libc::sendmmsg(sender, send.as_mut_ptr(), 2, libc::MSG_DONTWAIT), 2);
		assert_eq!(send.map(|msg| msg.msg_len), [2, 2]);
		assert_eq!(
			libc::recvmmsg(receiver, recv.as_mut_ptr(), 2, 0, std::ptr::null_mut()),
			2
		);
		assert_eq!(recv.map(|msg| msg.msg_len), [2, 2]);
		assert_eq!(output, input);
		output.fill(0);
		let mut control = [0u64; 3];
		let header = &mut send[0].msg_hdr;
		header.msg_iovlen = 2;
		header.msg_control = control.as_mut_ptr().cast();
		header.msg_controllen = size_of_val(&control);
		let cmsg = libc::CMSG_FIRSTHDR(header);
		(*cmsg).cmsg_len = libc::CMSG_LEN(2) as usize;
		(*cmsg).cmsg_level = libc::SOL_UDP;
		(*cmsg).cmsg_type = libc::UDP_SEGMENT;
		libc::CMSG_DATA(cmsg).cast::<u16>().write(2);
		assert_eq!(libc::sendmsg(sender, header, 0), 4);
		assert_eq!(
			libc::recvmmsg(receiver, recv.as_mut_ptr(), 2, 0, std::ptr::null_mut()),
			2
		);
		assert_eq!(output, input);
		assert_eq!(
			libc::setsockopt(
				receiver,
				libc::SOL_UDP,
				libc::UDP_GRO,
				std::ptr::from_ref(&1i32).cast(),
				4
			),
			0
		);
		assert_eq!(libc::sendmsg(sender, header, 0), 4);
		output.fill(0);
		let mut response = [0u64; 3];
		let header = &mut recv[0].msg_hdr;
		header.msg_iovlen = 2;
		header.msg_control = response.as_mut_ptr().cast();
		header.msg_controllen = size_of_val(&response);
		assert_eq!(libc::recvmsg(receiver, header, 0), 4);
		assert_eq!(header.msg_flags, 0);
		let cmsg = libc::CMSG_FIRSTHDR(header);
		assert!(!cmsg.is_null());
		assert_eq!(((*cmsg).cmsg_level, (*cmsg).cmsg_type), (libc::SOL_UDP, libc::UDP_GRO));
		assert_eq!(libc::CMSG_DATA(cmsg).cast::<i32>().read(), 2);
		assert_eq!(output, input);
		assert_eq!(libc::sendmsg(sender, &send[0].msg_hdr, 0), 4);
		header.msg_iovlen = 1;
		header.msg_controllen = 0;
		assert_eq!(libc::recvmsg(receiver, header, libc::MSG_TRUNC), 4);
		assert_eq!(header.msg_flags, libc::MSG_CTRUNC | libc::MSG_TRUNC);
	}
}
