//! Standard streams the guest makes nonblocking, exercised both on Linux directly and under SwoleSim.
use super::{FIXTURE, START_INSTRUMENTATION, request};

/// More than a pipe holds.
pub(super) const WHOLE: usize = 1 << 20;

/// Where the image an exec starts finds a copy of stdout, and one the exec closed.
const KEPT: i32 = 50;
const CLOSED: i32 = 60;

fn flags(fd: i32) -> i32 {
	// SAFETY: F_GETFL only reads a descriptor's flags.
	unsafe { libc::fcntl(fd, libc::F_GETFL) }
}

fn set(fd: i32, on: bool) {
	// SAFETY: FIONBIO reads one int.
	assert_eq!(unsafe { libc::ioctl(fd, libc::FIONBIO, &i32::from(on)) }, 0);
}

fn print(fd: i32, text: &str) {
	// SAFETY: the text is as long as the call says.
	let written = unsafe { libc::write(fd, text.as_ptr().cast(), text.len()) };
	assert_eq!(written, text.len() as isize);
}

pub(super) fn fixture(case: &str) {
	const ON: i32 = libc::O_WRONLY | libc::O_NONBLOCK;
	const OFF: i32 = libc::O_WRONLY;
	// SAFETY: descriptors this process owns, and buffers as large as each call says.
	unsafe {
		match case {
			"stdio-shared" => {
				assert_eq!([1, 2].map(flags), [OFF; 2]);
				set(1, true);
				assert_eq!([1, 2].map(flags), [ON, OFF], "each stream has a flag of its own");
				let copies = [
					libc::dup(1),
					libc::dup2(1, 40),
					libc::dup3(1, 41, libc::O_CLOEXEC),
					libc::fcntl(1, libc::F_DUPFD, KEPT),
					libc::fcntl(1, libc::F_DUPFD_CLOEXEC, CLOSED),
				];
				assert_eq!(copies[1..], [40, 41, KEPT, CLOSED]);
				assert_eq!(copies.map(flags), [ON; 5]);
				assert_eq!(libc::fcntl(1, libc::F_DUPFD, -1), -1);
				assert_eq!(libc::lseek(KEPT, 0, libc::SEEK_CUR), -1);
				assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(libc::ESPIPE));
				// A change through any copy reaches every one, and closing a copy changes none.
				assert_eq!(libc::fcntl(KEPT, libc::F_SETFL, 0), 0);
				assert_eq!([1, 40, 41, CLOSED].map(flags), [OFF; 4]);
				assert_eq!(libc::fcntl(40, libc::F_SETFL, libc::O_NONBLOCK), 0);
				for fd in [copies[0], 40, 41] {
					print(fd, &format!("copy {}\n", fd == copies[0]));
					assert_eq!(libc::close(fd), 0);
				}
				assert_eq!([1, KEPT].map(flags), [ON; 2]);
				// As libuv does with each stream it closes.
				let poll = libc::epoll_create1(libc::EPOLL_CLOEXEC);
				let mut event = std::mem::zeroed();
				assert_eq!(libc::epoll_ctl(poll, libc::EPOLL_CTL_DEL, 1, &mut event), -1);
				assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(libc::ENOENT));
				// A forked child shares its parent's open files, so each sees the other's changes.
				let pid = libc::fork();
				if pid == 0 {
					let inherited = [1, 2, KEPT].map(flags) == [ON, OFF, ON];
					set(2, true);
					set(KEPT, false);
					print(1, "child\n");
					libc::_exit(i32::from(!inherited));
				}
				let mut status = 0;
				assert_eq!(libc::waitpid(pid, &mut status, 0), pid);
				assert_eq!(status, 0);
				assert_eq!([1, 2, KEPT].map(flags), [OFF, ON, OFF]);
				set(1, true);
				set(2, false);
				use std::os::unix::process::CommandExt;
				let me = std::env::current_exe().unwrap();
				panic!("{}", std::process::Command::new(me).env(FIXTURE, "stdio-exec").exec());
			}
			"stdio-exec" => {
				assert_eq!([1, 2, KEPT, CLOSED].map(flags), [ON, OFF, ON, -1]);
				set(KEPT, false);
				assert_eq!(flags(1), OFF);
				print(KEPT, "exec\n");
				print(2, "error\n");
			}
			"stdio-whole" => {
				extern "C" fn ignore(_: i32) {}
				libc::signal(libc::SIGUSR1, ignore as extern "C" fn(i32) as usize);
				// A child's signals land while the write waits for its reader.
				let parent = libc::getpid();
				if libc::fork() == 0 {
					for _ in 0..200 {
						libc::kill(parent, libc::SIGUSR1);
					}
					libc::_exit(0);
				}
				set(1, true);
				print(1, &"x".repeat(WHOLE));
			}
			"stdio-measured" | "stdio-measured-fcntl" => {
				request(START_INSTRUMENTATION, 0);
				if case == "stdio-measured" {
					libc::ioctl(1, libc::FIONBIO, &1);
				} else {
					libc::fcntl(1, libc::F_SETFL, libc::O_NONBLOCK);
				}
			}
			"stdio-append" => {
				libc::fcntl(1, libc::F_SETFL, libc::O_APPEND);
			}
			"stdio-closed" | "stdio-closed-fcntl" => {
				// A pipe that takes a closed copy's number is no standard stream.
				let copy = libc::dup(1);
				assert_eq!(libc::close(copy), 0);
				let mut pipe = [-1; 2];
				assert_eq!(libc::pipe(pipe.as_mut_ptr()), 0);
				assert_eq!(pipe[0], copy);
				if case == "stdio-closed" {
					libc::ioctl(copy, libc::FIONBIO, &1);
				} else {
					libc::fcntl(copy, libc::F_SETFL, libc::O_NONBLOCK);
				}
			}
			_ => panic!("unknown case {case}"),
		}
	}
	std::process::exit(7);
}
