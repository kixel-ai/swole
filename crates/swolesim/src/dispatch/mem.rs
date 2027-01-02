use super::*;
use super::super::mem as guest_mem;

#[cfg(target_arch = "x86_64")]
const MAP_32BIT:i32=libc::MAP_32BIT;
#[cfg(target_arch = "aarch64")]
const MAP_32BIT:i32=0;

pub(super) fn mmap(d: &mut Dbt, a: [u64; 6]) -> i64 {
	let [addr, len, prot, flags, fd, off] = a;
	let (prot, flags, fd) = (prot as i32, flags as i32, fd as i32);
	if len == 0 {
		return -(libc::EINVAL as i64);
	}
	if !off.is_multiple_of(guest_mem::PAGE) {
		return -(libc::EINVAL as i64);
	}
	let Some(len) = guest_mem::try_up(len) else {
		return -(libc::ENOMEM as i64);
	};
	if flags & (libc::MAP_FIXED | libc::MAP_FIXED_NOREPLACE) != 0 && !addr.is_multiple_of(guest_mem::PAGE) {
		return -(libc::EINVAL as i64);
	}
	// An io_uring's rings map like anonymous memory: the reactor's memfd, at an address that
	// depends only on the guest's other mappings.
	let ring = (flags & libc::MAP_ANONYMOUS == 0)
		.then(|| reactor::Reactor::region(d, fd, off, len))
		.flatten();
	let (host, off) = match ring {
		None => (None, off),
		Some(Ok((host, offset))) => (Some(host), offset),
		Some(Err(e)) => return e,
	};
	require!(
		d,
		ring.is_none() || flags & libc::MAP_TYPE == libc::MAP_SHARED,
		"unsupported private io_uring mapping"
	);
	let anon = flags & libc::MAP_ANONYMOUS != 0 || ring.is_some();
	// A writable descriptor would let mprotect upgrade a shared mapping later.
	let readonly_shared =
		flags & libc::MAP_TYPE == libc::MAP_SHARED && prot == libc::PROT_READ && !d.fds.writes(fd);
	require!(
		d,
		anon || flags & libc::MAP_TYPE == libc::MAP_PRIVATE || readonly_shared,
		"unsupported shared file mapping"
	);
	let mut host = host.unwrap_or(-1);
	if !anon {
		let path = d.fd_path(fd);
		setup_only!(d, "its measured call mapped {}", path.display());
		if d.fds.get(fd).is_none() {
			return -(libc::EBADF as i64);
		}
		require!(
			d,
			d.fds.reads(fd),
			"mmap of an unobserved guest descriptor {fd}"
		);
		require!(d, !observe::pseudo(&path), "unpinned guest mmap of {}", path.display());
		host = d.fds.host(fd).expect("a host file").0.as_raw_fd();
	}
	if !anon && off.checked_add(len).is_none() {
		return -(libc::EOVERFLOW as i64);
	}
	// Never depend on the host's hugepage pool: answer deterministically like an empty pool.
	if flags & libc::MAP_HUGETLB != 0 {
		return -(libc::ENOMEM as i64);
	}
	let fixed = flags & (libc::MAP_FIXED | libc::MAP_FIXED_NOREPLACE) != 0;
	let at = if fixed {
		addr
	} else {
		#[cfg(target_arch = "x86_64")]
		let low = flags & MAP_32BIT != 0;
		#[cfg(target_arch = "aarch64")]
		let low = false;
		let (lo, hi) = if low {
			(state::MAP32, state::MAP32_END)
		} else if anon {
			(state::ANON, state::ANON_END)
		} else {
			(state::FILES, state::FILES_END)
		};
		match d.mem.gap(lo, hi, len) {
			Some(at) => at,
			None => return -(libc::ENOMEM as i64),
		}
	};
	// Drop MAP_LOCKED so host RLIMIT_MEMLOCK never fails a mapping or pins pages under sim.
	let mut f = flags & !(libc::MAP_FIXED | MAP_32BIT | libc::MAP_GROWSDOWN | libc::MAP_LOCKED);
	let Some(end) = at.checked_add(len) else {
		return -(libc::ENOMEM as i64);
	};
	let guest_ranges = d.mem.ranges(at, end);
	let mut reservations: Vec<std::ops::Range<u64>> = Vec::new();
	if fixed {
		let in_region = if anon {
			(at >= state::ANON && end <= state::ANON_END) || (at >= state::MAP32 && end <= state::MAP32_END)
		} else {
			at >= state::FILES && end <= state::FILES_END
		};
		if !d.mem.covers(at, end) && !in_region {
			d.unsupported(format_args!("MAP_FIXED outside the guest mapping region"));
		}
		if flags & libc::MAP_FIXED_NOREPLACE != 0 && !d.mem.ranges(at, end).is_empty() {
			return -(libc::EEXIST as i64);
		}
	}
	let replace = fixed && flags & libc::MAP_FIXED_NOREPLACE == 0 && !guest_ranges.is_empty();
	if replace && !d.mem.covers(at, end) {
		let mut cursor = at;
		for range in &guest_ranges {
			if cursor < range.start {
				let len = range.start - cursor;
				// SAFETY: reserve a guest hole without replacing a host mapping.
				let got = unsafe { libc::mmap(cursor as *mut _, len as usize, libc::PROT_NONE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE, -1, 0) };
				if got == libc::MAP_FAILED {
					for r in reservations.drain(..) {
						// SAFETY: each range was reserved by this loop and remains ours.
						unsafe { libc::munmap(r.start as *mut _, (r.end - r.start) as usize) };
					}
					return errno();
				}
				reservations.push(cursor..range.start);
			}
			cursor = range.end;
		}
		if cursor < end {
			let len = end - cursor;
			// SAFETY: reserve a guest hole without replacing a host mapping.
			let got = unsafe { libc::mmap(cursor as *mut _, len as usize, libc::PROT_NONE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE, -1, 0) };
			if got == libc::MAP_FAILED {
				for r in reservations.drain(..) {
					// SAFETY: each range was reserved by this loop and remains ours.
					unsafe { libc::munmap(r.start as *mut _, (r.end - r.start) as usize) };
				}
				return errno();
			}
			reservations.push(cursor..end);
		}
	}
	f |= if replace {
		libc::MAP_FIXED
	} else {
		libc::MAP_FIXED_NOREPLACE
	};
	// SAFETY: [at, at + len) is the guest's, free unless the guest asked for MAP_FIXED.
	let got = unsafe { libc::mmap(at as *mut _, len as usize, prot & !libc::PROT_EXEC, f, host, off as i64) };
	if got == libc::MAP_FAILED {
		for range in reservations {
			// SAFETY: each range was reserved above and remains ours after mmap failed.
			unsafe { libc::munmap(range.start as *mut _, (range.end - range.start) as usize) };
		}
		return errno();
	}
	assert_eq!(got as u64, at, "mmap landed elsewhere");
	let file = (!anon).then(|| (d.fd_path(fd).to_string_lossy().into_owned(), off));
	let vma_flags = if flags & libc::MAP_SHARED != 0 {
		guest_mem::VmaFlags::SHARED
	} else {
		guest_mem::VmaFlags::default()
	};
	d.mem.insert_flags(at, end, prot, vma_flags, file.clone());
	d.drop_translations();
	if let Some((path, _)) = &file {
		if prot & libc::PROT_EXEC != 0 {
			d.observe.library(
				std::path::Path::new(path),
				std::path::Path::new(&format!("/proc/self/fd/{host}")),
			);
		}
		d.note_map(at);
	}
	at as i64
}

pub(super) fn mremap(d: &mut Dbt, a: [u64; 6]) -> i64 {
	let [old, old_len, new_len, flags, ..] = a;
	let (Some(old_len), Some(new_len)) = (guest_mem::try_up(old_len), guest_mem::try_up(new_len)) else {
		return -(libc::EINVAL as i64);
	};
	if !old.is_multiple_of(guest_mem::PAGE) || old_len == 0 || new_len == 0 {
		return -(libc::EINVAL as i64);
	}
	let Some(old_end) = old.checked_add(old_len) else {
		return -(libc::EFAULT as i64);
	};
	let Some((start, map)) = d.mem.find(old).map(|(start, map)| (start, map.clone())) else {
		return -(libc::EFAULT as i64);
	};
	if start != old || map.end != old_end {
		if d.mem.covers(old, old_end) {
			d.unsupported(format_args!("mremap of part of or across guest mappings"));
		}
		return -(libc::EFAULT as i64);
	}
	require!(
		d,
		map.prot & libc::PROT_EXEC == 0,
		"mremap of guest code is unsupported"
	);
	require!(d, flags & !(libc::MREMAP_MAYMOVE | libc::MREMAP_FIXED) as u64 == 0, "unsupported mremap flags");
	require!(
		d,
		new_len <= old_len || map.file.is_some() || !map.flags.contains(guest_mem::VmaFlags::SHARED),
		"unsupported mremap of shared memory past what it holds"
	);
	if flags & libc::MREMAP_FIXED as u64 != 0 && flags & libc::MREMAP_MAYMOVE as u64 == 0 {
		return -(libc::EINVAL as i64);
	}
	let fixed_to = if flags & libc::MREMAP_FIXED as u64 != 0 {
		let to = a[4];
		if !to.is_multiple_of(guest_mem::PAGE) {
			return -(libc::EINVAL as i64);
		}
		let Some(end) = to.checked_add(new_len) else { return -(libc::ENOMEM as i64) };
		let (lo, hi) = if map.file.is_none() { (state::ANON, state::ANON_END) } else { (state::FILES, state::FILES_END) };
		if to < old_end && old < end {
			return -(libc::EINVAL as i64);
		}
		if !d.mem.covers(to, end) && !d.mem.ranges(to, end).is_empty() {
			d.unsupported(format_args!("mremap of a partly mapped target"));
		}
		if !d.mem.covers(to, end) && (to < lo || end > hi) {
			d.unsupported(format_args!("mremap target outside the guest mapping region"));
		}
		Some(to)
	} else {
		None
	};
	let grow_in_place = new_len <= old_len
		|| old_end
			.checked_add(new_len - old_len)
			.is_some_and(|new_end| d.mem.gap(old_end, new_end, new_len - old_len).is_some());
	let to = if let Some(to) = fixed_to {
		to
	} else if grow_in_place {
		old
	} else if flags & libc::MREMAP_MAYMOVE as u64 != 0 {
		let (lo, hi) = if map.file.is_none() {
			(state::ANON, state::ANON_END)
		} else {
			(state::FILES, state::FILES_END)
		};
		match d.mem.gap(lo, hi, new_len) {
			Some(at) => at,
			None => return -(libc::ENOMEM as i64),
		}
	} else {
		return -(libc::ENOMEM as i64);
	};
	let reserve = to != old && (fixed_to.is_none() || !d.mem.covers(to, to + new_len));
	let reserved = if reserve {
		// SAFETY: reserve only the guest-chosen, page-aligned destination without replacement.
		let got = unsafe {
			libc::mmap(
				to as *mut _,
				new_len as usize,
				libc::PROT_NONE,
				libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE,
				-1,
				0,
			)
		};
		got != libc::MAP_FAILED
	} else {
		false
	};
	let r = if reserve && !reserved {
		-(libc::EEXIST as i64)
	} else if to == old {
		raw(libc::SYS_mremap as u64, [old, old_len, new_len, 0, 0, 0])
	} else {
		raw(
			libc::SYS_mremap as u64,
			[
				old,
				old_len,
				new_len,
				(libc::MREMAP_MAYMOVE | libc::MREMAP_FIXED) as u64,
				to,
				0,
			],
		)
	};
	if r < 0 {
		if reserved {
			// SAFETY: this reservation was created immediately above and is still ours.
			unsafe { libc::munmap(to as *mut _, new_len as usize) };
		}
		if fixed_to.is_none() && flags & libc::MREMAP_MAYMOVE as u64 != 0 {
			let (lo, hi) = if map.file.is_none() { (state::ANON, state::ANON_END) } else { (state::FILES, state::FILES_END) };
			let mut search = lo;
			while let Some(move_to) = d.mem.gap(search, hi, new_len) {
				if move_to == old {
					search = old_end;
					continue;
				}
				// Reserve the candidate so a host mapping unknown to the guest ledger cannot be
				// overwritten by MREMAP_FIXED below.
				// SAFETY: reserve only this page-aligned candidate without replacing a host mapping.
				let reservation = unsafe {
					libc::mmap(
						move_to as *mut _,
						new_len as usize,
						libc::PROT_NONE,
						libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE,
						-1,
						0,
					)
				};
				if reservation == libc::MAP_FAILED {
					if std::io::Error::last_os_error().raw_os_error() == Some(libc::EEXIST) {
						search = move_to.saturating_add(guest_mem::PAGE);
						continue;
					}
					return errno();
				}
				let moved = raw(libc::SYS_mremap as u64, [old, old_len, new_len, (libc::MREMAP_MAYMOVE | libc::MREMAP_FIXED) as u64, move_to, 0]);
				if moved < 0 {
					// SAFETY: this reservation was created immediately above and is still ours.
					unsafe { libc::munmap(move_to as *mut _, new_len as usize) };
					return moved;
				}
				d.mem.remove(old, old_end);
				d.mem.insert_flags(move_to, move_to + new_len, map.prot, map.flags, map.file);
				d.drop_translations();
				d.note_map(move_to);
				return move_to as i64;
			}
			return -(libc::ENOMEM as i64);
		}
		return r;
	}
	d.mem.remove(old, old_end);
	d.mem.insert_flags(to, to + new_len, map.prot, map.flags, map.file);
	d.drop_translations();
	d.note_map(to);
	to as i64
}

/// Holes in the guest address space can contain translator mappings. Never
/// pass those to the host, and keep the ledger current even on partial failure.
pub(super) fn unmap_guest(mem: &mut Mem, start: u64, end: u64) -> Result<(), i64> {
	for range in mem.ranges(start, end) {
		let ret = raw(
			libc::SYS_munmap as u64,
			[range.start, range.end - range.start, 0, 0, 0, 0],
		);
		if ret != 0 {
			return Err(ret);
		}
		mem.remove(range.start, range.end);
	}
	Ok(())
}

pub(super) fn brk(d: &mut Dbt, want: u64) -> i64 {
	let m = &mut d.mem;
	if want < m.brk_start || want >= state::ENV {
		return m.brk as i64;
	}
	let old = guest_mem::try_up(m.brk).expect("previously accepted brk");
	let Some(new) = guest_mem::try_up(want) else {
		return m.brk as i64;
	};
	let rw = libc::PROT_READ | libc::PROT_WRITE;
	if new > old {
		if guest_mem::map_new(old, new - old, rw, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0).is_err() {
			return m.brk as i64;
		}
		// Coalesce with the heap so far, unless the guest reprotected its top, which keeps its own
		// protection.
		let (start, flags) = m
			.find(old.saturating_sub(1))
			.filter(|(s, map)| {
				*s >= m.brk_start
					&& map.prot == rw
					&& map.flags == guest_mem::VmaFlags::default()
					&& map.file.is_none()
			})
			.map_or((old, guest_mem::VmaFlags::default()), |(s, map)| (s, map.flags));
		m.insert_flags(start, new, rw, flags, None);
	} else if new < old && unmap_guest(m, new, old).is_err() {
		return m.brk as i64;
	}
	m.brk = want;
	want as i64
}
