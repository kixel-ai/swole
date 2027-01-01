//! The guest's one descriptor table. A guest number is the table's alone: the lowest one free
//! below the guest's own limit, naming a host descriptor whose number the guest never sees, or a
//! reactor file that has none. So neither the host's `ulimit -n`, nor a descriptor the runner's
//! launcher left open, nor the translator's own, can move a number or an `EMFILE`.

use std::collections::BTreeMap;
use std::os::fd::{AsRawFd as _, BorrowedFd, FromRawFd as _, OwnedFd};
use std::rc::Rc;

use serde::{Deserialize, Serialize};

use super::reactor;

/// What carries bytes between guest processes, on the host: only what they wrote, which is pinned
/// already.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Pipe {
	Bytes,
	/// A `SOCK_SEQPACKET` socketpair, over which std's `Command` learns of a child's failed exec.
	Packets,
}

/// What a host-backed descriptor reaches.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Object {
	/// The launch's stdin, stdout, or stderr, by its number at launch.
	Stream(i32),
	/// A host file setup opened, by what the open lets it do.
	File { read: bool, write: bool },
	/// A kernel file SwoleSim wrote.
	Virtual {
		path: String,
		len: usize,
		/// Whether its contents are the same on every host, so a measured call may read it too.
		pinned: bool,
	},
	Pipe(Pipe),
	/// An `AF_UNIX` socket, which only setup binds or connects, and nothing reads or writes.
	Socket,
}

#[derive(Clone)]
pub enum Target {
	/// Duplicates share the host descriptor, and so its open file description. A call waiting on
	/// it without the dispatcher lock holds it too, as Linux holds the file.
	Host(Rc<OwnedFd>, Object),
	Reactor(Rc<reactor::File>),
	/// A reactor file a fork left with the parent, by its kind. Its state stays there, which this
	/// process could neither see nor change through it: it may only close or replace the
	/// descriptor, or set whether an exec closes it, as a spawn does before its exec.
	Forked(&'static str),
}

#[derive(Clone)]
pub struct Entry {
	/// The guest's flag. The host's descriptors always close on exec but for those one passes on.
	pub cloexec: bool,
	pub target: Target,
}

impl Entry {
	/// Whether a measured call may write to it: what it writes reaches the runner or another guest
	/// process, never a file the series would have to name.
	pub fn measured_write(&self) -> bool {
		match &self.target {
			Target::Host(_, object) => matches!(object, Object::Stream(1 | 2) | Object::Pipe(_)),
			Target::Reactor(_) => true,
			Target::Forked(_) => false,
		}
	}

	pub fn reactor(&self) -> bool {
		matches!(self.target, Target::Reactor(_) | Target::Forked(_))
	}
}

/// The host-backed descriptors an `execve` passes on: each guest number's host number and object.
pub type Kept = BTreeMap<i32, (i32, Object)>;

pub struct Table {
	entries: BTreeMap<i32, Entry>,
}

/// A close-on-exec copy of a host descriptor, past the standard streams' numbers.
fn copy(fd: BorrowedFd<'_>) -> Rc<OwnedFd> {
	Rc::new(
		fd.try_clone_to_owned()
			.unwrap_or_else(|e| panic!("cannot copy host descriptor {}: {e}", fd.as_raw_fd())),
	)
}

/// The host's standard stream `n`, which the translator itself keeps open.
fn stream(n: i32) -> Rc<OwnedFd> {
	// SAFETY: std opens any standard stream its process started without, and nothing closes one.
	copy(unsafe { BorrowedFd::borrow_raw(n) })
}

pub fn set_cloexec(fd: i32, cloexec: bool) {
	// SAFETY: F_SETFD changes only this descriptor's flag.
	let ret = unsafe { libc::fcntl(fd, libc::F_SETFD, if cloexec { libc::FD_CLOEXEC } else { 0 }) };
	assert_eq!(
		ret,
		0,
		"cannot set host descriptor {fd}'s flags: {}",
		std::io::Error::last_os_error()
	);
}

impl Table {
	/// The runner's launch's standard streams.
	pub fn launch() -> Self {
		let entries = (0..=2)
			.map(|n| {
				let entry = Entry {
					cloexec: false,
					target: Target::Host(stream(n), Object::Stream(n)),
				};
				(n, entry)
			})
			.collect();
		Self { entries }
	}

	/// What an `execve` in this process left open.
	pub fn inherit(kept: Kept) -> Self {
		let mut hosts: BTreeMap<i32, Rc<OwnedFd>> = BTreeMap::new();
		let entries = kept
			.into_iter()
			.map(|(fd, (host, object))| {
				let host = hosts.entry(host).or_insert_with(|| {
					set_cloexec(host, true);
					// SAFETY: the previous image passed this descriptor for the table to own.
					Rc::new(unsafe { OwnedFd::from_raw_fd(host) })
				});
				let entry = Entry {
					cloexec: false,
					target: Target::Host(host.clone(), object),
				};
				(fd, entry)
			})
			.collect();
		Self { entries }
	}

	/// What an `execve` passes on, its host descriptors left open across the host's own.
	pub fn keep(&self) -> Kept {
		self.entries
			.iter()
			.filter(|(_, entry)| !entry.cloexec)
			.filter_map(|(&fd, entry)| match &entry.target {
				Target::Host(host, object) => {
					set_cloexec(host.as_raw_fd(), false);
					Some((fd, (host.as_raw_fd(), object.clone())))
				}
				_ => None,
			})
			.collect()
	}

	/// Points every copy of the launch's streams at the host's current ones, which a zygote child
	/// replaced with files of its own.
	pub fn restream(&mut self) {
		let hosts = [0, 1, 2].map(stream);
		for entry in self.entries.values_mut() {
			if let Target::Host(host, Object::Stream(n)) = &mut entry.target {
				*host = hosts[*n as usize].clone();
			}
		}
	}

	/// In a forked child: leaves each reactor file with the parent, and makes the table the only
	/// owner of every host descriptor in it. A call another of the parent's threads was waiting in
	/// held its own, on a stack that never runs here and so would never close it.
	pub fn forked(&mut self) {
		let mut hosts: BTreeMap<i32, Rc<OwnedFd>> = BTreeMap::new();
		for entry in self.entries.values_mut() {
			match &mut entry.target {
				Target::Reactor(file) => entry.target = Target::Forked(file.name()),
				Target::Host(host, _) => {
					let fd = host.as_raw_fd();
					let owned = hosts.entry(fd).or_insert_with(|| {
						// SAFETY: every other owner is forgotten, here or with its thread.
						Rc::new(unsafe { OwnedFd::from_raw_fd(fd) })
					});
					std::mem::forget(std::mem::replace(host, owned.clone()));
				}
				Target::Forked(_) => {}
			}
		}
	}

	pub fn get(&self, fd: i32) -> Option<&Entry> {
		self.entries.get(&fd)
	}

	pub fn get_mut(&mut self, fd: i32) -> Option<&mut Entry> {
		self.entries.get_mut(&fd)
	}

	pub fn iter(&self) -> impl Iterator<Item = (i32, &Entry)> {
		self.entries.iter().map(|(&fd, entry)| (fd, entry))
	}

	/// The descriptors from `first` to `last`, as `close_range` bounds them.
	pub fn range(&self, first: u32, last: u32) -> Vec<i32> {
		let within = |fd: i32| u32::try_from(fd).is_ok_and(|fd| (first..=last).contains(&fd));
		self.entries.keys().copied().filter(|&fd| within(fd)).collect()
	}

	/// Each descriptor's reactor file.
	pub fn reactors(&self) -> impl Iterator<Item = &Rc<reactor::File>> {
		self.entries.values().filter_map(|entry| match &entry.target {
			Target::Reactor(file) => Some(file),
			_ => None,
		})
	}

	pub fn host(&self, fd: i32) -> Option<(&Rc<OwnedFd>, &Object)> {
		match &self.get(fd)?.target {
			Target::Host(host, object) => Some((host, object)),
			_ => None,
		}
	}

	pub fn object(&self, fd: i32) -> Option<&Object> {
		self.host(fd).map(|(_, object)| object)
	}

	pub fn pipe(&self, fd: i32) -> Option<Pipe> {
		match self.object(fd) {
			Some(&Object::Pipe(pipe)) => Some(pipe),
			_ => None,
		}
	}

	pub fn reactor(&self, fd: i32) -> bool {
		self.get(fd).is_some_and(Entry::reactor)
	}

	/// Whether `fd` is a host file opened to read.
	pub fn reads(&self, fd: i32) -> bool {
		matches!(self.object(fd), Some(Object::File { read: true, .. }))
	}

	/// Whether `fd` is a host file opened to write, which only setup writes.
	pub fn writes(&self, fd: i32) -> bool {
		matches!(self.object(fd), Some(Object::File { write: true, .. }))
	}

	/// The lowest free number from `min` under the guest's soft limit, or Linux's `EMFILE`.
	pub fn vacant(&self, min: i32, limit: u64) -> Result<i32, i64> {
		let mut next = min;
		for &fd in self.entries.range(min..).map(|(fd, _)| fd) {
			if fd != next {
				break;
			}
			next += 1;
		}
		if next as u64 >= limit {
			return Err(-(libc::EMFILE as i64));
		}
		Ok(next)
	}

	pub fn insert(&mut self, fd: i32, cloexec: bool, target: Target) {
		let old = self.entries.insert(fd, Entry { cloexec, target });
		assert!(old.is_none(), "guest descriptor {fd} is already open");
	}

	pub fn remove(&mut self, fd: i32) -> Option<Entry> {
		self.entries.remove(&fd)
	}
}

#[cfg(test)]
mod test;
