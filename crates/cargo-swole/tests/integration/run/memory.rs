const PAGE: usize = 4096;

fn failed(ret: isize) -> i32 {
	assert_eq!(ret, -1);
	std::io::Error::last_os_error().raw_os_error().unwrap()
}

/// Exercise the same faults through Linux and the translator, with a real page
/// boundary between the two halves of a pathname.
pub fn faults() {
	use std::os::fd::AsRawFd;
	// SAFETY: the calls with invalid pointers go through the raw syscall ABI.
	// Only the kernel (or simulator) accesses them. We own both mapped pages.
	unsafe {
		let rw = libc::PROT_READ | libc::PROT_WRITE;
		let pages = libc::mmap(
			std::ptr::null_mut(),
			2 * PAGE,
			rw,
			libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
			-1,
			0,
		);
		assert_ne!(pages, libc::MAP_FAILED);
		let split = pages.byte_add(PAGE);
		let path = split.byte_sub(5).cast::<u8>();
		let name = c"/proc/self/exe".to_bytes_with_nul();
		path.copy_from_nonoverlapping(name.as_ptr(), name.len());
		assert_eq!(libc::mprotect(split, PAGE, libc::PROT_READ), 0);
		let mut output = [0u8; 256];
		assert!(libc::readlink(path.cast(), output.as_mut_ptr().cast(), output.len()) > 0);
		// A null oldset would just skip the rt_sigprocmask output.
		for target in [split, std::ptr::without_provenance_mut(usize::MAX)] {
			assert_eq!(
				failed(libc::syscall(libc::SYS_clock_gettime, 0, target) as isize),
				libc::EFAULT
			);
			assert_eq!(
				failed(libc::syscall(libc::SYS_getrandom, target, 8, 0) as isize),
				libc::EFAULT
			);
			assert_eq!(
				failed(libc::syscall(libc::SYS_rt_sigprocmask, 0, 0usize, target, 8) as isize),
				libc::EFAULT
			);
		}
		assert_eq!(libc::mprotect(split, PAGE, libc::PROT_NONE), 0);
		assert_eq!(
			failed(libc::syscall(libc::SYS_nanosleep, split, 0usize) as isize),
			libc::EFAULT
		);
		assert_eq!(
			failed(libc::syscall(libc::SYS_rt_sigprocmask, 0, split, 0usize, 8) as isize),
			libc::EFAULT
		);
		assert_eq!(
			failed(libc::syscall(libc::SYS_readlinkat, libc::AT_FDCWD, path, pages, 8) as isize),
			libc::EFAULT
		);
		let argv = [path, std::ptr::null_mut()];
		assert_eq!(
			failed(libc::syscall(libc::SYS_execve, c"/proc/self/exe".as_ptr(), argv.as_ptr(), 0usize) as isize),
			libc::EFAULT
		);
		assert_eq!(libc::munmap(pages, 2 * PAGE), 0);

		let socket = std::net::UdpSocket::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
		socket.connect(socket.local_addr().unwrap()).unwrap();
		let mut hdr: libc::msghdr = std::mem::zeroed();
		let mut control = libc::cmsghdr {
			cmsg_level: libc::SOL_UDP,
			cmsg_type: libc::UDP_SEGMENT,
			cmsg_len: 0,
		};
		hdr.msg_controllen = size_of::<libc::cmsghdr>();
		// Even an exact header leaves UDP_SEGMENT without its u16 payload.
		for len in [0, hdr.msg_controllen - 1, hdr.msg_controllen, hdr.msg_controllen + 1] {
			control.cmsg_len = len;
			hdr.msg_control = (&raw mut control).cast();
			assert_eq!(failed(libc::sendmsg(socket.as_raw_fd(), &hdr, 0)), libc::EINVAL);
		}
	}
}
