//! Where a guest path leads, walked as the kernel walks it, so every spelling of a file SwoleSim
//! answers for reaches the same answer: through `.` and `..`, a directory descriptor, a symlink,
//! the guest's process or thread id, or a magic link under `/proc`.

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use super::*;

/// An absolute path with no `.`, `..`, or followed link left in it, on which the guest's own
/// process is always `/proc/self`.
#[derive(Debug, PartialEq)]
pub(super) struct GuestPath(PathBuf);

impl GuestPath {
	pub(super) fn is(&self, path: &str) -> bool {
		self.0.as_os_str() == path
	}

	pub(super) fn bytes(&self) -> &[u8] {
		self.0.as_os_str().as_bytes()
	}

	/// The guest descriptor a `/proc/self/fd` entry names.
	pub(super) fn descriptor(&self) -> Option<i32> {
		number(self.0.strip_prefix("/proc/self/fd").ok()?.as_os_str())
	}
}

pub(super) struct Located {
	/// The path as the guest named it, which an observation names.
	pub(super) path: PathBuf,
	/// Where it leads, or none when a component on the way is missing or no directory, which the
	/// host's own call reports.
	pub(super) guest: Option<GuestPath>,
	/// Whether the name asks for a directory, as a trailing slash does.
	pub(super) directory: bool,
	/// Whether it names `/proc/self` or `/proc/thread-self` as the link each is.
	pub(super) itself: bool,
	/// Whether it went through `/proc`, so the host's call takes another name than the guest's.
	pub(super) proc: bool,
	/// Whether a link outside `/proc` led there, which the host's files decide.
	pub(super) linked: bool,
	/// The directory descriptor and name the host's own call takes.
	pub(super) dir: i32,
	name: CString,
}

impl Located {
	pub(super) fn is(&self, path: &str) -> bool {
		self.guest.as_ref().is_some_and(|guest| guest.is(path))
	}

	pub(super) fn descriptor(&self) -> Option<i32> {
		self.guest.as_ref()?.descriptor()
	}

	/// A path to it from any directory.
	pub(super) fn host(&self) -> &Path {
		let name = Path::new(OsStr::from_bytes(self.name.as_bytes()));
		if name.is_absolute() { name } else { &self.path }
	}

	/// The host call's directory and name arguments, for as long as `self` lives.
	pub(super) fn args(&self) -> [u64; 2] {
		[self.dir as u64, self.name.as_ptr() as u64]
	}
}

fn number(name: &OsStr) -> Option<i32> {
	let text = name.to_str()?;
	// The kernel refuses a leading zero, so each descriptor and process has one name.
	(text.bytes().all(|b| b.is_ascii_digit()) && (text == "0" || !text.starts_with('0')))
		.then(|| text.parse().ok())
		.flatten()
}

/// What a thread's own directory shares with its process's.
const SHARED: [&str; 7] = ["exe", "maps", "cmdline", "cgroup", "fd", "cwd", "root"];
/// How many links Linux follows before `ELOOP`.
const LINKS: usize = 40;

struct Walk {
	at: PathBuf,
	/// The components past one that is missing or no directory.
	rest: VecDeque<OsString>,
	/// Whether it went through `/proc`, whose numbers the host's differ from.
	proc: bool,
	linked: bool,
	itself: bool,
	directory: bool,
}

/// Resolves a path the guest reads, where one under the directory SwoleSim shows it for its own
/// executable reaches the launch's real one.
pub(super) fn locate(d: &Dbt, tid: u64, dir: i32, name: &[u8], follow: bool) -> Result<Located, i64> {
	let real = d.launched(name);
	resolve(d, tid, dir, real.as_ref().map_or(name, |real| real.to_bytes()), follow)
}

/// Resolves a path outside the directory SwoleSim shows, which no write or directory change may
/// reach.
pub(super) fn resolve(d: &Dbt, tid: u64, dir: i32, name: &[u8], follow: bool) -> Result<Located, i64> {
	if name.is_empty() {
		return Err(-(libc::ENOENT as i64));
	}
	let (base, host_dir) = if name.starts_with(b"/") {
		(PathBuf::from("/"), libc::AT_FDCWD)
	} else if dir == libc::AT_FDCWD {
		let cwd = std::env::current_dir().expect("cannot resolve the guest working directory");
		(d.own_proc(cwd), libc::AT_FDCWD)
	} else {
		match d.fds.get(dir).map(|entry| &entry.target) {
			None => return Err(-(libc::EBADF as i64)),
			Some(fds::Target::Host(host, fds::Object::File { .. })) => (d.fd_path(dir), host.as_raw_fd()),
			Some(_) => return Err(-(libc::ENOTDIR as i64)),
		}
	};
	let walk = walk(d, tid, base, name, follow)?;
	let mut path = d.observe.path(d, dir, name);
	let (dir, name) = if walk.proc {
		let mut led = walk.at.clone();
		led.extend(&walk.rest);
		let mut host = host_proc(d, &walk.at);
		host.extend(&walk.rest);
		// A magic link leads somewhere whose own name is the input.
		if !led.starts_with("/proc") {
			path = led;
		}
		let mut host = host.into_os_string();
		if walk.directory {
			host.push("/");
		}
		(libc::AT_FDCWD, host.into_vec())
	} else {
		(host_dir, name.to_vec())
	};
	Ok(Located {
		path,
		guest: walk.rest.is_empty().then_some(GuestPath(walk.at)),
		directory: walk.directory,
		itself: walk.itself,
		proc: walk.proc,
		linked: walk.linked,
		dir,
		name: CString::new(name).expect("a guest path has no NUL"),
	})
}

/// The host's name for a resolved path: its `/proc/self` is the translator's, so a descriptor or
/// thread there has the host's number.
fn host_proc(d: &Dbt, at: &Path) -> PathBuf {
	if let Ok(rest) = at.strip_prefix("/proc/self/fd")
		&& let Some(fd) = number(rest.as_os_str())
	{
		let Some((host, _)) = d.fds.host(fd) else {
			d.unsupported(format_args!("unsupported path to guest reactor descriptor {fd}"))
		};
		return PathBuf::from(format!("/proc/self/fd/{}", host.as_raw_fd()));
	}
	if let Ok(rest) = at.strip_prefix("/proc/self/task")
		&& let Some(tid) = number(rest.as_os_str())
	{
		return PathBuf::from(format!("/proc/self/task/{}", d.threads[&(tid as u64)].host));
	}
	at.to_owned()
}

fn walk(d: &Dbt, tid: u64, mut at: PathBuf, name: &[u8], follow: bool) -> Result<Walk, i64> {
	let parts = |name: &[u8]| -> Vec<OsString> {
		name.split(|&b| b == b'/')
			.filter(|part| !part.is_empty() && part != b".")
			.map(|part| OsString::from_vec(part.to_vec()))
			.collect()
	};
	let mut directory = matches!(name.rsplit(|&b| b == b'/').next(), Some(b"" | b"." | b".."));
	let mut rest = VecDeque::from(parts(name));
	let mut proc = at.starts_with("/proc");
	let mut linked = false;
	let mut itself = false;
	let mut links = 0;
	while let Some(part) = rest.pop_front() {
		if part == ".." {
			at.pop();
			continue;
		}
		let more = directory || !rest.is_empty();
		let next = match step(d, tid, &at, &part, follow || more, more)? {
			Step::To(next) => next,
			Step::Itself(next) => {
				itself = true;
				next
			}
			Step::Process => {
				directory |= rest.is_empty();
				PathBuf::from("/proc/self")
			}
			Step::Link(to) => {
				proc |= at.starts_with("/proc");
				linked |= !at.starts_with("/proc");
				links += 1;
				if links > LINKS {
					// The host's own walk reports the loop.
					rest.push_front(part);
					break;
				}
				if to.is_absolute() {
					at = PathBuf::from("/");
				}
				for part in parts(to.as_os_str().as_bytes()).into_iter().rev() {
					rest.push_front(part);
				}
				continue;
			}
		};
		proc |= next.starts_with("/proc");
		at = next;
		if !rest.is_empty() && !host_proc(d, &at).is_dir() {
			break;
		}
	}
	Ok(Walk {
		at,
		rest,
		proc,
		linked,
		itself,
		directory,
	})
}

enum Step {
	To(PathBuf),
	/// `/proc/self` or `/proc/thread-self`, named as a link.
	Itself(PathBuf),
	/// `/proc/self` by the guest's own number, which is the directory and no link.
	Process,
	Link(PathBuf),
}

/// Takes the component `part` of `at`, following it if it is a link and `follow`. Of a descriptor's
/// magic link, only a path that goes on past it needs to know where that leads.
fn step(d: &Dbt, tid: u64, at: &Path, part: &OsStr, follow: bool, more: bool) -> Result<Step, i64> {
	let missing = Err(-(libc::ENOENT as i64));
	let next = at.join(part);
	if at == Path::new("/proc") {
		if part == "self" || part == "thread-self" {
			return Ok(match (follow, part == "self") {
				(false, _) => Step::Itself(next),
				(true, true) => Step::To(next),
				(true, false) => Step::To(PathBuf::from(format!("/proc/self/task/{tid}"))),
			});
		}
		if let Some(pid) = number(part).map(|pid| pid as u64) {
			if pid == d.vpid() || d.threads.contains_key(&pid) {
				return Ok(Step::Process);
			}
			// Any other is a relative whose files name the host's ids, or the host's own process,
			// which another host may not have.
			d.unsupported(format_args!("unsupported path to another process, {}", next.display()));
		}
	}
	let task = at.strip_prefix("/proc/self/task").ok();
	if task == Some(Path::new("")) {
		return match number(part) {
			Some(tid) if d.threads.contains_key(&(tid as u64)) => Ok(Step::To(next)),
			_ => missing,
		};
	}
	if task.is_some() {
		require!(
			d,
			SHARED.iter().any(|&shared| part == shared),
			"unsupported path to a guest thread's {}",
			next.display()
		);
		return step(d, tid, Path::new("/proc/self"), part, follow, more);
	}
	if at == Path::new("/proc/self/fd") {
		let Some(fd) = number(part).filter(|&fd| d.fds.get(fd).is_some()) else {
			return missing;
		};
		return match d.fds.object(fd) {
			_ if !more => Ok(Step::To(next)),
			Some(fds::Object::File { .. }) => Ok(Step::Link(d.fd_path(fd))),
			_ => Err(-(libc::ENOTDIR as i64)),
		};
	}
	require!(
		d,
		!["/proc/self/fdinfo", "/proc/self/map_files"].iter().any(|host| at == Path::new(host)),
		"unsupported path to {}, which names the host's numbers",
		next.display()
	);
	if follow && next == Path::new("/proc/self/exe") {
		return Ok(Step::Link(PathBuf::from(&d.image)));
	}
	if follow && let Ok(to) = std::fs::read_link(&next) {
		return Ok(Step::Link(to));
	}
	Ok(Step::To(next))
}
