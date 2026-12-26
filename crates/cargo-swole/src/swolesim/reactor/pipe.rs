//! A nonblocking pipe, whose read or write returns at once with whatever the pipe holds. The host's
//! timing would decide that between processes, so its bytes stay in the one that made it, as
//! libuv's signal pipes do.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::{Rc, Weak};

use super::{AGAIN, HUP, INPUT, OUTPUT};

/// Linux's default capacity, in pages, each of which holds one write's bytes or several short ones'.
const PAGES: usize = 16;
const PAGE: usize = 4096;
pub(super) const CAPACITY: usize = PAGES * PAGE;
/// The most one write can take: every page, and the room the last write left in its own.
pub(super) const MOST: usize = (PAGES + 1) * PAGE;

#[derive(Default)]
pub(super) struct Page {
	/// Bytes read from its start, whose room no write reuses.
	read: usize,
	bytes: Vec<u8>,
}

pub(super) struct End {
	/// Each end's open file holds the pipe once, so its count says whether the other end is open.
	pages: Rc<RefCell<VecDeque<Page>>>,
	pub(super) write: bool,
}

impl End {
	/// The read end, then the write end.
	pub(super) fn pair() -> [Self; 2] {
		let pages = Rc::default();
		[false, true].map(|write| Self {
			pages: Rc::clone(&pages),
			write,
		})
	}

	pub(super) fn id(&self) -> Weak<RefCell<VecDeque<Page>>> {
		Rc::downgrade(&self.pages)
	}

	/// Whether `other` is an end of this same pipe, by its [`End::id`].
	pub(super) fn of(&self, id: &Weak<RefCell<VecDeque<Page>>>) -> bool {
		id.ptr_eq(&self.id())
	}

	pub(super) fn alone(&self) -> bool {
		Rc::strong_count(&self.pages) == 1
	}

	pub(super) fn full(&self) -> bool {
		self.pages.borrow().len() == PAGES
	}

	pub(super) fn ready(&self) -> u32 {
		if self.write {
			(OUTPUT * u32::from(!self.full())) | (libc::EPOLLERR as u32 * u32::from(self.alone()))
		} else {
			(INPUT * u32::from(!self.pages.borrow().is_empty())) | (HUP * u32::from(self.alone()))
		}
	}

	/// Writes as much of a `len`-byte write as fits, `bytes` holding its first [`MOST`] at most, as
	/// Linux lays it out: its last partial page after the bytes before it where that has room, then a
	/// page for each 4 KiB. So a write of up to a page goes whole or not at all.
	pub(super) fn push(&self, len: usize, mut bytes: &[u8]) -> i64 {
		let mut pages = self.pages.borrow_mut();
		let mut done = 0;
		let tail = len % PAGE;
		if tail > 0
			&& let Some(last) = pages.back_mut()
			&& last.bytes.len() + tail <= PAGE
		{
			last.bytes.extend_from_slice(&bytes[..tail]);
			bytes = &bytes[tail..];
			done += tail;
		}
		while !bytes.is_empty() && pages.len() < PAGES {
			let (page, rest) = bytes.split_at(bytes.len().min(PAGE));
			pages.push_back(Page {
				read: 0,
				bytes: page.to_vec(),
			});
			bytes = rest;
			done += page.len();
		}
		if done == 0 && len > 0 { AGAIN } else { done as i64 }
	}

	/// Takes up to `len` bytes, none once the write end closed.
	pub(super) fn pull(&self, len: usize) -> Result<Vec<u8>, i64> {
		let mut pages = self.pages.borrow_mut();
		if pages.is_empty() && len > 0 && !self.alone() {
			return Err(AGAIN);
		}
		let mut out = Vec::new();
		while out.len() < len
			&& let Some(page) = pages.front_mut()
		{
			let end = page.bytes.len().min(page.read + len - out.len());
			out.extend_from_slice(&page.bytes[page.read..end]);
			page.read = end;
			if end == page.bytes.len() {
				pages.pop_front();
			}
		}
		Ok(out)
	}
}
