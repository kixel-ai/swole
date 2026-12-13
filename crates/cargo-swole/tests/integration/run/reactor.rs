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
		assert_eq!(libc::epoll_wait(ep, &mut event, 1, 0), 1);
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
			libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM, 0, pair.as_mut_ptr()),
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
		assert_eq!(libc::epoll_wait(host, &mut event, 1, 0), 1);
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
